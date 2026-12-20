//! Standalone WP-U3 acceptance. The probe packs two binary16 channels into each
//! RGBA8 HeadlessTarget pixel, preserving every HDR bit including subnormals.
#[path = "common/cube_sky.rs"]
mod cube_sky;
#[path = "common/solar_preview.rs"]
mod solar_preview;
use cp_core::{
    det,
    math::{DQuat, DVec3},
};
use cp_render::{
    bodies::CameraAir,
    extension::{ExtrasContext, FrameExtras},
    frame_graph::{FrameGraph, FrameGraphDesc},
    gpu::{GpuContext, GpuError, GpuOptions},
    headless::HeadlessTarget,
    scope::capture,
    sky::{MAG_ZERO_FLUX, SkyFrame, SkyPoint, SkyRenderer, StarVertex},
    voxel::Camera,
    wgpu,
};

#[allow(clippy::print_stderr)] // The test harness owns output and displays adapter skips.
fn gpu() -> Option<GpuContext> {
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            eprintln!("sky GPU test skipped: {e}");
            None
        }
        Err(e) => panic!("sky GPU context: {e}"),
    }
}

fn frame() -> SkyFrame {
    SkyFrame {
        galaxy_to_render: DQuat::IDENTITY,
        eye_from_home_pc: DVec3::ZERO,
        points: vec![],
        sun_centre_m: [0.0, 0.0, -1000.0],
        sun_rotation: [0., 0., 0., 1.],
        sun_half_edge_m: 0.0,
        sun_flux_rgb: [0.0; 3],
        sun_visible: 1.0,
        air: CameraAir {
            up_column: [0.0, 1.0, 0.0, 0.0],
            extinction_day: [0.0; 4],
        },
        exposure: 1.0,
        aperture_gain: 1.0,
        magnitude_limit: 17.0,
        volume_weight: 0.0,
    }
}

const PROBE: &str = "
@group(0) @binding(0) var hdr:texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) v:u32)-> @builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(f32((v<<1u)&2u),f32(v&2u))*2.0-1.0,0.0,1.0);
}
@fragment fn fragment(@builtin(position) p:vec4<f32>)-> @location(0) vec4<f32> {
    let v = textureLoad(hdr,vec2<i32>(i32(p.x)/2,i32(p.y)),0);
    return unpack4x8unorm(pack2x16float(select(v.rg,v.ba,(u32(p.x)&1u)!=0u)));
}";

struct Target {
    size: (u32, u32),
    depth: wgpu::TextureView,
    resolved: wgpu::Texture,
    transmission: wgpu::TextureView,
    hdr: wgpu::TextureView,
}
fn clear(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        },
    }
}

impl Target {
    fn new(gpu: &GpuContext, w: u32, h: u32) -> Self {
        let texture = |format, extra| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("U8"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                dimension: wgpu::TextureDimension::D2,
                format,
                mip_level_count: 1,
                sample_count: 1,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | extra,
                view_formats: &[],
            })
        };
        let resolved = texture(
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::COPY_DST,
        );
        let target = Self {
            size: (w, h),
            depth: texture(
                wgpu::TextureFormat::Depth32Float,
                wgpu::TextureUsages::empty(),
            )
            .create_view(&Default::default()),
            transmission: resolved.create_view(&Default::default()),
            resolved,
            hdr: texture(
                wgpu::TextureFormat::Rgba16Float,
                wgpu::TextureUsages::empty(),
            )
            .create_view(&Default::default()),
        };
        target.mask(gpu, 0.0, |_| 0x3c00);
        target
    }

    fn mask(&self, gpu: &GpuContext, depth: f32, alpha: impl Fn(u32) -> u16) {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(depth),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        }));
        gpu.queue.submit([enc.finish()]);
        let row: Vec<_> = (0..self.size.0).map(|x| [0u16, 0, 0, alpha(x)]).collect();
        gpu.queue.write_texture(
            self.resolved.as_image_copy(),
            bytemuck::cast_slice(&row.repeat(self.size.1 as usize)),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.size.0 * 8),
                rows_per_image: None,
            },
            self.resolved.size(),
        );
    }

    fn ctx<'a>(&'a self, gpu: &'a GpuContext, camera: &'a Camera, index: u64) -> ExtrasContext<'a> {
        let aspect = self.size.0 as f32 / self.size.1 as f32;
        ExtrasContext {
            gpu,
            camera,
            aspect,
            size: self.size,
            render_to_clip: camera.render_to_clip(aspect),
            jitter_ndc: [((index % 7) as f32 - 3.0) / self.size.0 as f32, 0.0],
            frame_index: index,
            clock_ms: index as u32 * 16,
            depth: &self.depth,
            resolved: &self.transmission,
        }
    }
}

