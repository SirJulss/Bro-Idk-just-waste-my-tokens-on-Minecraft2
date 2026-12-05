//! Same full-resolution passes for the reference and the candidate. CP_E4_VOLUME
//! optionally supplies the little-endian RG32F output of bake_volume([256,64,256]).
use super::*;
use crate::{
    frame_graph::{FrameGraph, FrameGraphDesc},
    gpu::{GpuError, GpuOptions},
    voxel::Camera,
};

fn red(gpu: &GpuContext, view: &wgpu::TextureView) -> Vec<f64> {
    let texture = view.texture();
    let row = texture.width() * 8;
    assert!(row.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("volume readback"),
        size: u64::from(row) * u64::from(texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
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
    gpu.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging.map_async(wgpu::MapMode::Read, .., move |r| tx.send(r).unwrap());
    gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    staging
        .get_mapped_range(..)
        .unwrap()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|p| {
            let bits = u16::from_le_bytes([p[0], p[1]]);
            assert!(bits < 0x7c00);
            let e = i32::from(bits >> 10);
            f64::from((bits & 1023) + if e > 0 { 1024 } else { 0 }) * det::powi(2., e.max(1) - 25)
        })
        .collect()
}

#[test]
#[allow(clippy::print_stderr)]
#[ignore = "explicit release GPU A/B, CP_E4_REFERENCE points at the reference crate's src"]
fn volume_timing() {
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("volume timing", &e);
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let (w, h) = (1920, 1080);
    let mut desc = FrameGraphDesc::new();
    let order = ["volume A", "volume B"];
    let passes = order.map(|name| desc.render_pass(name, &[], &[]));
    let mut graph = FrameGraph::new(&gpu, desc, (w, h)).unwrap();
    if !graph.gpu_timing_enabled() {
        return;
    }
    let texture = |format| {
        gpu.device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("volume timing"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
            .create_view(&Default::default())
    };
    let hdr = texture(wgpu::TextureFormat::Rgba16Float);
    let t = texture(wgpu::TextureFormat::Rgba16Float);
    let depth = texture(wgpu::TextureFormat::Depth32Float);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &t,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    }));
    gpu.queue.submit([encoder.finish()]);
    let camera = Camera {
        position: DVec3::ZERO,
        orientation: DQuat::IDENTITY,
        fov_y: 60_f32.to_radians(),
    };
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut variants = vec![("current", sky.pipelines.diffuse.clone())];
    let mut oracle = None;
    if let Some(src) = perf::reference("sky/background.wgsl") {
        let dense = src.replace(
            "let steps = sky.volume_centre_steps.w;",
            "let steps = 512.;",
        );
        if dense != src {
            oracle = Some(perf::fullscreen(
                &gpu,
                &dense,
                "fullscreen",
                "background",
                &[Some(&sky.pipelines.layout)],
            ));
        }
        variants.insert(
            0,
            (
                "reference",
                perf::fullscreen(
                    &gpu,
                    &src,
                    "fullscreen",
                    "background",
                    &[Some(&sky.pipelines.layout)],
                ),
            ),
        );
    }
    let ctx = ExtrasContext {
        gpu: &gpu,
        camera: &camera,
        aspect: w as f32 / h as f32,
        size: (w, h),
        render_to_clip: camera.render_to_clip(w as f32 / h as f32),
        jitter_ndc: [0.; 2],
        frame_index: 0,
        clock_ms: 0,
        depth: &depth,
        resolved: &t,
    };
    sky.set_frame(&SkyFrame {
        galaxy_to_render: DQuat::IDENTITY,
        eye_from_home_pc: DVec3::new(0., 0., 30000.),
        points: vec![],
        sun_centre_m: [0.; 3],
        sun_half_edge_m: 0.,
        sun_rotation: [0., 0., 0., 1.],
        sun_flux_rgb: [0.; 3],
        sun_visible: 1.,
        air: CameraAir::default(),
        exposure: 5e5,
        aperture_gain: 1.,
        magnitude_limit: 6.5,
        volume_weight: 1.,
    });
    let mut volume = vec![[1e-11, 1e-5]; 256 * 64 * 256];
    for label in ["homogeneous", "disc", "catalogue"] {
        if label == "catalogue" {
            let Some(path) = std::env::var_os("CP_E4_VOLUME") else {
                continue;
            };
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(bytes.len(), volume.len() * 8);
            for (p, s) in volume.iter_mut().zip(bytes.as_chunks::<8>().0) {
                *p = [
                    f32::from_le_bytes(s[..4].try_into().unwrap()),
                    f32::from_le_bytes(s[4..].try_into().unwrap()),
                ];
            }
        }
        if label == "disc" {
            for (i, p) in volume.iter_mut().enumerate() {
                let x = (i % 256) as f32 - 127.5;
                let y = ((i / 256) % 64) as f32 - 31.5;
                let z = (i / (256 * 64)) as f32 - 127.5;
                let density =
                    det::exp(f64::from(-y.abs() * 0.26 - (x * x + z * z).sqrt() * 0.023)) as f32;
                let arm = 1.1 + 0.7 * det::cos(f64::from(x * 0.19 + z * 0.13)) as f32;
                *p = [
                    1e-9 * density * arm,
                    2e-3 * density * det::exp(f64::from(-y.abs() * 0.52)) as f32 * arm,
                ];
            }
        }
        sky.set_galaxy_volume(&gpu, [256, 64, 256], &volume)
            .unwrap();
        sky.prepare(&gpu, &ctx).unwrap();
        let mut times = vec![Vec::new(); variants.len()];
        let outputs: Vec<_> = variants
            .iter()
            .map(|_| texture(wgpu::TextureFormat::Rgba16Float))
            .collect();
        let mut images = Vec::new();
        for i in 0..110 {
            // Both timestamps belong to one command buffer. Reverse AB/BA
            // each frame so periodic desktop work cannot favour one variant.
            let mut work = graph.begin_frame(&gpu).unwrap();
            for (j, &id) in passes[..variants.len()].iter().enumerate() {
                let variant = (i + j) % variants.len();
                sky.pipelines.diffuse = variants[variant].1.clone();
                {
                    let mut pass = work
                        .begin_render_pass(
                            id,
                            &wgpu::RenderPassDescriptor {
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &outputs[variant],
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                ..Default::default()
                            },
                        )
                        .unwrap();
                    sky.record_sky(&mut pass, &ctx);
                }
            }
            work.submit().unwrap();
            gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            graph.collect_timings();
            if i == 0 && oracle.is_some() {
                images.extend(outputs.iter().map(|view| red(&gpu, view)));
            }
            if i >= 10 {
                let result = graph.latest_timings().unwrap();
                for (j, &name) in order[..variants.len()].iter().enumerate() {
                    times[(i + j) % variants.len()].push(result.pass(name).unwrap().gpu_ms);
                }
            }
        }
        for ((variant, _), samples) in variants.iter().zip(times) {
            eprintln!(
                "{variant} {label} {:?} 1080p n=100 median/P99 ms {:.4?}",
                gpu.caps.adapter.backend,
                perf::summary(samples)
            );
        }
        if let Some(pipeline) = &oracle {
            sky.pipelines.diffuse = pipeline.clone();
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &hdr,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                sky.record_sky(&mut pass, &ctx);
            }
            gpu.queue.submit([enc.finish()]);
            let dense = red(&gpu, &hdr);
            let norm = dense.iter().map(|x| x * x).sum::<f64>();
            let mut reference_error = 0.;
            for ((variant, _), image) in variants.iter().zip(images) {
                let sq = image
                    .iter()
                    .zip(&dense)
                    .map(|(x, y)| (x - y) * (x - y))
                    .sum::<f64>();
                let error = (sq / norm).sqrt();
                if *variant == "reference" {
                    reference_error = error;
                } else {
                    // Allow half an output f16 ULP relative to the reference.
                    assert!(
                        error <= reference_error + 0.00049,
                        "{label}: {error} versus {reference_error}"
                    );
                }
                eprintln!("{variant} {label} relative RMS vs 512 samples {:.6}", error);
            }
        }
    }
}
