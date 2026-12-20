//! `cpe probe`: the image probes of the cube scene (docs/STREAMING.md §8.7, gates A1 and A10).
//!
//! | probe | module | measures |
//! |---|---|---|
//! | `holes` | [`holes`] | back faces in the Holes view and background pixels enclosed by geometry along a route |
//! | `pop` | [`pop`] | the skyline step of fading families between their parent and their children cut |
//! | `silhouette` | [`silhouette`] | the skyline distance between LOD bias 1.00 and 1.15 at 12 fixed cameras |
//! | `fade` | [`fade`] | the per-frame luminance step after temporal anti-aliasing of fading families on route frames (gate A9) |
//!
//! [`sight`] traces the lines of sight of the holes that `cpe bench --check` finds through the
//! shown cut (a diagnosis of A1's holes).
//!
//! Every probe but `fade` renders without temporal anti-aliasing (no jitter, a fixed dither
//! pattern), and every measurement is a function of content, generator, route (or camera) and
//! frame index:
//! the replays (holes, pop, fade) settle in Deterministic mode
//! ([`Driver::settle_deterministically`]) and then run in it; the silhouette probe settles in
//! Inline mode ([`Driver::settle_inline`]), which keeps the view's LOD bias (Deterministic mode
//! runs at bias 1.0) and applies results in key order. Settle mode would apply them in the
//! order the workers finish them, and where the caps bind that order decides which splits get
//! in.
//!
//! The probes drive the world's streamer with a [`Driver`] of their own instead of
//! `CubeWorld::frame`: it gives the Primary view a chosen LOD bias (the silhouette probe),
//! repeats the update of the last frame index so that `Streamer::force_cut` takes effect (the
//! pop probe), hides every chunk but a family's for one image ([`Driver::isolate`], the pop
//! probe's attribution), holds fading families in one of their states ([`Hold`], the fade
//! probe's references), tells the streamer the history cuts of another session
//! ([`Driver::frame_cut`]), and carries the holes probe's test switch that draws no wall quads.
//! It mirrors `CubeWorld::frame` otherwise (clock, TAA cut distance, space factor, views) and
//! keeps its own map of the sink's chunks and of what they show; the world's own sink stays
//! empty, so a probe must [`Driver::shutdown`] before `CubeWorld::close`.

pub mod fade;
pub mod holes;
pub mod pop;
pub mod sight;
pub mod silhouette;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::face::Face;
use cp_core::math::{DAabb, DVec3, DVec4};
use cp_render::gpu::GpuContext;
use cp_render::voxel::{Camera, Fade, PreparedChunk, VoxelRenderer};
use cp_stream::{
    Display, FadeCmd, FamilyKind, FrameReport, GridFrame, GridView, Refusal, RefusedGroup,
    RenderSink, SinkCapacity, SinkChunk, SinkGroup, StreamFrame, StreamMode, ViewDesc, ViewKind,
    WallBits,
};
use cp_voxel::{CellEdit, EditReceipt};

use crate::cli::{ProbeArgs, ProbeKind};
use crate::json::Json;
use crate::scene::cube::{CubeCamera, CubeWorld, PRIMARY_VIEW, light};
use crate::scene::stream_glue::{SceneSink, SinkState, chunk_display};
use crate::shot::replay::DeterministicSettle;
use crate::{Failure, write_file};

/// Frames of 60 Hz per second: the clock of Deterministic mode.
const FRAME_RATE: u64 = 60;
/// Entering Deterministic mode moves the frame index on to a multiple of this (as
/// `CubeWorld::set_mode` does), so that cp-stream's periodic work keeps its phase.
const DETERMINISTIC_ALIGN: u64 = 64;
/// Most updates of a deterministic or inline settle ([`Driver::settle_deterministically`],
/// [`Driver::settle_inline`]): 60 s of the frame clock.
pub const MAX_SETTLE_UPDATES: u32 = 3_600;

/// What a probe measured: its report and the lines it prints.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeInfo {
    /// The measurements.
    pub report: Json,
    /// What to print, one line each.
    pub lines: Vec<String>,
    /// Where the report was written, if anywhere.
    pub path: Option<PathBuf>,
}

impl fmt::Display for ProbeInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write!(f, "{line}")?;
        }
        if let Some(path) = &self.path {
            write!(f, "\nwrote {}", path.display())?;
        }
        Ok(())
    }
}

/// Runs the probe of `args`.
///
/// # Errors
/// A [`Failure`] for GPU, world or file problems.
pub fn run(args: &ProbeArgs) -> Result<ProbeInfo, Failure> {
    let info = match args.kind {
        ProbeKind::Holes => holes::run(args)?,
        ProbeKind::Pop => pop::run(args)?,
        ProbeKind::Silhouette => silhouette::run(args)?,
        ProbeKind::Fade => fade::run(args)?,
    };
    finish(args, info)
}

/// Run G4 with the same four-session replay and measurement settings as the
/// universe commands. Validate the settings before opening any GPU session.
///
/// # Errors
/// A [`Failure`] for an unsupported probe, invalid settings or a replay or output error.
pub fn run_e5(
    args: &ProbeArgs,
    choice: &crate::universe::options::E5Settings,
) -> Result<ProbeInfo, Failure> {
    if args.kind != ProbeKind::Fade {
        return Err(Failure::new("the E5 probe renderer requires probe fade"));
    }
    let settings = crate::universe::measurement_settings(choice, Default::default())?;
    if settings.ray_tracing.enabled {
        return Err(Failure::new(
            "the E5 fade probe requires the raster renderer",
        ));
    }
    finish(args, fade::run_with_settings(args, Some(&settings))?)
}

fn finish(args: &ProbeArgs, mut info: ProbeInfo) -> Result<ProbeInfo, Failure> {
    if let Some(out) = &args.out {
        write_file(out, info.report.render().as_bytes())?;
        info.path = Some(out.clone());
    }
    Ok(info)
}

/// What the streamer shows of each chunk the sink holds, by the raw sink handle: the chunk's
/// key and the display the streamer gave it last (the scene shows [`displayed`] of it).
type Shown = BTreeMap<u64, (LodKey, Display)>;

/// What a session shows of a held family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shows {
    /// What the streamer asks for (the fade as it runs).
    Stream,
    /// The start state: the parent of a split, the children of a merge.
    Start,
    /// The end state: the children of a split, the parent of a merge.
    End,
}

