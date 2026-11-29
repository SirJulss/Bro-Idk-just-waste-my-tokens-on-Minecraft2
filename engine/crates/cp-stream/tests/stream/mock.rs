//! Test doubles: an analytic cube world, a mock producer behind the internal seam, a recording
//! sink with random residency delays, and a harness that drives a streamer frame by frame.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use cp_core::block::{BlockFlags, BlockRender, LodClass, LodInfo, RenderClass};
use cp_core::coords::{CHUNK_SIZE, ChunkKey, LodKey};
use cp_core::face::{Face, Orientation};
use cp_core::hash::Rng;
use cp_core::ids::{BlockStateId, BodyId, GridId, MaterialId};
use cp_core::math::{DMat3, DQuat, DVec3, IAabb, IVec3};
use cp_mesh::{ChunkMesh, Layer, MeshInput, MeshTables, Mesher, storage_slot};
use cp_stream::seam::{
    BuildKind, BuildMs, BuildOutcome, BuildRequest, BuildResult, BuildSource, CachedMesh,
    MeshSummary, Produce, ProduceStats,
};
use cp_stream::{
    CubeFrame, Display, FrameReport, GridDesc, GridFrame, GridView, MeshBackend, Refusal,
    RefusalReason, RefusedGroup, RenderSink, RootSet, SinkCapacity, SinkChunk, SinkGroup,
    StreamConfig, StreamFrame, StreamMode, StreamTables, Streamer, ViewDesc, ViewId, ViewKind,
    WallBits,
};
use cp_voxel::{
    BaseSource, Cancelled, CellEdit, EditReceipt, GeneratorIdentity, NodeClass, SourceShape,
    VoxelSnapshot, VoxelTables, VoxelWorld, WorldConfig, region_volume,
};

/// The stone state of the test tables.
pub const STONE: BlockStateId = BlockStateId(1);

// -------------------------------------------------------------------------------------------
// The analytic world
// -------------------------------------------------------------------------------------------

/// A cube of stone around `centre` (lattice voxels): a cell is stone iff its centre `c`
/// satisfies `|c − centre| < half` on every axis. Exact classes; the shape is declared or not.
pub struct CubeSource {
    identity: GeneratorIdentity,
    centre: IVec3,
    half: i32,
    declare: bool,
}

impl CubeSource {
    pub fn new(centre: IVec3, half: i32, declare: bool) -> Self {
        Self {
            identity: GeneratorIdentity {
                key: "test:cube".into(),
                version: 1,
                seed: u64::from(half.unsigned_abs()),
                macro_hash: 0,
            },
            centre,
            half,
            declare,
        }
    }

    /// Doubled cell centres of `key` along `axis`: first, last (both inclusive), step.
    fn span(key: LodKey, axis: usize) -> (i64, i64) {
        let cell = i64::from(key.cell_size());
        let first = i64::from(key.pos[axis]) * i64::from(CHUNK_SIZE);
        ((2 * first + 1) * cell, (2 * (first + 31) + 1) * cell)
    }

    fn inside(&self, axis: usize, doubled: i64) -> bool {
        let c = 2 * i64::from(self.centre[axis]);
        let h = 2 * i64::from(self.half);
        c - h < doubled && doubled < c + h
    }
}

impl BaseSource for CubeSource {
    fn identity(&self) -> &GeneratorIdentity {
        &self.identity
    }

    fn fill(
        &self,
        level: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        _cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        assert_eq!(out.len(), region_volume(region));
        let cell = i64::from(1_i32 << level);
        let mut i = 0;
        for y in region.min.y..region.max.y {
            for z in region.min.z..region.max.z {
                for x in region.min.x..region.max.x {
                    let stone = [x, y, z]
                        .iter()
                        .enumerate()
                        .all(|(axis, &k)| self.inside(axis, (2 * i64::from(k) + 1) * cell));
                    out[i] = if stone { STONE } else { BlockStateId::AIR };
                    i += 1;
                }
            }
        }
        Ok(())
    }

    fn classify(&self, key: LodKey) -> NodeClass {
        let mut all = true;
        for axis in 0..3 {
            let (first, last) = Self::span(key, axis);
            let c = 2 * i64::from(self.centre[axis]);
            let h = 2 * i64::from(self.half);
            let none = last <= c - h || first >= c + h;
            if none {
                return NodeClass::Empty;
            }
            all &= self.inside(axis, first) && self.inside(axis, last);
        }
        if all {
            NodeClass::Opaque
        } else {
            NodeClass::Mixed
        }
    }

    fn subtree_empty(&self, key: LodKey) -> bool {
        let b = key.aabb_voxels();
        (0..3).any(|axis| {
            b.max[axis] <= self.centre[axis] - self.half
                || b.min[axis] >= self.centre[axis] + self.half
        })
    }

    fn shape(&self) -> Option<SourceShape> {
        self.declare.then(|| SourceShape {
            core: IAabb::new(
                self.centre - IVec3::splat(self.half - 1),
                self.centre + IVec3::splat(self.half - 1),
            ),
            hull: IAabb::new(
                self.centre - IVec3::splat(self.half),
                self.centre + IVec3::splat(self.half),
            ),
        })
    }
}

