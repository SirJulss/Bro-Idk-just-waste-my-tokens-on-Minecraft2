//! Read back the attachments that the normal frame path writes, before lighting and composite.
use super::*;
use crate::gpu::{GpuError, GpuOptions};
use crate::headless::HeadlessTarget;
use crate::material::GpuMaterial;
use crate::texture::TextureArrayBuilder;
use crate::voxel::{
    ChunkId, ChunkUpload, Fade, FadeRole, GridPose, LayerCounts, ObjectDesc, ObjectId, storage_slot,
};
use cp_core::{
    face::Face,
    ids::MaterialId,
    math::{DVec3, IAabb, IVec3},
    quad::PackedQuad,
};

fn gpu() -> Option<GpuContext> {
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            log::warn!("frame hook GPU test skipped: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

struct Strips {
    renderer: VoxelRenderer,
    target: HeadlessTarget,
    camera: Camera,
    object: ObjectId,
    chunk: ChunkId,
}

impl Strips {
    fn new(gpu: &GpuContext, temporal_aa: bool) -> Self {
        let materials = [0, 1, 2].map(|tint_class| GpuMaterial {
            tint_class,
            average_color: [1.0; 3],
            ..Default::default()
        });
        let table = MaterialTable::new(gpu, &materials).unwrap();
        let mut white = TextureArrayBuilder::new("white", TextureArrayKind::Albedo, 1, 1).unwrap();
        white.push_layer(&[&[255; 4]]).unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let config = VoxelRendererConfig {
            temporal_aa,
            target_format: format,
            max_objects: 4,
            max_draw_items: 64,
            upload_budget_bytes: 1 << 20,
            pool_bytes: 1 << 20,
            anisotropy: 1,
        };
        let mut renderer =
            VoxelRenderer::new(gpu, &config, table, white.build(gpu).unwrap()).unwrap();
        let object = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::ZERO, IVec3::splat(32)),
                pose: GridPose::IDENTITY,
            })
            .unwrap();
        let face = Face::PosZ;
        let quads = [0u8, 1, 2].map(|i| {
            PackedQuad::new(
                [8 * i, 0, 0],
                8,
                32,
                face,
                MaterialId(u16::from(i)),
                0,
                false,
            )
            .unwrap()
        });
        let mut counts = [0; 12];
        counts[storage_slot(face)] = 3;
        let chunk = renderer
            .scene_mut()
            .insert_chunk(&ChunkUpload {
                object,
                quads: &quads,
                layers: [
                    LayerCounts::from_slots(counts),
                    LayerCounts::EMPTY,
                    LayerCounts::EMPTY,
                ],
                origin: IVec3::ZERO,
                level: 0,
            })
            .unwrap();
        // At z=1 the screen covers exactly [0,32]². Each strip spans 16 pixels.
        let eye = DVec3::new(16., 16., 33.);
        let camera = Camera::look_at(eye, eye - DVec3::Z, DVec3::Y, 2. * det::atan(0.5));
        let target = HeadlessTarget::new(gpu, 64, 64, format).unwrap();
        Self {
            renderer,
            target,
            camera,
            object,
            chunk,
        }
    }

    fn frame(&mut self, gpu: &GpuContext) -> FrameStats {
        self.renderer
            .render(
                gpu,
                &FrameInput {
                    camera: &self.camera,
                    lighting: &Lighting::default(),
                    target: self.target.view(),
                    target_size: self.target.size(),
                    overlay: None,
                },
            )
            .unwrap()
    }
}

