use super::*;

fn raster(width: u32, height: u32) -> RgbaImage {
    RgbaImage {
        width,
        height,
        srgb: true,
        pixels: vec![0; (width * height * 4) as usize],
    }
}

#[test]
fn night_approach_excludes_sky_foreground_and_limb_from_the_mean() {
    let mut image = raster(9, 9);
    image.pixels.fill(255);
    let mut slot = [0; 81];
    let mut depth = [8000.; 81];
    let mut hdr = [[1.; 3]; 81];
    // Two kilometres per pixel. The small central circle covers nine
    // pixels, of which one is sky and one belongs to another body.
    for (i, sample) in hdr.iter_mut().enumerate() {
        let x = i % 9;
        let y = i / 9;
        if (1..=7).contains(&x) && (1..=7).contains(&y) && i != 39 && i != 41 {
            image.pixels[4 * i..4 * i + 3].fill(32);
            *sample = [0.125; 3];
        }
    }
    slot[39] = 1;
    depth[41] = 0.;
    let frame = Frame {
        slot: Some(&slot),
        depth_m: Some(&depth),
        hdr: Some(&hdr),
        ..Frame::default()
    };
    let means = night_approach(&image, frame, 8, 2. * 1.125_f64.atan(), 8000.).unwrap();
    assert_eq!(means.at("centre_3km.samples"), Some(&Json::from(7)));
    assert_eq!(means.at("night_face.samples"), Some(&Json::from(35)));
    for key in ["night_face", "centre_3km"] {
        let row = means.at(key).unwrap();
        assert_eq!(row.at("mean_code").unwrap().as_f64(), Some(32.));
        assert!((row.at("mean_hdr").unwrap().as_f64().unwrap() - 0.125).abs() < 1e-10);
    }
}

#[test]
fn g1_night_distributions_keep_both_halves_and_the_original_riser_mask() {
    let mut image = raster(5, 1);
    let mut masks = Masks::new(5, 1);
    for (i, gap) in [0.8, 0.1, 0.5, 1.0].into_iter().enumerate() {
        masks.mark(i, 2);
        masks.mark(i, 3);
        masks.note_riser(i, gap);
        image.pixels[i * 4..i * 4 + 3].fill([0, 20, 10, 0][i]);
    }
    masks.mark(4, 1);
    masks.mark(4, 3);
    let hdr = [[0.; 3], [3.; 3], [2.; 3], [1.; 3], [16.; 3]];
    let frame = Frame {
        hdr: Some(&hdr),
        ..Frame::default()
    };
    let stats = masks.collect(E5Shot::Night, 4, &image, frame);
    let row = stats[2].summary("riser", 2);
    let d = row.at("night_distribution").unwrap();
    assert_eq!(row.at("samples"), Some(&Json::from(4)));
    assert_eq!(stats[3].count, 5);
    for (key, expected) in [
        ("hdr_y.min", 0.),
        ("hdr_y.q1", 0.75),
        ("hdr_y.median", 1.5),
        ("hdr_y.q3", 2.25),
        ("hdr_y.p95", 2.85),
        ("hdr_y.max", 3.),
        ("hdr_y.mean", stats[2].mean_hdr().unwrap()),
        ("hdr_y.zero_count", 1.),
        ("code_y.mean", stats[2].mean_code().unwrap()),
        ("linear_y.mean", stats[2].mean_linear().unwrap()),
        ("upper.hdr_y.samples", 2.),
        ("upper.hdr_y.min", 2.),
        ("lower.hdr_y.mean", 0.5),
        ("lower.code_y.zero_count", 2.),
    ] {
        assert!(
            (d.at(key).unwrap().as_f64().unwrap() - expected).abs() < 1e-10,
            "{key}"
        );
    }
    let missing = masks.collect(E5Shot::Night, 4, &image, Frame::default());
    assert_eq!(
        missing[2]
            .summary("riser", 2)
            .at("night_distribution.hdr_y"),
        Some(&Json::Null)
    );
    let noon = masks.collect(E5Shot::Noon, 4, &image, frame);
    assert!(
        noon[2]
            .summary("horizon", 2)
            .get("night_distribution")
            .is_none()
    );
}

#[test]
fn g1_rounded_native_size_needs_the_actual_resolve_offsets() {
    let image = raster(4, 2);
    let scaled = Frame {
        render_size: Some((4, 2)),
        scaled_resolve: true,
        ..Default::default()
    };
    assert!(scaled.validate(&image).is_err());
    let mut offsets = [[0, 0]; 8];
    offsets[1] = [-1, 0];
    let captured = Frame {
        render_delta: Some(&offsets),
        ..scaled
    };
    assert!(captured.validate(&image).is_ok());
    let native = Frame {
        scaled_resolve: false,
        ..captured
    };
    assert!(native.validate(&image).is_err());
}