/// The two-state tables of the test world.
pub fn tables() -> VoxelTables {
    VoxelTables::new(
        Arc::from([BlockFlags::empty(), BlockFlags::SOLID | BlockFlags::OPAQUE]),
        Arc::from([
            LodInfo::EMPTY,
            LodInfo {
                class: LodClass::Solid,
                proxy: STONE,
            },
        ]),
    )
}

/// The stream tables of the test world.
pub fn stream_tables() -> StreamTables {
    StreamTables {
        flags: Arc::from([BlockFlags::empty(), BlockFlags::SOLID | BlockFlags::OPAQUE]),
        render: Arc::from([BlockRender::NONE, stone_render()]),
        cull_group: Arc::from([0_u16, 0]),
        state_keys: Arc::from([Box::<str>::from("test:air"), Box::from("test:stone")]),
        content_hash: 7,
    }
}

/// A test world: the cube and its grid description.
#[derive(Clone, Copy, Debug)]
pub struct WorldSpec {
    pub centre: IVec3,
    pub half: i32,
    pub root_level: u8,
    pub declare_shape: bool,
    pub cube_frame: bool,
}

impl WorldSpec {
    /// A 2 km cube off the lattice origin, roots at level 6 (`[-2048, 2048)³`).
    pub fn small() -> Self {
        Self {
            centre: IVec3::new(37, -23, 11),
            half: 1000,
            root_level: 6,
            declare_shape: true,
            cube_frame: true,
        }
    }

    pub fn world(&self) -> VoxelWorld {
        let source = CubeSource::new(self.centre, self.half, self.declare_shape);
        VoxelWorld::new(
            Arc::new(source),
            tables(),
            WorldConfig::for_root_level(self.root_level),
        )
    }

    pub fn desc(&self, grid: GridId) -> GridDesc {
        GridDesc {
            grid,
            roots: RootSet::body(self.root_level),
            cache_salt: Some(99),
            cube: self.cube_frame.then(|| CubeFrame {
                centre: self.centre.as_dvec3(),
                half_edge: f64::from(self.half),
            }),
        }
    }

    /// A point `height` m above the +Z face at face-local `(a, b)` (m from the face centre).
    pub fn above(&self, a: f64, b: f64, height: f64) -> DVec3 {
        self.centre.as_dvec3() + DVec3::new(a, b, f64::from(self.half) + height)
    }

    /// True when the centre of local cell `local` (may be −1 or 32) of `key` on `axis` lies
    /// inside the cube on that axis.
    pub fn inside_at(&self, key: LodKey, axis: usize, local: i32) -> bool {
        let cell = i64::from(key.cell_size());
        let k = i64::from(key.pos[axis]) * i64::from(CHUNK_SIZE) + i64::from(local);
        let doubled = (2 * k + 1) * cell;
        let c = 2 * i64::from(self.centre[axis]);
        let h = 2 * i64::from(self.half);
        c - h < doubled && doubled < c + h
    }

    /// Unit up at `eye`: the dominant axis away from the centre.
    pub fn up(&self, eye: DVec3) -> DVec3 {
        let q = eye - self.centre.as_dvec3();
        Face::from_dominant_axis(q).normal().as_dvec3()
    }
}

// -------------------------------------------------------------------------------------------
// Mock meshes and the build outcome
// -------------------------------------------------------------------------------------------

/// What the mock backend "prepares".
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MockMesh {
    pub key: ChunkKey,
    pub rev: u64,
    pub bytes: u64,
    /// Regular quads (0 for a walls-only mesh), so the sink can tell what draws.
    pub regular: u32,
}

/// The backend of the tests.
pub struct MockBackend;

impl MeshBackend for MockBackend {
    type Mesh = MockMesh;

    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<MockMesh, String> {
        Ok(MockMesh {
            key,
            rev: 0,
            bytes: 8 * mesh.quads.len() as u64,
            regular: mesh.quads.len() as u32,
        })
    }

    fn bytes(mesh: &MockMesh) -> u64 {
        mesh.bytes
    }
}

/// The analytic summary of an unedited chunk of the cube world, exact: the stone cells of a
/// chunk form a box S; a face of S inside the chunk, or on the chunk boundary with air beyond,
/// gives regular quads; a face of S on the boundary with stone beyond gives wall quads.
fn analytic_summary(spec: &WorldSpec, key: LodKey) -> Option<(NodeClass, MeshSummary)> {
    let mut ranges = [(0_i32, 0_i32); 3];
    for (axis, range) in ranges.iter_mut().enumerate() {
        let inside: Vec<i32> = (0..32).filter(|&k| spec.inside_at(key, axis, k)).collect();
        *range = (*inside.first()?, *inside.last()?);
    }
    let full = ranges.iter().all(|&(lo, hi)| lo == 0 && hi == 31);
    let class = if full {
        NodeClass::Opaque
    } else {
        NodeClass::Mixed
    };
    let mut regular = 0_u32;
    let mut walls = 0_u8;
    for face in Face::ALL {
        let axis = face.axis();
        let (lo, hi) = ranges[axis];
        let touches = if face.is_negative() {
            lo == 0
        } else {
            hi == 31
        };
        let beyond = if face.is_negative() { -1 } else { 32 };
        if touches && spec.inside_at(key, axis, beyond) {
            walls |= 1 << storage_slot(face);
        } else {
            regular += 1;
        }
    }
    let bounds = [
        [ranges[0].0 as u8, ranges[1].0 as u8, ranges[2].0 as u8],
        [ranges[0].1 as u8, ranges[1].1 as u8, ranges[2].1 as u8],
    ];
    Some((
        class,
        MeshSummary {
            quads: regular + walls.count_ones(),
            regular_quads: regular,
            wall_faces: walls,
            bounds: Some(bounds),
            solid_faces: analytic_solid_faces(&ranges),
        },
    ))
}

