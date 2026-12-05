//! H-F1 through the public renderer. A wall covers the central strip. The mock
//! writes T from its depth, paints red sky through T, then a blue rectangle at
//! a depth behind the wall on the bottom half of the image.
use cp_core::{
    face::Face,
    ids::MaterialId,
    math::{DVec3, IAabb, IVec3},
    quad::PackedQuad,
};
use cp_render::{
    RenderError,
    extension::{ExtrasContext, FrameExtras},
    gpu::{GpuContext, GpuError, GpuOptions},
    headless::HeadlessTarget,
    material::{GpuMaterial, MaterialTable},
    texture::{TextureArrayBuilder, TextureArrayKind},
    voxel::*,
    wgpu,
};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const SHADER: &str = "
@group(0) @binding(0) var depth: texture_depth_2d;
@group(0) @binding(1) var resolved: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) i:u32) -> @builtin(position) vec4<f32> {
    let pos = vec2<f32>(f32((i<<1u)&2u),f32(i&2u))*2.0-1.0;
    return vec4<f32>(pos,0.001,1.0);
}
@fragment fn transmission(@builtin(position) p:vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(0,0,0,select(1.0,0.0,textureLoad(depth,vec2<i32>(p.xy),0)>0.0));
}
@fragment fn sky(@builtin(position) p:vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(textureLoad(resolved,vec2<i32>(p.xy),0).a*4.0,0,0,0);
}
@fragment fn overlay() -> @location(0) vec4<f32> { return vec4<f32>(0,0,1,1); }
";

struct Mock {
    passes: [wgpu::RenderPipeline; 3],
    depth: Option<wgpu::BindGroup>,
    resolved: Option<wgpu::BindGroup>,
    calls: Vec<&'static str>,
}

impl Mock {
    fn new(gpu: &GpuContext) -> Self {
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
        let passes = ["transmission", "sky", "overlay"].map(|entry| {
            let overlay = entry == "overlay";
            let format = if overlay {
                FORMAT
            } else {
                wgpu::TextureFormat::Rgba16Float
            };
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vertex"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    primitive: Default::default(),
                    multisample: Default::default(),
                    depth_stencil: overlay.then_some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(wgpu::CompareFunction::Greater),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(format.into())],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
        });
        Self {
            passes,
            depth: None,
            resolved: None,
            calls: vec![],
        }
    }
}

impl FrameExtras for Mock {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError> {
        self.calls.push("prepare");
        assert_eq!(ctx.size, (64, 64));
        assert_eq!(ctx.render_to_clip, ctx.camera.render_to_clip(1.0));
        for (i, view, group) in [
            (0, ctx.depth, &mut self.depth),
            (1, ctx.resolved, &mut self.resolved),
        ] {
            *group = Some(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.passes[i].get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: wgpu::BindingResource::TextureView(view),
                }],
            }));
        }
        Ok(())
    }
    fn record_after_lighting(&mut self, pass: &mut wgpu::RenderPass<'_>, _: &ExtrasContext<'_>) {
        self.calls.push("after_lighting");
        pass.set_pipeline(&self.passes[0]);
        pass.set_bind_group(0, self.depth.as_ref(), &[]);
        pass.draw(0..3, 0..1);
    }
    fn record_sky(&mut self, pass: &mut wgpu::RenderPass<'_>, _: &ExtrasContext<'_>) {
        self.calls.push("sky_layer");
        pass.set_pipeline(&self.passes[1]);
        pass.set_bind_group(0, self.resolved.as_ref(), &[]);
        pass.draw(0..3, 0..1);
    }
    fn record_overlay_3d(&mut self, pass: &mut wgpu::RenderPass<'_>, _: &ExtrasContext<'_>) {
        self.calls.push("overlay_3d");
        pass.set_scissor_rect(0, 32, 64, 32);
        pass.set_pipeline(&self.passes[2]);
        pass.draw(0..3, 0..1);
    }
    fn pipeline_count(&self) -> usize {
        self.passes.len()
    }
}