/// A fading family whose members a [`Driver`]'s sink keeps in the scene after the streamer
/// removed them, until [`Driver::release`]. Unless it shows [`Shows::Stream`], the sink also
/// shows one side of the family instead of what the streamer asks for (the fade probe's
/// reference sessions): that side at full coverage, every other member and every chunk below
/// them hidden.
///
/// A session that shows a side also keeps the wall masks of the members, and the walls towards
/// the parent of every chunk that shares a face area with the parent's box, as they were when
/// the hold began ([`Frozen`]): while a ramp runs, the streamer's display set holds the parent
/// and the children (`cp-stream` walls.rs), so those masks close the borders of either side;
/// once the family ended they follow the end state alone and would open the borders of a start
/// state that the streamer no longer shows.
///
/// Sessions that replay the same stream and hold the same families at the same frames apply
/// the same scene operations in the same order (a held removal is delayed in all of them), so
/// their draw items keep one order; only the displays of the held members and their
/// neighbours differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hold {
    /// The family's parent.
    pub parent: LodKey,
    /// Split (start state: the parent) or merge (start state: the children).
    pub kind: FamilyKind,
    /// What the session shows of it.
    pub shows: Shows,
}

/// The wall masks a start state keeps, by chunk key (see [`Hold`]).
pub type Frozen = BTreeMap<LodKey, WallBits>;

impl Hold {
    /// True for the parent and every chunk below it.
    #[must_use]
    pub fn covers(&self, key: LodKey) -> bool {
        key == self.parent
            || (key.level < self.parent.level
                && key.ancestor_at(self.parent.level) == Some(self.parent))
    }

    /// The walls of a chunk outside the parent on the faces whose area it shares with the
    /// parent's box (none for a chunk that touches it at an edge or a corner only).
    #[must_use]
    pub fn facing(&self, key: LodKey) -> WallBits {
        if self.covers(key) {
            return WallBits::NONE;
        }
        let (a, b) = (key.aabb_voxels(), self.parent.aabb_voxels());
        let overlaps = |axis: usize| a.min[axis] < b.max[axis] && b.min[axis] < a.max[axis];
        let mut bits = WallBits::NONE;
        for (axis, positive, negative) in [
            (0, Face::PosX, Face::NegX),
            (1, Face::PosY, Face::NegY),
            (2, Face::PosZ, Face::NegZ),
        ] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            if !(overlaps(u) && overlaps(v)) {
                continue;
            }
            if a.max[axis] == b.min[axis] {
                bits = bits.with(positive);
            }
            if a.min[axis] == b.max[axis] {
                bits = bits.with(negative);
            }
        }
        bits
    }

    /// True for a chunk outside the parent that shares a face area with it.
    #[must_use]
    pub fn touches(&self, key: LodKey) -> bool {
        !self.facing(key).is_empty()
    }

    /// True when the session shows a side instead of the stream.
    #[must_use]
    pub fn shows_a_side(&self) -> bool {
        self.shows != Shows::Stream
    }

    /// True for the chunks whose display the hold changes.
    #[must_use]
    pub fn affects(&self, key: LodKey) -> bool {
        self.covers(key) || (self.shows_a_side() && self.touches(key))
    }

    /// True for the members of the start state: the parent of a split, the children of a merge.
    #[must_use]
    pub fn starts_with(&self, key: LodKey) -> bool {
        match self.kind {
            FamilyKind::Split => key == self.parent,
            FamilyKind::Merge => self.is_child(key),
        }
    }

    /// True for the members of the end state: the children of a split, the parent of a merge.
    #[must_use]
    pub fn ends_with(&self, key: LodKey) -> bool {
        match self.kind {
            FamilyKind::Split => self.is_child(key),
            FamilyKind::Merge => key == self.parent,
        }
    }

    /// True for the parent's eight children.
    fn is_child(&self, key: LodKey) -> bool {
        key.level + 1 == self.parent.level && self.covers(key)
    }

    /// True for the members of the side the session shows.
    #[must_use]
    pub fn shown_side(&self, key: LodKey) -> bool {
        match self.shows {
            Shows::Stream => false,
            Shows::Start => self.starts_with(key),
            Shows::End => self.ends_with(key),
        }
    }

    /// What the scene shows of a chunk whose streamer display is `display`, with the walls
    /// `frozen` kept for it, if any.
    #[must_use]
    pub fn display(&self, key: LodKey, display: Display, frozen: Option<WallBits>) -> Display {
        if !self.shows_a_side() || !self.affects(key) {
            return display;
        }
        if !self.covers(key) {
            // A neighbour keeps its walls towards the parent, the others follow the stream.
            let facing = self.facing(key).0;
            let kept = frozen.map_or(display.walls.0, |walls| walls.0);
            return Display {
                walls: WallBits((display.walls.0 & !facing) | (kept & facing)),
                ..display
            };
        }
        let fade = if self.shown_side(key) {
            FadeCmd::Full
        } else {
            FadeCmd::Hidden
        };
        Display {
            walls: frozen.unwrap_or(display.walls),
            fade,
            ..display
        }
    }

    /// What the scene shows of a covered chunk after the streamer removed it: the side the
    /// session shows, nothing otherwise.
    #[must_use]
    pub fn removed_display(
        &self,
        key: LodKey,
        display: Display,
        frozen: Option<WallBits>,
    ) -> Display {
        if self.shown_side(key) {
            Display {
                walls: frozen.unwrap_or(display.walls),
                fade: FadeCmd::Full,
                ..display
            }
        } else {
            Display {
                fade: FadeCmd::Hidden,
                ..display
            }
        }
    }
}

/// What the scene shows of a chunk of `key` whose streamer display is `display`: without walls
/// under the holes probe's test switch, and as the holds say.
fn displayed(
    no_walls: bool,
    holds: &[Hold],
    frozen: &Frozen,
    key: LodKey,
    display: Display,
) -> Display {
    let kept = frozen.get(&key).copied();
    let display = holds
        .iter()
        .fold(display, |display, hold| hold.display(key, display, kept));
    without_walls(no_walls, display)
}

/// `display` without its walls under the holes probe's test switch.
fn without_walls(no_walls: bool, display: Display) -> Display {
    if no_walls {
        Display {
            walls: WallBits::NONE,
            ..display
        }
    } else {
        display
    }
}

/// A chunk the streamer removed and a hold keeps in the scene: its sink handle and key.
type Deferred = Vec<(SinkChunk, LodKey)>;

