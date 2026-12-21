//! The streaming benchmarks of the cube scene (docs/STREAMING.md §8.5) and the session the cube
//! tools share.
//!
//! - [`CubeSession`]: the engine, a headless GPU, a renderer, a target and Heimat
//!   ([`CubeWorld`]) with its disk mesh cache ([`CacheDir`]: a fresh directory under the
//!   system's temporary directory, deleted at exit, unless `--warm-cache <dir>` names one).
//! - [`route_bench`] (`--route`): settles at the route's start, renders 60 warm-up frames, then
//!   flies the route in **paced real time**: frame `n` starts at `t0 + n · 16.667 ms` with the
//!   camera at route time `n / 60 s`; at most two frames are in flight and nothing waits for the
//!   GPU per frame; `frame_ms = max(CPU wall time, GPU total of the same frame index)`. cp-render
//!   keeps only the newest frame's timestamps, so a frame whose timings were overtaken before they
//!   were collected takes the CPU-observed upper bound of its GPU time instead ([`InFlight`]),
//!   never its CPU time alone; [`TAIL_FRAMES`] unmeasured frames after the route let the last
//!   measured frames' timings arrive.
//! - [`check_replay`] (`--check`): the same route replayed untimed in Deterministic mode, which
//!   validates the stream's invariants every frame (cp-stream does it itself in that mode and
//!   compares the incremental walk with a full walk every 64th frame); every 30th frame the
//!   full-resolution depth is read back and background pixels that the image border cannot
//!   reach through background pixels are counted as holes.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cp_content::BlockTables;
use cp_core::coords::LodKey;
use cp_core::ids::BlockStateId;
use cp_mesh::{ChunkMesh, Layer, MeshInput, Mesher};
use cp_render::debug_view::DebugView;
use cp_render::gpu::GpuContext;
use cp_render::headless::HeadlessTarget;
use cp_render::settings::RenderSettings;
use cp_render::voxel::{DrawMode, FrameInput, FrameStats, VoxelRenderer, VoxelRendererConfig};
use cp_render::wgpu;
use cp_stream::{DiskCacheConfig, FadeCmd, FrameReport, StreamConfig, StreamMode};
use cp_voxel::{FamilyScratch, PADDED_VOLUME};

use crate::assets::{Assets, mesh_tables};
use crate::bench::schema2::{
    self, FrameSample, GenerationSample, GpuFrame, LEVELS, RouteRun, SettleSummary, TIMELINE_STEP_S,
};
use crate::bench::{BenchInfo, REPORT_SCHEMA, adapter_json};
use crate::cli::{BenchArgs, CubeBench};
use crate::content_check::{Reader, pack_for};
use crate::json::Json;
use crate::scene::cube::{
    CubeCamera, CubeOptions, CubeWorld, ROUTE_HZ, Route, RouteName, SettleReport, SunAt, light,
};
use crate::scene::generators::CubeGenerator;
use crate::scene::stream_glue::upload_ranges;
use crate::shot::SHOT_FORMAT;
use crate::stage::{Engine, make_legacy_renderer, open_headless, renderer_config};
use crate::{Failure, write_file};

/// The frame period of the paced benchmarks: 60 Hz.
pub const FRAME_PERIOD: Duration = Duration::from_nanos(16_666_667);
/// Frames rendered after Settle before the measured ones (§8.5).
pub const WARM_UP_FRAMES: u32 = 60;
/// Frames the CPU may have submitted and the GPU not finished (§8.5).
pub const MAX_IN_FLIGHT: usize = 2;
/// Unmeasured frames a route bench renders after its last measured one, paced like the others,
/// so that the GPU timings of the last measured frames arrive through the renderer's regular
/// collection (which keeps only the newest frame's when two arrive at once, as they do in the
/// final wait for the GPU).
pub const TAIL_FRAMES: u32 = 3;
/// Step of the GPU polls while a paced frame waits for its start: they run the GPU's work-done
/// callbacks, so that [`InFlight`] stamps finished frames at most this late.
pub const POLL_STEP: Duration = Duration::from_micros(500);
/// The last part of a wait that spins instead of sleeping (sleeps are coarse on some systems).
const SPIN: Duration = Duration::from_millis(2);
/// Every this many frames the check replay reads the depth back (§8.5).
pub const CHECK_DEPTH_EVERY: u32 = 30;
/// Longest settle before a measurement.
pub const SETTLE_TIMEOUT: Duration = Duration::from_secs(900);
/// Chunks of the generation sample after a route.
pub const GENERATION_CHUNKS: usize = 48;
/// Families of the generation sample after a route.
pub const GENERATION_FAMILIES: usize = 12;

/// Where a session keeps its disk mesh cache (STREAMING.md §7.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskCache {
    /// No disk cache (`--throughput`, the probes and shots).
    Off,
    /// A fresh directory under the system's temporary directory, deleted at exit.
    Fresh,
    /// This directory, kept (`--warm-cache <dir>`).
    Keep(PathBuf),
}

/// The disk mesh cache's directory of a session; a temporary one is deleted when dropped.
#[derive(Debug)]
pub struct CacheDir {
    /// The directory.
    pub path: PathBuf,
    temporary: bool,
}

impl CacheDir {
    /// A new empty directory under the system's temporary directory.
    ///
    /// # Errors
    /// A [`Failure`] when it cannot be created.
    pub fn fresh() -> Result<Self, Failure> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let path =
            std::env::temp_dir().join(format!("cpe-mesh-cache-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&path)
            .map_err(|error| Failure::new(format!("cannot create {}: {error}", path.display())))?;
        Ok(Self {
            path,
            temporary: true,
        })
    }

    /// `path`, kept after the run.
    #[must_use]
    pub fn keep(path: PathBuf) -> Self {
        Self {
            path,
            temporary: false,
        }
    }

    /// How the reports name it: `off`, `fresh <dir>` or `warm <dir>`.
    #[must_use]
    pub fn describe(cache: Option<&Self>) -> String {
        match cache {
            None => "off".to_owned(),
            Some(cache) if cache.temporary => format!("fresh {}", cache.path.display()),
            Some(cache) => format!("warm {}", cache.path.display()),
        }
    }
}

impl Drop for CacheDir {
    fn drop(&mut self) {
        if self.temporary
            && let Err(error) = std::fs::remove_dir_all(&self.path)
        {
            log::warn!(
                "cannot delete the temporary mesh cache {}: {error}",
                self.path.display()
            );
        }
    }
}

/// Draw items below which the route benchmarks pause two-phase Hi-Z culling
/// (`VoxelRenderer::set_hiz_min_items`). On `flight` the scene has 520 to 680 chunks (about two draw items each) above 6 km
/// and at most 173 of them in the frustum; the pyramid and the second culling pass then cost
/// more GPU time than the whole G-buffer.
pub const HIZ_MIN_ITEMS: u32 = 2048;

/// How a [`CubeSession`] is set up.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionOptions {
    /// Target width in pixels.
    pub width: u32,
    /// Target height in pixels.
    pub height: u32,
    /// Draw path, if not the device's default.
    pub path: Option<DrawMode>,
    /// Hi-Z on or off, if not the renderer's default.
    pub hiz: Option<bool>,
    /// Temporal anti-aliasing (the probes and the image comparisons run without).
    pub temporal_aa: bool,
    /// The generator instead of Heimat's.
    pub generator: Option<CubeGenerator>,
    /// The disk mesh cache.
    pub disk: DiskCache,
    /// The debug view.
    pub view: DebugView,
}