/// `MeshSummary::solid_faces` of a chunk whose stone cells form the box `ranges` (inclusive cell
/// ranges per axis): a quadrant of a face is solid when the box reaches that face and covers
/// the quadrant's 16 x 16 boundary cells.
fn analytic_solid_faces(ranges: &[(i32, i32); 3]) -> u32 {
    let mut bits = 0_u32;
    for face in Face::ALL {
        let (lo, hi) = ranges[face.axis()];
        let touches = if face.is_negative() {
            lo == 0
        } else {
            hi == 31
        };
        if !touches {
            continue;
        }
        for q in 0..4_i32 {
            let covers = |axis: usize, half: i32| {
                let (lo, hi) = ranges[axis];
                lo <= 16 * half && hi >= 16 * half + 15
            };
            if covers(face.u_axis(), q & 1) && covers(face.v_axis(), q >> 1) {
                bits |= 1 << (4 * storage_slot(face) + q as usize);
            }
        }
    }
    bits
}

/// The summary of an edited chunk from a real padded sample and the real mesher.
fn meshed_summary(snapshot: &VoxelSnapshot, key: LodKey) -> Option<(NodeClass, MeshSummary)> {
    let padded = snapshot.sample_padded(key);
    let flags = [BlockFlags::empty(), BlockFlags::SOLID | BlockFlags::OPAQUE];
    let render = [BlockRender::NONE, stone_render()];
    let input = MeshInput {
        cells: padded.cells(),
        authored: padded.authored(),
        level: key.level,
        tables: MeshTables {
            flags: &flags,
            render: &render,
            cull_group: &[0, 0],
        },
    };
    let mesh = Mesher::new().mesh(&input).expect("the test chunk meshes");
    let (mut air, mut stone) = (0, 0);
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                if padded.get(x, y, z) == STONE {
                    stone += 1;
                } else {
                    air += 1;
                }
            }
        }
    }
    let class = match (air, stone) {
        (_, 0) => NodeClass::Empty,
        (0, _) => NodeClass::Opaque,
        _ => NodeClass::Mixed,
    };
    let mut regular = 0_u32;
    let mut walls = 0_u8;
    let mut quads = 0_u32;
    for layer in [Layer::Opaque, Layer::Fluid, Layer::Cutout] {
        let ranges = mesh.layers[layer.index()];
        regular += ranges.regular_len() as u32;
        quads += ranges.regular_len() as u32;
        if layer != Layer::Cutout {
            quads += ranges.wall_len() as u32;
            for face in Face::ALL {
                if !ranges.walls(face).is_empty() {
                    walls |= 1 << storage_slot(face);
                }
            }
        }
    }
    if quads == 0 {
        return None;
    }
    let bounds = mesh.layers[Layer::Opaque.index()]
        .bounds
        .map(|b| [b.min, b.max]);
    Some((
        class,
        MeshSummary {
            quads,
            regular_quads: regular,
            wall_faces: walls,
            bounds,
            solid_faces: MeshSummary::solid_faces_of(&mesh),
        },
    ))
}

/// The class of `key` (composite, through the snapshot), `Empty` outside the root set.
fn class_at(snapshot: &VoxelSnapshot, roots: &RootSet, key: LodKey) -> NodeClass {
    if roots.contains(key) {
        snapshot.classify(key)
    } else {
        NodeClass::Empty
    }
}

/// True when an edit lies in `key` or a face neighbour (its cells or its halo changed).
fn edited_near(snapshot: &VoxelSnapshot, key: LodKey) -> bool {
    snapshot.edited_within(key)
        || Face::ALL
            .iter()
            .any(|f| snapshot.edited_within(LodKey::new(key.level, key.pos + f.normal())))
}

/// The summary of `key`: analytic for unedited chunks, from the real mesher near edits.
pub fn summary_of(
    snapshot: &VoxelSnapshot,
    spec: &WorldSpec,
    key: LodKey,
) -> Option<(NodeClass, MeshSummary)> {
    if edited_near(snapshot, key) {
        meshed_summary(snapshot, key)
    } else {
        analytic_summary(spec, key)
    }
}

/// The outcome the mock production side gives for `key` at `rev`.
pub fn outcome(
    snapshot: &VoxelSnapshot,
    roots: &RootSet,
    spec: &WorldSpec,
    grid: GridId,
    key: LodKey,
    rev: u64,
) -> BuildOutcome<MockMesh> {
    match summary_of(snapshot, spec, key) {
        None => BuildOutcome::Void {
            class: class_at(snapshot, roots, key),
            subtree_empty: roots.contains(key) && snapshot.subtree_empty(key),
        },
        Some((class, summary)) => BuildOutcome::Mesh {
            class,
            mesh: MockMesh {
                key: ChunkKey::new(grid, key),
                rev,
                bytes: 64 + 8 * u64::from(summary.quads),
                regular: summary.regular_quads,
            },
            summary,
        },
    }
}

/// The render description of stone: a cube of material 1.
pub fn stone_render() -> BlockRender {
    BlockRender::oriented(RenderClass::Cube, [MaterialId(1); 6], Orientation::IDENTITY)
}

