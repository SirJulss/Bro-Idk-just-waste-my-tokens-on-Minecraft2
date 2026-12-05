//! Preserve non-finite final map pixels before conversion to the eight-bit difference image.
use super::{SIZE, failure};
use crate::Failure;
use cp_render::{
    gpu::GpuContext,
    headless::{HeadlessTarget, RgbaImage},
    scope::capture,
    wgpu,
};

const PACK: &str = "
@group(0) @binding(0) var source: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) v:u32)->@builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(f32((v<<1u)&2u),f32(v&2u))*2.0-1.0,0.0,1.0);
}
@fragment fn fragment(@builtin(position) p:vec4<f32>)->@location(0) vec4<f32> {
    let c = textureLoad(source,vec2<i32>(p.xy),0);
    let exponents = bitcast<vec4<u32>>(c) & vec4<u32>(0x7f800000u);
    return vec4<f32>(c.rgb, select(1.0,0.0,any(exponents == vec4<u32>(0x7f800000u))));
}";
pub(super) struct FloatTarget {
    pub view: wgpu::TextureView,
    pack: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
}
impl FloatTarget {
    pub fn new(gpu: &GpuContext, output: &HeadlessTarget) -> Result<Self, Failure> {
        let module = cp_render::shader::create_shader_module(gpu, "E4 finite pixel check", PACK)
            .map_err(failure)?;
        capture(gpu, "E4 floating map target", |d| {
            let view = d
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("E4 map"),
                    size: wgpu::Extent3d {
                        width: SIZE.0,
                        height: SIZE.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let pack = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("E4 finite mask"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    targets: &[Some(output.format().into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pack.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            Self { view, pack, group }
        })
        .map_err(failure)
    }
    pub fn image(&self, gpu: &GpuContext, target: &HeadlessTarget) -> Result<RgbaImage, Failure> {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target.view(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pack);
            pass.set_bind_group(0, &self.group, &[]);
            pass.draw(0..3, 0..1);
        }
        target.encode_readback(&mut enc);
        gpu.queue.submit([enc.finish()]);
        target.read_pixels(gpu).map_err(failure)
    }
}
