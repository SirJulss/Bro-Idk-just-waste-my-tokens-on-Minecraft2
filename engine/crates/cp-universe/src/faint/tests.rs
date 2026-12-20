use super::*;
use crate::HOME_SYSTEM_SEED;

fn sky() -> FaintSky {
    FaintSky::new(&StarCatalogue::new(HOME_SYSTEM_SEED), &HOME_POSITION)
}

/// The stars within `radius` of `axis`, and the cone's area in square degrees.
fn field(sky: &FaintSky, axis: DVec3, radius_deg: f64) -> (Vec<FaintStar>, f64) {
    let radius = radius_deg.to_radians();
    let stars = FaintSky::cone(axis, radius)
        .into_iter()
        .flat_map(|cell| sky.stars(cell))
        .filter(|s| s.direction.angle_between(axis) <= radius)
        .collect();
    (stars, core::f64::consts::PI * radius_deg * radius_deg)
}

#[test]
fn the_cells_tile_the_sphere() {
    let mut sum = 0.0;
    for u in 0..FAINT_CELLS as u16 {
        for v in 0..FAINT_CELLS as u16 {
            sum += SkyCell { face: 4, u, v }.solid_angle();
        }
    }
    assert!(
        (sum * 6.0 / (4.0 * core::f64::consts::PI) - 1.0).abs() < 1e-9,
        "{sum}"
    );
    // Every cell's centre maps back to the cell, on every face.
    for face in 0..6 {
        for (u, v) in [(0, 0), (17, 433), (224, 225), (449, 449)] {
            let cell = SkyCell { face, u, v };
            let (f, a, b) = face_angles(cell.centre());
            assert_eq!(
                (f, index(a), index(b)),
                (usize::from(face), i64::from(u), i64::from(v))
            );
        }
    }
}

#[test]
fn the_stars_of_a_cell_are_a_pure_function_of_the_cell() {
    let (one, two) = (sky(), sky());
    let axis = DVec3::new(-0.55, -0.76, 0.34).normalize();
    let wide = FaintSky::cone(axis, 1.75_f64.to_radians());
    let narrow = FaintSky::cone(axis, 0.5_f64.to_radians());
    assert!(narrow.iter().all(|c| wide.contains(c)));
    for cell in narrow {
        let stars = one.stars(cell);
        assert_eq!(stars, two.stars(cell));
        for s in &stars {
            // Inside its cell, between the naked-eye limit and the telescope's, beyond 50 pc.
            let (face, a, b) = face_angles(s.direction);
            assert_eq!(
                (face, index(a), index(b)),
                (usize::from(cell.face), i64::from(cell.u), i64::from(cell.v))
            );
            assert!(
                s.magnitude > NAKED_EYE_LIMIT && s.magnitude <= FAINT_LIMIT,
                "{s:?}"
            );
            assert!(s.distance >= MAX_QUERY_RADIUS && s.dust >= 0.0);
        }
    }
    // Another observer's catalogue cell has its own stars.
    let elsewhere = FaintSky::new(
        &StarCatalogue::new(HOME_SYSTEM_SEED),
        &HOME_POSITION.offset(DVec3::X * (10.0 * PARSEC)),
    );
    let cell = FaintSky::cone(axis, 0.1)[0];
    assert_ne!(one.stars(cell), elsewhere.stars(cell));
}

/// The population follows the galaxy: dense in the band, thin at the pole, and the bulge behind
/// the disc's dust no brighter than the band elsewhere (Milky Way star counts to V 14.5: some
/// 150 per square degree at the pole, thousands in the plane).
#[test]
fn the_counts_follow_the_galaxy_and_its_dust() {
    let sky = sky();
    let home = GalaxyPos::delta(&GalaxyPos::ORIGIN, &HOME_POSITION).normalize();
    let per_deg2 = |axis: DVec3| {
        let (stars, area) = field(&sky, axis, 1.75);
        stars.len() as f64 / area
    };
    let (centre, anticentre, pole, plane) = (
        per_deg2(-home),
        per_deg2(home),
        per_deg2(DVec3::Y),
        per_deg2(DVec3::Z),
    );
    assert!((50.0..300.0).contains(&pole), "{pole}");
    assert!(
        plane > 5.0 * pole && anticentre > 5.0 * pole,
        "{plane} {anticentre}"
    );
    assert!(centre < 3.0 * anticentre, "{centre} {anticentre}");
    // Deeper behind the dust, the stars redden.
    let (stars, _) = field(&sky, DVec3::Z, 1.75);
    let lut = ColorLut::new();
    let dusty = stars.iter().filter(|s| s.dust > 1.0).count();
    assert!(dusty > 0);
    for s in stars.iter().filter(|s| s.dust > 1.0).take(20) {
        let c = s.color(&lut);
        let clear = lut.color(s.temperature);
        assert!(f64::from(c[2] / c[0]) < clear.z / clear.x);
    }
}
