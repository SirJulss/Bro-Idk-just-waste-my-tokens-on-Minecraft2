//! Per-eye detail residency. Workers own immutable snapshots. Only the frame thread
//! publishes lists, at the same boundary as the corresponding voxel meshes.

use super::Rules;
use crate::{scene::stream_glue::SceneSink, universe::worlds::World};
use cp_core::{
    coords::{ChunkKey, LodKey},
    math::DVec3,
};
use cp_jobs::{JobClass, JobHandle, JobSpawner, Priority};
use cp_render::voxel::{ObjectId, PlantInstance, PreparedChunk};
use cp_stream::{
    Display, Refusal, RefusalReason, RefusedGroup, RenderSink, SinkCapacity, SinkChunk, SinkGroup,
};
use cp_voxel::{EditReceipt, VoxelSnapshot};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, sync::Arc, time::Instant};

type Cut = (DVec3, f64, u8);
type List = Box<[PlantInstance]>;
type Work = JobHandle<Option<([List; 2], u64)>>;

// A padded sample costs 157,216 bytes while building. Keep ordinary streaming
// below 630 kB of simultaneous sample buffers and leave workers for the mesh.
// Edits bypass this queue so an entire dirty group can start together.
const STREAM_JOBS: usize = 4;

// Each band keeps a strict subset of the previous one. Only the grass
// thins. A distant flower, fern or bell keeps its silhouette to the rim.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Band {
    #[default]
    Near,
    Middle,
    Far,
}

fn last_band(plant: PlantInstance) -> Band {
    if plant.shape() > 2 || plant.lod_rank() < 0.08 {
        Band::Far
    } else if plant.lod_rank() < 0.30 {
        Band::Middle
    } else {
        Band::Near
    }
}

/// Repack only across 4 m steps. Five metres cover both the step's half diagonal
/// and the move from a cell centre to its most distant attachment point.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    centre: DVec3,
    radius2: f64,
}

impl Range {
    fn new(eye: DVec3, radius: f32) -> Self {
        let padded = f64::from(radius) + 5.;
        Self {
            centre: (eye / 4.).floor() * 4. + DVec3::splat(2.),
            radius2: padded * padded,
        }
    }

    fn contains(self, centre: DVec3) -> bool {
        let delta = (centre - self.centre).abs() - DVec3::splat(16.);
        delta.max(DVec3::ZERO).length_squared() <= self.radius2
    }

    fn visible(self, cut: &[Cut]) -> impl Iterator<Item = LodKey> {
        cut.iter()
            .filter(move |&&(centre, _, level)| level == 0 && self.contains(centre))
            .map(|&(centre, _, _)| LodKey::containing(0, centre.as_ivec3()))
    }

    fn distance(self, key: LodKey) -> u32 {
        let centre = key.origin_voxel().as_dvec3() + DVec3::splat(16.);
        self.centre.distance_squared(centre) as u32
    }

    fn draws(self, plant: PlantInstance) -> bool {
        let cell = plant.cell().as_dvec3() + DVec3::splat(0.5);
        let d2 = self.centre.distance_squared(cell);
        // Match the end of the four metre fade in vs_plant, plus the same
        // five metre margin that protects the outside of the ring.
        let rank = f64::from(plant.lod_rank());
        let end = match last_band(plant) {
            Band::Near => 12. + (1. - rank) * 10.,
            Band::Middle => 24. + (0.30 - rank) * 36.,
            Band::Far => return d2 <= self.radius2,
        };
        d2 <= self.radius2 && d2 <= (end + 5.) * (end + 5.)
    }

    fn band(self, key: LodKey) -> Band {
        // Start refilling a chunk at least eight metres before it needs
        // a denser list, even when approaching a corner diagonally.
        let centre = key.origin_voxel().as_dvec3() + DVec3::splat(16.);
        let delta = (centre - self.centre).abs() - DVec3::splat(16.);
        let d2 = delta.max(DVec3::ZERO).length_squared();
        if d2 <= 32. * 32. {
            Band::Near
        } else if d2 <= 45. * 45. {
            Band::Middle
        } else {
            Band::Far
        }
    }
}

