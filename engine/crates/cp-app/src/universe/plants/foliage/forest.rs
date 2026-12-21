//! The resident metre cut owns foliage. Coarser cells already contain
//! the canopy. A single worker coalesces changes and keeps the previous
//! complete draw and shadow list alive until its replacement is ready.
use super::*;
use crate::{
    content_check::Pack,
    scene::generators::CubeSource,
    stage::Engine,
    universe::plants::grove::{Rules, ramp},
};
use cp_core::{
    coords::{LodKey, cell_index, voxel_to_chunk},
    math::DVec3,
};
use cp_jobs::{JobClass, JobHandle, JobSpawner, Priority};
use cp_voxel::VoxelSnapshot;
use cp_worldgen::growth::{Lump, Pose, VARIANTS};
use cp_worldgen::land::{GrownTree, LandSource};
use std::{collections::BTreeMap, sync::Arc};

mod palette;
type Tile = (Face, i32, i32);
type Cut = (DVec3, f64, u8);

fn columns(cut: &[Cut], offset: i32) -> Vec<Tile> {
    let mut tiles = Vec::new();
    for &(p, _, level) in cut {
        if level == 0 {
            let face = Face::from_dominant_axis(p - DVec3::splat(f64::from(offset)));
            let k: IVec3 = p.as_ivec3() >> 5;
            tiles.push((face, k[face.u_axis()], k[face.v_axis()]));
        }
    }
    tiles.sort_unstable();
    tiles.dedup();
    tiles
}

#[derive(Clone, PartialEq)]
struct Request {
    tiles: Vec<Tile>,
    ramps: BTreeMap<[i32; 3], cp_stream::FadeCmd>,
    sequence: u64,
    eye: DVec3,
    forward: Vec3,
    cone: f32,
}

fn local(face: Face, v: DVec3) -> Vec3 {
    Vec3::new(
        v[face.u_axis()] as f32,
        face.normal().as_dvec3().dot(v) as f32,
        v[face.v_axis()] as f32,
    )
}

fn cell(face: Face, root: IVec3, p: IVec3) -> IVec3 {
    root + face.u_dir() * p.x + face.normal() * p.y + face.v_dir() * p.z
}

// The worker owns just the current footprint. Terrain fixes the placement
// and palette once. Only overrides on the actual logs affect a crown.
struct Site {
    root: IVec3,
    kind: usize,
    variant: usize,
    pose: Pose,
    hue: usize,
    autumn: bool,
    target: Vec3,
    sequence: Option<u64>,
    edit: Option<Pruned>,
}

struct Pruned {
    tips: Box<[Lump]>,
    shape: Shape,
}

impl Site {
    fn wood_changed(&mut self, face: Face, tree: &Template, snapshot: &VoxelSnapshot) -> bool {
        let sequence = snapshot.sequence();
        let Some(last) = self.sequence.replace(sequence) else {
            return true;
        };
        // A rewind can remove an override and return its revision to zero.
        // Otherwise test every occupied chunk, including arms across a border.
        last > sequence
            || (last != sequence
                && tree.blocks.iter().any(|&b| {
                    let p = cell(face, self.root, self.pose.cell(b));
                    snapshot.revision(LodKey::lod0(voxel_to_chunk(p).0)) > last
                }))
    }
}

#[derive(Default)]
struct Cache {
    columns: BTreeMap<Tile, Vec<Site>>,
    nearby: Nearby,
    #[cfg(test)]
    columns_sampled: usize,
    #[cfg(test)]
    rebuilds: usize,
}

// Keep the nearby footprint of the actual, edited cores for eye metering.
// The worker eye is quantised, so evaluate the margin at the real eye.
struct Crown {
    face: Face,
    origin: DVec3,
    centre: Vec3,
    radius: f32,
    height: f32,
}

