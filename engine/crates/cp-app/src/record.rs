//! `cpe record`: a stretch of a route of the cube scene as a numbered JPEG sequence
//! (`frame_00001.jpg`, `frame_00002.jpg`, …) with [`MANIFEST`] beside it, for a video editor.
//!
//! The route is replayed deterministically, as a route shot replays it ([`crate::shot::replay`],
//! docs/STREAMING.md §8.6): the scripted edits up to `--from − 8 s` are applied, the stream
//! settles there in Deterministic mode, then the route runs at 60 Hz stream steps. The
//! [`FLIGHT_HISTORY_FRAMES`] frames before `--from` are rendered for the history of temporal
//! anti-aliasing, at the recording's frame rate; from `--from` on every frame is rendered, read
//! back and written, up to `--to` (at most the route's end). The frame rate divides 60, so that
//! every frame is a stream step; the steps between two frames flush the scene's uploads within
//! its budget, as the route shot does.
//!
//! One process records the stretch frame after frame, so a minute of route time takes minutes,
//! not a settle per frame. What the stream does is a function of content, generators, route and
//! frame index (I12): the same arguments write the same files, and at 30 fps from `t ≥ 8 s` the
//! first frame is the image of `cpe shot --scene cube --route r --time t`. For `--from` below
//! 8 s the replay starts before the route does, standing at its first camera, so that the first
//! frame has a settled history too.
//!
//! The frames are encoded ([`crate::jpeg`], quality [`QUALITY`], chroma 4:2:0) and written on
//! [`ENCODERS`] threads while the next ones render. A directory that already holds frames is
//! refused, so that a sequence never mixes two recordings.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cp_render::debug_view::DebugView;
use cp_render::headless::RgbaImage;

use crate::bench::stream::{CubeSession, DiskCache, SessionOptions, apply_route_edits};
use crate::cli::RecordArgs;
use crate::jpeg;
use crate::json::Json;
use crate::scene::cube::{CubeCamera, ROUTE_HZ, Route, RouteName, RouteSegment, SunAt};
use crate::shot::FLIGHT_HISTORY_FRAMES;
use crate::shot::replay::{DeterministicSettle, REPLAY_S, settle_deterministically};
use crate::{Failure, write_file};

/// JPEG quality of the frames, on the scale of the IJG library: high enough that the video
/// editor's own compression decides what the video looks like. At 1080p a frame of sea and
/// sky takes about 250 kB, one of the `chunk_bounds` view's line mesh well over 1 MB.
pub const QUALITY: u8 = 95;
/// Threads that encode and write frames while the next ones render.
pub const ENCODERS: usize = 3;
/// Frames that may wait for each encoder before the replay waits for it (8 MB each at 1080p).
const QUEUE: usize = 2;
/// Most frames of one recording: the file names have five digits.
pub const MAX_RECORD_FRAMES: u32 = 99_999;
/// The file beside the frames that says what they show.
pub const MANIFEST: &str = "record.json";
/// Stream steps per second of route time.
pub const STEP_HZ: u32 = ROUTE_HZ as u32;
/// How often the progress of a recording is logged.
const PROGRESS_EVERY: Duration = Duration::from_secs(15);

/// The frame rates a recording can have: the divisors of [`STEP_HZ`], ascending.
pub fn frame_rates() -> impl Iterator<Item = u32> {
    (1..=STEP_HZ).filter(|fps| STEP_HZ.is_multiple_of(*fps))
}

/// The file name of frame `n` (counted from 1): `frame_00001.jpg`.
#[must_use]
pub fn frame_name(n: u32) -> String {
    format!("frame_{n:05}.jpg")
}

