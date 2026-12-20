//! The E5 cloud layer (LICHT §6.7) through the real passes: the sea of a small cube body.
use super::*;
use crate::atmosphere::Profile;
use crate::settings::{RenderSettings, Tier};

/// Half edge of the body, whose sea is the cube's top face.
const RADIUS: f64 = 24.;

fn settings(clouds: bool) -> RenderSettings {
    RenderSettings {
        tier: Some(Tier::High),
        limb_divisor: 2,
        limb_steps: 4,
        clouds,
        ..Default::default()
    }
}

/// Looks down on still water under a closed layer 100 to 150 m up.
fn sea(gpu: &GpuContext, clouds: bool) -> (Cube, UniverseData) {
    let mut cube = Cube::with_material(
        gpu,
        false,
        GpuMaterial {
            roughness: 0.,
            average_color: [0.1; 3],
            ..Default::default()
        },
    );
    cube.renderer
        .configure_e5(gpu, settings(clouds), false)
        .unwrap();
    cube.renderer.set_cube_body(Some(RADIUS as f32));
    cube.lighting.up = Vec3::Z;
    let air = Profile {
        top: 8000.,
        scale_height: 2000.,
        taper: 1000.,
        extinction: [0.1, 0.2, 0.4],
        rayleigh: None,
        mie: None,
        mie_g: None,
        absorption: None,
        tint: None,
    };
    cube.renderer.set_medium(air.medium().unwrap(), false);
    let mut u = table();
    let eye = cube.camera.position;
    u.air.up_column = [0., 0., 1., 1.];
    u.lights[0].centre_radius = [-eye.x as f32, -eye.y as f32, -eye.z as f32, RADIUS as f32];
    u.lights[0].solar_rgb = [3., 2., 1., 0.];
    u.lights[0].extinction_top = [0.1, 0.2, 0.4, 8000.];
    u.reserved_tail[0] = [100_f32, 150., 1., 100.].map(f32::to_bits);
    u.reserved_tail[1] = [1_f32.to_bits(), 1_f32.to_bits(), 1_f32.to_bits(), 7];
    (cube, u)
}

/// The HDR image with the eye at `altitude` for the atmosphere and the layer's fade.
fn at(cube: &mut Cube, gpu: &GpuContext, u: &mut UniverseData, altitude: f32) -> Vec<[f32; 4]> {
    u.exposure_fill[2] = altitude;
    cube.renderer.set_universe(gpu, Some(u.bytes())).unwrap();
    cube.render(gpu);
    cube.hdr(gpu)
}

/// The pixel in the middle of the image lies on the water.
const WATER: usize = 64 * 32 + 32;

#[test]
fn a_sea_seen_from_above_the_fade_never_mirrors_an_old_cloud_table() {
    let Some(gpu) = gpu() else { return };
    let (mut clear, mut u) = sea(&gpu, false);
    let [low, high] = [32., 5000.].map(|a| at(&mut clear, &gpu, &mut u, a));
    let (mut cloudy, mut u) = sea(&gpu, true);
    // Cold start above 4 km: nothing has written the table yet.
    assert_eq!(at(&mut cloudy, &gpu, &mut u, 5000.), high);
    // Under the layer the water shows it, so the table holds clouds from here on.
    let under = at(&mut cloudy, &gpu, &mut u, 32.);
    assert!((under[WATER][2] - low[WATER][2]).abs() > 0.01 * low[WATER][2]);
    assert_eq!(at(&mut cloudy, &gpu, &mut u, 5000.), high);
}

#[test]
fn a_blinding_cloud_stays_finite_in_the_mirror() {
    let Some(gpu) = gpu() else { return };
    let (mut cube, mut u) = sea(&gpu, true);
    // Overflows in the shader. A finite colour would only saturate in the target.
    cube.lighting.sun_color = Vec3::splat(1000.);
    let bright = f32::MAX.to_bits();
    u.reserved_tail[1] = [bright, bright, bright, 7];
    // Water seen from above reflects two per cent. An infinite table would pin every channel
    // to the limit of the HDR target instead.
    let water = at(&mut cube, &gpu, &mut u, 32.)[WATER];
    assert!(
        water[..3].iter().all(|&c| c > 100. && c < 6000.),
        "{water:?}"
    );
}

#[test]
fn an_odd_window_keeps_both_render_rows_of_the_clouds_at_the_horizon() {
    let Some(gpu) = gpu() else { return };
    let height = 63;
    let mut scenes = [2, 1].map(|divisor: u32| {
        let (mut cube, mut u) = sea(&gpu, true);
        let exact = RenderSettings {
            limb_divisor: divisor,
            ..settings(true)
        };
        cube.renderer.configure_e5(&gpu, exact, false).unwrap();
        cube.target =
            HeadlessTarget::new(&gpu, 64, height, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
        // Past the body, level with its horizon, into a broken layer.
        let eye = DVec3::new(100., 16., 56.);
        cube.camera = Camera::look_at(eye, eye + DVec3::X, DVec3::Z, 1.);
        u.lights[0].centre_radius = [-100., -16., -56., RADIUS as f32];
        // Scattered clouds fade where the shell turns from the camera's up, on a body this small
        // at once. A closed layer with openings reaches the horizon.
        u.reserved_tail[0][2] = 0.9_f32.to_bits();
        (cube, u)
    });
    // The view covers a small part of the layer. Take the first pattern with an edge in it.
    let mut contrast = 0_f32;
    for seed in 7..23 {
        let [half, exact] = scenes.each_mut().map(|(cube, u)| {
            u.reserved_tail[1][3] = seed;
            at(cube, &gpu, u, 32.)
        });
        // The band of two rows per texel reaches 20 degrees up and down from the middle.
        for y in 18..44 {
            // The odd columns are traced themselves, so nothing is interpolated here.
            for x in (1..64).step_by(2) {
                let i = 64 * y + x;
                contrast = det::max(contrast, (exact[i][3] - exact[i - 64][3]).abs());
                assert!(
                    (half[i][3] - exact[i][3]).abs() < 0.004,
                    "seed {seed} ({x}, {y}): {} for {}",
                    half[i][3],
                    exact[i][3]
                );
            }
        }
        if contrast > 0.03 {
            return;
        }
    }
    panic!("the rows differ by {contrast} at most");
}
