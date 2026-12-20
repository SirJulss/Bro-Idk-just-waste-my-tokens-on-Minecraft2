//! An independent face-on reference in the actual E5 sky layer. No tone
//! mapping, atmosphere, stars, geometry or simulated occultation.
use super::super::{CameraAir, DQuat, DVec3, ExtrasContext, SkyFrame, SkyRenderer, test_output};
use crate::{
    gpu::{GpuContext, GpuError, GpuOptions},
    voxel::Camera,
};
use cp_core::{det, math::DVec2};

const SIZE: (u32, u32) = (1920, 1080);
const EYE: f64 = 4.;
const Y: DVec3 = DVec3::new(0.2126, 0.7152, 0.0722);

fn colour(pixel: &[u8; 8]) -> DVec3 {
    let channels = pixel.as_chunks::<2>().0;
    DVec3::from_array(std::array::from_fn(|i| {
        let bits = u16::from_le_bytes(channels[i]);
        assert!(bits < 0x7c00, "invalid solar component {bits:x}");
        let exp = i32::from(bits >> 10);
        let m = (bits & 1023) + if exp > 0 { 1024 } else { 0 };
        f64::from(m) * det::powi(2., exp.max(1) - 25)
    }))
}

// Hash the nine neighbouring cell coordinates independently of the shader,
// then sort by distance. The camera looks at local +Z, face number four.
fn cell(uv: DVec2) -> f64 {
    let p = uv * 20.;
    let square = p.floor().as_ivec2();
    let mut distances = [0.; 9];
    for (i, d) in distances.iter_mut().enumerate() {
        let x = square.x + i as i32 % 3 - 1;
        let y = square.y + i as i32 / 3 - 1;
        let mut h = (x as u32).wrapping_mul(0x8da6_b343)
            ^ (y as u32).wrapping_mul(0xd816_3841)
            ^ 4u32.wrapping_mul(0xcb1a_b31f);
        h = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
        h = (h ^ (h >> 15)).wrapping_mul(0x846c_a68b);
        h ^= h >> 16;
        let jitter = DVec2::new(f64::from(h & 65535), f64::from(h >> 16)) / 65535.;
        *d = (DVec2::new(x.into(), y.into()) + jitter).distance(p);
    }
    distances.sort_unstable_by(f64::total_cmp);
    let t = det::clamp((distances[1] - distances[0]) / 0.4, 0., 1.);
    t * t * (3. - 2. * t)
}

#[test]
fn e5_solar_reference_lanes_and_cores_cover_the_modulation_range() {
    let mut low = 1.;
    let mut high = 0.;
    let mut sum = 0.;
    for i in 0..40000 {
        let p = DVec2::new(f64::from(i % 200), f64::from(i / 200)) + DVec2::splat(0.5);
        let value = cell(p / 100. - DVec2::ONE);
        low = det::min(low, value);
        high = det::max(high, value);
        sum += value;
    }
    assert!(low < 0.001 && high > 0.999);
    assert!((sum / 40000. - 0.5675).abs() < 0.015, "{}", sum / 40000.);
}