/// The renderer's sink of the probes: WP-G's [`SceneSink`] over the probe's own
/// [`SinkState`], which with `no_walls` shows every chunk without its wall quads (the holes
/// probe's test switch: the cracks at LOD borders must then show) and applies the [`Hold`]s.
/// It records what the streamer shows ([`Shown`]) for [`Driver::isolate`] and the holds.
struct ProbeSink<'a> {
    inner: SceneSink<'a>,
    no_walls: bool,
    holds: &'a [Hold],
    frozen: &'a Frozen,
    shown: &'a mut Shown,
    deferred: &'a mut Deferred,
}

impl ProbeSink<'_> {
    /// What the scene shows of `key` for the streamer's `display`.
    fn as_shown(&self, key: LodKey, display: Display) -> Display {
        displayed(self.no_walls, self.holds, self.frozen, key, display)
    }

    /// The key of a held chunk.
    fn key_of(&self, id: SinkChunk) -> Option<LodKey> {
        self.shown.get(&id.0).map(|&(key, _)| key)
    }

    /// The hold that keeps `id` in the scene when the streamer removes it, if any.
    fn holding(&self, id: SinkChunk) -> Option<(Hold, LodKey, Display)> {
        let &(key, display) = self.shown.get(&id.0)?;
        let hold = *self.holds.iter().find(|hold| hold.covers(key))?;
        Some((hold, key, display))
    }

    /// Keeps the removed chunk `id` of `hold` in the scene (see [`Hold`]).
    fn defer(&mut self, id: SinkChunk, hold: Hold, key: LodKey, display: Display) {
        let kept = self.frozen.get(&key).copied();
        let shown = without_walls(self.no_walls, hold.removed_display(key, display, kept));
        if let Some(chunk) = self.inner.state.chunk(id)
            && let Err(error) = self.inner.scene.set_display(chunk, chunk_display(shown))
        {
            log::warn!("probe: cannot keep {key:?}: {error}");
        }
        self.shown.remove(&id.0);
        self.deferred.push((id, key));
    }
}

impl RenderSink<PreparedChunk> for ProbeSink<'_> {
    fn insert(
        &mut self,
        key: ChunkKey,
        mesh: PreparedChunk,
        display: Display,
    ) -> Result<SinkChunk, Refusal<PreparedChunk>> {
        let shown = self.as_shown(key.lod, display);
        let id = self.inner.insert(key, mesh, shown)?;
        self.shown.insert(id.0, (key.lod, display));
        Ok(id)
    }

    fn replace(
        &mut self,
        id: SinkChunk,
        mesh: PreparedChunk,
    ) -> Result<(), Refusal<PreparedChunk>> {
        self.inner.replace(id, mesh)
    }

    fn remove(&mut self, id: SinkChunk) {
        if let Some((hold, key, display)) = self.holding(id) {
            self.defer(id, hold, key, display);
            return;
        }
        self.inner.remove(id);
        self.shown.remove(&id.0);
    }

    fn set_display(&mut self, id: SinkChunk, display: Display) {
        let Some(key) = self.key_of(id) else {
            self.inner.set_display(id, display);
            return;
        };
        let shown = self.as_shown(key, display);
        self.inner.set_display(id, shown);
        if let Some(entry) = self.shown.get_mut(&id.0) {
            entry.1 = display;
        }
    }

    fn apply_group(
        &mut self,
        mut group: SinkGroup<PreparedChunk>,
    ) -> Result<Vec<SinkChunk>, RefusedGroup<PreparedChunk>> {
        // A refused group goes back unchanged, so the original displays and removals are kept.
        let inserted: Vec<Display> = group.inserts.iter().map(|(_, _, d)| *d).collect();
        let changed: Vec<Display> = group.displays.iter().map(|(_, d)| *d).collect();
        let removes = group.removes.clone();
        for insert in &mut group.inserts {
            insert.2 = self.as_shown(insert.0.lod, insert.2);
        }
        for change in &mut group.displays {
            if let Some(key) = self.key_of(change.0) {
                change.1 = self.as_shown(key, change.1);
            }
        }
        // Removals a hold keeps are taken out of the group and delayed after it applied.
        let held: Vec<SinkChunk> = removes
            .iter()
            .copied()
            .filter(|&id| self.holding(id).is_some())
            .collect();
        group.removes.retain(|id| !held.contains(id));
        let placed: Vec<(LodKey, Display)> = group
            .inserts
            .iter()
            .zip(&inserted)
            .map(|((key, _, _), display)| (key.lod, *display))
            .collect();
        let displays: Vec<(SinkChunk, Display)> = group
            .displays
            .iter()
            .map(|(id, _)| *id)
            .zip(changed.iter().copied())
            .collect();
        match self.inner.apply_group(group) {
            Ok(ids) => {
                for (id, entry) in ids.iter().zip(placed) {
                    self.shown.insert(id.0, entry);
                }
                for (id, display) in displays {
                    if let Some(entry) = self.shown.get_mut(&id.0) {
                        entry.1 = display;
                    }
                }
                for &id in &removes {
                    match self.holding(id) {
                        Some((hold, key, display)) if held.contains(&id) => {
                            self.defer(id, hold, key, display);
                        }
                        _ => {
                            self.shown.remove(&id.0);
                        }
                    }
                }
                Ok(ids)
            }
            Err(mut refused) => {
                for (insert, display) in refused.group.inserts.iter_mut().zip(inserted) {
                    insert.2 = display;
                }
                for (change, display) in refused.group.displays.iter_mut().zip(changed) {
                    change.1 = display;
                }
                refused.group.removes = removes;
                Err(refused)
            }
        }
    }

    fn is_resident(&self, id: SinkChunk) -> bool {
        self.inner.is_resident(id)
    }

    fn capacity(&self) -> SinkCapacity {
        self.inner.capacity()
    }
}

/// The chunks [`Driver::isolate`] hid in the renderer's scene, with their keys and the streamer
/// displays that [`Driver::restore`] shows again.
#[derive(Debug)]
#[must_use = "the hidden chunks stay hidden until Driver::restore shows them again"]
pub struct Isolated {
    hidden: Vec<(SinkChunk, LodKey, Display)>,
}

impl Isolated {
    /// Chunks hidden.
    #[must_use]
    pub fn len(&self) -> usize {
        self.hidden.len()
    }

    /// True when no chunk had to be hidden.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty()
    }
}

