//! Toroidal occupancy, sky visibility and diffuse block radiance (LICHT §5.2).

use super::{Camera, GpuDrawItem, GpuFrame, GpuObject, Lighting};
use crate::RenderError;
use crate::bodies::UniverseData;
use crate::frame_graph::{Frame, FrameGraphError, PassId};
use crate::gpu::GpuContext;
use crate::material::{GpuMaterial, MaterialTable};
use crate::scope::capture;
use crate::settings::RenderSettings;
use crate::shader::ShaderLibrary;
use bytemuck::{Pod, Zeroable};
use cp_core::math::DVec3;

/// Size of the sampling uniform, shared with the exposure meter.
pub const CLIPMAP_FRAME_BYTES: u64 = size_of::<ClipmapFrame>() as u64;
/// Fade check, occupancy reset, voxelisation, two diffusion directions and publication.
pub const CLIPMAP_PIPELINES: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
struct ClipmapFrame {
    eye: [[f32; 4]; 4],
    shape: [u32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Storage {
    side: u32,
    levels: u32,
    metadata: u64,
    solid_bits: u64,
    radiance: u64,
    scratch: u64,
}

impl Storage {
    fn new(mut side: u32, levels: u32, mut capacity: u32) -> Result<Self, &'static str> {
        if levels == 0 {
            side = 1;
            capacity = 0;
        } else if !(16..=192).contains(&side)
            || !side.is_multiple_of(8)
            || levels > 4
            || capacity > 1 << 20
        {
            return Err("unsupported light clipmap dimensions");
        }
        let cells = u64::from(side).pow(3);
        let all = cells * u64::from(levels);
        // Two counters followed by occupancy bits, active-brick epochs,
        // sky reachability masks and per-item fade states.
        let metadata = 4 * (2 + all / 32 + 2 * (all / 512) + u64::from(capacity));
        Ok(Self {
            side,
            levels,
            metadata,
            solid_bits: all / 8,
            radiance: 4 * all.max(1),
            scratch: 4 * (cells * u64::from(levels.min(2))).max(1),
        })
    }

    fn flags_bytes(self) -> u64 {
        // Per word, 16 occupied cells in the low bits and their opacity
        // in the high bits. A single atomic OR combines overlapping quads.
        self.metadata + self.solid_bits
    }

    fn bytes(self) -> u64 {
        // The extra packed history avoids sampling and storing the same texture.
        CLIPMAP_FRAME_BYTES
            + size_of::<Update>() as u64
            + self.flags_bytes()
            + self.radiance * 2
            + self.scratch
    }

    fn checked(
        gpu: &GpuContext,
        settings: RenderSettings,
        capacity: u32,
    ) -> Result<Self, RenderError> {
        settings.validate().map_err(invalid)?;
        let storage =
            Self::new(settings.clipmap_size, settings.clipmap_levels, capacity).map_err(invalid)?;
        let limits = gpu.device.limits();
        if storage.radiance.max(storage.flags_bytes())
            > limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
            || storage.levels * storage.side > limits.max_texture_dimension_3d
            || capacity == 0
        {
            return Err(invalid("clipmap exceeds device limits").into());
        }
        Ok(storage)
    }
}

fn movement(s: Storage, current: DVec3, previous: Option<DVec3>) -> (ClipmapFrame, [[i32; 4]; 4]) {
    let mut info = ClipmapFrame::default();
    let mut steps = [[0; 4]; 4];
    let mut flags = if previous.is_none() { 1 } else { 0 };
    for (level, delta) in steps.iter_mut().enumerate().take(s.levels as usize) {
        let scale = (1 << level) as f64;
        let here = current / scale;
        let old = previous.unwrap_or(current) / scale;
        let moved = here.floor() - old.floor();
        if moved.abs().max_element() >= f64::from(s.side) {
            flags = 1;
        } else if moved != DVec3::ZERO && flags != 1 {
            flags = 2;
        }
        for (axis, component) in delta[..3].iter_mut().enumerate() {
            // Reduce before narrowing at planetary coordinates. Keep the rounded
            // fraction below the next integer cell, including the wrap at n.
            let whole = here[axis].floor();
            let cell = whole.rem_euclid(f64::from(s.side));
            let limit = (cell as f32 + 1.).next_down();
            let rounded = (cell + (here[axis] - whole)) as f32;
            info.eye[level][axis] = if rounded > limit { limit } else { rounded };
            *component = moved[axis] as i32;
        }
        info.eye[level][3] = scale as f32;
    }
    info.shape = [s.side, s.levels, 0, flags];
    (info, steps)
}

/// Frames in which nothing moved or changed, capped to the eight bits beside the update flags.
/// The sky visibility is refreshed over 16 frames: after that many it can only repeat itself.
fn quiet_frames(before: u32, flags: u32) -> u32 {
    if flags == 0 { (before + 1).min(255) } else { 0 }
}

// One workgroup per mesh item or four field lobes, with the clip level in Z.
// The X stride is shared with cs_voxelize, including on the last row.
fn voxel_grid(items: u32, lobes: u32) -> [u32; 2] {
    let sources = items + lobes.div_ceil(4);
    [sources.min(32_768), sources.div_ceil(32_768)]
}

const _: () = assert!(CLIPMAP_FRAME_BYTES == 80);

fn invalid(reason: &'static str) -> FrameGraphError {
    FrameGraphError::InvalidSettings { reason }
}

#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
struct Update {
    shift: [[i32; 4]; 4],
    up_emission: [f32; 4],
}

/// Current camera and resident geometry for the local body.
#[derive(Clone, Copy, Debug)]
pub struct ClipmapView<'a> {
    /// Position in the render frame, in metres.
    pub camera: &'a Camera,
    /// Fallback up vector for a plane scene.
    pub lighting: &'a Lighting,
    /// Number of resident draw items before any frustum or occlusion culling.
    pub item_count: u32,
    /// Mesh residency or object transforms changed since the last frame.
    pub dirty: bool,
    /// Camera cut, discontinuity or reference-frame change.
    pub reset: bool,
    /// Physical emissive factor in lighting units, before exposure.
    pub emission: f32,
}