struct Readback {
    target: HeadlessTarget,
    pack: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
}
impl Readback {
    fn new(gpu: &GpuContext, t: &Target) -> Self {
        let target =
            HeadlessTarget::new(gpu, t.size.0 * 2, t.size.1, wgpu::TextureFormat::Rgba8Unorm)
                .expect("create the byte-exact HDR readback target");
        let module = cp_render::shader::create_shader_module(gpu, "U8 lossless readback", PROBE)
            .expect("compile the HDR pack shader");
        let pack = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("U8 pack half pairs"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(target.format().into())],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pack.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&t.hdr),
            }],
        });
        Self {
            target,
            pack,
            group,
        }
    }

    fn draw(&self, ctx: &ExtrasContext<'_>, t: &Target, sky: &mut SkyRenderer) -> Image {
        sky.prepare(ctx.gpu, ctx)
            .expect("prepare the standalone sky frame");
        capture(ctx.gpu, "U8 recording", |d| {
            let mut enc = d.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(clear(&t.hdr))],
                    ..Default::default()
                });
                sky.record_sky(&mut pass, ctx);
            }
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(clear(self.target.view()))],
                    ..Default::default()
                });
                pass.set_pipeline(&self.pack);
                pass.set_bind_group(0, &self.group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.target.encode_readback(&mut enc);
            ctx.gpu.queue.submit([enc.finish()]);
        })
        .expect("record and submit sky and lossless pack passes");
        let bytes = self
            .target
            .read_pixels(ctx.gpu)
            .expect("map the sky pixels")
            .pixels;
        Image {
            width: t.size.0 as usize,
            raw: bytes,
        }
    }
}

struct Image {
    width: usize,
    raw: Vec<u8>,
}
impl Image {
    fn channel(&self, x: usize, y: usize, c: usize) -> f64 {
        let i = 8 * (y * self.width + x) + 2 * c;
        let h = u16::from_le_bytes([self.raw[i], self.raw[i + 1]]);
        assert!(h <= 0x7b53, "negative, nonfinite or above 60000: {h:04x}");
        let e = (h >> 10) as i32;
        if e == 0 {
            return f64::from(h) / 16777216.0;
        }
        f64::from(1024 + (h & 1023)) * det::powf(2.0, f64::from(e - 25))
    }
    fn sum(&self, x: usize, y: usize, size: usize) -> f64 {
        (y..y + size)
            .flat_map(|j| (x..x + size).map(move |i| self.channel(i, j, 0)))
            .sum()
    }
}
fn camera(fov: f32) -> Camera {
    Camera {
        position: DVec3::ZERO,
        orientation: DQuat::IDENTITY,
        fov_y: fov.to_radians(),
    }
}
fn focal(t: &Target, c: &Camera) -> f64 {
    f64::from(c.projection(t.size.0 as f32 / t.size.1 as f32).y_axis.y) * 0.5 * f64::from(t.size.1)
}
fn direction(t: &Target, c: &Camera, x: f64, y: f64) -> DVec3 {
    DVec3::new(
        (x - f64::from(t.size.0) * 0.5) / focal(t, c),
        (f64::from(t.size.1) * 0.5 - y) / focal(t, c),
        -1.0,
    )
    .normalize()
}
fn pixel_sr(t: &Target, c: &Camera, dir: DVec3) -> f64 {
    -dir.z * dir.z * dir.z / focal(t, c) / focal(t, c)
}
fn star(t: &Target, c: &Camera, x: f64, y: f64, energy: f64) -> StarVertex {
    let d = direction(t, c, x, y);
    StarVertex {
        offset_pc: (d * 10.0).as_vec3().to_array(),
        flux_rgb: [(energy * pixel_sr(t, c, d)) as f32; 3],
    }
}
fn near(actual: f64, wanted: f64, relative: f64) {
    assert!(
        (actual - wanted).abs() <= relative * wanted,
        "got {actual}, expected {wanted} ± {}",
        relative * wanted
    );
}
fn relative_std(values: &[f64]) -> f64 {
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    (values.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / values.len() as f64).sqrt()
        / mean
}