/// What [`Driver::settle_inline`] did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineSettle {
    /// Stream updates it ran.
    pub updates: u32,
    /// Whether the streamer reported itself settled (otherwise the updates ran out).
    pub settled: bool,
    /// The report of the last update.
    pub last: FrameReport,
    /// The most chunks held by the sink after one of its updates.
    pub resident_max: u32,
    /// Its updates in which a cap or the sink refused a split (`FrameReport::budget_limited`).
    pub budget_limited: u32,
}

/// Drives a [`CubeWorld`]'s streamer for the probes (see the module documentation).
#[derive(Debug)]
pub struct Driver {
    sink: SinkState,
    /// What the streamer shows of each held chunk.
    shown: Shown,
    /// The families [`Self::hold`] holds.
    holds: Vec<Hold>,
    /// The wall masks the start states keep.
    frozen: Frozen,
    /// Removed chunks the holds keep in the scene.
    deferred: Deferred,
    /// Index of the next stream frame.
    frame: u64,
    /// Clock of the last frame (ms).
    clock_ms: u32,
    /// Deterministic mode's first frame and its clock then.
    deterministic: Option<(u64, u32)>,
    receipts: Vec<EditReceipt>,
    started: Instant,
    /// LOD bias of the Primary view, `[1.0, 1.5]` (1.0 by default).
    pub lod_bias: f64,
    /// The holes probe's test switch: show every chunk without its wall quads.
    pub no_walls: bool,
    /// Every update is a TAA cut, so transitions switch instantly ([`Self::settle_inline`]).
    instant: bool,
}

impl Driver {
    /// A driver of `world`'s streamer, which must not have streamed a frame yet.
    #[must_use]
    pub fn new(world: &CubeWorld) -> Self {
        let mut sink = SinkState::new();
        sink.register_grid(world.grid(), world.cube().grid_offset);
        Self {
            sink,
            shown: Shown::new(),
            holds: Vec::new(),
            frozen: Frozen::new(),
            deferred: Deferred::new(),
            frame: 0,
            clock_ms: 0,
            deterministic: None,
            receipts: Vec::new(),
            started: Instant::now(),
            lod_bias: 1.0,
            no_walls: false,
            instant: false,
        }
    }

    /// The sink's map of the chunks the streamer holds.
    #[must_use]
    pub fn sink_state(&self) -> &SinkState {
        &self.sink
    }

    /// The clock of the last frame (ms).
    #[must_use]
    pub fn clock_ms(&self) -> u32 {
        self.clock_ms
    }

    /// Index of the next stream frame.
    #[must_use]
    pub fn frame_index(&self) -> u64 {
        self.frame
    }

    fn clock_for(&self, world: &CubeWorld, frame: u64) -> u32 {
        match (world.streamer().mode(), self.deterministic) {
            (StreamMode::Deterministic { .. } | StreamMode::Inline, Some((first, base))) => {
                let n = frame.saturating_sub(first);
                // The clock wraps like the renderer's (u32 milliseconds).
                base.wrapping_add((n.wrapping_mul(1000) / FRAME_RATE) as u32)
            }
            // The clock wraps after 49.7 days.
            _ => self.started.elapsed().as_millis() as u32,
        }
    }

    /// Changes the streamer's mode as `CubeWorld::set_mode` does: entering Deterministic mode
    /// starts its clock at 0 on the next multiple of 64 frames when no family fades.
    pub fn set_mode(&mut self, world: &mut CubeWorld, mode: StreamMode) {
        let before = world.streamer().mode();
        if before == mode {
            return;
        }
        if mode.is_reproducible() && !before.is_reproducible() {
            let base = if world.streamer().fading_families().is_empty() {
                self.frame = self.frame.div_ceil(DETERMINISTIC_ALIGN) * DETERMINISTIC_ALIGN;
                0
            } else {
                self.clock_ms
                    .wrapping_add(1000_u64.div_ceil(FRAME_RATE) as u32)
            };
            self.deterministic = Some((self.frame, base));
        } else if !mode.is_reproducible() {
            self.deterministic = None;
        }
        world.streamer_mut().set_mode(mode);
    }

    /// Applies `edits` to the world; the receipt goes to the streamer with the next frame.
    pub fn apply_edits(&mut self, world: &mut CubeWorld, edits: &[CellEdit]) {
        let receipt = world.apply_edits(edits);
        self.receipts.push(receipt);
    }

    // The inputs of one update; `cut` overrides the renderer's own TAA-cut test.
    #[allow(clippy::too_many_arguments)]
    fn update(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        camera: &CubeCamera,
        viewport: (u32, u32),
        frame: u64,
        receipts: &[EditReceipt],
        cut: Option<bool>,
    ) -> FrameReport {
        let clock_ms = self.clock_for(world, frame);
        self.clock_ms = clock_ms;
        renderer.set_clock_ms(clock_ms);
        let cube = world.cube();
        let altitude = light::altitude(cube.half_edge(), camera.position);
        renderer.set_taa_cut_distance(light::taa_cut_distance(altitude));
        renderer.set_space(
            light::space_factor(altitude, cube.atmosphere_height) as f32,
            light::cloud_opacity(altitude) as f32,
        );
        renderer.set_cube_body(light::cube_body(&light::LightBody {
            half_edge: cube.half_edge(),
            sea_level: cube.sea_level,
            atmosphere_height: cube.atmosphere_height,
        }));
        let render_camera = camera.render_camera();
        let viewport = (viewport.0.max(1), viewport.1.max(1));
        let taa_cut =
            self.instant || cut.unwrap_or_else(|| renderer.is_taa_cut(&render_camera, viewport));
        let views = [ViewDesc {
            id: PRIMARY_VIEW,
            kind: ViewKind::Primary,
            fov_y: camera.fov_y,
            aspect: f64::from(viewport.0) / f64::from(viewport.1),
            viewport_px: [viewport.0, viewport.1],
            lod_bias: self.lod_bias,
            priority_weight: 1.0,
        }];
        let grid_views = [GridView {
            view: PRIMARY_VIEW,
            eye: cube.body_to_lattice(camera.position),
            view_to_grid: camera.orientation,
            velocity: camera.velocity,
            up: world.up_at(camera.position),
            draw: true,
        }];
        let snapshot = Arc::clone(world.snapshot());
        let grids = [GridFrame {
            grid: world.grid(),
            snapshot: &snapshot,
            receipts,
            views: &grid_views,
        }];
        let input = StreamFrame {
            frame,
            clock_ms,
            taa_cut,
            views: &views,
            grids: &grids,
        };
        let mut sink = ProbeSink {
            inner: SceneSink::new(renderer.scene_mut(), &mut self.sink),
            no_walls: self.no_walls,
            holds: &self.holds,
            frozen: &self.frozen,
            shown: &mut self.shown,
            deferred: &mut self.deferred,
        };
        world.streamer_mut().update(&input, &mut sink)
    }