// -------------------------------------------------------------------------------------------
// The mock producer
// -------------------------------------------------------------------------------------------

/// A pending request.
#[derive(Clone)]
struct Job {
    request: BuildRequest,
    ready_at: u64,
    group: Option<u64>,
}

/// The shared state of a [`MockProducer`], for tests that steer or inspect it.
pub struct Control {
    pub mode: StreamMode,
    pub rng: Rng,
    /// Delay of a request in frames, `[min, max]`.
    pub delay: (u32, u32),
    /// Delay of an edit group in frames.
    pub group_delay: u32,
    pub worlds: HashMap<GridId, (RootSet, WorldSpec)>,
    last_epoch: u64,
    jobs: BTreeMap<(GridId, u8, LodKey, [u64; 8]), Job>,
    groups: Vec<Job>,
    cache: HashMap<ChunkKey, Vec<CachedMesh<MockMesh>>>,
    pub stats: ProduceStats,
    /// Requests published (identities, with their frame), for inspection.
    pub published: u64,
    pub deferred_drops: u64,
    pub groups_requested: Vec<(u64, Vec<LodKey>)>,
    /// The next build of each listed chunk fails (once per entry).
    pub fail_once: Vec<LodKey>,
    /// Grids forgotten through [`Produce::forget_grid`].
    pub forgotten: Vec<GridId>,
    /// Results handed out per frame, `[min, max]` drawn per frame (emulates the wall-clock limit
    /// of a Realtime drain on a loaded machine, reproducibly); `None`: no limit.
    pub frame_results: Option<(u32, u32)>,
    results_left: u32,
    /// Prefetch requests (band-3 families) seen, and those whose `publish_frame` is not the
    /// epoch their identity and revisions were first published in (without a gap since).
    pub prefetch_requests: u64,
    pub prefetch_early: u64,
    prefetch_seen: HashMap<(GridId, LodKey, [u64; 8]), (u64, u64)>,
}

/// A producer that builds analytic outcomes after a random number of frames.
pub struct MockProducer {
    pub ctl: Arc<Mutex<Control>>,
}

/// Locks a control (tests never poison it).
pub fn lock(ctl: &Arc<Mutex<Control>>) -> MutexGuard<'_, Control> {
    ctl.lock().expect("the mock control is never poisoned")
}

impl MockProducer {
    pub fn new(seed: u64, delay: (u32, u32)) -> (Self, Arc<Mutex<Control>>) {
        let ctl = Arc::new(Mutex::new(Control {
            mode: StreamMode::Inline,
            rng: Rng::new(seed, 11),
            delay,
            group_delay: 0,
            worlds: HashMap::new(),
            last_epoch: 0,
            jobs: BTreeMap::new(),
            groups: Vec::new(),
            cache: HashMap::new(),
            stats: ProduceStats::default(),
            published: 0,
            deferred_drops: 0,
            groups_requested: Vec::new(),
            fail_once: Vec::new(),
            forgotten: Vec::new(),
            frame_results: None,
            results_left: u32::MAX,
            prefetch_requests: 0,
            prefetch_early: 0,
            prefetch_seen: HashMap::new(),
        }));
        (
            Self {
                ctl: Arc::clone(&ctl),
            },
            ctl,
        )
    }
}

fn identity(request: &BuildRequest) -> (GridId, u8, LodKey, [u64; 8]) {
    match request.kind {
        BuildKind::Family { parent } => (request.grid, 0, parent, request.revisions),
        BuildKind::Single { key } => (request.grid, 1, key, request.revisions),
    }
}

impl Control {
    fn build(&mut self, job: &Job) -> BuildResult<MockMesh> {
        let request = &job.request;
        let (roots, spec) = self.worlds[&request.grid];
        let snapshot = &request.snapshot;
        let mut items = Vec::new();
        match request.kind {
            BuildKind::Family { parent } => {
                for (i, child) in parent.children().into_iter().enumerate() {
                    items.push((
                        child,
                        request.revisions[i],
                        outcome(
                            snapshot,
                            &roots,
                            &spec,
                            request.grid,
                            child,
                            request.revisions[i],
                        ),
                    ));
                }
            }
            BuildKind::Single { key } => {
                items.push((
                    key,
                    request.revisions[0],
                    outcome(
                        snapshot,
                        &roots,
                        &spec,
                        request.grid,
                        key,
                        request.revisions[0],
                    ),
                ));
            }
        }
        for (key, _, outcome) in &mut items {
            if let Some(i) = self.fail_once.iter().position(|k| *k == *key) {
                self.fail_once.remove(i);
                *outcome = BuildOutcome::Failed(format!("the mock fails {key:?} once"));
            }
        }
        for (_, _, outcome) in &items {
            self.stats.completed += 1;
            match outcome {
                BuildOutcome::Mesh { summary, .. } => {
                    self.stats.non_empty += 1;
                    if summary.regular_quads == 0 {
                        self.stats.dormant += 1;
                    }
                }
                BuildOutcome::Void { .. } => self.stats.void_job += 1,
                BuildOutcome::Failed(_) => self.stats.failed += 1,
            }
        }
        BuildResult {
            grid: request.grid,
            group: job.group,
            items,
            ms: BuildMs::default(),
            source: BuildSource::Job,
        }
    }