impl Crown {
    fn cover(&self, eye: DVec3) -> f32 {
        self.local_cover(local(self.face, eye - self.origin))
    }
    fn local_cover(&self, eye: Vec3) -> f32 {
        let d = eye - self.centre;
        let outside = ((d.x * d.x + d.z * d.z).sqrt() - self.radius).max(d.y - self.height);
        1. - ramp(0.4, 2., outside)
    }
}

pub(in crate::universe) fn fixture_cover(tree: &Tree<'_>, eye: Vec3) -> f32 {
    super::crown::field(tree.species.leaf as usize, tree.tree)
        .iter()
        .map(|b| {
            Crown {
                face: Face::PosZ,
                origin: DVec3::ZERO,
                centre: tree.at(b.c.as_dvec3()),
                radius: b.r.x.max(b.r.z),
                height: b.r.y,
            }
            .local_cover(eye)
        })
        .fold(0., f32::max)
}

#[derive(Default)]
struct Nearby {
    crowns: Vec<Crown>,
    ground: Option<(Tile, f64)>,
}

impl Nearby {
    fn canopy(&mut self, land: &LandSource, body_eye: DVec3) -> f32 {
        let eye = body_eye + DVec3::splat(f64::from(land.cube().grid_offset));
        let cover = self.crowns.iter().map(|c| c.cover(eye)).fold(0., f32::max);
        if cover > 0. {
            // A cave can sit directly below the same crown, even on a slope.
            // Only query terrain on entering another metre column.
            let f = Face::from_dominant_axis(body_eye);
            let (u, v) = (body_eye[f.u_axis()], body_eye[f.v_axis()]);
            let key = (f, u.floor() as i32, v.floor() as i32);
            let (_, top) = self.ground.filter(|(k, _)| *k == key).unwrap_or_else(|| {
                let top = f64::from(land.cube().edge / 2) + land.column_top(f, u, v);
                self.ground = Some((key, top));
                (key, top)
            });
            if body_eye.dot(f.normal().as_dvec3()) < top {
                return 0.;
            }
        }
        cover
    }
}

struct Data {
    land: Arc<LandSource>,
    rules: Rules,
    book: Vec<Shape>,
}

pub(in crate::universe) mod sight;

impl Data {
    fn new(land: Arc<LandSource>) -> Result<Self, Failure> {
        Ok(Self {
            book: (0..5 * VARIANTS)
                .map(|id| {
                    let kind = id / VARIANTS;
                    let t = land
                        .grown_template(kind, id % VARIANTS)
                        .expect("known land template");
                    Shape::grow(kind, t)
                })
                .collect(),
            land,
            rules: Rules::read().map_err(failure)?,
        })
    }

    fn tree<'a>(&'a self, t: GrownTree<'a>) -> Tree<'a> {
        let species = &self.rules.trees[t.kind];
        Tree {
            tree: t.tree,
            species,
            pose: t.pose,
            root: Vec3::ZERO,
            colour: species.colours[t.hue],
            autumn: t.autumn.then_some(self.rules.autumn[t.hue]),
        }
    }

    // Only the sparse overrides can change the known procedural skeleton.
    // Avoid re-sampling a single voxel (and thus a whole generated chunk)
    // for every log or missing neighbour on an edit boundary.
    fn trim(&self, face: Face, t: GrownTree<'_>, snapshot: &VoxelSnapshot) -> Option<Template> {
        let p = self.land.palette(face);
        let wood = [p.log, p.log_spruce, p.log_birch, p.log_cherry];
        let present = |b| {
            let (pos, [x, y, z]) = voxel_to_chunk(cell(face, t.root, t.pose.cell(b)));
            let Some(layer) = snapshot.override_layer(LodKey::lod0(pos)) else {
                return true;
            };
            let state = layer.get(cell_index(x, y, z));
            state.is_unchanged() || wood.contains(&state)
        };
        t.tree
            .blocks
            .iter()
            .any(|&b| !present(b))
            .then(|| clipped(&self.tree(t), present))
    }

