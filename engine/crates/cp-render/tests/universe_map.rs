//! Read back the post-composite overlay with production read-only reversed Z.
use cp_core::{
    det,
    frames::RelativeTransform,
    math::{DQuat, DVec3},
};
use cp_render::{
    extension::{ExtrasContext, FrameExtras},
    frame_graph::{FrameGraph, FrameGraphDesc},
    gpu::{GpuContext, GpuError, GpuOptions},
    headless::HeadlessTarget,
    map::{MapFrame, MapLine, MapMarker, MapOverlay},
    voxel::{Camera, GridPose},
    wgpu,
};

#[allow(clippy::print_stderr)] // GPU-dependent acceptance reports its adapter skip.
fn gpu() -> Option<GpuContext> {
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            eprintln!("GPU test skipped: {e}");
            None
        }
        Err(e) => panic!("GPU context: {e}"),
    }
}

struct Target {
    output: HeadlessTarget,
    depth: wgpu::TextureView,
    camera: Camera,
}

impl Target {
    fn new(gpu: &GpuContext, w: u32, h: u32) -> Self {
        let output =
            HeadlessTarget::new(gpu, w, h, wgpu::TextureFormat::Rgba8Unorm).expect("map target");
        let depth = gpu
            .device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("map occluder"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let camera = Camera {
            position: DVec3::new(1e12, 0., 0.),
            orientation: DQuat::IDENTITY,
            fov_y: std::f32::consts::FRAC_PI_2,
        };
        Self {
            output,
            depth,
            camera,
        }
    }
    fn ctx<'a>(&'a self, gpu: &'a GpuContext) -> ExtrasContext<'a> {
        let size = self.output.size();
        let aspect = size.0 as f32 / size.1 as f32;
        ExtrasContext {
            gpu,
            camera: &self.camera,
            aspect,
            size,
            render_to_clip: self.camera.render_to_clip(aspect),
            jitter_ndc: [0.; 2],
            frame_index: 0,
            clock_ms: 0,
            depth: &self.depth,
            resolved: self.output.view(),
        }
    }
    fn clear(&self, gpu: &GpuContext) {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(
                self.color(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)),
            )],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.01),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        }));
        gpu.queue.submit([enc.finish()]);
    }
    fn color(&self, load: wgpu::LoadOp<wgpu::Color>) -> wgpu::RenderPassColorAttachment<'_> {
        wgpu::RenderPassColorAttachment {
            view: self.output.view(),
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        }
    }
    fn read_only(&self) -> wgpu::RenderPassDepthStencilAttachment<'_> {
        wgpu::RenderPassDepthStencilAttachment {
            view: &self.depth,
            depth_ops: None,
            stencil_ops: None,
        }
    }
    fn draw(
        &self,
        gpu: &GpuContext,
        map: &mut MapOverlay,
        f: &MapFrame,
    ) -> cp_render::headless::RgbaImage {
        self.clear(gpu);
        let ctx = self.ctx(gpu);
        map.set_frame(f);
        map.prepare(gpu, &ctx).expect("prepare map geometry");
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(self.color(wgpu::LoadOp::Load))],
                depth_stencil_attachment: Some(self.read_only()),
                ..Default::default()
            });
            map.record_overlay_3d(&mut pass, &ctx);
        }
        self.output.encode_readback(&mut enc);
        gpu.queue.submit([enc.finish()]);
        self.output.read_pixels(gpu).expect("read overlay pixels")
    }
}

