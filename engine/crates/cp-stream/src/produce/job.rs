//! Family and single mesh jobs (STREAMING.md §5.2, §7.7).
//!
//! **Single** (roots, merge parents, edit re-meshes): disk lookup for levels `>=` the disk's
//! `min_level`; `classify`, an Empty chunk is void with `snapshot.subtree_empty`; otherwise
//! `try_sample_padded_with` into the worker's buffer, the class from the interior cells, the
//! mesh, the summary and `MeshBackend::prepare`.
//!
//! **Family** (the eight children of a split): children whose quick class is Empty or whose
//! quick subtree is empty are left out; children the class cache knows void are delivered
//! without work; disk lookups for the others (all hits: done). Up to two children left to
//! build are sampled one by one (two padded fills evaluate fewer columns than one family
//! fill). Two subdivided children already share a family fill to reuse the fine apron.
//! Three or more come from one family fill, each child's class from its
//! interior cells (all air Empty, all `OPAQUE` Opaque, else Mixed). Both paths give exactly the
//! outcome of a single job for every child, because the family sample equals the padded sample
//! cell for cell (cp-voxel, STREAMING.md §3.2).
//!
//! A mesh whose uploaded ranges (§5.3: every regular range, the wall ranges of the opaque and
//! fluid layers, never cutout walls) hold no quad is void. Meshes of disk-cached levels go to
//! the housekeeping thread as disk records.
//!
//! Every worker thread keeps one [`Mesher`], one [`ChunkMesh`], one padded buffer and one
//! [`FamilyScratch`] (`thread_local`); a build allocates only what leaves the job: the prepared
//! mesh, the result's item list and, for disk-cached levels, the record bytes. A job that
//! panics is contained: its items fail (`BuildOutcome::Failed`, retried by the frame thread)
//! and the thread's scratch is rebuilt. A job stopped by its cancel flag sends nothing.

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cp_core::block::BlockFlags;
use cp_core::coords::{ChunkKey, LodKey};
use cp_core::ids::BlockStateId;
use cp_mesh::{ChunkMesh, FACE_STORAGE_ORDER, Layer, MeshInput, MeshTables, Mesher, storage_slot};
use cp_voxel::{
    FamilyScratch, NodeClass, PADDED_VOLUME, PaddedChunk, SampleCancelled, VoxelSnapshot,
    padded_index,
};

use crate::config::StreamTables;
use crate::produce::Shared;
use crate::produce::disk_cache::{DiskCache, DiskKey, disk_key};
use crate::produce::housekeeping::WriteQueue;
use crate::produce::queue::{DeliveryKey, Job};
use crate::seam::{
    BuildKind, BuildMs, BuildOutcome, BuildRequest, BuildResult, BuildSource, MeshSummary,
};
use crate::sink::MeshBackend;

/// Where one item of a result came from (production statistics).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Origin {
    /// Classified, sampled and meshed (or failed doing so).
    Built,
    /// Decoded from the disk mesh cache.
    Disk,
    /// Known void from the class cache.
    Known,
}

/// A result on its way to the frame thread.
#[derive(Debug)]
pub(crate) struct Finished<M> {
    /// Its delivery order (Inline and Deterministic mode).
    pub key: DeliveryKey,
    /// The job, `None` for edit groups.
    pub job: Option<Arc<Job>>,
    /// The result.
    pub result: BuildResult<M>,
    /// Where each item came from, in item order.
    pub origins: Vec<Origin>,
}

/// What every job needs besides its request; shared by the pumps and edit-group jobs.
pub(crate) struct JobContext<B: MeshBackend> {
    /// Prepares meshes for the sink.
    pub backend: Arc<B>,
    /// The content tables.
    pub tables: StreamTables,
    /// The disk mesh cache, if configured.
    pub disk: Option<Arc<DiskCache>>,
    /// Where disk records go (the housekeeping thread), if a disk is configured.
    pub writes: Option<WriteQueue>,
}

/// One built request.
struct Built<M> {
    items: Vec<(LodKey, u64, BuildOutcome<M>)>,
    origins: Vec<Origin>,
    ms: BuildMs,
}

/// Per-thread scratch: what a build reuses from the previous one.
struct Scratch {
    mesher: Mesher,
    mesh: ChunkMesh,
    padded: Option<Box<[BlockStateId]>>,
    family: FamilyScratch,
    samples: crate::subdivision::Samples,
}

impl Scratch {
    fn new() -> Self {
        Self {
            mesher: Mesher::new(),
            mesh: ChunkMesh::new(),
            padded: None,
            family: FamilyScratch::new(),
            samples: crate::subdivision::Samples::default(),
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::new());
}

/// Runs `f` with the calling thread's scratch (a fresh one while the thread-local is being
/// destroyed).
fn with_scratch<R>(f: impl FnOnce(&mut Scratch) -> R) -> R {
    let mut f = Some(f);
    let result = SCRATCH.try_with(|cell| {
        let f = f.take().expect("called once");
        f(&mut cell.borrow_mut())
    });
    match result {
        Ok(value) => value,
        Err(_) => {
            let f = f.take().expect("not called yet");
            f(&mut Scratch::new())
        }
    }
}

/// Replaces the calling thread's scratch after a panic left it in an unknown state.
fn reset_scratch() {
    let _ = SCRATCH.try_with(|cell| {
        if let Ok(mut scratch) = cell.try_borrow_mut() {
            *scratch = Scratch::new();
        }
    });
}

/// Runs `f`, containing a panic: `Err` carries the panic message.
fn contained<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        reset_scratch();
        if let Some(text) = payload.downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = payload.downcast_ref::<String>() {
            text.clone()
        } else {
            "a panic without a message".to_owned()
        }
    })
}

fn ms_since(start: Instant) -> f32 {
    (start.elapsed().as_secs_f64() * 1e3) as f32
}

