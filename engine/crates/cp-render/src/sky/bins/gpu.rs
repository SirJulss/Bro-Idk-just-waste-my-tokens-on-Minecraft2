//! Real map scatter, sky layer and Rgba16Float read-back. The catalogue
//! projects into non-overlapping 40-square cells, one subpixel offset per cell.
use super::super::{
    CameraAir, DQuat, DVec3, ExtrasContext, FrameExtras, SkyFrame, SkyRenderer, StarVertex, det,
    test_output::{self, output},
};
use crate::{
    gpu::{GpuContext, GpuError, GpuOptions},
    voxel::Camera,
};

const W: u32 = 1600;
const H: u32 = 1000;
const CELL: u32 = 40;

fn image(gpu: &GpuContext, format: wgpu::TextureFormat) -> wgpu::TextureView {
    test_output::image(gpu, (W, H), format)
}

fn rank(i: u32) -> u32 {
    (i * 377) % 1000
}

fn flux(i: u32) -> [f32; 3] {
    // All 1000 peaks qualify for glare, 256 get it. Enough intensity for
    // red and blue cores to cross the 64-unit boundary on the same taps.
    if rank(i) < 256 {
        [1000., 24., 345.]
    } else {
        [160., 32., 53.]
    }
}

fn catalogue(focal: f32) -> Vec<StarVertex> {
    (0..1000)
        .map(|i| {
            let x = (i % (W / CELL) * CELL + CELL / 2) as f32 + i as f32 * 0.001;
            let y = (i / (W / CELL) * CELL + CELL / 2) as f32 + rank(i) as f32 * 0.001;
            let v = [
                (x - W as f32 * 0.5) / focal,
                (H as f32 * 0.5 - y) / focal,
                -1.,
            ];
            let forward = 1. / (1. + v[0] * v[0] + v[1] * v[1]).sqrt();
            let sr = forward * forward * forward / (focal * focal);
            StarVertex {
                offset_pc: v,
                flux_rgb: flux(i).map(|f| f * sr),
            }
        })
        .collect()
}

fn check_flux(pixels: &[u8]) {
    let mut sums = [[0f64; 3]; 1000];
    let mut wings = [false; 1000];
    for (j, pixel) in pixels.as_chunks::<8>().0.iter().enumerate() {
        let x = j as u32 % W;
        let y = j as u32 / W;
        let i = (y / CELL * (W / CELL) + x / CELL) as usize;
        if pixel[..6] == [0; 6] {
            continue;
        }
        for (sum, c) in sums[i].iter_mut().zip(pixel.as_chunks::<2>().0) {
            let b = u16::from_le_bytes(*c);
            assert!(b < 0x7c00);
            let e = i32::from(b >> 10);
            *sum +=
                f64::from((b & 1023) + if e > 0 { 1024 } else { 0 }) * det::powi(2., e.max(1) - 25);
        }
        if (x % CELL).abs_diff(CELL / 2) > 4 || (y % CELL).abs_diff(CELL / 2) > 4 {
            wings[i] = true;
        }
    }
    for (i, total) in sums.into_iter().enumerate() {
        assert_eq!(wings[i], rank(i as u32) < 256, "glare eligibility at {i}");
        for (v, wanted) in total.into_iter().zip(flux(i as u32)) {
            assert!(
                (v / f64::from(wanted) - 1.).abs() <= 1e-3,
                "flux at {i}: got {v}, expected {wanted}"
            );
        }
    }
}

#[test]
fn e5_map_catalogue_gpu_flux_glare_and_repeatability() {
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("map bins", &e);
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let camera = Camera {
        position: DVec3::ZERO,
        orientation: DQuat::IDENTITY,
        fov_y: 60_f32.to_radians(),
    };
    let aspect = W as f32 / H as f32;
    let hdr = image(&gpu, wgpu::TextureFormat::Rgba16Float);
    let ctx = ExtrasContext {
        gpu: &gpu,
        camera: &camera,
        aspect,
        size: (W, H),
        render_to_clip: camera.render_to_clip(aspect),
        jitter_ndc: [0.; 2],
        frame_index: 0,
        clock_ms: 0,
        depth: &image(&gpu, wgpu::TextureFormat::Depth32Float),
        resolved: &image(&gpu, wgpu::TextureFormat::Rgba16Float),
    };
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_stars(
        &gpu,
        &catalogue(0.5 * H as f32 * camera.projection(aspect).y_axis.y),
    )
    .unwrap();
    sky.set_frame(&SkyFrame {
        galaxy_to_render: DQuat::IDENTITY,
        eye_from_home_pc: DVec3::ZERO,
        points: vec![],
        sun_centre_m: [0.; 3],
        sun_half_edge_m: 0.,
        sun_rotation: [0., 0., 0., 1.],
        sun_flux_rgb: [0.; 3],
        sun_visible: 1.,
        air: CameraAir::default(),
        exposure: 1.,
        aperture_gain: 1.,
        magnitude_limit: 6.5,
        volume_weight: 0.,
    });
    assert_eq!((sky.map_bin_pipeline_count(), sky.map_bin_bytes()), (0, 0));
    assert!(!sky.uses_sky_bins());
    sky.set_map_bins(true);
    let a = output(&mut sky, &ctx, &hdr);
    assert_eq!(sky.map_bin_pipeline_count(), 2);
    assert!(sky.uses_sky_bins());
    check_flux(&a);
    let b = output(&mut sky, &ctx, &hdr);
    assert!(a == b, "still map output changed");
    sky.set_map_bins(false);
    assert!(!sky.uses_sky_bins());
}
