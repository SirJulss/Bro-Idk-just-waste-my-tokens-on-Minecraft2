//! Independent checkpoints for map, telescope, transfer and observer routes.
use super::{SIZE, Session, Settings, failure, metrics};
use crate::universe::options::E5Instrument;
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, Target, ViewMode},
};
use cp_core::{
    ids::GridId,
    math::{DVec3, Z_NEAR},
};
use cp_stream::{FadeCmd, StreamMode};
use cp_universe::{Conic, RefFrame, SoiTable};
use std::collections::BTreeSet;

/// Run each original measurement in its own session. The caller wraps this
/// result in the common E5 report with the effective settings and hash.
pub(super) fn inspect(name: E5Instrument, settings: Settings) -> Result<Json, Failure> {
    let data = match name {
        E5Instrument::Transfer => transfer_with(Some(settings)),
        E5Instrument::Zoom => super::map_checks::zoom_e5(settings),
        E5Instrument::Telescope => telescope_with(Some(settings)),
        E5Instrument::Observer => observer_with(Some(settings)),
        E5Instrument::Resources => resources_with(Some(settings)),
    }?;
    Ok(data
        .with("inspection", name.id())
        .with("schema", super::REPORT_SCHEMA))
}

fn open(mode: StreamMode, settings: Option<Settings>) -> Result<Session, Failure> {
    match settings {
        None => Session::open(mode),
        Some(settings) => Session::open_render(mode, None, false, Some(settings)),
    }
}

fn allocations(
    report: Json,
    legacy: u64,
    universe: u64,
    lighting: u64,
    original: impl Into<Json>,
    current: impl Into<Json>,
) -> Json {
    report
        .with("legacy_allocated_bytes", legacy)
        .with("universe_allocated_bytes", universe)
        .with("e4_extra_allocated_bytes", universe.checked_sub(legacy))
        .with("e5_allocated_bytes", lighting)
        .with("e5_extra_allocated_bytes", lighting.checked_sub(universe))
        .with("e4_live_pipelines", original)
        .with("live_pipelines", current)
}

#[test]
fn e5_g6_inspection_keeps_all_three_allocator_reports_separate() {
    let report = allocations(Json::object(), 111, 150, 209, 43, 59);
    for (name, count) in [
        ("legacy_allocated_bytes", 111),
        ("universe_allocated_bytes", 150),
        ("e4_extra_allocated_bytes", 39),
        ("e5_allocated_bytes", 209),
        ("e5_extra_allocated_bytes", 59),
        ("e4_live_pipelines", 43),
        ("live_pipelines", 59),
    ] {
        assert_eq!(
            report.get(name).and_then(Json::as_i64),
            Some(count),
            "{name}"
        );
    }
    let smaller = allocations(Json::object(), 111, 108, 97, 43, 59);
    assert_eq!(smaller.get("e5_extra_allocated_bytes"), Some(&Json::Null));
    assert_eq!(smaller.get("e4_extra_allocated_bytes"), Some(&Json::Null));
}

/// Device allocations at 1080p on the same device, first with the actual E3 renderer,
/// then with the loaded universe. Both frames materialize their respective targets.
pub(super) fn resources() -> Result<Json, Failure> {
    resources_with(None)
}

