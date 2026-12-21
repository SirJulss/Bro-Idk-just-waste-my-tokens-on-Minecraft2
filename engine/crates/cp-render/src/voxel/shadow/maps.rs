//! Resident caster list and persistent depth/foliage arrays (LICHT §4.1).

use super::fit::CascadeCache;
use super::{SHADOW_FRAME_BYTES, ShadowView};
use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId};
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::settings::RenderSettings;
use crate::shader::ShaderLibrary;
use crate::voxel::{DEPTH_FORMAT, GpuDrawItem, GpuFrame, GpuObject};

const FOLIAGE: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const ARG_BYTES: u64 = 20;
const BUCKET_BYTES: u64 = 8;

fn array_shape(s: RenderSettings) -> (u32, u32) {
    if s.cascades == 0 {
        (1, 1)
    } else {
        (s.shadow_size, s.cascades)
    }
}

/// One array pair and a deterministic list of indirect draws per cascade.
/// The last layer survives frames on which its update is skipped.
#[derive(Debug)]
pub struct ShadowMaps {
    /// Depth32Float reversed-Z array, sampled by lighting and atmosphere.
    pub depth: wgpu::TextureView,
    /// R8Unorm foliage flag of the nearest caster, one slice per cascade.
    pub foliage: wgpu::TextureView,
    /// The current light-space projections and sun or planetshine direction.
    pub uniform: wgpu::Buffer,
    settings: RenderSettings,
    casters: Option<Casters>,
}

/// The renderer builds these programs once on raster devices, including
/// when the selected quality tier starts with all cascades turned off.
#[derive(Debug)]
struct Casters {
    layers: Vec<(wgpu::TextureView, wgpu::TextureView)>,
    cull: wgpu::ComputePipeline,
    inputs: [wgpu::Buffer; 3],
    cull_bindings: wgpu::BindGroup,
    draw: wgpu::RenderPipeline,
    draw_bindings: wgpu::BindGroup,
    args: wgpu::Buffer,
    buckets: wgpu::Buffer,
    capacity: u32,
    first_instance: bool,
    cache: CascadeCache,
    updated: u32,
    item_count: u32,
}

fn validate_placeholder(settings: RenderSettings) -> Result<(), RenderError> {
    settings.validate().map_err(invalid)?;
    if settings.cascades != 0 {
        return Err(invalid("query bindings cannot render cascades").into());
    }
    Ok(())
}

fn invalid(reason: &'static str) -> FrameGraphError {
    FrameGraphError::InvalidSettings { reason }
}