#[derive(Default)]
struct Times {
    count: u64,
    total_us: u64,
    max_us: u64,
}

/// Only the frame thread takes results. Either slot can retire independently.
/// The last slot cancels the worker, including on a tier change.
struct Batch {
    job: Work,
    ready: [Cell<Option<(List, u64)>>; 2],
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.job.cancel();
    }
}

struct Pending(Rc<Batch>, usize);

impl Pending {
    fn new(job: Work) -> Self {
        Self(
            Rc::new(Batch {
                job,
                ready: Default::default(),
            }),
            0,
        )
    }

    fn take(&self) -> Option<(List, u64)> {
        if let Some(result) = self.0.job.try_take() {
            let (lists, us) = match result {
                Ok(Some(output)) => output,
                Ok(None) => Default::default(),
                Err(error) => {
                    log::warn!("plant worker failed: {error}");
                    Default::default()
                }
            };
            for (ready, list) in self.0.ready.iter().zip(lists) {
                ready.set(Some((list, us)));
            }
        }
        self.0.ready[self.1].take()
    }
}

#[derive(Default)]
struct Slot {
    revision: u64,
    #[cfg(test)]
    worker_us: u64,
    pending: Option<Pending>,
    staged: Option<List>,
    shown: List,
    band: Band,
    trimmed_for: Option<Range>,
    edit: bool,
    visible: bool,
    hidden_frames: u8,
}

impl Slot {
    fn start(&mut self, revision: u64, edit: bool, job: Pending) {
        self.pending = Some(job);
        self.staged = None;
        self.revision = revision;
        self.edit = edit;
        self.hidden_frames = 0;
    }

    fn poll(&mut self, times: &mut Times) -> bool {
        let Some(job) = &self.pending else {
            return true;
        };
        let Some((list, us)) = job.take() else {
            return false;
        };
        self.pending = None;
        self.staged = Some(list);
        #[cfg(test)]
        {
            self.worker_us = us;
        }
        times.count += 1;
        times.total_us += us;
        times.max_us = times.max_us.max(us);
        true
    }

    fn publish(&mut self) -> bool {
        self.edit = false;
        let Some(list) = self.staged.take() else {
            return false;
        };
        let changed = self.shown != list;
        self.shown = list;
        self.band = Band::Near;
        self.trimmed_for = None;
        changed
    }

    fn trim(&mut self, range: Range, room: usize) {
        if self.shown.len() > room {
            let mut list = std::mem::take(&mut self.shown).into_vec();
            list.truncate(room);
            self.shown = list.into_boxed_slice();
            self.trimmed_for = Some(range);
        }
    }

    fn thin(&mut self, band: Band) {
        if self.band < band {
            let mut list = std::mem::take(&mut self.shown).into_vec();
            list.retain(|plant| last_band(*plant) >= band);
            self.shown = list.into_boxed_slice();
            self.band = band;
        }
    }
}

/// Live Heimat lists for one quality tier. The draw order is independent of
/// worker completion order, including when the instance budget is reached.
pub(in crate::universe) struct Ring {
    jobs: JobSpawner,
    rules: Arc<Rules>,
    radius: f32,
    density: f32,
    range: Option<Range>,
    object: Option<ObjectId>,
    slots: BTreeMap<LodKey, Slot>,
    order: Vec<(u32, LodKey)>,
    draw: Vec<PlantInstance>,
    times: Times,
    repack: bool,
    changed: bool,
    settled: bool,
}

impl Ring {
    pub(super) fn new(jobs: JobSpawner, rules: Arc<Rules>, radius: f32, density: f32) -> Self {
        Self {
            jobs,
            rules,
            radius,
            density,
            range: None,
            object: None,
            slots: BTreeMap::new(),
            order: Vec::new(),
            draw: Vec::new(),
            times: Times::default(),
            repack: false,
            changed: true,
            settled: false,
        }
    }

