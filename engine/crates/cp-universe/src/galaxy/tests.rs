use super::*;
use crate::{HOME_POSITION, star_density};
#[test]
fn density_population_and_bakes_are_deterministic() {
    let lut = ColorLut::new();
    let mean = mean_luminosity(&lut) / SOLAR_LUMINOSITY;
    assert_eq!(
        mean.to_array().map(f64::to_bits),
        [
            4615726306030050921,
            4613297563387156193,
            4611327547878878817
        ]
    );
    for v in [
        DVec3::ZERO,
        GalaxyPos::delta(&GalaxyPos::ORIGIN, &HOME_POSITION),
        DVec3::splat(1e22),
    ] {
        let p = star_density_parts(v);
        assert!(p.disc >= 0.0 && p.bulge >= 0.0);
        assert_eq!((p.disc + p.bulge).to_bits(), star_density(v).to_bits());
        assert_eq!(
            luminosity_density(v, &lut).map(|x| x > 0.0),
            [star_density(v) > 0.0; 3]
        );
    }
    let mut image = [[0.0; 4]; 64];
    bake_sky_rows(&HOME_POSITION, 8, 0..8, &mut image);
    let mut strip = [[0.0; 4]; 24];
    bake_sky_rows(&HOME_POSITION, 8, 2..5, &mut strip);
    assert_eq!(&strip[..], &image[16..40]);
    let centre = milky_way_radiance(&HOME_POSITION, -DVec3::X, MAX_QUERY_RADIUS);
    let pole = milky_way_radiance(&HOME_POSITION, DVec3::Y, MAX_QUERY_RADIUS);
    assert!(centre.into_iter().zip(pole).all(|(c, p)| c > p && p > 0.0));
    let mut volume = [[0.0; 2]; 125];
    bake_volume([5, 5, 5], &mut volume);
    assert!(volume.iter().flatten().all(|v| v.is_finite() && *v >= 0.0));
    assert!(volume[62][0] > volume[0][0]);
    assert!(volume[62][1] > 0.0);
}