#[test]
fn sky_uses_this_frames_transmission_and_overlay_tests_reversed_depth() {
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            log::warn!("frame extras GPU test skipped: {e}");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let mut mock = Mock::new(&gpu);
    let eye = DVec3::new(16., 16., 16.);
    let camera = Camera::look_at(eye, eye - DVec3::Z, DVec3::Y, 1.);
    let target = HeadlessTarget::new(&gpu, 64, 64, FORMAT).unwrap();
    let input = FrameInput {
        camera: &camera,
        lighting: &Lighting::default(),
        target: target.view(),
        target_size: target.size(),
        overlay: None,
    };
    for temporal_aa in [false, true] {
        let materials = MaterialTable::new(&gpu, &[GpuMaterial::default()]).unwrap();
        let mut texture =
            TextureArrayBuilder::new("white", TextureArrayKind::Albedo, 1, 1).unwrap();
        texture.push_layer(&[&[255; 4]]).unwrap();
        let config = VoxelRendererConfig {
            temporal_aa,
            target_format: FORMAT,
            pool_bytes: 1 << 20,
            max_draw_items: 64,
            max_objects: 2,
            upload_budget_bytes: 1 << 20,
            anisotropy: 1,
        };
        let mut renderer =
            VoxelRenderer::new(&gpu, &config, materials, texture.build(&gpu).unwrap()).unwrap();
        let object = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::ZERO, IVec3::splat(32)),
                pose: GridPose::IDENTITY,
            })
            .unwrap();
        let face = Face::PosZ;
        let quad = PackedQuad::new([12, 0, 0], 8, 32, face, MaterialId(0), 0, false).unwrap();
        let mut counts = [0; 12];
        counts[storage_slot(face)] = 1;
        renderer
            .scene_mut()
            .insert_chunk(&ChunkUpload {
                quads: &[quad],
                layers: [
                    LayerCounts::from_slots(counts),
                    LayerCounts::EMPTY,
                    LayerCounts::EMPTY,
                ],
                origin: IVec3::ZERO,
                level: 0,
                object,
            })
            .unwrap();
        renderer.render(&gpu, &input).unwrap();
        let legacy = target.capture_image(&gpu).unwrap();
        for _ in 0..2 {
            mock.calls.clear();
            renderer.render_with(&gpu, &input, Some(&mut mock)).unwrap();
            let image = target.capture_image(&gpu).unwrap();
            assert_eq!(
                mock.calls,
                ["prepare", "after_lighting", "sky_layer", "overlay_3d"]
            );
            let sky = image.pixel(5, 16);
            assert!(sky[0] > 160 && sky[0] > sky[2], "{sky:?}");
            for y in [16, 48] {
                let wall = image.pixel(32, y);
                assert!(wall[..3].iter().all(|v| *v <= 2), "{wall:?}");
            }
            assert_eq!(image.pixel(5, 48), [0, 0, 255, 255]);
        }
        renderer.wait_for_gpu(&gpu).unwrap();
        if renderer.frame_graph().gpu_timing_enabled() {
            let timings = renderer.latest_timings().unwrap();
            for name in ["after_lighting", "sky_layer", "overlay_3d"] {
                assert!(timings.pass(name).is_some(), "{name}");
            }
        }
        renderer.reset_temporal_history();
        renderer.render_with(&gpu, &input, None).unwrap();
        if !temporal_aa {
            assert_eq!(legacy.pixels, target.capture_image(&gpu).unwrap().pixels);
        }
        renderer.wait_for_gpu(&gpu).unwrap();
        if renderer.frame_graph().gpu_timing_enabled() {
            let timings = renderer.latest_timings().unwrap();
            for name in ["after_lighting", "sky_layer", "overlay_3d"] {
                assert!(timings.pass(name).is_none(), "{name}");
            }
        }
    }
}