#[test]
fn u8_thousand_subpixels_and_pre_exposed_magnitudes() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 320, 200);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let c = camera(60.0);
    let stars: Vec<_> = (0..1000)
        .map(|i| {
            let x = (i % 40 * 8 + 3) as f64 + ((i * 787) % 1000) as f64 / 1000.0;
            let y = (i / 40 * 8 + 3) as f64 + ((i * 293) % 997) as f64 / 997.0;
            star(&t, &c, x, y, 1.0)
        })
        .collect();
    sky.set_stars(&gpu, &stars).unwrap();
    sky.set_frame(&frame());
    let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    for i in 0..1000 {
        near(image.sum(i % 40 * 8, i / 40 * 8, 8), 1.0, 1e-3);
    }
    assert_eq!(image.raw, read.draw(&t.ctx(&gpu, &c, 3), &t, &mut sky).raw);

    // Keep the 1080-line reference focal length on this smaller test target.
    let fov = 2.0 * det::atan(100.0 / 935.3_f64);
    let c = camera(fov.to_degrees() as f32);
    let stars: Vec<_> = (0..=17)
        .map(|i| StarVertex {
            offset_pc: direction(&t, &c, f64::from(16 + 16 * i) + 0.5, 100.5)
                .as_vec3()
                .to_array(),
            flux_rgb: [MAG_ZERO_FLUX * det::powf(10.0, -0.2 * f64::from(i)) as f32; 3],
        })
        .collect();
    let mut f = frame();
    f.exposure = 5e5;
    f.magnitude_limit = 8.51;
    sky.set_stars(&gpu, &stars).unwrap();
    sky.set_frame(&f);
    let image = read.draw(&t.ctx(&gpu, &c, 1), &t, &mut sky);
    for i in 0..=17 {
        let v = image.channel(16 + 16 * i, 100, 0);
        assert!(
            v >= 1.0 / 16384.0,
            "m={} peak {v} subnormal or missing",
            i as f32 / 2.0
        );
        if i > 0 {
            assert!(v < image.channel(16 + 16 * (i - 1), 100, 0));
        }
    }
}

#[test]
fn u8_pan_static_edge_and_point_depth() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 96, 64);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    // A small crop with the reference camera's 935.3 px focal length.
    let mut c = camera((2.0 * det::atan(32.0 / 935.3_f64)).to_degrees() as f32);
    let stars = [star(&t, &c, 48.5, 32.5, 1.0), star(&t, &c, 48.5, 16.5, 0.5)];
    let mut f = frame();
    sky.set_stars(&gpu, &stars).unwrap();
    sky.set_frame(&f);
    let mut samples = [Vec::new(), Vec::new()];
    for i in 0..64 {
        c.orientation = DQuat::from_rotation_y(det::atan(i as f64 * 0.3 / focal(&t, &c)));
        let image = read.draw(&t.ctx(&gpu, &c, i), &t, &mut sky);
        for (s, y) in samples.iter_mut().zip([32, 16]) {
            s.push(image.sum((48.5 + i as f64 * 0.3) as usize - 3, y - 3, 7));
        }
    }
    for s in &samples {
        assert!(relative_std(s) <= 0.005, "pan: {}", relative_std(s));
    }
    c.orientation = DQuat::IDENTITY;
    let reference = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    t.mask(&gpu, 0.25, |x| {
        if x < 48 {
            0
        } else if x == 48 {
            0x3800
        } else {
            0x3c00
        }
    });
    let mut edge = Vec::new();
    for i in 0..32 {
        let image = read.draw(&t.ctx(&gpu, &c, i), &t, &mut sky);
        assert_eq!(image.channel(47, 32, 0), 0.0);
        near(
            image.channel(48, 32, 0),
            reference.channel(48, 32, 0) * 0.5,
            0.001,
        );
        edge.push(image.channel(48, 32, 0));
    }
    assert!(relative_std(&edge) * edge[0] <= 1.0 / 255.0);
    sky.set_stars(&gpu, &[]).unwrap();
    let dir = direction(&t, &c, 24.25, 24.75);
    f.points = vec![SkyPoint {
        direction: dir.as_vec3().to_array(),
        depth: 0.5,
        flux_rgb: [pixel_sr(&t, &c, dir) as f32; 3],
        weight: 1.0,
    }];
    for (depth, weight, expected) in [(0.5, 1.0, 1.0), (0.5, 0.375, 0.375), (0.125, 1.0, 0.0)] {
        f.points[0].depth = depth;
        f.points[0].weight = weight;
        sky.set_frame(&f);
        let sum = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky).sum(20, 20, 9);
        if expected > 0.0 {
            near(sum, expected, 0.01);
        } else {
            assert!(sum <= 1.0 / 255.0);
        }
    }
}

