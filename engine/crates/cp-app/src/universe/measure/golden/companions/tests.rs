use super::*;
use cp_render::settings::{RenderSettings, Tier};
use cp_render::shader::{ShaderLibrary, ShaderTarget};
use cp_render::voxel::light_frame::LightFrame;

fn frame() -> LightFrame {
    let settings = RenderSettings {
        tier: Some(Tier::High),
        haze_blur: true,
        ..Default::default()
    };
    LightFrame::new(settings, soft::SIZE, 0, None).unwrap()
}

#[test]
fn g1_c25_production_shader_and_depth_setup_validate() {
    ShaderLibrary::builtin()
        .validate("post/soft.wgsl", &ShaderTarget::baseline())
        .unwrap();
    validate(&soft::setup_shader()).unwrap();
}

#[test]
fn g1_c25_detects_missing_blur_and_protected_sample_leaks() {
    let pixels = soft::fixture();
    let input: Vec<_> = pixels.iter().map(|p| p.scene).collect();
    for mode in [
        soft::Case::Band,
        soft::Case::Haze,
        soft::Case::Map,
        soft::Case::Telescope,
    ] {
        let expected = soft::reference(&pixels, &frame(), mode);
        let report = soft::compare(&pixels, &expected, mode);
        assert!(
            report.pass(mode),
            "{mode:?} mixed={} changed={} protected={}",
            report.mixed,
            report.eligible_changes,
            report.protected_changes
        );
        assert_eq!(report.protected_changes, 0);
        if matches!(mode, soft::Case::Map | soft::Case::Telescope) {
            assert_eq!(expected, input);
            continue;
        }
        assert!(report.eligible_changes > 0);
        assert!(!soft::compare(&pixels, &input, mode).pass(mode));
        let mut leak = expected.clone();
        let k = pixels.iter().position(|p| p.depth == 0.).unwrap();
        leak[k][2] += 0.5;
        let error = soft::compare(&pixels, &leak, mode);
        assert_eq!(error.protected_changes, 1);
        assert!(!error.pass(mode));
        let poisoned = expected
            .into_iter()
            .map(|mut p| {
                p[0] += 0.5;
                p
            })
            .collect::<Vec<_>>();
        assert!(soft::compare(&pixels, &poisoned, mode).mixed > 0);
    }
}

#[test]
fn g1_c26_shader_and_crossing_diagnostics_reject_bad_evidence() {
    validate(&cloud::probe_shader().unwrap()).unwrap();
    let hit = DVec3::new(0., 0., 22230.);
    assert!(cloud::anchored(hit, hit, 20480., 1750.));
    assert!(!cloud::anchored(hit, hit + DVec3::X * 1.1, 20480., 1750.));
    assert!(!cloud::anchored(hit, hit, 20480., 1770.));
    assert!(cloud::crossing(&[1., 1., 0.3, 1., 1.]));
    assert!(!cloud::crossing(&[1.; 5]));
    assert!(!cloud::crossing(&[1., 1., f32::NAN, 1., 1.]));
    assert!(!cloud::crossing(&[1., 1., 0.3, 1., 1.01]));
    assert!(!cloud::crossing(&[]));
}

#[test]
fn g1_c26_coordinates_follow_the_actual_level_even_far_from_the_face_centre() {
    use cp_universe::{CubeGravity, CubeGravityShape, GravityField};
    let radius = 20_480.;
    let g = GravityField::Cube(
        CubeGravity::new(radius, 1., CubeGravityShape::for_half_edge(radius)).unwrap(),
    );
    // On the real +Z fixture grid the z-only estimate misses by > 1 m.
    let p = DVec3::new(1920., 1920., radius);
    let z_only = p + DVec3::Z * 1750.;
    assert!(g.altitude(z_only) > 1751.);
    assert!(!cloud::anchored(z_only, z_only, radius, 1750.));
    let sun = DVec3::new(0.5, 0., 0.75f64.sqrt());
    let mark = cloud::coordinates(&g, p, sun, 1600., 1900.).unwrap();
    let point = |i: usize| DVec3::from_array([mark[i][0], mark[i][1], mark[i][2]].map(f64::from));
    let actual = point(1);
    assert!(cloud::anchored(actual, actual, radius, 1750.));
    assert!((actual - p).cross(sun).length() < 0.01);
    for (i, h) in [1750., 100., 800., 1599.5, 1600.5, 1750., 1899.5, 1900.5]
        .into_iter()
        .enumerate()
    {
        assert!((g.altitude(point(i + 1)) - h).abs() < 0.005);
        assert!((f64::from(mark[i + 1][3]) - h).abs() < 0.005);
        if i >= 3 {
            assert_eq!(point(i + 1).truncate(), actual.truncate());
        }
    }
    assert!(cloud::coordinates(&g, p, DVec3::NEG_Z, 1600., 1900.).is_none());
}