/// Runs a taken job and sends its result; called by a pump token or by the frame thread in
/// the Inline and Deterministic modes. Ends the job's `running` count.
pub(crate) fn execute<B: MeshBackend>(shared: &Shared<B>, job: &Arc<Job>) {
    let started = Instant::now();
    let stopping = shared.stopping();
    let cancel = || job.is_cancel_requested() || stopping.load(Ordering::Acquire);
    let built = contained(|| build_request(&shared.ctx, job, &cancel));
    let built = match built {
        Ok(Some(built)) => Some(built),
        Ok(None) => None,
        Err(message) => Some(failed_request(job, &message)),
    };
    match built {
        Some(mut built) => {
            built.ms.queued = (started.duration_since(job.created).as_secs_f64() * 1e3) as f32;
            built.ms.total = ms_since(started);
            let source = source_of(&built.origins);
            // The result goes out before the state says Finished: a Deterministic poll that sees
            // a due job no longer Taken stops waiting and takes what the channel holds (§7.12).
            // A receiver that is gone has shut the producer down; nothing left to tell.
            let _ = shared.results.send(Finished {
                key: job.delivery_key(),
                job: Some(Arc::clone(job)),
                result: BuildResult {
                    grid: job.request.grid,
                    group: None,
                    items: built.items,
                    ms: built.ms,
                    source,
                },
                origins: built.origins,
            });
            #[cfg(test)]
            shared.test_delay_before_finished();
            job.mark_finished();
        }
        None => job.mark_abandoned(),
    }
    shared.load.running.fetch_sub(1, Ordering::AcqRel);
}

/// The source of a result from the origins of its items.
pub(crate) fn source_of(origins: &[Origin]) -> BuildSource {
    if origins.contains(&Origin::Built) {
        BuildSource::Job
    } else if origins.contains(&Origin::Disk) {
        BuildSource::Disk
    } else {
        BuildSource::Cache
    }
}

/// Failed items for everything `job` names (a contained panic).
fn failed_request<M>(job: &Job, message: &str) -> Built<M> {
    let text = format!("the build job panicked: {message}");
    let request = &job.request;
    let mut items = Vec::new();
    let mut origins = Vec::new();
    match request.kind {
        BuildKind::Single { key } => {
            items.push((key, request.revisions[0], BuildOutcome::Failed(text)));
            origins.push(Origin::Built);
        }
        BuildKind::Family { parent } => {
            for (i, child) in parent.children().into_iter().enumerate() {
                if job.skip & (1 << i) != 0 {
                    continue;
                }
                let outcome = match job.known[i] {
                    Some((class, subtree_empty)) => BuildOutcome::Void {
                        class,
                        subtree_empty,
                    },
                    None => BuildOutcome::Failed(text.clone()),
                };
                let origin = if job.known[i].is_some() {
                    Origin::Known
                } else {
                    Origin::Built
                };
                items.push((child, request.revisions[i], outcome));
                origins.push(origin);
            }
        }
    }
    Built {
        items,
        origins,
        ms: BuildMs::default(),
    }
}

/// Builds `job`; `None` when it was stopped by `cancel`.
fn build_request<B: MeshBackend>(
    ctx: &JobContext<B>,
    job: &Job,
    cancel: &dyn Fn() -> bool,
) -> Option<Built<B::Mesh>> {
    with_scratch(|scratch| match job.request.kind {
        BuildKind::Single { key } => {
            let mut ms = BuildMs::default();
            let (outcome, origin) = build_one(ctx, &job.request, key, cancel, scratch, &mut ms)?;
            Some(Built {
                items: vec![(key, job.request.revisions[0], outcome)],
                origins: vec![origin],
                ms,
            })
        }
        BuildKind::Family { parent } => build_family(ctx, job, parent, cancel, scratch),
    })
}

/// The result of a disk lookup.
enum Probe<M> {
    /// The disk served the chunk.
    Hit(BuildOutcome<M>),
    /// A miss; the key under which the built mesh is stored, if it is to be stored.
    Miss(Option<DiskKey>),
}

/// Looks `key` up on disk when the request may use the disk (STREAMING.md §5.6).
fn probe<B: MeshBackend>(
    ctx: &JobContext<B>,
    request: &BuildRequest,
    key: LodKey,
    ms: &mut BuildMs,
) -> Probe<B::Mesh> {
    let Some(disk) = ctx.disk.as_deref() else {
        return Probe::Miss(None);
    };
    let Some(salt) = request.cache_salt else {
        return Probe::Miss(None);
    };
    if !request.disk || key.level < disk.min_level() {
        return Probe::Miss(None);
    }
    let start = Instant::now();
    let record = disk_key(&request.snapshot, salt, key, &ctx.tables);
    let found = disk.lookup(&record);
    ms.fill += ms_since(start);
    let Some((class, mesh)) = found else {
        return Probe::Miss(disk.writable().then_some(record));
    };
    let summary = summarize(&mesh);
    if summary.quads == 0 {
        // A void record: exactly the outcome of a fresh build ([`void_outcome`]).
        disk.accept();
        return Probe::Hit(void_outcome(&request.snapshot, key, class));
    }
    if class == NodeClass::Empty {
        // An Empty chunk has no quad: a foreign or damaged record.
        disk.reject(&record);
        return Probe::Miss(disk.writable().then_some(record));
    }
    disk.accept();
    let start = Instant::now();
    let outcome = match ctx.backend.prepare(ChunkKey::new(request.grid, key), &mesh) {
        Ok(prepared) => BuildOutcome::Mesh {
            class,
            mesh: prepared,
            summary,
        },
        Err(message) => BuildOutcome::Failed(format!("preparing {key:?} from disk: {message}")),
    };
    ms.prepare += ms_since(start);
    Probe::Hit(outcome)
}

/// One chunk: disk, else classify, sample and mesh. `None` when cancelled.
fn build_one<B: MeshBackend>(
    ctx: &JobContext<B>,
    request: &BuildRequest,
    key: LodKey,
    cancel: &dyn Fn() -> bool,
    scratch: &mut Scratch,
    ms: &mut BuildMs,
) -> Option<(BuildOutcome<B::Mesh>, Origin)> {
    match probe(ctx, request, key, ms) {
        Probe::Hit(outcome) => Some((outcome, Origin::Disk)),
        Probe::Miss(store) => {
            let outcome = build_from_cells(ctx, request, key, store, cancel, scratch, ms)?;
            Some((outcome, Origin::Built))
        }
    }
}