#[test]
fn u8_solar_radius_limb_splat_and_hdr_limit() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 161, 161);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    for fov in [60.0, 2.0] {
        let c = camera(fov);
        let radius = 30.25;
        let focal = focal(&t, &c);
        f.sun_half_edge_m = (radius * 1000. / (radius + focal)) as f32;
        // Independent face integral (unit texture) in the image tangent plane.
        let mut weighted = 0.;
        let step = 2. * radius / 256.;
        for j in 0..256 {
            for i in 0..256 {
                let x = (f64::from(i) + 0.5) * step - radius;
                let y = (f64::from(j) + 0.5) * step - radius;
                let mu = 1.0 / (1. + (x * x + y * y) / (focal * focal)).sqrt();
                let edge = det::max(x.abs(), y.abs()) / radius;
                weighted += (0.4 + 0.6 * mu)
                    * (1. - 0.2 * edge * edge)
                    * det::powi(mu, 3)
                    * det::powi(step / focal, 2);
            }
        }
        f.sun_flux_rgb = [weighted as f32; 3];
        sky.set_frame(&f);
        let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        let mut last_inside = 0;
        for r in 0..50 {
            let v = image.channel(80 + r, 80, 0);
            let mu = 1.0 / (1.0 + det::powi(r as f64 / focal, 2)).sqrt();
            let limb = (0.4 + 0.6 * mu) * (1. - 0.2 * det::powi(r as f64 / radius, 2));
            if v >= limb * 0.5 {
                last_inside = r;
            }
            if r <= 29 {
                near(v, limb, 0.02);
            }
        }
        assert!(((last_inside as f64 + 0.5) - radius).abs() <= 0.5);
    }
    let c = camera(60.0);
    f.sun_half_edge_m = (500. / (focal(&t, &c) + 0.5)) as f32;
    f.sun_flux_rgb = [(1.0 / focal(&t, &c) / focal(&t, &c)) as f32; 3];
    sky.set_frame(&f);
    near(
        read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky).sum(77, 77, 7),
        1.0,
        1e-3,
    );
    for (x, y) in [(80.5, 80.5), (81.0, 81.0), (80.1, 80.7)] {
        let direction = direction(&t, &c, x, y);
        f.sun_centre_m = (direction * 1000.).as_vec3().to_array();
        f.sun_flux_rgb = [pixel_sr(&t, &c, direction) as f32; 3];
        f.aperture_gain = 400.0;
        let mut splat_energy = 0.0;
        for (i, diameter) in [1.49, 1.51, 2.1, 3.8].into_iter().enumerate() {
            f.sun_half_edge_m = (500. * diameter / (focal(&t, &c) + 0.5 * diameter)) as f32;
            sky.set_frame(&f);
            let energy = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky).sum(75, 75, 12);
            near(energy, 1.0, 0.01);
            if i == 0 {
                splat_energy = energy;
            }
            if i == 1 {
                near(energy, splat_energy, 0.01);
            }
        }
    }
    // At subpixel size the CPU-visible fraction scales the integrated irradiance once.
    f.sun_half_edge_m = 1.;
    f.sun_visible = 0.25;
    sky.set_frame(&f);
    near(
        read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky).sum(75, 75, 12),
        0.25,
        1e-3,
    );
    f.sun_half_edge_m = 0.0;
    f.points = vec![
        SkyPoint {
            direction: [0.0, 0.0, -1.0],
            depth: 0.01,
            flux_rgb: [100.0; 3],
            weight: 1.0
        };
        16
    ];
    sky.set_frame(&f);
    let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    for y in 0..161 {
        for x in 0..161 {
            for c in 0..4 {
                assert!(image.channel(x, y, c) <= 60000.0);
            }
        }
    }
    assert_eq!(image.channel(80, 80, 0), 60000.0);
}

