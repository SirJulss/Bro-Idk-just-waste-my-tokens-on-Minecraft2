//! The cube scene (docs/STREAMING.md §8.1): Heimat, the 41 km home planet, streamed by
//! cp-stream with every LOD level from the block at the feet to the whole cube from orbit.
//!
//! [`CubeWorld::load`] loads the home system with cp-universe, takes Heimat's `CubeDef`, builds
//! its generator with the factory ([`crate::scene::generators`]), its voxel world
//! (`WorldConfig::for_root_level`), one render object over the root box `[−E, E)³` posed at
//! `−o` (the render frame is the body frame, lattice = body + o), the six face ground maps and
//! a [`Streamer`] with one Primary view. [`CubeWorld::frame`] runs the stream once per frame
//! before `VoxelRenderer::render`; [`CubeWorld::lighting`] gives the frame's light.
//!
//! | module | contents |
//! |---|---|
//! | [`route`] | the routes of §8.3 ([`RouteName`], [`Route`], scripted edits) |
//! | [`light`] | the interim lighting until E5 (sun, fog, space factor, clouds, TAA cut) |
//! | [`showcase`] | the twenty shots of the E3 showcase ([`SHOWCASE`]) |
//!
//! Cameras ([`CubeCamera`]) live in the body frame (f64, metres from the cube centre); their up
//! is `−gravity` at the eye ([`gravity_up`]), which rolls the view over at the edges.

pub mod edits;
pub mod light;
pub mod route;
pub mod showcase;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use cp_core::block::BlockFlags;
use cp_core::det;
use cp_core::face::{Face, Orientation};
use cp_core::hash::hash_str;
use cp_core::ids::{BodyId, GridId};
use cp_core::math::{DAabb, DMat3, DQuat, DVec3};
use cp_jobs::JobSystem;
use cp_render::debug_view::DebugView;
use cp_render::gpu::GpuContext;
use cp_render::voxel::{Camera, FaceGroundMaps, GridPose, ObjectDesc, ObjectId, VoxelRenderer};
use cp_stream::{
    CubeFrame, FrameReport, GridDesc, GridFrame, GridView, RootSet, StreamConfig, StreamError,
    StreamFrame, StreamMode, Streamer, ViewDesc, ViewId, ViewKind,
};
use cp_universe::{BodyDef, CubeDef, GravityField, SystemDef, load_systems};
use cp_voxel::{CellEdit, EditReceipt, VoxelSnapshot, VoxelWorld, WorldConfig};

use crate::Failure;
use crate::scene::generators::{CubeGenerator, CubeSource, cube_source_with};
use crate::scene::stream_glue::{
    BiasGovernor, PreparedBackend, SceneSink, SinkState, stream_tables,
};
use crate::stage::Engine;

pub use light::{CubeLight, LightBody, SunAt};
pub use route::{
    EYE_HEIGHT_M, LANDING_DISTANCE_M, ROUTE_FOV_Y, ROUTE_HZ, Route, RouteName, RouteSegment,
    RouteTerrain, ScriptedEdit, StandPoint,
};
pub use showcase::{SHOWCASE, ShowSun, ShowView, ShowcaseCamera, ShowcaseShot};

/// The body of the cube scene.
pub const HEIMAT: &str = "cubeplanet:heimat";

/// Edge of a texel of the face ground maps (m, STREAMING.md §6.8): 640 texels per face on
/// Heimat.
pub const FACE_MAP_TEXEL_M: f64 = 64.0;

/// The id of the one view of the scene, the player camera.
pub const PRIMARY_VIEW: ViewId = ViewId(0);

/// Frames of 60 Hz per second: the clock of Deterministic mode.
const FRAME_RATE: u64 = 60;

/// When Deterministic mode starts, the frame index moves on to the next multiple of this, so
/// that cp-stream's every-8th and every-64th-frame work keeps the same phase in every run.
const DETERMINISTIC_ALIGN: u64 = 64;

/// How far the stand-point search looks for a column clear of trees (m).
const STAND_SEARCH_M: i32 = 24;

/// A camera in the body frame of the cube.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeCamera {
    /// Eye, body frame (m from the cube centre).
    pub position: DVec3,
    /// Rotation from view space (x right, y up, looking along −z) to the body frame; unit.
    pub orientation: DQuat,
    /// Velocity of the eye, body frame (m/s): the look-ahead of the LOD metric.
    pub velocity: DVec3,
    /// Vertical field of view (rad), `0 < fov_y < π`.
    pub fov_y: f64,
}

impl CubeCamera {
    /// A camera at `position` looking along `forward` with the screen's up towards `up` (not
    /// parallel to `forward`), moving at `velocity`.
    #[must_use]
    pub fn look(position: DVec3, forward: DVec3, up: DVec3, velocity: DVec3, fov_y: f64) -> Self {
        let forward = forward.normalize();
        let right = forward.cross(up).normalize();
        let screen_up = right.cross(forward);
        let rotation = DMat3::from_cols(right, screen_up, -forward);
        Self {
            position,
            orientation: DQuat::from_mat3(&rotation).normalize(),
            velocity,
            fov_y,
        }
    }

    /// Unit view direction.
    #[must_use]
    pub fn forward(&self) -> DVec3 {
        self.orientation * DVec3::NEG_Z
    }

    /// Unit screen up.
    #[must_use]
    pub fn screen_up(&self) -> DVec3 {
        self.orientation * DVec3::Y
    }

    /// The renderer's camera: the render frame of the cube scene is the body frame.
    #[must_use]
    pub fn render_camera(&self) -> Camera {
        Camera {
            position: self.position,
            orientation: self.orientation,
            fov_y: self.fov_y as f32,
        }
    }
}

/// Unit `−gravity` of `field` at the body point `point`; the dominant face's normal where the
/// field has no direction (the centre).
#[must_use]
pub fn gravity_up(field: &GravityField, point: DVec3) -> DVec3 {
    (-field.field(point).acceleration)
        .try_normalize()
        .unwrap_or_else(|| Face::from_dominant_axis(point).normal().as_dvec3())
}

/// How [`CubeWorld::load`] sets the world up.
#[derive(Clone, Debug, PartialEq)]
pub struct CubeOptions {
    /// The generator instead of the one Heimat names (`--generator cube_flat`).
    pub generator: Option<CubeGenerator>,
    /// Whether Heimat carries its landmarks (STREAMING.md §4.5: the test towers, fins and the
    /// plaza with the structure set). Only the showcase shots switch them off.
    pub landmarks: bool,
    /// The streamer's settings: mode, caps, disk cache.
    pub stream: StreamConfig,
}

impl Default for CubeOptions {
    /// Heimat's own generator, cp-stream's defaults: Realtime mode, no disk cache.
    fn default() -> Self {
        Self {
            generator: None,
            landmarks: true,
            stream: StreamConfig::default(),
        }
    }
}