    /// Holds the family of `hold.parent` from now on (see [`Hold`]): the scene shows its
    /// members as the hold says at once, and the sink keeps the members the streamer removes
    /// until [`Self::release`]. A hold that shows the start state keeps the wall masks the
    /// streamer shows now for every chunk it affects.
    pub fn hold(&mut self, renderer: &mut VoxelRenderer, hold: Hold) {
        self.holds.retain(|known| known.parent != hold.parent);
        if hold.shows_a_side() {
            for &(key, display) in self.shown.values() {
                if hold.affects(key) {
                    self.frozen.entry(key).or_insert(display.walls);
                }
            }
        }
        self.holds.push(hold);
        self.show_again(renderer, hold);
    }

    /// Ends the hold of the family of `parent`: the chunks it kept leave the scene and the
    /// others show what the streamer gave them.
    pub fn release(&mut self, renderer: &mut VoxelRenderer, parent: LodKey) {
        let Some(at) = self.holds.iter().position(|hold| hold.parent == parent) else {
            return;
        };
        let hold = self.holds.remove(at);
        let holds = &self.holds;
        let (kept, others): (Deferred, Deferred) = std::mem::take(&mut self.deferred)
            .into_iter()
            .partition(|&(_, key)| hold.covers(key) && !holds.iter().any(|h| h.covers(key)));
        self.deferred = others;
        self.frozen
            .retain(|&key, _| !hold.affects(key) || holds.iter().any(|h| h.affects(key)));
        let mut sink = SceneSink::new(renderer.scene_mut(), &mut self.sink);
        for (id, _) in kept {
            sink.remove(id);
        }
        self.show_again(renderer, hold);
    }

    /// Chunks the holds keep in the scene after the streamer removed them.
    #[must_use]
    pub fn deferred(&self) -> usize {
        self.deferred.len()
    }

    /// Shows every held chunk whose display `hold` changes as the streamer and the current
    /// holds say.
    fn show_again(&mut self, renderer: &mut VoxelRenderer, hold: Hold) {
        let scene = renderer.scene_mut();
        for (&raw, &(key, display)) in &self.shown {
            if !hold.covers(key) && !hold.touches(key) {
                continue;
            }
            let Some(chunk) = self.sink.chunk(SinkChunk(raw)) else {
                continue;
            };
            let shown = displayed(self.no_walls, &self.holds, &self.frozen, key, display);
            if let Err(error) = scene.set_display(chunk, chunk_display(shown)) {
                log::warn!("probe: cannot show {key:?}: {error}");
            }
        }
    }

    /// Runs the stream for the next frame of `camera` into an output of `viewport` pixels
    /// (before `VoxelRenderer::render`), with the edit receipts since the last frame.
    pub fn frame(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        camera: &CubeCamera,
        viewport: (u32, u32),
    ) -> FrameReport {
        let frame = self.frame;
        self.frame += 1;
        let receipts = std::mem::take(&mut self.receipts);
        self.update(world, renderer, camera, viewport, frame, &receipts, None)
    }

    /// [`Self::frame`] that tells the streamer whether the frame cuts the TAA history from
    /// `cut` instead of the renderer: sessions that render without temporal anti-aliasing
    /// replay the stream of one that renders with it (the fade probe).
    pub fn frame_cut(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        camera: &CubeCamera,
        viewport: (u32, u32),
        cut: bool,
    ) -> FrameReport {
        let frame = self.frame;
        self.frame += 1;
        let receipts = std::mem::take(&mut self.receipts);
        self.update(
            world,
            renderer,
            camera,
            viewport,
            frame,
            &receipts,
            Some(cut),
        )
    }

    /// Repeats the update of the last frame index: cp-stream then applies only the cuts set
    /// by `Streamer::force_cut` (the pop probe).
    pub fn repeat(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        camera: &CubeCamera,
        viewport: (u32, u32),
    ) -> FrameReport {
        let frame = self.frame.saturating_sub(1);
        self.update(world, renderer, camera, viewport, frame, &[], None)
    }

    /// Streams `camera` in Inline mode (every job runs inside the update, results apply in key
    /// order, the view keeps [`Self::lod_bias`]) until the streamer is settled or `max_updates`
    /// have run, every upload flushed at once; the stream stays in Inline mode. Every update
    /// of the settle tells the streamer that the frame cuts the TAA history, so that
    /// transitions switch instantly as in Settle mode (the probes render no TAA history, and
    /// nothing is rendered while it settles); with fading transitions, families that wait for
    /// room under the in-frustum cap pile up at a standing camera and the cut never settles.
    /// Everything it does is a function of the frame index, so the cut it ends with is the same
    /// in every run (the silhouette probe; Settle mode uses every worker, but its cut depends
    /// on the order in which the workers finish where the caps bind).
    pub fn settle_inline(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        camera: &CubeCamera,
        viewport: (u32, u32),
        max_updates: u32,
    ) -> InlineSettle {
        self.set_mode(world, StreamMode::Inline);
        self.instant = true;
        let mut last = FrameReport::default();
        let (mut resident_max, mut budget_limited) = (0, 0);
        for update in 1..=max_updates {
            last = self.frame(world, renderer, camera, viewport);
            resident_max = last.resident.max(resident_max);
            budget_limited += u32::from(last.budget_limited);
            renderer.scene_mut().flush_all_uploads(gpu);
            if world.streamer().is_settled() {
                self.instant = false;
                return InlineSettle {
                    updates: update,
                    settled: true,
                    last,
                    resident_max,
                    budget_limited,
                };
            }
        }
        self.instant = false;
        log::warn!(
            "probe: the stream did not report settled within {max_updates} inline updates ({} \
             resident, {} open and {} preparing families)",
            last.resident,
            last.open_families,
            last.preparing_families
        );
        InlineSettle {
            updates: max_updates,
            settled: false,
            last,
            resident_max,
            budget_limited,
        }
    }