    fn build(
        &self,
        request: &Request,
        snapshot: &VoxelSnapshot,
        cache: &mut Cache,
        cancel: impl Fn() -> bool,
    ) -> Result<Batch, Failure> {
        cp_core::profile_scope!("plants::crowns");
        let o = self.land.cube().grid_offset;
        let range = |k| [k * 32 - o, k * 32 + 32 - o];
        cache
            .columns
            .retain(|tile, _| request.tiles.binary_search(tile).is_ok());
        let mut target = palette::targets(&self.land);
        for &tile @ (face, u, v) in &request.tiles {
            if cancel() {
                return Ok(Batch::default());
            }
            cache.columns.entry(tile).or_insert_with(|| {
                #[cfg(test)]
                {
                    cache.columns_sampled += 1;
                }
                self.land
                    .grown_trees_in(face, range(u), range(v))
                    .into_iter()
                    .map(|s| Site {
                        root: s.root,
                        kind: s.kind,
                        variant: s.variant,
                        pose: s.pose,
                        hue: s.hue,
                        autumn: s.autumn,
                        target: target(face, s.root),
                        sequence: None,
                        edit: None,
                    })
                    .collect()
            });
        }
        let mut shoots = Vec::new();
        cache.nearby.crowns.clear();
        for ((face, _, _), sites) in &mut cache.columns {
            if cancel() {
                return Ok(Batch::default());
            }
            for site in sites {
                let tree = self
                    .land
                    .grown_template(site.kind, site.variant)
                    .expect("known land template");
                let grown = GrownTree {
                    tree,
                    root: site.root,
                    kind: site.kind,
                    variant: site.variant,
                    pose: site.pose,
                    hue: site.hue,
                    autumn: site.autumn,
                };
                if site.wood_changed(*face, tree, snapshot) {
                    // A dirty chunk can be a neighbour's halo. Reuse an
                    // existing cut whenever its surviving tips still agree.
                    match self.trim(*face, grown, snapshot) {
                        None => site.edit = None,
                        Some(cut) if site.edit.as_ref().is_some_and(|e| e.tips == cut.lumps) => {}
                        Some(cut) => {
                            #[cfg(test)]
                            {
                                cache.rebuilds += 1;
                            }
                            site.edit = Some(Pruned {
                                shape: Shape::grow(site.kind, &cut),
                                tips: cut.lumps,
                            });
                        }
                    }
                }
                let t = self.tree(grown);
                // Root origin is the centre of its inward face, including on
                // negative charts. Convert only the short difference to f32.
                let delta = request.eye - site.root.as_dvec3() - DVec3::splat(0.5);
                let eye = local(*face, delta) + 0.5 * Vec3::Y;
                let forward = local(*face, request.forward.as_dvec3());
                let id = site.kind * VARIANTS + site.variant;
                let edit = site.edit.as_ref().map(|e| &e.shape);
                let shape = edit.unwrap_or(&self.book[id]);
                let mut visible = false;
                for b in &shape.field {
                    let centre = t.at(b.c.as_dvec3());
                    let p = centre - eye;
                    let reach = b.r.max_element() * 1.35 + 6.;
                    visible |= p.dot(forward) >= p.length() * request.cone - reach;
                    let radius = b.r.x.max(b.r.z);
                    if p.x.abs().max(p.z.abs()) <= radius + 8. {
                        cache.nearby.crowns.push(Crown {
                            face: *face,
                            origin: site.root.as_dvec3() + DVec3::splat(0.5)
                                - 0.5 * face.normal().as_dvec3(),
                            centre,
                            radius,
                            height: b.r.y,
                        });
                    }
                }
                shoots.push(Placement {
                    tree: t,
                    id,
                    edit,
                    root: site.root,
                    face: Some(*face),
                    eye,
                    target: Some(site.target),
                    visible,
                });
            }
        }
        Batch::pack(&self.book, shoots, |s, end| {
            if !request.ramps.is_empty() {
                let p = cell(s.face.expect("land chart"), s.root, end);
                if let Some(&cmd) = request.ramps.get(&voxel_to_chunk(p).0.to_array()) {
                    return cmd;
                }
            }
            cp_stream::FadeCmd::Full
        })
    }
}

