//! Shots of the cube scene (docs/STREAMING.md §8.6).
//!
//! - **Showcase** (`--camera n`, [`showcase`]): the stream settles at shot `n` of
//!   [`SHOWCASE`](crate::scene::cube::SHOWCASE) until the wanted cut is drawn,
//!   then [`SHOWCASE_FRAMES`] frames of temporal anti-aliasing are rendered; the last is saved.
//! - **Route** (`--route r --time t`, [`route_shot`]): the scripted edits up to `t − 8 s` are
//!   applied, the stream settles at the route's camera of `t − 8 s` (or of 0 for earlier times),
//!   then Deterministic mode runs the route at 60 Hz up to `t`. The last
//!   [`FLIGHT_HISTORY_FRAMES`] frames before `t` are rendered at 30 fps camera steps, each after
//!   two 60 Hz stream steps. At `t` the final view settles before it is drawn. The other steps
//!   flush uploads within budget. Shots at `t` and `t + 1/30 s` are the motion pairs of the beauty
//!   review. Everything the stream does is then a function of content, generators, route and
//!   frame index (I12), so two shots of the same arguments match.
//!
//! Shots settle in Deterministic mode, not in Settle
//! mode as §8.6 says: Settle mode applies results in the order the workers finish them and
//! leaves timing-dependent state (memory-cache contents) that the replay inherits; two shots of
//! `lowpass` at 42 s after Settle mode differed in 737 of 57,600 pixels (up to 14 steps), after
//! the deterministic settle in none. Until the first history frame the renderer has no earlier
//! camera, so the stream sees a TAA cut in every step before it and switches instantly; the
//! fades of the last 0.8 s run as in real time.
//!
//! The sun of `--sun <elevation>,<azimuth>` stands relative to the shot's view (azimuth
//! clockwise from the view direction, seen from above); a route shot keeps it where it stands
//! at `t`. Without `--sun`, showcase shots have their own sun and route shots the home
//! system's sun at the route time.

use cp_render::headless::RgbaImage;
use cp_render::voxel::{DrawMode, FrameStats};
use cp_stream::StreamMode;

use crate::bench::stream::{
    CubeSession, DiskCache, SETTLE_TIMEOUT, SessionOptions, apply_route_edits,
};
use crate::cli::ShotArgs;
use crate::metrics::ImageMetrics;
use crate::scene::cube::{CubeCamera, ROUTE_HZ, RouteName, SHOWCASE, SettleReport, SunAt, light};
use crate::scene::sky::Sun;
use crate::shot::{FLIGHT_FRAME_RATE, FLIGHT_HISTORY_FRAMES, ShotInfo};
use crate::{Failure, image, write_file};

/// Frames of temporal anti-aliasing a settled showcase shot renders (§8.6).
pub const SHOWCASE_FRAMES: usize = 32;
/// Route time a route shot replays before its time (s).
pub const REPLAY_S: f64 = 8.0;

/// A rendered shot: the image of its last frame and what that frame drew.
#[derive(Clone, Debug)]
pub struct Rendered {
    /// The saved frame, read back.
    pub image: RgbaImage,
    /// The renderer's report of the saved frame.
    pub stats: FrameStats,
    /// Scene and camera, as a label.
    pub label: String,
}

/// The sun of a shot: `--sun` relative to `camera`'s view, or `default`.
fn shot_sun(
    session: &CubeSession,
    camera: &crate::scene::cube::CubeCamera,
    sun: Option<Sun>,
    default: SunAt,
) -> SunAt {
    match sun {
        None => default,
        Some(sun) => SunAt::Direction(light::sun_local(
            session.world.up_at(camera.position),
            camera.forward(),
            sun.elevation_deg,
            sun.azimuth_deg,
        )),
    }
}

/// Reads back the target after the last frame.
fn capture(session: &mut CubeSession) -> Result<RgbaImage, Failure> {
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the shot back: {error}")))
}

/// Waits for this view's complete cut, including fades, before rendering any of its pixels.
fn settle_for_shot(
    session: &mut CubeSession,
    camera: &CubeCamera,
) -> Result<SettleReport, Failure> {
    let size = session.size();
    session.world.settle_in_mode(
        &mut session.renderer,
        &session.gpu,
        camera,
        size,
        StreamMode::DETERMINISTIC,
        SETTLE_TIMEOUT,
    )
}