impl CubeOptions {
    /// The settings of `cpe run`: Settle mode for the loading screen and the disk mesh cache
    /// in its default directory ([`crate::scene::stream_glue::default_cache_dir`]), if there is
    /// one.
    #[must_use]
    pub fn interactive() -> Self {
        let mut stream = StreamConfig {
            mode: StreamMode::Settle,
            ..StreamConfig::default()
        };
        stream.disk =
            crate::scene::stream_glue::default_cache_dir().map(cp_stream::DiskCacheConfig::new);
        Self {
            generator: None,
            landmarks: true,
            stream,
        }
    }
}

/// What [`CubeWorld::settle`] did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettleReport {
    /// Stream updates it ran.
    pub frames: u32,
    /// Wall-clock seconds.
    pub seconds: f64,
    /// The report of its last update.
    pub last: FrameReport,
}

/// Heimat streamed into a renderer (STREAMING.md §8.1).
pub struct CubeWorld {
    system: SystemDef,
    body: BodyId,
    cube: CubeDef,
    grid: GridId,
    source: CubeSource,
    world: VoxelWorld,
    snapshot: Arc<VoxelSnapshot>,
    /// Receipts since the last frame, in apply order.
    receipts: Vec<EditReceipt>,
    object: ObjectId,
    backend: Arc<PreparedBackend>,
    streamer: Streamer<PreparedBackend>,
    sink: SinkState,
    governor: BiasGovernor,
    terrain: RouteTerrain,
    /// Index of the next stream frame.
    frame: u64,
    /// Origin of the Realtime and Settle clock.
    started: Instant,
    /// Deterministic mode's clock: its first frame and its clock then.
    deterministic: Option<(u64, u32)>,
    /// The clock of the last frame (ms).
    clock_ms: u32,
    last_report: FrameReport,
    face_maps_ms: f64,
}

impl std::fmt::Debug for CubeWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CubeWorld")
            .field("body", &self.system.body(self.body).key)
            .field("generator", &self.source.generator())
            .field("frame", &self.frame)
            .field("streamer", &self.streamer)
            .finish_non_exhaustive()
    }
}

/// The home system's file directory of the first pack that has one.
fn systems_dir(engine: &Engine) -> Result<std::path::PathBuf, Failure> {
    engine
        .assets
        .packs()
        .iter()
        .map(|pack| pack.join("systems"))
        .find(|dir| dir.is_dir())
        .ok_or_else(|| Failure::new("no content pack has a `systems` directory"))
}

/// Loads the system that defines `key` and returns it with the body's id.
///
/// # Errors
/// A [`Failure`] when the systems do not load or none defines `key`.
pub fn load_body(dir: &Path, key: &str) -> Result<(SystemDef, BodyId), Failure> {
    let systems = load_systems(dir).map_err(|error| {
        Failure::new(format!(
            "cannot load the systems of {}: {error}",
            dir.display()
        ))
    })?;
    for system in systems {
        if let Some(id) = system.find(key) {
            return Ok((system, id));
        }
    }
    Err(Failure::new(format!(
        "no system in {} defines the body `{key}`",
        dir.display()
    )))
}

/// The face ground maps of a cube source (STREAMING.md §6.8): per face `size²` texels of
/// [`CubeSource::tint`] at texel centres, `size = round(2R / 64 m)`, built in parallel.
#[must_use]
pub fn face_ground_maps(jobs: &JobSystem, source: &CubeSource, half_edge: f64) -> FaceGroundMaps {
    let size = det::max((2.0 * half_edge / FACE_MAP_TEXEL_M).round(), 1.0) as u32;
    let texel = 2.0 * half_edge / f64::from(size);
    let side = size as usize;
    let rows: Vec<OnceLock<Vec<[u8; 4]>>> = (0..6 * side).map(|_| OnceLock::new()).collect();
    jobs.par_for(6 * side, 4, |row| {
        let face = Face::ALL[row / side];
        let b = -half_edge + ((row % side) as f64 + 0.5) * texel;
        let texels = (0..side)
            .map(|i| source.canopy_tint(face, -half_edge + (i as f64 + 0.5) * texel, b))
            .collect();
        // Each row is computed exactly once.
        let _ = rows[row].set(texels);
    });
    let mut faces: [Vec<[u8; 4]>; 6] = Default::default();
    for (row, texels) in rows.into_iter().enumerate() {
        faces[row / side].extend(texels.into_inner().expect("par_for fills every row"));
    }
    FaceGroundMaps {
        half_edge_m: half_edge,
        texel_m: texel,
        size,
        texels: faces,
        relief: Default::default(),
    }
}

/// Top of the highest ground, span or water cell (m above the reference face).
/// The camera follows the containing L0 column, clamped to the edge of its chart.
pub(crate) fn ground_top(cube: &CubeDef, source: &CubeSource, face: Face, a: f64, b: f64) -> f64 {
    let r = cube.half_edge();
    let col = |x: f64| det::clamp(x.floor(), -r, r - 1.0) + 0.5;
    if let CubeSource::Land(land) = source {
        return land.column_top(face, a, b);
    }
    (det::max(source.surface_height(face, col(a), col(b)), cube.sea_level) - 0.5).ceil()
}