    fn deterministic_latency(&self) -> Option<u64> {
        match self.mode {
            StreamMode::Deterministic { latency_frames } => Some(u64::from(latency_frames)),
            _ => None,
        }
    }
}

impl Produce<MockMesh> for MockProducer {
    fn set_wanted(&mut self, epoch: u64, wanted: &mut Vec<BuildRequest>) {
        let mut ctl = lock(&self.ctl);
        ctl.last_epoch = epoch;
        // The next frame's drain budget.
        ctl.results_left = match ctl.frame_results {
            Some((lo, hi)) => ctl.rng.range_u32(lo, hi + 1),
            None => u32::MAX,
        };
        let latency = ctl.deterministic_latency();
        let mut next = BTreeMap::new();
        let mut old = core::mem::take(&mut ctl.jobs);
        for request in wanted.drain(..) {
            if let (BuildKind::Family { parent }, 3) = (request.kind, request.band) {
                let seen = (request.grid, parent, request.revisions);
                let entry = ctl.prefetch_seen.entry(seen).or_insert((epoch, epoch));
                if entry.1 + 1 < epoch {
                    // Published again after a gap: a new request.
                    entry.0 = epoch;
                }
                entry.1 = epoch;
                let first = entry.0;
                ctl.prefetch_requests += 1;
                if request.publish_frame != first {
                    ctl.prefetch_early += 1;
                }
            }
            let id = identity(&request);
            if let Some(mut job) = old.remove(&id) {
                job.request.band = request.band;
                job.request.key = request.key;
                next.insert(id, job);
                continue;
            }
            ctl.published += 1;
            let ready_at = match latency {
                Some(latency) => request.publish_frame + latency - 1,
                None => {
                    let (lo, hi) = ctl.delay;
                    epoch + u64::from(ctl.rng.range_u32(lo, hi + 1))
                }
            };
            next.insert(
                id,
                Job {
                    request,
                    ready_at,
                    group: None,
                },
            );
        }
        if latency.is_some() {
            // Deterministic mode cancels nothing: unwanted requests still deliver.
            for (id, job) in old {
                next.insert(id, job);
            }
        } else {
            ctl.stats.cancelled += old.len() as u64;
        }
        ctl.jobs = next;
    }

    fn request_group(&mut self, group: u64, members: Vec<BuildRequest>) {
        let mut ctl = lock(&self.ctl);
        let ready_at = ctl.last_epoch + u64::from(ctl.group_delay);
        let keys = members.iter().map(|m| m.kind.key()).collect();
        ctl.groups_requested.push((group, keys));
        for request in members {
            let ready_at = match ctl.deterministic_latency() {
                Some(latency) => request.publish_frame + latency - 1,
                None => ready_at,
            };
            ctl.groups.push(Job {
                request,
                ready_at,
                group: Some(group),
            });
        }
    }

    fn poll(&mut self, out: &mut Vec<BuildResult<MockMesh>>, max: usize) {
        let mut ctl = lock(&self.ctl);
        let now = ctl.last_epoch;
        let mut ready: Vec<Job> = Vec::new();
        let groups = core::mem::take(&mut ctl.groups);
        let mut waiting = Vec::new();
        for job in groups {
            if job.ready_at <= now {
                ready.push(job);
            } else {
                waiting.push(job);
            }
        }
        ctl.groups = waiting;
        let due: Vec<_> = ctl
            .jobs
            .iter()
            .filter(|(_, job)| job.ready_at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            if let Some(job) = ctl.jobs.remove(&id) {
                ready.push(job);
            }
        }
        // Realtime and Settle hand edit-group results out first (the seam's rule); the
        // reproducible modes order everything by (publish frame, grid, key).
        let groups_first = matches!(ctl.mode, StreamMode::Realtime | StreamMode::Settle);
        ready.sort_by_key(|job| {
            (
                groups_first && job.group.is_none(),
                job.request.publish_frame,
                job.request.grid,
                job.request.kind.key(),
            )
        });
        let mut put_back = Vec::new();
        for job in ready {
            if out.len() >= max || ctl.results_left == 0 {
                put_back.push(job);
                continue;
            }
            ctl.results_left -= 1;
            let result = ctl.build(&job);
            out.push(result);
        }
        for job in put_back {
            if job.group.is_some() {
                ctl.groups.push(job);
            } else {
                let id = identity(&job.request);
                ctl.jobs.insert(id, job);
            }
        }
    }

    fn cached(&mut self, key: ChunkKey, revision: u64) -> Option<CachedMesh<MockMesh>> {
        let mut ctl = lock(&self.ctl);
        let hit = ctl
            .cache
            .get(&key)
            .and_then(|entries| entries.iter().find(|e| e.revision == revision).cloned());
        if hit.is_some() {
            ctl.stats.mem_hits += 1;
        }
        hit
    }

    fn keep(&mut self, key: ChunkKey, entry: CachedMesh<MockMesh>) {
        let mut ctl = lock(&self.ctl);
        let entries = ctl.cache.entry(key).or_default();
        entries.retain(|e| e.revision != entry.revision);
        entries.push(entry);
    }

    fn invalidate(&mut self, key: ChunkKey) {
        lock(&self.ctl).cache.remove(&key);
    }