impl SessionOptions {
    /// The options of a cube benchmark of `args`.
    #[must_use]
    pub fn bench(args: &BenchArgs, cube: &CubeBench, disk: DiskCache) -> Self {
        Self {
            width: args.width,
            height: args.height,
            path: args.path,
            hiz: args.hiz,
            temporal_aa: true,
            generator: cube.generator,
            disk,
            view: DebugView::Off,
        }
    }
}

/// The disk cache of a benchmark: `--warm-cache <dir>` or a fresh one (§7.9).
#[must_use]
pub fn bench_disk(cube: &CubeBench) -> DiskCache {
    cube.warm_cache
        .clone()
        .map_or(DiskCache::Fresh, DiskCache::Keep)
}

/// Everything a cube tool runs on. Fields drop in order: the world (and its streamer's jobs)
/// before the renderer, the job system and the cache directory.
pub struct CubeSession {
    /// Heimat, streamed.
    pub world: CubeWorld,
    /// The renderer.
    pub renderer: VoxelRenderer,
    /// The headless target.
    pub target: HeadlessTarget,
    /// The GPU.
    pub gpu: GpuContext,
    /// Content and the job system.
    pub engine: Engine,
    /// The disk mesh cache's directory, if any.
    pub cache: Option<CacheDir>,
}

impl std::fmt::Debug for CubeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CubeSession")
            .field("world", &self.world)
            .field("size", &self.target.size())
            .field("cache", &self.cache)
            .finish_non_exhaustive()
    }
}

impl CubeSession {
    /// Opens the GPU, the renderer and Heimat; the stream starts in Settle mode. Nothing is
    /// generated yet.
    ///
    /// # Errors
    /// A [`Failure`] when the GPU, the renderer, the target or the world cannot be made.
    pub fn open(options: &SessionOptions) -> Result<Self, Failure> {
        Self::open_with(options, true)
    }

    /// [`Self::open`] with Heimat's landmarks switched (`CubeOptions::landmarks`): the
    /// showcase shots leave them out.
    ///
    /// # Errors
    /// Those of [`Self::open`].
    pub fn open_with(options: &SessionOptions, landmarks: bool) -> Result<Self, Failure> {
        Self::open_configured(options, landmarks, |_| {})
    }

    /// [`Self::open_with`] whose streamer settings `configure` changes before the streamer is
    /// made (the bias probe lifts the hard caps, `probe::silhouette`); the mode is Settle and
    /// the disk cache that of `options`.
    ///
    /// # Errors
    /// Those of [`Self::open`], and a [`Failure`] when `configure` leaves an invalid
    /// configuration.
    pub fn open_configured(
        options: &SessionOptions,
        landmarks: bool,
        configure: impl FnOnce(&mut StreamConfig),
    ) -> Result<Self, Failure> {
        if options.generator == Some(CubeGenerator::Land) {
            return Self::open_inner(options, landmarks, configure, crate::stage::make_renderer);
        }
        Self::open_inner(options, landmarks, configure, make_legacy_renderer)
    }

    /// The shot entry alone selects the opt-in I14 renderer.
    pub(crate) fn open_shot(options: &SessionOptions, landmarks: bool) -> Result<Self, Failure> {
        if options.generator == Some(CubeGenerator::Land) {
            return Self::open_inner(options, landmarks, |_| {}, crate::stage::make_renderer);
        }
        Self::open_inner(options, landmarks, |_| {}, crate::stage::make_shot_renderer)
    }

    /// LICHT G4 needs VoxelRenderer::new regardless of the opt-in I14 shot
    /// switch. All four sessions use the same fixed measurement settings.
    pub(crate) fn open_e5(
        options: &SessionOptions,
        settings: RenderSettings,
    ) -> Result<Self, Failure> {
        Self::open_inner(
            options,
            true,
            |_| {},
            |gpu, assets, config| {
                let mut renderer = crate::stage::make_renderer(gpu, assets, config)?;
                renderer
                    .configure_e5(gpu, settings, false)
                    .map_err(|error| {
                        Failure::new(format!(
                            "cannot configure the E5 fade probe renderer: {error}"
                        ))
                    })?;
                Ok(renderer)
            },
        )
    }

    fn open_inner(
        options: &SessionOptions,
        landmarks: bool,
        configure: impl FnOnce(&mut StreamConfig),
        create: impl FnOnce(
            &GpuContext,
            &Assets,
            &VoxelRendererConfig,
        ) -> Result<VoxelRenderer, Failure>,
    ) -> Result<Self, Failure> {
        let engine = Engine::load(pack_for(Reader::Scene, None))?;
        let gpu = open_headless()?;
        let mut config = renderer_config(&gpu, SHOT_FORMAT);
        config.temporal_aa = options.temporal_aa;
        let mut renderer = create(&gpu, &engine.assets, &config)?;
        if let Some(mode) = options.path {
            renderer
                .set_draw_mode(mode)
                .map_err(|error| Failure::new(error.to_string()))?;
        }
        if let Some(on) = options.hiz {
            renderer.set_hiz(on);
            renderer.set_hiz_min_items(HIZ_MIN_ITEMS);
        }
        renderer
            .debug_view_mut()
            .select(options.view)
            .map_err(|error| Failure::new(error.to_string()))?;
        let target = HeadlessTarget::new(&gpu, options.width, options.height, SHOT_FORMAT)
            .map_err(|error| Failure::new(format!("cannot create the target: {error}")))?;
        let cache = match &options.disk {
            DiskCache::Off => None,
            DiskCache::Fresh => Some(CacheDir::fresh()?),
            DiskCache::Keep(dir) => Some(CacheDir::keep(dir.clone())),
        };
        let mut stream = StreamConfig {
            mode: StreamMode::Settle,
            disk: cache
                .as_ref()
                .map(|cache| DiskCacheConfig::new(cache.path.clone())),
            ..StreamConfig::default()
        };
        configure(&mut stream);
        stream
            .validate()
            .map_err(|error| Failure::new(format!("the streamer settings: {error}")))?;
        let world = CubeWorld::load(
            &mut renderer,
            &gpu,
            &engine,
            &CubeOptions {
                generator: options.generator,
                landmarks,
                stream,
            },
        )?;
        Ok(Self {
            world,
            renderer,
            target,
            gpu,
            engine,
            cache,
        })
    }

