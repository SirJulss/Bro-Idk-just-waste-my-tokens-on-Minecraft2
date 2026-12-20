use super::library::LIBRARY;
use crate::{RenderError, gpu::GpuContext, scope::capture};

pub(super) struct Pipelines {
    pub layout: wgpu::BindGroupLayout,
    pub background: wgpu::RenderPipeline,
    pub diffuse: wgpu::RenderPipeline,
    pub panorama: wgpu::RenderPipeline,
    pub stars: wgpu::RenderPipeline,
    pub points: wgpu::RenderPipeline,
    pub clamp_stars: wgpu::RenderPipeline,
    pub clamp_points: wgpu::RenderPipeline,
}

impl Pipelines {
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        use wgpu::*;
        let splat = LIBRARY.create_module(gpu, "sky/splat.wgsl")?;
        let sky = LIBRARY.create_module(gpu, "sky/background.wgsl")?;
        capture(gpu, "sky pipelines", |device| {
            let entry = |binding, visibility, ty| BindGroupLayoutEntry {
                binding,
                visibility,
                ty,
                count: None,
            };
            let texture = |binding, sample_type, view_dimension| {
                entry(
                    binding,
                    if binding == 1 {
                        ShaderStages::FRAGMENT | ShaderStages::COMPUTE
                    } else {
                        ShaderStages::FRAGMENT
                    },
                    BindingType::Texture {
                        sample_type,
                        view_dimension,
                        multisampled: false,
                    },
                )
            };
            let float = TextureSampleType::Float { filterable: true };
            let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("sky frame"),
                entries: &[
                    entry(
                        0,
                        ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
                        BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: BufferSize::new(size_of::<super::Uniforms>() as u64),
                        },
                    ),
                    texture(
                        1,
                        TextureSampleType::Float { filterable: false },
                        TextureViewDimension::D2,
                    ),
                    texture(2, TextureSampleType::Depth, TextureViewDimension::D2),
                    texture(3, float, TextureViewDimension::D2),
                    texture(4, float, TextureViewDimension::D3),
                    entry(
                        5,
                        ShaderStages::FRAGMENT,
                        BindingType::Sampler(SamplerBindingType::Filtering),
                    ),
                ],
            });
            let stages = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("sky"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let make = |module: &ShaderModule,
                        vs,
                        fs,
                        buffers: &[Option<VertexBufferLayout<'_>>],
                        strip,
                        blend| {
                device.create_render_pipeline(&RenderPipelineDescriptor {
                    label: Some(vs),
                    layout: Some(&stages),
                    vertex: VertexState {
                        module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers,
                    },
                    primitive: PrimitiveState {
                        topology: if strip {
                            PrimitiveTopology::TriangleStrip
                        } else {
                            PrimitiveTopology::TriangleList
                        },
                        ..Default::default()
                    },
                    fragment: Some(FragmentState {
                        module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets: &[Some(ColorTargetState {
                            format: TextureFormat::Rgba16Float,
                            blend,
                            write_mask: ColorWrites::ALL,
                        })],
                    }),
                    multisample: Default::default(),
                    depth_stencil: None,
                    multiview_mask: None,
                    cache: None,
                })
            };
            let blend = |operation| {
                Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation,
                    },
                    alpha: BlendComponent::REPLACE,
                })
            };
            let star_layout = VertexBufferLayout {
                array_stride: size_of::<super::StarVertex>() as u64,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![0=>Float32x3,1=>Float32x3],
            };
            let star_buffers = [Some(star_layout)];
            Self {
                background: make(&sky, "fullscreen", "background", &[], false, None),
                diffuse: make(
                    &sky,
                    "panorama_vertex",
                    "diffuse_background",
                    &[],
                    false,
                    None,
                ),
                panorama: make(
                    &sky,
                    "panorama_vertex",
                    "panorama_fragment",
                    &[],
                    false,
                    None,
                ),
                stars: make(
                    &splat,
                    "star_vertex",
                    "splat_fragment",
                    &star_buffers,
                    true,
                    blend(BlendOperation::Add),
                ),
                points: make(
                    &splat,
                    "point_vertex",
                    "splat_fragment",
                    &[],
                    true,
                    blend(BlendOperation::Add),
                ),
                clamp_stars: make(
                    &splat,
                    "star_vertex",
                    "limit_hdr",
                    &star_buffers,
                    true,
                    blend(BlendOperation::Min),
                ),
                clamp_points: make(
                    &splat,
                    "point_vertex",
                    "limit_hdr",
                    &[],
                    true,
                    blend(BlendOperation::Min),
                ),
                layout,
            }
        })
    }
}