fn attachment(gpu: &GpuContext, view: &wgpu::TextureView) -> Vec<u32> {
    let texture = view.texture();
    let words_per_texel = texture.format().block_copy_size(None).unwrap() / 4;
    let width = texture.width() * words_per_texel;
    let row = crate::headless::padded_bytes_per_row(width);
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hook attachment readback"),
        size: u64::from(row) * u64::from(texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    read_rows(
        gpu,
        &staging,
        width,
        texture.height(),
        row,
        "frame hook attachment",
    )
    .unwrap()
}

/// A sampled transmittance edge across column 31 and a bright patch on the right.
struct Edge {
    pipeline: wgpu::RenderPipeline,
    params: wgpu::Buffer,
    group: wgpu::BindGroup,
    exposure: f32,
}

impl Edge {
    fn new(gpu: &GpuContext) -> Self {
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(
                    r#"
                @group(0) @binding(0) var<uniform> data: vec4<f32>;
                @vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                    return vec4<f32>(vec2<f32>(f32((i<<1u)&2u), f32(i&2u))*2.-1.,0.,1.);
                }
                @fragment fn edge(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
                    let x = u32(p.x);
                    let t = select(select(0., data.x, x==31u), 1., x>31u);
                    return vec4<f32>(vec3<f32>(select(0.01,100.,x>45u)*data.y), t);
                }
            "#
                    .into(),
                ),
            });
        let pipeline = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("edge"),
                    targets: &[Some(super::super::taa::HISTORY_FORMAT.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        let params = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = bind_group(
            &gpu.device,
            "test edge",
            &pipeline.get_bind_group_layout(0),
            &[params.as_entire_binding()],
        );
        Self {
            pipeline,
            group,
            params,
            exposure: 1.,
        }
    }
}

impl FrameExtras for Edge {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError> {
        let alpha = if ctx.frame_index.is_multiple_of(2) {
            0.475
        } else {
            0.525
        };
        gpu.queue.write_buffer(
            &self.params,
            0,
            bytemuck::cast_slice(&[alpha, self.exposure, 0., 0.]),
        );
        Ok(())
    }
    fn record_after_lighting(&mut self, pass: &mut wgpu::RenderPass<'_>, _: &ExtrasContext<'_>) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
    fn pipeline_count(&self) -> usize {
        1
    }

    fn record_sky(&mut self, pass: &mut wgpu::RenderPass<'_>, ctx: &ExtrasContext<'_>) {
        self.record_after_lighting(pass, ctx);
    }
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1. } else { -1. };
    let exp = (bits >> 10) & 31;
    let fraction = f32::from(bits & 1023) / 1024.;
    match exp {
        0 => sign * fraction * det::powi(2.0, -14),
        31 if fraction == 0. => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1. + fraction) * det::powi(2.0, i32::from(exp) - 15),
    }
}

#[test]
fn temporal_transmission_and_exposure_step() {
    let Some(gpu) = gpu() else { return };
    let mut scene = Strips::new(&gpu, true);
    let mut edge = Edge::new(&gpu);
    let lighting = Lighting::default();
    let input = FrameInput {
        camera: &scene.camera,
        lighting: &lighting,
        target: scene.target.view(),
        target_size: scene.target.size(),
        overlay: None,
    };
    let mut samples = Vec::new();
    for frame in 0..66 {
        if frame == 64 {
            edge.exposure = 1000.;
        }
        if frame == 65 {
            edge.exposure = 1.;
            scene.renderer.reset_temporal_history();
        }
        scene.renderer.set_pre_exposure(edge.exposure);
        scene
            .renderer
            .render_with(&gpu, &input, Some(&mut edge))
            .unwrap();
        let history = scene.renderer.history.as_ref().unwrap();
        let pixels = attachment(&gpu, &history.views[1 - history.next]);
        let alpha = half((pixels[(32 * 64 + 31) * 2 + 1] >> 16) as u16);
        if (32..64).contains(&frame) {
            samples.push(alpha);
        }
        if frame == 0 || frame == 65 {
            assert!((alpha - if frame == 0 { 0.475 } else { 0.525 }).abs() < 0.001);
        }
        if frame == 64 {
            let hdr = attachment(
                &gpu,
                &scene.renderer.transient_bindings.as_ref().unwrap().views[5],
            );
            assert_eq!(half(hdr[(32 * 64 + 52) * 2] as u16), 60000.);
            let sky = attachment(
                &gpu,
                &scene.renderer.transient_bindings.as_ref().unwrap().views[6],
            );
            assert_eq!(half(sky[(32 * 64 + 52) * 2] as u16), 60000.);
            for word in hdr.iter().chain(&sky).chain(&pixels) {
                for bits in [*word as u16, (*word >> 16) as u16] {
                    let channel = half(bits);
                    assert!(channel.is_finite() && channel <= 60000.);
                }
            }
            assert!((half(pixels[(32 * 64 + 20) * 2] as u16) - 10.).abs() < 0.05);
        }
    }
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    let variance =
        samples.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / samples.len() as f32;
    assert!(
        (mean - 0.5).abs() < 0.004 && variance.sqrt() <= 1. / 255.,
        "{mean}, {variance}"
    );
}