    fn request(
        &mut self,
        snapshot: &Arc<VoxelSnapshot>,
        key: LodKey,
        neighbour: Option<LodKey>,
        priority: Priority,
    ) {
        let voxels = snapshot.clone();
        let rules = self.rules.clone();
        let density = self.density;
        let job = self.jobs.spawn(priority, move |token| {
            cp_core::profile_scope!("plants::build");
            let start = Instant::now();
            let cancel = || token.is_cancelled();
            let lists = if let Some(other) = neighbour {
                super::placement::build_pair(&rules, &voxels, [key, other], density, &cancel)?
            } else {
                [
                    super::build(&rules, &voxels, key, density, &cancel)?,
                    Vec::new(),
                ]
            }
            .map(Vec::into_boxed_slice);
            // Report the shared worker time per chunk, including both lists.
            let count = if neighbour.is_some() { 2 } else { 1 };
            Some((lists, (start.elapsed().as_micros() as u64).div_ceil(count)))
        });
        let pending = Pending::new(job);
        if let Some(other) = neighbour {
            self.slots.entry(other).or_default().start(
                snapshot.revision(other),
                false,
                Pending(pending.0.clone(), 1),
            );
        }
        self.slots.entry(key).or_default().start(
            snapshot.revision(key),
            priority.class == JobClass::Interactive,
            pending,
        );
    }

    /// Schedule from the last resident cut before streaming. The receipt already
    /// includes every changed face halo, even across a vertical chunk boundary.
    pub(in crate::universe) fn begin(
        &mut self,
        world: &World,
        eye: Option<DVec3>,
        visible: &[Cut],
        receipts: &[EditReceipt],
    ) {
        self.object = Some(world.object);
        let range = eye.map(|eye| Range::new(eye, self.radius));
        self.repack |= self.range != range;
        self.range = range;
        let Some(range) = range else {
            self.slots.clear();
            return;
        };
        for &key in receipts.iter().flat_map(|receipt| &receipt.dirty) {
            if key.level == 0
                && range.contains(key.origin_voxel().as_dvec3() + DVec3::splat(16.))
                && self
                    .slots
                    .get(&key)
                    .is_none_or(|s| s.revision != world.snapshot.revision(key))
            {
                self.request(
                    &world.snapshot,
                    key,
                    None,
                    Priority::new(JobClass::Interactive, 0),
                );
            }
        }
        self.schedule(&world.snapshot, range, visible);
    }

    fn schedule(&mut self, snapshot: &Arc<VoxelSnapshot>, range: Range, visible: &[Cut]) {
        self.order.clear();
        for key in range.visible(visible) {
            if self.slots.get(&key).is_none_or(|slot| {
                slot.revision != snapshot.revision(key)
                    || (!slot.edit
                        && slot.pending.is_none()
                        && (slot.band > range.band(key)
                            || slot.trimmed_for.is_some_and(|r| r != range)))
            }) {
                self.order.push((range.distance(key), key));
            }
        }
        self.order.sort_unstable_by(|a, b| b.cmp(a));
        let busy = self.slots.values().filter(|s| s.pending.is_some()).count();
        let mut room = STREAM_JOBS.saturating_sub(busy);
        while room > 0
            && let Some((distance, key)) = self.order.pop()
        {
            let mut neighbour = None;
            if super::placement::untouched(snapshot, key) {
                let axis = self.rules.column_axis(key);
                if let Some(index) = self.order.iter().rposition(|&(_, other)| {
                    let d = (key.pos - other.pos).abs();
                    d[axis] == 1
                        && d.length_squared() == 1
                        && super::placement::untouched(snapshot, other)
                }) {
                    // Keep the column together when a single slot frees up
                    // first. The next frame schedules the same nearest key.
                    if room < 2 {
                        break;
                    }
                    neighbour = Some(self.order.remove(index).1);
                }
            }
            self.request(
                snapshot,
                key,
                neighbour,
                Priority::new(JobClass::Streaming, distance),
            );
            room -= 1 + usize::from(neighbour.is_some());
        }
    }