impl CubeWorld {
    /// Loads Heimat into `renderer` (STREAMING.md §8.1): the home system, the generator, the
    /// voxel world, the render object, the face ground maps and the streamer with its grid.
    /// Nothing is generated yet: the first frames bootstrap the roots (use [`Self::settle`]).
    ///
    /// # Errors
    /// A [`Failure`] when the systems or the generator cannot be made, the renderer refuses the
    /// object or the ground maps, or the streamer cannot be created (disk cache).
    pub fn load(
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        engine: &Engine,
        options: &CubeOptions,
    ) -> Result<Self, Failure> {
        let started = Instant::now();
        let (system, body) = load_body(&systems_dir(engine)?, HEIMAT)?;
        let def: &BodyDef = system.body(body);
        let cube = def
            .cube()
            .ok_or_else(|| Failure::new(format!("`{HEIMAT}` is not a cube body")))?
            .clone();
        let registry = engine.assets.registry();
        let flags: &[BlockFlags] = &engine.assets.tables().flags;
        let root_level = cube.root_level();
        // E3's recorded hills and flat scenes use the plain source. Land uses
        // the same cover and plane flags here as in the multi-body renderer.
        let (source, base) = if cube.generator == CubeGenerator::Land.key()
            && options.generator.is_none_or(|g| g == CubeGenerator::Land)
        {
            crate::universe::render_generator(&system, body, engine)?
        } else {
            let source =
                cube_source_with(def, registry, flags, options.generator, options.landmarks)?;
            let base: Arc<dyn cp_voxel::BaseSource> = match &source {
                CubeSource::Land(land) => crate::scene::generators::land_cover(land),
                _ => source.base(),
            };
            (source, base)
        };
        let world = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(root_level),
        );
        let snapshot = Arc::new(world.snapshot());
        let o = cube.grid_offset;
        let roots = RootSet::body(root_level);
        let object = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: roots.aabb_voxels(),
                pose: GridPose {
                    rotation: DQuat::IDENTITY,
                    translation: DVec3::splat(-f64::from(o)),
                },
            })
            .map_err(|error| Failure::new(format!("the cube's render object: {error}")))?;
        renderer
            .scene_mut()
            .set_object_lattice_centre(object, o)
            .map_err(|error| Failure::new(format!("the cube's render object: {error}")))?;
        if let CubeSource::Land(land) = &source {
            let mirror = land.far_mirror().map(|m| (m.limit_cells(), m.through()));
            let scene = renderer.scene_mut();
            scene
                .set_object_land_joint(
                    object,
                    cube.edge / 2,
                    crate::scene::generators::land_joint(land),
                )
                .map_err(|error| Failure::new(format!("the cube's sea joint: {error}")))?;
            scene
                .set_object_far_mirror(object, mirror)
                .and_then(|()| scene.set_object_covered_sea(object, true))
                .map_err(|error| Failure::new(format!("the cube's render object: {error}")))?;
        }
        let maps_started = Instant::now();
        let maps = face_ground_maps(&engine.jobs, &source, cube.half_edge());
        let face_maps_ms = maps_started.elapsed().as_secs_f64() * 1.0e3;
        renderer
            .set_face_ground_maps(gpu, &maps)
            .map_err(|error| Failure::new(format!("cannot set the face ground maps: {error}")))?;
        log::info!(
            "cube: face ground maps {} x {} texels of {:.0} m in {face_maps_ms:.0} ms",
            maps.size,
            maps.size,
            maps.texel_m
        );
        let grid = GridId::Body(body);
        let backend = Arc::new(PreparedBackend::new());
        backend.register(grid, object);
        let mut sink = SinkState::new();
        sink.register_grid(grid, o);
        let tables = stream_tables(registry);
        let new_streamer = |config: StreamConfig| {
            Streamer::new(
                config,
                engine.jobs.spawner(),
                Arc::clone(&backend),
                tables.clone(),
            )
        };
        let mut streamer = match new_streamer(options.stream.clone()) {
            Ok(streamer) => streamer,
            // The disk mesh cache only saves time: without it the world still streams.
            Err(StreamError::Disk(message)) => {
                log::warn!("cube: no disk mesh cache ({message}); streaming without it");
                new_streamer(StreamConfig {
                    disk: None,
                    ..options.stream.clone()
                })
                .map_err(|error| Failure::new(format!("cannot create the streamer: {error}")))?
            }
            Err(error) => {
                return Err(Failure::new(format!("cannot create the streamer: {error}")));
            }
        };
        streamer
            .add_grid(
                GridDesc {
                    grid,
                    roots,
                    cache_salt: Some(hash_str(HEIMAT)),
                    cube: Some(CubeFrame {
                        centre: DVec3::splat(f64::from(o)),
                        half_edge: cube.half_edge(),
                    }),
                },
                &snapshot,
            )
            .map_err(|error| Failure::new(format!("cannot stream `{HEIMAT}`: {error}")))?;
        let (face, a, b) = source.start_point();
        let log = match &source {
            CubeSource::Land(land) => land.palette(face).log,
            _ => {
                let log_oak = registry.state("cubeplanet:log_oak").ok_or_else(|| {
                    Failure::new("the content packs do not define `cubeplanet:log_oak`")
                })?;
                registry.rotated(log_oak, Orientation::from_up(face))
            }
        };
        let mut terrain = RouteTerrain {
            source: source.clone(),
            half_edge: cube.half_edge(),
            grid_offset: o,
            sea_level: cube.sea_level,
            gravity: *system.gravity(body),
            start: StandPoint {
                face: Face::PosZ,
                a: 0.0,
                b: 0.0,
                ground: 0.0,
            },
            landing: StandPoint {
                face: Face::PosZ,
                a: 0.0,
                b: 0.0,
                ground: 0.0,
            },
            // The edits route builds with S's face's log, its axis along the face normal.
            log,
        };
        terrain.start = clear_stand(&terrain, &snapshot, face, a, b);
        let (la, lb) = route::landing_point(&terrain);
        terrain.landing = clear_stand(&terrain, &snapshot, face, la, lb);
        log::info!(
            "cube: `{HEIMAT}` with {} (seed {}), S at {face:?} ({:.1}, {:.1}) on ground {:.0} m, \
             loaded in {:.0} ms",
            source.generator().key(),
            cube.generator_seed,
            terrain.start.a,
            terrain.start.b,
            terrain.start.ground,
            started.elapsed().as_secs_f64() * 1.0e3
        );
        Ok(Self {
            system,
            body,
            cube,
            grid,
            source,
            world,
            snapshot,
            receipts: Vec::new(),
            object,
            backend,
            streamer,
            sink,
            governor: BiasGovernor::default(),
            terrain,
            frame: 0,
            started: Instant::now(),
            deterministic: matches!(
                options.stream.mode,
                StreamMode::Deterministic { .. } | StreamMode::Inline
            )
            .then_some((0, 0)),
            clock_ms: 0,
            last_report: FrameReport::default(),
            face_maps_ms,
        })
    }

    /// The frame clock of stream frame `frame` (ms): wall-clock time since the load in Realtime
    /// and Settle mode, `⌊n · 1000 / 60⌋` for the `n`-th frame of Deterministic and Inline mode
    /// (counted from the frame that entered it, after a clock that was still at its start).
    fn clock_for(&self, frame: u64) -> u32 {
        match (self.streamer.mode(), self.deterministic) {
            (StreamMode::Deterministic { .. } | StreamMode::Inline, Some((first, base))) => {
                let n = frame.saturating_sub(first);
                // The clock wraps like the renderer's (u32 milliseconds).
                base.wrapping_add((n.wrapping_mul(1000) / FRAME_RATE) as u32)
            }
            // The clock wraps after 49.7 days.
            _ => self.started.elapsed().as_millis() as u32,
        }
    }

    /// Runs the stream for one frame of `camera` (body frame) into an output of `viewport`
    /// pixels: call once per frame, before `VoxelRenderer::render`. Sets the renderer's frame
    /// clock, the interim TAA cut distance and space factor of the eye's altitude, feeds the
    /// governor (Realtime mode) and applies the edit receipts since the last frame.
    pub fn frame(
        &mut self,
        renderer: &mut VoxelRenderer,
        camera: &CubeCamera,
        viewport: (u32, u32),
    ) -> FrameReport {
        let frame = self.frame;
        self.frame += 1;
        let clock_ms = self.clock_for(frame);
        self.clock_ms = clock_ms;
        renderer.set_clock_ms(clock_ms);
        self.apply_view_settings(renderer, camera);
        self.streamer
            .set_lag_heat(renderer.debug_view().current() == DebugView::LodLag);
        let render_camera = camera.render_camera();
        let viewport = (viewport.0.max(1), viewport.1.max(1));
        let taa_cut = renderer.is_taa_cut(&render_camera, viewport);
        let bias = match self.streamer.mode() {
            StreamMode::Realtime => self.governor.observe(renderer.latest_timings()),
            _ => 1.0,
        };
        let views = [ViewDesc {
            id: PRIMARY_VIEW,
            kind: ViewKind::Primary,
            fov_y: camera.fov_y,
            aspect: f64::from(viewport.0) / f64::from(viewport.1),
            viewport_px: [viewport.0, viewport.1],
            lod_bias: bias,
            priority_weight: 1.0,
        }];
        let grid_views = [GridView {
            view: PRIMARY_VIEW,
            eye: self.cube.body_to_lattice(camera.position),
            view_to_grid: camera.orientation,
            velocity: camera.velocity,
            up: self.up_at(camera.position),
            draw: true,
        }];
        let receipts = std::mem::take(&mut self.receipts);
        let grids = [GridFrame {
            grid: self.grid,
            snapshot: &self.snapshot,
            receipts: &receipts,
            views: &grid_views,
        }];
        let input = StreamFrame {
            frame,
            clock_ms,
            taa_cut,
            views: &views,
            grids: &grids,
        };
        let mut sink = SceneSink::new(renderer.scene_mut(), &mut self.sink);
        self.last_report = self.streamer.update(&input, &mut sink);
        self.last_report
    }

    /// Sets what the renderer takes from the eye's place for a frame of `camera`: the interim
    /// TAA cut distance, the space factor and cloud opacity of the eye's altitude, and the cube
    /// body of the interim lighting. [`Self::frame`] does it; a renderer that draws a copy of
    /// the scene without a stream (gate A13's lattice copy) needs the same.
    pub fn apply_view_settings(&self, renderer: &mut VoxelRenderer, camera: &CubeCamera) {
        let altitude = light::altitude(self.cube.half_edge(), camera.position);
        renderer.set_taa_cut_distance(light::taa_cut_distance(altitude));
        renderer.set_space(
            light::space_factor(altitude, self.cube.atmosphere_height) as f32,
            light::cloud_opacity(altitude) as f32,
        );
        renderer.set_cube_body(light::cube_body(&self.light_body()));
    }

    /// Streams `camera` in Settle mode (jobs on every worker, instant transitions) until the
    /// wanted cut is drawn and resident, uploading every mesh at once, then returns to the
    /// previous mode. The renderer draws nothing meanwhile.
    ///
    /// # Errors
    /// A [`Failure`] when the cut is not settled within `timeout`.
    pub fn settle(
        &mut self,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        camera: &CubeCamera,
        viewport: (u32, u32),
        timeout: Duration,
    ) -> Result<SettleReport, Failure> {
        let previous = self.streamer.mode();
        let result =
            self.settle_in_mode(renderer, gpu, camera, viewport, StreamMode::Settle, timeout);
        self.set_mode(previous);
        result
    }

    /// Drives the fixed view to its wanted cut, flushes all uploads and leaves the mode in
    /// place. Shots use deterministic result delivery and the frame-index clock throughout.
    pub(crate) fn settle_in_mode(
        &mut self,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        camera: &CubeCamera,
        viewport: (u32, u32),
        mode: StreamMode,
        timeout: Duration,
    ) -> Result<SettleReport, Failure> {
        self.set_mode(mode);
        let started = Instant::now();
        let mut frames = 0_u32;
        loop {
            let report = self.frame(renderer, camera, viewport);
            renderer.scene_mut().flush_all_uploads(gpu);
            frames += 1;
            if started.elapsed() >= timeout {
                return Err(Failure::new(format!(
                    "the cube did not settle within {:.0} s ({frames} updates; last: {} \
                     resident, {} queued, {} running, {} families; waiting for: {})",
                    timeout.as_secs_f64(),
                    report.resident,
                    report.queued,
                    report.running,
                    report.open_families + report.preparing_families,
                    self.streamer.settle_blockers().join(", ")
                )));
            }
            if self.streamer.is_settled() {
                return Ok(SettleReport {
                    frames,
                    seconds: started.elapsed().as_secs_f64(),
                    last: report,
                });
            }
            if mode == StreamMode::Settle && report.results == 0 && report.sink_ops == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Changes the streamer's mode. Entering Deterministic (or Inline) mode starts its clock
    /// at 0 and moves the frame index on to the next multiple of 64, when no family fades (a
    /// settled start, which is what makes route shots reproducible); with fading families the
    /// clock continues from the last frame's.
    pub fn set_mode(&mut self, mode: StreamMode) {
        let before = self.streamer.mode();
        if before == mode {
            return;
        }
        let reproducible = matches!(mode, StreamMode::Deterministic { .. } | StreamMode::Inline);
        let was = matches!(
            before,
            StreamMode::Deterministic { .. } | StreamMode::Inline
        );
        if reproducible && !was {
            let base = if self.streamer.fading_families().is_empty() {
                self.frame = self.frame.div_ceil(DETERMINISTIC_ALIGN) * DETERMINISTIC_ALIGN;
                0
            } else {
                // One frame on from the last one.
                self.clock_ms
                    .wrapping_add(1000_u64.div_ceil(FRAME_RATE) as u32)
            };
            self.deterministic = Some((self.frame, base));
        } else if !reproducible {
            self.deterministic = None;
        }
        self.streamer.set_mode(mode);
    }

    /// The light of a frame of `camera` with the sun `sun` (STREAMING.md §8.1).
    #[must_use]
    pub fn lighting(&self, camera: &CubeCamera, sun: SunAt) -> CubeLight {
        let up = self.up_at(camera.position);
        let direction = match sun {
            SunAt::Clock(t) => light::sun_from_clock(&self.system, self.body, t),
            SunAt::Local {
                elevation_deg,
                azimuth_deg,
            } => light::sun_local(up, camera.forward(), elevation_deg, azimuth_deg),
            SunAt::Direction(direction) => direction.try_normalize().unwrap_or(up),
        };
        light::interim(&self.light_body(), camera.position, up, direction)
    }

    /// The body quantities of the light.
    #[must_use]
    pub fn light_body(&self) -> LightBody {
        LightBody {
            half_edge: self.cube.half_edge(),
            sea_level: self.cube.sea_level,
            atmosphere_height: self.cube.atmosphere_height,
        }
    }

    /// Applies `edits` (lattice cells) to the world (`VoxelWorld::apply`); the receipt goes to
    /// the streamer with the next frame.
    pub fn apply_edits(&mut self, edits: &[CellEdit]) -> EditReceipt {
        let receipt = self.world.apply(edits);
        self.snapshot = Arc::new(self.world.snapshot());
        self.receipts.push(receipt.clone());
        receipt
    }

    /// The route `name` over this world.
    #[must_use]
    pub fn route(&self, name: RouteName) -> Route {
        Route::build(name, &self.terrain)
    }

    /// The camera and sun of showcase shot `index` (`0..20`), `None` beyond.
    #[must_use]
    pub fn showcase(&self, index: usize) -> Option<ShowcaseCamera> {
        SHOWCASE
            .get(index)
            .map(|shot| showcase::resolve(shot, &self.terrain))
    }

    /// Standing at S, looking along `+u` a little down: where `cpe run` starts.
    #[must_use]
    pub fn start_camera(&self) -> CubeCamera {
        let eye = self.terrain.eye(&self.terrain.start);
        let up = self.up_at(eye);
        if let CubeSource::Land(land) = &self.source
            && let Some([a, b, x, y]) = land.start_meadow()
        {
            return CubeCamera::look(
                eye,
                DVec3::new(x - a, y - b, 0.).normalize(),
                up,
                DVec3::ZERO,
                ROUTE_FOV_Y,
            );
        }
        let along = self.terrain.start.face.u_dir().as_dvec3();
        let (sin, cos) = det::sin_cos(-0.1_f64);
        let horizontal = (along - up * along.dot(up)).normalize();
        CubeCamera::look(
            eye,
            horizontal * cos + up * sin,
            up,
            DVec3::ZERO,
            ROUTE_FOV_Y,
        )
    }

    /// The streamer.
    #[must_use]
    pub fn streamer(&self) -> &Streamer<PreparedBackend> {
        &self.streamer
    }

    /// The streamer, to change it (debug switches, forced cuts).
    pub fn streamer_mut(&mut self) -> &mut Streamer<PreparedBackend> {
        &mut self.streamer
    }

    /// The report of the last frame.
    #[must_use]
    pub fn last_report(&self) -> &FrameReport {
        &self.last_report
    }

    /// The map of the streamed chunks and the refusals so far.
    #[must_use]
    pub fn sink_state(&self) -> &SinkState {
        &self.sink
    }

    /// The terrain the routes are built over (generator, frame, stand points).
    #[must_use]
    pub fn terrain(&self) -> &RouteTerrain {
        &self.terrain
    }

    /// Unit `−gravity` at the body point `point`.
    #[must_use]
    pub fn up_at(&self, point: DVec3) -> DVec3 {
        gravity_up(self.system.gravity(self.body), point)
    }

    /// Height of the body point `point` above the level-0 ground or water under it (m): what
    /// the free-fly speed `10 · (1 + h / 10)` m/s grows with.
    #[must_use]
    pub fn height_above_ground(&self, point: DVec3) -> f64 {
        self.terrain.height_above_ground(point)
    }

    /// The home system.
    #[must_use]
    pub fn system(&self) -> &SystemDef {
        &self.system
    }

    /// Heimat's id in [`Self::system`].
    #[must_use]
    pub fn body(&self) -> BodyId {
        self.body
    }

    /// Heimat's cube.
    #[must_use]
    pub fn cube(&self) -> &CubeDef {
        &self.cube
    }

    /// The streamed grid.
    #[must_use]
    pub fn grid(&self) -> GridId {
        self.grid
    }

    /// The render object of the grid.
    #[must_use]
    pub fn object(&self) -> ObjectId {
        self.object
    }

    /// The generator.
    #[must_use]
    pub fn source(&self) -> &CubeSource {
        &self.source
    }

    /// The latest snapshot of the world.
    #[must_use]
    pub fn snapshot(&self) -> &Arc<VoxelSnapshot> {
        &self.snapshot
    }

    /// Index of the next stream frame.
    #[must_use]
    pub fn frame_index(&self) -> u64 {
        self.frame
    }

    /// The frame clock of the last frame (ms).
    #[must_use]
    pub fn clock_ms(&self) -> u32 {
        self.clock_ms
    }

    /// Milliseconds the face ground maps took at load.
    #[must_use]
    pub fn face_maps_ms(&self) -> f64 {
        self.face_maps_ms
    }

    /// Removes every streamed chunk and the render object from `renderer` and stops the
    /// streamer's production.
    ///
    /// # Errors
    /// A [`Failure`] when the renderer does not know the object any more.
    pub fn close(mut self, renderer: &mut VoxelRenderer) -> Result<(), Failure> {
        let mut sink = SceneSink::new(renderer.scene_mut(), &mut self.sink);
        self.streamer.shutdown(&mut sink);
        self.backend.unregister(self.grid);
        renderer
            .scene_mut()
            .remove_object(self.object)
            .map_err(|error| Failure::new(format!("cannot remove the cube: {error}")))
    }
}

/// A place to stand near the chart point `(a, b)` of `face`: the nearest land column on
/// 1 m rings up to [`STAND_SEARCH_M`] whose cells from the ground to 2.5 m above it hold
/// nothing solid (no tree); `(a, b)`'s own column when none does.
fn clear_stand(
    terrain: &RouteTerrain,
    snapshot: &VoxelSnapshot,
    face: Face,
    a: f64,
    b: f64,
) -> StandPoint {
    let o = f64::from(terrain.grid_offset);
    let column = |a: f64, b: f64| {
        let (a, b) = (terrain.column_centre(a), terrain.column_centre(b));
        StandPoint {
            face,
            a,
            b,
            ground: terrain.ground_top(face, a, b),
        }
    };
    let clear = |stand: &StandPoint| {
        if terrain.ground_only(face, stand.a, stand.b) < terrain.water_top() {
            return false;
        }
        let low = terrain.chart_point(face, stand.a - 0.4, stand.b - 0.4, stand.ground + 0.05);
        let high = terrain.chart_point(face, stand.a + 0.4, stand.b + 0.4, stand.ground + 2.5);
        let shift = DVec3::splat(o);
        let lattice = DAabb::new(
            DVec3::new(
                det::min(low.x, high.x),
                det::min(low.y, high.y),
                det::min(low.z, high.z),
            ) + shift,
            DVec3::new(
                det::max(low.x, high.x),
                det::max(low.y, high.y),
                det::max(low.z, high.z),
            ) + shift,
        );
        !snapshot.overlaps(lattice, BlockFlags::SOLID)
    };
    for ring in 0..=STAND_SEARCH_M {
        let r = f64::from(ring);
        for step in 0..(8 * ring).max(1) {
            let (da, db) = ring_offset(ring, step);
            let stand = column(a + da, b + db);
            if clear(&stand) {
                if ring > 0 {
                    log::info!(
                        "cube: the stand point moved {r:.0} m to ({:.1}, {:.1}) to clear a tree",
                        stand.a,
                        stand.b
                    );
                }
                return stand;
            }
        }
    }
    column(a, b)
}

/// The `step`-th of the `8 · ring` cells on the square ring `ring` around a column (m).
fn ring_offset(ring: i32, step: i32) -> (f64, f64) {
    if ring == 0 {
        return (0.0, 0.0);
    }
    let side = 2 * ring;
    let (edge, k) = (step / side, step % side);
    let (x, y) = match edge {
        0 => (-ring + k, -ring),
        1 => (ring, -ring + k),
        2 => (ring - k, ring),
        _ => (-ring, ring - k),
    };
    (f64::from(x), f64::from(y))
}

/// Free-fly speed at the ground (m/s); it grows by this much per 10 m of height above it
/// (STREAMING.md §8.4: `10 · (1 + h / 10)` m/s).
pub const FLY_BASE_SPEED: f64 = 10.0;
/// Speed factor with Shift held.
pub const FLY_FAST: f64 = 6.0;
/// Highest free-fly speed (m/s).
pub const FLY_MAX_SPEED: f64 = 3_000.0;
/// Steepest free-fly pitch (rad).
pub const FLY_MAX_PITCH: f64 = 1.55;

/// One step of the player's controls.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlyInput {
    /// Turn to the right about the local up (rad).
    pub yaw: f64,
    /// Turn up (rad).
    pub pitch: f64,
    /// Wanted motion in the camera's frame: x right, y along the local up, z forward; any
    /// length (only its direction counts), zero to hover.
    pub motion: DVec3,
    /// Shift: × [`FLY_FAST`].
    pub fast: bool,
}

