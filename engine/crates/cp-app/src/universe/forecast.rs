//! U24 uses the streamer's reference selection walk and the configured generators.
use super::{
    tests::home,
    views::{Eyes, VelocityScale, views},
    *,
};
use crate::stage::Engine;
use cp_core::{face::Face, hash::hash_str, math::DVec3};
use cp_stream::{CubeFrame, GridDesc, RootSet, forecast};
use cp_universe::RefFrame;
use cp_voxel::{VoxelWorld, WorldConfig};
#[test]
fn u24_multi_body_forecast() {
    multi_body_forecast(false);
}

#[test]
fn e5_u24_checks_the_same_24_poses_with_the_eyepiece_demand() {
    multi_body_forecast(true);
}

fn multi_body_forecast(e5: bool) {
    let (s, h) = home();
    let m = s.find("cubeplanet:kiesel").unwrap();
    let planet = s.find("cubeplanet:thalassa").unwrap();
    let f = s.frames_at(SimTime::ZERO);
    let engine = Engine::new().unwrap();
    let mut grids = Vec::new();
    for id in s.ids() {
        let Some(cube) = s.body(id).cube() else {
            continue;
        };
        let (src, base) = generators::render(&s, id, &engine).unwrap();
        let l = cube.root_level();
        let desc = GridDesc {
            grid: GridId::Body(id),
            roots: RootSet::body(l),
            cache_salt: Some(hash_str(&s.body(id).key)),
            cube: Some(CubeFrame {
                centre: DVec3::splat(cube.grid_offset.into()),
                half_edge: cube.half_edge(),
            }),
        };
        let snap = VoxelWorld::new(
            base.clone(),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(l),
        )
        .snapshot();
        grids.push((id, cube, src, base, desc, snap));
    }
    let stand = |id: BodyId, face: Face, height: f64| {
        let (_, cube, src, _, _, _) = grids.iter().find(|g| g.0 == id).unwrap();
        let (_, a, b) = if id == h {
            src.start_point()
        } else {
            (face, 0.5, 0.5)
        };
        let mut pos = face.normal().as_dvec3()
            * (cube.half_edge()
                + height
                + (src.surface_height(face, a, b).max(cube.sea_level) - 0.5).ceil());
        pos[face.u_axis()] = a;
        pos[face.v_axis()] = b;
        let other = if id == h { m } else { h };
        route::camera(
            RefFrame::Body(id),
            pos,
            f[id.index()].point_to_body(f[other.index()].position) - pos,
            face.normal().as_dvec3(),
        )
    };
    let eye = stand(h, Face::PosZ, 1.7);
    let moon = stand(m, Face::NegX, 1.7);
    let mut poses = vec![
        (eye, eye, ViewMode::Eye, None),
        (moon, moon, ViewMode::Eye, None),
    ];
    for alt in [20000.0, 2000.0, 300.0] {
        let c = stand(m, Face::NegX, alt);
        poses.push((c, c, ViewMode::Eye, None))
    }
    for (b, angle) in telescope::EYEPIECES
        .map(|e| (m, e))
        .into_iter()
        .chain([(planet, 1.0)])
    {
        let mut c = eye;
        c.orientation = camera::look(
            f[h.index()].point_to_body(f[b.index()].position) - eye.position,
            DVec3::Z,
        );
        c.fov_y = angle.to_radians();
        poses.push((
            eye,
            c,
            ViewMode::Telescope(TelescopeDesc {
                eyepiece_fov_deg: angle,
                target: Some(Target::Body(b)),
                ..Default::default()
            }),
            None,
        ));
    }
    for c in [eye, moon] {
        let state = MapState::open(c);
        poses.push((eye, state.camera(c, &s, &f), ViewMode::Map(state), None));
    }
    poses.push((eye, eye, ViewMode::Eye, Some(moon)));
    for (id, face, height) in [
        (h, Face::PosX, 300.0),
        (m, Face::PosZ, 2000.0),
        (h, Face::NegY, 2000.0),
        (planet, Face::PosX, 300.0),
        (planet, Face::PosZ, 20000.0),
        (m, Face::NegZ, 300.0),
        (h, Face::PosY, 20000.0),
        (m, Face::PosY, 30.0),
        (planet, Face::NegX, 2000.0),
        (h, Face::NegX, 300.0),
    ] {
        let c = stand(id, face, height);
        poses.push((c, c, ViewMode::Eye, None));
    }
    assert_eq!(poses.len(), 24);
    let mut failures = Vec::new();
    let config = frame::stream_config(StreamMode::Inline);
    for (i, (eye, c, mode, obs)) in poses.into_iter().enumerate() {
        let n = if let RefFrame::Body(id) = eye.frame {
            Some(id)
        } else {
            None
        };
        let mut eyes = Eyes::default();
        let v = views(eye, c, &mode, obs, (1920, 1080), 1.0);
        let vd = v.iter().map(|v| v.desc).collect::<Vec<_>>();
        let (mut total, mut primary) = (0, 0);
        let mut by_grid = Vec::new();
        for (id, cube, _, src, desc, snap) in &grids {
            let gv = v
                .iter()
                .map(|v| {
                    eyes.grid(&s, &f, v, *id, cube, n, VelocityScale::REAL_TIME)
                        .0
                })
                .collect::<Vec<_>>();
            let report = if e5 {
                cp_stream::forecast_with_eyepiece(
                    &config,
                    desc,
                    snap,
                    &vd,
                    &gv,
                    &|k| src.classify(k),
                    &|k| src.subtree_empty(k),
                    frame::detail_target(true, &mode),
                )
            } else {
                forecast(&config, desc, snap, &vd, &gv, &|k| src.classify(k), &|k| {
                    src.subtree_empty(k)
                })
            };
            total += report.drawn;
            primary += report.in_frustum;
            by_grid.push((&s.body(*id).key, report.drawn, report.in_frustum));
        }
        if total > 4400 || primary > 1120 {
            failures.push((i, total, primary, by_grid));
        }
    }
    assert!(
        failures.is_empty(),
        "U24 over budget (pose, desired, Primary, per-grid counts): {failures:?}"
    );
}