fn shadow_uniform(device: &wgpu::Device) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shadow frame"),
        size: SHADOW_FRAME_BYTES,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl ShadowMaps {
    pub(crate) fn invalidate_casters(&mut self) {
        if let Some(casters) = &mut self.casters {
            casters.cache = CascadeCache::default();
        }
    }

    /// Keep the common receiver layout on ray-query devices. The WGSL count
    /// stays zero in the zero-initialised frame, with two valid array views.
    pub(crate) fn placeholder(
        gpu: &GpuContext,
        settings: RenderSettings,
    ) -> Result<Self, RenderError> {
        validate_placeholder(settings)?;
        capture(gpu, "E5 shadow bindings", |device| {
            let (depth, foliage, _) = texture_arrays(device, settings);
            Self {
                uniform: shadow_uniform(device),
                depth,
                foliage,
                settings,
                casters: None,
            }
        })
    }

    /// Bytes of both array textures and the owned uniform and draw lists.
    /// Disabled shadows retain one placeholder texel per array.
    pub fn bytes(&self) -> u64 {
        self.target_bytes() + self.buffer_bytes()
    }

    /// Persistent Depth32Float and R8Unorm array sizes in bytes.
    pub fn target_bytes(&self) -> u64 {
        let (side, layers) = array_shape(self.settings);
        u64::from(side).pow(2) * u64::from(layers) * 5
    }

    /// Indirect commands, per-draw buckets and the shadow uniform in bytes.
    pub fn buffer_bytes(&self) -> u64 {
        self.uniform.size()
            + self
                .casters
                .as_ref()
                .map_or(0, |c| c.args.size() + c.buckets.size())
    }

    /// Allocate the arrays, caster lists and pipelines. The G-buffer pipeline
    /// provides the existing geometry and block-texture layouts.
    ///
    /// # Errors
    /// Invalid or unsupported configurations, shader errors, allocation failures.
    pub fn new(
        gpu: &GpuContext,
        settings: RenderSettings,
        gbuffer: &wgpu::RenderPipeline,
        frame: &wgpu::Buffer,
        items: &wgpu::Buffer,
        objects: &wgpu::Buffer,
    ) -> Result<Self, RenderError> {
        let capacity = items.size() / size_of::<GpuDrawItem>() as u64;
        let slots = validate(gpu, settings, capacity)?;
        let library = ShaderLibrary::builtin();
        let cs = library.create_module(gpu, "voxel/shadow_cull.wgsl")?;
        let geometry = library.create_module(gpu, "voxel/shadow.wgsl")?;
        capture(gpu, "E5 shadow maps", |device| {
            let uniform = shadow_uniform(device);
            let (args, buckets) = draw_lists(device, slots);
            let (depth, foliage, layers) = texture_arrays(device, settings);
            let (cull, cull_bindings) = caster_pipeline(
                device,
                &cs,
                [frame, items, objects, &uniform, &args, &buckets],
            );
            let (draw, draw_bindings) = map_pipeline(device, &geometry, gbuffer, &uniform);
            Self {
                depth,
                foliage,
                uniform,
                settings,
                casters: Some(Casters {
                    inputs: [frame.clone(), items.clone(), objects.clone()],
                    layers,
                    cull,
                    cull_bindings,
                    draw,
                    draw_bindings,
                    args,
                    buckets,
                    capacity: capacity as u32,
                    first_instance: device
                        .features()
                        .contains(wgpu::Features::INDIRECT_FIRST_INSTANCE),
                    cache: CascadeCache::default(),
                    updated: 0,
                    item_count: 0,
                }),
            }
        })
    }

    /// Apply a governor or tier change without recompiling either pipeline.
    /// Range and cadence changes reuse all allocations. Only array shape changes
    /// replace the sampled views. Zero cascades retain a one-texel placeholder.
    ///
    /// # Errors
    /// Invalid or unsupported configurations, or allocation failures. The old
    /// bindings stay valid on error.
    pub fn set_settings(
        &mut self,
        gpu: &GpuContext,
        settings: RenderSettings,
    ) -> Result<(), RenderError> {
        let Some(casters) = &mut self.casters else {
            validate_placeholder(settings)?;
            self.settings = settings;
            return Ok(());
        };
        let slots = validate(gpu, settings, u64::from(casters.capacity))?;
        let resized = array_shape(settings) != array_shape(self.settings);
        if resized {
            let (textures, lists) = capture(gpu, "resize shadows", |device| {
                let textures = texture_arrays(device, settings);
                let lists = (settings.cascades != self.settings.cascades).then(|| {
                    let (args, buckets) = draw_lists(device, slots);
                    let [frame, items, objects] = &casters.inputs;
                    let group = caster_bindings(
                        device,
                        &casters.cull.get_bind_group_layout(0),
                        [frame, items, objects, &self.uniform, &args, &buckets],
                    );
                    (args, buckets, group)
                });
                (textures, lists)
            })?;
            (self.depth, self.foliage, casters.layers) = textures;
            if let Some((args, buckets, group)) = lists {
                casters.args = args;
                casters.buckets = buckets;
                casters.cull_bindings = group;
            }
        }
        if resized || self.settings.shadow_range_m != settings.shadow_range_m {
            casters.cache = CascadeCache::default();
        }
        if settings.cascades == 0 && self.settings.cascades != 0 {
            gpu.queue
                .write_buffer(&self.uniform, 0, &[0; SHADOW_FRAME_BYTES as usize]);
        }
        casters.updated = 0;
        self.settings = settings;
        Ok(())
    }

    /// Cull every resident item against each light volume that will be updated.
    /// The item count must match the renderer's GpuFrame for this frame.
    ///
    /// # Errors
    /// Invalid view or pass order.
    pub fn record_cull(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        view: ShadowView<'_>,
    ) -> Result<(), RenderError> {
        let casters = self
            .casters
            .as_mut()
            .ok_or_else(|| invalid("missing raster casters"))?;
        let (w, h) = frame.output_size();
        let mut data = casters
            .cache
            .prepare(
                self.settings,
                view,
                w as f32 / h as f32,
                frame.index(),
                casters.capacity,
            )
            .map_err(invalid)?;
        if !casters.first_instance {
            data.control[3] |= 4;
        }
        let mut compute = frame.begin_compute_pass(pass)?;
        casters.updated = data.control[1];
        casters.item_count = view.item_count;
        gpu.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&data));
        if casters.item_count > 0 {
            compute.set_pipeline(&casters.cull);
            compute.set_bind_group(0, &casters.cull_bindings, &[]);
            compute.dispatch_workgroups(casters.item_count.div_ceil(64), casters.updated, 1);
        }
        Ok(())
    }

    /// Render each updated layer into disjoint depth and foliage views. One
    /// logical graph pass times the first begin through the last end.
    ///
    /// # Errors
    /// Invalid pass order or recording without a prepared view.
    pub fn record_maps(
        &self,
        frame: &mut Frame<'_>,
        pass: PassId,
        geometry: &wgpu::BindGroup,
        textures: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
    ) -> Result<(), RenderError> {
        self.record_with_trees(frame, pass, geometry, textures, indices, None)
    }

    pub(crate) fn record_with_trees(
        &self,
        frame: &mut Frame<'_>,
        pass: PassId,
        geometry: &wgpu::BindGroup,
        textures: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
        trees: Option<&crate::voxel::pipelines::trees::Trees>,
    ) -> Result<(), RenderError> {
        let casters = self
            .casters
            .as_ref()
            .ok_or_else(|| invalid("missing raster casters"))?;
        if casters.updated == 0 {
            return Err(invalid("missing shadow cull").into());
        }
        for layer in 0..casters.updated {
            let (depth, foliage) = &casters.layers[layer as usize];
            let mut draw = frame.begin_layer_pass(
                pass,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: foliage,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                },
                layer,
                casters.updated,
            )?;
            draw.set_bind_group(0, geometry, &[]);
            draw.set_bind_group(1, textures, &[]);
            if let Some(trees) = trees {
                trees.draw(&mut draw, Some(layer));
            }
            if casters.item_count == 0 {
                continue;
            }
            draw.set_pipeline(&casters.draw);
            draw.set_bind_group(2, &casters.draw_bindings, &[]);
            draw.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            let first = u64::from(layer) * u64::from(casters.capacity);
            if casters.first_instance {
                draw.set_vertex_buffer(0, casters.buckets.slice(..));
                draw.multi_draw_indexed_indirect(
                    &casters.args,
                    first * ARG_BYTES,
                    casters.item_count,
                );
            } else {
                // With first_instance fixed to zero, point vertex buffer 0
                // directly at each item's bucket (also works on DX12).
                for offset in 0..u64::from(casters.item_count) {
                    let slot = first + offset;
                    draw.set_vertex_buffer(
                        0,
                        casters
                            .buckets
                            .slice(slot * BUCKET_BYTES..(slot + 1) * BUCKET_BYTES),
                    );
                    draw.draw_indexed_indirect(&casters.args, slot * ARG_BYTES);
                }
            }
        }
        Ok(())
    }
}

