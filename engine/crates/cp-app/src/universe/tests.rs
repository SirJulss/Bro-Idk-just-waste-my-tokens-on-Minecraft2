use super::*;
use crate::{
    content_check::{Pack, source_systems},
    scene::{
        cube::{HEIMAT, load_body},
        generators::cube_source_with,
    },
};
use cp_core::{
    math::{DQuat, DVec3},
    time::Tick,
};
use cp_render::voxel::GridPose;
use cp_universe::{RefFrame, SimTime, SystemDef};
pub(super) fn home() -> (SystemDef, BodyId) {
    load_body(&source_systems(Pack::Live), HEIMAT).unwrap()
}

/// The engine and home system of E4, for tests of recorded `cube_hills` ground.
pub(super) fn frozen() -> (crate::stage::Engine, SystemDef, BodyId) {
    let (sys, home) = load_body(&source_systems(Pack::Frozen), HEIMAT).unwrap();
    let engine = crate::stage::Engine::load(Pack::Frozen).unwrap();
    (engine, sys, home)
}

fn test_gpu() -> Option<cp_render::gpu::GpuContext> {
    use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(g) => Some(g),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            assert!(std::env::var_os("CP_U5_REQUIRE_GPU").is_none(), "{e}");
            log::info!("skipped GPU test: {e}");
            None
        }
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn universe_shot_is_byte_identical_with_delayed_workers() {
    use cp_jobs::{JobClass, Priority};
    use cp_render::headless::HeadlessTarget;
    let Some(g) = test_gpu() else { return };
    let engine = crate::stage::Engine::new().unwrap();
    let format = crate::shot::SHOT_FORMAT;
    let size = (1920, 1080);
    let target = HeadlessTarget::new(&g, size.0, size.1, format).unwrap();
    let shot = |delayed| {
        let mut r = crate::stage::make_renderer(
            &g,
            &engine.assets,
            &crate::stage::renderer_config(&g, format),
        )
        .unwrap();
        let mut scene = UniverseScene::load(
            &mut r,
            &g,
            &engine,
            &UniverseOptions {
                mode: StreamMode::DETERMINISTIC,
                ..Default::default()
            },
        )
        .unwrap();
        let sample = scene.route(RouteName::Observer).unwrap().sample(0.0);
        scene.set_sample(&sample);
        if delayed {
            for _ in 0..engine.jobs.threads() {
                engine
                    .jobs
                    .spawn_detached(Priority::new(JobClass::Interactive, 0), |_| {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    });
            }
        }
        scene.settle(&mut r, &g, size).unwrap();
        assert!(scene.streamer().is_settled());
        scene.streamer().validate().unwrap();
        let observer = sample.observer.unwrap();
        let RefFrame::Body(moon) = observer.frame else {
            panic!("expected surface observer")
        };
        let eye = scene
            .system()
            .body(moon)
            .cube()
            .unwrap()
            .body_to_lattice(observer.position);
        let focal = 0.5 * f64::from(size.1) / (0.5 * observer.fov_y).tan();
        let mut near = 0;
        for leaf in scene.streamer().cut(GridId::Body(moon)) {
            let bounds = leaf.key.aabb_voxels().as_daabb();
            let distance = ((eye - bounds.center()).abs() - bounds.half_extent())
                .max(DVec3::ZERO)
                .length();
            if distance <= 312.0 && leaf.held && !leaf.void {
                near += 1;
                let error_px = f64::from(leaf.key.cell_size()) * focal / distance.max(0.5);
                assert!(
                    leaf.key.level == 0 || error_px <= 6.0,
                    "observer detail at {:?}",
                    leaf.key
                );
            }
        }
        assert!(near > 0, "observer has resident surface geometry");
        let controls = FrameControls {
            dt_s: 1.0 / 60.0,
            warp: 0,
            fly: Default::default(),
            route_sample: Some(sample),
        };
        let mut last_frame = 0;
        for _ in 0..32 {
            let report = scene
                .frame(&mut r, &g, target.view(), size, &controls)
                .unwrap();
            assert!(report.stream.settled && report.stream.resident > 0);
            assert!(report.stream.lag_share <= 0.01);
            last_frame = report.stream.frame;
            r.wait_for_gpu(&g).unwrap();
        }
        let stats = scene.streamer().stats();
        assert_eq!(stats.refusals, 0);
        assert_eq!(stats.invariant_failures, 0);
        assert_eq!(stats.walk_mismatches, 0);
        assert_eq!(stats.removed_while_drawn, 0);
        let image = target.capture_image(&g).unwrap();
        let png =
            crate::image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
                .unwrap();
        (last_frame, png)
    };
    let (frame, image) = shot(false);
    let (delayed_frame, delayed_image) = shot(true);
    assert_eq!(
        frame, delayed_frame,
        "worker timing changed the settle length"
    );
    assert!(image == delayed_image, "worker timing changed the PNG");
}

