//! E5-only temporal resolve. The two pipelines share the same nine inputs.
use super::*;
use crate::shader::ShaderLibrary;
use wgpu::{ShaderStages as Stages, TextureSampleType as Sample, TextureViewDimension::D2};

#[derive(Debug)]
pub(crate) struct Resolve {
    layout: wgpu::BindGroupLayout,
    pub(crate) native: wgpu::RenderPipeline,
    pub(crate) scaled: wgpu::RenderPipeline,
}

fn entries() -> [wgpu::BindGroupLayoutEntry; 9] {
    let float = Sample::Float { filterable: false };
    [
        uniform_entry::<GpuFrame>(0, Stages::FRAGMENT),
        uniform_entry::<GpuTaaFrame>(1, Stages::FRAGMENT),
        texture_entry(2, float, D2),
        texture_entry(3, Sample::Depth, D2),
        texture_entry(4, Sample::Float { filterable: true }, D2),
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: Stages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        texture_entry(6, float, D2),
        texture_entry(7, float, D2),
        texture_entry(8, float, D2),
    ]
}

impl Resolve {
    pub(crate) fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let module = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/taa_e5.wgsl")?;
        capture(gpu, "E5 resolve", |device| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("E5 resolve"),
                entries: &entries(),
            });
            let stages = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("E5 resolve"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let build = |scaled: bool| {
                let targets = [Some(HISTORY_FORMAT.into()), Some(MATERIAL_FORMAT.into())];
                let entry = if scaled { "fs_taa_scaled" } else { "fs_taa_e5" };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&stages),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs_fullscreen"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &targets[..1 + usize::from(scaled)],
                    }),
                    depth_stencil: scaled.then_some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Always),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            Self {
                layout,
                native: build(false),
                scaled: build(true),
            }
        })
    }

    /// The order of these views is identical to transient_bindings on the universe path.
    pub(crate) fn groups(
        &self,
        gpu: &GpuContext,
        frame: &FrameBuffers,
        sampler: &wgpu::Sampler,
        views: &[wgpu::TextureView],
    ) -> Result<[wgpu::BindGroup; 2], RenderError> {
        use wgpu::BindingResource::{Sampler, TextureView as View};
        capture(gpu, "E5 resolve groups", |device| {
            [0usize, 1].map(|written| {
                bind_group(
                    device,
                    "E5 resolve",
                    &self.layout,
                    &[
                        frame.frame.as_entire_binding(),
                        frame.taa.as_entire_binding(),
                        View(&views[5]),
                        View(&views[3]),
                        View(&views[9 - written]),
                        Sampler(sampler),
                        View(&views[7]),
                        View(&views[0]),
                        View(&views[2]),
                    ],
                )
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_resolve_layout_uses_nonfilterable_gbuffer_and_filterable_history() {
        let list = entries();
        for (binding, e) in list.iter().enumerate() {
            assert_eq!(e.binding as usize, binding);
            assert_eq!(e.visibility, Stages::FRAGMENT);
        }
        for i in [2, 4, 6, 7, 8] {
            let wgpu::BindingType::Texture { sample_type, .. } = list[i].ty else {
                panic!("texture expected")
            };
            assert_eq!(sample_type, Sample::Float { filterable: i == 4 });
        }
    }
}
