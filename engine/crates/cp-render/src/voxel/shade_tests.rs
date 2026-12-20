//! The light of faces in the shade (LICHT §5 and §6.5) through the real passes: the side of a cube
//! that hangs free over an airless body, turned away from the sun.
use super::*;
use crate::settings::{RenderSettings, Tier};

/// The sun stands 60 degrees high behind the wall.
const SUN: [f32; 3] = [0.5, 0., 0.866_025_4];

/// The middle of the wall at x = 8, seen level, under a closed layer 100 to 150 m up.
fn wall(gpu: &GpuContext, settings: RenderSettings) -> [f32; 4] {
    let mut cube = Cube::new(gpu, false);
    cube.renderer.configure_e5(gpu, settings, false).unwrap();
    cube.lighting.up = Vec3::Z;
    cube.lighting.sun_direction = Vec3::from_array(SUN);
    let eye = DVec3::new(-8., 16., 16.);
    cube.camera = Camera::look_at(eye, eye + DVec3::X, DVec3::Z, 1.);
    let mut u = table();
    u.air.up_column = [0., 0., 1., 1.];
    // The eye and the wall stand some metres over the middle of a wide face.
    u.lights[0].centre_radius = [0., 0., -1040., 1024.];
    u.lights[0].sun_angle = [SUN[0], SUN[1], SUN[2], 0.009];
    u.lights[0].solar_rgb = [3., 2., 1., 0.];
    u.lights[0].shine_dir = [0., 0., -1., 0.];
    u.exposure_fill[2] = 16.;
    u.reserved_tail[0] = [100_f32, 150., 1., 100.].map(f32::to_bits);
    u.reserved_tail[1] = [1_f32.to_bits(), 0.5_f32.to_bits(), 0.25_f32.to_bits(), 7];
    cube.renderer.set_universe(gpu, Some(u.bytes())).unwrap();
    // One whole cycle of the clipmap's refresh, and as many frames of the ambient occlusion.
    for _ in 0..20 {
        cube.render(gpu);
    }
    cube.hdr(gpu)[32 * 64 + 32]
}

fn settings(clouds: bool) -> RenderSettings {
    RenderSettings {
        tier: Some(Tier::High),
        limb_divisor: 2,
        limb_steps: 4,
        clouds,
        ..Default::default()
    }
}

#[test]
fn the_light_a_cloud_layer_takes_from_the_sun_returns_to_the_shade() {
    let Some(gpu) = gpu() else { return };
    let black = wall(&gpu, settings(false));
    assert!(black[..3].iter().all(|&c| c < 1e-6), "{black:?}");
    let free = wall(&gpu, settings(true));
    // The layer takes three quarters of the beam and sends half of them down in its own colour.
    // A wall receives 0.59 of what falls on level ground. The exposure is 2.
    let level = 0.5 * 0.75 * SUN[2] / std::f32::consts::PI * 0.59 * 2.;
    for (got, sun) in free.into_iter().zip([3., 2. * 0.5, 0.25]) {
        let want = sun * level;
        assert!((got / want - 1.).abs() < 0.02, "{free:?} for {want}");
    }

    // Nothing stands in front of the wall. Its own block fills three of the clipmap's eight
    // cones, but the 0.59 have already left out the half of the sky behind it.
    let measured = wall(
        &gpu,
        RenderSettings {
            clipmap_levels: 4,
            clipmap_size: 64,
            gtao_directions: 4,
            gtao_half: true,
            ..settings(true)
        },
    );
    for (got, want) in measured.into_iter().zip(free).take(3) {
        assert!((got / want - 1.).abs() < 0.02, "{measured:?} for {free:?}");
    }
}