    /// Keep mesh and detail changes in one upload group.
    pub(in crate::universe) fn wrap<'a>(
        &'a mut self,
        sink: SceneSink<'a>,
    ) -> impl RenderSink<PreparedChunk> + 'a {
        GroupSink { ring: self, sink }
    }

    /// Retire chunks that left the cut. Unrelated mesh changes do not touch the
    /// packed instance buffer. A newly inserted chunk gets its job next update.
    pub(in crate::universe) fn finish(&mut self, visible: &[Cut]) {
        self.settled = true;
        let Some(range) = self.range else {
            self.changed |= !self.draw.is_empty();
            self.draw.clear();
            return;
        };
        for slot in self.slots.values_mut() {
            slot.visible = false;
        }
        for key in range.visible(visible) {
            let Some(slot) = self.slots.get_mut(&key) else {
                self.settled = false;
                continue;
            };
            slot.visible = true;
            slot.hidden_frames = 0;
            if !slot.poll(&mut self.times) || slot.edit {
                self.settled = false;
            } else {
                self.repack |= slot.publish();
            }
        }
        self.slots.retain(|_, slot| {
            if slot.visible {
                return true;
            }
            self.repack |= !slot.shown.is_empty();
            // A receipt can open a previously empty chunk. Keep its pending
            // list through the edit group's two-frame admission window.
            slot.hidden_frames += 1;
            slot.edit && slot.hidden_frames <= 2
        });
        if std::mem::take(&mut self.repack) {
            self.pack(range);
        }
    }

    fn pack(&mut self, range: Range) {
        // Bound CPU residency and the two copies of the upload separately.
        // At 20 bytes per root this costs at most 6.4 MB on High and 60 MB
        // on Maximum, leaving room for jobs and bookkeeping.
        let (limit, mut room) = if self.radius <= 64. {
            (60_000, 200_000)
        } else if self.radius <= 96. {
            (180_000, 700_000)
        } else {
            (600_000, 1_800_000)
        };
        self.order.clear();
        let mut count = 0;
        for (&key, slot) in &mut self.slots {
            if slot.visible && !slot.shown.is_empty() {
                slot.thin(range.band(key));
                self.order.push((range.distance(key), key));
                count += slot.shown.len();
            }
        }
        self.order.sort_unstable();
        self.changed |= !self.draw.is_empty();
        self.draw.clear();
        self.draw.reserve_exact(count.min(limit));
        for &(_, key) in &self.order {
            let slot = self.slots.get_mut(&key).expect("ordered slot");
            slot.trim(range, room);
            room -= slot.shown.len();
            if self.draw.len() == limit {
                continue;
            }
            for plant in &slot.shown {
                if range.draws(*plant) {
                    self.draw.push(*plant);
                    if self.draw.len() == limit {
                        break;
                    }
                }
            }
        }
        self.changed |= !self.draw.is_empty();
    }

    pub(in crate::universe) fn instances(&self) -> &[PlantInstance] {
        &self.draw
    }

    pub(in crate::universe) fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub(in crate::universe) fn settled(&self) -> bool {
        self.settled
    }

    /// Resident CPU payload bytes, total worker µs, completed jobs, peak worker µs.
    #[cfg(test)]
    pub(in crate::universe) fn stats(&self) -> (usize, u64, u64, u64) {
        use std::mem::{size_of, size_of_val};
        let mut bytes = size_of::<Self>()
            + self.draw.capacity() * size_of::<PlantInstance>()
            + self.order.capacity() * size_of::<(u32, LodKey)>();
        for slot in self.slots.values() {
            bytes += size_of::<(LodKey, Slot)>()
                + size_of_val(slot.shown.as_ref())
                + slot.staged.as_deref().map_or(0, size_of_val);
        }
        (
            bytes,
            self.times.total_us,
            self.times.count,
            self.times.max_us,
        )
    }
}

struct GroupSink<'a> {
    ring: &'a mut Ring,
    sink: SceneSink<'a>,
}