/// Beauty round 1, action 2: across the hand-over at 1.5 px a bright sun keeps its glare, so the
/// displayed sun does not jump, and both sides keep the input flux; the glare fades out as the
/// cube grows to 16 px.
#[test]
fn a_small_resolved_sun_keeps_the_glare_of_its_splat() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 161, 161);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    let c = camera(60.0);
    let centre = direction(&t, &c, 80.5, 80.5);
    f.sun_centre_m = (centre * 1000.).as_vec3().to_array();
    // 400 per pixel solid angle: far above the glare threshold of 32.
    f.sun_flux_rgb = [(400. * pixel_sr(&t, &c, centre)) as f32; 3];
    let mut glare = Vec::new();
    for diameter in [1.49, 1.51, 40.] {
        f.sun_half_edge_m = (500. * diameter / (focal(&t, &c) + 0.5 * diameter)) as f32;
        sky.set_frame(&f);
        let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        if diameter < 2. {
            near(image.sum(50, 50, 61), 400., 2e-3);
            // The light between 4 and 15 px from the centre: the glare of the splat.
            let mut ring = 0.;
            for y in 64..97 {
                for x in 64..97 {
                    let r = det::hypot(x as f64 - 80., y as f64 - 80.);
                    if (4. ..=15.).contains(&r) {
                        ring += image.channel(x, y, 0);
                    }
                }
            }
            glare.push(ring);
        } else {
            // Nothing of a 40 px sun's light reaches beyond its hull: the glare has faded out.
            assert!(
                image.channel(110, 80, 0) < 1e-4,
                "{}",
                image.channel(110, 80, 0)
            );
        }
    }
    // About 7 % of the 8 % glare share lies beyond 4 px.
    assert!(glare[0] > 0.004 * 400., "{glare:?}");
    near(glare[1], glare[0], 0.02);
}

#[test]
fn catalogue_panorama_and_volume_share_the_transition() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 65, 65);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    let c = camera(60.0);
    f.exposure = 1e6;
    sky.set_glow(&gpu, 2, &[[2e-8, 1e-8, 4e-9, 1.0]; 4])
        .unwrap();
    sky.set_galaxy_volume(&gpu, [4, 2, 4], &[[1e-11, 1e-4]; 32])
        .unwrap();
    assert!(sky.set_glow(&gpu, 2, &[[0.0; 4]; 3]).is_err());
    assert!(sky.set_galaxy_volume(&gpu, [4, 2, 4], &[]).is_err());
    let mut source = star(&t, &c, 32.5, 32.5, 1.0);
    source.flux_rgb = source.flux_rgb.map(|v| v / f.exposure);
    sky.set_stars(&gpu, &[source]).unwrap();
    let mut samples = Vec::new();
    for weight in [0.0, 0.5, 1.0] {
        f.volume_weight = weight;
        sky.set_frame(&f);
        samples.push(read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky));
    }
    near(samples[0].channel(30, 26, 0), 0.02, 0.001);
    // Homogeneous medium with a 20 kpc chord along -Z. Home Z is about 1 pc.
    near(
        samples[2].channel(32, 32, 0),
        0.1 * (1.0 - det::exp(-2.0_f64)),
        0.001,
    );
    for &(x, y) in &[(32, 32), (30, 26)] {
        for channel in 0..3 {
            let expected =
                0.5 * (samples[0].channel(x, y, channel) + samples[2].channel(x, y, channel));
            near(samples[1].channel(x, y, channel), expected, 0.002);
        }
    }
    assert_eq!(sky.stats().stars_drawn, 0);
}