    fn forget_grid(&mut self, grid: GridId) {
        let mut ctl = lock(&self.ctl);
        ctl.cache.retain(|key, _| key.grid != grid);
        ctl.jobs.retain(|id, _| id.0 != grid);
        ctl.groups.retain(|job| job.request.grid != grid);
        ctl.forgotten.push(grid);
    }

    fn defer_drop(&mut self, item: Box<dyn Send>) {
        lock(&self.ctl).deferred_drops += 1;
        drop(item);
    }

    fn set_mode(&mut self, mode: StreamMode) {
        lock(&self.ctl).mode = mode;
    }

    fn stats(&self) -> ProduceStats {
        let ctl = lock(&self.ctl);
        let mut stats = ctl.stats;
        stats.queued = ctl.jobs.len() as u32;
        stats.groups = ctl.groups.len() as u32;
        stats.running = 0;
        stats.undrained = 0;
        stats
    }

    fn shutdown(&mut self) {
        let mut ctl = lock(&self.ctl);
        ctl.jobs.clear();
        ctl.groups.clear();
    }
}

// -------------------------------------------------------------------------------------------
// The recording sink
// -------------------------------------------------------------------------------------------

/// One sink command, as logged.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Insert(ChunkKey, Display),
    Replace(ChunkKey),
    Remove(ChunkKey),
    SetDisplay(ChunkKey, Display),
    Group {
        inserts: Vec<(ChunkKey, Display)>,
        replaces: Vec<ChunkKey>,
        removes: Vec<ChunkKey>,
        displays: Vec<(ChunkKey, Display)>,
    },
    Flush(u64),
}

/// A held chunk.
#[derive(Clone, Debug)]
pub struct Item {
    pub key: ChunkKey,
    pub mesh: MockMesh,
    pub display: Display,
    pub resident_at: u64,
}

/// A sink that records every command and completes uploads after a random number of flushes.
pub struct MockSink {
    pub items: BTreeMap<u64, Item>,
    next: u64,
    /// Flushes so far.
    pub flushes: u64,
    rng: Rng,
    /// Residency delay of an insert or replace in flushes, `[min, max]` (at least one flush).
    pub residency: (u32, u32),
    /// Most items held; inserts beyond are refused.
    pub max_items: usize,
    pub log: Vec<Op>,
    /// Frame clock of the frame being built (for the independent removal check).
    pub clock_ms: u32,
    /// Removals of chunks that kept a threshold at the clock (must stay 0).
    pub removed_while_drawn: u64,
    /// Refusals handed out.
    pub refusals: u64,
    pub record: bool,
    /// Check removals of drawn chunks (off in frames with instant switches: Settle mode or a
    /// TAA cut, where the children take over in the same flush).
    pub strict: bool,
}

impl MockSink {
    pub fn new(seed: u64, residency: (u32, u32)) -> Self {
        Self {
            items: BTreeMap::new(),
            next: 1,
            flushes: 0,
            rng: Rng::new(seed, 23),
            residency,
            max_items: usize::MAX,
            log: Vec::new(),
            clock_ms: 0,
            removed_while_drawn: 0,
            refusals: 0,
            record: true,
            strict: true,
        }
    }

    /// One render: uploads progress.
    pub fn flush(&mut self) {
        self.flushes += 1;
        if self.record {
            self.log.push(Op::Flush(self.flushes));
        }
    }

    fn delay(&mut self) -> u64 {
        let (lo, hi) = self.residency;
        1 + u64::from(self.rng.range_u32(lo, hi + 1))
    }

    /// Counts a removal of a chunk that is drawn now: resident, keeping a threshold at the
    /// frame clock, and showing regular quads or walls.
    fn check_removal(&mut self, item: &Item) {
        if !self.strict {
            return;
        }
        // Walls-only chunks leave when their mask empties (a mask change of the same flush);
        // only chunks with regular quads would leave a hole.
        let shows = item.mesh.regular > 0;
        if item.resident_at <= self.flushes && shows && item.display.fade.keeps_any(self.clock_ms) {
            self.removed_while_drawn += 1;
        }
    }
}

impl RenderSink<MockMesh> for MockSink {
    fn insert(
        &mut self,
        key: ChunkKey,
        mesh: MockMesh,
        display: Display,
    ) -> Result<SinkChunk, Refusal<MockMesh>> {
        if self.items.len() >= self.max_items {
            self.refusals += 1;
            return Err(Refusal {
                mesh,
                reason: RefusalReason::ItemsFull,
            });
        }
        let id = self.next;
        self.next += 1;
        let resident_at = self.flushes + self.delay();
        if self.record {
            self.log.push(Op::Insert(key, display));
        }
        self.items.insert(
            id,
            Item {
                key,
                mesh,
                display,
                resident_at,
            },
        );
        Ok(SinkChunk(id))
    }

    fn replace(&mut self, id: SinkChunk, mesh: MockMesh) -> Result<(), Refusal<MockMesh>> {
        let delay = self.delay();
        let flushes = self.flushes;
        let item = self.items.get_mut(&id.0).expect("replace of a held chunk");
        item.mesh = mesh;
        item.resident_at = flushes + delay;
        let key = item.key;
        if self.record {
            self.log.push(Op::Replace(key));
        }
        Ok(())
    }

    fn remove(&mut self, id: SinkChunk) {
        let item = self.items.remove(&id.0).expect("remove of a held chunk");
        if self.record {
            self.log.push(Op::Remove(item.key));
        }
        self.check_removal(&item);
    }