/// Whether `name` is the name of a frame: `frame_`, digits, `.jpg`.
fn is_frame_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("frame_"))
        .and_then(|rest| rest.strip_suffix(".jpg"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Frames of a recording from `from` to `to` (s) at `fps`: the times `from + k / fps` before
/// `to`. A time within a millionth of a frame of `to` counts as `to`, so that 12 s to 12.1 s at
/// 30 fps are three frames whatever the binary fractions make of them.
#[must_use]
pub fn frame_count(from: f64, to: f64, fps: u32) -> u32 {
    // A float-to-integer cast saturates: below 0 (and NaN) it is 0.
    ((to - from) * f64::from(fps) - 1e-6).ceil() as u32
}

/// The stream steps of a recording and what each of them does. Step `j` is at route time
/// `from + j / 60 s`; steps before 0 replay the [`REPLAY_S`] before the first frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Route time of the first frame (s).
    pub from: f64,
    /// Frames per second of route time; divides [`STEP_HZ`].
    pub fps: u32,
    /// Frames to write, at least 1.
    pub frames: u32,
}

/// What one stream step of a recording does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Only the stream runs; the scene's uploads are flushed within their budget.
    Stream,
    /// The frame is rendered for the history of temporal anti-aliasing, not written.
    History,
    /// The frame is rendered, read back and written as frame `n` (counted from 1).
    Save(u32),
}

impl Plan {
    /// The plan of a recording from `from` to `to` (s, `to` excluded) at `fps`.
    #[must_use]
    pub fn new(from: f64, to: f64, fps: u32) -> Self {
        Self {
            from,
            fps,
            frames: frame_count(from, to, fps),
        }
    }

    /// Stream steps from one frame to the next.
    #[must_use]
    pub fn steps_per_frame(&self) -> i64 {
        i64::from(STEP_HZ / self.fps)
    }

    /// The first step, where the stream settles: [`REPLAY_S`] before the first frame.
    #[must_use]
    pub fn first_step(&self) -> i64 {
        -((REPLAY_S * ROUTE_HZ).round() as i64)
    }

    /// The step of the last frame.
    #[must_use]
    pub fn last_step(&self) -> i64 {
        i64::from(self.frames.saturating_sub(1)) * self.steps_per_frame()
    }

    /// Route time of step `step` (s); negative before the route's start.
    #[must_use]
    pub fn time(&self, step: i64) -> f64 {
        self.from + step as f64 / ROUTE_HZ
    }

    /// What step `step` does: every frame's step from 0 on is written, the
    /// [`FLIGHT_HISTORY_FRAMES`] frames' steps before 0 are rendered, the others only stream.
    #[must_use]
    pub fn step(&self, step: i64) -> Step {
        let per_frame = self.steps_per_frame();
        if step.rem_euclid(per_frame) != 0 {
            Step::Stream
        } else if step >= 0 {
            Step::Save(u32::try_from(step / per_frame + 1).unwrap_or(u32::MAX))
        } else if -step <= FLIGHT_HISTORY_FRAMES as i64 * per_frame {
            Step::History
        } else {
            Step::Stream
        }
    }
}

/// What a recording wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordInfo {
    /// The directory of the frames.
    pub dir: PathBuf,
    /// The route.
    pub route: RouteName,
    /// The debug view.
    pub view: DebugView,
    /// Frames per second of route time.
    pub fps: u32,
    /// Route time of the first frame (s).
    pub from: f64,
    /// Route time where the recording ends, one frame after the last (s).
    pub to: f64,
    /// Frames written.
    pub frames: u32,
    /// Size of a frame in pixels.
    pub size: (u32, u32),
    /// Bytes of all frames.
    pub bytes: u64,
    /// The parts of the route the frames show.
    pub segments: Vec<RouteSegment>,
    /// Wall time of the whole command (s).
    pub seconds: f64,
}

impl fmt::Display for RecordInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let parts: Vec<&str> = self.segments.iter().map(|segment| segment.name).collect();
        let frames = f64::from(self.frames.max(1));
        write!(
            f,
            "wrote {} frames ({} to {}) to {}: route `{}` from {:.3} s to {:.3} s ({}), {} fps, \
             {} x {} px, view {}, {:.1} MB ({:.0} kB per frame), {:.1} min ({:.1} frames/s)",
            self.frames,
            frame_name(1),
            frame_name(self.frames),
            self.dir.display(),
            self.route,
            self.from,
            self.to,
            parts.join(", "),
            self.fps,
            self.size.0,
            self.size.1,
            self.view.id(),
            self.bytes as f64 / 1.0e6,
            self.bytes as f64 / 1.0e3 / frames,
            self.seconds / 60.0,
            frames / self.seconds.max(1e-9)
        )
    }
}