    /// Settles `camera` in Deterministic mode: updates until the streamer is settled or
    /// `max_updates` have run, every upload flushed at once; the stream stays in Deterministic
    /// mode. Settle mode would apply results in the order the workers finish them and leave
    /// timing-dependent state behind (memory-cache contents), which a deterministic replay then
    /// inherits; this start is the same in every run, settled or not (with fading transitions
    /// some cuts never report settled; running out of updates is logged).
    pub fn settle_deterministically(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        camera: &CubeCamera,
        viewport: (u32, u32),
        max_updates: u32,
    ) -> DeterministicSettle {
        self.settle_deterministically_with(
            world,
            renderer,
            gpu,
            camera,
            viewport,
            max_updates,
            |_, _| {},
        )
    }

    /// [`Self::settle_deterministically`] that calls `after_update` with the world and the
    /// update's frame index right after every update (the holes probe counts the invariant
    /// failures of the settle there).
    // The inputs of `settle_deterministically` and the callback.
    #[allow(clippy::too_many_arguments)]
    pub fn settle_deterministically_with(
        &mut self,
        world: &mut CubeWorld,
        renderer: &mut VoxelRenderer,
        gpu: &GpuContext,
        camera: &CubeCamera,
        viewport: (u32, u32),
        max_updates: u32,
        mut after_update: impl FnMut(&CubeWorld, u64),
    ) -> DeterministicSettle {
        self.set_mode(world, StreamMode::DETERMINISTIC);
        for update in 1..=max_updates {
            let report = self.frame(world, renderer, camera, viewport);
            after_update(world, report.frame);
            renderer.scene_mut().flush_all_uploads(gpu);
            if world.streamer().is_settled() {
                return DeterministicSettle {
                    updates: update,
                    settled: true,
                };
            }
        }
        log::warn!(
            "probe: the stream did not report settled within {max_updates} deterministic \
             updates; going on"
        );
        DeterministicSettle {
            updates: max_updates,
            settled: false,
        }
    }

    /// Hides every chunk the streamer holds whose key is not in `keep`, in the renderer's
    /// scene only (the streamer does not notice), so that the next image shows `keep` alone;
    /// [`Self::restore`] shows them again exactly as before, which must happen before the next
    /// stream update. The pop probe's family-only images: where a full image and the
    /// family-only image of the same cut have the same depth, the family is in front.
    pub fn isolate(&mut self, renderer: &mut VoxelRenderer, keep: &[LodKey]) -> Isolated {
        let scene = renderer.scene_mut();
        let mut hidden = Vec::new();
        for (&raw, &(key, display)) in &self.shown {
            let shown = displayed(self.no_walls, &self.holds, &self.frozen, key, display);
            if keep.contains(&key) || shown.fade == FadeCmd::Hidden {
                continue;
            }
            let id = SinkChunk(raw);
            let Some(chunk) = self.sink.chunk(id) else {
                continue;
            };
            match scene.set_fade(chunk, Fade::HIDDEN) {
                Ok(()) => hidden.push((id, key, display)),
                Err(error) => log::warn!("probe: cannot hide {key:?}: {error}"),
            }
        }
        Isolated { hidden }
    }

    /// Shows the chunks [`Self::isolate`] hid as they were shown before.
    pub fn restore(&mut self, renderer: &mut VoxelRenderer, isolated: Isolated) {
        let scene = renderer.scene_mut();
        for (id, key, display) in isolated.hidden {
            let Some(chunk) = self.sink.chunk(id) else {
                continue;
            };
            let shown = displayed(self.no_walls, &self.holds, &self.frozen, key, display);
            if let Err(error) = scene.set_display(chunk, chunk_display(shown)) {
                log::warn!("probe: cannot show {id:?} again: {error}");
            }
        }
    }

    /// Ends every hold and removes every chunk the streamer holds from the renderer and stops
    /// its production; call before `CubeWorld::close`.
    pub fn shutdown(&mut self, world: &mut CubeWorld, renderer: &mut VoxelRenderer) {
        let parents: Vec<LodKey> = self.holds.iter().map(|hold| hold.parent).collect();
        for parent in parents {
            self.release(renderer, parent);
        }
        let frozen = Frozen::new();
        let mut sink = ProbeSink {
            inner: SceneSink::new(renderer.scene_mut(), &mut self.sink),
            no_walls: false,
            holds: &[],
            frozen: &frozen,
            shown: &mut self.shown,
            deferred: &mut self.deferred,
        };
        world.streamer_mut().shutdown(&mut sink);
    }
}

/// The focal length in pixels of `camera` on an output `height` pixels high.
#[must_use]
pub fn focal_px(camera: &Camera, height: u32) -> f64 {
    0.5 * f64::from(height) / (0.5 * f64::from(camera.fov_y)).tan()
}

/// The unit direction (render frame) of the ray through the centre of pixel `(x, y)` (row 0
/// at the top) of an output of `size`, without jitter.
#[must_use]
pub fn pixel_ray(camera: &Camera, size: (u32, u32), x: u32, y: u32) -> DVec3 {
    ray_through(camera, size, f64::from(x) + 0.5, f64::from(y) + 0.5)
}

/// The unit direction (render frame) of the ray through the image point `(px, py)` (pixels
/// from the top-left corner of an output of `size`; pixel `(x, y)` covers `[x, x + 1) ×
/// [y, y + 1)`), without jitter.
#[must_use]
pub fn ray_through(camera: &Camera, size: (u32, u32), px: f64, py: f64) -> DVec3 {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let tan = (0.5 * f64::from(camera.fov_y)).tan();
    let ndc_x = 2.0 * px / width - 1.0;
    let ndc_y = 1.0 - 2.0 * py / height;
    let view = DVec3::new(ndc_x * tan * width / height, ndc_y * tan, -1.0);
    (camera.orientation * view).normalize()
}

/// The enclosed background pixels of one check image and which of them the line of sight
/// reaches through cutout geometry ([`enclosed_with_cutout`]); one flag per pixel each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnclosedSplit {
    /// Background pixels the image border cannot reach through background pixels.
    pub enclosed: Vec<bool>,
    /// Pixels that a fragment covers in the Overdraw view of the same frame; empty when the
    /// image has no enclosed pixel (the view is then not rendered).
    pub cutout: Vec<bool>,
}

impl EnclosedSplit {
    /// Enclosed pixels whose line of sight passed through cutout geometry.
    #[must_use]
    pub fn cutout_pixels(&self) -> usize {
        self.enclosed
            .iter()
            .zip(&self.cutout)
            .filter(|&(&enclosed, &cutout)| enclosed && cutout)
            .count()
    }
}

