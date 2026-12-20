//! Write known fixture values in the production attachment formats.
//! Filtering itself goes through SoftPass and its normal frame graph.
use super::super::{GpuContext, capture, failure, readback, upload, validate, wgpu};
use super::{Case, Failure, H, LightFrame, SIZE, SoftPixel, W, setup_shader};
use cp_render::{
    frame_graph::{FrameGraph, FrameGraphDesc, PassId},
    post::{SoftInputs, SoftPass},
    shader::create_shader_module,
    voxel::{ALBEDO_FORMAT, DEPTH_FORMAT, HDR_FORMAT, MATERIAL_FORMAT},
};

const EXTENT: wgpu::Extent3d = wgpu::Extent3d {
    width: SIZE.0,
    height: SIZE.1,
    depth_or_array_layers: 1,
};

struct Attachments {
    inputs: [wgpu::TextureView; 4],
    depth: wgpu::TextureView,
    target: wgpu::Texture,
    output: wgpu::TextureView,
    light: wgpu::Buffer,
}

pub(super) struct Fixture {
    a: Attachments,
    blur: SoftPass,
    graph: FrameGraph,
    pass: PassId,
}

pub(super) fn data(pixels: &[SoftPixel]) -> Vec<u8> {
    pixels
        .iter()
        .flat_map(|p| {
            p.scene.into_iter().chain([
                p.depth,
                f32::from(p.fade),
                f32::from(p.material_b),
                p.aerial[0],
            ])
        })
        .flat_map(f32::to_le_bytes)
        .collect()
}

fn words(light: &LightFrame) -> Vec<u8> {
    [
        light.sizes,
        light.frame,
        light.shadows,
        light.ambient,
        light.volume,
        light.limb,
        light.features,
        light.ranges.map(f32::to_bits),
    ]
    .into_iter()
    .flatten()
    .flat_map(u32::to_le_bytes)
    .collect()
}

impl Fixture {
    pub fn new(
        gpu: &GpuContext,
        pixels: &[SoftPixel],
        light: &LightFrame,
    ) -> Result<Self, Failure> {
        let source = setup_shader();
        validate(&source)?;
        let shader = create_shader_module(gpu, "G1 C25 setup", &source).map_err(failure)?;
        let a = capture(gpu, "G1 C25 fixture", |d| {
            let inputs = upload(gpu, &data(pixels), wgpu::BufferUsages::STORAGE);
            let formats = [
                HDR_FORMAT,
                ALBEDO_FORMAT,
                MATERIAL_FORMAT,
                wgpu::TextureFormat::Rgba8Unorm,
            ];
            let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("G1 C25 attachment fill"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_fixture"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_fixture"),
                    targets: &formats.map(|f| Some(f.into())),
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: inputs.as_entire_binding(),
                }],
            });
            let texture = |format, usage| {
                d.create_texture(&wgpu::TextureDescriptor {
                    label: Some("G1 C25 fixture attachment"),
                    size: EXTENT,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
            let sampled = |f| {
                texture(
                    f,
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                )
                .create_view(&Default::default())
            };
            let inputs = formats.map(sampled);
            let depth = sampled(DEPTH_FORMAT);
            let target = texture(
                HDR_FORMAT,
                wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            );
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let attachments = inputs.each_ref().map(|view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })
                });
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &attachments,
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            gpu.queue.submit([enc.finish()]);
            let output = target.create_view(&Default::default());
            let light = upload(gpu, &words(light), wgpu::BufferUsages::UNIFORM);
            Attachments {
                inputs,
                depth,
                target,
                output,
                light,
            }
        })
        .map_err(failure)?;
        let mut desc = FrameGraphDesc::new();
        let pass = desc.compute_pass("soft", &[], &[]);
        Ok(Self {
            a,
            blur: SoftPass::new(gpu).map_err(failure)?,
            graph: FrameGraph::new(gpu, desc, SIZE).map_err(failure)?,
            pass,
        })
    }

    pub fn run(&mut self, gpu: &GpuContext, case: Case) -> Result<Vec<u8>, Failure> {
        let [scene, albedo, material, aerial] = &self.a.inputs;
        let mut frame = self.graph.begin_frame(gpu).map_err(failure)?;
        self.blur
            .record(
                gpu,
                &mut frame,
                self.pass,
                SoftInputs {
                    light: &self.a.light,
                    scene,
                    albedo,
                    material,
                    depth: &self.a.depth,
                    aerial: Some(aerial),
                    bloom: None,
                    target: &self.a.output,
                },
                case.settings(),
            )
            .map_err(failure)?;
        frame.submit().map_err(failure)?;
        // 32 RGBA16F texels occupy exactly one aligned 256-byte row.
        readback(gpu, (W * H * 8) as u64, |enc, dest| {
            enc.copy_texture_to_buffer(
                self.a.target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: dest,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(SIZE.0 * 8),
                        rows_per_image: Some(SIZE.1),
                    },
                },
                EXTENT,
            );
        })
    }
}

/// All fixture inputs and their convex combinations are in [0,1].
/// Negative or nonfinite output is invalid, regardless of the marker.
pub(super) fn decode(bytes: &[u8]) -> Result<Vec<[f32; 4]>, Failure> {
    if bytes.len() != W * H * 8 {
        return Err(Failure::new("invalid C25 readback length"));
    }
    let mut result = Vec::with_capacity(W * H);
    for texel in bytes.as_chunks::<8>().0 {
        let mut rgb = [0.; 4];
        for (&c, v) in texel.as_chunks::<2>().0.iter().zip(&mut rgb) {
            let h = u16::from_le_bytes(c);
            if h > 0x3c00 {
                return Err(Failure::new("C25 output outside the fixture range"));
            }
            *v = if h < 1024 {
                f32::from(h) / 16_777_216.
            } else {
                f32::from_bits((u32::from(h) << 13) + (112 << 23))
            };
        }
        result.push(rgb);
    }
    Ok(result)
}
