//! Native commands. The caller owns the opted-in device and queue submission.

use super::{
    Denoise, RayBudget, RayFrame, RayScene, RaySettings, RayUniform, ResidentMesh, Selection,
    bindings, denoise_library, library, select,
};
use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId, TransientId};
use crate::gpu::GpuContext;
use crate::material::MaterialTable;
use crate::scope::capture;
use crate::voxel::ChunkId;
use cp_core::math::DVec3;
use std::collections::BTreeMap;

fn invalid(reason: &'static str) -> FrameGraphError {
    FrameGraphError::InvalidSettings { reason }
}

/// Consecutive graph passes and the raw HDR pair declared for this frame.
#[derive(Clone, Copy, Debug)]
pub struct RayPasses {
    /// External commands bracketed by the graph timer.
    pub build: PassId,
    /// Area shadow queries and their raw visibility attachment.
    pub shadows: (PassId, TransientId),
    /// Diffuse queries and optional denoising of both raw results.
    pub diffuse: (PassId, TransientId),
}

/// Work for one camera in one frame.
#[derive(Clone, Copy, Debug)]
pub struct RayWork<'a> {
    /// All active resident meshes, prior to view culling.
    pub resident: &'a [ResidentMesh<'a>],
    /// Camera in the grid poses' reference frame, in metres.
    pub eye: DVec3,
    /// Monotonically increasing frame number.
    pub frame: u64,
    /// Maximum number of BLAS builds this frame.
    pub budget: usize,
    /// Query, refresh and filter options.
    pub settings: RaySettings,
}

/// Inputs shared by the native shadow and diffuse kernels.
#[derive(Clone, Copy, Debug)]
pub struct RayInputs<'a> {
    /// Current voxel frame.
    pub frame: &'a wgpu::Buffer,
    /// Reprojection matrices and exposure ratio, 160 bytes (GpuTaaFrame).
    pub taa: &'a wgpu::Buffer,
    /// Render-sized reversed depth.
    pub depth: &'a wgpu::TextureView,
    /// Render-sized octahedral normals.
    pub normal: &'a wgpu::TextureView,
    /// Render-sized velocity, with the voxel renderer's static sentinel.
    pub velocity: &'a wgpu::TextureView,
    /// Material id to linear albedo and emissive factor.
    pub materials: &'a MaterialTable,
    /// Moon, emissive factor and solar angular radius. Workload fields
    /// are overwritten from [RayWork] to match the actual dispatch.
    pub params: RayUniform,
    /// Force a history cut, e.g. after changing the reference frame.
    pub reset: bool,
}

/// Results for the current frame. The next recording may reuse these views.
#[derive(Clone, Debug)]
pub struct RayOutput {
    /// Rg solar and lunar visibility, A effective sample count (0 for missing).
    pub shadows: wgpu::TextureView,
    /// RGB pre-exposed incident diffuse radiance including visibility, with
    /// the primary albedo excluded. A is sky visibility (negative for missing).
    pub diffuse: wgpu::TextureView,
    /// Known GPU allocations, not including opaque driver storage.
    pub bytes: RayBudget,
    /// BLAS inputs waiting for the per-frame budget.
    pub deferred: usize,
}

type Pair = [wgpu::TextureView; 2];

#[derive(Debug)]
struct Targets {
    size: (u32, u32),
    history: Option<[Pair; 2]>,
    next: usize,
}

impl Targets {
    fn new(device: &wgpu::Device, size: (u32, u32), filter: bool) -> Self {
        let pair = || {
            std::array::from_fn(|_| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("ray lighting"),
                        size: wgpu::Extent3d {
                            width: size.0,
                            height: size.1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba16Float,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            })
        };
        Self {
            size,
            history: filter.then(|| [pair(), pair()]),
            next: 0,
        }
    }
}

#[derive(Debug)]
struct Build {
    blas: wgpu::Blas,
    size: wgpu::BlasTriangleGeometrySizeDescriptor,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
}

impl Build {
    fn entry(&self) -> wgpu::BlasBuildEntry<'_> {
        wgpu::BlasBuildEntry {
            blas: &self.blas,
            geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size: &self.size,
                vertex_buffer: &self.vertices,
                first_vertex: 0,
                vertex_stride: 12,
                index_buffer: Some(&self.indices),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }
    }
}

