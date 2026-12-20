use super::*;
use crate::{HOME_POSITION, MAX_QUERY_RADIUS};

#[test]
fn u6_observed_sky_pins_the_bright_outer_population() {
    let catalogue = StarCatalogue::new(0x00c0_ffee);
    let sky = catalogue.observed_sky(&HOME_POSITION, 6.5, &ColorLut::new());
    let mut digest = 0;
    for star in sky.iter().filter(|s| s.distance > MAX_QUERY_RADIUS) {
        digest = cp_core::hash::hash_combine(digest, star.id.0);
        digest = cp_core::hash::hash_combine(digest, star.magnitude.to_bits());
    }
    assert_eq!(
        (sky.len(), digest),
        (10_959, 0x2f6f_c432_45aa_de78),
        "{digest:#018x}"
    );
}
#[test]
fn u6_baked_pole_pins_the_unresolved_shell_and_distant_glow() {
    // The odd-size octahedral map samples +Y exactly at its central texel.
    let mut pixel = [[0.; 4]; 1];
    crate::bake_sky_rows(&HOME_POSITION, 1, 0..1, &mut pixel);
    assert_eq!(crate::GALAXY_BAKE_VERSION, 3);
    assert_eq!(crate::catalogue::OBSERVED_RADIUS, 150. * crate::PARSEC);
    // Bake version 3 (beauty round 1): the colour law and the luminous thin disc leave the pole
    // dark and nearly neutral; version 2's pole was [910652252, 906761341, 901820563].
    assert_eq!(
        pixel[0].map(f32::to_bits),
        [901117084, 901522794, 901776368, 1f32.to_bits()]
    );
}
#[test]
fn u6_blackbody_table_bounds_and_filter_order() {
    let lut = ColorLut::new();
    for t in (1000..=50000).step_by(7) {
        let diff = (lut.color(f64::from(t)) - blackbody_color(f64::from(t))).abs();
        assert!(
            diff.to_array().iter().all(|v| *v <= 1e-3),
            "{t} K: {diff:?}"
        );
    }
    let catalogue = StarCatalogue::new(0x00c0_ffee);
    let mut expected: Vec<_> = catalogue
        .stars_within(&HOME_POSITION, MAX_QUERY_RADIUS)
        .into_iter()
        .filter(|s| s.id != HOME_SYSTEM_ID)
        .filter_map(|s| {
            let m = star_magnitude_v(&s, GalaxyPos::delta(&HOME_POSITION, &s.position).length());
            (m <= 6.5).then_some((m, s.id))
        })
        .collect();
    expected.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let sky = catalogue.sky_stars(&HOME_POSITION, MAX_QUERY_RADIUS, 6.5, &lut);
    assert_eq!(
        expected,
        sky.iter().map(|s| (s.magnitude, s.id)).collect::<Vec<_>>()
    );
    assert_eq!(
        sky.len(),
        1374,
        "naked-eye stars within 50 pc, seed 0x00c0ffee"
    );
}