/// Beauty round 2, O5: below its reference luminance the panorama's radiance falls by
/// (L / reference)^exponent, at and above it the radiance stays, and the diffuse gain scales the
/// reference with the radiance; exponent 0 leaves the panorama as baked.
#[test]
fn the_panorama_contrast_darkens_only_below_its_reference() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 65, 65);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    let c = camera(60.0);
    f.exposure = 1e6;
    let glow = [2e-8_f32, 1e-8, 4e-9];
    sky.set_glow(&gpu, 2, &[[glow[0], glow[1], glow[2], 1.0]; 4])
        .unwrap();
    sky.set_frame(&f);
    let luminance =
        0.2126 * f64::from(glow[0]) + 0.7152 * f64::from(glow[1]) + 0.0722 * f64::from(glow[2]);
    let mut sample = |gain: f32, exponent: f32, reference: f32| {
        sky.set_diffuse_gain(gain);
        sky.set_diffuse_contrast(exponent, reference);
        read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky)
            .channel(30, 26, 0)
    };
    let plain = sample(1.0, 0.0, 2e-8);
    near(plain, 0.02, 0.001);
    let darker = det::powf(luminance / 2e-8, 2.0);
    near(sample(1.0, 2.0, 2e-8), plain * darker, 0.002);
    near(sample(1.0, 2.0, 1e-8), plain, 0.001);
    near(sample(4.0, 2.0, 2e-8), 4.0 * plain * darker, 0.002);
}

/// E5's live eye adapts the panorama to the stars. Its brightest parts then approach the
/// shoulder's level in their own hue, the faint ones keep their light, and zero is neutral.
#[test]
fn the_panorama_shoulder_bounds_only_the_bright_centre() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 65, 65);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    let c = camera(60.0);
    f.exposure = 1e6;
    sky.set_frame(&f);
    let mut sample = |radiance: f32, level: f32| {
        sky.set_glow(
            &gpu,
            2,
            &[[radiance, 0.5 * radiance, 0.25 * radiance, 1.0]; 4],
        )
        .unwrap();
        sky.set_diffuse_shoulder(level);
        let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        [0, 1].map(|channel| image.channel(30, 26, channel))
    };
    let luminance = 0.2126 + 0.7152 * 0.5 + 0.0722 * 0.25;
    near(sample(1e-5, 0.0)[0], 10.0, 0.05);
    let [red, green] = sample(1e-5, 0.05);
    // Half floats hold the target. `near` takes a relative tolerance.
    near(
        luminance * red,
        0.05 / (1.0 + 0.05 / (10.0 * luminance)),
        0.01,
    );
    near(green / red, 0.5, 0.01);
    near(sample(1e-9, 0.05)[0], 0.001, 0.03);
}