/// Classify, padded sample into the thread's buffer, mesh. `None` when cancelled.
fn build_from_cells<B: MeshBackend>(
    ctx: &JobContext<B>,
    request: &BuildRequest,
    key: LodKey,
    store: Option<DiskKey>,
    cancel: &dyn Fn() -> bool,
    scratch: &mut Scratch,
    ms: &mut BuildMs,
) -> Option<BuildOutcome<B::Mesh>> {
    let snapshot = &*request.snapshot;
    let start = Instant::now();
    let class = snapshot.classify(key);
    ms.classify += ms_since(start);
    if class == NodeClass::Empty {
        store_void(ctx, store, class);
        return Some(void_outcome(snapshot, key, class));
    }
    let start = Instant::now();
    let buffer = scratch
        .padded
        .take()
        .unwrap_or_else(|| vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice());
    let padded = match scratch
        .samples
        .single(snapshot, key, request.cube.as_ref(), buffer, cancel)
    {
        Ok(padded) => padded,
        Err(SampleCancelled { cells }) => {
            scratch.padded = Some(cells);
            return None;
        }
    };
    ms.fill += ms_since(start);
    let outcome = mesh_padded(ctx, request, &padded, store, scratch, ms, cancel);
    let (_, cells, _) = padded.into_parts();
    scratch.padded = Some(cells);
    outcome
}

/// The eight children of `parent`, see the [module documentation](self).
fn build_family<B: MeshBackend>(
    ctx: &JobContext<B>,
    job: &Job,
    parent: LodKey,
    cancel: &dyn Fn() -> bool,
    scratch: &mut Scratch,
) -> Option<Built<B::Mesh>> {
    let request = &job.request;
    let children = parent.children();
    let mut ms = BuildMs::default();
    let mut outcomes: [Option<(BuildOutcome<B::Mesh>, Origin)>; 8] = core::array::from_fn(|_| None);
    let mut stores: [Option<DiskKey>; 8] = [None; 8];
    let mut need = 0_u8;
    for (i, &child) in children.iter().enumerate() {
        if job.skip & (1 << i) != 0 {
            continue;
        }
        if let Some((class, subtree_empty)) = job.known[i] {
            outcomes[i] = Some((
                BuildOutcome::Void {
                    class,
                    subtree_empty,
                },
                Origin::Known,
            ));
            continue;
        }
        match probe(ctx, request, child, &mut ms) {
            Probe::Hit(outcome) => outcomes[i] = Some((outcome, Origin::Disk)),
            Probe::Miss(store) => {
                stores[i] = store;
                need |= 1 << i;
            }
        }
    }
    // Two L4 misses also share one read of their L3 apron.
    if need.count_ones() <= 1
        || (need.count_ones() == 2
            && request
                .snapshot
                .base()
                .subdivision(parent.level - 1)
                .is_none())
    {
        for i in (0..8).filter(|i| need & (1 << i) != 0) {
            let outcome = build_from_cells(
                ctx,
                request,
                children[i],
                stores[i],
                cancel,
                scratch,
                &mut ms,
            )?;
            outcomes[i] = Some((outcome, Origin::Built));
        }
    } else {
        let start = Instant::now();
        let padded = scratch
            .samples
            .family(
                &request.snapshot,
                parent,
                request.cube.as_ref(),
                &mut scratch.family,
                cancel,
            )
            .ok()?;
        ms.fill += ms_since(start);
        for (i, child) in padded.into_iter().enumerate() {
            if need & (1 << i) != 0 {
                let outcome =
                    mesh_padded(ctx, request, &child, stores[i], scratch, &mut ms, cancel)?;
                outcomes[i] = Some((outcome, Origin::Built));
            }
            scratch.family.recycle(child);
        }
    }
    let mut items = Vec::with_capacity(8);
    let mut origins = Vec::with_capacity(8);
    for (i, slot) in outcomes.into_iter().enumerate() {
        if let Some((outcome, origin)) = slot {
            items.push((children[i], request.revisions[i], outcome));
            origins.push(origin);
        }
    }
    Some(Built { items, origins, ms })
}

/// The outcome of a chunk without an uploaded quad: its class, and for an Empty chunk whether
/// its whole subtree is air (a pure function of the snapshot, so a disk hit gives the same).
fn void_outcome<M>(snapshot: &VoxelSnapshot, key: LodKey, class: NodeClass) -> BuildOutcome<M> {
    BuildOutcome::Void {
        class,
        subtree_empty: class == NodeClass::Empty && snapshot.subtree_empty(key),
    }
}

/// Queues the void record of a chunk of `class` for the disk, if the build may store.
fn store_void<B: MeshBackend>(ctx: &JobContext<B>, store: Option<DiskKey>, class: NodeClass) {
    if let (Some(record), Some(writes), Some(disk)) = (store, &ctx.writes, &ctx.disk) {
        writes.push(record, disk.encode_value(class, &ChunkMesh::new()));
    }
}

/// Class, mesh, summary and preparation of one sampled chunk.
fn mesh_padded<B: MeshBackend>(
    ctx: &JobContext<B>,
    request: &BuildRequest,
    padded: &PaddedChunk,
    store: Option<DiskKey>,
    scratch: &mut Scratch,
    ms: &mut BuildMs,
    cancel: &dyn Fn() -> bool,
) -> Option<BuildOutcome<B::Mesh>> {
    let key = padded.key();
    let mut class = class_of_cells(padded.cells(), &ctx.tables.flags);
    if class == NodeClass::Empty {
        // All air: no cell of the chunk shows a face.
        store_void(ctx, store, class);
        return Some(void_outcome(&request.snapshot, key, class));
    }
    let start = Instant::now();
    if cancel() {
        return None;
    }
    let changes = scratch.samples.patches(key);
    if class == NodeClass::Opaque
        && changes.iter().any(|(p, octet)| {
            p.iter().all(|c| (0..32).contains(c))
                && octet.iter().any(|s| {
                    !ctx.tables
                        .flags
                        .get(s.index())
                        .is_some_and(|f| f.contains(BlockFlags::OPAQUE))
                })
        })
    {
        class = NodeClass::Mixed;
    }
    let Scratch { mesher, mesh, .. } = scratch;
    let input = MeshInput {
        cells: padded.cells(),
        authored: padded.authored(),
        level: key.level,
        tables: MeshTables {
            flags: &ctx.tables.flags,
            render: &ctx.tables.render,
            cull_group: &ctx.tables.cull_group,
        },
    };
    if let Err(error) = mesher.mesh_refined_into(&input, &changes, mesh) {
        return Some(BuildOutcome::Failed(format!("meshing {key:?}: {error}")));
    }
    ms.mesh += ms_since(start);
    let summary = summarize(mesh);
    if summary.quads == 0 {
        store_void(ctx, store, class);
        return Some(void_outcome(&request.snapshot, key, class));
    }
    let start = Instant::now();
    let prepared = match ctx.backend.prepare(ChunkKey::new(request.grid, key), mesh) {
        Ok(prepared) => prepared,
        Err(message) => {
            return Some(BuildOutcome::Failed(format!(
                "preparing {key:?}: {message}"
            )));
        }
    };
    ms.prepare += ms_since(start);
    if let (Some(record), Some(writes), Some(disk)) = (store, &ctx.writes, &ctx.disk) {
        writes.push(record, disk.encode_value(class, mesh));
    }
    Some(BuildOutcome::Mesh {
        class,
        mesh: prepared,
        summary,
    })
}