/// The enclosed background pixels of the frame just rendered (`depth`: its read-back, with
/// the uniform dither threshold still set) and the ones among them whose line of sight passed
/// through cutout (leaf) geometry, which STREAMING.md §14 K3 excludes from A1's holes.
///
/// When there is an enclosed pixel, the same frame (camera, sun, threshold) is rendered again
/// in the Overdraw view and read back, and the view selected before is restored. That view
/// counts every front face the fade keeps, without depth test and without the alpha test of
/// the cutout pipeline (`fs_overdraw`). A background pixel of the depth image has no opaque or
/// fluid front face on its line of sight (it would have written depth), so a fragment that
/// covers it in the Overdraw view is an alpha-tested cutout fragment whose texel let the sky
/// through: the line of sight passed through cutout geometry. A crack shows no front face at
/// all (only the back faces behind it, which neither view draws) and stays a hole.
///
/// # Errors
/// A [`Failure`] when the view cannot be switched, the frame cannot be rendered or its image
/// cannot be read back.
pub fn enclosed_with_cutout(
    session: &mut crate::bench::stream::CubeSession,
    camera: &CubeCamera,
    sun: crate::scene::cube::SunAt,
    depth: &cp_render::voxel::DepthImage,
) -> Result<EnclosedSplit, Failure> {
    let enclosed =
        crate::metrics::enclosed_background_mask(&depth.depth, depth.width, depth.height);
    if !enclosed.iter().any(|&pixel| pixel) {
        return Ok(EnclosedSplit {
            enclosed,
            cutout: Vec::new(),
        });
    }
    let view = session.renderer.debug_view().current();
    session
        .renderer
        .debug_view_mut()
        .select(cp_render::debug_view::DebugView::Overdraw)
        .map_err(|error| Failure::new(error.to_string()))?;
    let rendered = session.render(camera, sun).and_then(|_| {
        session
            .renderer
            .wait_for_gpu(&session.gpu)
            .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
        session
            .target
            .capture_image(&session.gpu)
            .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))
    });
    session
        .renderer
        .debug_view_mut()
        .select(view)
        .map_err(|error| Failure::new(error.to_string()))?;
    let image = rendered?;
    Ok(EnclosedSplit {
        enclosed,
        cutout: crate::metrics::overdrawn_mask(&image.pixels),
    })
}

/// The distance along the view axis (m) of a reversed-Z depth: `Z_NEAR / depth`.
#[must_use]
pub fn view_depth(depth: f32) -> f64 {
    f64::from(cp_core::math::Z_NEAR) / f64::from(depth)
}

/// The render-frame point of pixel `(x, y)` with reversed-Z depth `depth` (> 0).
#[must_use]
pub fn unproject(camera: &Camera, size: (u32, u32), x: u32, y: u32, depth: f32) -> DVec3 {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let tan = (0.5 * f64::from(camera.fov_y)).tan();
    let ndc_x = 2.0 * (f64::from(x) + 0.5) / width - 1.0;
    let ndc_y = 1.0 - 2.0 * (f64::from(y) + 0.5) / height;
    let along = view_depth(depth);
    let view = DVec3::new(ndc_x * tan * width / height, ndc_y * tan, -1.0) * along;
    camera.position + camera.orientation * view
}

/// The ray parameter at which the ray from `origin` along `direction` enters `aabb` (0 when it
/// starts inside), `None` when it misses: the slab test.
#[must_use]
pub fn ray_box(origin: DVec3, direction: DVec3, aabb: &DAabb) -> Option<f64> {
    let mut near = 0.0_f64;
    let mut far = f64::INFINITY;
    for axis in 0..3 {
        let (o, d) = (origin[axis], direction[axis]);
        let (lo, hi) = (aabb.min[axis], aabb.max[axis]);
        if d.abs() < 1e-300 {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo - o) / d, (hi - o) / d);
        let (enter, exit) = if a < b { (a, b) } else { (b, a) };
        near = near.max(enter);
        far = far.min(exit);
        if near > far {
            return None;
        }
    }
    Some(near)
}