/// Beauty round 1, action 7: the telescope's faint stars draw exactly as catalogue stars with
/// the same vertices do, after the catalogue, and leave the map's galaxy volume alone.
#[test]
fn faint_stars_draw_as_catalogue_stars() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 96, 64);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let c = camera(2.0);
    let stars: Vec<_> = (0..12)
        .map(|i| {
            let x = f64::from(8 + 7 * i) + 0.37 * f64::from(i % 3);
            let y = f64::from(12 + 3 * i) + 0.21 * f64::from(i % 4);
            star(&t, &c, x, y, 0.05 * f64::from(1 + i))
        })
        .collect();
    let mut f = frame();
    f.aperture_gain = 4.0;
    sky.set_frame(&f);
    sky.set_stars(&gpu, &stars).unwrap();
    let catalogue = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    assert_eq!(sky.stats().stars_drawn, 12);
    sky.set_stars(&gpu, &[]).unwrap();
    sky.set_faint_stars(&gpu, &stars).unwrap();
    let faint = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    assert_eq!((sky.stats().stars_drawn, sky.stats().faint_drawn), (0, 12));
    assert_eq!(catalogue.raw, faint.raw);
    assert!(catalogue.sum(0, 0, 64) > 0.0);
    // The galaxy volume of the map draws no stars, and an empty slice removes them.
    f.volume_weight = 1.0;
    sky.set_frame(&f);
    let _ = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    assert_eq!(sky.stats().faint_drawn, 0);
    f.volume_weight = 0.0;
    sky.set_frame(&f);
    sky.set_faint_stars(&gpu, &[]).unwrap();
    let empty = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    assert_eq!(sky.stats().faint_drawn, 0);
    assert_eq!(empty.sum(0, 0, 64), 0.0);
    let mut bad = stars[0];
    bad.flux_rgb[1] = f32::NAN;
    assert!(sky.set_faint_stars(&gpu, &[bad]).is_err());
}

#[test]
fn map_parallax_preserves_the_low_part_of_the_eye_offset() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 65, 65);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let c = camera(2.0);
    let mut f = frame();
    // Both X positions round to 20 in binary32. The residual sets a 45° bearing.
    let delta = 1.0 / 16_777_216.0;
    f.eye_from_home_pc = DVec3::new(20.0 + delta, 0.0, delta);
    f.galaxy_to_render = DQuat::from_rotation_y(-std::f64::consts::FRAC_PI_4);
    let home_flux = pixel_sr(&t, &c, DVec3::NEG_Z) * (2.0 * delta * delta / 400.0);
    sky.set_stars(
        &gpu,
        &[StarVertex {
            offset_pc: [20.0, 0.0, 0.0],
            flux_rgb: [home_flux as f32; 3],
        }],
    )
    .unwrap();
    sky.set_frame(&f);
    let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    near(image.sum(30, 30, 5), 1.0, 0.001);
    assert!(image.channel(32, 32, 0) > image.channel(33, 32, 0));
}

#[test]
fn bright_glare_conserves_flux_and_extinction_is_directional() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 65, 65);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let c = camera(60.0);
    let source = star(&t, &c, 32.82, 32.18, 80.0);
    sky.set_stars(&gpu, &[source]).unwrap();
    let mut f = frame();
    sky.set_frame(&f);
    let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    near(image.sum(16, 16, 33), 80.0, 0.001);
    assert!(image.channel(37, 32, 0) > 0.0);
    assert_eq!(image.channel(50, 32, 0), 0.0);
    let d = DVec3::from_array(source.offset_pc.map(f64::from)).normalize();
    f.air = CameraAir {
        up_column: [d.x as f32, d.y as f32, d.z as f32, 1.0],
        extinction_day: [0.1, 0.2, 0.4, 1.0],
    };
    sky.set_frame(&f);
    let image = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    near(image.sum(16, 16, 33), 80.0 * det::exp(-0.1_f64), 0.001);
    let r = image.channel(32, 32, 0);
    near(image.channel(32, 32, 2) / r, det::exp(-0.3_f64), 0.002);
    f.magnitude_limit = -30.0;
    sky.set_frame(&f);
    assert_eq!(
        read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky).sum(16, 16, 33),
        0.0
    );
}