/// A refused mesh reservation must keep every old plant list intact.
fn commit_group<T, E>(
    slots: &mut BTreeMap<LodKey, Slot>,
    keys: &[LodKey],
    repack: &mut bool,
    result: Result<T, E>,
) -> Result<T, E> {
    let value = result?;
    for key in keys {
        *repack |= slots.get_mut(key).expect("pending edit").publish();
    }
    Ok(value)
}

impl RenderSink<PreparedChunk> for GroupSink<'_> {
    fn insert(
        &mut self,
        key: ChunkKey,
        mesh: PreparedChunk,
        display: Display,
    ) -> Result<SinkChunk, Refusal<PreparedChunk>> {
        let home = self.ring.object == Some(mesh.object());
        let id = self.sink.insert(key, mesh, display)?;
        // A dirty key outside the previous cut can enter through a normal
        // split. No edit group was opened for it. Visibility still waits for
        // the streamer's resident cut in finish().
        if home && let Some(slot) = self.ring.slots.get_mut(&key.lod) {
            slot.edit = false;
        }
        Ok(id)
    }

    fn replace(
        &mut self,
        id: SinkChunk,
        mesh: PreparedChunk,
    ) -> Result<(), Refusal<PreparedChunk>> {
        let key = LodKey::containing(mesh.level(), mesh.origin());
        let home = self.ring.object == Some(mesh.object());
        self.sink.replace(id, mesh)?;
        if home && let Some(slot) = self.ring.slots.get_mut(&key) {
            slot.edit = false;
        }
        Ok(())
    }

    fn remove(&mut self, id: SinkChunk) {
        self.sink.remove(id);
    }

    fn set_display(&mut self, id: SinkChunk, display: Display) {
        self.sink.set_display(id, display);
    }

    fn apply_group(
        &mut self,
        group: SinkGroup<PreparedChunk>,
    ) -> Result<Vec<SinkChunk>, RefusedGroup<PreparedChunk>> {
        let keys: Vec<_> = group
            .inserts
            .iter()
            .map(|(_, mesh, _)| mesh)
            .chain(group.replaces.iter().map(|(_, mesh)| mesh))
            .filter(|mesh| mesh.level() == 0 && Some(mesh.object()) == self.ring.object)
            .map(|mesh| LodKey::containing(0, mesh.origin()))
            .filter(|key| self.ring.slots.get(key).is_some_and(|slot| slot.edit))
            .collect();
        for key in &keys {
            let slot = self.ring.slots.get_mut(key).expect("pending edit");
            if !slot.poll(&mut self.ring.times) {
                return Err(RefusedGroup {
                    group,
                    reason: RefusalReason::Other("waiting for edited plant lists".into()),
                });
            }
        }
        commit_group(
            &mut self.ring.slots,
            &keys,
            &mut self.ring.repack,
            self.sink.apply_group(group),
        )
    }

    fn is_resident(&self, id: SinkChunk) -> bool {
        self.sink.is_resident(id)
    }

    fn capacity(&self) -> SinkCapacity {
        self.sink.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::{face::Face, math::IVec3};
    use cp_jobs::JobSystem;

    fn tuft(x: i32) -> PlantInstance {
        PlantInstance::new(
            IVec3::new(x, 0, 0),
            Face::PosY,
            [0.5; 2],
            0,
            0.,
            1.,
            [1.; 3],
        )
    }

    #[test]
    fn home_start_workers_cover_the_exposed_meadow_and_release_the_ring() {
        check_meadow("home-start");
    }

    #[test]
    fn open_meadow_camera_has_grass_and_meets_the_high_floor() {
        check_meadow("meadow-0");
    }

    #[test]
    fn forest_stand_meets_the_high_floor_under_the_canopy() {
        check_meadow("forest-30");
    }

    fn check_meadow(view: &str) {
        use crate::{
            stage::Engine,
            universe::{generators, tour, worlds::surface_point},
        };
        use cp_voxel::{VoxelWorld, WorldConfig};
        use std::collections::BTreeSet;

        let engine = Engine::new().unwrap();
        let sys = tour::home_system().unwrap();
        let home = sys.find("cubeplanet:heimat").unwrap();
        let cube = sys.body(home).cube().unwrap();
        let (source, base) = generators::render(&sys, home, &engine).unwrap();
        let snapshot = Arc::new(
            VoxelWorld::new(
                base,
                engine.assets.voxel_tables(),
                WorldConfig::for_root_level(cube.root_level()),
            )
            .snapshot(),
        );
        let (face, a, b) = source.start_point();
        let start = surface_point(cube, &source, face, a, b, 1.7);
        let eye = cube.body_to_lattice(match view {
            "home-start" => start,
            "meadow-0" => crate::universe::measure::meadow_eye(cube, &source, &snapshot),
            "forest-30" => {
                crate::universe::route::forest_test_stand(&sys, home, start, &source, &snapshot).1
            }
            _ => unreachable!(),
        });
        let rules = Rules::resolve(
            &engine,
            source,
            cube.generator_seed,
            cube.grid_offset,
            cube.half_edge() + cube.sea_level,
        )
        .unwrap();
        let preset = crate::settings::Settings::for_tier(cp_render::settings::Tier::High)
            .unwrap()
            .plants
            .unwrap();
        let mut ring = Ring::new(
            engine.jobs.spawner(),
            Arc::new(rules),
            preset.radius_m,
            preset.density,
        );
        let range = Range::new(eye, preset.radius_m);
        ring.range = Some(range);
        // A conservative cut includes all intersecting chunks, even air or solid rock.
        let mut cut = Vec::new();
        let centre = LodKey::containing(0, eye.floor().as_ivec3()).pos;
        for i in 0..343 {
            let key = LodKey::lod0(centre + IVec3::new(i % 7, i / 7 % 7, i / 49) - IVec3::splat(3));
            cut.push((key.origin_voxel().as_dvec3() + DVec3::splat(16.), 16., 0));
        }
        let start = Instant::now();
        loop {
            ring.schedule(&snapshot, range, &cut);
            assert!(ring.slots.values().filter(|s| s.pending.is_some()).count() <= STREAM_JOBS);
            ring.finish(&cut);
            if ring.settled() {
                break;
            }
            assert!(start.elapsed().as_secs() < 15);
            std::thread::yield_now();
        }
        let grass = engine
            .assets
            .registry()
            .block("cubeplanet:grass")
            .unwrap()
            .state_for_up(face);
        let roots: BTreeSet<_> = ring
            .instances()
            .iter()
            .map(|p| p.cell().to_array())
            .collect();
        let (mut exposed, mut planted) = (0, 0);
        // Classify square metres by cell centre, sampling the plateaux
        // between the two fades and before the distant rim.
        let band_of = |cell: IVec3| {
            let d = (cell.as_dvec3() + DVec3::splat(0.5)).distance(eye);
            match d {
                0.0..=8.0 => Some(Band::Near),
                19.0..=20.0 => Some(Band::Middle),
                32.0..=40.0 => Some(Band::Far),
                _ => None,
            }
        };
        let mut area = [0; 3];
        for key in range.visible(&cut) {
            let chunk = snapshot.sample_padded(key);
            for i in 0..32768 {
                let p = IVec3::new(i % 32, i / 1024, i / 32 % 32);
                let cell = key.origin_voxel() + p;
                let above = p + face.normal();
                if chunk.get(p.x, p.y, p.z) == grass
                    && chunk.get(above.x, above.y, above.z).is_air()
                {
                    if let Some(band) = band_of(cell) {
                        area[band as usize] += 1;
                    }
                    if (cell.as_dvec3() + DVec3::splat(0.5)).distance(eye) <= 24. {
                        exposed += 1;
                        planted += i32::from(roots.contains(&cell.to_array()));
                    }
                }
            }
        }
        let (bytes, us, jobs, peak) = ring.stats();
        if let Some(dir) = std::env::var_os("CP_LIGHT_COST_OUT") {
            use std::fmt::Write as _;

            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            let instances = ring.instances().len();
            let mut blades = [0; 3];
            for &plant in ring.instances() {
                if plant.shape() <= 2
                    && let Some(band) = band_of(plant.cell())
                    && last_band(plant) >= band
                {
                    blades[band as usize] += 11;
                }
            }
            let mut bands = String::from("band,area_m2,blades,blades_per_m2\n");
            for (i, label) in ["0-8", "19-20", "32-40"].into_iter().enumerate() {
                let density = f64::from(blades[i]) / f64::from(area[i].max(1));
                writeln!(bands, "{label},{},{},{density}", area[i], blades[i]).unwrap();
            }
            std::fs::write(dir.join(format!("{view}-bands.csv")), bands).unwrap();
            std::fs::write(
                dir.join(format!("{view}.csv")),
                format!(
                    "planted,exposed,instances,cpu_bytes,jobs,worker_us,peak_us\n\
                     {planted},{exposed},{instances},{bytes},{jobs},{us},{peak}\n"
                ),
            )
            .unwrap();
            let mut rows = String::from(
                "chunk_x,chunk_y,chunk_z,instances,cpu_list_bytes,worker_us,short,bushy,tall,white,yellow,pink,foxglove,fern,fringe\n",
            );
            for (key, slot) in &ring.slots {
                let [x, y, z] = key.pos.to_array();
                let mut shapes = [0; 9];
                for plant in &slot.shown {
                    shapes[plant.shape() as usize] += 1;
                }
                let n = slot.shown.len();
                let bytes = size_of_val(slot.shown.as_ref());
                write!(rows, "{x},{y},{z},{n},{bytes},{}", slot.worker_us).unwrap();
                for count in shapes {
                    write!(rows, ",{count}").unwrap();
                }
                rows.push('\n');
            }
            std::fs::write(dir.join(format!("{view}-chunks.csv")), rows).unwrap();
        }
        assert!(exposed > 0 && planted * 2 >= exposed);
        assert!(ring.slots.values().all(|slot| slot.trimmed_for.is_none()));
        assert!(ring.instances().len() < 60_000);
        if view == "forest-30" {
            assert!(ring.instances().iter().any(|plant| plant.shape() == 7));
        }
        assert!(bytes + size_of_val(ring.instances()) < 8_000_000);
        assert!(ring.take_changed());
        ring.finish(&cut);
        assert!(!ring.take_changed());
        ring.range = None;
        ring.finish(&[]);
        assert!(ring.take_changed() && ring.instances().is_empty());
    }

    #[test]
    fn distance_thinning_keeps_every_root_until_its_shader_fade_finishes() {
        let range = Range::new(DVec3::splat(1.), 64.);
        for i in 0..256 {
            let plant = |x, shape| {
                PlantInstance::new(
                    IVec3::new(x, 2, 2),
                    Face::PosY,
                    [0.5; 2],
                    shape,
                    i as f32 * std::f32::consts::TAU / 256.,
                    1.,
                    [1.; 3],
                )
            };
            let rank = plant(0, 0).lod_rank();
            let end = if rank >= 0.30 {
                12. + (1. - rank) * 10.
            } else if rank >= 0.08 {
                24. + (0.30 - rank) * 36.
            } else {
                64.
            };
            assert!(range.draws(plant(end as i32 + 6, 0)));
            assert!(!range.draws(plant(end as i32 + 9, 0)));
            assert!(range.draws(plant(69, 3)));
            assert!(range.draws(plant(69, 7)));
        }
    }

    #[test]
    fn only_nearby_level_zero_chunks_enter_the_ring() {
        let visible = [
            (DVec3::new(-48., 16., 16.), 16., 0),
            (DVec3::splat(32.), 32., 1),
            (DVec3::new(80., 16., 16.), 16., 0),
        ];
        let range = Range::new(DVec3::ZERO, 40.);
        let keys = range.visible(&visible).collect::<Vec<_>>();
        assert_eq!(keys, [LodKey::lod0(IVec3::new(-2, 0, 0))]);
        assert_eq!(range, Range::new(DVec3::splat(3.9), 40.));
        assert_ne!(range, Range::new(DVec3::splat(4.), 40.));
    }

    #[test]
    fn the_cpu_border_yields_to_nearer_chunks_and_is_refilled_after_moving() {
        let range = Range::new(DVec3::ZERO, 40.);
        let mut slot = Slot {
            shown: vec![tuft(1), tuft(2)].into_boxed_slice(),
            ..Default::default()
        };
        slot.trim(range, 1);
        assert_eq!(slot.shown.as_ref(), [tuft(1)]);
        assert_eq!(slot.trimmed_for, Some(range));
        slot.staged = Some(vec![tuft(1), tuft(2)].into_boxed_slice());
        assert!(slot.publish());
        assert_eq!(slot.trimmed_for, None);
        assert_eq!(slot.shown.len(), 2);
    }

    #[test]
    fn edited_lists_wait_for_the_whole_mesh_group_to_succeed() {
        let jobs = JobSystem::new(1, "plant-test");
        let mut slot = Slot {
            shown: vec![tuft(1)].into_boxed_slice(),
            ..Default::default()
        };
        slot.start(
            2,
            true,
            Pending::new(jobs.spawn(Priority::new(JobClass::Interactive, 0), |_| {
                Some(([vec![tuft(2)].into_boxed_slice(), Box::default()], 5))
            })),
        );
        let mut stats = Times::default();
        while !slot.poll(&mut stats) {
            std::thread::yield_now();
        }
        assert_eq!(stats.count, 1);
        assert_eq!(stats.total_us, 5);
        assert_eq!(slot.shown.as_ref(), [tuft(1)]);
        let keys = [LodKey::lod0(IVec3::ZERO), LodKey::lod0(IVec3::Y)];
        let neighbour = Slot {
            shown: vec![tuft(3)].into_boxed_slice(),
            staged: Some(Box::default()),
            edit: true,
            ..Default::default()
        };
        let mut slots = BTreeMap::from([(keys[0], slot), (keys[1], neighbour)]);
        let mut changed = false;
        let refused = Err::<(), _>(RefusalReason::PoolFull);
        assert!(commit_group(&mut slots, &keys, &mut changed, refused).is_err());
        assert!(!changed);
        assert_eq!(slots[&keys[0]].shown.as_ref(), [tuft(1)]);
        assert_eq!(slots[&keys[1]].shown.as_ref(), [tuft(3)]);
        commit_group(&mut slots, &keys, &mut changed, Ok::<(), ()>(())).unwrap();
        assert!(changed);
        assert_eq!(slots[&keys[0]].shown.as_ref(), [tuft(2)]);
        assert!(slots[&keys[1]].shown.is_empty());
    }

    #[test]
    fn retiring_one_slot_does_not_cancel_its_neighbours_list() {
        let jobs = JobSystem::new(1, "plant-test");
        let job = jobs.spawn(Priority::new(JobClass::Streaming, 0), |_| {
            Some(([Box::default(), vec![tuft(3)].into_boxed_slice()], 7))
        });
        let token = job.token();
        let first = Pending::new(job);
        let mut slot = Slot::default();
        slot.start(0, false, Pending(first.0.clone(), 1));
        drop(first);
        assert!(!token.is_cancelled());
        let mut stats = Times::default();
        while !slot.poll(&mut stats) {
            std::thread::yield_now();
        }
        assert!(slot.publish());
        assert_eq!(slot.shown.as_ref(), [tuft(3)]);
        assert_eq!(stats.total_us, 7);
    }

    #[test]
    fn a_new_revision_cancels_old_work_and_tier_replacement_drops_the_job() {
        let jobs = JobSystem::new(1, "plant-test");
        let job = || jobs.spawn(Priority::new(JobClass::Streaming, 0), |_| None);
        let old = job();
        let stale = old.token();
        let mut slot = Slot::default();
        slot.start(0, false, Pending::new(old));
        let new = job();
        let last = new.token();
        slot.start(1, true, Pending::new(new));
        assert!(stale.is_cancelled());
        assert_eq!(slot.revision, 1);
        drop(slot);
        assert!(last.is_cancelled());
    }
}
