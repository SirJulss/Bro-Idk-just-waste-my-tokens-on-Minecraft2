//! U24 uses the streamer's reference selection walk and the configured generators.
use super::{
    tests::home,
    views::{Eyes, VelocityScale, views},
    *,
};
use crate::{
    scene::{
        cube::{HEIMAT, load_body},
        generators::CubeGenerator,
    },
    stage::Engine,
};
use cp_core::{face::Face, hash::hash_str, math::DVec3};
use cp_stream::{CubeFrame, GridDesc, RootSet, forecast_with_pressure};
use cp_universe::RefFrame;
use cp_voxel::{VoxelWorld, WorldConfig};
#[test]
fn u24_multi_body_forecast() {
    multi_body_forecast(false, PackCut::Default);
}

#[test]
fn e5_u24_checks_the_same_24_poses_with_the_eyepiece_demand() {
    multi_body_forecast(true, PackCut::Default);
}

#[test]
#[ignore = "requires staged land pack"]
fn staged_u24_land() {
    multi_body_forecast(false, PackCut::Land);
}

#[test]
#[ignore = "requires staged land pack"]
fn staged_u24_land_eyepiece() {
    multi_body_forecast(true, PackCut::Land);
}

#[test]
#[ignore = "requires staged land pack"]
fn staged_u24_last_pressure_lever() {
    for e5 in [false, true] {
        multi_body_forecast(e5, PackCut::LastLever);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum PackCut {
    Default,
    Land,
    LastLever,
}

#[allow(clippy::print_stdout)] // Report the joint budget for each pose and lever.
fn multi_body_forecast(e5: bool, cut: PackCut) {
    let staged = cut != PackCut::Default;
    let (engine, (s, h)) = if staged {
        let engine = generators::staged_engine();
        let dir = engine.assets.packs()[0].join("systems");
        (engine, load_body(&dir, HEIMAT).unwrap())
    } else {
        (Engine::new().unwrap(), home())
    };
    let m = s.find("cubeplanet:kiesel").unwrap();
    let planet = s.find("cubeplanet:thalassa").unwrap();
    let f = s.frames_at(SimTime::ZERO);
    let mut grids = Vec::new();
    for id in s.ids() {
        let Some(cube) = s.body(id).cube() else {
            continue;
        };
        let (src, base) = generators::render(&s, id, &engine).unwrap();
        if staged && id == h {
            assert_eq!(src.generator(), CubeGenerator::Land);
        }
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
    // Mirror the streamer's joint cut. Admission considers every body at
    // the same step, regardless of which directory supplied the land pack.
    let last_step = cp_stream::Forecast::joint_steps(grids.iter().map(|g| &g.5));
    let stand = |id: BodyId, face: Face, height: f64| {
        let (_, cube, src, _, _, _) = grids.iter().find(|g| g.0 == id).unwrap();
        let (_, a, b) = if id == h {
            src.start_point()
        } else if (id, face) == (m, Face::NegX) {
            // Where the routes land, near the corner that looks at Heimat.
            let (a, b) = route::landing_spot(&s, m);
            (face, a, b)
        } else {
            (face, 0.5, 0.5)
        };
        let pos = worlds::surface_point(cube, src, face, a, b, height);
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
    let mut config = frame::stream_config(StreamMode::Inline);
    if cut == PackCut::LastLever {
        // Separate diagnostic of the existing final global pressure lever.
        // Land keeps its own gain above L5 even with that lever engaged.
        config.silhouette_gain = 1.;
    }
    for (i, (eye, c, mode, obs)) in poses.into_iter().enumerate() {
        let n = if let RefFrame::Body(id) = eye.frame {
            Some(id)
        } else {
            None
        };
        let v = views(eye, c, &mode, obs, (1920, 1080), 1.0);
        let mut step = match cut {
            PackCut::Default | PackCut::Land => 0,
            PackCut::LastLever => 11,
        };
        loop {
            let mut eyes = Eyes::default();
            let (mut total, mut primary) = (0, 0);
            let mut by_grid = Vec::new();
            for (id, cube, _, src, desc, snap) in &grids {
                // The regular walk starts with the original optical demand.
                // The final global lever is a separate stress case.
                let mut vd = v.iter().map(|v| v.desc).collect::<Vec<_>>();
                if cut == PackCut::LastLever {
                    for d in &mut vd {
                        d.lod_bias = cp_stream::MAX_BIAS;
                    }
                }
                let gv = v
                    .iter()
                    .map(|v| {
                        eyes.grid(&s, &f, v, *id, cube, n, VelocityScale::REAL_TIME)
                            .0
                    })
                    .collect::<Vec<_>>();
                let report = forecast_with_pressure(
                    &config,
                    desc,
                    snap,
                    &vd,
                    &gv,
                    &|k| src.classify(k),
                    &|k| src.subtree_empty(k),
                    frame::detail_target(e5, &mode),
                    step,
                );
                total += report.drawn;
                primary += report.in_frustum;
                by_grid.push((&s.body(*id).key, report.drawn, report.in_frustum));
            }
            if last_step > 0 {
                println!(
                    "U24 {cut:?} e5={e5} pose={i} step={step} desired={total} primary={primary} moon={:?}",
                    by_grid.iter().find(|(k, _, _)| **k == "cubeplanet:kiesel")
                );
            }
            if total > 4400 || primary > 1120 {
                if step < last_step {
                    step += 1;
                    continue;
                }
                failures.push((i, total, primary, by_grid));
            }
            break;
        }
    }
    assert!(
        failures.is_empty(),
        "U24 over budget (pose, desired, Primary, per-grid counts): {failures:?}"
    );
}