    fn set_display(&mut self, id: SinkChunk, display: Display) {
        let item = self.items.get_mut(&id.0).expect("display of a held chunk");
        item.display = display;
        let key = item.key;
        if self.record {
            self.log.push(Op::SetDisplay(key, display));
        }
    }

    fn apply_group(
        &mut self,
        group: SinkGroup<MockMesh>,
    ) -> Result<Vec<SinkChunk>, RefusedGroup<MockMesh>> {
        if self.items.len() + group.inserts.len() > self.max_items {
            self.refusals += 1;
            return Err(RefusedGroup {
                group,
                reason: RefusalReason::ItemsFull,
            });
        }
        let at = self.flushes + 1;
        let mut log_inserts = Vec::new();
        let mut log_replaces = Vec::new();
        let mut log_removes = Vec::new();
        let mut log_displays = Vec::new();
        let mut ids = Vec::new();
        for (key, mesh, display) in group.inserts {
            let id = self.next;
            self.next += 1;
            log_inserts.push((key, display));
            self.items.insert(
                id,
                Item {
                    key,
                    mesh,
                    display,
                    resident_at: at,
                },
            );
            ids.push(SinkChunk(id));
        }
        for (id, mesh) in group.replaces {
            let item = self
                .items
                .get_mut(&id.0)
                .expect("group replace of a held chunk");
            item.mesh = mesh;
            item.resident_at = item.resident_at.min(at);
            log_replaces.push(item.key);
        }
        for id in group.removes {
            let item = self
                .items
                .remove(&id.0)
                .expect("group remove of a held chunk");
            log_removes.push(item.key);
        }
        for (id, display) in group.displays {
            let item = self
                .items
                .get_mut(&id.0)
                .expect("group display of a held chunk");
            item.display = display;
            log_displays.push((item.key, display));
        }
        if self.record {
            self.log.push(Op::Group {
                inserts: log_inserts,
                replaces: log_replaces,
                removes: log_removes,
                displays: log_displays,
            });
        }
        Ok(ids)
    }

    fn is_resident(&self, id: SinkChunk) -> bool {
        self.items
            .get(&id.0)
            .is_some_and(|item| item.resident_at <= self.flushes)
    }

    fn capacity(&self) -> SinkCapacity {
        SinkCapacity {
            pool_free_quads: 1 << 30,
            pool_largest_free_quads: 1 << 30,
            items_free: self
                .max_items
                .saturating_sub(self.items.len())
                .min(u32::MAX as usize) as u32,
            pending_bytes: self
                .items
                .values()
                .filter(|item| item.resident_at > self.flushes)
                .map(|item| item.mesh.bytes)
                .sum(),
        }
    }
}

// -------------------------------------------------------------------------------------------
// Cameras
// -------------------------------------------------------------------------------------------

/// The orientation of a camera looking along `forward` with `up` roughly up.
pub fn look(forward: DVec3, up: DVec3) -> DQuat {
    let f = forward.normalize();
    let mut right = f.cross(up);
    if right.length_squared() < 1e-12 {
        right = f.cross(DVec3::X);
        if right.length_squared() < 1e-12 {
            right = f.cross(DVec3::Y);
        }
    }
    let right = right.normalize();
    let up = right.cross(f);
    DQuat::from_mat3(&DMat3::from_cols(right, up, -f))
}

/// The Primary view of the tests: 60°, 16:9, 1080 lines.
pub fn primary_desc() -> ViewDesc {
    ViewDesc {
        id: ViewId(0),
        kind: ViewKind::Primary,
        fov_y: 60.0_f64.to_radians(),
        aspect: 16.0 / 9.0,
        viewport_px: [1920, 1080],
        lod_bias: 1.0,
        priority_weight: 1.0,
    }
}

/// A view at `eye` looking along `forward`.
pub fn grid_view(id: ViewId, eye: DVec3, forward: DVec3, velocity: DVec3, up: DVec3) -> GridView {
    GridView {
        view: id,
        eye,
        view_to_grid: look(forward, up),
        velocity,
        up,
        draw: true,
    }
}

// -------------------------------------------------------------------------------------------
// The harness
// -------------------------------------------------------------------------------------------

/// The body grid of the tests.
pub const GRID: GridId = GridId::Body(BodyId(3));

/// One streamed grid with its world.
pub struct TestGrid {
    pub spec: WorldSpec,
    pub grid: GridId,
    pub world: VoxelWorld,
    pub snapshot: Arc<VoxelSnapshot>,
    pub receipts: Vec<EditReceipt>,
    pub views: Vec<GridView>,
}

/// A streamer with mock production, a recording sink and analytic grids.
pub struct Harness {
    pub streamer: Streamer<MockBackend>,
    pub sink: MockSink,
    pub ctl: Arc<Mutex<Control>>,
    pub grids: Vec<TestGrid>,
    pub views: Vec<ViewDesc>,
    pub frame: u64,
    pub taa_cut: bool,
    /// Validate after every frame (panics on a violation).
    pub validate: bool,
}

/// Options of a harness.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub seed: u64,
    pub job_delay: (u32, u32),
    pub residency: (u32, u32),
    pub validate: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            seed: 1,
            job_delay: (0, 0),
            residency: (0, 0),
            validate: true,
        }
    }
}