/// Explicit release benchmark as for voxel_bench. Timestamp only the production pass.
/// CP_SKY_PROVISIONAL labels a contended run; idle runs enforce the §6.8 budgets.
#[test]
#[ignore = "GPU timing: run explicitly in release, alone on the baseline adapter"]
#[allow(clippy::print_stderr)]
fn sky_pass_timing() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 1920, 1080);
    let mut desc = FrameGraphDesc::new();
    let pass_id = desc.render_pass("sky_layer", &[], &[]);
    let mut graph = FrameGraph::new(&gpu, desc, t.size).unwrap();
    if !graph.gpu_timing_enabled() {
        eprintln!("sky timing unavailable: adapter has no pass timestamps");
        return;
    }
    let c = camera(60.0);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    f.exposure = 5e5;
    f.magnitude_limit = 6.5;
    f.sun_half_edge_m = 70000.;
    f.sun_centre_m = [0., -4096000., -7094480.];
    f.sun_flux_rgb = [1e-5; 3];
    f.air = CameraAir {
        up_column: [0.0, 1.0, 0.0, 1.0],
        extinction_day: [0.075, 0.14, 0.30, 0.0],
    };
    let mut rng = cp_core::hash::Rng::new(0xe4, 3);
    let stars: Vec<_> = (0..52000)
        .map(|i| {
            let y = 2.0 * rng.f64() - 1.0;
            let (s, c) = det::sin_cos(std::f64::consts::TAU * rng.f64());
            let r = (1.0 - y * y).sqrt();
            let m = if i < 1000 {
                -1.0 + 7.5 * rng.f64()
            } else {
                6.5 + 10.5 * rng.f64()
            };
            StarVertex {
                offset_pc: (DVec3::new(r * c, y, r * s) * (1.0 + 49.0 * rng.f64()))
                    .as_vec3()
                    .to_array(),
                flux_rgb: [MAG_ZERO_FLUX * det::powf(10.0, -0.4 * m) as f32; 3],
            }
        })
        .collect();
    sky.set_stars(&gpu, &stars).unwrap();
    sky.set_glow(&gpu, 1024, &vec![[2e-8, 1.5e-8, 1e-8, 1.0]; 1024 * 1024])
        .unwrap();
    sky.set_galaxy_volume(&gpu, [256, 64, 256], &vec![[1e-11, 1e-5]; 256 * 64 * 256])
        .unwrap();
    for i in 0..16 {
        let d = direction(
            &t,
            &c,
            140.0 + 100.0 * f64::from(i),
            400.0 + 80.0 * f64::from(i % 3),
        );
        f.points.push(SkyPoint {
            direction: d.as_vec3().to_array(),
            depth: 1e-8,
            flux_rgb: [(4.0 * pixel_sr(&t, &c, d)) as f32; 3],
            weight: 1.0,
        });
    }
    let provisional = std::env::var_os("CP_SKY_PROVISIONAL").is_some();
    let mut within_budget = true;
    for (name, budget) in [("night", 0.25), ("volume", 0.6)] {
        if name == "volume" {
            f.volume_weight = 1.0;
            f.eye_from_home_pc = DVec3::new(0.0, 0.0, 30000.0);
            f.points.clear();
            f.sun_half_edge_m = 0.0;
            f.air.up_column[3] = 0.0;
        }
        sky.set_frame(&f);
        let mut times = Vec::new();
        for i in 0..105 {
            let ctx = t.ctx(&gpu, &c, i);
            sky.prepare(&gpu, &ctx).unwrap();
            let mut work = graph.begin_frame(&gpu).unwrap();
            let index = work.index();
            {
                let mut pass = work
                    .begin_render_pass(
                        pass_id,
                        &wgpu::RenderPassDescriptor {
                            color_attachments: &[Some(clear(&t.hdr))],
                            ..Default::default()
                        },
                    )
                    .unwrap();
                sky.record_sky(&mut pass, &ctx);
            }
            work.submit().unwrap();
            gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            graph.collect_timings();
            let result = graph.latest_timings().unwrap();
            assert_eq!(result.frame, index);
            if i >= 5 {
                times.push(result.pass("sky_layer").unwrap().gpu_ms);
            }
        }
        times.sort_by(f64::total_cmp);
        let p99 = times[98];
        assert!(p99.is_finite() && p99 > 0.0);
        within_budget &= p99 <= budget;
        eprintln!(
            "{name} | {} {:?} | 1920x1080 | {} star instances | n=100 | median {:.4} ms | P99 {:.4} ms | budget {budget} ms | provisional={provisional}",
            gpu.caps.adapter.name,
            gpu.caps.adapter.backend,
            sky.stats().stars_drawn,
            (times[49] + times[50]) * 0.5,
            p99
        );
    }
    if !provisional {
        assert!(within_budget, "sky exceeded §6.8 on at least one route");
    }
}