fn resources_with(settings: Option<Settings>) -> Result<Json, Failure> {
    use crate::{
        shot::SHOT_FORMAT,
        stage,
        universe::{UniverseOptions, UniverseScene},
    };
    use cp_render::{
        headless::HeadlessTarget,
        voxel::{Camera, FrameInput, Lighting},
    };
    let gpu = if settings.is_some_and(|s| s.ray_tracing.enabled) {
        let options = cp_render::gpu::GpuOptions {
            ray_query: true,
            ..Default::default()
        };
        cp_render::gpu::GpuContext::new_blocking(&options, None).map_err(failure)?
    } else {
        stage::open_headless()?
    };
    let engine = stage::Engine::new()?;
    let cfg = stage::renderer_config(&gpu, SHOT_FORMAT);
    let mut renderer = stage::make_legacy_renderer(&gpu, &engine.assets, &cfg)?;
    let target = HeadlessTarget::new(&gpu, SIZE.0, SIZE.1, SHOT_FORMAT).map_err(failure)?;
    let camera = Camera::look_at(DVec3::ZERO, DVec3::NEG_Z, DVec3::Y, 1.);
    renderer
        .render(
            &gpu,
            &FrameInput {
                camera: &camera,
                lighting: &Lighting::default(),
                target: target.view(),
                target_size: SIZE,
                overlay: None,
            },
        )
        .map_err(failure)?;
    renderer.wait_for_gpu(&gpu).map_err(failure)?;
    let before = gpu
        .device
        .generate_allocator_report()
        .map(|r| r.total_allocated_bytes);
    drop(renderer);
    gpu.poll(cp_render::wgpu::PollType::wait_indefinitely())
        .map_err(failure)?;
    let mut renderer = stage::make_renderer(&gpu, &engine.assets, &cfg)?;
    let scene = UniverseScene::load(
        &mut renderer,
        &gpu,
        &engine,
        &UniverseOptions {
            mode: StreamMode::DETERMINISTIC,
            ..Default::default()
        },
    )?;
    let mut s = Session {
        scene,
        renderer,
        gpu,
        engine,
        target,
        float_target: None,
        settles: 0,
    };
    let route = s.scene.route(RouteName::Kiesel)?;
    let time = route.sample(0.).time;
    let sys = s.scene.system();
    let body = sys.frames_at(time)[route.moon.index()].position;
    let focal = 0.5 * f64::from(SIZE.1) / 30f64.to_radians().tan();
    let distance = focal * 2. * sys.body(route.moon).reference_radius() / 12.;
    let pose = super::silhouette::aimed(body + DVec3::Z * distance, body, 60., time);
    let capture = |s: &mut Session| -> Result<f64, Failure> {
        s.settle(&pose)?;
        s.warm(&pose, 2)?;
        let frame = s.frame(pose.clone())?.render.frame;
        s.wait()?;
        // L32 (8): the pose fails without the far body's pass, its timestamp or either allocator
        // report, instead of reporting a vacuous measurement.
        if !s.renderer.far_terrain_recorded() {
            return Err(failure(
                "the resources frame did not record the far-body pass",
            ));
        }
        s.renderer
            .latest_timings()
            .filter(|t| t.frame == frame)
            .and_then(|t| t.pass("far_terrain"))
            .map(|p| p.gpu_ms)
            .ok_or_else(|| failure("no GPU timestamp of the far-body pass in the resources frame"))
    };
    let far_terrain_ms = capture(&mut s)?;
    let after = s
        .gpu
        .device
        .generate_allocator_report()
        .map(|r| r.total_allocated_bytes);
    let (Some(before), Some(after)) = (before, after) else {
        return Err(failure("the device gave no allocator report"));
    };
    let pipelines = s.gpu.instance.generate_report().map(|r| {
        r.hub.render_pipelines.num_kept_from_user + r.hub.compute_pipelines.num_kept_from_user
    });
    let report = Json::object()
        .with("body_edge_px", 12.)
        .with("far_terrain_drawn", true);
    let report = if let Some(settings) = settings {
        // Keep the original U22 allocation delta. Activate the E5 renderer
        // only after its E4 baseline, on the same device, scene and target.
        s.scene.configure_e5(
            &mut s.renderer,
            &s.gpu,
            settings,
            crate::universe::governor::Mode::Deterministic,
        )?;
        s.scene.prepare_catalogue(&s.gpu, SIZE)?;
        s.renderer.reset_temporal_history();
        let current = capture(&mut s)?;
        let actual = s
            .gpu
            .device
            .generate_allocator_report()
            .map(|r| r.total_allocated_bytes)
            .ok_or_else(|| failure("missing E5 device allocator report"))?;
        let count = s
            .gpu
            .instance
            .generate_report()
            .map(|r| {
                r.hub.render_pipelines.num_kept_from_user
                    + r.hub.compute_pipelines.num_kept_from_user
            })
            .ok_or_else(|| failure("missing E5 pipeline report"))?;
        let (bins, additional) = s.scene.catalogue_resources();
        allocations(report, before, after, actual, pipelines, count)
            .with("e4_far_terrain_gpu_ms", far_terrain_ms)
            .with("far_terrain_gpu_ms", current)
            .with("e5_catalogue_bytes", bins)
            .with("e5_catalogue_pipelines", additional)
            .with("e5_clipmap_bytes", s.renderer.clipmap_bytes())
    } else {
        report
            .with("far_terrain_gpu_ms", far_terrain_ms)
            .with("legacy_allocated_bytes", before)
            .with("universe_allocated_bytes", after)
            .with("e4_extra_allocated_bytes", after.checked_sub(before))
            .with("live_pipelines", pipelines)
    };
    let world = s.reference_world()?;
    let budgets: Vec<_> = world
        .worlds
        .iter()
        .map(|w| w.snapshot.cache_usage().budget)
        .collect();
    Ok(report
        .with("base_cache_bytes", budgets.iter().sum::<usize>())
        .with(
            "body_edges_m",
            world
                .worlds
                .iter()
                .map(|w| Json::from(w.cube.edge))
                .collect::<Vec<_>>(),
        )
        .with(
            "base_cache_per_body_bytes",
            budgets.into_iter().map(Json::from).collect::<Vec<_>>(),
        )
        .with("ground_maps_bytes", s.renderer.memory().ground_maps))
}