/// The free-fly camera of `cpe run` over a cube (STREAMING.md §8.4). Its horizon follows the
/// local up (`−gravity`): every step turns the camera by the rotation that carries the last
/// up to the new one, so it rolls over at an edge like a walker would.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FreeFly {
    /// The camera.
    pub camera: CubeCamera,
    up: DVec3,
}

impl FreeFly {
    /// A free flight from `camera` under the local up `up`.
    #[must_use]
    pub fn new(camera: CubeCamera, up: DVec3) -> Self {
        Self { camera, up }
    }

    /// The speed (m/s) at `height` m above the ground: `10 · (1 + h / 10)`, × 6 with `fast`,
    /// at most [`FLY_MAX_SPEED`].
    #[must_use]
    pub fn speed(height: f64, fast: bool) -> f64 {
        let speed = FLY_BASE_SPEED * (1.0 + det::max(height, 0.0) / 10.0);
        det::min(if fast { speed * FLY_FAST } else { speed }, FLY_MAX_SPEED)
    }

    /// Moves the camera by `input` over `dt` seconds; `up_at` gives the local up of a body
    /// point, `height_at` its height above the ground.
    pub fn step(
        &mut self,
        input: &FlyInput,
        dt: f64,
        up_at: &dyn Fn(DVec3) -> DVec3,
        height_at: &dyn Fn(DVec3) -> f64,
    ) {
        let position = self.camera.position;
        let up = up_at(position);
        // Carry the view over to the new up, then turn it.
        let carried = DQuat::from_rotation_arc(self.up, up) * self.camera.forward();
        let turned = det::dquat_from_axis_angle(up, -input.yaw) * carried;
        let vertical = det::clamp(turned.dot(up), -1.0, 1.0);
        let horizontal = (turned - up * vertical)
            .try_normalize()
            .unwrap_or_else(|| up.any_orthonormal_vector());
        let pitch = det::clamp(
            det::asin(vertical) + input.pitch,
            -FLY_MAX_PITCH,
            FLY_MAX_PITCH,
        );
        let (sin, cos) = det::sin_cos(pitch);
        let forward = horizontal * cos + up * sin;
        let right = forward.cross(up).normalize();
        let motion = right * input.motion.x + up * input.motion.y + forward * input.motion.z;
        let velocity = match motion.try_normalize() {
            Some(direction) => direction * Self::speed(height_at(position), input.fast),
            None => DVec3::ZERO,
        };
        let moved = position + velocity * dt;
        self.camera = CubeCamera::look(moved, forward, up, velocity, self.camera.fov_y);
        self.up = up;
    }
}