/// The streaming config of most tests: τ = 24 px keeps the cuts small (about 1/16 of τ = 6).
pub fn test_config(mode: StreamMode) -> StreamConfig {
    StreamConfig {
        tau_px: 24.0,
        mode,
        ..StreamConfig::default()
    }
}

impl Harness {
    pub fn new(config: StreamConfig, specs: &[(GridId, WorldSpec)], setup: Setup) -> Self {
        let (producer, ctl) = MockProducer::new(setup.seed, setup.job_delay);
        let streamer = Streamer::with_producer(config, Box::new(producer), stream_tables())
            .expect("valid test config");
        let mut harness = Self {
            streamer,
            sink: MockSink::new(setup.seed, setup.residency),
            ctl,
            grids: Vec::new(),
            views: vec![primary_desc()],
            frame: 0,
            taa_cut: false,
            validate: setup.validate,
        };
        for &(grid, spec) in specs {
            harness.add(grid, spec);
        }
        harness
    }

    /// One grid, the small world, the test config in `mode`.
    pub fn single(mode: StreamMode, setup: Setup) -> Self {
        Self::new(test_config(mode), &[(GRID, WorldSpec::small())], setup)
    }

    pub fn add(&mut self, grid: GridId, spec: WorldSpec) {
        let world = spec.world();
        let snapshot = Arc::new(world.snapshot());
        let desc = spec.desc(grid);
        lock(&self.ctl).worlds.insert(grid, (desc.roots, spec));
        self.streamer.add_grid(desc, &snapshot).expect("a new grid");
        self.grids.push(TestGrid {
            spec,
            grid,
            world,
            snapshot,
            receipts: Vec::new(),
            views: Vec::new(),
        });
        self.grids.sort_by_key(|g| g.grid);
    }

    pub fn grid(&mut self, grid: GridId) -> &mut TestGrid {
        self.grids
            .iter_mut()
            .find(|g| g.grid == grid)
            .expect("a test grid")
    }

    /// Sets the Primary camera of every grid: eye, forward, velocity (up from the cube).
    pub fn camera(&mut self, eye: DVec3, forward: DVec3, velocity: DVec3) {
        for g in &mut self.grids {
            let up = g.spec.up(eye);
            g.views = vec![grid_view(ViewId(0), eye, forward, velocity, up)];
        }
    }

    /// Applies edits to a grid; their receipt goes into the next frame.
    pub fn edit(&mut self, grid: GridId, edits: &[CellEdit]) -> EditReceipt {
        let g = self.grid(grid);
        let receipt = g.world.apply(edits);
        g.snapshot = Arc::new(g.world.snapshot());
        g.receipts.push(receipt.clone());
        receipt
    }

    /// The frame clock of frame `n` (Deterministic-mode rule).
    pub fn clock(frame: u64) -> u32 {
        (frame * 1000 / 60) as u32
    }

    /// One frame: update, validation, flush.
    pub fn step(&mut self) -> FrameReport {
        self.frame += 1;
        let clock = Self::clock(self.frame);
        self.sink.clock_ms = clock;
        self.sink.strict = !self.taa_cut && self.streamer.mode() != StreamMode::Settle;
        let grid_frames: Vec<GridFrame<'_>> = self
            .grids
            .iter()
            .map(|g| GridFrame {
                grid: g.grid,
                snapshot: &g.snapshot,
                receipts: &g.receipts,
                views: &g.views,
            })
            .collect();
        let frame = StreamFrame {
            frame: self.frame,
            clock_ms: clock,
            taa_cut: self.taa_cut,
            views: &self.views,
            grids: &grid_frames,
        };
        let report = self.streamer.update(&frame, &mut self.sink);
        drop(grid_frames);
        for g in &mut self.grids {
            g.receipts.clear();
        }
        if self.validate {
            if let Err(error) = self.streamer.validate() {
                panic!("frame {}: {error}", self.frame);
            }
            assert_eq!(self.sink.removed_while_drawn, 0, "frame {}", self.frame);
        }
        self.sink.flush();
        report
    }

    /// Steps until the streamer is settled; returns the frames it took.
    pub fn settle(&mut self, max_frames: u32) -> u32 {
        for i in 0..max_frames {
            let report = self.step();
            if report.settled && i > 2 {
                return i + 1;
            }
        }
        panic!("not settled within {max_frames} frames");
    }

    /// The sink's items of `grid` by key.
    pub fn held(&self, grid: GridId) -> BTreeMap<LodKey, Item> {
        self.sink
            .items
            .values()
            .filter(|item| item.key.grid == grid)
            .map(|item| (item.key.lod, item.clone()))
            .collect()
    }
}

/// The wall bits of a mock summary (for brute-force checks in the tests).
/// `MeshSummary::solid_faces` of what `key` shows: every quadrant for an Opaque chunk, the
/// mesh's otherwise, none without a mesh.
pub fn solid_faces(snapshot: &VoxelSnapshot, spec: &WorldSpec, key: LodKey, opaque: bool) -> u32 {
    if opaque {
        return 0x00ff_ffff;
    }
    summary_of(snapshot, spec, key).map_or(0, |(_, s)| s.solid_faces)
}

pub fn wall_faces(snapshot: &VoxelSnapshot, spec: &WorldSpec, key: LodKey) -> WallBits {
    WallBits(summary_of(snapshot, spec, key).map_or(0, |(_, s)| s.wall_faces))
}