/// The class of a padded chunk's 32³ interior cells: all air Empty, all `OPAQUE` Opaque, else
/// Mixed (contract §5.1 `NodeClass`). Unknown states count as neither air nor opaque.
pub(crate) fn class_of_cells(cells: &[BlockStateId], flags: &[BlockFlags]) -> NodeClass {
    let mut solid = false;
    let mut open = false;
    for y in 0..32 {
        for z in 0..32 {
            let row = padded_index(0, y, z);
            for &state in &cells[row..row + 32] {
                solid |= state != BlockStateId::AIR;
                open |= !flags
                    .get(state.index())
                    .is_some_and(|f| f.contains(BlockFlags::OPAQUE));
            }
            if solid && open {
                return NodeClass::Mixed;
            }
        }
    }
    if !solid {
        NodeClass::Empty
    } else if !open {
        NodeClass::Opaque
    } else {
        NodeClass::Mixed
    }
}

/// What the frame thread needs to know of a mesh, counting the ranges the backend uploads
/// (STREAMING.md §5.3): every regular range, the wall ranges of the opaque and fluid layers.
pub(crate) fn summarize(mesh: &ChunkMesh) -> MeshSummary {
    let mut quads = 0_usize;
    let mut regular = 0_usize;
    let mut walls = 0_u8;
    let mut bounds: Option<cp_mesh::CellBounds> = None;
    let mut add = |b: Option<cp_mesh::CellBounds>| {
        bounds = match (bounds, b) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (a, b) => a.or(b),
        };
    };
    for layer in Layer::ALL {
        let ranges = mesh.layer(layer);
        regular += ranges.regular_len();
        quads += ranges.regular_len();
        add(ranges.regular_bounds);
        if layer != Layer::Cutout {
            quads += ranges.wall_len();
            add(ranges.wall_bounds);
            for face in FACE_STORAGE_ORDER {
                if !ranges.walls(face).is_empty() {
                    walls |= 1 << storage_slot(face);
                }
            }
        }
    }
    MeshSummary {
        quads: u32::try_from(quads).unwrap_or(u32::MAX),
        regular_quads: u32::try_from(regular).unwrap_or(u32::MAX),
        wall_faces: walls,
        bounds: bounds.map(|b| [b.min, b.max]),
        solid_faces: solid_faces(mesh),
    }
}

/// [`MeshSummary::solid_faces_of`].
pub(crate) fn solid_faces(mesh: &ChunkMesh) -> u32 {
    MeshSummary::solid_faces_of(mesh)
}

/// The items of an edit-group job: at most eight Single members, built in order. A member
/// whose build panics fails alone. Group members are never cancelled; `stopping` (the
/// producer's shutdown) fails the rest.
pub(crate) struct GroupPart<M> {
    /// `(key, revision, outcome)` per member, in member order.
    pub items: Vec<(LodKey, u64, BuildOutcome<M>)>,
    /// Where each item came from.
    pub origins: Vec<Origin>,
    /// Summed times.
    pub ms: BuildMs,
}

/// Builds the members of one edit-group job.
pub(crate) fn build_group_part<B: MeshBackend>(
    ctx: &JobContext<B>,
    members: &[BuildRequest],
    stopping: &AtomicBool,
) -> GroupPart<B::Mesh> {
    let started = Instant::now();
    let mut part = GroupPart {
        items: Vec::with_capacity(members.len()),
        origins: Vec::with_capacity(members.len()),
        ms: BuildMs::default(),
    };
    let cancel = || stopping.load(Ordering::Acquire);
    for member in members {
        let key = member.kind.key();
        let rev = member.revisions[0];
        let built = contained(|| {
            with_scratch(|scratch| {
                let mut ms = BuildMs::default();
                build_one(ctx, member, key, &cancel, scratch, &mut ms).map(|done| (done, ms))
            })
        });
        let (outcome, origin) = match built {
            Ok(Some((done, ms))) => {
                part.ms.classify += ms.classify;
                part.ms.fill += ms.fill;
                part.ms.mesh += ms.mesh;
                part.ms.prepare += ms.prepare;
                done
            }
            Ok(None) => (
                BuildOutcome::Failed("the producer shut down".to_owned()),
                Origin::Built,
            ),
            Err(message) => (
                BuildOutcome::Failed(format!("the build job panicked: {message}")),
                Origin::Built,
            ),
        };
        part.items.push((key, rev, outcome));
        part.origins.push(origin);
    }
    part.ms.total = ms_since(started);
    part
}

// The tests print what they measure (as the other crates' measurement tests do).
#[cfg(test)]
mod timing;