    /// The target's size in pixels.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        self.target.size()
    }

    /// Settles the stream at `camera` (Settle mode until the wanted cut is drawn).
    ///
    /// # Errors
    /// A [`Failure`] when it does not settle within [`SETTLE_TIMEOUT`].
    pub fn settle(&mut self, camera: &CubeCamera) -> Result<SettleReport, Failure> {
        let size = self.size();
        self.world
            .settle(&mut self.renderer, &self.gpu, camera, size, SETTLE_TIMEOUT)
    }

    /// Runs one stream frame of `camera` and renders it with the sun `sun`.
    ///
    /// # Errors
    /// A [`Failure`] when the frame cannot be rendered.
    pub fn frame(
        &mut self,
        camera: &CubeCamera,
        sun: SunAt,
    ) -> Result<(FrameReport, FrameStats), Failure> {
        let size = self.size();
        let report = self.world.frame(&mut self.renderer, camera, size);
        let stats = self.render(camera, sun)?;
        Ok((report, stats))
    }

    /// Renders `camera` with the sun `sun` (no stream frame).
    ///
    /// # Errors
    /// A [`Failure`] when the frame cannot be rendered.
    pub fn render(&mut self, camera: &CubeCamera, sun: SunAt) -> Result<FrameStats, Failure> {
        let light = self.world.lighting(camera, sun);
        let render_camera = camera.render_camera();
        let input = FrameInput {
            camera: &render_camera,
            lighting: &light.lighting,
            target: self.target.view(),
            target_size: self.target.size(),
            overlay: None,
        };
        self.renderer
            .render(&self.gpu, &input)
            .map_err(|error| Failure::new(format!("rendering failed: {error}")))
    }

    /// Removes the world from the renderer and stops the stream.
    ///
    /// # Errors
    /// A [`Failure`] when the renderer does not know the world's object any more.
    pub fn close(self) -> Result<(), Failure> {
        let Self {
            world,
            mut renderer,
            ..
        } = self;
        world.close(&mut renderer)
    }
}

/// The machine of a report: threads, workers, bulk limit, operating system and, where the
/// system names it, the processor.
#[must_use]
pub fn machine_json(engine: &Engine) -> Json {
    Json::object()
        .with(
            "threads",
            std::thread::available_parallelism().map_or(0, std::num::NonZero::get),
        )
        .with("workers", engine.jobs.threads())
        .with("bulk_limit", engine.jobs.bulk_limit())
        .with("os", std::env::consts::OS)
        .with("arch", std::env::consts::ARCH)
        .with("cpu", std::env::var("PROCESSOR_IDENTIFIER").ok())
}

/// The streamer's settings a report records.
fn config_json(config: &StreamConfig, cache: &str, warm_up: u32) -> Json {
    Json::object()
        .with("tau_px", config.tau_px)
        .with("max_resident", config.max_resident)
        .with("max_in_frustum", config.max_in_frustum)
        .with("fade_ms", config.fade_ms)
        .with("fast_fade_ms", config.fast_fade_ms)
        .with("lookahead_s", config.lookahead_s)
        .with("upload_bytes_per_frame", config.upload_bytes_per_frame)
        .with("warm_up_frames", warm_up)
        .with("frame_hz", 60_u32)
        .with("max_in_flight", MAX_IN_FLIGHT)
        .with("disk_cache", cache)
}

/// The first fields of every report of the cube scene: schema, tool, adapter, machine and the
/// settings of `session`.
#[must_use]
pub fn header(session: &CubeSession, mode: &str, route: Option<RouteName>, method: &str) -> Json {
    let (width, height) = session.size();
    Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("tool", "cpe bench")
        .with("scene", "cube")
        .with("mode", mode)
        .with("route", route.map(RouteName::id))
        .with(
            "build",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        )
        .with("generator", session.world.source().generator().key())
        .with("adapter", adapter_json(&session.gpu))
        .with("machine", machine_json(&session.engine))
        .with("quality_tier", session.gpu.caps.tier.id())
        .with("draw_path", session.renderer.draw_mode().id())
        .with("hiz_enabled", session.renderer.hiz())
        .with("temporal_aa", session.renderer.temporal_aa())
        .with("resolution", vec![Json::from(width), Json::from(height)])
        .with(
            "config",
            config_json(
                session.world.streamer().config(),
                &CacheDir::describe(session.cache.as_ref()),
                WARM_UP_FRAMES,
            ),
        )
        .with("method", method)
}

/// Sleeps until `at`, spinning for the last 2 ms (sleeps are coarse on some systems).
pub fn sleep_until(at: Instant) {
    loop {
        let now = Instant::now();
        if now >= at {
            return;
        }
        let left = at - now;
        if left > SPIN {
            std::thread::sleep(left - SPIN);
        } else {
            std::thread::yield_now();
        }
    }
}

/// Polls the device once without waiting: runs the callbacks of finished work.
fn poll(gpu: &GpuContext) -> Result<(), Failure> {
    gpu.poll(wgpu::PollType::Poll)
        .map(|_| ())
        .map_err(|error| Failure::new(format!("the GPU failed: {error}")))
}

/// The CPU's upper bound of one frame's GPU time (see [`InFlight`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuLatency {
    /// The renderer's index of the frame (`FrameStats::frame`, the index of its timings).
    pub frame: u64,
    /// Time from the frame's submission to the GPU's work-done callback of the frame (ms,
    /// `>= 0`): at least the GPU time of the frame.
    pub ms: f64,
}

/// One submitted frame whose GPU work has not been seen finished.
#[derive(Debug)]
struct Watched {
    frame: u64,
    /// No later than the frame's `queue.submit`: its GPU work cannot start before.
    submitted_by: Instant,
    /// When the GPU's work-done callback of the frame ran.
    done: Arc<OnceLock<Instant>>,
}