fn upload(gpu: &GpuContext, usage: wgpu::BufferUsages, bytes: &[u8]) -> wgpu::Buffer {
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ray input"),
        size: bytes.len() as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(&buffer, 0, bytes);
    buffer
}

struct SceneBindings {
    tlas: wgpu::Tlas,
    first_quad: wgpu::Buffer,
    surfaces: wgpu::Buffer,
}

#[derive(Debug)]
struct SurfaceBuffers {
    key: (u64, usize),
    first_quad: wgpu::Buffer,
    surfaces: wgpu::Buffer,
}

#[derive(Debug, Default)]
struct NativeCache {
    geometry: BTreeMap<ChunkId, wgpu::Blas>,
    tables: Option<SurfaceBuffers>,
}

fn build_scene(
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    scene: &RayScene,
    plan: &RayFrame,
    cache: &mut NativeCache,
    material_count: usize,
) -> Result<SceneBindings, FrameGraphError> {
    use wgpu::BufferUsages as U;
    cache.geometry.retain(|id, _| scene.geometry(*id).is_some());
    let mut builds = Vec::with_capacity(plan.builds.len());
    for id in &plan.builds {
        let mesh = scene
            .geometry(*id)
            .ok_or_else(|| invalid("missing ray build input"))?;
        let size = mesh.descriptor();
        let blas = gpu.device.create_blas(
            &wgpu::CreateBlasDescriptor {
                label: Some("chunk BLAS"),
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
                update_mode: wgpu::AccelerationStructureUpdateMode::Build,
            },
            wgpu::BlasGeometrySizeDescriptors::Triangles {
                descriptors: vec![size.clone()],
            },
        );
        cache.geometry.insert(*id, blas.clone());
        builds.push(Build {
            blas,
            size,
            vertices: upload(gpu, U::BLAS_INPUT, bytemuck::cast_slice(&mesh.vertices)),
            indices: upload(gpu, U::BLAS_INPUT, bytemuck::cast_slice(&mesh.indices)),
        });
    }
    let mut tlas = gpu.device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("local TLAS"),
        max_instances: (plan.instances.len() as u32).max(1),
        flags: wgpu::AccelerationStructureFlags::PREFER_FAST_BUILD,
        update_mode: wgpu::AccelerationStructureUpdateMode::Build,
    });
    for (index, instance) in plan.instances.iter().enumerate() {
        let blas = cache
            .geometry
            .get(&instance.chunk)
            .ok_or_else(|| invalid("missing ray BLAS"))?;
        tlas[index] = Some(instance.bind(blas));
    }
    let key = scene.surface_key(material_count);
    if cache.tables.as_ref().is_none_or(|tables| tables.key != key) {
        let mut surfaces = scene.surface_words(material_count).map_err(invalid)?;
        // A TLAS with no in-range instances still needs valid minimum bindings.
        let first_quad = if plan.quad_offsets.is_empty() {
            &[0_u32][..]
        } else {
            &plan.quad_offsets
        };
        if surfaces.is_empty() {
            surfaces.push([0, 0]);
        }
        cache.tables = Some(SurfaceBuffers {
            key,
            first_quad: upload(gpu, U::STORAGE, bytemuck::cast_slice(first_quad)),
            surfaces: upload(gpu, U::STORAGE, bytemuck::cast_slice(&surfaces)),
        });
    }
    let tables = cache
        .tables
        .as_ref()
        .ok_or_else(|| invalid("missing ray surface table"))?;
    let entries = builds.iter().map(Build::entry).collect::<Vec<_>>();
    encoder.build_acceleration_structures(&entries, [&tlas]);
    Ok(SceneBindings {
        tlas,
        first_quad: tables.first_quad.clone(),
        surfaces: tables.surfaces.clone(),
    })
}