type Build = JobHandle<(Result<Batch, Failure>, Cache)>;

pub(in crate::universe) struct Forest {
    jobs: JobSpawner,
    data: Arc<Data>,
    request: Option<Request>,
    pending: Option<Build>,
    cache: Cache,
    nearby: Nearby,
    ready: Option<Result<Batch, Failure>>,
    prepared: bool,
}

impl Forest {
    pub(in crate::universe) fn load(
        engine: &Engine,
        world: &World,
    ) -> Result<Option<Self>, Failure> {
        let CubeSource::Land(land) = &world.source else {
            return Ok(None);
        };
        if engine.pack != Pack::Live || !land.has_growth() {
            return Ok(None);
        }
        Ok(Some(Self {
            jobs: engine.jobs.spawner(),
            data: Arc::new(Data::new(land.clone())?),
            request: None,
            pending: None,
            cache: Cache::default(),
            nearby: Nearby::default(),
            ready: None,
            prepared: false,
        }))
    }

    pub(in crate::universe) fn advance(
        &mut self,
        world: &World,
        cut: &[Cut],
        ramps: &[([i32; 3], cp_stream::FadeCmd)],
        view: &cp_stream::GridView,
        desc: &cp_stream::ViewDesc,
    ) {
        let tiles = if view.draw {
            columns(cut, world.cube.grid_offset)
        } else {
            Vec::new()
        };
        if tiles.is_empty() {
            if let Some(job) = self.pending.take() {
                job.cancel();
            }
            if self.request.take().is_some() {
                self.cache.columns.clear();
                self.nearby.crowns.clear();
                self.ready = Some(Ok(Batch::default()));
            }
            return;
        }
        let sequence = world.snapshot.sequence();
        let edited = self
            .request
            .as_ref()
            .is_some_and(|r| r.sequence != sequence);
        if edited {
            self.ready = None;
        }
        if let Some(job) = &self.pending {
            let Some(result) = job.try_take() else { return };
            self.pending = None;
            // The worker owns the cache. Coalesce edits while it finishes,
            // then use its columns for the newest snapshot only.
            if edited {
                if let Ok((_, cache)) = result {
                    self.cache = cache;
                }
            } else {
                self.ready = Some(result.map_err(failure).and_then(|(batch, mut cache)| {
                    std::mem::swap(&mut self.nearby.crowns, &mut cache.nearby.crowns);
                    self.cache = cache;
                    batch
                }));
            }
        }
        // Quantise work, not the roots. A generous cone covers the corners
        // of the frustum, the direction bin and a turn during construction.
        let forward = (view.view_to_grid * DVec3::NEG_Z).as_vec3();
        let diagonal = ((0.5 * desc.fov_y).tan() * desc.aspect.hypot(1.)).atan();
        let request = Request {
            tiles,
            ramps: ramps.iter().copied().collect(),
            sequence,
            eye: (view.eye / 4.).round() * 4.,
            forward: (forward * 4.).round().normalize(),
            cone: (diagonal + 0.38).cos() as f32,
        };
        if self.request.as_ref() == Some(&request) {
            return;
        }
        let data = self.data.clone();
        let snapshot = world.snapshot.clone();
        let task = request.clone();
        let mut cache = std::mem::take(&mut self.cache);
        self.pending = Some(
            self.jobs
                .spawn(Priority::new(JobClass::Streaming, 0), move |token| {
                    let batch = data.build(&task, &snapshot, &mut cache, || token.is_cancelled());
                    (batch, cache)
                }),
        );
        self.request = Some(request);
    }