/// `cpe record`.
///
/// # Errors
/// A [`Failure`] for a directory that holds frames already or cannot be made, a `--from` at or
/// after the route's end, a GPU problem, and a frame that cannot be encoded or written.
pub fn run(args: &RecordArgs) -> Result<RecordInfo, Failure> {
    let started = Instant::now();
    prepare(&args.out)?;
    // Without Heimat's test landmarks, as the showcase and the route shots: grey towers in the
    // open sea read as rendering errors in an image (beauty review E3, round 3).
    let mut session = CubeSession::open_with(
        &SessionOptions {
            width: args.width,
            height: args.height,
            path: None,
            hiz: None,
            temporal_aa: true,
            generator: None,
            disk: DiskCache::Off,
            view: args.view,
        },
        false,
    )?;
    let route = session.world.route(args.route);
    let duration = route.duration();
    let plan = Plan::new(args.from, args.to.min(duration), args.fps);
    if plan.frames == 0 {
        return Err(Failure::new(format!(
            "`{}` ends at {duration:.3} s: from {} s there is nothing to record",
            args.route, args.from
        )));
    }
    if plan.frames > MAX_RECORD_FRAMES {
        return Err(Failure::new(format!(
            "{} frames are more than one recording holds ({MAX_RECORD_FRAMES}, five-digit file \
             names): record a shorter stretch",
            plan.frames
        )));
    }
    if args.to > duration {
        log::info!(
            "record: `{}` ends at {duration:.3} s, the recording stops there",
            args.route
        );
    }
    let (settled, written) = record_frames(&mut session, &route, &plan, &args.out)?;
    if written.frames != plan.frames {
        return Err(Failure::new(format!(
            "{} of {} frames were written",
            written.frames, plan.frames
        )));
    }
    let to = plan.from + f64::from(plan.frames) / f64::from(plan.fps);
    let info = RecordInfo {
        dir: args.out.clone(),
        route: args.route,
        view: args.view,
        fps: plan.fps,
        from: plan.from,
        to,
        frames: plan.frames,
        size: session.size(),
        bytes: written.bytes,
        segments: route
            .segments()
            .iter()
            .filter(|segment| segment.start < to && segment.end > plan.from)
            .cloned()
            .collect(),
        seconds: started.elapsed().as_secs_f64(),
    };
    let manifest = manifest(&info, &session, settled, &plan, duration);
    write_file(&args.out.join(MANIFEST), manifest.render().as_bytes())?;
    session.close()?;
    Ok(info)
}

/// Creates `dir` and refuses it when it holds frames already.
fn prepare(dir: &Path) -> Result<(), Failure> {
    std::fs::create_dir_all(dir).map_err(|error| {
        Failure::new(format!(
            "cannot create the directory {}: {error}",
            dir.display()
        ))
    })?;
    let unreadable =
        |error: std::io::Error| Failure::new(format!("cannot read {}: {error}", dir.display()));
    let mut frames = 0_usize;
    for entry in std::fs::read_dir(dir).map_err(unreadable)? {
        if is_frame_name(&entry.map_err(unreadable)?.file_name()) {
            frames += 1;
        }
    }
    if frames > 0 {
        return Err(Failure::new(format!(
            "{} already holds {frames} frames of a recording: record into a new directory, or \
             delete them first",
            dir.display()
        )));
    }
    Ok(())
}

/// What encoders wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Written {
    frames: u32,
    bytes: u64,
}

/// A frame on its way to an encoder.
struct Frame {
    number: u32,
    image: RgbaImage,
}

