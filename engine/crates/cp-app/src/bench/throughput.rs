//! `cpe bench --scene cube --throughput` (docs/STREAMING.md §8.5, gate A3): five teleports over
//! S — eye level, 300 m, 3 km, 12 km and 40 km above its ground, looking along `+u` 16.7° down
//! (the places of the Heimat forecast, `cp-stream/tests/stream/heimat.rs`) — without the disk
//! mesh cache, in Realtime mode with the standard worker policy, each measured until the stream
//! has settled. Frames are paced at 60 Hz and rendered, as in the route benchmarks.
//!
//! Chunks per second are the non-empty meshes accepted per second
//! (`StreamStats::chunks_per_s`, the last 1,000 ms of frame clock) at the end of consecutive
//! one-second windows of frame clock from the teleport; a window is **saturated** when requests
//! were queued in every one of its frames.

use std::time::{Duration, Instant};

use cp_core::math::DVec3;
use cp_stream::StreamMode;

use crate::bench::BenchInfo;
use crate::bench::schema2::memory_json;
use crate::bench::stream::{
    CubeSession, DiskCache, FRAME_PERIOD, InFlight, MAX_IN_FLIGHT, SessionOptions, header,
    sleep_until,
};
use crate::cli::{BenchArgs, CubeBench};
use crate::json::Json;
use crate::scene::cube::{CubeCamera, CubeWorld, ROUTE_FOV_Y, SunAt};
use crate::{Failure, write_file};

/// Heights of the five teleports above the ground at S (m).
pub const PLACES_M: [f64; 5] = [1.7, 300.0, 3_000.0, 12_000.0, 40_000.0];
/// The view's tilt below `+u` (the forecast's direction `(1, 0, −0.3)`).
pub const DOWN_SLOPE: f64 = 0.3;
/// Longest wait for one place to settle.
pub const PLACE_TIMEOUT: Duration = Duration::from_secs(240);
/// Length of a window (ms of frame clock).
pub const WINDOW_MS: u32 = 1_000;

/// The camera of the throughput place `height` m above the ground at S.
#[must_use]
pub fn place_camera(world: &CubeWorld, height: f64) -> CubeCamera {
    let terrain = world.terrain();
    let s = terrain.start;
    let eye = terrain.chart_point(s.face, s.a, s.b, s.ground + height);
    let up = world.up_at(eye);
    let forward = s.face.u_dir().as_dvec3() - s.face.normal().as_dvec3() * DOWN_SLOPE;
    CubeCamera::look(eye, forward, up, DVec3::ZERO, ROUTE_FOV_Y)
}

/// One window of a place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// Seconds from the teleport to the window's end (frame clock).
    pub t: f64,
    /// Non-empty meshes accepted in the last second at the window's end.
    pub chunks: f64,
    /// Requests were queued in every frame of the window.
    pub saturated: bool,
}

/// The windows of a place from its frames' `(clock_ms, queued, chunks_per_s)`: consecutive
/// windows of [`WINDOW_MS`] from the first frame's clock; an unfinished last window is left out.
#[must_use]
pub fn windows(frames: &[(u32, u32, f64)]) -> Vec<Window> {
    let Some(&(first, ..)) = frames.first() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut index = 0;
    let mut window = 0_u32;
    loop {
        let end = WINDOW_MS * (window + 1);
        let members: Vec<&(u32, u32, f64)> = frames[index..]
            .iter()
            .take_while(|(clock, ..)| clock.wrapping_sub(first) < end)
            .collect();
        index += members.len();
        if index >= frames.len() {
            // The window has no frame after it, so it may be unfinished.
            break;
        }
        if let Some(last) = members.last() {
            out.push(Window {
                t: f64::from(end) / 1000.0,
                chunks: last.2,
                saturated: members.iter().all(|(_, queued, _)| *queued > 0),
            });
        }
        window += 1;
    }
    out
}

/// Mean and minimum of the saturated windows' rates, `None` without saturated windows.
#[must_use]
pub fn saturated_rates(windows: &[Window]) -> Option<(f64, f64, usize)> {
    let rates: Vec<f64> = windows
        .iter()
        .filter(|window| window.saturated)
        .map(|window| window.chunks)
        .collect();
    if rates.is_empty() {
        return None;
    }
    let mean = rates.iter().sum::<f64>() / rates.len() as f64;
    let min = rates.iter().copied().fold(f64::INFINITY, f64::min);
    Some((mean, min, rates.len()))
}