/// The frames the GPU has not finished, by their completion flags, and the CPU's upper bound
/// of each finished frame's GPU time.
///
/// A frame counts from a moment no later than its submission (the caller passes the time before
/// `render` plus the renderer's measured scene flush and encoding, which all run before the
/// submission) to the moment its work-done callback ran, in a poll or a submission after the
/// GPU finished it: an interval that contains the frame's whole GPU work (frames share their
/// buffers and targets, so the GPU runs them one after another). The paced benches poll every
/// [`POLL_STEP`] while a frame waits for its start ([`Self::sleep_until`]), so the bound is
/// loose by at most that much, or by the CPU work the frame thread did when the GPU finished
/// (up to the next submission); for a frame whose GPU work queued behind its predecessor it
/// includes that wait.
/// It stands in for a frame's GPU total where cp-render's timestamps did not arrive: the
/// renderer keeps only the newest frame's, so a frame whose timings arrive together with its
/// successor's is lost (STREAMING.md §8.5 asks for the GPU total of every frame).
#[derive(Debug, Default)]
pub struct InFlight {
    frames: VecDeque<Watched>,
    finished: Vec<GpuLatency>,
}

impl InFlight {
    /// Registers the renderer frame `frame` (`FrameStats::frame`), submitted no earlier than
    /// `submitted_by`: the work submitted last.
    pub fn submitted(&mut self, gpu: &GpuContext, frame: u64, submitted_by: Instant) {
        let done = Arc::new(OnceLock::new());
        let stamp = Arc::clone(&done);
        gpu.queue.on_submitted_work_done(move || {
            let _ = stamp.set(Instant::now());
        });
        self.frames.push_back(Watched {
            frame,
            submitted_by,
            done,
        });
    }

    /// Frames submitted and not seen finished.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// True when every submitted frame has been seen finished.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Takes the frames whose work-done callback has run (the GPU finishes them in order).
    pub fn observe(&mut self) {
        while let Some(&done) = self.frames.front().and_then(|watched| watched.done.get()) {
            if let Some(watched) = self.frames.pop_front() {
                self.finished.push(GpuLatency {
                    frame: watched.frame,
                    ms: done
                        .saturating_duration_since(watched.submitted_by)
                        .as_secs_f64()
                        * 1.0e3,
                });
            }
        }
    }

    /// Takes the latencies of the frames seen finished since the last call, in frame order.
    pub fn take_finished(&mut self) -> Vec<GpuLatency> {
        std::mem::take(&mut self.finished)
    }

    /// Waits (polling the device) until fewer than `limit` frames are in flight.
    ///
    /// # Errors
    /// A [`Failure`] when the device is lost.
    pub fn wait_below(&mut self, gpu: &GpuContext, limit: usize) -> Result<(), Failure> {
        self.observe();
        while self.frames.len() >= limit {
            poll(gpu)?;
            self.observe();
            if self.frames.len() >= limit {
                std::thread::sleep(Duration::from_micros(200));
            }
        }
        Ok(())
    }

    /// Waits until `at` like [`sleep_until`], polling the device every [`POLL_STEP`] while
    /// frames are in flight, so that the frames the GPU finishes meanwhile are stamped
    /// promptly.
    ///
    /// # Errors
    /// A [`Failure`] when the device is lost.
    pub fn sleep_until(&mut self, gpu: &GpuContext, at: Instant) -> Result<(), Failure> {
        let mut next_poll = Instant::now();
        loop {
            let now = Instant::now();
            if !self.frames.is_empty() && now >= next_poll {
                poll(gpu)?;
                self.observe();
                next_poll = now + POLL_STEP;
            }
            let now = Instant::now();
            if now >= at {
                return Ok(());
            }
            let left = at - now;
            if left > SPIN {
                let nap = left - SPIN;
                std::thread::sleep(if self.frames.is_empty() {
                    nap
                } else {
                    nap.min(POLL_STEP)
                });
            } else {
                std::thread::yield_now();
            }
        }
    }
}

/// Takes the GPU timings and path A's counters that have arrived into `run`.
pub fn collect_gpu(renderer: &VoxelRenderer, run: &mut RouteRun) {
    if let Some(timings) = renderer.latest_timings() {
        run.gpu.entry(timings.frame).or_insert_with(|| GpuFrame {
            total_ms: timings.gpu_total_ms(),
            passes: timings
                .passes
                .iter()
                .map(|pass| (pass.name.clone(), pass.gpu_ms))
                .collect(),
        });
    }
    if let Some(counts) = renderer.latest_gpu_counts() {
        run.counts.entry(counts.frame).or_insert(counts);
    }
}

/// Drawn chunks of the world per level: held, resident and keeping a threshold now.
#[must_use]
pub fn drawn_by_level(world: &CubeWorld) -> [u32; LEVELS] {
    let mut levels = [0; LEVELS];
    let clock = world.clock_ms();
    for chunk in world.streamer().drawn(world.grid()) {
        let keeps = chunk.display.fade != FadeCmd::Hidden && chunk.display.fade.keeps_any(clock);
        if chunk.resident && keeps {
            levels[usize::from(chunk.key.level).min(LEVELS - 1)] += 1;
        }
    }
    levels
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1.0e3
}

/// Generation and meshing times of drawn chunks, generated again from the snapshot on this
/// thread: up to [`GENERATION_CHUNKS`] non-empty chunks of levels 0–6 spread over the drawn
/// set, and the families of up to [`GENERATION_FAMILIES`] of their parents.
#[must_use]
pub fn generation_sample(world: &CubeWorld, tables: &BlockTables) -> GenerationSample {
    let snapshot = world.snapshot();
    let drawn: Vec<LodKey> = world
        .streamer()
        .drawn(world.grid())
        .into_iter()
        .filter(|chunk| chunk.regular_quads > 0 && chunk.key.level <= 6)
        .map(|chunk| chunk.key)
        .collect();
    let step = (drawn.len() / GENERATION_CHUNKS).max(1);
    let keys: Vec<LodKey> = drawn
        .iter()
        .step_by(step)
        .take(GENERATION_CHUNKS)
        .copied()
        .collect();
    let mut sample = GenerationSample::default();
    let never = || false;
    let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice();
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    for &key in &keys {
        let started = Instant::now();
        let _ = snapshot.classify(key);
        sample.classify_ms.push(ms(started));
        let started = Instant::now();
        let padded = match snapshot.try_sample_padded_with(key, &never, cells) {
            Ok(padded) => padded,
            Err(cancelled) => {
                cells = cancelled.cells;
                continue;
            }
        };
        sample.fill_ms.push(ms(started));
        let input = MeshInput {
            cells: padded.cells(),
            authored: padded.authored(),
            level: padded.level(),
            tables: mesh_tables(tables),
        };
        let started = Instant::now();
        if mesher.mesh_into(&input, &mut mesh).is_ok() {
            sample.mesh_ms.push(ms(started));
            let (quads, _) = upload_ranges(&mesh);
            let walls = mesh.layer(Layer::Opaque).wall_len() + mesh.layer(Layer::Fluid).wall_len();
            sample.uploaded_quads += quads.len() as u64;
            sample.wall_quads += walls as u64;
        }
        let (_, back, _) = padded.into_parts();
        cells = back;
    }
    let mut parents: Vec<LodKey> = keys.iter().filter_map(LodKey::parent).collect();
    parents.sort_unstable();
    parents.dedup();
    let mut scratch = FamilyScratch::new();
    for parent in parents.into_iter().take(GENERATION_FAMILIES) {
        let started = Instant::now();
        if let Ok(children) = snapshot.try_sample_padded_family(parent, &never, &mut scratch) {
            sample.family_ms_per_child.push(ms(started) / 8.0);
            for child in children {
                scratch.recycle(child);
            }
        }
    }
    sample
}