#[test]
fn environment_acquires_releases_and_retains_the_existing_body() {
    let (s, h) = home();
    let mut f = s.frames_at(SimTime::ZERO);
    let m = s.find("cubeplanet:kiesel").unwrap();
    for id in s.ids() {
        f[id.index()].position = DVec3::splat(1e9 * (1.0 + f64::from(id.0)));
        f[id.index()].orientation = DQuat::IDENTITY;
    }
    let r = s.body(h).reference_radius();
    f[h.index()].position = DVec3::ZERO;
    let pos = DVec3::X * (27.0 * r);
    assert_eq!(camera::environment(&s, &f, pos, None), None);
    assert_eq!(camera::environment(&s, &f, pos, Some(h)), Some(h));
    assert_eq!(
        camera::environment(&s, &f, DVec3::X * (28.6 * r), Some(h)),
        None
    );
    let p = DVec3::X * (r + 2000.0);
    f[m.index()].position = p + DVec3::X * (s.body(m).reference_radius() + 1700.0);
    assert_eq!(camera::environment(&s, &f, p, None), Some(m));
    assert_eq!(camera::environment(&s, &f, p, Some(h)), Some(h));
    f[m.index()].position -= DVec3::X * 200.0;
    assert_eq!(camera::environment(&s, &f, p, Some(h)), Some(m));
    assert_eq!(
        camera::render_frame(&s, Some(h), &ViewMode::Eye, |_| true),
        RefFrame::Body(h)
    );
    assert_eq!(
        camera::render_frame(
            &s,
            Some(h),
            &ViewMode::Telescope(TelescopeDesc {
                target: Some(Target::Body(m)),
                ..Default::default()
            }),
            |_| true
        ),
        RefFrame::Body(m)
    );
}
#[test]
fn grid_eye_agrees_with_renderer_and_quantisation_preserves_root_decisions() {
    let (s, h) = home();
    let cube = s.body(h).cube().unwrap();
    let mut eyes = views::Eyes::default();
    let mut rng = cp_core::hash::Rng::new(143, 5);
    for n in 0..1000 {
        let f = s.frames_at(SimTime::at(Tick(n * 19)));
        let origin = f[h.index()];
        let q = DVec3::new(rng.f64() - 0.5, rng.f64() - 0.5, rng.f64() - 0.5).normalize()
            * rng.range_f64(10000.0, 1e7);
        let cam = route::camera(RefFrame::System, origin.point_to_parent(q), -q, DVec3::Y);
        let v = views::views(cam, cam, &ViewMode::Eye, None, (1920, 1080), 1.0);
        let (g, far) = eyes.grid(
            &s,
            &f,
            &v[0],
            h,
            cube,
            Some(h),
            views::VelocityScale::REAL_TIME,
        );
        let pose = GridPose {
            translation: origin.point_to_parent(DVec3::splat(-f64::from(cube.grid_offset))),
            rotation: origin.orientation,
        };
        let exact = pose.frame_to_grid(cam.position);
        if !far {
            assert!(exact.distance(g.eye) < 1e-6)
        } else {
            let cell = f64::from(1u32 << cube.root_level());
            let split = |p: DVec3| {
                (p.abs() - DVec3::splat(32.0 * cell))
                    .max(DVec3::ZERO)
                    .length()
                    < cell * 935.31 / 6.0
            };
            assert_eq!(split(exact), split(g.eye));
            assert_eq!(g.velocity, DVec3::ZERO);
            assert!(g.eye.distance(exact) <= 0.01 * q.length() + 1e-6);
        }
        let local = cam.in_frame(RefFrame::Body(h), &s, &f);
        let back = local.in_frame(RefFrame::System, &s, &f);
        assert!(cam.position.distance(back.position) < 1e-6);
        assert!(cam.velocity.distance(back.velocity) < 1e-9);
    }
}
#[test]
fn stream_velocity_converts_own_and_carried_motion_at_their_own_rates() {
    use views::VelocityScale;
    let (s, h) = home();
    let cube = s.body(h).cube().unwrap();
    let f = s.frames_at(SimTime::at(Tick(4321)));
    let q = DVec3::new(0.3, 1.2, -0.2) * cube.half_edge();
    // At rest in the system frame, so relative to Heimat only the frames move.
    let mut cam = route::camera(
        RefFrame::System,
        f[h.index()].point_to_parent(q),
        -q,
        DVec3::Z,
    );
    let carried = cam.in_frame(RefFrame::Body(h), &s, &f).velocity;
    assert!(carried.length() > 1.0, "{carried}");
    let grid = |cam, scale| {
        let v = views::views(cam, cam, &ViewMode::Eye, None, (1920, 1080), 1.0);
        let (g, far) = views::Eyes::default().grid(&s, &f, &v[0], h, cube, Some(h), scale);
        assert!(!far);
        g.velocity
    };
    // Paused: the bodies stand still and a camera at rest predicts no motion.
    assert_eq!(grid(cam, VelocityScale::interactive(0)), DVec3::ZERO);
    // The eye's own flight is per wall-clock second at every warp; the bodies'
    // motion is per simulation second and runs `warp` times faster.
    cam.velocity = DVec3::new(3.0, -4.0, 12.0);
    let total = cam.in_frame(RefFrame::Body(h), &s, &f).velocity;
    let own = total - carried;
    assert!((own.length() - 13.0).abs() < 1e-6, "{own}");
    for warp in [0u32, 1, 10, 100, 1000] {
        let expected = own + carried * f64::from(warp);
        let v = grid(cam, VelocityScale::interactive(warp));
        assert!(
            v.distance(expected) <= 1e-9 * expected.length().max(1.0),
            "warp {warp}: {v} against {expected}"
        );
    }
    // A scripted sample converts every part at the route's playback rate.
    assert_eq!(grid(cam, VelocityScale::scripted(20.5)), total * 20.5);
}
#[test]
fn camera_map_blends_without_jumps_at_its_boundaries() {
    let (s, h) = home();
    let f = s.frames_at(SimTime::ZERO);
    let r = s.body(h).reference_radius();
    let eye = route::camera(RefFrame::Body(h), DVec3::Z * (r + 2.0), DVec3::X, DVec3::Z);
    let mut m = MapState::open(eye);
    assert!(
        m.camera(eye, &s, &f)
            .position
            .distance(eye.in_frame(RefFrame::System, &s, &f).position)
            < 1e-6
    );
    for d in [
        2.0 * r,
        20.0 * r,
        s.orbit(h).unwrap().elements().semi_major_axis,
    ] {
        m.distance_m = d - 1e-5;
        let a = m.camera(eye, &s, &f);
        m.distance_m = d + 1e-5;
        assert!(a.position.distance(m.camera(eye, &s, &f).position) < 0.001);
    }
}
#[test]
fn warp_and_adaptation() {
    let mut clock = clock::Clock::default();
    for _ in 0..60 {
        clock.advance(1.0 / 60.0, 100)
    }
    assert_eq!(clock.time, SimTime::at(Tick(6000)));
    clock.advance(1.0, 0);
    assert_eq!(clock.time.tick, Tick(6000));
    for (a, b) in [(1.0, 1000.0), (1000.0, 1.0)] {
        let step = light::exposure(a, b, 0.1);
        assert!((step - a) * (b - step) > 0.0);
        assert!((light::exposure(step, b, 0.1) - light::exposure(a, b, 0.2)).abs() < 1e-8);
    }
}
#[test]
fn factories_and_transfer_periapsis() {
    let (s, h) = home();
    let engine = crate::stage::Engine::new().unwrap();
    let m = s.find("cubeplanet:kiesel").unwrap();
    let (src, a) = generators::build(&s, h, &engine).unwrap();
    let legacy = cube_source_with(
        s.body(h),
        engine.assets.registry(),
        &engine.tables.flags,
        None,
        true,
    )
    .unwrap();
    // The standalone factory reads the bundled definition. The live universe
    // additionally identifies the parameter table that selected that file.
    let mut expected = legacy.base().identity().clone();
    assert_eq!(src.base().identity(), &expected);
    let params = &s.details(h).generator_params;
    assert!(!params.0.is_empty());
    expected.macro_hash = cp_core::hash::hash_combine(expected.macro_hash, params.hash());
    assert_eq!(a.identity(), &expected);
    // Keep the original factory parity check for unparameterized Home.
    let (frozen_engine, frozen_system, frozen_id) = frozen();
    let old = generators::build(&frozen_system, frozen_id, &frozen_engine)
        .unwrap()
        .1;
    let standalone = cube_source_with(
        frozen_system.body(frozen_id),
        frozen_engine.assets.registry(),
        &frozen_engine.tables.flags,
        None,
        true,
    )
    .unwrap();
    assert_eq!(old.identity(), standalone.base().identity());
    let (src, base) = generators::build(&s, m, &engine).unwrap();
    let crate::scene::generators::CubeSource::Hills(ref hills) = src else {
        panic!("expected cube hills")
    };
    assert_eq!(hills.config().relief_scale, 0.5);
    assert_eq!(hills.config().tree_density, 0.0);
    assert_ne!(base.identity().macro_hash, src.base().identity().macro_hash);
    for &body in &[h, m] {
        for key in ["cubeplanet:hills", "cubeplanet:unknown"] {
            let mut bodies = s.bodies().to_vec();
            let cp_universe::BodyShape::Cube(cube) = &mut bodies[body.index()].shape else {
                unreachable!()
            };
            cube.generator = key.to_owned();
            let details = s.ids().map(|b| s.details(b).clone()).collect();
            let candidate =
                SystemDef::new_detailed(s.key(), s.display_name(), bodies, details).unwrap();
            assert!(
                generators::build(&candidate, body, &engine).is_err(),
                "accepted {key}"
            );
        }
    }
    let flight = transfer::Transfer::find(&s, h, m, DVec3::NEG_X * 2800.0).unwrap();
    let soi = cp_universe::SoiTable::new(&s);
    let time = SimTime::at(flight.event);
    let t = 20.0 + (time.seconds() - flight.time(20.0).seconds()) / 20.0 + 1.0 / 60.0;
    let at = flight.camera(&s, t);
    assert_eq!(at.frame, RefFrame::Inertial(m));
    let c = cp_universe::Conic::from_state(soi.entry(m).mu, time.tick, at.position, at.velocity)
        .unwrap();
    assert!((7500.0..=10000.0).contains(&c.periapsis_distance()));
    assert!(flight.jumps.0 <= 1e-6 && flight.jumps.1 <= 1e-9);
}
#[test]
fn kiesel_streams_300_frames_without_sink_refusal() {
    use cp_render::headless::HeadlessTarget;
    let Some(g) = test_gpu() else { return };
    let engine = crate::stage::Engine::new().unwrap();
    let format = crate::shot::SHOT_FORMAT;
    let mut r = crate::stage::make_renderer(
        &g,
        &engine.assets,
        &crate::stage::renderer_config(&g, format),
    )
    .unwrap();
    let size = (640, 360);
    let target = HeadlessTarget::new(&g, size.0, size.1, format).unwrap();
    let mut scene = UniverseScene::load(&mut r, &g, &engine, &Default::default()).unwrap();
    let route = scene.route(RouteName::Kiesel).unwrap();
    let s = route.sample(0.0);
    scene.set_time(s.time);
    scene.set_camera(s.camera);
    scene.settle(&mut r, &g, size).unwrap();
    for i in 0..300 {
        let report = scene
            .frame(
                &mut r,
                &g,
                target.view(),
                size,
                &FrameControls {
                    dt_s: 1.0 / 60.0,
                    warp: 1,
                    fly: Default::default(),
                    route_sample: Some(route.sample(f64::from(i) / 60.0)),
                },
            )
            .unwrap();
        assert_eq!(report.stream.refusals, 0);
        scene.streamer().validate().unwrap();
        r.wait_for_gpu(&g).unwrap();
    }
    for name in [RouteName::Kiesel, RouteName::Thalassa] {
        let flight = scene.route(name).unwrap();
        let other = scene.route(name).unwrap();
        assert_eq!(flight.duration_s(), other.duration_s());
        let destination = if name == RouteName::Thalassa {
            flight.planet
        } else {
            flight.moon
        };
        let end = flight.sample(flight.duration_s());
        let land = end
            .camera
            .in_frame(
                RefFrame::Body(destination),
                scene.system(),
                &scene.system().frames_at(end.time),
            )
            .position;
        for i in 0..=512 {
            let t = flight.duration_s() * f64::from(i) / 512.0;
            let sample = flight.sample(t);
            assert_eq!(sample, other.sample(t));
            if i == 0 || i == 512 {
                continue;
            }
            // Include the translating and spinning anchors when differencing the system-space path.
            let step = 0.001;
            let left = flight.sample(t - step).camera.position;
            let right = flight.sample(t + step).camera.position;
            let v = sample.camera.velocity;
            assert!(
                v.distance((right - left) / (2.0 * step)) < 0.1 + v.length() * 0.001,
                "{name:?}, t={t}, v={v:?}"
            );
            let f = scene.system().frames_at(sample.time);
            for b in scene
                .system()
                .ids()
                .filter(|b| scene.system().body(*b).cube().is_some())
            {
                let pos = f[b.index()].point_to_body(sample.camera.position);
                let a = scene.clearance(b, pos);
                let departure = b == flight.home && pos.distance(flight.ground) < 30.0;
                let landing = b == destination && pos.distance(land) < 30.0;
                let min = if departure || landing { 1.6999 } else { 30.0 };
                assert!(
                    a >= min,
                    "{name:?}, {} clearance {a} at {t}s",
                    scene.system().body(b).display_name
                );
                if a < 2000.0 {
                    let local = sample
                        .camera
                        .in_frame(RefFrame::Body(b), scene.system(), &f);
                    assert!(
                        local.velocity.length() <= 321.0 * 1.05,
                        "{name:?} exceeds low-altitude speed at {t}s"
                    );
                }
            }
        }
    }
    let snapshot = route.sample(0.0);
    let time = snapshot.time;
    let eye = snapshot.camera.in_frame(
        RefFrame::Body(route.home),
        scene.system(),
        &scene.system().frames_at(time),
    );
    let radius = scene.system().body(route.home).reference_radius();
    let mut m = MapState::open(eye);
    let mut reports = Vec::new();
    for offset in [-1e-4, -1e-4, 1e-4] {
        m.distance_m = 20.0 * radius + offset;
        let sample = RouteSample {
            camera: eye,
            time,
            view: ViewMode::Map(m.clone()),
            observer: None,
        };
        let report = scene
            .frame(
                &mut r,
                &g,
                target.view(),
                size,
                &FrameControls {
                    dt_s: 1.0 / 60.0,
                    warp: 0,
                    fly: Default::default(),
                    route_sample: Some(sample),
                },
            )
            .unwrap();
        reports.push((report.frame, scene.stats().rebased, report.render.taa_cut));
        r.wait_for_gpu(&g).unwrap();
    }
    assert_eq!(reports[1], (RefFrame::Body(route.home), false, false));
    assert_eq!(reports[2], (RefFrame::System, true, false));
}