/// Replays the route on this thread while [`ENCODERS`] threads encode and write the frames.
fn record_frames(
    session: &mut CubeSession,
    route: &Route,
    plan: &Plan,
    dir: &Path,
) -> Result<(DeterministicSettle, Written), Failure> {
    std::thread::scope(|scope| {
        let mut queues = Vec::with_capacity(ENCODERS);
        let mut encoders = Vec::with_capacity(ENCODERS);
        for _ in 0..ENCODERS {
            let (queue, frames) = mpsc::sync_channel::<Frame>(QUEUE);
            queues.push(queue);
            encoders.push(scope.spawn(move || encode_frames(dir, &frames)));
        }
        let replayed = replay(session, route, plan, &queues);
        // Closed queues let the encoders finish the frames they hold and return.
        drop(queues);
        let mut written = Written::default();
        let mut failure = None;
        for encoder in encoders {
            match encoder.join() {
                Ok(Ok(part)) => {
                    written.frames += part.frames;
                    written.bytes += part.bytes;
                }
                Ok(Err(error)) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
                Err(_) => {
                    if failure.is_none() {
                        failure = Some(Failure::new("a JPEG encoder panicked"));
                    }
                }
            }
        }
        let settled = replayed?;
        match failure {
            Some(error) => Err(error),
            None => Ok((settled, written)),
        }
    })
}

/// Settles and replays the route as `plan` says and hands every frame to write to `queues`,
/// frame `n` to queue `(n − 1) % len`. Stops early when an encoder has stopped; its error is
/// reported when it is joined.
fn replay(
    session: &mut CubeSession,
    route: &Route,
    plan: &Plan,
    queues: &[mpsc::SyncSender<Frame>],
) -> Result<DeterministicSettle, Failure> {
    let first = plan.first_step();
    let start = plan.time(first);
    let mut last_t = f64::NEG_INFINITY;
    let mut receipts = 0;
    apply_route_edits(&mut session.world, route, &mut last_t, start, &mut receipts);
    let settled = settle_deterministically(session, &route.camera(start.max(0.0)));
    log::info!(
        "record: `{}` settled at {start:.3} s in {} deterministic updates{}; {} frames from \
         {:.3} s at {} fps",
        route.name(),
        settled.updates,
        if settled.settled {
            ""
        } else {
            " (not settled)"
        },
        plan.frames,
        plan.from,
        plan.fps
    );
    let size = session.size();
    let mut progress = Progress::new(plan.frames);
    for step in first..=plan.last_step() {
        let t = plan.time(step);
        // Before the route's start the camera stands at its first one, in its first sun.
        let route_t = t.max(0.0);
        let camera = route.camera(route_t);
        if step > first {
            apply_route_edits(&mut session.world, route, &mut last_t, t, &mut receipts);
            session.world.frame(&mut session.renderer, &camera, size);
        }
        match plan.step(step) {
            Step::Stream => {
                session.renderer.scene_mut().flush_uploads(&session.gpu);
            }
            Step::History => render(session, &camera, route_t)?,
            Step::Save(n) => {
                render(session, &camera, route_t)?;
                let image = session
                    .target
                    .capture_image(&session.gpu)
                    .map_err(|error| {
                        Failure::new(format!("cannot read frame {n} back: {error}"))
                    })?;
                let queue = &queues[(n as usize - 1) % queues.len()];
                if queue.send(Frame { number: n, image }).is_err() {
                    break;
                }
                progress.saved(n, t);
            }
        }
    }
    Ok(settled)
}

/// Renders `camera` at route time `t` (the home system's sun at that time) and waits for it.
fn render(session: &mut CubeSession, camera: &CubeCamera, t: f64) -> Result<(), Failure> {
    session.render(camera, SunAt::Clock(t))?;
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("rendering failed: {error}")))
}