#[cfg(test)]
// The tests print what they measure.
#[allow(clippy::print_stdout)]
mod tests {
    use super::*;
    use crate::content_check::{Pack, source_systems};
    use crate::scene::generators::cube_source;
    use cp_render::gpu::{GpuError, GpuOptions};
    use cp_render::headless::HeadlessTarget;
    use cp_render::voxel::FrameInput;

    use crate::shot::SHOT_FORMAT;
    use crate::stage::{make_renderer, renderer_config};

    fn heimat_gravity() -> GravityField {
        let dir = source_systems(Pack::Frozen);
        let (system, id) = load_body(&dir, HEIMAT).expect("Heimat");
        *system.gravity(id)
    }

    #[test]
    fn land_camera_follows_the_highest_voxel_including_local_water_and_spans() {
        use crate::scene::generators::{cube_palettes, cube_shape};
        use cp_worldgen::land::{BoxSpan, LandDef, LandSource, Pool};

        let engine = Engine::new().unwrap();
        let (system, id) = load_body(&source_systems(Pack::Live), HEIMAT).unwrap();
        let cube = system.body(id).cube().unwrap();
        let face = Face::NegX;
        let mut def = LandDef::default();
        def.macro_form.datum = -10.;
        def.pools.push(Pool {
            face,
            u: [-2, 2],
            v: [0, 4],
            level_m: 12,
        });
        def.spans.push(BoxSpan {
            face,
            u: [-1, 0],
            v: [0, 4],
            height: [10, 15],
        });
        let land = LandSource::new_with_palettes(
            cube.generator_seed,
            cube_shape(cube),
            def,
            cube_palettes(engine.assets.registry()).unwrap(),
            &engine.tables.flags,
        )
        .unwrap();
        let source = CubeSource::Land(Arc::new(land));
        for (u, top) in [
            (-2.01, -10.),
            (-2., 12.),
            (-0.01, 15.),
            (0., 12.),
            (2., -10.),
        ] {
            assert_eq!(ground_top(cube, &source, face, u, 1.5), top);
        }
    }