fn buffer_binding(ty: wgpu::BufferBindingType, bytes: u64) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: wgpu::BufferSize::new(bytes),
    }
}

fn caster_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    buffers: [&wgpu::Buffer; 6],
) -> (wgpu::ComputePipeline, wgpu::BindGroup) {
    use wgpu::BufferBindingType::{Storage, Uniform};
    let label = Some("shadow cull");
    let types = [
        buffer_binding(Uniform, size_of::<GpuFrame>() as u64),
        buffer_binding(Storage { read_only: true }, size_of::<GpuDrawItem>() as u64),
        buffer_binding(Storage { read_only: true }, size_of::<GpuObject>() as u64),
        buffer_binding(Uniform, SHADOW_FRAME_BYTES),
        buffer_binding(Storage { read_only: false }, ARG_BYTES),
        buffer_binding(Storage { read_only: false }, BUCKET_BYTES),
    ];
    let entries: [_; 6] = std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
        binding: i as u32,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: types[i],
        count: None,
    });
    let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label,
        entries: &entries,
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label,
        bind_group_layouts: &[Some(&group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label,
        layout: Some(&layout),
        module: shader,
        entry_point: Some("cs_shadow_cull"),
        compilation_options: Default::default(),
        cache: None,
    });
    let group = caster_bindings(device, &group_layout, buffers);
    (pipeline, group)
}