/// Encodes the frames of `frames` and writes them into `dir` until the queue is closed.
fn encode_frames(dir: &Path, frames: &mpsc::Receiver<Frame>) -> Result<Written, Failure> {
    let mut written = Written::default();
    for Frame { number, image } in frames {
        let file = jpeg::encode_rgba(image.width, image.height, &image.pixels, QUALITY)
            .map_err(|reason| Failure::new(format!("cannot encode frame {number}: {reason}")))?;
        let path = dir.join(frame_name(number));
        std::fs::write(&path, &file)
            .map_err(|error| Failure::new(format!("cannot write {}: {error}", path.display())))?;
        written.frames += 1;
        written.bytes += file.len() as u64;
    }
    Ok(written)
}

/// Logs how far a recording has come: after the first frame, every [`PROGRESS_EVERY`] and
/// after the last.
struct Progress {
    total: u32,
    started: Option<Instant>,
    logged: Option<Instant>,
}

impl Progress {
    fn new(total: u32) -> Self {
        Self {
            total,
            started: None,
            logged: None,
        }
    }

    /// Frame `n` at route time `t` is on its way to an encoder.
    fn saved(&mut self, n: u32, t: f64) {
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let due = self
            .logged
            .is_none_or(|logged| now.duration_since(logged) >= PROGRESS_EVERY);
        if !(due || n == self.total) {
            return;
        }
        self.logged = Some(now);
        let seconds = now.duration_since(started).as_secs_f64();
        if n == 1 || seconds <= 0.0 {
            log::info!("record: frame 1 of {} (route time {t:.2} s)", self.total);
            return;
        }
        let rate = f64::from(n - 1) / seconds;
        log::info!(
            "record: frame {n} of {} (route time {t:.2} s), {rate:.1} frames/s, about {:.0} s \
             left",
            self.total,
            f64::from(self.total - n) / rate
        );
    }
}