/// What [`route_bench`] measured.
#[derive(Debug)]
pub struct RouteBench {
    /// The report (schema 2).
    pub report: Json,
    /// One line about it.
    pub line: String,
}

/// Flies `name` in paced real time (see the module documentation) over at most `frames` route
/// frames (the whole route when `None`).
///
/// # Errors
/// A [`Failure`] when the start does not settle or a frame cannot be rendered.
pub fn route_bench(
    session: &mut CubeSession,
    name: RouteName,
    frames: Option<u32>,
) -> Result<RouteBench, Failure> {
    let route = session.world.route(name);
    let frames = frames.map_or(route.frames(), |n| n.min(route.frames()));
    let start = route.camera(0.0);
    let settled = session.settle(&start)?;
    log::info!(
        "bench {name}: settled in {} updates, {:.1} s, {} resident",
        settled.frames,
        settled.seconds,
        settled.last.resident
    );
    session.world.set_mode(StreamMode::Realtime);
    let mut run = RouteRun {
        segments: route.segments().to_vec(),
        settle: SettleSummary {
            frames: settled.frames,
            seconds: settled.seconds,
            resident: settled.last.resident,
        },
        ..RouteRun::default()
    };
    let size = session.size();
    let half_edge = session.world.cube().half_edge();
    let mut in_flight = InFlight::default();
    let timeline_every = (TIMELINE_STEP_S * ROUTE_HZ).round() as u32;
    let mut last_t = f64::NEG_INFINITY;
    let total = WARM_UP_FRAMES + frames;
    let last_frame_t = f64::from(frames.saturating_sub(1)) / ROUTE_HZ;
    let t0 = Instant::now();
    let mut measured_from = t0;
    let mut measured_until = None;
    for i in 0..total + TAIL_FRAMES {
        let scheduled = t0 + FRAME_PERIOD * i;
        in_flight.sleep_until(&session.gpu, scheduled)?;
        in_flight.wait_below(&session.gpu, MAX_IN_FLIGHT)?;
        let started = Instant::now();
        let measured = (WARM_UP_FRAMES..total).contains(&i);
        if i == WARM_UP_FRAMES {
            measured_from = started;
            session.world.streamer_mut().reset_refine_samples();
        }
        if i == total {
            measured_until = Some(started);
        }
        // The tail holds the camera at the route's last frame.
        let t = if i >= WARM_UP_FRAMES {
            (f64::from(i - WARM_UP_FRAMES) / ROUTE_HZ).min(last_frame_t)
        } else {
            0.0
        };
        if measured {
            apply_route_edits(
                &mut session.world,
                &route,
                &mut last_t,
                t,
                &mut run.receipts,
            );
        }
        let camera = route.camera(t);
        let report = session.world.frame(&mut session.renderer, &camera, size);
        let rendering = Instant::now();
        let stats = session.render(&camera, SunAt::Clock(t))?;
        // The scene flush and the encoding run before the submission.
        let before_submit = stats.upload_ms
            + session
                .renderer
                .frame_graph()
                .last_cpu_encode_ms()
                .unwrap_or(0.0);
        in_flight.submitted(
            &session.gpu,
            stats.frame,
            rendering + Duration::from_secs_f64(before_submit.max(0.0) / 1.0e3),
        );
        let cpu_ms = ms(started);
        // Let finished frames report their timings and counters.
        poll(&session.gpu)?;
        in_flight.observe();
        collect_gpu(&session.renderer, &mut run);
        if !measured {
            continue;
        }
        let scene = session.renderer.scene().stats();
        run.samples.push(FrameSample {
            t,
            altitude: light::altitude(half_edge, camera.position),
            height: session.world.height_above_ground(camera.position),
            speed: camera.velocity.length(),
            render_frame: stats.frame,
            cpu_ms,
            late_ms: started.saturating_duration_since(scheduled).as_secs_f64() * 1.0e3,
            stream: report,
            chunks_per_s: session.world.streamer().stats().chunks_per_s,
            upload_ms: stats.upload_ms,
            item_write_bytes: stats.item_write_bytes,
            uploaded_bytes: stats.uploads.bytes,
            pending_bytes: stats.uploads.pending_bytes,
            pool_quads: scene.pool_quads,
            pool_free_quads: scene.pool_free_quads,
            pool_largest_free_quads: scene.pool_largest_free_quads,
        });
        if (i - WARM_UP_FRAMES).is_multiple_of(timeline_every) {
            run.drawn_levels.push(drawn_by_level(&session.world));
            run.memory.push(session.renderer.memory());
        }
    }
    run.wall_s = measured_until
        .unwrap_or_else(Instant::now)
        .saturating_duration_since(measured_from)
        .as_secs_f64();
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("the GPU failed: {error}")))?;
    in_flight.observe();
    collect_gpu(&session.renderer, &mut run);
    run.latency = in_flight
        .take_finished()
        .into_iter()
        .map(|latency| (latency.frame, latency.ms))
        .collect();
    run.memory.push(session.renderer.memory());
    run.stats = *session.world.streamer().stats();
    run.sink_refusals = session.world.sink_state().refusals();
    run.generation = generation_sample(&session.world, &session.engine.tables);
    let method = "paced real time: frame n starts at t0 + n * 16.667 ms with the camera at \
                  route time n / 60 s, after Settle at the route's start and 60 warm-up frames, \
                  followed by 3 unmeasured frames; at most two frames in flight, no wait for \
                  the GPU per frame; frame_ms = max(CPU wall time of the frame, GPU total of \
                  the same frame index), where the frame's timestamps did not arrive (cp-render \
                  keeps the newest frame's only) its GPU latency instead: from no later than its \
                  submission to the poll that saw it finished, polled every 0.5 ms while frames \
                  wait for their start (an upper bound of its GPU time); statistics are mean and \
                  nearest-rank percentiles over the measured frames";
    if let Some(path) = std::env::var_os("CP_BENCH_TRACE")
        && let Err(error) = std::fs::write(&path, schema2::trace_text(&run))
    {
        log::warn!("bench: cannot write the frame trace: {error}");
    }
    let report = schema2::route_report(&run, header(session, "route", Some(name), method));
    let line = route_line(name, &run, &report);
    Ok(RouteBench { report, line })
}

