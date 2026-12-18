//! Paced route measurements and deterministic validation replays.
use super::{
    Session, failure,
    report::{self, UniverseRun},
};
use crate::{
    Failure,
    bench::{
        schema2::{self, FrameSample, RouteRun},
        stream::{self, InFlight},
    },
    json::Json,
    universe::RouteName,
};
use cp_render::debug_view::DebugView;
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Measures a route from its first sample, including the arrival on full runs.
pub fn measure(name: RouteName, check: bool, frames: Option<u32>) -> Result<Json, Failure> {
    if frames == Some(0) {
        return Err(failure("frame count must be positive"));
    }
    let mut s = Session::open(if check {
        StreamMode::DETERMINISTIC
    } else {
        StreamMode::Realtime
    })?;
    let route = s.scene.route(name)?;
    // Sample the same level-zero terrain columns as the runtime, outside the timed frame.
    let terrain = s.reference_world()?;
    let full = (route.duration_s() * 60.0).ceil() as u32 + 1;
    let count = frames.unwrap_or(full).min(full);
    let initial = route.sample(0.0);
    let mut run = RouteRun::default();
    let mut universe = UniverseRun::default();
    if check {
        s.renderer
            .debug_view_mut()
            .select(DebugView::Holes)
            .map_err(failure)?;
    }
    let start = Instant::now();
    s.settle(&initial)?;
    run.settle.seconds = start.elapsed().as_secs_f64();
    let first = s.frame(initial.clone())?;
    run.settle.frames = first.stream.frame as u32;
    run.settle.resident = first.stream.resident;
    s.warm(&initial, stream::WARM_UP_FRAMES - 1)?;
    // A4 starts its latency sample at the first timed route frame. The initial
    // deterministic Settle has already refined the start position in virtual time.
    let warmup = *s.scene.streamer().stats();
    s.scene.reset_refine_samples();
    let mut queue = InFlight::default();
    let mut checked = 0u32;
    let mut magenta = 0u64;
    let mut back_face_log_room = 240usize;
    let mut enclosed = 0u64;
    let mut cutout = 0u64;
    let mut cracks = 0u64;
    let mut apertures = 0u64;
    let mut cracks_shown = 0u64;
    let mut crack_samples = Vec::new();
    let mut invalid = 0u32;
    let mut first_error = None;
    // When each route frame was submitted, on the wall clock (§8.4, L33 (6)).
    let mut submitted = Vec::with_capacity(count as usize);
    let start = Instant::now();
    for i in 0..count {
        let t = f64::from(i) / 60.0;
        let scheduled = start + Duration::from_secs_f64(t);
        if !check {
            queue.sleep_until(&s.gpu, scheduled)?;
        }
        queue.wait_below(&s.gpu, stream::MAX_IN_FLIGHT)?;
        let inspect = check && i.is_multiple_of(stream::CHECK_DEPTH_EVERY);
        let begun = Instant::now();
        let sample = route.sample(t.min(route.duration_s()));
        let r = s.frame(sample.clone())?;
        let cpu_ms = begun.elapsed().as_secs_f64() * 1000.0;
        submitted.push(SystemTime::now());
        queue.submitted(&s.gpu, r.render.frame, begun);
        stream::collect_gpu(&s.renderer, &mut run);
        if check && let Err(e) = s.scene.streamer().validate() {
            invalid += 1;
            first_error.get_or_insert_with(|| e.to_string());
        }
        if inspect {
            let found = super::holes::inspect(&mut s, &terrain, &sample, &r)?;
            enclosed += found.union.enclosed() as u64;
            magenta += found.union.magenta() as u64;
            for sample in found.back_faces.iter().take(back_face_log_room) {
                log::info!("magenta route={name:?} frame={i} t={t:.6} {sample}");
            }
            back_face_log_room = back_face_log_room.saturating_sub(found.back_faces.len());
            cutout += found.union.cutout() as u64;
            cracks += found.cracks as u64;
            apertures += found.apertures as u64;
            cracks_shown += found.in_shown_data as u64;
            // At most 240 samples in the report.
            let room = 240usize.saturating_sub(crack_samples.len());
            crack_samples.extend(
                found
                    .samples
                    .into_iter()
                    .take(room)
                    .map(|sample| sample.with("frame", i).with("t", t)),
            );
            checked += 1;
        }
        let sys = s.scene.system();
        let eye = s.scene.camera();
        let ephemeris = sys.frames_at(r.time);
        let system_eye = eye.in_frame(RefFrame::System, sys, &ephemeris).position;
        let surface = sys
            .ids()
            .filter(|&id| sys.body(id).cube().is_some() && r.environment.is_none_or(|b| b == id))
            .map(|id| {
                let p = ephemeris[id.index()].point_to_body(system_eye);
                (sys.gravity(id).altitude(p), id, p)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .ok_or_else(|| failure("route has no reference surface"))?;
        let st = s.renderer.scene().stats();
        let (_, id, point) = surface;
        let height = terrain
            .world(id)
            .ok_or_else(|| failure("missing terrain"))?
            .clearance(point)
            .1;
        let segment = match sample.view {
            crate::universe::ViewMode::Eye => "eye",
            crate::universe::ViewMode::Map(_) => "map",
            crate::universe::ViewMode::Telescope(_) => "telescope",
        };
        if run.segments.last().is_none_or(|p| p.name != segment) {
            run.segments.push(crate::scene::cube::RouteSegment {
                name: segment,
                start: t,
                end: t,
            });
        }
        run.segments.last_mut().expect("current segment").end = t + 1. / 60.;
        run.samples.push(FrameSample {
            t,
            altitude: surface.0,
            height,
            speed: eye.velocity.length(),
            render_frame: r.render.frame,
            cpu_ms,
            late_ms: begun.saturating_duration_since(scheduled).as_secs_f64() * 1000.0,
            stream: r.stream,
            chunks_per_s: s.scene.streamer().stats().chunks_per_s,
            upload_ms: r.render.upload_ms,
            item_write_bytes: r.render.item_write_bytes,
            uploaded_bytes: r.render.uploads.bytes,
            pending_bytes: r.render.uploads.pending_bytes,
            pool_quads: st.pool_quads,
            pool_free_quads: st.pool_free_quads,
            pool_largest_free_quads: st.pool_largest_free_quads,
        });
        let stats = s.scene.stats();
        if i.is_multiple_of(30) {
            let mut levels = [0; 21];
            for g in &stats.grids {
                for (sum, n) in levels.iter_mut().zip(g.drawn_by_level) {
                    *sum += n;
                }
            }
            run.drawn_levels.push(levels);
            run.memory.push(s.renderer.memory());
        }
        universe.record(stats, &r, i as usize, &sample.view);
        universe.record_far_terrain(i as usize, s.renderer.far_terrain_reach());
    }
    run.wall_s = start.elapsed().as_secs_f64();
    run.stats = *s.scene.streamer().stats();
    run.sink_refusals = run.stats.refusals;
    let last = route.sample((f64::from(count - 1) / 60.0).min(route.duration_s()));
    for _ in 0..stream::TAIL_FRAMES {
        s.frame(last.clone())?;
        s.wait()?;
        stream::collect_gpu(&s.renderer, &mut run);
    }
    queue.observe();
    run.latency = queue
        .take_finished()
        .into_iter()
        .map(|l| (l.frame, l.ms))
        .collect();
    // E3's developer aid, one line per route frame: the stream's scopes with the parts of
    // `select_us` and its counters (visits, nodes, sink operations), next to the GPU passes.
    if let Some(path) = std::env::var_os("CP_BENCH_TRACE")
        && let Err(error) = std::fs::write(&path, schema2::trace_text(&run))
    {
        log::warn!("universe bench: cannot write the frame trace: {error}");
    }
    let checks = check.then(|| {
        Json::object()
            .with("validated_frames", count)
            .with("invalid_frames", invalid)
            .with("first_error", first_error)
            .with("depth_frames", checked)
            .with("magenta_pixels", magenta)
            .with("enclosed_pixels", enclosed)
            .with("enclosed_cutout_pixels", cutout)
            // L19: the raw count above stays; a crack is an enclosed pixel whose ray meets
            // occupied level-0 voxels of a drawn body, an aperture one whose ray is free.
            .with("crack_pixels", cracks)
            .with("aperture_pixels", apertures)
            .with("crack_pixels_in_shown_data", cracks_shown)
            .with("crack_pixels_lod_only", cracks - cracks_shown)
            .with("crack_samples", std::mem::take(&mut crack_samples))
            .with("stream_invariant_failures", run.stats.invariant_failures)
            .with("walk_mismatches", run.stats.walk_mismatches)
    });
    let header = report::header(&s, name, check);
    run.generation = super::generation::sample(&s, &terrain)?;
    let startup = s.scene.stats().startup_ms;
    let settles = s.settles;
    drop(s);
    let lighting = if check {
        Json::Null
    } else {
        super::lighting::replay(name, count)?
    };
    // Additive: a GPU clock trace maps to the route frames through these stamps.
    let submitted = submitted
        .into_iter()
        .map(|at| unix_ms(at).map(Json::from))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(schema2::route_report(&run, header)
        .with(
            "complete_route",
            f64::from(count - 1) / 60.0 >= route.duration_s(),
        )
        .with("settle_count", settles)
        .with(
            "warmup_refinements",
            Json::object()
                .with("count", warmup.refinements)
                .with("lagging", warmup.refinements_lagging)
                .with("lagging_p99_ms", warmup.refine_ms_lagging_p99)
                .with("max_ms", warmup.refine_ms_max),
        )
        .with("checks", checks)
        .with(
            "universe",
            universe
                .json(&run, startup, lighting)
                .with("frame_submit_unix_ms", submitted),
        ))
}

/// Whole milliseconds since the Unix epoch, as the clock trace of `pair/gpu-run.ps1` needs them.
fn unix_ms(at: SystemTime) -> Result<u64, Failure> {
    let since = at.duration_since(UNIX_EPOCH).map_err(failure)?;
    u64::try_from(since.as_millis()).map_err(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_stamps_are_whole_unix_milliseconds() {
        let at = UNIX_EPOCH + Duration::from_micros(1_796_541_214_497_999);
        assert_eq!(unix_ms(at).unwrap(), 1_796_541_214_497);
        assert_eq!(unix_ms(UNIX_EPOCH).unwrap(), 0);
        assert!(unix_ms(UNIX_EPOCH - Duration::from_millis(1)).is_err());
    }
}