fn map_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    gbuffer: &wgpu::RenderPipeline,
    uniform: &wgpu::Buffer,
) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
    let label = Some("shadow maps");
    let light = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: buffer_binding(wgpu::BufferBindingType::Uniform, SHADOW_FRAME_BYTES),
            count: None,
        }],
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label,
        layout: &light,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label,
        bind_group_layouts: &[
            Some(&gbuffer.get_bind_group_layout(0)),
            Some(&gbuffer.get_bind_group_layout(1)),
            Some(&light),
        ],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_shadow"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: BUCKET_BYTES,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Uint32x2,
                    offset: 0,
                    shader_location: 0,
                }],
            })],
        },
        primitive: wgpu::PrimitiveState {
            unclipped_depth: device
                .features()
                .contains(wgpu::Features::DEPTH_CLIP_CONTROL),
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::Greater),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_shadow"),
            compilation_options: Default::default(),
            targets: &[Some(FOLIAGE.into())],
        }),
        multiview_mask: None,
        cache: None,
    });
    (pipeline, group)
}

fn validate(gpu: &GpuContext, settings: RenderSettings, capacity: u64) -> Result<u64, RenderError> {
    settings.validate().map_err(invalid)?;
    let limits = gpu.device.limits();

    if capacity == 0
        || capacity >= 1 << 29
        || settings.cascades > limits.max_texture_array_layers
        || (settings.cascades > 0 && settings.shadow_size < 4)
        || array_shape(settings).0 > limits.max_texture_dimension_2d
        || capacity.div_ceil(64) > u64::from(limits.max_compute_workgroups_per_dimension)
    {
        return Err(invalid("unsupported shadow cascade size or item count").into());
    }
    let slots = (capacity * u64::from(settings.cascades)).max(1);
    if slots * ARG_BYTES > limits.max_storage_buffer_binding_size
        || slots * ARG_BYTES > limits.max_buffer_size
    {
        return Err(invalid("shadow draw list exceeds device limits").into());
    }
    Ok(slots)
}

fn draw_lists(device: &wgpu::Device, slots: u64) -> (wgpu::Buffer, wgpu::Buffer) {
    let buffer = |label, size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    use wgpu::BufferUsages as U;
    let args = buffer(
        "shadow draws",
        slots * ARG_BYTES,
        U::STORAGE | U::INDIRECT | U::COPY_SRC,
    );
    let buckets = buffer(
        "shadow buckets",
        slots * BUCKET_BYTES,
        U::STORAGE | U::VERTEX,
    );
    (args, buckets)
}

type LayerViews = Vec<(wgpu::TextureView, wgpu::TextureView)>;

fn texture_arrays(
    device: &wgpu::Device,
    settings: RenderSettings,
) -> (wgpu::TextureView, wgpu::TextureView, LayerViews) {
    let (side, count) = array_shape(settings);
    let array = |label, format| {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: count,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let depth = array("shadow depths", DEPTH_FORMAT);
    let foliage = array("shadow foliage", FOLIAGE);
    let layers = (0..count)
        .map(|i| {
            let view = wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: i,
                array_layer_count: Some(1),
                ..Default::default()
            };
            (depth.create_view(&view), foliage.create_view(&view))
        })
        .collect();
    let array_view = wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    };
    (
        depth.create_view(&array_view),
        foliage.create_view(&array_view),
        layers,
    )
}

fn caster_bindings(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffers: [&wgpu::Buffer; 6],
) -> wgpu::BindGroup {
    let label = Some("shadow cull");
    let entries: [_; 6] = std::array::from_fn(|i| wgpu::BindGroupEntry {
        binding: i as u32,
        resource: buffers[i].as_entire_binding(),
    });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label,
        layout,
        entries: &entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_rt_placeholder_keeps_only_the_one_texel_arrays_and_refuses_raster_settings() {
        let disabled = RenderSettings {
            tier: Some(crate::settings::Tier::High),
            shadow_range_m: 384.,
            far_cascade_period: 2,
            ..Default::default()
        };
        validate_placeholder(disabled).unwrap();
        assert_eq!(array_shape(disabled), (1, 1));
        assert_eq!(SHADOW_FRAME_BYTES, 432);
        let enabled = RenderSettings {
            cascades: 3,
            shadow_size: 2048,
            ..disabled
        };
        enabled.validate().unwrap();
        assert!(validate_placeholder(enabled).is_err());
    }

    #[test]
    fn shadow_storage_keeps_minimal_disabled_arrays_and_ignores_governors() {
        let off = RenderSettings {
            tier: Some(crate::settings::Tier::Low),
            ..Default::default()
        };
        assert_eq!(array_shape(off), (1, 1));
        let on = RenderSettings {
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            ..off
        };
        assert_eq!(array_shape(on), (2048, 3));
        assert_eq!(
            array_shape(RenderSettings {
                shadow_range_m: 192.,
                far_cascade_period: 2,
                ..on
            }),
            array_shape(on)
        );
    }
}