fn bind<const N: usize>(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    slots: &[wgpu::BindGroupLayoutEntry; N],
    resources: [wgpu::BindingResource<'_>; N],
) -> wgpu::BindGroup {
    let entries: [_; N] = std::array::from_fn(|i| wgpu::BindGroupEntry {
        binding: slots[i].binding,
        resource: resources[i].clone(),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ray dispatch"),
        layout,
        entries: &entries,
    })
}

/// Native Vulkan ray queries. Only constructed for a fully opted-in device.
#[derive(Debug)]
pub struct NativeQueries {
    scene: RayScene,
    cache: NativeCache,
    targets: Option<Targets>,
    previous: Option<RaySettings>,
    query: [wgpu::BindGroupLayout; 2],
    filter: wgpu::BindGroupLayout,
    shadows: wgpu::ComputePipeline,
    diffuse: wgpu::ComputePipeline,
    denoise: wgpu::ComputePipeline,
}

impl NativeQueries {
    /// Two query kernels and one denoiser created at startup.
    pub const PIPELINE_COUNT: usize = 3;

    /// Create three compute pipelines on an existing device. This method
    /// never requests device features or enables experimental functionality.
    ///
    /// # Errors
    /// Unsupported or disabled queries, shader or pipeline errors.
    pub fn new(gpu: &GpuContext, requested: bool) -> Result<Self, RenderError> {
        if select(
            requested,
            gpu.caps.adapter.backend,
            gpu.caps.available_features,
        ) != Selection::Eligible
            || !gpu
                .device
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        {
            return Err(invalid("ray queries are unavailable or disabled").into());
        }
        let illumination = library().create_module(gpu, "ray_query/illumination.wgsl")?;
        let resolve = denoise_library().create_module(gpu, "denoise/resolve.wgsl")?;
        capture(gpu, "Vulkan ray pipelines", |device| {
            let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("ray layout"),
                    entries,
                })
            };
            let query = [false, true].map(|diffuse| layout(&bindings::query_pass_layout(diffuse)));
            let filter = layout(&bindings::denoise_layout());
            let kernel =
                |layout: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule, name: &str| {
                    let pipeline_layout =
                        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                            label: Some(name),
                            bind_group_layouts: &[Some(layout)],
                            immediate_size: 0,
                        });
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(name),
                        layout: Some(&pipeline_layout),
                        module,
                        entry_point: Some(name),
                        compilation_options: Default::default(),
                        cache: None,
                    })
                };
            Self {
                scene: RayScene::default(),
                cache: NativeCache::default(),
                targets: None,
                previous: None,
                shadows: kernel(&query[0], &illumination, "cs_rt_shadows"),
                diffuse: kernel(&query[1], &illumination, "cs_rt_diffuse"),
                denoise: kernel(&filter, &resolve, "cs_denoise"),
                query,
                filter,
            }
        })
    }

    /// Drop resident geometry and temporal state. Required after discarding
    /// a recorded command buffer instead of submitting it in order.
    pub fn invalidate(&mut self) {
        self.scene = RayScene::default();
        self.cache = NativeCache::default();
        self.targets = None;
        self.previous = None;
    }

    /// Encode BLAS updates, a fresh TLAS, both light queries and reconstruction
    /// as three graph passes. Call once per frame and submit in order.
    ///
    /// # Panics
    /// If either transient id does not belong to the supplied frame graph.
    ///
    /// # Errors
    /// Invalid geometry, unsupported limits, resource creation or encoding errors.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        passes: RayPasses,
        work: RayWork<'_>,
        inputs: RayInputs<'_>,
    ) -> Result<RayOutput, RenderError> {
        let result = self.encode(gpu, frame, passes, work, inputs);
        if result.is_err() {
            self.invalidate();
        }
        result
    }

    fn encode(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        passes: RayPasses,
        work: RayWork<'_>,
        inputs: RayInputs<'_>,
    ) -> Result<RayOutput, RenderError> {
        let size = inputs.depth.texture().size();
        let raw = [frame.view(passes.shadows.1), frame.view(passes.diffuse.1)];
        let extent = frame.transient_size(passes.shadows.1);
        if passes.shadows.1 == passes.diffuse.1
            || extent != frame.transient_size(passes.diffuse.1)
            || raw.iter().any(|v| {
                v.texture().format() != wgpu::TextureFormat::Rgba16Float
                    || !v.texture().usage().contains(
                        wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                    )
            })
        {
            return Err(invalid("invalid ray graph outputs").into());
        }
        if inputs.normal.texture().size() != size
            || inputs.velocity.texture().size() != size
            || inputs.params.moon.iter().any(|x| !x.is_finite())
            || inputs
                .params
                .moon_emission
                .iter()
                .any(|x| !x.is_finite() || *x < 0.)
            || !(0.0..=std::f32::consts::FRAC_PI_2).contains(&inputs.params.sampling[2])
            || !(0.0..=std::f32::consts::FRAC_PI_2).contains(&inputs.params.moon[3])
        {
            return Err(invalid("invalid ray light or G-buffer input").into());
        }
        let plan = self
            .scene
            .prepare(
                work.resident,
                work.eye,
                work.settings,
                work.frame,
                work.budget,
            )
            .map_err(invalid)?;
        let bytes = RayBudget::for_graph(
            &self.scene,
            &plan,
            work.settings,
            (size.width, size.height),
            extent,
            &gpu.device.limits(),
        )
        .map_err(invalid)?;
        let mode = match work.settings.denoise {
            Denoise::Off => 0,
            Denoise::Temporal => 1,
            Denoise::Spatiotemporal => 2,
        };
        let resized = self
            .targets
            .as_ref()
            .is_none_or(|t| t.size != bytes.size || t.history.is_some() != (mode != 0));
        if resized {
            self.targets = Some(capture(gpu, "ray textures", |device| {
                Targets::new(device, bytes.size, mode != 0)
            })?);
        }
        let reset = inputs.reset || resized || self.previous != Some(work.settings);
        let mut params = inputs.params;
        params.sampling = [
            work.settings.rays_per_pixel,
            work.settings.range_m,
            params.sampling[2],
            work.settings.resolution,
        ];
        params.control = [
            work.settings.bounces,
            work.frame as u32,
            mode,
            u32::from(reset),
        ];
        let scene = capture(gpu, "ray scene", |_| {
            frame.external_compute(passes.build, |encoder| {
                build_scene(
                    gpu,
                    encoder,
                    &self.scene,
                    &plan,
                    &mut self.cache,
                    inputs.materials.len(),
                )
            })?
        })??;
        self.scene.release_build_inputs(&plan);
        let targets = self.targets.as_mut().expect("ray targets prepared above");
        let pair = capture(
            gpu,
            "ray dispatch",
            |device| -> Result<Pair, FrameGraphError> {
                use wgpu::BindingResource::TextureView as View;
                let uniform = upload(
                    gpu,
                    wgpu::BufferUsages::UNIFORM,
                    bytemuck::bytes_of(&params),
                );
                let query = |index: usize| {
                    bind(
                        device,
                        &self.query[index],
                        &bindings::query_pass_layout(index == 1),
                        [
                            inputs.frame.as_entire_binding(),
                            uniform.as_entire_binding(),
                            scene.tlas.as_binding(),
                            View(inputs.depth),
                            View(inputs.normal),
                            inputs.materials.binding(),
                            scene.first_quad.as_entire_binding(),
                            scene.surfaces.as_entire_binding(),
                            View(&raw[index]),
                        ],
                    )
                };
                let (w, h) = (bytes.size.0.div_ceil(8), bytes.size.1.div_ceil(8));
                {
                    let group = query(0);
                    let mut pass = frame.begin_compute_pass(passes.shadows.0)?;
                    pass.set_pipeline(&self.shadows);
                    pass.set_bind_group(0, &group, &[]);
                    pass.dispatch_workgroups(w, h, 1);
                }
                let group = query(1);
                let mut pass = frame.begin_compute_pass(passes.diffuse.0)?;
                pass.set_pipeline(&self.diffuse);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(w, h, 1);
                let Some(history) = &targets.history else {
                    return Ok(raw);
                };
                // Storage writes belong only to the previous dispatch. The new
                // bind group samples raw results and writes the other history pair.
                let [old_shadow, old_diffuse] = &history[1 - targets.next];
                let [next_shadow, next_diffuse] = &history[targets.next];
                let denoise = bind(
                    device,
                    &self.filter,
                    &bindings::denoise_layout(),
                    [
                        inputs.frame.as_entire_binding(),
                        uniform.as_entire_binding(),
                        inputs.taa.as_entire_binding(),
                        View(inputs.depth),
                        View(inputs.normal),
                        View(inputs.velocity),
                        View(&raw[0]),
                        View(&raw[1]),
                        View(old_shadow),
                        View(old_diffuse),
                        View(next_shadow),
                        View(next_diffuse),
                    ],
                );
                pass.set_pipeline(&self.denoise);
                pass.set_bind_group(0, &denoise, &[]);
                pass.dispatch_workgroups(w, h, 1);
                let output = history[targets.next].clone();
                targets.next = 1 - targets.next;
                Ok(output)
            },
        )??;
        self.previous = Some(work.settings);
        let [shadows, diffuse] = pair;
        Ok(RayOutput {
            shadows,
            diffuse,
            bytes,
            deferred: plan.deferred,
        })
    }
}