#[test]
fn ground_map_sets_keep_each_faces_extent_and_border() {
    let Some(gpu) = gpu() else { return };
    let mut scene = Strips::new(&gpu, false);
    scene
        .renderer
        .scene_mut()
        .set_up_mode(scene.chunk, crate::voxel::UpMode::Face(Face::PosZ))
        .unwrap();
    scene
        .renderer
        .scene_mut()
        .set_object_lattice_centre(scene.object, 16)
        .unwrap();
    let maps = [(16., 8u32), (4., 2), (8., 4)].map(|(r, size)| FaceGroundMaps {
        half_edge_m: r,
        size,
        texel_m: 2. * r / f64::from(size),
        texels: std::array::from_fn(|face| {
            (0..size * size)
                .map(|i| {
                    [
                        ((i % size) * 255 / (size - 1)) as u8,
                        (face * 32) as u8,
                        ((i / size) * 255 / (size - 1)) as u8,
                        255,
                    ]
                })
                .collect()
        }),
        relief: Default::default(),
    });
    let read = |s: &mut Strips| {
        s.frame(&gpu);
        attachment(
            &gpu,
            &s.renderer.transient_bindings.as_ref().unwrap().views[0],
        )
    };
    let expected = maps.each_ref().map(|map| {
        scene.renderer.set_face_ground_maps(&gpu, map).unwrap();
        read(&mut scene)
    });
    assert_ne!(expected[0], expected[1]);
    assert_ne!(expected[1], expected[2]);
    scene.renderer.set_body_ground_maps(&gpu, &maps).unwrap();
    assert!(scene.renderer.set_body_ground_maps(&gpu, &[]).is_err());
    let mut invalid = maps.clone();
    invalid[1].texels[2].clear();
    assert!(scene.renderer.set_body_ground_maps(&gpu, &invalid).is_err());
    for (set, image) in expected.iter().enumerate() {
        scene
            .renderer
            .scene_mut()
            .set_object_ground_maps(scene.object, set as u8)
            .unwrap();
        assert!(
            scene
                .renderer
                .scene_mut()
                .set_object_ground_maps(scene.object, 16)
                .is_err()
        );
        assert_eq!(&read(&mut scene), image);
    }
}

#[test]
fn moving_grid_reprojects_the_same_point_within_a_twentieth_of_a_pixel() {
    let Some(gpu) = gpu() else { return };
    let mut scene = Strips::new(&gpu, true);
    let mut edge = Edge::new(&gpu);
    scene
        .renderer
        .scene_mut()
        .set_object_moving(scene.object, true)
        .unwrap();
    let lighting = Lighting::default();
    let input = FrameInput {
        camera: &scene.camera,
        lighting: &lighting,
        target: scene.target.view(),
        target_size: scene.target.size(),
        overlay: None,
    };
    scene
        .renderer
        .render_with(&gpu, &input, Some(&mut edge))
        .unwrap();
    let pose = GridPose {
        translation: DVec3::new(1.25, 0.5, 0.),
        ..GridPose::IDENTITY
    };
    scene
        .renderer
        .scene_mut()
        .set_object_pose(scene.object, pose)
        .unwrap();
    scene
        .renderer
        .render_with(&gpu, &input, Some(&mut edge))
        .unwrap();
    let views = &scene.renderer.transient_bindings.as_ref().unwrap().views;
    let velocity = attachment(&gpu, &views[7]);
    let index = 32 * 64 + 31;
    let x = half(velocity[index] as u16);
    let y = half((velocity[index] >> 16) as u16);
    // At this depth one metre is two pixels. UV y grows down.
    assert!(
        det::hypot(x + 2.5, y - 1.) < 0.05,
        "history offset {x}, {y}"
    );
    let history = scene.renderer.history.as_ref().unwrap();
    let rgba = attachment(&gpu, &history.views[1 - history.next]);
    let alpha = half((rgba[index * 2 + 1] >> 16) as u16);
    // The moving sample looks back to the black side of the edge at x=28.5.
    // Camera-only reprojection would blend 0.475 and 0.525 here.
    assert!(alpha < 0.35, "reprojected transmission {alpha}");
}

