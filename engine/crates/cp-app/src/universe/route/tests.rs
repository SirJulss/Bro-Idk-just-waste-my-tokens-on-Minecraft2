//! LICHT §11.3. Use Heimat's actual system, display generator and level-zero
//! snapshot without opening a device or running the streamer.

use super::*;
use crate::universe::{generators, tour, worlds::surface_point};
use cp_voxel::{VoxelWorld, WorldConfig};

fn system() -> (Arc<SystemDef>, BodyId) {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    (Arc::new(sys), home)
}

#[test]
fn g2_forest_finds_the_first_high_sun_and_ends_under_real_leaves() {
    let (sys, home) = system();
    let engine = crate::stage::Engine::new().unwrap();
    let cube = sys.body(home).cube().unwrap();
    let (source, base) = generators::render(&sys, home, &engine).unwrap();
    let snapshot = VoxelWorld::new(
        base,
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    )
    .snapshot();
    let (face, a, b) = source.start_point();
    let s = surface_point(cube, &source, face, a, b, 1.7);
    let make = || e5::Forest::build(&sys, home, s, &source, &snapshot).unwrap();
    let (tick, path) = make();
    let (other, replay) = make();
    assert_eq!(tick, other);
    assert_eq!(tick, Tick(18_030));
    let up = sys.gravity(home).up(s);
    let sine = |tick| {
        sys.insolation(&sys.frames_at(SimTime::at(tick)), home, s)
            .direction
            .dot(up)
    };
    assert!(tick.0 > 0 && sine(tick) >= 0.5 * 3f64.sqrt());
    assert!(sine(Tick(tick.0 - 1)) < 0.5 * 3f64.sqrt());

    let mut previous: Option<UniverseCamera> = None;
    for i in 0..=2400 {
        let t = f64::from(i) / 60.0;
        let eye = path.camera(home, t);
        assert_eq!(eye, replay.camera(home, t));
        assert_eq!(eye.frame, RefFrame::Body(home));
        assert!(eye.orientation.is_normalized());
        if i < 1800 {
            let p = eye.position;
            let floor = surface_point(cube, &source, face, p[face.u_axis()], p[face.v_axis()], 0.0);
            assert!((p - floor).dot(up) >= 30.0 - 1e-8, "{i} {p}");
            assert!(eye.velocity.length() <= 321.0);
            if let Some(last) = previous {
                let delta = p - last.position;
                let horizontal = delta - up * delta.dot(up);
                assert!((horizontal.length() - 1.0).abs() < 1e-8);
            }
        } else {
            assert_eq!(eye.position, path.camera(home, 30.0).position);
            assert_eq!(eye.velocity, DVec3::ZERO);
        }
        previous = Some(eye);
    }
    let stand = path.camera(home, 30.0);
    let last = path.camera(home, 40.0);
    let angle = stand.orientation.angle_between(last.orientation);
    assert!((angle - std::f64::consts::FRAC_PI_2).abs() < 1e-8);
    let p = cube.body_to_lattice(stand.position);
    assert!(snapshot.cell_state(p.floor().as_ivec3()).is_air());
    let crown = snapshot
        .raycast(p, up, 20.0)
        .expect("a crown above the stand");
    let crate::scene::generators::CubeSource::Hills(hills) = source else {
        panic!("Heimat hills")
    };
    let palette = hills.palettes().faces[face.index()];
    assert!(
        [
            palette.leaves,
            palette.leaves_birch,
            palette.leaves_cherry,
            palette.leaves_spruce
        ]
        .contains(&crown.state)
    );
}

#[test]
fn g2_orbit_holds_the_limb_in_view_and_descends_in_level_altitude() {
    let (sys, home) = system();
    let path = e5::Orbit::build(&sys, home);
    let g = sys.gravity(home);
    let mut previous = path.camera(&sys, home, 0.0);
    let north = DVec3::Y;
    let r = g.reference_radius();
    for i in 0..=2400 {
        let t = f64::from(i) / 60.0;
        let eye = path.camera(&sys, home, t);
        assert_eq!(eye, e5::Orbit::build(&sys, home).camera(&sys, home, t));
        assert_eq!(eye.frame, RefFrame::Body(home));
        let p = eye.position;
        let altitude = g.altitude(p);
        if i <= 1200 {
            assert!((altitude - 300000.0).abs() < 1e-5);
        } else {
            assert!(altitude < g.altitude(previous.position));
        }
        assert!(eye.velocity.length() <= 0.5 * (10.0 + altitude));
        assert!(eye.orientation.is_normalized());
        assert!(eye.orientation.angle_between(previous.orientation) < 0.05);
        // The visible sides of the equatorial edge straddle the day/night
        // boundary and its northern tip lies within the inner 60 degree cone.
        let sun = sys
            .body_frame_at(home, instant(Tick::ZERO, t))
            .point_to_body(DVec3::ZERO);
        assert!(sun.x * p.x * sun.z * p.z < 0.0);
        let tip = (DVec3::X * p.x.signum() + DVec3::Z * p.z.signum() + north) * r;
        let forward = eye.orientation * DVec3::NEG_Z;
        assert!(forward.dot((tip - p).normalize()) > 0.5 * 3f64.sqrt());
        previous = eye;
    }
    assert!((g.altitude(previous.position) - 10000.0).abs() < 1e-4);
    let first = path.camera(&sys, home, 0.0);
    let turned = path.camera(&sys, home, 20.0);
    assert!(first.orientation.angle_between(turned.orientation) > 0.1);
}