    pub(in crate::universe) fn settled(&self) -> bool {
        self.pending.is_none()
    }

    pub(in crate::universe) fn canopy(&mut self, body_eye: DVec3) -> f32 {
        self.nearby.canopy(&self.data.land, body_eye)
    }

    pub(in crate::universe) fn prepare(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
    ) -> Result<(), Failure> {
        if !self.prepared {
            r.prepare_trees(g, Atlas::from_shapes(&self.data.book).mesh(), &paint())
                .map_err(failure)?;
            self.prepared = true;
        }
        Ok(())
    }

    pub(in crate::universe) fn upload(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        home: &World,
        wind: f32,
    ) -> Result<(), Failure> {
        if let Some(batch) = self.ready.take() {
            let batch = batch?;
            debug_assert!(self.prepared);
            r.update_trees(g, home.object, wind, batch.view())
                .map_err(failure)?;
        } else if self.prepared {
            r.tick_trees(g, wind);
        }
        Ok(())
    }
}

impl Drop for Forest {
    fn drop(&mut self) {
        if let Some(job) = &self.pending {
            job.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scene::generators::land_source, universe::tests::home};
    use cp_core::ids::BlockStateId;
    use cp_voxel::{CellEdit, VoxelWorld, WorldConfig};

    #[test]
    fn one_tile_per_column_on_both_face_signs_and_none_for_coarse_terrain() {
        for face in Face::ALL {
            let origin = face.normal().as_dvec3() * 20_480. + DVec3::splat(1_365.);
            let a = (origin / 32.).floor() * 32. + DVec3::splat(16.);
            let b = a + 32. * face.normal().as_dvec3();
            let cut = [(a, 16., 0), (b, 16., 0), (a, 32., 1)];
            let tiles = columns(&cut, 1365);
            assert_eq!(tiles.len(), 1);
            assert_eq!(tiles[0].0, face);
            assert!(columns(&cut[2..], 1365).is_empty());
        }
    }

    #[test]
    #[allow(clippy::print_stdout)]
    fn moving_valley_cut_reuses_columns_and_bounds_the_shell() {
        let engine = Engine::new().unwrap();
        let (sys, id) = home();
        let cube = sys.body(id).cube().unwrap();
        let input = include_str!("../../../../../cp-worldgen/content/base/land/heimat.toml");
        let CubeSource::Land(land) =
            land_source(cube, engine.assets.registry(), &engine.tables.flags, input).unwrap()
        else {
            unreachable!()
        };
        let world = VoxelWorld::new(
            Arc::new(land.cover_from_three()),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        );
        let data = Data::new(land.clone()).unwrap();
        let face = Face::PosZ;
        let sites = land.grown_trees_in(face, [-970, -818], [2540, 2692]);
        let root = sites[0].root;
        let tiles = |x: i32| {
            (x - 6..x + 6)
                .flat_map(|u| (-6..6).map(move |v| (face, u + (root.x >> 5), v + (root.y >> 5))))
                .collect()
        };
        let mut cache = Cache::default();
        for x in 0..=1 {
            let r = Request {
                tiles: tiles(x),
                ramps: BTreeMap::new(),
                sequence: 0,
                eye: root.as_dvec3() + DVec3::new(f64::from(x * 32), 0., 1.7),
                forward: Vec3::X,
                cone: 0.,
            };
            let b = data
                .build(&r, &world.snapshot(), &mut cache, || false)
                .unwrap();
            if x == 0 {
                let under = root.as_dvec3() - DVec3::splat(f64::from(cube.grid_offset))
                    + DVec3::new(0.5, 0.5, f64::from(sites[0].tree.buried) + 1.);
                assert_eq!(cache.nearby.canopy(&land, under), 1.);
                assert_eq!(cache.nearby.canopy(&land, under - 5. * DVec3::Z), 0.);
                assert_eq!(cache.nearby.canopy(&land, under + 50. * DVec3::Z), 0.);
            }
            assert_eq!(cache.columns.len(), 144);
            assert!(cache.columns.keys().eq(r.tiles.iter()));
            let cores = b.counts.iter().sum::<u32>() as usize;
            let cards = b.rim as usize;
            println!(
                "valley shift {x}, {cores} lobes, {cards} rim cards, {} bytes, {:?} triangles",
                b.bytes,
                b.work()
            );
            assert!(cores > 0);
            assert!((1..=65_536 / 5).contains(&cards));
            assert!(b.bytes <= LIMIT);
        }
    }

    // Same 384 m square as the moving valley check. Use the actual stop
    // of the route but submit all directions, independent of the yaw.
    #[test]
    #[allow(clippy::print_stdout)]
    fn forest_stop_submission_and_storage() {
        use crate::universe::{generators, route::forest_test_stand, worlds::surface_point};
        let engine = Engine::new().unwrap();
        let (sys, id) = home();
        let cube = sys.body(id).cube().unwrap();
        let (source, base) = generators::render(&sys, id, &engine).unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        let (face, x, y) = source.start_point();
        let start = surface_point(cube, &source, face, x, y, 1.7);
        let (_, stand) = forest_test_stand(&sys, id, start, &source, &snapshot);
        let eye = cube.body_to_lattice(stand);
        let CubeSource::Land(land) = source else {
            panic!("expected land")
        };
        let data = Data::new(land).unwrap();
        let tile: IVec3 = eye.floor().as_ivec3() >> 5;
        let tiles = (-6..6)
            .flat_map(|u| {
                (-6..6).map(move |v| (face, tile[face.u_axis()] + u, tile[face.v_axis()] + v))
            })
            .collect();
        let request = Request {
            tiles,
            ramps: BTreeMap::new(),
            sequence: 0,
            eye,
            forward: Vec3::X,
            cone: -1.,
        };
        let mut cache = Cache::default();
        let b = data
            .build(&request, &snapshot, &mut cache, || false)
            .unwrap();
        let sites = cache.columns.values().flatten().map(|s| {
            let tree = data.land.grown_template(s.kind, s.variant).unwrap();
            let t = data.tree(GrownTree {
                tree,
                root: s.root,
                kind: s.kind,
                variant: s.variant,
                pose: s.pose,
                hue: s.hue,
                autumn: s.autumn,
            });
            let local_eye =
                local(face, eye - s.root.as_dvec3() - DVec3::splat(0.5)) + 0.5 * Vec3::Y;
            (t, local_eye)
        });
        let old = super::super::reference::work(sites, false);
        let after = b.work();
        println!(
            "forest stop, all directions, previous cores and leaves {old:?}, surfaces and rim {after:?}, {} active bytes",
            b.bytes
        );
        assert!(b.bytes <= LIMIT);
        assert!(after[0] < old[0] && after[1] < old[1]);
    }

    #[test]
    fn live_forest_tracks_the_voxel_edit_and_budget() {
        let engine = Engine::new().unwrap();
        let (sys, id) = home();
        let cube = sys.body(id).cube().unwrap();
        let input = include_str!("../../../../../cp-worldgen/content/base/land/heimat.toml");
        let CubeSource::Land(land) =
            land_source(cube, engine.assets.registry(), &engine.tables.flags, input).unwrap()
        else {
            unreachable!()
        };
        let mut world = VoxelWorld::new(
            Arc::new(land.cover_from_three()),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        );
        let data = Data::new(land.clone()).unwrap();
        let face = Face::PosZ;
        let sites = land.grown_trees_in(face, [540, 1052], [-1012, -500]);
        // A tip in a different chunk must still invalidate the tree at its root.
        let (t, tip) = sites
            .iter()
            .filter(|t| t.kind < 4 && t.tree.lumps.len() > 1)
            .find_map(|t| {
                t.tree.lumps.iter().find_map(|l| {
                    let b = t.tree.blocks[l.support];
                    let tip = cell(face, t.root, t.pose.cell(b));
                    if voxel_to_chunk(tip).0 == voxel_to_chunk(t.root).0 {
                        return None;
                    }
                    let live = t.tree.connected(|p| p != b);
                    t.tree
                        .lumps
                        .iter()
                        .any(|l| live[l.support])
                        .then_some((t, tip))
                })
            })
            .unwrap();
        let tile = (face, t.root.x >> 5, t.root.y >> 5);
        let target = Request {
            tiles: vec![tile],
            ramps: BTreeMap::new(),
            sequence: 0,
            eye: t.root.as_dvec3() - 12. * DVec3::X,
            forward: Vec3::X,
            cone: 0.,
        };
        let mut cache = Cache::default();
        let sample = |s: &VoxelSnapshot, cache: &mut Cache| {
            let request = Request {
                sequence: s.sequence(),
                ..target.clone()
            };
            data.build(&request, s, cache, || false).unwrap()
        };
        let original = world.snapshot();
        let before = sample(&original, &mut cache);
        let cores = before.counts.iter().sum::<u32>() as usize;
        assert!(cores >= t.tree.lumps.len());
        assert!(before.records.len() > cores);
        assert!(before.bytes <= LIMIT);
        let warm = sample(&original, &mut cache);
        assert_eq!(before.records.len(), warm.records.len());
        for (a, b) in before.records.iter().zip(warm.records) {
            assert_eq!(
                a.words.map(|r| r.map(f32::to_bits)),
                b.words.map(|r| r.map(f32::to_bits))
            );
        }
        for record in &before.records {
            assert_eq!(record.words[0][3].to_bits() >> 24, 1 + face.index() as u32);
        }
        let edit = |world: &mut VoxelWorld, cell, state| {
            assert_eq!(world.apply(&[CellEdit { cell, state }]).changed_cells, 1);
        };
        edit(&mut world, tip, BlockStateId::AIR);
        let cut = world.snapshot();
        let partial = sample(&cut, &mut cache);
        assert!(partial.counts.iter().sum::<u32>() < cores as u32);
        assert!(partial.view().edits.is_some());
        let rebuilds = cache.rebuilds;
        assert!(rebuilds > 0);

        edit(&mut world, t.root + IVec3::X * 192, BlockStateId::AIR);
        let remote = sample(&world.snapshot(), &mut cache);
        assert_eq!(remote.counts, partial.counts);
        assert!(remote.view().edits.is_some());
        assert_eq!(cache.rebuilds, rebuilds);
        assert_eq!(cache.columns_sampled, 1);

        // Rollback can return a revision to zero. Replaying a cut and
        // removing its override must both give back the original template.
        assert_eq!(sample(&original, &mut cache).counts, before.counts);
        assert_eq!(sample(&cut, &mut cache).counts, partial.counts);
        edit(&mut world, tip, BlockStateId::UNCHANGED);
        let restored = sample(&world.snapshot(), &mut cache);
        assert_eq!(restored.counts, before.counts);
        assert!(restored.view().edits.is_none());
        assert_eq!(cache.columns_sampled, 1);
        let cuts: Vec<_> = t
            .tree
            .blocks
            .iter()
            .filter(|b| b.y == t.tree.buried)
            .map(|&b| CellEdit {
                cell: cell(face, t.root, t.pose.cell(b)),
                state: BlockStateId::AIR,
            })
            .collect();
        assert_eq!(world.apply(&cuts).changed_cells, cuts.len());
        let after = sample(&world.snapshot(), &mut cache);
        assert!(after.counts.iter().sum::<u32>() < cores as u32);
        assert!(
            after
                .records
                .iter()
                .all(|r| IVec3::from_array(
                    std::array::from_fn(|i| r.words[0][i].to_bits() as i32)
                ) != t.root)
        );
    }
}