#[test]
fn u22_resources_with_projected_body() {
    use std::io::Write;
    let report = resources().expect("U22 device allocation report");
    writeln!(std::io::stdout().lock(), "{}", report.render()).unwrap();
    assert_eq!(
        report.get("far_terrain_drawn").and_then(Json::as_bool),
        Some(true)
    );
    let bytes = report
        .get("e4_extra_allocated_bytes")
        .and_then(Json::as_f64)
        .expect("allocator reports before and after");
    assert!(bytes <= 96_000_000., "U22 E4 allocations: {bytes} B");
}

pub(super) fn transfer() -> Result<Json, Failure> {
    transfer_with(None)
}
fn transfer_with(settings: Option<Settings>) -> Result<Json, Failure> {
    let s = open(StreamMode::DETERMINISTIC, settings)?;
    let r = s.scene.route(RouteName::Transfer)?;
    let transfer = r
        .transfer
        .as_ref()
        .ok_or_else(|| failure("missing transfer ephemeris"))?;
    let time = 20.0 + (transfer.event.seconds() - transfer.time(20.0).seconds()) / 20.0;
    let encounter = r.sample(time + 1.0 / 60.0);
    let st = encounter.camera;
    let soi = SoiTable::new(s.scene.system());
    let burn = r.sample(20.);
    let sys = s.scene.system();
    let state = burn
        .camera
        .in_frame(RefFrame::Inertial(r.home), sys, &sys.frames_at(burn.time));
    let outbound = Conic::from_state(
        soi.entry(r.home).mu,
        burn.time.tick,
        state.position,
        state.velocity,
    )
    .map_err(failure)?;
    let until = r.sample(r.duration_s()).time.tick;
    let mut from = burn.time.tick;
    let expected_tick = loop {
        match soi.next_event(
            sys,
            cp_universe::Scene::Body(r.home),
            &outbound,
            from,
            until,
        ) {
            cp_universe::SoiSearch::Undecided { reached } if reached > from => from = reached,
            cp_universe::SoiSearch::Event {
                tick,
                kind: cp_universe::SoiEventKind::EnterSoi { child },
            } if child == r.moon => break tick,
            _ => return Err(failure("transfer burn has no subsequent Pebble encounter")),
        }
    };
    let conic = Conic::from_state(
        soi.entry(r.moon).mu,
        encounter.time.tick,
        st.position,
        st.velocity,
    )
    .map_err(failure)?;
    let end = r.sample(r.duration_s());
    let sys = s.scene.system();
    let land = end
        .camera
        .in_frame(RefFrame::Body(r.moon), sys, &sys.frames_at(end.time));
    Ok(Json::object()
        .with("expected_tick", expected_tick.0)
        .with("capture_periapsis_m", conic.periapsis_distance())
        .with(
            "landing_clearance_m",
            1.7 + (land.position - r.landing).dot(DVec3::NEG_X),
        )
        .with(
            "landing_error_m",
            land.position
                .distance(r.landing + DVec3::NEG_X * (50. - 1.7)),
        ))
}
pub(super) fn observer() -> Result<Json, Failure> {
    observer_with(None)
}
fn observer_with(settings: Option<Settings>) -> Result<Json, Failure> {
    let mut s = open(StreamMode::DETERMINISTIC, settings)?;
    let route = s.scene.route(RouteName::Observer)?;
    let sample = route.sample(0.0);
    s.settle(&sample)?;
    let pos = sample
        .observer
        .ok_or_else(|| failure("missing observer"))?
        .position;
    let cube = s
        .scene
        .system()
        .body(route.moon)
        .cube()
        .ok_or_else(|| failure("observer body"))?;
    let eye = cube.body_to_lattice(pos);
    let mut max_lag = 0.0_f64;
    let mut n = 0u32;
    let mut highest = 0u8;
    for i in 0..=180 {
        s.frame(route.sample(f64::from(i) / 60.0))?;
        s.wait()?;
        max_lag = max_lag.max(
            s.scene
                .stats()
                .views
                .iter()
                .find(|row| row.kind == cp_stream::ViewKind::Primary)
                .ok_or_else(|| failure("missing Primary"))?
                .lag_share,
        );
    }
    for leaf in s.scene.streamer().drawn(GridId::Body(route.moon)) {
        if !leaf.resident || leaf.display.fade == FadeCmd::Hidden {
            continue;
        }
        let lo = leaf.key.origin_voxel().as_dvec3();
        let hi = lo + DVec3::splat(f64::from(leaf.key.chunk_extent()));
        if eye.distance(eye.clamp(lo, hi)) <= 312.0 {
            n += 1;
            highest = highest.max(leaf.key.level);
        }
    }
    Ok(Json::object()
        .with("observer_leaves", n)
        .with("observer_max_level", u32::from(highest))
        .with("primary_lag_share_max", max_lag))
}
/// U19's map zoom: the raw and the reprojected image change live with the map checks (L20).
pub(super) fn zoom() -> Result<Json, Failure> {
    super::map_checks::zoom()
}
fn slab(origin: DVec3, dir: DVec3, lo: DVec3, hi: DVec3) -> Option<f64> {
    let mut near = 0.0_f64;
    let mut far = f64::INFINITY;
    for k in 0..3 {
        if dir[k].abs() < 1e-14 {
            if origin[k] < lo[k] || origin[k] > hi[k] {
                return None;
            }
            continue;
        }
        let a = (lo[k] - origin[k]) / dir[k];
        let b = (hi[k] - origin[k]) / dir[k];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}
pub(super) fn telescope() -> Result<Json, Failure> {
    telescope_with(None)
}
fn telescope_with(settings: Option<Settings>) -> Result<Json, Failure> {
    let mut s = open(StreamMode::Realtime, settings)?;
    let route = s.scene.route(RouteName::Telescope)?;
    let start = route.sample(0.0);
    s.settle(&start)?;
    let primary = GridId::Body(route.home);
    let keys = |s: &Session| {
        s.scene
            .streamer()
            .drawn(primary)
            .into_iter()
            .filter(|c| c.resident)
            .map(|c| (c.key.level, c.key.pos.to_array()))
            .collect::<BTreeSet<_>>()
    };
    let mut initial = BTreeSet::new();
    let mut held = Vec::new();
    let mut levels = Vec::new();
    let mut retained = None;
    let mut lag = None;
    let mut sums = vec![[0.0_f64; 2]; (SIZE.0 * SIZE.1) as usize];
    let mut observations = vec![0_u8; sums.len()];
    let mut tracking = Vec::new();
    let started = std::time::Instant::now();
    for i in 0..=4260 {
        let deadline = started + std::time::Duration::from_secs_f64(f64::from(i) / 60.);
        std::thread::sleep(deadline.saturating_duration_since(std::time::Instant::now()));
        let pose = route.sample(f64::from(i) / 60.0);
        let track = (1200..3000).contains(&i) && i % 60 == 0;
        let shimmer = (1380..1412).contains(&i);
        if track || shimmer {
            s.renderer.request_depth_readback();
        }
        let report = s.frame(pose.clone())?;
        s.wait()?;
        if i == 299 {
            initial = keys(&s);
        }
        // E5 only: what stands behind U20's share, read before and after the telescope.
        if settings.is_some() && [299, 4199, 4260].contains(&i) {
            let now = keys(&s);
            held.push(
                Json::object()
                    .with("frame", i)
                    .with("primary_bias", report.stream.bias)
                    .with("keys", now.len())
                    .with("kept", initial.intersection(&now).count()),
            );
        }
        if let ViewMode::Telescope(desc) = &pose.view
            && let Some(Target::Body(body)) = desc.target
        {
            if [480, 1380, 2280].contains(&i) {
                let sys = s.scene.system();
                let frames = sys.frames_at(pose.time);
                let c = super::lighting::displayed(&s, &pose, &report)?.in_frame(
                    RefFrame::Body(body),
                    sys,
                    &frames,
                );
                let cube = sys
                    .body(body)
                    .cube()
                    .ok_or_else(|| failure("target grid"))?;
                let eye = cube.body_to_lattice(c.position);
                let cut = s.scene.streamer().drawn(GridId::Body(body));
                let nearest_level = |dir| {
                    cut.iter()
                        .filter(|chunk| {
                            chunk.resident
                                && chunk.display.fade != FadeCmd::Hidden
                                && chunk.regular_quads > 0
                        })
                        .filter_map(|chunk| {
                            let lo = chunk.key.origin_voxel().as_dvec3();
                            let hi = lo + DVec3::splat(f64::from(chunk.key.chunk_extent()));
                            slab(eye, dir, lo, hi).map(|d| (d, chunk.key.level))
                        })
                        .min_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, level)| u32::from(level))
                };
                let axis = c.orientation * DVec3::NEG_Z;
                let centre = -c.position.normalize();
                levels.push(
                    Json::object()
                        .with("eyepiece_deg", desc.eyepiece_fov_deg)
                        .with("centre_level", nearest_level(axis))
                        .with("body_centre_level", nearest_level(centre))
                        .with(
                            "axis_to_body_centre_deg",
                            axis.angle_between(centre).to_degrees(),
                        ),
                );
            }
            if track || shimmer {
                let sys = s.scene.system();
                let frames = sys.frames_at(pose.time);
                let c = pose.camera.in_frame(RefFrame::System, sys, &frames);
                let distance = c.position.distance(frames[body.index()].position);
                let bound = 3.0_f64.sqrt() * sys.body(body).reference_radius();
                let depth = s
                    .renderer
                    .take_depth(&s.gpu)
                    .map_err(failure)?
                    .ok_or_else(|| failure("missing tracking depth"))?;
                let mask: Vec<_> = depth
                    .depth
                    .iter()
                    .map(|d| {
                        let z = f64::from(Z_NEAR) / f64::from(*d);
                        (distance - bound..=distance + bound).contains(&z)
                    })
                    .collect();
                if track && let Some((c, _)) = metrics::centroid(&mask, SIZE.0 as usize) {
                    tracking.push((c[0] - 960.0).hypot(c[1] - 540.0));
                }
                if shimmer {
                    let image = s.image()?;
                    for (n, rgb) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
                        if mask[n] {
                            let l = (0.2126 * f64::from(rgb[0])
                                + 0.7152 * f64::from(rgb[1])
                                + 0.0722 * f64::from(rgb[2]))
                                / 255.0;
                            observations[n] += 1;
                            sums[n][0] += l;
                            sums[n][1] += l * l;
                        }
                    }
                }
            }
        }
        if i == 4260 {
            let now = keys(&s);
            retained = (!initial.is_empty())
                .then(|| initial.intersection(&now).count() as f64 / initial.len() as f64);
            lag = s
                .scene
                .stats()
                .views
                .iter()
                .find(|v| v.kind == cp_stream::ViewKind::Primary)
                .map(|v| v.lag_share);
        }
    }
    let mut pixel_count = 0usize;
    let mut max_std = 0.0_f64;
    for (n, [sum, sq]) in observations.into_iter().zip(sums) {
        if n == 32 {
            pixel_count += 1;
            max_std = max_std.max((sq / 32.0 - (sum / 32.0).powi(2)).max(0.0).sqrt());
        }
    }
    drop(s);
    let mut tracking_scene = open(StreamMode::DETERMINISTIC, settings)?;
    let data = if settings.is_some() {
        Json::object().with("primary_keys", held)
    } else {
        Json::object()
    };
    Ok(data
        .with("tracking", super::tracking::measure(&mut tracking_scene)?)
        .with("levels", levels)
        .with("primary_retained_share", retained)
        .with("primary_lag_after_close", lag)
        .with("kiesel_pixels_32_frames", pixel_count)
        .with("kiesel_pixel_std_max", (pixel_count > 0).then_some(max_std))
        .with(
            "depth_centroid_offsets_px",
            tracking.into_iter().map(Json::from).collect::<Vec<_>>(),
        ))
}