    #[test]
    fn cameras_look_where_they_are_told() {
        let forward = DVec3::new(1.0, 0.0, -0.2).normalize();
        let camera = CubeCamera::look(DVec3::splat(3.0), forward, DVec3::Z, DVec3::X, 1.0);
        assert!((camera.forward() - forward).length() < 1e-12);
        assert!(camera.screen_up().dot(DVec3::Z) > 0.9);
        assert!(camera.screen_up().dot(forward).abs() < 1e-12);
        let render = camera.render_camera();
        assert_eq!(render.position, camera.position);
        assert!((render.orientation * DVec3::NEG_Z - forward).length() < 1e-12);
    }

    #[test]
    fn up_is_minus_gravity_and_rolls_over_at_the_edges() {
        let gravity = heimat_gravity();
        let r = 20_480.0;
        for face in Face::ALL {
            let normal = face.normal().as_dvec3();
            let up = gravity_up(
                &gravity,
                normal * (r + 50.0) + face.u_dir().as_dvec3() * 300.0,
            );
            assert!((up - normal).length() < 1e-9, "{face:?}: {up}");
        }
        // Around the +Z/+X edge at 300 m the up turns from +Z to +X without a jump.
        let mut last = gravity_up(&gravity, DVec3::new(r, 0.0, r + 300.0));
        assert!((last - DVec3::Z).length() < 1e-6);
        for k in 1..=90 {
            let phi = (90.0 - f64::from(k)).to_radians();
            let (sin, cos) = det::sin_cos(phi);
            let point = DVec3::new(r + 300.0 * cos, 0.0, r + 300.0 * sin);
            let up = gravity_up(&gravity, point);
            assert!(up.angle_between(last) < 0.05, "a jump at {k}°");
            assert!(up.y.abs() < 1e-9);
            last = up;
        }
        assert!((last - DVec3::X).length() < 1e-6, "{last}");
        // Over the middle of the edge it points along the diagonal.
        let middle = gravity_up(&gravity, DVec3::new(r + 100.0, 0.0, r + 100.0));
        assert!((middle - DVec3::new(1.0, 0.0, 1.0).normalize()).length() < 1e-9);
    }