/// One line about a route bench.
fn route_line(name: RouteName, run: &RouteRun, report: &Json) -> String {
    let at = |path: &str| report.at(path).and_then(Json::as_f64).unwrap_or(f64::NAN);
    format!(
        "{name}: {} frames, frame_ms p99 {:.2} ms / max {:.2} ms (GPU p99 {:.2}, CPU p99 \
         {:.2}), {:.0} over 16.6 ms, resident max {:.0}, in-frustum max {:.0}, chunks/s mean \
         {:.0}, lag p99 {:.3} %, refusals {}",
        run.samples.len(),
        at("frames.frame_ms.p99"),
        at("frames.frame_ms.max"),
        at("frames.gpu_total_ms.p99"),
        at("frames.cpu_frame_ms.p99"),
        at("frames.over_16_6"),
        at("stream.resident.max"),
        at("stream.in_frustum.max"),
        at("stream.chunks_per_s.mean"),
        100.0 * at("stream.lag.share_p99"),
        run.sink_refusals
    )
}

/// `cpe bench --scene cube --route <name>`.
///
/// # Errors
/// Those of [`CubeSession::open`] and [`route_bench`], and a report that cannot be written.
pub fn run_route(
    args: &BenchArgs,
    cube: &CubeBench,
    name: RouteName,
) -> Result<BenchInfo, Failure> {
    let mut session = CubeSession::open(&SessionOptions::bench(args, cube, bench_disk(cube)))?;
    let bench = route_bench(&mut session, name, args.frames)?;
    write_file(&args.out, bench.report.render().as_bytes())?;
    session.close()?;
    Ok(BenchInfo {
        path: args.out.clone(),
        lines: vec![bench.line],
    })
}

/// The first invariant failure a run saw, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvariantFailure {
    /// `settle` or `replay`.
    pub phase: &'static str,
    /// cp-stream's index of the update that failed (the frame its warning names).
    pub stream_frame: u64,
    /// The route frame of a replay update; `None` during the settle.
    pub route_frame: Option<u32>,
    /// What `Streamer::validate` reports right after that update.
    pub message: String,
}

impl std::fmt::Display for InvariantFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.route_frame {
            Some(n) => write!(
                f,
                "stream frame {} ({}, route frame {n}, t = {:.3} s): {}",
                self.stream_frame,
                self.phase,
                f64::from(n) / ROUTE_HZ,
                self.message
            ),
            None => write!(
                f,
                "stream frame {} ({}): {}",
                self.stream_frame, self.phase, self.message
            ),
        }
    }
}

/// Counts the invariant failures cp-stream reports (it validates after every update in
/// Deterministic mode and counts each failure in `StreamStats::invariant_failures`) through a
/// settle and a replay, and keeps the first with its message.
///
/// cp-stream logs the violation but keeps only the count, so [`Self::observe`] must run right
/// after every update: `Streamer::validate` then sees the state cp-stream validated. (The
/// `--check` report gave `first_error = null` with three failures because it looked only
/// during the replay, and the edge route's failures came in frames 17–19 of its settle.)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InvariantWatch {
    /// The streamer's count when last observed.
    seen: u64,
    /// Failures before the watch started (a session that streamed before).
    pub before: u64,
    /// Failures during the settle.
    pub settle: u64,
    /// Failures during the replay.
    pub replay: u64,
    /// The first failure.
    pub first: Option<InvariantFailure>,
}

impl InvariantWatch {
    /// A watch of `world`'s streamer from now on.
    #[must_use]
    pub fn new(world: &CubeWorld) -> Self {
        Self::from_count(world.streamer().stats().invariant_failures)
    }

    /// A watch of a streamer whose count of invariant failures is `count` now.
    #[must_use]
    pub fn from_count(count: u64) -> Self {
        Self {
            seen: count,
            before: count,
            ..Self::default()
        }
    }

    /// Call right after every update of `world`'s streamer: `stream_frame` is the update's
    /// frame index, `route_frame` the replay's route frame (`None` while settling).
    pub fn observe(&mut self, world: &CubeWorld, stream_frame: u64, route_frame: Option<u32>) {
        let count = world.streamer().stats().invariant_failures;
        self.observe_count(count, stream_frame, route_frame, || {
            match world.streamer().validate() {
                Err(error) => error.to_string(),
                Ok(()) => "cp-stream counted a violation, but the state validates again right \
                           after the update (its warning in the log names it)"
                    .to_owned(),
            }
        });
    }

    /// [`Self::observe`] for the streamer's count `count` after the update; `message` gives
    /// the violation when it is the first.
    pub fn observe_count(
        &mut self,
        count: u64,
        stream_frame: u64,
        route_frame: Option<u32>,
        message: impl FnOnce() -> String,
    ) {
        if count <= self.seen {
            return;
        }
        let new = count - self.seen;
        self.seen = count;
        let phase = if route_frame.is_some() {
            self.replay += new;
            "replay"
        } else {
            self.settle += new;
            "settle"
        };
        if self.first.is_none() {
            self.first = Some(InvariantFailure {
                phase,
                stream_frame,
                route_frame,
                message: message(),
            });
        }
    }

    /// Failures the watch saw.
    #[must_use]
    pub fn seen(&self) -> u64 {
        self.settle + self.replay
    }

    /// The first failure as text; `None` exactly when the streamer counted none, also before
    /// the watch.
    #[must_use]
    pub fn first_error(&self) -> Option<String> {
        match (&self.first, self.before) {
            (Some(first), _) => Some(first.to_string()),
            (None, 0) => None,
            (None, before) => Some(format!(
                "{before} invariant failures before this run started"
            )),
        }
    }
}

/// What [`check_replay`] found.
#[derive(Debug)]
pub struct CheckReplay {
    /// The report.
    pub report: Json,
    /// One line about it.
    pub line: String,
}

/// The holes of one checked frame of [`check_replay`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CheckedFrame {
    /// Enclosed background pixels that are holes.
    holes: usize,
    /// Enclosed background pixels whose line of sight passed through cutout geometry.
    cutout: usize,
}