/// True when the box `aabb` (render frame) may be in view of `camera` on an output of `size`:
/// not all eight corners lie beyond one clip plane, or behind the near plane.
#[must_use]
pub fn box_in_view(camera: &Camera, size: (u32, u32), aabb: &DAabb) -> bool {
    let aspect = size.0 as f32 / size.1.max(1) as f32;
    let to_clip = camera.frame_to_clip(aspect);
    let corners: Vec<DVec4> = (0..8)
        .map(|corner| {
            let point = DVec3::new(
                if corner & 1 == 0 {
                    aabb.min.x
                } else {
                    aabb.max.x
                },
                if corner & 2 == 0 {
                    aabb.min.y
                } else {
                    aabb.max.y
                },
                if corner & 4 == 0 {
                    aabb.min.z
                } else {
                    aabb.max.z
                },
            );
            to_clip * point.extend(1.0)
        })
        .collect();
    let near = f64::from(cp_core::math::Z_NEAR);
    let outside: [fn(&DVec4) -> bool; 4] =
        [|c| c.x > c.w, |c| c.x < -c.w, |c| c.y > c.w, |c| c.y < -c.w];
    if corners.iter().all(|c| c.w < near) {
        return false;
    }
    // Corners behind the eye flip the side tests, so only boxes wholly in front use them.
    if corners.iter().all(|c| c.w > 0.0) {
        return !outside.iter().any(|test| corners.iter().all(test));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::DQuat;

    fn camera() -> Camera {
        Camera {
            position: DVec3::new(1.0, 2.0, 3.0),
            orientation: DQuat::from_rotation_y(0.3),
            fov_y: std::f32::consts::FRAC_PI_3,
        }
    }

    #[test]
    fn pixels_unproject_onto_their_rays() {
        let camera = camera();
        let size = (64, 36);
        for (x, y) in [(0, 0), (31, 17), (63, 35), (10, 30)] {
            let depth = 0.004_f32;
            let point = unproject(&camera, size, x, y, depth);
            let ray = pixel_ray(&camera, size, x, y);
            let offset = point - camera.position;
            assert!(offset.normalize().dot(ray) > 1.0 - 1e-12);
            // The view depth is Z_NEAR / depth.
            let forward = camera.orientation * DVec3::NEG_Z;
            assert!((offset.dot(forward) - view_depth(depth)).abs() < 1e-9);
            // And the point projects back onto the pixel.
            let clip = camera.frame_to_clip(64.0 / 36.0) * point.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            let px = (ndc.x + 1.0) * 0.5 * 64.0;
            let py = (1.0 - ndc.y) * 0.5 * 36.0;
            assert!((px - (f64::from(x) + 0.5)).abs() < 1e-4, "{px}");
            assert!((py - (f64::from(y) + 0.5)).abs() < 1e-4, "{py}");
            assert!((clip.z / clip.w - f64::from(depth)).abs() < 1e-6);
        }
        assert!((focal_px(&camera, 1080) - 935.307).abs() < 1e-3);
    }

    #[test]
    fn holds_show_one_side_of_a_family_and_keep_the_walls_towards_it() {
        use cp_core::math::IVec3;
        // The parent covers x 512..640, y -256..-128, z 896..1024.
        let parent = LodKey::new(2, IVec3::new(4, -2, 7));
        let children = parent.children();
        let grandchild = children[5].children()[2];
        let beside = LodKey::new(2, IVec3::new(5, -2, 7));
        let corner = LodKey::new(2, IVec3::new(5, -1, 8));
        let coarse_below = LodKey::new(3, IVec3::new(2, -2, 3));
        let split = |shows| Hold {
            parent,
            kind: FamilyKind::Split,
            shows,
        };
        // Coverage and the faces shared with the parent's box.
        let hold = split(Shows::Start);
        assert!(hold.covers(parent) && hold.covers(children[3]) && hold.covers(grandchild));
        assert!(!hold.covers(beside) && !hold.covers(coarse_below));
        assert_eq!(hold.facing(beside), WallBits::of(Face::NegX));
        assert_eq!(hold.facing(corner), WallBits::NONE);
        assert!(!hold.touches(corner) && hold.touches(beside));
        // The coarser chunk below holds the parent's whole -Y face.
        assert!(coarse_below.aabb_voxels().max.y == parent.aabb_voxels().min.y);
        assert_eq!(hold.facing(coarse_below), WallBits::of(Face::PosY));
        // Start of a split: the parent full with its walls kept, everything below it hidden.
        let ramp = Display {
            walls: WallBits::of(Face::PosZ),
            fade: FadeCmd::Ramp {
                role: cp_stream::FadeRole::Parent,
                ramp: cp_stream::FadeRamp::Up,
                start_level: 0,
                start_ms: 100,
                duration_ms: 250,
            },
            debug: 0,
        };
        let kept = Some(WallBits::ALL);
        let shown = hold.display(parent, ramp, kept);
        assert_eq!((shown.fade, shown.walls), (FadeCmd::Full, WallBits::ALL));
        assert_eq!(hold.display(children[0], ramp, kept).fade, FadeCmd::Hidden);
        assert_eq!(hold.display(grandchild, ramp, None).fade, FadeCmd::Hidden);
        // The end of a split shows the children; the stream shows what it asks for.
        let end = split(Shows::End);
        assert_eq!(end.display(children[0], ramp, None).fade, FadeCmd::Full);
        assert_eq!(end.display(parent, ramp, None).fade, FadeCmd::Hidden);
        assert_eq!(split(Shows::Stream).display(parent, ramp, kept), ramp);
        // A neighbour keeps only its wall towards the parent; its other walls follow.
        let neighbour = Display {
            walls: WallBits::of(Face::PosY),
            fade: FadeCmd::Full,
            debug: 0,
        };
        let kept = Some(WallBits::of(Face::NegX).with(Face::NegZ));
        let shown = hold.display(beside, neighbour, kept);
        assert_eq!(shown.walls, WallBits::of(Face::PosY).with(Face::NegX));
        assert_eq!(shown.fade, FadeCmd::Full);
        // A merge starts with the children and ends with the parent.
        let merge = Hold {
            parent,
            kind: FamilyKind::Merge,
            shows: Shows::Start,
        };
        assert!(merge.starts_with(children[7]) && !merge.starts_with(grandchild));
        assert!(merge.ends_with(parent) && !merge.ends_with(children[7]));
        // Removed members of the shown side stay; the others leave the image.
        assert_eq!(hold.removed_display(parent, ramp, None).fade, FadeCmd::Full);
        assert_eq!(
            end.removed_display(parent, ramp, None).fade,
            FadeCmd::Hidden
        );
        assert_eq!(
            split(Shows::Stream)
                .removed_display(parent, ramp, None)
                .fade,
            FadeCmd::Hidden
        );
    }

    #[test]
    fn rays_enter_boxes_where_the_slabs_say() {
        let aabb = DAabb::new(DVec3::new(1.0, -1.0, -1.0), DVec3::new(3.0, 1.0, 1.0));
        assert_eq!(ray_box(DVec3::ZERO, DVec3::X, &aabb), Some(1.0));
        assert_eq!(ray_box(DVec3::ZERO, DVec3::NEG_X, &aabb), None);
        assert_eq!(
            ray_box(DVec3::new(2.0, 0.0, 0.0), DVec3::X, &aabb),
            Some(0.0)
        );
        assert_eq!(ray_box(DVec3::new(0.0, 2.0, 0.0), DVec3::X, &aabb), None);
        // From (0, −1.5, 0) along the diagonal the ray enters through the face x = 1 at
        // (1, −0.5, 0), √2 along it (the y slab is entered earlier, at √2 / 2).
        let diagonal = DVec3::new(1.0, 1.0, 0.0).normalize();
        let hit = ray_box(DVec3::new(0.0, -1.5, 0.0), diagonal, &aabb).expect("a hit");
        assert!((hit - 2.0_f64.sqrt()).abs() < 1e-12, "{hit}");
    }

    #[test]
    fn boxes_in_view_follow_the_frustum() {
        let camera = Camera::look_at(DVec3::ZERO, DVec3::NEG_Z, DVec3::Y, 1.0);
        let size = (100, 100);
        let ahead = DAabb::new(DVec3::new(-1.0, -1.0, -11.0), DVec3::new(1.0, 1.0, -9.0));
        let behind = DAabb::new(DVec3::new(-1.0, -1.0, 9.0), DVec3::new(1.0, 1.0, 11.0));
        let aside = DAabb::new(DVec3::new(50.0, -1.0, -11.0), DVec3::new(52.0, 1.0, -9.0));
        let around = DAabb::new(DVec3::splat(-5.0), DVec3::splat(5.0));
        assert!(box_in_view(&camera, size, &ahead));
        assert!(!box_in_view(&camera, size, &behind));
        assert!(!box_in_view(&camera, size, &aside));
        assert!(box_in_view(&camera, size, &around));
    }
}