    #[test]
    fn free_flight_follows_the_speed_law_and_rolls_over_an_edge() {
        let gravity = heimat_gravity();
        let r = 20_480.0;
        let up_at = |p: DVec3| gravity_up(&gravity, p);
        // A flat world 10 m below the reference surface's height, cube metric.
        let height_at = |p: DVec3| light::altitude(r, p);
        assert_eq!(FreeFly::speed(0.0, false), 10.0);
        assert_eq!(FreeFly::speed(90.0, false), 100.0);
        assert_eq!(FreeFly::speed(90.0, true), 600.0);
        assert_eq!(FreeFly::speed(1.0e6, true), FLY_MAX_SPEED);
        assert_eq!(FreeFly::speed(-5.0, false), 10.0);
        let start = DVec3::new(r - 2_000.0, 0.0, r + 200.0);
        let camera = CubeCamera::look(start, DVec3::X, DVec3::Z, DVec3::ZERO, 1.0);
        let mut fly = FreeFly::new(camera, DVec3::Z);
        let forward = FlyInput {
            motion: DVec3::Z,
            ..FlyInput::default()
        };
        let step = 1.0 / 60.0;
        fly.step(&forward, step, &up_at, &height_at);
        let speed = fly.camera.velocity.length();
        assert!(
            (speed - FreeFly::speed(200.0, false)).abs() < 1e-9,
            "{speed}"
        );
        // Flying on (and turning down a little each step so as to stay near the ground) carries
        // the camera over the edge: its horizon turns with the up, it never rolls sideways.
        for _ in 0..2_000 {
            let input = FlyInput {
                pitch: 0.0,
                ..forward
            };
            fly.step(&input, step, &up_at, &height_at);
            let up = up_at(fly.camera.position);
            let pitch = det::asin(fly.camera.forward().dot(up));
            assert!(pitch.abs() < 0.05, "pitch {pitch}");
            assert!(fly.camera.screen_up().dot(up) > 0.99);
            assert!(fly.camera.forward().y.abs() < 1e-9, "no sideways drift");
        }
        assert!(fly.camera.position.x > r, "{}", fly.camera.position);
        // Yaw turns about the local up; pitch is clamped.
        let mut turn = fly;
        turn.step(
            &FlyInput {
                yaw: std::f64::consts::FRAC_PI_2,
                pitch: 10.0,
                ..FlyInput::default()
            },
            step,
            &up_at,
            &height_at,
        );
        let up = up_at(turn.camera.position);
        let pitch = det::asin(turn.camera.forward().dot(up));
        assert!((pitch - FLY_MAX_PITCH).abs() < 1e-9);
        assert_eq!(turn.camera.velocity, DVec3::ZERO);
    }

    #[test]
    fn square_rings_visit_every_cell_once() {
        for ring in 0..6 {
            let mut cells: Vec<(i64, i64)> = (0..(8 * ring).max(1))
                .map(|step| {
                    let (x, y) = ring_offset(ring, step);
                    (x as i64, y as i64)
                })
                .collect();
            let count = cells.len();
            cells.sort_unstable();
            cells.dedup();
            assert_eq!(cells.len(), count);
            let ring = i64::from(ring);
            assert!(cells.iter().all(|&(x, y)| x.abs().max(y.abs()) == ring));
        }
    }

    #[test]
    fn face_ground_maps_cover_every_face() {
        let engine = Engine::load(Pack::Frozen).expect("the engine starts");
        let dir = source_systems(Pack::Frozen);
        let (system, id) = load_body(&dir, HEIMAT).expect("Heimat");
        let flags: &[BlockFlags] = &engine.assets.tables().flags;
        let flat = cube_source(
            system.body(id),
            engine.assets.registry(),
            flags,
            Some(CubeGenerator::Flat),
        )
        .expect("the flat cube");
        let maps = face_ground_maps(&engine.jobs, &flat, 20_480.0);
        assert_eq!(maps.size, 640);
        assert_eq!(maps.texel_m, 64.0);
        assert_eq!(maps.validate(), Ok(()));
        for face in Face::ALL {
            assert!(
                maps.texels[face.index()]
                    .iter()
                    .all(|&texel| texel == crate::scene::generators::NEUTRAL_TINT)
            );
        }
        let hills = cube_source(system.body(id), engine.assets.registry(), flags, None)
            .expect("the cube hills");
        let started = Instant::now();
        let maps = face_ground_maps(&engine.jobs, &hills, 20_480.0);
        let ms = started.elapsed().as_secs_f64() * 1.0e3;
        assert_eq!(maps.validate(), Ok(()));
        // The texel of a face's (i, j) is the source's tint at its centre.
        let (face, i, j) = (Face::NegX, 17_usize, 401_usize);
        let centre = |k: usize| -20_480.0 + (k as f64 + 0.5) * 64.0;
        assert_eq!(
            maps.texels[face.index()][j * 640 + i],
            hills.tint(face, centre(i), centre(j))
        );
        let forest = maps
            .texels
            .iter()
            .flatten()
            .filter(|texel| texel[1] > 128)
            .count();
        println!(
            "face ground maps of the cube hills: 6 x 640² texels in {ms:.0} ms on {} workers, {} \
             texels under forest",
            engine.jobs.threads(),
            forest
        );
        assert!(forest > 0, "Heimat has forests");
    }

