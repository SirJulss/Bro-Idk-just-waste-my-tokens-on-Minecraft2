use super::*;
use core::f64::consts::FRAC_PI_2;

#[test]
fn galactic_node_rotates_the_tilted_system_axes() {
    let p = Placement::authored("cubeplanet:home", FRAC_PI_2, FRAC_PI_2).unwrap();
    // Tilt sends north (+Y) to +Z; the node then carries +Z to +X.
    assert!((p.direction_to_galaxy(DVec3::Y) - DVec3::X).length() < 1e-14);
    assert!((p.direction_from_galaxy(DVec3::X) - DVec3::Y).length() < 1e-14);
    assert!(Placement::authored("test:unplaced", 0.0, 0.0).is_none());
}