#[test]
fn overlay_width_depth_dashes_and_mask() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 100, 100);
    let mut map = MapOverlay::new(&gpu, t.output.format()).unwrap();
    let line = |y: f64, z: f64, dashed| MapLine {
        points: vec![DVec3::new(-8., y, z), DVec3::new(8., y, z)],
        rgba: [1.; 4],
        dashed,
    };
    for phase in [0., 0.025, 0.05, 0.075] {
        let frame = MapFrame {
            lines: vec![
                line(phase, -5., false),
                line(3., -20., false),
                line(-2., -5., true),
            ],
            markers: vec![MapMarker {
                centre: DVec3::new(1., 2., -5.),
                radius_px: 3.,
                rgba: [1.; 4],
            }],
            eyepiece: false,
        };
        let image = t.draw(&gpu, &mut map, &frame);
        for x in 1..99 {
            let sum: f32 = (45..55)
                .map(|y| f32::from(image.pixel(x, y)[0]) / 255.)
                .sum();
            assert!(
                (sum - 1.5).abs() <= 0.25,
                "coverage {sum} at {x}, phase {phase}"
            );
            assert_eq!(image.pixel(x, 42)[0], 0, "line behind the occluder");
        }
        assert_eq!(image.pixel(60, 30)[0], 255);
        let visible = (10..90).filter(|x| image.pixel(*x, 70)[0] > 0).count();
        assert!((30..55).contains(&visible), "dash run {visible}");
    }
    let mask = t.draw(
        &gpu,
        &mut map,
        &MapFrame {
            eyepiece: true,
            ..Default::default()
        },
    );
    assert_eq!(mask.pixel(0, 0)[3], 255);
    assert_eq!(mask.pixel(50, 50)[3], 0);
}

#[test]
fn rebase_preserves_the_camera_relative_grid() {
    let change = RelativeTransform {
        rotation: DQuat::from_rotation_y(1.7),
        translation: DVec3::new(-8e6, 4e6, 2e7),
    };
    let pose = GridPose {
        rotation: DQuat::from_rotation_x(0.7),
        translation: DVec3::new(5500., 8400., -308.),
    };
    let camera = Camera::look_at(
        DVec3::new(4600., 7000., 11000.),
        pose.translation,
        DVec3::Y,
        1.1,
    );
    let next = camera.rebased(&change);
    let grid = pose.rebased(&change);
    assert!(
        pose.frame_to_grid(camera.position)
            .distance(grid.frame_to_grid(next.position))
            < 1e-6
    );
    let p = DVec3::new(20., 100., -314.);
    let view = |c: Camera, g: GridPose| {
        c.orientation.inverse() * (g.translation - c.position + g.rotation * p)
    };
    assert!(view(camera, pose).distance(view(next, grid)) < 1e-6);
    assert_eq!(next.fov_y, camera.fov_y);
}

#[test]
#[ignore = "explicit release GPU measurement"]
#[allow(clippy::print_stderr)]
fn map_timing() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 1920, 1080);
    t.clear(&gpu);
    let mut map = MapOverlay::new(&gpu, t.output.format()).unwrap();
    let lines = (0..8)
        .map(|k| MapLine {
            points: (0..=256)
                .map(|i| {
                    let (s, c) = det::sin_cos(f64::from(i) * std::f64::consts::TAU / 256.);
                    let r = 0.5 + f64::from(k) * 0.45;
                    DVec3::new(r * c, r * s * 0.65, -5.)
                })
                .collect(),
            rgba: [1.; 4],
            dashed: k == 7,
        })
        .collect();
    map.set_frame(&MapFrame {
        lines,
        ..Default::default()
    });
    let ctx = t.ctx(&gpu);
    map.prepare(&gpu, &ctx).unwrap();
    let mut desc = FrameGraphDesc::new();
    let id = desc.render_pass("overlay_3d", &[], &[]);
    let mut graph = FrameGraph::new(&gpu, desc, ctx.size).unwrap();
    if !graph.gpu_timing_enabled() {
        eprintln!("no timestamp queries");
        return;
    }
    let mut times = Vec::new();
    for i in 0..105 {
        let mut f = graph.begin_frame(&gpu).unwrap();
        {
            let mut pass = f
                .begin_render_pass(
                    id,
                    &wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(t.color(wgpu::LoadOp::Load))],
                        depth_stencil_attachment: Some(t.read_only()),
                        ..Default::default()
                    },
                )
                .unwrap();
            map.record_overlay_3d(&mut pass, &ctx);
        }
        f.submit().unwrap();
        gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        graph.collect_timings();
        if i >= 5 {
            times.push(
                graph
                    .latest_timings()
                    .unwrap()
                    .pass("overlay_3d")
                    .unwrap()
                    .gpu_ms,
            );
        }
    }
    times.sort_by(f64::total_cmp);
    eprintln!(
        "{} overlay_3d 1080p 2048 segments n=100 P99 {:.4} ms",
        gpu.caps.adapter.name, times[98]
    );
    assert!(times[98] > 0.);
    if std::env::var_os("CP_U4_PROVISIONAL").is_none() {
        assert!(times[98] <= 0.10);
    }
}