/// Renders the stream's current frame of `camera` once per dither threshold of
/// `probe::holes::check_thresholds` with a depth read-back, classifies the enclosed background
/// pixels of each image ([`crate::probe::enclosed_with_cutout`]) and counts each pixel once.
fn check_depth_frame(
    session: &mut CubeSession,
    camera: &CubeCamera,
    t: f64,
    fading: bool,
    n: u32,
    sights: &mut crate::probe::sight::SightCounts,
) -> Result<CheckedFrame, Failure> {
    let mut union = crate::metrics::CrackUnion::default();
    let mut outcome = Ok(());
    for threshold in crate::probe::holes::check_thresholds(fading) {
        session.renderer.set_uniform_dither(Some(threshold));
        session.renderer.request_depth_readback();
        if let Err(error) = session.render(camera, SunAt::Clock(t)) {
            outcome = Err(error);
            break;
        }
        let depth = match session.renderer.take_depth(&session.gpu) {
            Ok(Some(depth)) => depth,
            Ok(None) => {
                outcome = Err(Failure::new("the renderer read no depth back"));
                break;
            }
            Err(error) => {
                outcome = Err(Failure::new(format!("cannot read the depth back: {error}")));
                break;
            }
        };
        match crate::probe::enclosed_with_cutout(session, camera, SunAt::Clock(t), &depth) {
            Ok(split) => {
                union.add_classified(None, &split.enclosed, &split.cutout);
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    session.renderer.set_uniform_dither(None);
    outcome?;
    if union.enclosed() > 0 {
        // What the lines of sight of the holes meet (a diagnosis, crate::probe::sight).
        let render = camera.render_camera();
        let size = session.size();
        let mut cut = crate::probe::sight::SightCut::new(&session.world);
        // Developer aid: `CP_SIGHT_LOG=<route frame>[:<x>:<y>]` logs the march of the hole
        // pixels of that frame (or of one of them), see `SightCut::trace_logged`.
        let logged = std::env::var("CP_SIGHT_LOG").ok().and_then(|value| {
            let mut parts = value.split(':').map(str::parse::<u32>);
            let frame = parts.next()?.ok()?;
            let pixel = match (parts.next(), parts.next()) {
                (Some(Ok(x)), Some(Ok(y))) => Some((x, y)),
                _ => None,
            };
            (frame == n).then_some(pixel)
        });
        for index in union
            .enclosed_pixels()
            .take(crate::probe::sight::PIXELS_PER_FRAME)
        {
            let pixel = (index as u32 % size.0, index as u32 / size.0);
            let ray = crate::probe::pixel_ray(&render, size, pixel.0, pixel.1);
            let sight = match logged {
                Some(only) if only.is_none_or(|only| only == pixel) => {
                    let (sight, lines) = cut.trace_logged(render.position, ray);
                    log::info!("sight of {pixel:?} in route frame {n}: {sight:?}");
                    for line in lines {
                        log::info!("  {line}");
                    }
                    sight
                }
                _ => cut.trace(render.position, ray),
            };
            sights.add(n, pixel, sight);
        }
    }
    Ok(CheckedFrame {
        holes: union.enclosed(),
        cutout: union.cutout(),
    })
}

/// The untimed deterministic replay of `name` with its checks (see the module documentation)
/// over at most `frames` route frames.
///
/// Invariant failures are counted from the first update of the deterministic settle on
/// ([`InvariantWatch`]); `validation.first_error` names the first, and is `null` exactly when
/// `validation.invariant_failures` is 0. Enclosed background pixels are holes unless their
/// line of sight passed through cutout (leaf) geometry (STREAMING.md §14 K3); those are
/// reported as `background.enclosed_cutout_pixels`.
///
/// # Errors
/// A [`Failure`] when a frame cannot be rendered or a depth or colour image cannot be read.
pub fn check_replay(
    session: &mut CubeSession,
    name: RouteName,
    frames: Option<u32>,
) -> Result<CheckReplay, Failure> {
    let route = session.world.route(name);
    let frames = frames.map_or(route.frames(), |n| n.min(route.frames()));
    let mut watch = InvariantWatch::new(&session.world);
    let settle_started = Instant::now();
    let settled = crate::shot::replay::settle_deterministically_with(
        session,
        &route.camera(0.0),
        |session| {
            let frame = session.world.frame_index().saturating_sub(1);
            watch.observe(&session.world, frame, None);
        },
    );
    let settle_seconds = settle_started.elapsed().as_secs_f64();
    let started = Instant::now();
    let size = session.size();
    let mut last_t = f64::NEG_INFINITY;
    let mut depth_frames = 0_u32;
    let mut enclosed_total = 0_u64;
    let mut cutout_total = 0_u64;
    let mut holed_frames = 0_u32;
    let mut worst: Option<(u32, f64, usize)> = None;
    let (mut resident_max, mut in_frustum_max) = (0_u32, 0_u32);
    let mut receipts = 0_u32;
    let mut sights = crate::probe::sight::SightCounts::default();
    for n in 0..frames {
        let t = f64::from(n) / ROUTE_HZ;
        apply_route_edits(&mut session.world, &route, &mut last_t, t, &mut receipts);
        let camera = route.camera(t);
        let report = session.world.frame(&mut session.renderer, &camera, size);
        watch.observe(&session.world, report.frame, Some(n));
        resident_max = resident_max.max(report.resident);
        in_frustum_max = in_frustum_max.max(report.in_frustum);
        if n.is_multiple_of(CHECK_DEPTH_EVERY) {
            // Once per dither threshold while a family fades, see `probe::holes`.
            let fading = report.open_families + report.preparing_families > 0;
            let checked = check_depth_frame(session, &camera, t, fading, n, &mut sights)?;
            depth_frames += 1;
            enclosed_total += checked.holes as u64;
            cutout_total += checked.cutout as u64;
            if checked.holes > 0 {
                holed_frames += 1;
                if worst.is_none_or(|(_, _, pixels)| checked.holes > pixels) {
                    worst = Some((n, t, checked.holes));
                }
            }
        } else {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
        }
    }
    let stats = *session.world.streamer().stats();
    let wall = started.elapsed().as_secs_f64();
    let first_error = watch.first_error();
    let method = "untimed replay in Deterministic mode (results of frame n applied at n + 4, \
                  clock floor(n * 1000 / 60) ms) after a deterministic settle at the route's \
                  start, without temporal anti-aliasing; cp-stream validates its invariants \
                  after every update of the settle and of the replay (invariant_failures \
                  counts both, first_error names the first with its stream frame) and compares \
                  the incremental walk with a full walk every 64th frame; every 30th frame is \
                  rendered and its full depth read back: background pixels not connected to \
                  the image border through background pixels (4-neighbourhood) are enclosed. \
                  While a family fades the frame is rendered once per dither threshold, all \
                  pixels using that threshold, and a pixel counts once when it is a hole in at \
                  least one of the sixteen images. An enclosed pixel is a hole unless its line \
                  of sight passed through cutout (leaf) geometry (STREAMING.md 14 K3): the same \
                  frame and threshold rendered in the Overdraw view, which counts every front \
                  face without the alpha test, covers it (a depth-0 pixel has no opaque front \
                  face, so what covers it there is an alpha-tested cutout fragment); those are \
                  reported as enclosed_cutout_pixels";
    let report = header(session, "check", Some(name), method)
        .with(
            "settle",
            Json::object()
                .with("deterministic_updates", settled.updates)
                .with("settled", settled.settled)
                .with("seconds", settle_seconds)
                .with("resident", session.world.last_report().resident),
        )
        .with("wall_seconds", wall)
        .with("frames", Json::object().with("count", frames))
        .with(
            "validation",
            Json::object()
                .with("frames_validated", frames)
                .with("settle_updates_validated", settled.updates)
                .with("invariant_failures", stats.invariant_failures)
                .with("settle_invariant_failures", watch.settle)
                .with("replay_invariant_failures", watch.replay)
                .with("walk_checks", stats.walk_checks)
                .with("walk_mismatches", stats.walk_mismatches)
                .with("removed_while_drawn", stats.removed_while_drawn)
                .with("first_error", first_error.clone()),
        )
        .with(
            "background",
            Json::object()
                .with("frames_checked", depth_frames)
                .with("enclosed_pixels", enclosed_total)
                .with("enclosed_cutout_pixels", cutout_total)
                .with("frames_with_holes", holed_frames)
                .with("worst_frame", worst.map(|(n, _, _)| n))
                .with("worst_t", worst.map(|(_, t, _)| t))
                .with("worst_pixels", worst.map_or(0, |(_, _, pixels)| pixels))
                .with("sight", sights.json()),
        )
        .with(
            "stream",
            Json::object()
                .with("resident_max", resident_max)
                .with("in_frustum_max", in_frustum_max)
                .with("completed", stats.completed)
                .with("non_empty", stats.non_empty)
                .with("failed", stats.failed)
                .with("refusals", stats.refusals)
                .with("receipts", receipts)
                .with("groups_applied", stats.groups_applied)
                .with("group_frames_max", stats.group_frames_max),
        );
    let line = format!(
        "{name} --check: {frames} frames in {wall:.0} s after {} settle updates, {} invariant \
         failures{}, {} walk mismatches, {} enclosed background pixels ({} through cutout \
         geometry) in {depth_frames} depth frames (lines of sight of {} of them: {} meet a \
         drawn surface, {} matter nothing drawn seals, {} a leaf, {} nothing ({} past a \
         leaf, {} under a leaf, {} under other matter, {} under none)){}",
        settled.updates,
        stats.invariant_failures,
        if stats.invariant_failures > 0 {
            " (FAIL)"
        } else {
            ""
        },
        stats.walk_mismatches,
        enclosed_total,
        cutout_total,
        sights.traced,
        sights.solid,
        sights.unsealed,
        sights.cutout,
        sights.clear,
        sights.clear_near_leaf,
        sights.clear_under_leaf,
        sights.clear_under_other,
        sights.clear - sights.clear_under_leaf - sights.clear_under_other,
        first_error.map_or_else(String::new, |error| format!("; first: {error}"))
    );
    Ok(CheckReplay { report, line })
}

/// Applies the scripted edits of `route` in `(last_t, t]` and moves `last_t` on.
pub fn apply_route_edits(
    world: &mut CubeWorld,
    route: &Route,
    last_t: &mut f64,
    t: f64,
    receipts: &mut u32,
) {
    let edits: Vec<_> = route
        .edits_between(*last_t, t)
        .map(|edit| edit.edits.clone())
        .collect();
    for edits in edits {
        world.apply_edits(&edits);
        *receipts += 1;
    }
    *last_t = t;
}

/// `cpe bench --scene cube --route <name> --check`.
///
/// # Errors
/// Those of [`CubeSession::open`] and [`check_replay`], and a report that cannot be written.
pub fn run_check(
    args: &BenchArgs,
    cube: &CubeBench,
    name: RouteName,
) -> Result<BenchInfo, Failure> {
    // Without temporal anti-aliasing: the replay renders only every 30th frame, and with it
    // every other frame would count as a TAA cut and switch its transitions instantly.
    let options = SessionOptions {
        temporal_aa: false,
        ..SessionOptions::bench(args, cube, bench_disk(cube))
    };
    let mut session = CubeSession::open(&options)?;
    let check = check_replay(&mut session, name, args.frames)?;
    write_file(&args.out, check.report.render().as_bytes())?;
    session.close()?;
    Ok(BenchInfo {
        path: args.out.clone(),
        lines: vec![check.line],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_invariant_failure_is_named_with_its_phase() {
        // The edge route's three failures came in frames 17 to 19 of its settle (acceptance of
        // 29.11.), where the report gave `first_error = null`.
        let mut watch = InvariantWatch::from_count(0);
        assert_eq!(watch.first_error(), None);
        watch.observe_count(0, 16, None, || unreachable!("no new failure"));
        watch.observe_count(1, 17, None, || {
            "I10: wall mask of L4 (41, 21, 40)".to_owned()
        });
        watch.observe_count(3, 19, None, || unreachable!("only the first is kept"));
        watch.observe_count(4, 230, Some(7), || unreachable!("only the first is kept"));
        assert_eq!((watch.settle, watch.replay, watch.seen()), (3, 1, 4));
        let first = watch.first_error().expect("a failure");
        assert!(first.starts_with("stream frame 17 (settle)"), "{first}");
        assert!(first.contains("L4 (41, 21, 40)"), "{first}");
        // A replay failure names its route frame and time.
        let mut watch = InvariantWatch::from_count(0);
        watch.observe_count(1, 300, Some(90), || "coverage".to_owned());
        let first = watch.first_error().expect("a failure");
        assert!(first.contains("route frame 90, t = 1.500 s"), "{first}");
        // Failures from before the watch are not lost either.
        assert!(
            InvariantWatch::from_count(2)
                .first_error()
                .is_some_and(|error| error.contains("2 invariant failures before"))
        );
    }
}