/// The burst after a teleport: the frames from the first one while requests stayed queued,
/// given as `(clock_ms, queued, non_empty)` with `non_empty` the cumulative count of built
/// meshes with an uploaded quad. Returns `(seconds, meshes, meshes per second)`, `None` when
/// the queue was empty in the first frame.
#[must_use]
pub fn burst(frames: &[(u32, u32, u64)]) -> Option<(f64, u64, f64)> {
    let &(start, _, base) = frames.first()?;
    let busy = frames
        .iter()
        .take_while(|(_, queued, _)| *queued > 0)
        .count();
    if busy == 0 {
        return None;
    }
    // The burst ends with the first frame whose queue is empty (or the last frame).
    let end = frames[busy.min(frames.len() - 1)];
    let seconds = f64::from(end.0.wrapping_sub(start)) / 1000.0;
    let meshes = end.2 - base;
    Some((
        seconds,
        meshes,
        if seconds > 0.0 {
            meshes as f64 / seconds
        } else {
            0.0
        },
    ))
}

fn rates_json(windows: &[Window]) -> Json {
    match saturated_rates(windows) {
        Some((mean, min, count)) => Json::object()
            .with("count", count)
            .with("mean", mean)
            .with("min", min),
        None => Json::object()
            .with("count", 0_u32)
            .with("mean", Json::Null)
            .with("min", Json::Null),
    }
}

/// Measures the five places in `session` (which must not have settled anywhere yet).
///
/// # Errors
/// A [`Failure`] when a frame cannot be rendered.
pub fn measure(session: &mut CubeSession) -> Result<(Json, String), Failure> {
    session.world.set_mode(StreamMode::Realtime);
    let mut places = Vec::new();
    let mut all = Vec::new();
    let mut in_flight = InFlight::default();
    let mut lines = Vec::new();
    for height in PLACES_M {
        let camera = place_camera(&session.world, height);
        let before = *session.world.streamer().stats();
        let mut frames: Vec<(u32, u32, f64)> = Vec::new();
        let mut built: Vec<(u32, u32, u64)> = Vec::new();
        let t0 = Instant::now();
        let mut settled = false;
        let mut n = 0_u32;
        while t0.elapsed() < PLACE_TIMEOUT {
            sleep_until(t0 + FRAME_PERIOD * n);
            n += 1;
            in_flight.wait_below(&session.gpu, MAX_IN_FLIGHT)?;
            let started = Instant::now();
            let (report, stats) = session.frame(&camera, SunAt::Clock(0.0))?;
            in_flight.submitted(&session.gpu, stats.frame, started);
            // Only the in-flight limit matters here, not the frames' GPU latencies.
            drop(in_flight.take_finished());
            let stats = session.world.streamer().stats();
            frames.push((session.world.clock_ms(), report.queued, stats.chunks_per_s));
            built.push((session.world.clock_ms(), report.queued, stats.non_empty));
            if session.world.streamer().is_settled() {
                settled = true;
                break;
            }
        }
        let after = *session.world.streamer().stats();
        let seconds = t0.elapsed().as_secs_f64();
        let place_windows = windows(&frames);
        let rates = saturated_rates(&place_windows);
        let burst = burst(&built);
        lines.push(format!(
            "throughput {height} m: {} in {seconds:.1} s ({} frames), {} non-empty meshes, \
             burst {}, saturated windows {}",
            if settled { "settled" } else { "NOT settled" },
            frames.len(),
            after.non_empty - before.non_empty,
            burst.map_or_else(
                || "none".to_owned(),
                |(seconds, meshes, rate)| format!("{meshes} in {seconds:.2} s = {rate:.0}/s")
            ),
            rates.map_or_else(
                || "none".to_owned(),
                |(mean, min, count)| format!("{count}: mean {mean:.0}/s, min {min:.0}/s")
            )
        ));
        places.push(
            Json::object()
                .with("height_m", height)
                .with("settled", settled)
                .with("seconds", seconds)
                .with("frames", frames.len())
                .with("completed", after.completed - before.completed)
                .with("non_empty", after.non_empty - before.non_empty)
                .with("failed", after.failed - before.failed)
                .with("saturated", rates_json(&place_windows))
                .with(
                    "burst",
                    burst.map(|(seconds, meshes, rate)| {
                        Json::object()
                            .with("seconds", seconds)
                            .with("non_empty", meshes)
                            .with("per_second", rate)
                    }),
                )
                .with(
                    "windows",
                    place_windows
                        .iter()
                        .map(|window| {
                            Json::object()
                                .with("t", window.t)
                                .with("chunks_per_s", window.chunks)
                                .with("saturated", window.saturated)
                        })
                        .collect::<Vec<_>>(),
                ),
        );
        all.extend(place_windows);
    }
    let stats = *session.world.streamer().stats();
    let method = "five teleports over S (eye level, 300 m, 3 km, 12 km, 40 km above its \
                  ground, looking along +u 16.7 degrees down), disk mesh cache off, Realtime \
                  mode with the standard worker policy, 60 Hz paced rendered frames, each place \
                  until the stream settles (at most 240 s); chunks/s = StreamStats::chunks_per_s \
                  (non-empty meshes accepted in the last 1,000 ms of frame clock) at the end of \
                  consecutive 1 s windows of frame clock from the teleport; saturated = requests \
                  queued in every frame of the window";
    let report = header(session, "throughput", None, method)
        .with("places", places)
        .with("saturated", rates_json(&all))
        .with(
            "stream",
            Json::object()
                .with("completed", stats.completed)
                .with("non_empty", stats.non_empty)
                .with("failed", stats.failed)
                .with("cancelled", stats.cancelled)
                .with("stale", stats.stale)
                .with("job_ms_p50", stats.job_ms_p50)
                .with("job_ms_p99", stats.job_ms_p99),
        )
        .with("vram", memory_json(&session.renderer.memory()));
    let total = saturated_rates(&all).map_or_else(
        || "no saturated window".to_owned(),
        |(mean, min, count)| {
            format!("{count} saturated windows: mean {mean:.0} chunks/s, min {min:.0} chunks/s")
        },
    );
    lines.push(format!("throughput: {total}"));
    Ok((report, lines.join("\n")))
}

