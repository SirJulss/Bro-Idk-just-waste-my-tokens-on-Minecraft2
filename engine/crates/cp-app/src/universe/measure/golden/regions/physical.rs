//! Isolate each G1 pixel from photometry. A 1×1 diagnostic has exactly one
//! possible sample in any mask, independent of luminance and HDR.
use super::*;
use crate::{
    stage::Engine,
    universe::{generators, tour},
};

fn pixel(eye: DVec3, ray: DVec3, depth: &[f32; 1]) -> View<'_> {
    View {
        frame: Frame {
            depth_m: Some(depth),
            ..Default::default()
        },
        slots: &[],
        eye,
        width: 1,
        origin: ray,
        horizontal: vec![DVec3::ZERO],
        vertical: vec![DVec3::ZERO],
        texel_step: [DVec3::ZERO; 2],
        pixel_step: 1.,
    }
}

#[test]
fn g1_terminator_uses_the_surface_horizon_for_orbit_and_dusk() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let cube = sys.body(home).cube().unwrap();
    let radius = cube.half_edge();
    let eye = DVec3::new(0.7, 0.55, 0.8).normalize() * 320480.;
    let star = sys
        .body_frame(home, 0.)
        .point_to_body(sys.body_frame(sys.root(), 0.).position);
    let at_night = |n: DVec3, sun| {
        let v = pixel(eye, n * radius - eye, &[1.]);
        let mut m = Masks::new(1, 1);
        bodies::orbit(
            &v,
            home,
            sys.gravity(home),
            cube.atmosphere_height,
            sun,
            &mut m,
        );
        assert_eq!(m.thickness(4), Some(1.));
        m.thickness(0).is_some()
    };
    // Camera 17 at the epoch. A limb crossing at the centre of Heimat
    // still puts the star below the horizon on the +Y face.
    for n in [DVec3::X, DVec3::Y, DVec3::Z] {
        assert_eq!(at_night(n, star), n.dot(star) <= radius);
    }
    for y in [-1e-8, 0., 1e-8, radius - 1., radius + 1.] {
        assert_eq!(
            at_night(DVec3::Y, DVec3::new(8_000_000., y, 0.)),
            y <= radius
        );
    }
    let moon = sys.find("cubeplanet:kiesel").unwrap();
    let r = sys.body(moon).reference_radius();
    let v = pixel(eye, DVec3::Y * r - eye, &[1.]);
    for y in [1., r - 1., r + 1.] {
        let mut m = Masks::new(1, 1);
        bodies::dusk(
            &v,
            moon,
            DVec3::ZERO,
            DVec3::new(8_000_000., y, 0.),
            r,
            |p| p,
            &mut m,
        );
        assert_eq!(m.thickness(0).is_some(), y > r);
        assert_eq!(m.thickness(1).is_some(), y <= r);
    }
}

#[test]
fn g1_orbit_mask_excludes_vacuum_inside_the_bounding_cube() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let gravity = sys.gravity(home);
    let r = gravity.reference_radius();
    let height = 8_000.;
    let eye = DVec3::Z * (r + 300_000.);
    let ray = |p: DVec3| (p - eye).normalize();
    let mask = |p| {
        let v = pixel(eye, ray(p), &[0.]);
        let mut m = Masks::new(1, 1);
        bodies::orbit(&v, home, gravity, height, DVec3::X, &mut m);
        (m.thickness(2).is_some(), m.thickness(3).is_some())
    };
    let beyond = DVec3::splat(25_500.);
    assert_eq!(limb_region(eye, ray(beyond), r, height), Some(true));
    assert!(gravity.altitude(beyond) > height);
    assert_eq!(mask(beyond), (false, false));
    assert_eq!(mask(DVec3::splat(21_000.)), (true, false));
    assert_eq!(mask(DVec3::new(21_000., 0., 21_000.)), (false, true));
    // The projected cube contact is in vacuum but the same ray enters
    // the rounded shell 160 m farther on. A single level sample misses it.
    let grazing = DVec3::splat(23_860.);
    assert!(gravity.altitude(grazing) > height);
    assert!(gravity.altitude(grazing + ray(grazing) * 160.) < height);
    assert_eq!(mask(grazing), (true, false));
}

#[test]
fn g1_cave_mask_ends_at_the_first_voxels_outer_plane() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let engine = Engine::new().unwrap();
    let (source, _) = generators::render(&sys, home, &engine).unwrap();
    let cave = Cave::find(sys.body(home).cube().unwrap(), &source).unwrap();
    let eye = cave.mouth + 10. * cave.inward - 0.5 * cave.right + (Cave::floor(10) + 1.7) * cave.up;
    let seen = |slope: f64, depth| {
        let depth = [depth];
        let v = pixel(eye, -cave.inward + slope * cave.right, &depth);
        let mut m = Masks::new(1, 1);
        ground::cave(&v, home, &cave, &mut m);
        m.thickness(1).is_some()
    };
    // At 10 m the ray at 0.195 is inside the aperture by 5 cm.
    // By the outer plane 0.5 m later it has crossed the side wall.
    assert!(!seen(0.195, 0.));
    assert!(seen(0.185, 0.));
    assert!(!seen(0., 10.25));
    assert!(seen(0., 10.75));

    // At x=5.5 the floor steps down by one metre. Its vertical front
    // touches the pool but is not a side wall of the tunnel.
    let wall = |x: f64, y: f64, z: f64, normal: DVec3| {
        let p = cave.mouth + x * cave.inward + y * cave.right + z * cave.up;
        let normals = [normal.as_vec3().to_array()];
        let mut v = pixel(eye, p - eye, &[1.]);
        v.frame.normal = Some(&normals);
        let mut m = Masks::new(1, 1);
        ground::cave(&v, home, &cave, &mut m);
        m.thickness(0).is_some()
    };
    assert_eq!(Cave::floor(5), -2.);
    assert_eq!(Cave::floor(6), -3.);
    assert!(!wall(5.5, 0., -2.5, cave.inward));
    assert!(!wall(6.5, 0., -2.5, -cave.right));
    assert!(wall(6.5, 1.5, -2.5, -cave.right));
    assert!(wall(6.5, -2.5, -2.5, cave.right));
    assert!(!wall(6.5, 1.5, -3.5, -cave.right));
    assert!(!wall(2., -2.5, -1.5, cave.right));
}