#[test]
fn g1_masks_are_derived_from_geometry_before_reading_any_luminance() {
    let image = raster(4, 2);
    let frame = Frame {
        depth_m: Some(&[1.; 8]),
        shadow: Some(&[0., 0.1, 0.49, 0.5, 0.9, 1., 0., 1.]),
        ..Default::default()
    };
    assert!(frame.validate(&image).is_ok());
    let short = Frame {
        normal: Some(&[[0., 1., 0.]; 7]),
        ..frame
    };
    assert!(short.validate(&image).is_err());
    let bad = Frame {
        depth_m: Some(&[f32::NAN; 8]),
        ..Default::default()
    };
    assert!(bad.validate(&image).is_err());
    let bright = Frame {
        shadow: Some(&[1.1; 8]),
        ..Default::default()
    };
    assert!(bright.validate(&image).is_err());
    assert_eq!(frame.in_shadow(2), Some(true));
    assert_eq!(frame.in_shadow(3), Some(false));
    assert_eq!(Frame::default().in_shadow(2), None);
}

#[test]
fn g1_missing_samples_and_missing_hdr_stay_unmeasured() {
    let mut measurements = Checks::default();
    let empty = Stats::default();
    measurements.check("shadow", empty.mean_code(), |y| y >= 3.);
    assert_eq!(measurements.status(), "unmeasured");
    let mut black = Stats::default();
    black.record([0, 0, 0], None);
    assert_eq!(black.mean_code(), Some(0.));
    assert_eq!(black.mean_hdr(), None);
    measurements.check("riser", black.mean_code(), |y| y >= 3.);
    assert_eq!(measurements.status(), "failed");
    assert_eq!(ratio(Some(1.), Some(0.)), None);
    assert_eq!(ratio(None, Some(0.1)), None);
}

#[test]
fn g1_linear_png_and_hdr_have_distinct_aggregates_and_counts() {
    let mut stats = Stats::default();
    for code in [0, 1, 128, 255] {
        stats.record([code; 3], Some([0.25, 0.25, 0.25]));
    }
    assert_eq!(stats.count, 4);
    assert_eq!(stats.black, 2);
    assert_eq!(stats.clipped, 1);
    assert!((stats.mean_code().unwrap() - 96.).abs() < 1e-8);
    assert!((stats.mean_linear().unwrap() - 0.304041).abs() < 1e-5);
    assert!((stats.mean_hdr().unwrap() - 0.25).abs() < 1e-8);
    let mut checks = Checks::default();
    checks.check(
        "black_fraction",
        ratio(Some(stats.black as f64), Some(2000.)),
        |p| p < 0.001,
    );
    assert_eq!(checks.status(), "failed");
}

#[test]
fn g1_crescent_requires_contiguous_samples_across_the_lit_limb() {
    // Two separated one-pixel strips cannot produce a three-pixel crescent.
    let mut mask = Masks::new(8, 5);
    for y in 0..5 {
        for x in [1, 4] {
            mask.mark(8 * y + x, 0);
        }
    }
    assert_eq!(mask.thickness(0), Some(1.));
    assert_eq!(mask.thickness(1), None);
    for y in 0..5 {
        for x in 2..4 {
            mask.mark(8 * y + x, 0);
        }
    }
    assert_eq!(mask.thickness(0), Some(4.));
}

#[test]
fn g1_cube_limb_uses_the_projected_corner_and_face_centre() {
    let eye = DVec3::new(0., 0., 9.);
    let ray = |p: DVec3| (p - eye).normalize();
    assert_eq!(
        limb_region(eye, ray(DVec3::new(1.1, 0., 1.1)), 1., 0.2),
        Some(false)
    );
    assert_eq!(
        limb_region(eye, ray(DVec3::new(1.1, 1.1, 1.1)), 1., 0.2),
        Some(true)
    );
    assert_eq!(limb_region(eye, ray(DVec3::ZERO), 1., 0.2), None);
    assert_eq!(limb_region(eye, ray(DVec3::new(3., 3., 1.)), 1., 0.2), None);
}

#[test]
fn g1_empty_masks_never_pass_a_golden_shot() {
    let masks = Masks::new(1, 1);
    for name in [
        E5Shot::Noon,
        E5Shot::Dusk,
        E5Shot::Night,
        E5Shot::Orbit,
        E5Shot::Cave,
    ] {
        assert!(needed(name));
        let stats = vec![Stats::default(); labels(name).len()];
        let checks = assess(name, &stats, &masks, Frame::default());
        assert_eq!(checks.status(), "unmeasured", "{name:?}");
    }
    assert!(!needed(E5Shot::TeleTrack));
    assert!(!needed(E5Shot::ShadowNear));
}

