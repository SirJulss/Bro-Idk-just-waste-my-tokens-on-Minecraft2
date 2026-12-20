use super::*;
use crate::scene::generators::CubeSource;
use crate::universe::tour;
use cp_voxel::{VoxelWorld, WorldConfig};

#[test]
fn g1_and_g7_capture_pairs_keep_the_sixty_hz_history_and_the_declared_interval() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let pose = eye(
        SimTime::at(Tick(18_030)),
        camera(RefFrame::Body(home), DVec3::Z * 20500.0, DVec3::X, DVec3::Z),
    );
    let single = E5Capture::single(pose.clone());
    assert_eq!(single.warmup_frames, 32);
    assert_eq!(single.first, pose);
    assert!(single.between.is_none() && single.second.is_none());
    let pair = E5Capture::pair(pose.clone(), |_| pose.clone());
    assert_eq!(pair.first.time, pose.time);
    assert_eq!(pair.between.unwrap().time, SimTime::at(pose.time.tick + 1));
    assert_eq!(pair.second.unwrap().time, SimTime::at(pose.time.tick + 2));
}

#[test]
fn g1_twilight_and_g7_telescope_searches_use_the_actual_body_frames() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let engine = Engine::new().unwrap();
    let (source, _) = crate::universe::generators::render(&sys, home, &engine).unwrap();
    let cube = sys.body(home).cube().unwrap();
    let (face, a, b) = source.start_point();
    let s = crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7);
    let sky = sky::Sky::new(&sys, home, s).unwrap();
    let up = sys.gravity(home).up(s);
    for (planets, high) in [(false, -10.0), (true, -8.0)] {
        let pose = sky.twilight(planets).unwrap();
        assert_eq!(pose, sky.twilight(planets).unwrap());
        let frames = sys.frames_at(pose.time);
        let sun = sys.insolation(&frames, home, s).direction;
        let elev = det::asin(up.dot(sun)).to_degrees();
        assert!((-12.0..=high).contains(&elev), "{elev}");
        let targets = if planets {
            &["cubeplanet:thalassa", "cubeplanet:ignis"][..]
        } else {
            &["cubeplanet:kiesel"][..]
        };
        for key in targets {
            let body = frames[sys.find(key).unwrap().index()];
            let local = frames[home.index()].point_to_body(body.position) - s;
            assert!(up.dot(local) > 0.0);
            let view = pose.camera.orientation.conjugate() * local;
            let span = -view.z * det::tan(0.5 * pose.camera.fov_y);
            assert!(view.y.abs() < span && view.x.abs() < span * 16.0 / 9.0);
        }
        if !planets {
            // Project the visible, illuminated side of the actual locked
            // cube. A partly illuminated sphere can still be a dark box.
            let id = sys.find("cubeplanet:kiesel").unwrap();
            let moon = frames[id.index()];
            let here = moon.point_to_body(frames[home.index()].point_to_parent(s));
            let star = moon.point_to_body(frames[sys.root().index()].position);
            let r = sys.body(id).reference_radius();
            let focal = 540.0 / det::tan(pose.camera.fov_y * 0.5);
            let mut projected = 0.0;
            assert!(star.x > 0.0, "the wide near side should be dark");
            for face in cp_core::face::Face::ALL {
                let n = face.normal().as_dvec3();
                if star.dot(n) > r && here.dot(n) > r {
                    let width = 2.0 * r * (here.dot(n) - r) / here.length_squared();
                    projected = det::max(projected, focal * width);
                }
            }
            assert!(projected >= 3.0, "{projected} px");
        }
    }
    for relief in [true, false] {
        let pose = sky.telescope(relief).unwrap();
        let ViewMode::Telescope(t) = pose.view else {
            panic!("missing eyepiece")
        };
        let Some(Target::Body(moon)) = t.target else {
            panic!("missing target")
        };
        assert!(t.tracking && t.body_point != DVec3::ZERO);
        let f = sys.frames_at(pose.time);
        let sun = f[moon.index()].point_to_body(f[sys.root().index()].position) - t.body_point;
        let elevation = det::asin(t.body_point.normalize().dot(sun.normalize())).to_degrees();
        if relief {
            assert!((3.0..=10.0).contains(&elevation), "{elevation}");
        } else {
            assert!(elevation > 25.0);
        }
    }
    let points = sky.points().unwrap();
    let frame = sys.body_frame_at(home, points.time);
    let dir = frame.direction_to_parent(points.camera.orientation * DVec3::NEG_Z);
    assert!(sys.placement().unwrap().direction_to_galaxy(dir).y.abs() < 1e-8);
    let map = sky.map(E5Shot::MapGalaxy).unwrap();
    let ViewMode::Map(state) = map.view else {
        panic!("galaxy view")
    };
    let camera = state.camera(map.camera, &sys, &sys.frames_at(map.time));
    let dir = sys
        .placement()
        .unwrap()
        .direction_to_galaxy(camera.orientation * DVec3::NEG_Z);
    assert!((det::asin(dir.y.abs()).to_degrees() - 45.0).abs() < 1e-7);
    let diameter =
        40000.0 * PARSEC / state.distance_m / (2.0 * det::tan(0.5 * camera.fov_y) * 16.0 / 9.0);
    assert!((0.6..=1.0).contains(&diameter));
}

#[test]
fn g1_noon_and_kiesel_stands_have_clear_eyes_and_a_visible_horizon() {
    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let moon = sys.find("cubeplanet:kiesel").unwrap();
    let engine = Engine::new().unwrap();
    for id in [home, moon] {
        let cube = sys.body(id).cube().unwrap();
        let (source, base) = crate::universe::generators::render(&sys, id, &engine).unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        if id == home {
            let (stand, dir, up) = ground::forest_edge(cube, &source, &snapshot).unwrap();
            let p = cube.body_to_lattice(stand);
            assert!(snapshot.raycast(p, up, 20.0).is_none());
            assert!(snapshot.raycast(p, dir, 12.0).is_none());
            let CubeSource::Hills(hills) = &source else {
                panic!("missing tree palette")
            };
            let palette = hills.palettes().faces[cp_core::face::Face::PosZ.index()];
            let leaves = [
                palette.leaves,
                palette.leaves_birch,
                palette.leaves_spruce,
                palette.leaves_cherry,
            ];
            assert!(
                [DVec3::X, DVec3::NEG_X, DVec3::Y, DVec3::NEG_Y]
                    .into_iter()
                    .any(|offset| {
                        snapshot
                            .raycast(p + offset - up * 1.6, up, 20.0)
                            .is_some_and(|hit| leaves.contains(&hit.state))
                    })
            );
            continue;
        }
        for high in [false, true] {
            let time = if high {
                SimTime::ZERO
            } else {
                SimTime::at(Tick(51135 * 60))
            };
            let c = ground::moon_camera(&sys, home, id, &source, &snapshot, time, high).unwrap();
            let up = sys.gravity(id).up(c.position);
            let frames = sys.frames_at(time);
            let dir = (frames[id.index()].point_to_body(frames[home.index()].position)
                - c.position)
                .normalize();
            assert!(dir.dot(up) > 0.0);
            let pitch = det::asin(up.dot(c.orientation * DVec3::NEG_Z));
            let ground_share = 0.5 - 0.5 * det::tan(pitch) / det::tan(0.5 * c.fov_y);
            assert!(ground_share >= 0.3);
            let view = c.orientation.conjugate() * dir;
            assert!(-view.z > det::cos(c.fov_y * 0.5));
            assert!(
                snapshot
                    .raycast(cube.body_to_lattice(c.position), dir, 64.0)
                    .is_none()
            );
        }
    }
}