/// The contents of [`MANIFEST`].
fn manifest(
    info: &RecordInfo,
    session: &CubeSession,
    settled: DeterministicSettle,
    plan: &Plan,
    duration: f64,
) -> Json {
    let segments: Vec<Json> = info
        .segments
        .iter()
        .map(|segment| {
            Json::object()
                .with("name", segment.name)
                .with("start_s", segment.start)
                .with("end_s", segment.end)
        })
        .collect();
    Json::object()
        .with("tool", "cpe record")
        .with("scene", "cube")
        .with("route", info.route.id())
        .with("route_duration_s", duration)
        .with("view", info.view.id())
        .with("fps", info.fps)
        .with("from_s", info.from)
        .with("to_s", info.to)
        .with("frames", info.frames)
        .with("first", frame_name(1))
        .with("last", frame_name(info.frames))
        .with("pattern", "frame_%05d.jpg")
        .with(
            "resolution",
            vec![Json::from(info.size.0), Json::from(info.size.1)],
        )
        .with(
            "jpeg",
            Json::object()
                .with("quality", QUALITY)
                .with("chroma", jpeg::CHROMA)
                .with("bytes", info.bytes),
        )
        .with("segments", segments)
        .with(
            "replay",
            Json::object()
                .with("settled_at_s", plan.time(plan.first_step()))
                .with("deterministic_updates", settled.updates)
                .with("settled", settled.settled)
                .with("history_frames", FLIGHT_HISTORY_FRAMES)
                .with("landmarks", false),
        )
        .with(
            "build",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        )
        .with("adapter", crate::bench::adapter_json(&session.gpu))
        .with("draw_path", session.renderer.draw_mode().id())
        .with("wall_seconds", info.seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rates_divide_the_step_rate() {
        let rates: Vec<u32> = frame_rates().collect();
        assert_eq!(rates, [1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30, 60]);
    }

    #[test]
    fn frames_are_the_times_before_the_end() {
        assert_eq!(frame_count(12.0, 12.1, 30), 3);
        assert_eq!(frame_count(0.0, 40.0, 30), 1200);
        assert_eq!(frame_count(0.0, 40.01, 30), 1201);
        assert_eq!(frame_count(130.8, 190.8, 30), 1800);
        assert_eq!(frame_count(0.0, 160.754_981_797, 30), 4823);
        assert_eq!(frame_count(5.0, 5.0, 30), 0);
        assert_eq!(frame_count(6.0, 5.0, 30), 0);
        assert_eq!(frame_count(0.0, 1.0, 60), 60);
    }

    #[test]
    fn a_plan_settles_eight_seconds_early_and_renders_the_history_at_its_frame_rate() {
        let plan = Plan::new(12.0, 12.1, 30);
        assert_eq!(plan.frames, 3);
        assert_eq!(plan.first_step(), -480);
        assert!((plan.time(plan.first_step()) - 4.0).abs() < 1e-12);
        assert_eq!(plan.last_step(), 4);
        let steps: Vec<(i64, Step)> = (plan.first_step()..=plan.last_step())
            .map(|step| (step, plan.step(step)))
            .filter(|(_, what)| *what != Step::Stream)
            .collect();
        // The 24 frames of 0.8 s before the first one, every second step, as a route shot.
        let history: Vec<i64> = steps
            .iter()
            .filter(|(_, what)| *what == Step::History)
            .map(|(step, _)| *step)
            .collect();
        assert_eq!(history.len(), FLIGHT_HISTORY_FRAMES);
        assert_eq!(history.first(), Some(&-48));
        assert_eq!(history.last(), Some(&-2));
        assert!(history.windows(2).all(|pair| pair[1] - pair[0] == 2));
        let saved: Vec<(i64, Step)> = steps
            .into_iter()
            .filter(|(_, what)| matches!(what, Step::Save(_)))
            .collect();
        assert_eq!(
            saved,
            [(0, Step::Save(1)), (2, Step::Save(2)), (4, Step::Save(3))]
        );
        assert!((plan.time(4) - (12.0 + 1.0 / 15.0)).abs() < 1e-12);
        // The step times are those of a route shot at the first frame's time, bit for bit.
        let (shot_first, shot_steps) = crate::shot::replay::route_steps(12.0);
        assert_eq!(shot_first, plan.time(plan.first_step()));
        assert_eq!(i64::from(shot_steps), -plan.first_step());
        for k in 0..=shot_steps {
            let shot_t = 12.0 - f64::from(shot_steps - k) / ROUTE_HZ;
            let step = i64::from(k) + plan.first_step();
            assert_eq!(shot_t, plan.time(step), "step {step}");
            let shot_renders = crate::shot::replay::renders_step(k, shot_steps);
            assert_eq!(shot_renders, plan.step(step) != Step::Stream, "step {step}");
        }
    }

    #[test]
    fn at_60_fps_every_step_is_a_frame_and_at_1_fps_the_history_starts_at_the_settle() {
        let plan = Plan::new(0.0, 2.0, 60);
        assert_eq!(plan.frames, 120);
        assert_eq!(plan.step(-25), Step::Stream);
        assert_eq!(plan.step(-24), Step::History);
        assert_eq!(plan.step(-1), Step::History);
        assert_eq!(plan.step(0), Step::Save(1));
        assert_eq!(plan.step(119), Step::Save(120));
        assert_eq!(plan.last_step(), 119);
        // Times before the route's start: the camera stands at its first one.
        assert!(plan.time(plan.first_step()) < 0.0);
        let slow = Plan::new(0.0, 3.0, 1);
        assert_eq!(slow.frames, 3);
        assert_eq!(slow.step(-480), Step::History);
        assert_eq!(slow.step(-479), Step::Stream);
        assert_eq!(slow.step(60), Step::Save(2));
        assert_eq!(slow.last_step(), 120);
    }

    #[test]
    fn frames_have_five_digit_names() {
        assert_eq!(frame_name(1), "frame_00001.jpg");
        assert_eq!(frame_name(MAX_RECORD_FRAMES), "frame_99999.jpg");
        assert!(is_frame_name(OsStr::new("frame_00042.jpg")));
        assert!(!is_frame_name(OsStr::new("frame_.jpg")));
        assert!(!is_frame_name(OsStr::new("frame_0001.png")));
        assert!(!is_frame_name(OsStr::new(MANIFEST)));
        assert!(!is_frame_name(OsStr::new("frame_00a01.jpg")));
    }
}