#[derive(Debug)]
struct Bindings {
    source: [wgpu::Buffer; 7],
    work: [wgpu::Buffer; 3],
    update: wgpu::Buffer,
    group: wgpu::BindGroup,
    tree_count: u32,
    tree_object: u32,
    trees_changed: bool,
}

/// Local occupancy, sky visibility and block light, with persistent GPU history.
#[derive(Debug)]
pub struct Clipmap {
    /// Texture3D Rgba8Unorm, levels stacked along Z, 1³ when disabled.
    pub volume: wgpu::TextureView,
    /// Sampling constants shared with lighting and exposure.
    pub uniform: wgpu::Buffer,
    pipelines: [wgpu::ComputePipeline; CLIPMAP_PIPELINES],
    bindings: Bindings,
    storage: Storage,
    capacity: u32,
    previous: Option<DVec3>,
    generation: u32,
    previous_emission: f32,
    previous_count: u32,
    quiet: u32,
}

impl Clipmap {
    /// Build all six kernels once. Geometry is [items, objects, quads].
    ///
    /// # Errors
    /// Invalid clipmap size or inputs, unsupported limits and device errors.
    pub fn new(
        gpu: &GpuContext,
        settings: RenderSettings,
        frame: &wgpu::Buffer,
        geometry: [&wgpu::Buffer; 3],
        materials: &MaterialTable,
        universe: &wgpu::Buffer,
    ) -> Result<Self, RenderError> {
        let [items, objects, quads] = geometry;
        let capacity = u32::try_from(items.size() / size_of::<GpuDrawItem>() as u64)
            .map_err(|_| invalid("too many clipmap items"))?;
        let storage = Storage::checked(gpu, settings, capacity)?;
        // Without trees, reuse a read-only binding. No extra storage or dispatch.
        let source = [
            frame,
            items,
            objects,
            universe,
            quads,
            materials.buffer(),
            objects,
        ]
        .map(Clone::clone);
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/clipmap.wgsl")?;
        capture(gpu, "light clipmap", |device| {
            let uniform = |size| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("clipmap uniform"),
                    size,
                    usage: wgpu::BufferUsages::UNIFORM
                        | wgpu::BufferUsages::COPY_DST
                        | if cfg!(test) {
                            wgpu::BufferUsages::COPY_SRC
                        } else {
                            wgpu::BufferUsages::empty()
                        },
                    mapped_at_creation: false,
                })
            };
            let update = uniform(size_of::<Update>() as u64);
            let uniform = uniform(CLIPMAP_FRAME_BYTES);
            let layout = group_layout(device);
            let (volume, work, group) =
                resources(device, &layout, storage, &source, &uniform, &update);
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("clipmap"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipelines = [
                "cs_mark",
                "cs_clear",
                "cs_voxelize",
                "cs_ping",
                "cs_pong",
                "cs_publish",
            ]
            .map(|name| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(name),
                    layout: Some(&pipeline_layout),
                    module: &shader,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    cache: None,
                })
            });
            Self {
                volume,
                uniform,
                pipelines,
                bindings: Bindings {
                    source,
                    work,
                    update,
                    group,
                    tree_count: 0,
                    tree_object: 0,
                    trees_changed: false,
                },
                storage,
                capacity,
                previous: None,
                generation: 0,
                previous_emission: 0.,
                previous_count: 0,
                quiet: 0,
            }
        })
    }

    /// Total owned storage including the sampled texture, history and uniforms in bytes.
    pub fn bytes(&self) -> u64 {
        self.storage.bytes()
    }

    /// Validate dimensions and device limits before changing any E5 resources.
    ///
    /// # Errors
    /// Invalid settings, unsupported volume dimensions or storage binding sizes.
    pub(crate) fn validate_settings(
        &self,
        gpu: &GpuContext,
        settings: RenderSettings,
    ) -> Result<(), RenderError> {
        Storage::checked(gpu, settings, self.capacity).map(|_| ())
    }

    /// Resize persistent storage only on a level count or side change. Lighting
    /// and exposure must refresh their texture binding after such a change.
    ///
    /// # Errors
    /// Unsupported dimensions or allocation failure. Old bindings remain valid.
    pub fn set_settings(
        &mut self,
        gpu: &GpuContext,
        settings: RenderSettings,
    ) -> Result<(), RenderError> {
        let storage = Storage::checked(gpu, settings, self.capacity)?;
        if storage != self.storage {
            (self.volume, self.bindings.work, self.bindings.group) =
                capture(gpu, "resize clipmap", |device| {
                    resources(
                        device,
                        &self.pipelines[0].get_bind_group_layout(0),
                        storage,
                        &self.bindings.source,
                        &self.uniform,
                        &self.bindings.update,
                    )
                })?;
            self.storage = storage;
            self.previous = None;
            if storage.levels == 0 {
                gpu.queue.write_buffer(
                    &self.uniform,
                    0,
                    bytemuck::bytes_of(&ClipmapFrame::default()),
                );
            }
        }
        Ok(())
    }

    /// Append the crown field prefix to voxelisation. Even a removal must
    /// invalidate the previous field so a cut bough stops occluding the sky.
    pub(crate) fn set_trees(
        &mut self,
        gpu: &GpuContext,
        trees: Option<(&wgpu::Buffer, u32, u32)>,
    ) -> Result<(), RenderError> {
        let b = &mut self.bindings;
        let (buffer, count, object) = trees.unwrap_or((&b.source[2], 0, 0));
        if buffer != &b.source[6] {
            let mut source = b.source.clone();
            source[6] = buffer.clone();
            b.group = capture(gpu, "clipmap crowns", |device| {
                bind(
                    device,
                    &self.pipelines[0].get_bind_group_layout(0),
                    &source,
                    &self.uniform,
                    &b.update,
                    &self.volume,
                    &b.work,
                )
            })?;
            b.source = source;
        }
        b.tree_count = count;
        b.tree_object = object;
        // Refresh occupancy like a changed mesh. Keep the toroidal history.
        b.trees_changed = true;
        Ok(())
    }

    /// Update a toroidal window in whole cells, then diffuse and publish it.
    /// Each dispatch is an independent compute usage scope.
    ///
    /// # Errors
    /// Invalid view or graph pass order, or recording while disabled.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        view: ClipmapView<'_>,
    ) -> Result<(), RenderError> {
        let position = view.camera.position;
        let up = view.lighting.up;
        let storage = self.storage;
        if !position.is_finite()
            || !up.is_normalized()
            || !view.emission.is_finite()
            || view.emission < 0.
            || storage.levels == 0
            || view.item_count > self.capacity
        {
            return Err(invalid("invalid light clipmap view").into());
        }
        let generation = self.generation.wrapping_add(1).max(1);
        let previous = if view.reset || generation == 1 {
            None
        } else {
            self.previous
        };
        let (mut info, mut shift) = movement(storage, position, previous);
        // Movement uses only xyz. Keep the existing update uniform size.
        shift[0][3] = self.bindings.tree_count as i32;
        shift[1][3] = self.bindings.tree_object as i32;
        info.shape[2] = generation;
        if view.dirty
            || self.bindings.trees_changed
            || self.previous_count != view.item_count
            || view.emission != self.previous_emission
        {
            info.shape[3] |= 4;
        }
        self.quiet = quiet_frames(self.quiet, info.shape[3]);
        info.shape[3] |= self.quiet << 8;
        let update = Update {
            shift,
            up_emission: up.extend(view.emission).to_array(),
        };
        let mut compute = frame.begin_compute_pass(pass)?;
        gpu.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&info));
        gpu.queue
            .write_buffer(&self.bindings.update, 0, bytemuck::bytes_of(&update));
        let blocks = storage.side / 8;
        let levels = storage.levels;
        let [mark, clear, voxelize, ping, pong, publish] = &self.pipelines;
        compute.set_bind_group(0, &self.bindings.group, &[]);
        if view.item_count > 0 {
            compute.set_pipeline(mark);
            compute.dispatch_workgroups(view.item_count.div_ceil(64), 1, 1);
        }
        compute.set_pipeline(clear);
        compute.dispatch_workgroups(blocks, blocks, blocks * levels);
        let [columns, rows] = voxel_grid(view.item_count, self.bindings.tree_count);
        if rows > 0 {
            compute.set_pipeline(voxelize);
            compute.dispatch_workgroups(columns, rows, levels);
        }
        for count in [levels.min(2), 1] {
            for pipeline in [ping, pong] {
                compute.set_pipeline(pipeline);
                compute.dispatch_workgroups(blocks, blocks, blocks * count);
            }
        }
        compute.set_pipeline(publish);
        compute.dispatch_workgroups(blocks, blocks, blocks * levels);
        self.previous = Some(position);
        self.bindings.trees_changed = false;
        self.previous_count = view.item_count;
        self.previous_emission = view.emission;
        self.generation = generation;
        Ok(())
    }
}