/// Settles at showcase shot `index` and renders it (see the module documentation).
///
/// # Errors
/// A [`Failure`] for an index beyond the showcase, a start that does not settle or a frame
/// that cannot be rendered.
pub fn showcase(
    session: &mut CubeSession,
    index: usize,
    sun: Option<Sun>,
) -> Result<Rendered, Failure> {
    let shot = session.world.showcase(index).ok_or_else(|| {
        Failure::new(format!(
            "scene `cube` has no camera {index} (cameras 0 to {})",
            SHOWCASE.len() - 1
        ))
    })?;
    let sun = shot_sun(session, &shot.camera, sun, shot.sun);
    let settled = settle_for_shot(session, &shot.camera)?;
    log::info!(
        "shot: showcase {index} `{}` settled in {} updates, {:.1} s, {} resident",
        SHOWCASE[index].name,
        settled.frames,
        settled.seconds,
        settled.last.resident
    );
    // A shot of a route is a still of a moving camera: the renderer is told how far the
    // camera moves per frame, so that the image shows what the flight shows.
    let travel = (shot.camera.velocity.length() / ROUTE_HZ) as f32;
    session
        .renderer
        .set_still_travel((travel > 0.0).then_some(travel));
    let mut stats = None;
    let mut failure = None;
    for _ in 0..SHOWCASE_FRAMES {
        let rendered = session.render(&shot.camera, sun).and_then(|frame| {
            session
                .renderer
                .wait_for_gpu(&session.gpu)
                .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
            Ok(frame)
        });
        match rendered {
            Ok(frame) => stats = Some(frame),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    session.renderer.set_still_travel(None);
    if let Some(error) = failure {
        return Err(error);
    }
    let stats = stats.expect("a showcase shot renders frames");
    let image = capture(session)?;
    Ok(Rendered {
        image,
        stats,
        label: format!(
            "cube showcase {index} `{}`, {} resident chunks",
            SHOWCASE[index].name,
            session.world.last_report().resident
        ),
    })
}

/// The 60 Hz steps of a route shot at `time`: `(first, steps)` with the settle at route time
/// `first = max(0, time − REPLAY_S)` and step `k` of `1..=steps` at `time − (steps − k) / 60`.
#[must_use]
pub fn route_steps(time: f64) -> (f64, u32) {
    let first = (time - REPLAY_S).max(0.0);
    let steps = ((time - first) * ROUTE_HZ).round() as u32;
    (time - f64::from(steps) / ROUTE_HZ, steps)
}

/// True when step `k` of `steps` is rendered: the last [`FLIGHT_HISTORY_FRAMES`] steps at
/// 30 fps (every second 60 Hz step) and the last step itself.
#[must_use]
pub fn renders_step(k: u32, steps: u32) -> bool {
    let back = steps - k;
    let per_frame = (ROUTE_HZ / FLIGHT_FRAME_RATE).round() as u32;
    back.is_multiple_of(per_frame) && back / per_frame <= FLIGHT_HISTORY_FRAMES as u32
}

/// Most stream updates [`settle_deterministically`] runs: 60 s of the deterministic clock.
pub const MAX_SETTLE_UPDATES: u32 = 3_600;

/// What [`settle_deterministically`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeterministicSettle {
    /// Stream updates it ran.
    pub updates: u32,
    /// Whether the streamer reported itself settled (otherwise the updates ran out).
    pub settled: bool,
}

/// Bounded replay setup for recordings and benchmark diagnostics. Shots use
/// `settle_for_shot` and propagate a timeout before capture.
/// Runs at `camera` in Deterministic mode: one update after another, every
/// upload flushed at once, until the streamer is settled or [`MAX_SETTLE_UPDATES`] updates
/// have run; the stream stays in Deterministic mode. Unlike Settle mode, whose result order
/// follows the workers' timing, everything here is a function of the frame index, so the state
/// a replay starts from is the same in every run, settled or not (with fading transitions some
/// cuts never report settled: then the updates run out, which is logged).
pub fn settle_deterministically(
    session: &mut CubeSession,
    camera: &crate::scene::cube::CubeCamera,
) -> DeterministicSettle {
    settle_deterministically_with(session, camera, |_| {})
}

/// [`settle_deterministically`] that calls `after_update` right after every stream update (the
/// `--check` replay counts the invariant failures of the settle there).
pub fn settle_deterministically_with(
    session: &mut CubeSession,
    camera: &crate::scene::cube::CubeCamera,
    mut after_update: impl FnMut(&CubeSession),
) -> DeterministicSettle {
    let size = session.size();
    session.world.set_mode(StreamMode::DETERMINISTIC);
    for update in 1..=MAX_SETTLE_UPDATES {
        session.world.frame(&mut session.renderer, camera, size);
        after_update(session);
        session.renderer.scene_mut().flush_all_uploads(&session.gpu);
        if session.world.streamer().is_settled() {
            return DeterministicSettle {
                updates: update,
                settled: true,
            };
        }
    }
    let report = session.world.last_report();
    log::warn!(
        "the stream did not report settled within {MAX_SETTLE_UPDATES} deterministic updates \
         ({} resident, {} queued, {} running, {} open and {} preparing families); going on",
        report.resident,
        report.queued,
        report.running,
        report.open_families,
        report.preparing_families
    );
    DeterministicSettle {
        updates: MAX_SETTLE_UPDATES,
        settled: false,
    }
}

/// Replays `name` deterministically up to `time` and renders it (see the module
/// documentation).
///
/// # Errors
/// A [`Failure`] when the start does not settle or a frame cannot be rendered.
pub fn route_shot(
    session: &mut CubeSession,
    name: RouteName,
    time: f64,
    sun: Option<Sun>,
) -> Result<Rendered, Failure> {
    let route = session.world.route(name);
    let (first, steps) = route_steps(time);
    let mut last_t = f64::NEG_INFINITY;
    let mut receipts = 0;
    apply_route_edits(
        &mut session.world,
        &route,
        &mut last_t,
        first,
        &mut receipts,
    );
    let size = session.size();
    let settled = settle_for_shot(session, &route.camera(first))?;
    log::info!(
        "shot: route `{name}` settled at {first:.3} s in {} deterministic updates",
        settled.frames
    );
    let final_camera = route.camera(time);
    let fixed_sun = sun.map(|_| shot_sun(session, &final_camera, sun, SunAt::Clock(time)));
    let mut stats = None;
    for k in 0..=steps {
        let t = time - f64::from(steps - k) / ROUTE_HZ;
        let camera = route.camera(t);
        if k > 0 {
            apply_route_edits(&mut session.world, &route, &mut last_t, t, &mut receipts);
            if k == steps {
                settle_for_shot(session, &camera)?;
            } else {
                session.world.frame(&mut session.renderer, &camera, size);
            }
        }
        if renders_step(k, steps) {
            let frame = session.render(&camera, fixed_sun.unwrap_or(SunAt::Clock(t)))?;
            session
                .renderer
                .wait_for_gpu(&session.gpu)
                .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
            stats = Some(frame);
        } else {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
        }
    }
    let stats = stats.expect("the last step is rendered");
    let image = capture(session)?;
    Ok(Rendered {
        image,
        stats,
        label: format!(
            "cube route `{name}` t = {time} s ({steps} deterministic steps from {first:.3} s, \
             {receipts} edits), {} resident chunks",
            session.world.last_report().resident
        ),
    })
}

/// `cpe shot --scene cube`.
///
/// # Errors
/// Those of [`CubeSession::open`], [`showcase`] and [`route_shot`], and a PNG that cannot be
/// encoded or written.
pub fn run(args: &ShotArgs) -> Result<ShotInfo, Failure> {
    // The showcase leaves Heimat's test landmarks out unless asked for: grey towers in the
    // open sea, a fin and the structure set read as rendering errors in an image (beauty
    // review E3, round 3). Every probe and benchmark keeps them.
    let mut session = CubeSession::open_with(
        &SessionOptions {
            width: args.width,
            height: args.height,
            path: args.path,
            hiz: args.hiz,
            temporal_aa: true,
            generator: args.generator,
            disk: DiskCache::Off,
            view: args.view,
        },
        args.landmarks.unwrap_or(false),
    )?;
    let rendered = match (args.route, args.time) {
        (Some(route), Some(time)) => route_shot(&mut session, route, time, args.sun)?,
        _ => showcase(&mut session, args.camera, args.sun)?,
    };
    let Rendered {
        image,
        stats,
        label,
    } = rendered;
    let png = image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
        .map_err(|reason| Failure::new(format!("cannot encode the shot: {reason}")))?;
    write_file(&args.out, &png)?;
    let visible = match stats.mode {
        DrawMode::A => session.renderer.latest_gpu_counts(),
        DrawMode::B | DrawMode::Direct => stats.visible,
    };
    let gpu_ms = session
        .renderer
        .latest_timings()
        .filter(|timings| timings.frame == stats.frame)
        .map(cp_render::frame_graph::FrameTimings::gpu_total_ms);
    let sun = match args.sun {
        Some(sun) => format!(
            "sun {:.0}/{:.0} deg from the view",
            sun.elevation_deg, sun.azimuth_deg
        ),
        None => "the shot's sun".to_owned(),
    };
    let info = ShotInfo {
        path: args.out.clone(),
        size: (image.width, image.height),
        view: format!("{label}, {sun}, view {}", args.view.id()),
        mode: stats.mode,
        visible,
        chunks: stats.chunks,
        gpu_ms,
        metrics: ImageMetrics::measure(image.width, image.height, &image.pixels),
    };
    session.close()?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_jobs::{JobClass, Priority};
    use cp_render::debug_view::DebugView;
    use std::time::Duration;

    #[test]
    fn showcase_17_settles_at_the_same_update_with_delayed_workers() {
        let options = SessionOptions {
            width: 320,
            height: 180,
            path: None,
            hiz: None,
            temporal_aa: true,
            generator: None,
            disk: DiskCache::Off,
            view: DebugView::Off,
        };
        let mut baseline = None;
        for delay_workers in [false, true] {
            let mut session = match CubeSession::open_with(&options, false) {
                Ok(session) => session,
                Err(error)
                    if error.message().contains("no GPU adapter found")
                        || error.message().contains("none of the requested backends") =>
                {
                    log::warn!("skipping showcase 17: {error}");
                    return;
                }
                Err(error) => panic!("cannot open showcase 17: {error}"),
            };
            if delay_workers {
                for _ in 0..session.engine.jobs.threads() {
                    session.engine.jobs.spawn_detached(
                        Priority::new(JobClass::Interactive, 0),
                        |_| {
                            std::thread::sleep(Duration::from_millis(100));
                        },
                    );
                }
            }
            let shot = showcase(&mut session, 17, None).expect("camera 17 settles and renders");
            let last = session.world.last_report();
            assert!(last.settled && last.resident > 0);
            let state = (session.world.frame_index(), last.resident);
            if let Some((first_state, first_pixels)) = baseline.take() {
                assert_eq!(state, first_state, "timing changed the settled stream");
                assert!(
                    shot.image.pixels == first_pixels,
                    "timing changed the image"
                );
            } else {
                baseline = Some((state, shot.image.pixels));
            }
            session.close().expect("the session closes");
        }
    }

    #[test]
    fn route_shots_replay_eight_seconds_and_render_the_last_25_steps_at_30_fps() {
        let (first, steps) = route_steps(42.0);
        assert!((first - 34.0).abs() < 1e-9);
        assert_eq!(steps, 480);
        let rendered: Vec<u32> = (0..=steps).filter(|&k| renders_step(k, steps)).collect();
        assert_eq!(rendered.len(), FLIGHT_HISTORY_FRAMES + 1);
        assert_eq!(rendered[0], 480 - 48);
        assert!(rendered.windows(2).all(|pair| pair[1] - pair[0] == 2));
        assert_eq!(*rendered.last().expect("a step"), 480);
        // The partner of a motion pair: the same steps, 1/30 s later.
        let (first, steps) = route_steps(42.0 + 1.0 / 30.0);
        assert_eq!(steps, 480);
        assert!((first - (34.0 + 1.0 / 30.0)).abs() < 1e-9);
        // Early times start at 0 and render what there is.
        let (first, steps) = route_steps(0.5);
        assert_eq!((first, steps), (0.0, 30));
        let early: Vec<u32> = (0..=steps).filter(|&k| renders_step(k, steps)).collect();
        assert_eq!(early.len(), 16);
        assert_eq!(early[0], 0);
        assert_eq!(route_steps(0.0), (0.0, 0));
        assert!(renders_step(0, 0));
    }
}