/// Paths and kinds every throughput report has.
pub const THROUGHPUT_LAYOUT: &[(&str, &str)] = &[
    ("schema", "number"),
    ("mode", "string"),
    ("adapter.name", "string"),
    ("machine.workers", "number"),
    ("places", "array"),
    ("places.0.height_m", "number"),
    ("places.0.settled", "bool"),
    ("places.0.windows", "array"),
    ("saturated.count", "number"),
    ("stream.non_empty", "number"),
    ("vram.total", "number"),
];

/// `cpe bench --scene cube --throughput`.
///
/// # Errors
/// Those of [`CubeSession::open`] and [`measure`], and a report that cannot be written.
pub fn run(args: &BenchArgs, cube: &CubeBench) -> Result<BenchInfo, Failure> {
    let mut session = CubeSession::open(&SessionOptions::bench(args, cube, DiskCache::Off))?;
    let (report, lines) = measure(&mut session)?;
    write_file(&args.out, report.render().as_bytes())?;
    session.close()?;
    Ok(BenchInfo {
        path: args.out.clone(),
        lines: lines.lines().map(str::to_owned).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_follow_the_frame_clock_and_need_a_full_queue() {
        // 60 Hz for 3.5 s; the queue runs dry once in the second second.
        let frames: Vec<(u32, u32, f64)> = (0..210_u32)
            .map(|n| {
                let clock = 5_000 + n * 1000 / 60;
                let queued = if n == 90 { 0 } else { 3 };
                (clock, queued, f64::from(1000 + n))
            })
            .collect();
        let windows = windows(&frames);
        assert_eq!(windows.len(), 3, "the unfinished fourth window is left out");
        assert_eq!(windows[0].t, 1.0);
        assert!(windows[0].saturated);
        assert!(!windows[1].saturated);
        assert!(windows[2].saturated);
        // The rate at the end of each window: the frame before clock + 1,000, + 2,000, …
        assert_eq!(windows[0].chunks, 1059.0);
        assert_eq!(windows[2].chunks, 1179.0);
        let (mean, min, count) = saturated_rates(&windows).expect("saturated windows");
        assert_eq!((mean, min, count), (1119.0, 1059.0, 2));
        assert!(saturated_rates(&windows[1..2]).is_none());
        assert!(super::windows(&[]).is_empty());
        // A clock that wraps around u32 keeps its windows.
        let wrapped: Vec<(u32, u32, f64)> = (0..130_u32)
            .map(|n| {
                (
                    (u32::MAX - 500).wrapping_add(n * 1000 / 60),
                    1,
                    f64::from(n),
                )
            })
            .collect();
        assert_eq!(super::windows(&wrapped).len(), 2);
    }

    #[test]
    fn the_burst_runs_until_the_queue_first_empties() {
        // 30 frames of 16 ms with queued requests and 40 meshes per frame, then an empty queue.
        let frames: Vec<(u32, u32, u64)> = (0..40_u32)
            .map(|n| {
                let queued = if n < 30 { 7 } else { 0 };
                (100 + 16 * n, queued, 1_000 + 40 * u64::from(n.min(30)))
            })
            .collect();
        let (seconds, meshes, rate) = burst(&frames).expect("a burst");
        assert!((seconds - 0.48).abs() < 1e-12);
        assert_eq!(meshes, 1_200);
        assert!((rate - 2_500.0).abs() < 1e-9);
        assert_eq!(burst(&[(0, 0, 5)]), None);
        assert_eq!(burst(&[]), None);
        // A queue that never empties: the burst ends with the last frame.
        let busy: Vec<(u32, u32, u64)> = (0..3).map(|n| (n * 10, 1, u64::from(n))).collect();
        assert_eq!(burst(&busy), Some((0.02, 2, 100.0)));
    }
}