    /// Needs a GPU adapter: Heimat loads, settles at the start of `lowpass` and streams 120
    /// frames of it in Realtime mode without a refusal of the scene.
    #[test]
    fn lowpass_streams_120_frames_without_refusal() {
        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                println!("lowpass_streams_120_frames_without_refusal: skipped: {error}");
                return;
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        };
        let engine = Engine::load(Pack::Frozen).expect("the engine starts");
        let config = renderer_config(&gpu, SHOT_FORMAT);
        let mut renderer = make_renderer(&gpu, &engine.assets, &config).expect("a renderer");
        let size = (1920, 1080);
        let target = HeadlessTarget::new(&gpu, size.0, size.1, SHOT_FORMAT).expect("a target");
        let started = Instant::now();
        let mut world = CubeWorld::load(&mut renderer, &gpu, &engine, &CubeOptions::default())
            .expect("Heimat loads");
        let load_s = started.elapsed().as_secs_f64();
        let route = world.route(RouteName::Lowpass);
        let first = route.camera(0.0);
        let settle = world
            .settle(&mut renderer, &gpu, &first, size, Duration::from_secs(300))
            .expect("the start of the low pass settles");
        world
            .streamer()
            .validate()
            .expect("the settled cut is valid");
        let settled_resident = settle.last.resident;
        world.set_mode(StreamMode::Realtime);
        let mut refusals = 0;
        let mut max_resident = 0;
        let mut max_in_frustum = 0;
        let mut frame_ms = Vec::new();
        let mut stream_us = Vec::new();
        for n in 0..120_u32 {
            let t = f64::from(n) / ROUTE_HZ;
            let camera = route.camera(t);
            let frame_started = Instant::now();
            let report = world.frame(&mut renderer, &camera, size);
            stream_us
                .push(report.select_us + report.apply_us + report.walls_us + report.publish_us);
            refusals += report.refusals;
            max_resident = max_resident.max(report.resident);
            max_in_frustum = max_in_frustum.max(report.in_frustum);
            let light = world.lighting(&camera, SunAt::Clock(t));
            let render_camera = camera.render_camera();
            let input = FrameInput {
                camera: &render_camera,
                lighting: &light.lighting,
                target: target.view(),
                target_size: size,
                overlay: None,
            };
            renderer.render(&gpu, &input).expect("the frame renders");
            renderer.wait_for_gpu(&gpu).expect("the GPU finishes");
            frame_ms.push(frame_started.elapsed().as_secs_f64() * 1.0e3);
        }
        let stats = *world.streamer().stats();
        frame_ms.sort_by(f64::total_cmp);
        stream_us.sort_by(f64::total_cmp);
        println!(
            "lowpass 120 frames: load {load_s:.2} s, settle {} updates in {:.2} s ({} resident), \
             frames max {:.1} ms / median {:.1} ms (debug build, waiting for the GPU every \
             frame), stream update median {:.0} µs / max {:.0} µs, resident max {max_resident}, \
             in frustum max {max_in_frustum}, {} completed builds, {} non-empty, {} refusals \
             (sink counter {}), invariant failures {}",
            settle.frames,
            settle.seconds,
            settled_resident,
            frame_ms[frame_ms.len() - 1],
            frame_ms[frame_ms.len() / 2],
            stream_us[stream_us.len() / 2],
            stream_us[stream_us.len() - 1],
            stats.completed,
            stats.non_empty,
            stats.refusals,
            world.sink_state().refusals(),
            stats.invariant_failures,
        );
        assert_eq!(refusals, 0, "the scene refused chunks during the low pass");
        assert_eq!(stats.refusals, 0);
        assert_eq!(world.sink_state().refusals(), 0);
        assert!(max_resident > 0 && max_resident <= 5_500);
        world.streamer().validate().expect("the cut stays valid");
        assert!(world.sink_state().held() > 0);
        world.close(&mut renderer).expect("the cube is removed");
        assert_eq!(renderer.scene().stats().chunks, 0);
    }

    /// Needs a GPU adapter: after settling at S, Deterministic mode starts at an aligned frame
    /// with the clock `⌊n · 1000 / 60⌋`, the scripted edits of the `edits` route arrive as edit
    /// groups, and the flat cube (`--generator cube_flat`) settles too.
    #[test]
    fn deterministic_frames_edits_and_the_flat_cube() {
        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                println!("deterministic_frames_edits_and_the_flat_cube: skipped: {error}");
                return;
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        };
        let engine = Engine::load(Pack::Frozen).expect("the engine starts");
        let config = renderer_config(&gpu, SHOT_FORMAT);
        let mut renderer = make_renderer(&gpu, &engine.assets, &config).expect("a renderer");
        let size = (1280, 720);
        let mut world = CubeWorld::load(&mut renderer, &gpu, &engine, &CubeOptions::default())
            .expect("Heimat loads");
        let route = world.route(RouteName::Edits);
        let camera = route.camera(0.0);
        world
            .settle(&mut renderer, &gpu, &camera, size, Duration::from_secs(300))
            .expect("S settles");
        world.set_mode(StreamMode::DETERMINISTIC);
        assert_eq!(world.frame_index() % DETERMINISTIC_ALIGN, 0);
        let edits: Vec<CellEdit> = route.edits()[0].edits.clone();
        let mut changed = 0;
        for n in 0..40_u64 {
            if n == 2 {
                changed = world.apply_edits(&edits).changed_cells;
            }
            let report = world.frame(&mut renderer, &camera, size);
            assert_eq!(world.clock_ms(), (n * 1000 / 60) as u32, "frame {n}");
            assert_eq!(report.refusals, 0);
            renderer.scene_mut().flush_all_uploads(&gpu);
        }
        let stats = *world.streamer().stats();
        println!(
            "edits in Deterministic mode: {changed} cells changed, {} groups applied, at most {} \
             frames after the receipt, {} invariant failures",
            stats.groups_applied, stats.group_frames_max, stats.invariant_failures
        );
        assert!(changed > 0, "the first dig removes ground");
        assert!(
            stats.groups_applied >= 1,
            "the dig arrives as an edit group"
        );
        assert_eq!(stats.invariant_failures, 0);
        world.close(&mut renderer).expect("the cube is removed");
        // The flat cube of the pop probe.
        let options = CubeOptions {
            generator: Some(CubeGenerator::Flat),
            ..CubeOptions::default()
        };
        let mut flat = CubeWorld::load(&mut renderer, &gpu, &engine, &options).expect("loads");
        assert_eq!(flat.source().generator(), CubeGenerator::Flat);
        let start = flat.start_camera();
        assert!((flat.height_above_ground(start.position) - EYE_HEIGHT_M).abs() < 1e-9);
        let settled = flat
            .settle(&mut renderer, &gpu, &start, size, Duration::from_secs(300))
            .expect("the flat cube settles");
        println!(
            "flat cube: settled in {} updates, {:.2} s, {} chunks resident",
            settled.frames, settled.seconds, settled.last.resident
        );
        assert!(settled.last.resident > 0);
        flat.streamer().validate().expect("a valid cut");
        flat.close(&mut renderer).expect("the flat cube is removed");
    }
}