#[cfg(test)]
#[allow(clippy::print_stdout)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use cp_core::coords::LodKey;
    use cp_core::hash::Rng;
    use cp_core::ids::{BlockStateId, BodyId, GridId};
    use cp_core::math::IVec3;
    use cp_mesh::{ChunkMesh, Layer, MeshInput, MeshTables, Mesher};
    use cp_voxel::{CellEdit, NodeClass, VoxelSnapshot, VoxelWorld};

    use super::*;
    use crate::produce::queue::{Job, Load};
    use crate::produce::tests_support::{
        RecordingBackend, hills_tables, hills_world, request, voxel_tables,
    };

    const GRID: GridId = GridId::Body(BodyId(7));

    fn context(backend: &Arc<RecordingBackend>) -> JobContext<RecordingBackend> {
        JobContext {
            backend: Arc::clone(backend),
            tables: hills_tables(),
            disk: None,
            writes: None,
        }
    }

    /// The E2 pipeline of `cp-app/src/scene/build.rs`: classify, padded sample, mesh.
    fn e2_pipeline(snapshot: &VoxelSnapshot, key: LodKey) -> Option<ChunkMesh> {
        if snapshot.classify(key) == NodeClass::Empty {
            return None;
        }
        let padded = snapshot.sample_padded(key);
        let tables = hills_tables();
        let input = MeshInput {
            cells: padded.cells(),
            authored: padded.authored(),
            level: padded.level(),
            tables: MeshTables {
                flags: &tables.flags,
                render: &tables.render,
                cull_group: &tables.cull_group,
            },
        };
        Some(Mesher::new().mesh(&input).expect("the hills mesh"))
    }

    /// `solid_faces` says a quadrant is solid exactly when all its 256 boundary cells are
    /// cubes of the opaque layer, on real surface chunks of the hills (edited ones included).
    #[test]
    fn solid_face_quadrants_equal_the_boundary_cells() {
        let (world, keys) = edited_hills();
        let snapshot = world.snapshot();
        let tables = hills_tables();
        let (mut solid, mut open, mut meshes) = (0_u32, 0_u32, 0_u32);
        for &key in &keys {
            let Some(mesh) = e2_pipeline(&snapshot, key) else {
                continue;
            };
            meshes += 1;
            let padded = snapshot.sample_padded(key);
            let bits = solid_faces(&mesh);
            assert_eq!(bits, summarize(&mesh).solid_faces);
            for face in FACE_STORAGE_ORDER {
                let axis = face.axis();
                let boundary = if face.is_negative() { 0 } else { 31 };
                for q in 0..4_i32 {
                    let mut all = true;
                    for v in 0..16 {
                        for u in 0..16 {
                            let mut cell = [0_i32; 3];
                            cell[axis] = boundary;
                            cell[face.u_axis()] = u + 16 * (q & 1);
                            cell[face.v_axis()] = v + 16 * (q >> 1);
                            let state = padded.get(cell[0], cell[1], cell[2]);
                            // Opaque layer: cubes, and cutout cells from level 2 on.
                            let class = tables.render[state.index()].class;
                            all &= class == cp_core::block::RenderClass::Cube
                                || (class == cp_core::block::RenderClass::Cutout
                                    && key.level > cp_mesh::CUTOUT_MAX_LEVEL);
                        }
                    }
                    let bit = bits & (1 << (4 * storage_slot(face) + q as usize)) != 0;
                    assert_eq!(bit, all, "{key:?} {face:?} quadrant {q}");
                    solid += u32::from(all);
                    open += u32::from(!all);
                }
            }
        }
        println!("{meshes} meshes: {solid} solid quadrants, {open} open ones");
        assert!(meshes > 100 && solid > 200 && open > 200);
        // An empty mesh has no solid quadrant.
        assert_eq!(solid_faces(&ChunkMesh::new()), 0);
    }

    /// An edited hills world and keys near the surface, around the edits and at random.
    fn edited_hills() -> (VoxelWorld, Vec<LodKey>) {
        let mut world = hills_world(11);
        let snapshot = world.snapshot();
        let mut rng = Rng::new(2024, 1);
        let mut edits = Vec::new();
        let mut keys = Vec::new();
        for i in 0..12 {
            let x = rng.range_u32(0, 2000) as i32 - 1000;
            let z = rng.range_u32(0, 2000) as i32 - 1000;
            let top = ground_top(&snapshot, x, z);
            // A dug pit and a pillar of stone at chunk corners and in the open.
            for dy in 0..3 {
                for dx in 0..3 {
                    edits.push(CellEdit {
                        cell: IVec3::new(x + dx, top - dy, z),
                        state: BlockStateId::AIR,
                    });
                }
            }
            for dy in 1..6 {
                edits.push(CellEdit {
                    cell: IVec3::new(x + 5, top + dy, z + 3),
                    state: BlockStateId(17),
                });
            }
            let cell = IVec3::new(x, top, z);
            for level in 0..=4_u8 {
                let key = LodKey::containing(level, cell);
                keys.push(key);
                // Face neighbours: their halo changed.
                keys.push(LodKey::new(level, key.pos + IVec3::X));
                keys.push(LodKey::new(level, key.pos - IVec3::Y));
            }
            if i % 3 == 0 {
                edits.push(CellEdit {
                    cell: IVec3::new(x & !31, top, z & !31),
                    state: BlockStateId(17),
                });
            }
        }
        world.apply(&edits);
        // Surface chunks of levels 0..=5 at random columns, plus air and deep ones.
        let snapshot = world.snapshot();
        while keys.len() < 300 {
            let level = rng.range_u32(0, 6) as u8;
            let x = rng.range_u32(0, 6000) as i32 - 3000;
            let z = rng.range_u32(0, 6000) as i32 - 3000;
            let top = ground_top(&snapshot, x, z);
            let dy = match keys.len() % 10 {
                0 => 300,
                1 => -400,
                _ => 0,
            };
            keys.push(LodKey::containing(level, IVec3::new(x, top + dy, z)));
        }
        keys.truncate(300);
        (world, keys)
    }

    /// The level-0 ground top of column `(x, z)` (the first non-air cell from above).
    fn ground_top(snapshot: &VoxelSnapshot, x: i32, z: i32) -> i32 {
        let mut y = 400;
        while y > -400 && snapshot.cell_state(IVec3::new(x, y, z)) == BlockStateId::AIR {
            y -= 1;
        }
        y
    }

    #[test]
    fn single_jobs_equal_the_e2_pipeline_on_300_hills_keys() {
        let (world, keys) = edited_hills();
        let snapshot = Arc::new(world.snapshot());
        let backend = Arc::new(RecordingBackend::default());
        let ctx = context(&backend);
        let load = Load::default();
        let (mut meshed, mut empty, mut void, mut edited) = (0, 0, 0, 0);
        for (seq, &key) in keys.iter().enumerate() {
            let mut req = request(GRID, BuildKind::Single { key }, &snapshot);
            req.revisions[0] = snapshot.revision(key);
            edited += usize::from(snapshot.revision(key) != 0);
            let job = Job::pending(req, seq as u64, 0, [None; 8], &load);
            let built = build_request(&ctx, &job, &|| false).expect("never cancelled");
            assert_eq!(built.items.len(), 1);
            let (item_key, rev, outcome) = &built.items[0];
            assert_eq!((*item_key, *rev), (key, snapshot.revision(key)));
            let reference = e2_pipeline(&snapshot, key);
            match (outcome, reference) {
                (BuildOutcome::Void { class, .. }, None) => {
                    assert_eq!(*class, NodeClass::Empty, "{key:?}");
                    empty += 1;
                }
                (BuildOutcome::Void { .. }, Some(mesh)) => {
                    // Cells, but nothing the backend uploads.
                    assert_eq!(summarize(&mesh).quads, 0, "{key:?}");
                    void += 1;
                }
                (BuildOutcome::Mesh { mesh, summary, .. }, Some(reference)) => {
                    let recorded = backend.mesh(mesh.0).expect("recorded");
                    assert_eq!(recorded, reference, "{key:?}: the mesh differs");
                    assert_eq!(*summary, summarize(&reference));
                    meshed += 1;
                }
                (outcome, reference) => {
                    panic!(
                        "{key:?}: {outcome:?} against {:?}",
                        reference.map(|m| m.quads.len())
                    )
                }
            }
        }
        println!(
            "E2 pipeline on {} hills keys ({edited} edited or halo-edited): {meshed} meshed, \
             {empty} empty, {void} void",
            keys.len()
        );
        assert!(
            meshed >= 100 && empty >= 5 && edited >= 20,
            "{meshed} {empty} {edited}"
        );
    }

    #[test]
    fn family_jobs_equal_eight_single_jobs() {
        let (world, keys) = edited_hills();
        let snapshot = Arc::new(world.snapshot());
        let backend = Arc::new(RecordingBackend::default());
        let ctx = context(&backend);
        let load = Load::default();
        let mut parents: Vec<LodKey> = keys
            .iter()
            .filter_map(|k| k.parent())
            .filter(|p| p.level <= 5)
            .collect();
        parents.sort();
        parents.dedup();
        parents.truncate(60);
        let mut families = 0;
        let mut compared = 0;
        for (seq, &parent) in parents.iter().enumerate() {
            let children = parent.children();
            let mut req = request(GRID, BuildKind::Family { parent }, &snapshot);
            req.revisions = core::array::from_fn(|i| snapshot.revision(children[i]));
            let job = Job::pending(req, seq as u64, 0, [None; 8], &load);
            let built = build_request(&ctx, &job, &|| false).expect("never cancelled");
            assert_eq!(built.items.len(), 8);
            families += 1;
            for (i, (child, rev, outcome)) in built.items.iter().enumerate() {
                assert_eq!(*child, children[i]);
                assert_eq!(*rev, snapshot.revision(children[i]));
                let mut single = request(GRID, BuildKind::Single { key: *child }, &snapshot);
                single.revisions[0] = *rev;
                let single_job = Job::pending(single, 1000 + seq as u64, 0, [None; 8], &load);
                let one = build_request(&ctx, &single_job, &|| false).expect("never cancelled");
                let (_, _, expected) = &one.items[0];
                match (outcome, expected) {
                    (
                        BuildOutcome::Void {
                            class: a,
                            subtree_empty: sa,
                        },
                        BuildOutcome::Void {
                            class: b,
                            subtree_empty: sb,
                        },
                    ) => assert_eq!((a, sa), (b, sb), "{child:?}"),
                    (
                        BuildOutcome::Mesh {
                            class: a,
                            mesh: ma,
                            summary: sa,
                        },
                        BuildOutcome::Mesh {
                            class: b,
                            mesh: mb,
                            summary: sb,
                        },
                    ) => {
                        assert_eq!((a, sa), (b, sb), "{child:?}");
                        assert_eq!(backend.mesh(ma.0), backend.mesh(mb.0), "{child:?}");
                        compared += 1;
                    }
                    (a, b) => panic!("{child:?}: family {a:?}, single {b:?}"),
                }
            }
        }
        println!("{families} families equal their eight single jobs ({compared} meshes)");
        assert!(compared >= 50, "{compared}");
    }

    #[test]
    fn quick_void_children_are_left_out_and_known_ones_are_not_built() {
        let world = crate::produce::tests_support::shaped_world();
        let snapshot = Arc::new(world.snapshot());
        let backend = Arc::new(RecordingBackend::default());
        let ctx = JobContext {
            backend: Arc::clone(&backend),
            tables: crate::produce::tests_support::stream_tables(),
            disk: None,
            writes: None,
        };
        let load = Load::default();
        // A level-1 parent across the top face of the shaped cube: its upper children are
        // quick-Empty, its lower ones cross the surface.
        let parent = crate::produce::tests_support::surface_parent();
        let children = parent.children();
        let skip = (0..8)
            .filter(|&i| {
                snapshot.quick_class(children[i]) == Some(NodeClass::Empty)
                    || snapshot.quick_subtree_empty(children[i])
            })
            .fold(0_u8, |bits, i| bits | 1 << i);
        assert!(skip != 0 && skip != 0xff, "{skip:#010b}");
        let mut known = [None; 8];
        let first_built = (0..8)
            .find(|i| skip & (1 << i) == 0)
            .expect("a child to build");
        known[first_built] = Some((NodeClass::Mixed, false));
        let mut req = request(GRID, BuildKind::Family { parent }, &snapshot);
        req.revisions = [0; 8];
        let job = Job::pending(req, 1, skip, known, &load);
        let built = build_request(&ctx, &job, &|| false).expect("never cancelled");
        let keys: Vec<LodKey> = built.items.iter().map(|(k, _, _)| *k).collect();
        let expected: Vec<LodKey> = (0..8)
            .filter(|i| skip & (1 << i) == 0)
            .map(|i| children[i])
            .collect();
        assert_eq!(
            keys, expected,
            "quick-void children are left out, order kept"
        );
        let position = expected
            .iter()
            .position(|&k| k == children[first_built])
            .expect("kept");
        assert_eq!(built.origins[position], Origin::Known);
        assert!(matches!(
            built.items[position].2,
            BuildOutcome::Void {
                class: NodeClass::Mixed,
                subtree_empty: false
            }
        ));
        assert!(
            !backend.prepared().contains(&children[first_built]),
            "a known child is not built"
        );
    }

    #[test]
    fn cancelled_samples_return_nothing_and_keep_the_buffer() {
        let world = hills_world(3);
        let snapshot = Arc::new(world.snapshot());
        let backend = Arc::new(RecordingBackend::default());
        let ctx = context(&backend);
        let load = Load::default();
        let key = LodKey::containing(0, IVec3::new(0, ground_top(&snapshot, 0, 0), 0));
        let job = Job::pending(
            request(GRID, BuildKind::Single { key }, &snapshot),
            1,
            0,
            [None; 8],
            &load,
        );
        assert!(build_request(&ctx, &job, &|| true).is_none());
        let family = Job::pending(
            request(
                GRID,
                BuildKind::Family {
                    parent: key.parent().expect("a parent"),
                },
                &snapshot,
            ),
            2,
            0,
            [None; 8],
            &load,
        );
        assert!(build_request(&ctx, &family, &|| true).is_none());
        assert!(backend.prepared().is_empty());
        // The thread's buffer survived the cancel.
        SCRATCH.with(|s| assert!(s.borrow().padded.is_some()));
    }

    #[test]
    fn panics_are_contained_per_group_member() {
        let world = hills_world(5);
        let snapshot = Arc::new(world.snapshot());
        let backend = Arc::new(RecordingBackend::default());
        let top = ground_top(&snapshot, 10, 10);
        let bad = LodKey::containing(0, IVec3::new(10, top, 10));
        backend.panic_on(bad);
        let ctx = context(&backend);
        let good = LodKey::new(0, bad.pos + IVec3::X * 3);
        let members = vec![
            request(GRID, BuildKind::Single { key: good }, &snapshot),
            request(GRID, BuildKind::Single { key: bad }, &snapshot),
        ];
        let part = build_group_part(&ctx, &members, &AtomicBool::new(false));
        assert_eq!(part.items.len(), 2);
        assert!(!matches!(part.items[0].2, BuildOutcome::Failed(_)));
        assert!(matches!(&part.items[1].2, BuildOutcome::Failed(m) if m.contains("panicked")));
        // The scratch was rebuilt and works.
        let again = build_group_part(&ctx, &members[..1], &AtomicBool::new(false));
        assert!(!matches!(again.items[0].2, BuildOutcome::Failed(_)));
    }

    #[test]
    fn edits_suppress_the_same_parent_in_both_halos() {
        fn overridden(snapshot: &VoxelSnapshot, key: LodKey, p: [i8; 3]) -> bool {
            let [x, y, z] = p.map(i32::from);
            let target = key.pos * 32 + IVec3::new(x, y, z);
            let mut found = None;
            snapshot.visit_overrides(key.level, cp_voxel::padded_cells(key), |at, state| {
                if at == target {
                    found = Some(state);
                }
            });
            if let Some(state) = found {
                assert_eq!(
                    snapshot.sample_padded(key).cells()[padded_index(x, y, z)],
                    state
                );
            }
            found.is_some()
        }
        let mut world = hills_world(11);
        let p = IVec3::new(-512, 512, 512);
        // Two pairs of structural children survive downsampling to L4.
        // The lone marker in the cell above leaves only its authored bit.
        world.apply(&[0, 4, 8, 12, 16].map(|x| CellEdit {
            cell: p + if x == 16 { IVec3::Y * 16 } else { IVec3::X * x },
            state: BlockStateId(17),
        }));
        let snapshot = world.snapshot();
        let owner = LodKey::containing(4, p);
        assert!(overridden(&snapshot, owner, [0, 0, 0]));
        assert!(overridden(
            &snapshot,
            LodKey::new(4, owner.pos - IVec3::X),
            [32, 0, 0]
        ));
        assert!(overridden(
            &snapshot,
            LodKey::new(4, owner.pos - IVec3::Z),
            [0, 0, 32]
        ));
        assert!(
            snapshot
                .override_layer(owner)
                .unwrap()
                .is_authored(cp_core::coords::cell_index(0, 1, 0))
        );
        assert!(!overridden(&snapshot, owner, [0, 1, 0]));
        assert!(!overridden(
            &snapshot,
            LodKey::new(4, owner.pos - IVec3::X),
            [32, 1, 0]
        ));
    }

    #[test]
    fn a_single_missing_half_cell_opens_the_boundary_quadrant() {
        let tables = hills_tables();
        let stone = BlockStateId(17);
        let cells = vec![stone; PADDED_VOLUME];
        let input = MeshInput {
            cells: &cells,
            authored: None,
            level: 4,
            tables: MeshTables {
                flags: &tables.flags,
                render: &tables.render,
                cull_group: &tables.cull_group,
            },
        };
        let mut mesher = Mesher::new();
        let mut mesh = mesher.mesh(&input).unwrap();
        let full = solid_faces(&mesh);
        assert_eq!(full, 0x00ff_ffff);
        let mut octet = [stone; 8];
        octet[1] = BlockStateId::AIR;
        mesher
            .mesh_refined_into(&input, &[([31, 8, 8], octet)], &mut mesh)
            .unwrap();
        assert_eq!(solid_faces(&mesh), full & !1);
    }

    #[test]
    fn refined_land_seals_each_l3_l4_seam() {
        use crate::{CubeFrame, land_mesh_source, land_patches, walls::solid_towards};
        use cp_core::{face::Face, math::DVec3};
        use cp_worldgen::{CubeShape, land::LandSource};

        // Rasterise the actual boundary rectangles on the common 8 m grid.
        // Include only the wall direction allowed by the neighbour's summary.
        fn boundary(mesh: &ChunkMesh, face: Face, scale: usize, walls: bool) -> [[bool; 64]; 64] {
            let mut covered = [[false; 64]; 64];
            for layer in [Layer::Opaque, Layer::Fluid] {
                let wall = if walls {
                    mesh.wall_quads(layer, face)
                } else {
                    &[]
                };
                for q in mesh.regular_quads(layer, face).iter().chain(wall) {
                    let cell = q.cell_half();
                    if cell[face.axis()] != if face.is_negative() { 0 } else { 63 } {
                        continue;
                    }
                    let u = cell[face.u_axis()] as usize / scale;
                    let v = cell[face.v_axis()] as usize / scale;
                    for row in &mut covered[v..v + q.height_half() as usize / scale] {
                        row[u..u + q.width_half() as usize / scale].fill(true);
                    }
                }
            }
            covered
        }

        let tables = hills_tables();
        let shape = CubeShape {
            edge: 40960,
            grid_offset: 1365,
            sea_level: 0.,
        };
        let cube = CubeFrame {
            centre: DVec3::splat(1365.),
            half_edge: 20480.,
        };
        let source = LandSource::from_toml(
            14159,
            shape,
            include_str!("../../../cp-worldgen/content/base/land/heimat.toml"),
            |key| {
                let name = key.strip_prefix("cubeplanet:")?.trim_end_matches("_oak");
                tables
                    .state_keys
                    .iter()
                    .position(|k| k.strip_prefix("test:") == Some(name))
                    .map(|id| BlockStateId(id as u32))
            },
            &tables.flags,
        )
        .unwrap();
        let base = land_mesh_source(Arc::new(source.cover_from_three()), cube);
        let mut mesher = Mesher::new();
        let mut build = |key: LodKey| {
            let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME];
            base.fill(key.level, cp_voxel::padded_cells(key), &mut cells, &|| {
                false
            })
            .unwrap();
            let edits = land_patches(&*base, key, Some(&cube), &|| false).unwrap();
            let input = MeshInput {
                cells: &cells,
                authored: None,
                level: key.level,
                tables: MeshTables {
                    flags: &tables.flags,
                    render: &tables.render,
                    cull_group: &tables.cull_group,
                },
            };
            let mut mesh = ChunkMesh::new();
            mesher.mesh_refined_into(&input, &edits, &mut mesh).unwrap();
            let patches: std::collections::BTreeMap<_, _> = edits.into_iter().collect();
            (mesh, move |p: [i32; 3]| {
                let parent = p.map(|x| x >> (key.level - 3));
                let [x, y, z] = parent;
                let Some(children) = patches.get(&parent.map(|i| i as i8)) else {
                    return cells[padded_index(x, y, z)];
                };
                let [a, b, c] = p.map(|d| (d & 1) as usize);
                children[a + 2 * c + 4 * b]
            })
        };
        let coarse = LodKey::containing(4, IVec3::new(2154, 610, 21967));
        let (parent, coarse_state) = build(coarse);
        assert!(parent.quads.iter().any(|q| q.is_half()));
        let mut exposed = 0;
        for face in [Face::PosX, Face::NegX, Face::PosY, Face::NegY] {
            let other = LodKey::new(4, coarse.pos + face.normal());
            for child in other.children() {
                let offset = child.pos - other.pos * 2;
                if offset[face.axis()] != i32::from(face.is_negative()) {
                    continue;
                }
                let (fine, fine_state) = build(child);
                let coarse_faces = boundary(
                    &parent,
                    face,
                    1,
                    !solid_towards(coarse, face, child, solid_faces(&fine)),
                );
                let fine_faces = boundary(
                    &fine,
                    face.opposite(),
                    2,
                    !solid_towards(child, face.opposite(), coarse, solid_faces(&parent)),
                );
                for v in 0..32 {
                    for u in 0..32 {
                        let edge = face.u_dir() * u + face.v_dir() * v;
                        let mut p = offset * 32 + edge;
                        let mut q = edge;
                        p[face.axis()] = if face.is_negative() { 0 } else { 63 };
                        q[face.axis()] = if face.is_negative() { 31 } else { 0 };
                        let a = coarse_state(p.to_array()).is_air();
                        let b = fine_state(q.to_array()).is_air();
                        if a == b {
                            continue;
                        }
                        exposed += 1;
                        let visible = if a {
                            fine_faces[v as usize][u as usize]
                        } else {
                            coarse_faces[p[face.v_axis()] as usize][p[face.u_axis()] as usize]
                        };
                        assert!(visible, "unsealed {face:?} at {p:?} / {q:?} in {child:?}");
                    }
                }
            }
        }
        assert!(exposed > 0);
    }

    #[test]
    fn interior_classes_and_summaries() {
        let tables = voxel_tables();
        let flags: &[cp_core::block::BlockFlags] = &tables.flags;
        let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME];
        assert_eq!(class_of_cells(&cells, flags), NodeClass::Empty);
        // Halo cells never count.
        cells[padded_index(-1, 0, 0)] = BlockStateId(1);
        cells[padded_index(32, 5, 5)] = BlockStateId(1);
        assert_eq!(class_of_cells(&cells, flags), NodeClass::Empty);
        cells[padded_index(31, 31, 31)] = BlockStateId(1);
        assert_eq!(class_of_cells(&cells, flags), NodeClass::Mixed);
        let mut full = vec![BlockStateId(1); PADDED_VOLUME];
        assert_eq!(class_of_cells(&full, flags), NodeClass::Opaque);
        full[padded_index(0, 0, 0)] = BlockStateId(2);
        assert_eq!(
            class_of_cells(&full, flags),
            NodeClass::Mixed,
            "a non-opaque solid"
        );
        // A summary counts what the backend uploads.
        let stream = crate::produce::tests_support::stream_tables();
        let mut stone = vec![BlockStateId::AIR; PADDED_VOLUME];
        for y in -1..=32 {
            for z in -1..=32 {
                for x in -1..=32 {
                    if y < 10 {
                        stone[padded_index(x, y, z)] = BlockStateId(1);
                    }
                }
            }
        }
        let input = MeshInput {
            cells: &stone,
            authored: None,
            level: 0,
            tables: MeshTables {
                flags: &stream.flags,
                render: &stream.render,
                cull_group: &stream.cull_group,
            },
        };
        let mesh = Mesher::new().mesh(&input).expect("stone meshes");
        let summary = summarize(&mesh);
        let opaque = mesh.layer(Layer::Opaque);
        assert_eq!(summary.regular_quads as usize, opaque.regular_len());
        assert_eq!(summary.quads as usize, opaque.len());
        // Walls on the four sides and the bottom, none on top.
        assert_eq!(summary.wall_faces, 0b11_1101);
        assert_eq!(summary.bounds, Some([[0, 0, 0], [31, 9, 31]]));
    }
}