#[test]
fn light_slots_and_item_fade_codes_coexist_in_the_gbuffer() {
    let Some(gpu) = gpu() else { return };
    let mut s = Strips::new(&gpu, false);
    for active in [false, true] {
        s.renderer.scene_mut().universe_lighting = active;
        for slot in 0..16 {
            s.renderer
                .scene_mut()
                .set_object_light(s.object, slot)
                .unwrap();
            for role in [FadeRole::Child, FadeRole::Parent] {
                for level in [0, 7, 16] {
                    let fade = Fade::level(role, level);
                    s.renderer.scene_mut().set_fade(s.chunk, fade).unwrap();
                    s.frame(&gpu);
                    let views = &s.renderer.transient_bindings.as_ref().unwrap().views;
                    let color = attachment(&gpu, &views[0]);
                    let material = attachment(&gpu, &views[2]);
                    let expected_code = if fade.is_full() {
                        255
                    } else {
                        1 + level + if role == FadeRole::Parent { 17 } else { 0 }
                    };
                    assert_eq!(color[60] >> 24, 0);
                    for (strip, class) in [0, 9, 15].into_iter().enumerate() {
                        let mut covered = 0;
                        for y in 20..24 {
                            for x in 4..8 {
                                let i = y * 64 + strip * 16 + x;
                                let code = color[i].to_le_bytes()[3];
                                let b = material[i].to_le_bytes()[2];
                                if code == 0 {
                                    assert_eq!(b, 0);
                                    continue;
                                }
                                covered += 1;
                                assert_eq!(code, expected_code);
                                assert_eq!(b >> 4, class);
                                assert_eq!((b & 15) ^ class, if active { slot } else { 0 });
                            }
                        }
                        assert_eq!(
                            covered,
                            if role == FadeRole::Child {
                                level
                            } else {
                                16 - level
                            }
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn object_coverage_intersects_the_item_on_every_draw_path() {
    let Some(gpu) = gpu() else { return };
    let mut s = Strips::new(&gpu, false);
    for mode in s.renderer.available_draw_modes().to_vec() {
        s.renderer.set_draw_mode(mode).unwrap();
        for fade in [
            Fade::FULL,
            Fade::level(FadeRole::Parent, 7),
            Fade::level(FadeRole::Child, 7),
        ] {
            s.renderer.scene_mut().set_fade(s.chunk, fade).unwrap();
            for level in 0..=16 {
                s.renderer
                    .scene_mut()
                    .set_object_fade(s.object, level)
                    .unwrap();
                assert!(
                    s.renderer
                        .scene_mut()
                        .set_object_fade(s.object, 17)
                        .is_err()
                );
                assert!(
                    s.renderer
                        .scene_mut()
                        .set_object_light(s.object, 16)
                        .is_err()
                );
                let stats = s.frame(&gpu);
                s.renderer.wait_for_gpu(&gpu).unwrap();
                let counts = if mode == DrawMode::A {
                    s.renderer.latest_gpu_counts()
                } else {
                    stats.visible
                }
                .unwrap();
                let expected = (0..level).filter(|&b| fade.keeps(b, 0)).count();
                assert_eq!(counts.total_draws() > 0, expected > 0);
                let image = attachment(
                    &gpu,
                    &s.renderer.transient_bindings.as_ref().unwrap().views[0],
                );
                let covered = (20..24)
                    .flat_map(|y| (4..8).map(move |x| y * 64 + x))
                    .filter(|&i| image[i] >> 24 != 0)
                    .count();
                assert_eq!(covered, expected, "{mode:?} {fade:?} level {level}");
            }
        }
    }
}