#[test]
fn g1_cave_visibility_and_clipping_respect_inclusive_limits() {
    let mut walls = Stats::default();
    walls.record([20, 20, 20], None);
    let mut mouth = Stats::default();
    for n in 0..10 {
        mouth.record(if n < 3 { [255; 3] } else { [212; 3] }, None);
    }
    let masks = Masks::new(1, 1);
    let check = |v, mouth| {
        let frame = Frame {
            eye_visibility: v,
            ..Default::default()
        };
        assess(E5Shot::Cave, &[walls.clone(), mouth], &masks, frame).status()
    };
    assert_eq!(check(None, mouth.clone()), "unmeasured");
    assert_eq!(check(Some(0.0495), mouth.clone()), "passed");
    assert_eq!(check(Some(0.05), mouth.clone()), "passed");
    assert_eq!(check(Some(0.0505), mouth.clone()), "failed");
    assert_eq!(check(Some(0.051), mouth.clone()), "failed");
    mouth.record([255, 0, 0], None);
    assert_eq!(check(Some(0.), mouth), "failed");
}

fn swatch(rgb: [u8; 3], hdr: [f32; 3]) -> Stats {
    let mut s = Stats::default();
    s.record(rgb, Some(hdr));
    s
}

#[test]
fn g1_noon_samples_the_zenith_from_its_own_frame() {
    let mut image = raster(3, 1);
    image
        .pixels
        .copy_from_slice(&[80, 80, 80, 255, 170, 170, 170, 255, 230, 230, 230, 255]);
    let mut zenith = raster(3, 1);
    zenith.pixels[4..7].copy_from_slice(&[60, 90, 150]);
    let frame = Frame {
        zenith: Some(&zenith),
        ..Default::default()
    };
    let mut masks = Masks::new(3, 1);
    for (i, b) in [(0, 0), (1, 1), (2, 2), (1, 3)] {
        masks.mark(i, b);
    }
    let stats = masks.collect(E5Shot::Noon, 4, &image, frame);
    assert_eq!(
        assess(E5Shot::Noon, &stats, &masks, frame).status(),
        "passed"
    );
    let missing = Frame::default();
    let stats = masks.collect(E5Shot::Noon, 4, &image, missing);
    assert_eq!(
        assess(E5Shot::Noon, &stats, &masks, missing).status(),
        "unmeasured"
    );
}

#[test]
fn g1_dusk_cannot_replace_the_dark_or_sky_region_by_a_zero() {
    let mut masks = Masks::new(3, 3);
    for i in 0..9 {
        masks.mark(i, 0);
    }
    let lit = swatch([40; 3], [0.; 3]);
    let dark = swatch([10; 3], [0.; 3]);
    let check = |sky| {
        assess(
            E5Shot::Dusk,
            &[lit.clone(), dark.clone(), sky],
            &masks,
            Frame::default(),
        )
        .status()
    };
    assert_eq!(check(swatch([5; 3], [0.; 3])), "passed");
    assert_eq!(check(swatch([6; 3], [0.; 3])), "failed");
    assert_eq!(check(Stats::default()), "unmeasured");
}

#[test]
fn g1_night_uses_radiance_for_ratios_and_display_codes_for_black_edges() {
    let masks = Masks::new(1, 1);
    let blue = swatch([5; 3], [0.18, 0.2, 0.24]);
    let moon = swatch([6; 3], [1.; 3]);
    let check = |step| {
        assess(
            E5Shot::Night,
            &[blue.clone(), moon.clone(), step, moon.clone()],
            &masks,
            Frame::default(),
        )
        .status()
    };
    assert_eq!(check(blue.clone()), "passed");
    assert_eq!(check(swatch([5; 3], [0.2; 3])), "failed");
    assert_eq!(check(swatch([2; 3], [0.18, 0.2, 0.24])), "failed");
    assert_eq!(check(swatch([5; 3], [0.4, 0.4, 0.6])), "failed");
}

#[test]
fn g1_orbit_uses_hdr_limb_profiles_independent_of_display_codes() {
    let masks = Masks::new(1, 1);
    let night = swatch([11; 3], [0.; 3]);
    let space = swatch([5; 3], [0.; 3]);
    let face = swatch([100; 3], [1.; 3]);
    let check = |corner| {
        assess(
            E5Shot::Orbit,
            &[
                night.clone(),
                space.clone(),
                corner,
                face.clone(),
                night.clone(),
            ],
            &masks,
            Frame::default(),
        )
        .status()
    };
    assert_eq!(check(swatch([15; 3], [1.; 3])), "passed");
    assert_eq!(check(swatch([100; 3], [2.; 3])), "failed");
    assert_eq!(check(Stats::default()), "unmeasured");
}
