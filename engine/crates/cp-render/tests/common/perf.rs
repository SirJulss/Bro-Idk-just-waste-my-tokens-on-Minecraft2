//! Optional A/B input: CP_E4_REFERENCE points at cp-render/src in the reference checkout.
use super::cp_render::{gpu::GpuContext, shader, wgpu};
use std::{collections::BTreeMap, path::PathBuf};

pub fn reference(program: &str) -> Option<String> {
    reference_from("CP_E4_REFERENCE", program)
}

pub fn reference_from(variable: &str, program: &str) -> Option<String> {
    let root = PathBuf::from(std::env::var_os(variable)?);
    let mut files = BTreeMap::new();
    for (dir, folder) in [
        ("shader/wgsl/common", "common"),
        ("shader/wgsl/universe", "universe"),
        ("shader/wgsl/voxel", "voxel"),
        ("shader/wgsl/sky", "sky"),
        ("sky/wgsl", "sky"),
    ] {
        for path in std::fs::read_dir(root.join(dir)).expect("reference WGSL directory") {
            let path = path.expect("reference shader").path();
            let key = format!(
                "{folder}/{}",
                path.file_name().expect("shader filename").to_string_lossy()
            );
            files.insert(
                key,
                std::fs::read_to_string(path).expect("reference WGSL source"),
            );
        }
    }
    Some(
        shader::preprocess(program, |key| files.get(key).map(String::as_str))
            .expect("preprocess reference shader")
            .text()
            .into(),
    )
}

pub fn fullscreen(
    gpu: &GpuContext,
    src: &str,
    vs: &str,
    fs: &str,
    groups: &[Option<&wgpu::BindGroupLayout>],
) -> wgpu::RenderPipeline {
    let module = shader::create_shader_module(gpu, fs, src).expect("valid comparison shader");
    let layout = (!groups.is_empty()).then(|| {
        gpu.device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("A/B comparison"),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
    });
    super::cp_render::scope::capture(gpu, fs, |device| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(fs),
            layout: layout.as_ref(),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: (fs == "fs_lighting").then_some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            operation: wgpu::BlendOperation::Min,
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::One,
                        },
                        alpha: wgpu::BlendComponent::REPLACE,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            multisample: Default::default(),
            depth_stencil: None,
            multiview_mask: None,
            cache: None,
        })
    })
    .expect("valid comparison pipeline")
}

pub fn summary(mut samples: Vec<f64>) -> [f64; 2] {
    assert_eq!(samples.len(), 100);
    assert!(samples.iter().all(|t| t.is_finite() && *t > 0.));
    samples.sort_by(f64::total_cmp);
    [(samples[49] + samples[50]) * 0.5, samples[98]]
}
