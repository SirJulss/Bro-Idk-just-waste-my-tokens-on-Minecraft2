//! The histories over a step of dynamic resolution (LICHT §7.2).
use super::*;
use crate::atmosphere::Profile;
use crate::settings::{RenderSettings, Tier};

pub(super) fn settings(render_scale: f32) -> RenderSettings {
    RenderSettings {
        tier: Some(Tier::High),
        render_scale,
        dynamic_resolution: true,
        gtao_directions: 2,
        gtao_half: true,
        clipmap_levels: 2,
        clipmap_size: 32,
        froxels: [16, 16, 16],
        limb_divisor: 2,
        limb_steps: 4,
        ..Default::default()
    }
}

/// The lit cube in thin air, after enough frames for every history to settle.
fn settled(gpu: &GpuContext) -> Cube {
    let mut cube = Cube::new(gpu, true);
    // On path A a scale step also replaces the Hi-Z pyramid.
    cube.renderer.set_hiz(true);
    cube.renderer.configure_e5(gpu, settings(1.), true).unwrap();
    let air = Profile {
        top: 1000.,
        scale_height: 200.,
        taper: 100.,
        extinction: [0.1, 0.2, 0.4],
        rayleigh: None,
        mie: None,
        mie_g: None,
        absorption: None,
        tint: None,
    };
    cube.renderer.set_medium(air.medium().unwrap(), false);
    let mut u = table();
    u.lights[0].solar_rgb = [3., 2., 1., 0.];
    u.lights[0].extinction_top = [0.1, 0.2, 0.4, 1000.];
    cube.renderer.set_universe(gpu, Some(u.bytes())).unwrap();
    for frame in 0..48 {
        assert_eq!(cube.render(gpu).taa_cut, frame == 0);
    }
    cube
}

/// What the last frame told the shaders: froxels reprojected, clipmap carried over.
fn carried(cube: &Cube, gpu: &GpuContext) -> [bool; 2] {
    let light = cube.renderer.light.as_ref().unwrap();
    let froxels = read_words(gpu, light.atmosphere.history_buffer(), 0, 20).unwrap();
    let clipmap = read_words(gpu, &light.clipmap.uniform, 0, 20).unwrap();
    [f32::from_bits(froxels[19]) == 1., clipmap[19] & 1 == 0]
}

fn difference(a: &[[f32; 4]], b: &[[f32; 4]]) -> f32 {
    let sum: f32 = a
        .iter()
        .flatten()
        .zip(b.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .sum();
    sum / a.len() as f32
}

#[test]
fn a_step_of_dynamic_resolution_keeps_taa_froxels_and_clipmap() {
    let Some(gpu) = gpu() else { return };
    let mut cube = settled(&gpu);
    let size = cube.target.size();
    let pipelines = cube.renderer.pipeline_count();
    // From native to scaled targets, between two scaled sizes and back to native.
    for (from, to) in [(1., 0.95), (0.95, 0.9), (0.95, 1.)] {
        let mut step = |cut: bool| {
            cube.renderer
                .configure_e5(&gpu, settings(from), true)
                .unwrap();
            for _ in 0..48 {
                cube.render(&gpu);
            }
            let before = cube.resolve(&gpu);
            assert_eq!(carried(&cube, &gpu), [true; 2]);
            // The return value still restarts the governor's timestamp sequence.
            assert!(
                cube.renderer
                    .configure_e5(&gpu, settings(to), true)
                    .unwrap()
            );
            if cut {
                cube.renderer.reset_temporal_history();
            }
            assert_eq!(cube.renderer.is_taa_cut(&cube.camera, size), cut);
            assert_eq!(cube.render(&gpu).taa_cut, cut);
            let change = difference(&before, &cube.resolve(&gpu));
            (change, carried(&cube, &gpu))
        };
        let (kept, carried) = step(false);
        let (restarted, dropped) = step(true);
        assert_eq!(carried, [true; 2], "froxels and clipmap {from} to {to}");
        assert_eq!(dropped, [false; 2], "a cut still drops them");
        assert!(
            kept < 0.25 * restarted,
            "{from} to {to}: {kept} against {restarted}"
        );
    }
    assert_eq!(cube.renderer.pipeline_count(), pipelines);
}

#[test]
fn any_other_change_of_the_settings_still_restarts_every_history() {
    let Some(gpu) = gpu() else { return };
    let mut cube = settled(&gpu);
    let size = cube.target.size();
    let other = RenderSettings {
        bloom: true,
        ..settings(0.95)
    };
    cube.renderer.configure_e5(&gpu, other, true).unwrap();
    assert!(cube.renderer.is_taa_cut(&cube.camera, size));
    cube.render(&gpu);
    assert_eq!(carried(&cube, &gpu), [false; 2]);
    // A reset that no frame has taken yet survives a scale step.
    cube.render(&gpu);
    assert_eq!(carried(&cube, &gpu), [true; 2]);
    let next = RenderSettings {
        limb_steps: 5,
        ..other
    };
    cube.renderer.configure_e5(&gpu, next, true).unwrap();
    let scaled = RenderSettings {
        render_scale: 0.9,
        ..next
    };
    cube.renderer.configure_e5(&gpu, scaled, true).unwrap();
    cube.render(&gpu);
    assert_eq!(carried(&cube, &gpu), [false; 2]);
}