fn group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    use wgpu::BindingType;
    use wgpu::BufferBindingType::{Storage, Uniform};
    let buffer = |ty, bytes: usize| BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: wgpu::BufferSize::new(bytes as u64),
    };
    let read = Storage { read_only: true };
    let write = Storage { read_only: false };
    let types = [
        buffer(Uniform, size_of::<GpuFrame>()),
        buffer(Uniform, size_of::<ClipmapFrame>()),
        buffer(Uniform, size_of::<Update>()),
        buffer(read, size_of::<GpuDrawItem>()),
        buffer(read, size_of::<GpuObject>()),
        buffer(Uniform, size_of::<UniverseData>()),
        buffer(read, 8),
        buffer(read, size_of::<GpuMaterial>()),
        buffer(write, 4),
        buffer(write, 4),
        buffer(write, 4),
        BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: wgpu::TextureFormat::Rgba8Unorm,
            view_dimension: wgpu::TextureViewDimension::D3,
        },
        buffer(read, size_of::<super::TreeInstance>()),
    ];
    let entries: [_; 13] = std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
        binding: i as u32,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: types[i],
        count: None,
    });
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("clipmap"),
        entries: &entries,
    })
}

fn resources(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    s: Storage,
    source: &[wgpu::Buffer; 7],
    uniform: &wgpu::Buffer,
    update: &wgpu::Buffer,
) -> (wgpu::TextureView, [wgpu::Buffer; 3], wgpu::BindGroup) {
    let label = Some("clipmap");
    let volume = device
        .create_texture(&wgpu::TextureDescriptor {
            label,
            size: wgpu::Extent3d {
                width: s.side,
                height: s.side,
                depth_or_array_layers: s.side * s.levels.max(1),
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let work = [s.flags_bytes(), s.radiance, s.scratch].map(|size| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label,
            size,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    });
    let group = bind(device, layout, source, uniform, update, &volume, &work);
    (volume, work, group)
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    source: &[wgpu::Buffer; 7],
    uniform: &wgpu::Buffer,
    update: &wgpu::Buffer,
    volume: &wgpu::TextureView,
    work: &[wgpu::Buffer; 3],
) -> wgpu::BindGroup {
    let [frame, items, objects, universe, quads, materials, trees] = source;
    let [metadata, radiance, scratch] = work;
    let buffers = [
        frame, uniform, update, items, objects, universe, quads, materials, metadata, radiance,
        scratch,
    ];
    let entries: [_; 13] = std::array::from_fn(|i| wgpu::BindGroupEntry {
        binding: i as u32,
        resource: match i {
            11 => wgpu::BindingResource::TextureView(volume),
            12 => trees.as_entire_binding(),
            _ => buffers[i].as_entire_binding(),
        },
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("clipmap"),
        layout,
        entries: &entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use cp_core::math::Vec3;

    #[test]
    fn clipmap_wrap_preserves_the_cell_immediately_before_the_origin() {
        let storage = Storage::new(192, 4, 32).unwrap();
        let eye = movement(storage, DVec3::splat(-f64::EPSILON), None).0.eye;
        assert!(eye.iter().all(|p| p[0].floor() == 191.));
        // The shader only sees one period centred at a wrapped eye, so
        // one addition or subtraction is sufficient even for non-powers of two.
        for side in [16i32, 96, 128, 192] {
            let wrap = |p| {
                if p < 0 {
                    p + side
                } else if p >= side {
                    p - side
                } else {
                    p
                }
            };
            for centre in 0..side {
                let lower = centre - side / 2;
                for cell in lower..lower + side {
                    let physical = wrap(cell);
                    assert_eq!(physical, cell.rem_euclid(side));
                    assert_eq!(wrap(physical - lower) + lower, cell);
                }
            }
        }
    }

    #[test]
    fn clipmap_visibility_masks_cover_every_candidate_brick_and_wrap() {
        let high = Storage::new(128, 4, 32768).unwrap();
        let cells = 128u64.pow(3) * 4;
        // One u32 each for the block-light epoch and the sky visibility mask.
        assert_eq!(
            high.metadata,
            4 * (2 + cells / 32 + 2 * (cells / 512) + 32768)
        );
        for side in [16i32, 96, 128, 192] {
            for step in [1, 2, 4, 8] {
                let reach = 64 / step;
                let radius = reach / 8;
                for source in -side / 2..side / 2 {
                    for target in source..=source + reach {
                        let source_brick = source.rem_euclid(side) / 8;
                        let target_brick = target.rem_euclid(side) / 8;
                        assert!((target_brick - source_brick).rem_euclid(side / 8) <= radius);
                        let opposite = (2 * source - target).rem_euclid(side) / 8;
                        assert!((source_brick - opposite).rem_euclid(side / 8) <= radius);
                    }
                }
            }
        }
    }

    #[test]
    fn clipmap_allocations_include_occupancy_scratch_history_and_texture() {
        let high = Storage::new(128, 4, 65536).unwrap();
        assert_eq!(high.radiance, 32 << 20);
        assert_eq!(high.scratch, 16 << 20);
        assert!(high.metadata >= 1 << 20);
        assert!(high.bytes() > 81 << 20 && high.bytes() <= 100_000_000);
        let off = Storage::new(0, 0, 65536).unwrap();
        assert_eq!((off.side, off.levels), (1, 0));
        assert!(off.bytes() < 1024);
        assert_eq!(Storage::new(192, 4, 65536).unwrap().radiance, 108 << 20);
        assert!(Storage::new(u32::MAX, 4, 1).is_err());
        assert!(Storage::new(128, 5, 1).is_err());
        assert!(Storage::new(127, 4, 1).is_err());
    }

    #[test]
    fn clipmap_lobe_dispatch_covers_the_last_source_at_both_capacity_limits() {
        use wgpu::naga::{Expression, Literal};
        let module = ShaderLibrary::builtin()
            .validate("voxel/clipmap.wgsl", &ShaderTarget::baseline())
            .unwrap()
            .module;
        let entry = module
            .entry_points
            .iter()
            .find(|e| e.name == "cs_voxelize")
            .unwrap();
        let (_, count) = module
            .constants
            .iter()
            .find(|(_, c)| c.name.as_deref() == Some("LOBES_PER_GROUP"))
            .unwrap();
        let Expression::Literal(Literal::U32(batch)) = module.global_expressions[count.init] else {
            panic!("expected the number of lobes processed by the voxeliser")
        };
        assert_eq!(entry.workgroup_size, [64, 1, 1]);
        assert_eq!(batch, 4);
        let trees = 24_000_000 / size_of::<crate::voxel::TreeInstance>() as u32;
        assert_eq!(voxel_grid(0, 0), [0, 0]);
        assert_eq!(voxel_grid(0, 1), [1, 1]);
        assert_eq!(voxel_grid(1, 4), [2, 1]);
        assert_eq!(voxel_grid(1, 5), [3, 1]);
        for (items, lobes) in [(7, 131_044), (7, 131_045), (1 << 20, trees)] {
            let [x, y] = voxel_grid(items, lobes);
            assert!(x <= 65_535 && y <= 65_535);
            let last = items + (lobes - 1) / batch;
            // cs_voxelize addresses both ranges with the same row stride.
            assert!(last % 32_768 < x);
            assert_eq!(last / 32_768, y - 1);
        }
    }

    #[test]
    fn clipmap_lobe_bounds_skip_only_cells_already_present_before_a_scroll() {
        let storage = Storage::new(16, 4, 1).unwrap();
        let from = DVec3::new(15.75, -16.25, 127.5);
        for delta in [DVec3::new(8., -3., 1.), DVec3::new(-8., 7., -4.)] {
            let to = from + delta;
            let (frame, shift) = movement(storage, to, Some(from));
            for (step, eye) in shift.into_iter().zip(frame.eye) {
                for axis in 0..3 {
                    let scale = f64::from(eye[3]);
                    let old = (from[axis] / scale).floor() as i32 - 8;
                    let new = (to[axis] / scale).floor() as i32 - 8;
                    let base = eye[axis].floor() as i32 - 8;
                    // Bound each lobe along one axis of the wrapped chart.
                    // Compare the half-open bound against absolute metre cells.
                    for lo in 0..16 {
                        for hi in lo + 1..=16 {
                            let resident = base + lo + step[axis] >= base
                                && base + hi + step[axis] <= base + 16;
                            assert_eq!(
                                resident,
                                (lo..hi).all(|i| (old..old + 16).contains(&(new + i)))
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clipmap_crown_occupancy_preserves_solid_overlaps_and_scrolls() {
        // Each word stores sixteen occupancy bits and sixteen solid bits.
        // A trunk closing a gap must win in either injection order. Clearing
        // a newly scrolled cell must leave both bits of its neighbour intact.
        for i in 0..16 {
            let leaf = 1u32 << i;
            let trunk = leaf | (leaf << 16);
            let neighbour = 0x10001u32 << ((i + 1) % 16);
            for injections in [[leaf, trunk], [trunk, leaf]] {
                let bits = injections
                    .into_iter()
                    .fold(neighbour, |word, hit| word | hit);
                assert_eq!(bits & trunk, trunk);
                assert_eq!(bits & !trunk, neighbour);
            }
        }
        for (size, levels) in [(16, 1), (96, 3), (128, 4), (192, 4)] {
            let s = Storage::new(size, levels, 65536).unwrap();
            let cells = u64::from(size).pow(3) * u64::from(levels);
            assert_eq!(
                s.flags_bytes(),
                4 * (2 + cells / 16 + 2 * (cells / 512) + 65536)
            );
            assert_eq!(s.flags_bytes() - s.metadata, cells / 8);
        }
    }

    #[test]
    fn clipmap_crown_transmits_diffuse_sky_but_never_through_rock() {
        let shader = ShaderLibrary::builtin()
            .validate("voxel/clipmap.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("sky_hit"))
        );
        // A crown is a shell, so two leaf faces are one scatter event.
        // A fully closed cave stays dark even with leaves on its inner wall.
        let ray = |hits: &[u32]| {
            let mut visibility = 1.0;
            for hit in hits {
                match hit {
                    0 => {}
                    1 => visibility = 0.2,
                    _ => return 0.0,
                }
            }
            visibility
        };
        assert_eq!(ray(&[0, 0, 0]), 1.0);
        assert_eq!(ray(&[0, 1, 0, 1]), 0.2);
        assert_eq!(ray(&[1, 3, 0]), 0.0);
        assert_eq!(ray(&[3, 0, 1]), 0.0);
    }

    #[test]
    fn clipmap_scroll_uses_signed_whole_cells_and_preserves_fractional_eye() {
        let storage = Storage::new(128, 4, 64).unwrap();
        let base = (1_u64 << 36) as f64;
        let previous = DVec3::new(base + 127.75, -base + 0.125, -15.0);
        let current = DVec3::new(base + 128.25, -base - 0.25, -14.5);
        let (info, steps) = movement(storage, current, Some(previous));
        assert_eq!(info.eye[0], [0.25, 127.75, 113.5, 1.0]);
        assert_eq!(info.eye[3], [16.03125, 127.96875, 126.1875, 8.0]);
        assert_eq!(steps[0], [1, -1, 0, 0]);
        assert_eq!(steps[1], [1, -1, 0, 0]);
        assert_eq!(info.shape[3], 2);
        assert_eq!(movement(storage, current, None).0.shape[3], 1);
        assert_eq!(movement(storage, current, Some(current)).0.shape[3], 0);
        assert_eq!(
            movement(storage, current, Some(current + DVec3::X * 128.))
                .0
                .shape[3],
            1
        );
    }

    // The two equal-area altitude bands are centred at cos(theta)=0.25 and 0.75.
    fn visibility(up: Vec3, occupied: impl Fn(Vec3) -> bool) -> f32 {
        let reference = if up.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        let u = up.cross(reference).normalize();
        let v = up.cross(u);
        let mut open = 0;
        for i in 0..8 {
            let axis = if i & 1 == 0 { u } else { v };
            let sign = if i & 2 == 0 { 1. } else { -1. };
            let direction = if i < 4 {
                up * 0.25 + axis * (sign * 0.968_245_86)
            } else {
                let b = if i & 1 == 0 { v } else { -u };
                up * 0.75 + (axis + b) * (sign * 0.467_707_2)
            };
            let mut distance = 1;
            loop {
                if occupied(direction * distance as f32) {
                    break;
                }
                if distance >= 64 {
                    open += 1;
                    break;
                }
                let step = match distance {
                    1..=7 => 1,
                    8..=15 => 2,
                    16..=31 => 4,
                    _ => 8,
                };
                distance += step;
            }
        }
        open as f32 * 0.125
    }

    #[test]
    fn clipmap_open_plane_and_closed_box_on_all_cube_faces() {
        for up in [Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z] {
            assert!(visibility(up, |p| p.dot(up) < 0.) >= 0.95);
            assert_eq!(visibility(up, |p| p.abs().max_element() >= 2.), 0.);
            assert_eq!(visibility(up, |p| p.dot(up) > 64.), 1.);
        }
    }

    // A one-cell-wide tunnel. Black walls absorb four of the six outgoing
    // shares. The remaining two follow the same quantised Jacobi step as WGSL.
    fn lava(wall: Option<usize>) -> [f32; 8] {
        let mut field = [0_f32; 8];
        field[0] = 4.;
        for _ in 0..4 {
            let old = field;
            for x in 1..8 {
                if wall == Some(x) {
                    continue;
                }
                let light = (old[x - 1] + old.get(x + 1).copied().unwrap_or(0.)) / 6.;
                let code = ((light * 0.25).sqrt() * 255.).round() / 255.;
                field[x] = 4. * code * code;
            }
        }
        field
    }

    #[test]
    fn clipmap_emission_falls_monotonically_and_stops_at_solid_cells() {
        let field = lava(None);
        assert_eq!(field[0], 4.);
        assert!(field[..5].windows(2).all(|p| p[0] > p[1]));
        assert!(field[4] > 0.);
        let walled = lava(Some(3));
        assert!(walled[2] > 0.);
        assert_eq!(walled[3..], [0.; 5]);
    }

    #[test]
    fn clipmap_counts_quiet_frames_and_starts_over_after_any_change() {
        let mut quiet = 0;
        for frame in 1..300 {
            quiet = super::quiet_frames(quiet, 0);
            assert_eq!(quiet, frame.min(255));
        }
        for flags in [1, 2, 4, 6] {
            assert_eq!(super::quiet_frames(quiet, flags), 0);
        }
        // The shader waits for a whole cycle of its 16 phases after the last change.
        let source = include_str!("../shader/wgsl/voxel/clipmap.wgsl");
        assert!(source.contains("(clip.shape.w >> 8u) > 16u"));
    }

    #[test]
    fn clipmap_wgsl_has_a_single_texture_for_lighting_and_meter() {
        let lib = ShaderLibrary::builtin();
        let module = lib
            .validate("voxel/clipmap.wgsl", &ShaderTarget::baseline())
            .unwrap()
            .module;
        assert_eq!(module.entry_points.len(), CLIPMAP_PIPELINES);
        assert_eq!(CLIPMAP_FRAME_BYTES, 80);
        let names = module
            .entry_points
            .iter()
            .map(|e| e.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "cs_mark",
                "cs_clear",
                "cs_voxelize",
                "cs_ping",
                "cs_pong",
                "cs_publish"
            ]
        );
        let sampler = lib
            .validate("voxel/ambient_sample.wgsl", &ShaderTarget::baseline())
            .unwrap()
            .module;
        assert!(sampler.global_variables.is_empty());
        for name in ["e5_clip_linear", "e5_eye_visibility"] {
            assert!(
                sampler
                    .functions
                    .iter()
                    .any(|(_, f)| f.name.as_deref() == Some(name))
            );
        }
    }
}