fn inspect(pixels: &[u8], focal: f64) {
    let centre = DVec2::new(SIZE.0.into(), SIZE.1.into()) * 0.5;
    let mut flux = 0.;
    let mut loops = 0;
    let mut quiet = Vec::new();
    let mut bright = 0.;
    let mut edge = 0.;
    let mut centre_y = 0.;
    let mut n_edge = 0;
    let mut n_centre = 0;
    for (i, pixel) in pixels.as_chunks::<8>().0.iter().enumerate() {
        let position = DVec2::new(
            (i % SIZE.0 as usize) as f64 + 0.5,
            (i / SIZE.0 as usize) as f64 + 0.5,
        );
        let slope = (position - centre) * DVec2::new(1., -1.) / focal;
        let direction_cosine = 1. / (1. + slope.length_squared()).sqrt();
        let uv = slope * (EYE - 1.);
        let radius = uv.abs().max_element();
        let rgb = colour(pixel);
        let y = Y.dot(rgb);
        flux += y * direction_cosine * direction_cosine * direction_cosine / (focal * focal);
        if radius > 1.02 && rgb.x > 0.05 && rgb.x > rgb.z * 4. {
            loops += 1;
        }
        if radius > 0.99 {
            continue;
        }
        if radius > 0.965 {
            edge += y;
            n_edge += 1;
        } else if radius < 0.06 {
            assert!(rgb.x > rgb.y && rgb.y > rgb.z * 2., "filter {rgb}");
            centre_y += y;
            n_centre += 1;
        }
        let base = (0.4 + 0.6 * direction_cosine)
            * (1. - 0.2 * radius * radius)
            * (1. - 0.35 * radius * radius);
        let local = y / base;
        let penumbra = [
            (0.27, -0.18, 0.085),
            (-0.4, 0.46, 0.11),
            (-0.52, -0.35, 0.07),
        ]
        .map(|(x, y, r)| uv.distance(DVec2::new(x, y)) / r)
        .into_iter()
        .fold(f64::INFINITY, det::min);
        if penumbra >= 2. {
            if i % 7 == 0 {
                quiet.push((local, 1. + 0.0875 * (cell(uv) - 0.5675)));
            }
        } else if penumbra > 1. {
            bright = det::max(bright, local);
        }
    }
    // Fit only one constant (the surface's integrated normalization).
    let gain = quiet.iter().map(|(a, b)| a / b).sum::<f64>() / quiet.len() as f64;
    let rms = (quiet
        .iter()
        .map(|(a, b)| {
            let error = a / gain - b;
            error * error
        })
        .sum::<f64>()
        / quiet.len() as f64)
        .sqrt();
    assert!(quiet.len() > 10000 && rms < 0.002, "cell RMS {rms}");
    assert!(bright > 1.09 * gain, "facula peak {}", bright / gain);
    assert!(edge / f64::from(n_edge) <= 0.8 * centre_y / f64::from(n_centre));
    assert!(loops > 100, "only {loops} exterior filament pixels");
    assert!(
        (flux - 1.).abs() <= 0.01,
        "integrated filtered luminance {flux}"
    );
}

#[test]
fn e5_solar_surface_gpu_under_the_gpu_lock() {
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("E5 sun surface", &e);
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let camera = Camera {
        position: DVec3::ZERO,
        orientation: DQuat::IDENTITY,
        fov_y: 60_f32.to_radians(),
    };
    let aspect = SIZE.0 as f32 / SIZE.1 as f32;
    let target = |format| test_output::image(&gpu, SIZE, format);
    let hdr = target(wgpu::TextureFormat::Rgba16Float);
    let ctx = ExtrasContext {
        gpu: &gpu,
        camera: &camera,
        aspect,
        size: SIZE,
        render_to_clip: camera.render_to_clip(aspect),
        jitter_ndc: [0.; 2],
        frame_index: 0,
        clock_ms: 0,
        depth: &target(wgpu::TextureFormat::Depth32Float),
        resolved: &target(wgpu::TextureFormat::Rgba16Float),
    };
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_e5_sun(true, true);
    sky.set_frame(&SkyFrame {
        galaxy_to_render: DQuat::IDENTITY,
        eye_from_home_pc: DVec3::ZERO,
        points: vec![],
        sun_centre_m: [0., 0., -EYE as f32],
        sun_half_edge_m: 1.,
        sun_rotation: [0., 0., 0., 1.],
        sun_flux_rgb: [1.25433, 0.96583, 0.58954],
        sun_visible: 1.,
        air: CameraAir::default(),
        exposure: 1.,
        aperture_gain: 1.,
        magnitude_limit: 6.5,
        volume_weight: 0.,
    });
    let pixels = test_output::output(&mut sky, &ctx, &hdr);
    inspect(
        &pixels,
        0.5 * f64::from(SIZE.1) * f64::from(camera.projection(aspect).y_axis.y),
    );
    let repeat = test_output::output(&mut sky, &ctx, &hdr);
    assert!(pixels == repeat, "static solar image changed");
}
