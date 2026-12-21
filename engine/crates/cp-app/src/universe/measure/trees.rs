//! Fixed forest edge and isolated tree shots. The paired edge exposures
//! share their clock, camera, wood, stream and meadow.

use super::{
    Failure, HomeTerrain, Json, Pack, RouteSample, SIZE, Session, Settings, Setup, StreamMode,
    failure,
};
use crate::{
    scene::generators::{CubeSource, cube_palettes},
    universe::{
        ViewMode,
        options::{E5ShotSource, TreeLeaves, TreeLight, TreeSolo},
        plants::{
            foliage,
            grove::{Library, Tree},
        },
        route::camera,
        worlds::surface_point,
    },
};
use cp_core::{
    coords::{CHUNK_VOLUME, LodKey, chunk_to_voxel, index_to_cell},
    face::Face,
    ids::{BlockStateId, BodyId, GridId},
    math::{DVec3, IVec3},
    time::Tick,
};
use cp_universe::{CubeDef, RefFrame, SimTime};
use cp_voxel::{CellEdit, VoxelSnapshot, VoxelWorld, WorldConfig};
use cp_worldgen::{TerrainPalette, growth::Template};
use std::{collections::BTreeMap, io::Write, path::Path, sync::Arc};

mod blocks;
#[cfg(test)]
mod coverage;
mod solo;
#[cfg(test)]
mod tests;

// Local -Z is forward (+X), local +Y is up (+Z). Cell zero is under the eye.
fn lattice(local: IVec3) -> IVec3 {
    IVec3::new(-local.z, -local.x, local.y)
}

fn view(cube: &CubeDef, home: BodyId, origin: IVec3) -> RouteSample {
    let eye = cube.voxel_center(origin) + 1.2 * DVec3::Z;
    let mut camera = camera(
        RefFrame::Body(home),
        eye,
        DVec3::X + DVec3::Z * 0.12,
        DVec3::Z,
    );
    camera.fov_y = 52_f64.to_radians();
    RouteSample {
        // High sun of forest@30, without requiring that route's generated stand.
        time: SimTime::at(Tick(19_830)),
        camera,
        view: ViewMode::Eye,
        observer: None,
    }
}

fn wood(p: TerrainPalette) -> [BlockStateId; 4] {
    [p.log, p.log_birch, p.log_cherry, p.log_spruce]
}

fn foliage_states(p: TerrainPalette) -> [BlockStateId; 4] {
    [p.leaves, p.leaves_birch, p.leaves_cherry, p.leaves_spruce]
}

/// Unique cells after overlaps and terrace supports, before meshing.
#[derive(Debug)]
pub(super) struct Counts {
    pub(super) trees: usize,
    pub(super) wood: usize,
    pub(super) leaf_blocks: usize,
}

impl Counts {
    fn new(trees: usize, edits: &[CellEdit], palette: TerrainPalette) -> Self {
        let logs = wood(palette);
        let leaves = foliage_states(palette);
        Self {
            trees,
            wood: edits.iter().filter(|e| logs.contains(&e.state)).count(),
            leaf_blocks: edits.iter().filter(|e| leaves.contains(&e.state)).count(),
        }
    }
}

struct Meadow<'a> {
    cube: &'a CubeDef,
    source: &'a CubeSource,
    original: &'a VoxelSnapshot,
    palette: TerrainPalette,
}

impl Meadow<'_> {
    fn foot(&self, x: f64, y: f64) -> IVec3 {
        self.cube
            .voxel_at(surface_point(self.cube, self.source, Face::PosZ, x, y, 0.))
    }

    // Search near S on the same 32 m grid as the meadow measurement. The front
    // row needs an open sightline and the back rows must also stand on dry land.
    fn site(&self, trees: &[Tree<'_>]) -> Result<IVec3, Failure> {
        let (face, a, b) = self.source.start_point();
        if face != Face::PosZ {
            return Err(failure("the tree view requires the +Z start meadow"));
        }
        let mut best = None;
        let mut score = f64::INFINITY;
        for ring in 0_i32..=32 {
            for i in -ring..=ring {
                for j in -ring..=ring {
                    if i.abs().max(j.abs()) != ring {
                        continue;
                    }
                    let x = a.floor() + 0.5 + f64::from(32 * i);
                    let y = b.floor() + 0.5 + f64::from(32 * j);
                    if self.source.tint(face, x, y)[1] > 70 {
                        continue;
                    }
                    let origin = self.foot(x, y);
                    let level =
                        self.cube.lattice_to_body(origin.as_dvec3()).z - self.cube.half_edge();
                    if level <= self.cube.sea_level {
                        continue;
                    }
                    // S is on a coast. Keep the two framing oaks in place,
                    // then minimise the number of inland moves in the rows behind.
                    let mut cost = 0.;
                    for (index, tree) in trees.iter().enumerate() {
                        let forward = -f64::from(tree.root.z);
                        let side = f64::from(tree.root.x);
                        let h = self.source.surface_height(face, x + forward, y - side);
                        if h <= self.cube.sea_level + 0.5 {
                            cost += if index < 2 { 1000. } else { 1. };
                        } else {
                            cost += (h - level).abs() / forward.hypot(side);
                        }
                        if cost >= score {
                            break;
                        }
                    }
                    if cost >= score {
                        continue;
                    }
                    let eye = origin.as_dvec3() + DVec3::new(0.5, 0.5, 1.7);
                    if self.original.cell_state(origin - IVec3::Z) == self.palette.grass
                        && self.original.raycast(eye, DVec3::X, 16.).is_none()
                    {
                        best = Some(origin);
                        score = cost;
                    }
                }
            }
        }
        best.ok_or_else(|| failure("no clear start meadow for the forest edge"))
    }

    fn fit_shore(&self, origin: IVec3, trees: &mut [Tree<'_>]) -> Result<(), Failure> {
        let start = self.cube.voxel_center(origin);
        let dry = |x: i32, z: i32| {
            self.source
                .surface_height(Face::PosZ, start.x - f64::from(z), start.y - f64::from(x))
                > self.cube.sea_level + 0.5
        };
        let mut taken = Vec::new();
        let mut moves = Vec::new();
        for (i, t) in trees.iter().enumerate() {
            let p = t.root.as_ivec3();
            if dry(p.x, p.z) {
                taken.push(p);
            } else {
                moves.push(i);
            }
        }
        // Try the closest dry positions first. Keep the approach clear and
        // stay within the strip whose original block crowns are removed.
        for i in moves {
            let tree = &mut trees[i];
            let p = tree.root.as_ivec3();
            let space = if matches!(tree.species.key.as_str(), "oak" | "spruce") {
                6
            } else {
                3
            };
            let mut candidates = Vec::new();
            for x in (-112..=112).step_by(2) {
                for z in (-116..=-14).step_by(2) {
                    let q = IVec3::new(x, 0, z);
                    candidates.push(((p - q).length_squared(), q));
                }
            }
            candidates.sort_by_key(|&(distance, _)| distance);
            let (_, q) = candidates
                .into_iter()
                .find(|&(_, q)| {
                    taken
                        .iter()
                        .all(|other| (*other - q).length_squared() >= space * space)
                        && dry(q.x, q.z)
                })
                .ok_or_else(|| failure("no dry planting place on the meadow"))?;
            tree.root = q.as_vec3();
            taken.push(q);
        }
        Ok(())
    }

    fn edits(&self, origin: IVec3, trees: &mut [Tree<'_>], leaf_blocks: bool) -> Vec<CellEdit> {
        let p = self.palette;
        let logs = wood(p);
        let leaves = foliage_states(p);
        let mut edits = BTreeMap::new();
        // The entire edge fits in the next 128 m, within 128 m to either side.
        // Clear legacy vegetation chunkwise, leaving rocks and soil in place.
        let first = LodKey::containing(0, origin - IVec3::new(0, 128, 16)).pos;
        let last = LodKey::containing(0, origin + IVec3::new(128, 128, 40)).pos;
        for z in first.z..=last.z {
            for y in first.y..=last.y {
                for x in first.x..=last.x {
                    let pos = IVec3::new(x, y, z);
                    let chunk = self.original.sample(LodKey::lod0(pos));
                    if !logs
                        .iter()
                        .chain(&leaves)
                        .any(|&s| chunk.blocks.contains(s))
                    {
                        continue;
                    }
                    for index in 0..CHUNK_VOLUME {
                        let state = chunk.get(index);
                        if logs.contains(&state) || leaves.contains(&state) {
                            let cell = chunk_to_voxel(pos, index_to_cell(index));
                            // Grown roots replace soil below the terrace. Clearing
                            // them would dig holes under the new trees in both shots.
                            if logs.contains(&state) {
                                let pos = self.cube.voxel_center(cell);
                                if cell.z < self.foot(pos.x, pos.y).z {
                                    continue;
                                }
                            }
                            edits.insert(cell.to_array(), BlockStateId::AIR);
                        }
                    }
                }
            }
        }
        let skins = leaf_blocks.then(blocks::skins);
        for tree in trees {
            let point = self
                .cube
                .voxel_center(origin + lattice(tree.root.as_ivec3()));
            let root = self.foot(point.x, point.y) - IVec3::Z * tree.burial();
            tree.root.y = (root.z - origin.z) as f32;
            let kind = match tree.species.key.as_str() {
                "birch" => 1,
                "spruce" => 3,
                "cherry" => 2,
                _ => 0,
            };
            let state = logs[kind];
            for &block in &tree.tree.blocks {
                let cell = root + lattice(tree.pose.cell(block));
                edits.insert(cell.to_array(), state);
                // A buttress spanning a terrace needs a solid foot on its low side.
                if block.y == 0 {
                    let pos = self.cube.voxel_center(cell);
                    for z in self.foot(pos.x, pos.y).z..cell.z {
                        edits.insert([cell.x, cell.y, z], state);
                    }
                }
            }
            if let Some(skins) = &skins {
                // Logs always win, also where neighbouring crowns overlap.
                blocks::fill(tree, skins, |local| {
                    let cell = origin + lattice(local);
                    let previous = edits
                        .get(&cell.to_array())
                        .copied()
                        .unwrap_or_else(|| self.original.cell_state(cell));
                    if previous.is_air() {
                        edits.insert(cell.to_array(), leaves[kind]);
                    }
                });
            }
        }
        edits
            .into_iter()
            .map(|(cell, state)| CellEdit {
                cell: IVec3::from_array(cell),
                state,
            })
            .collect()
    }
}

fn supported(
    tree: &Tree<'_>,
    origin: IVec3,
    snapshot: &VoxelSnapshot,
    logs: &[BlockStateId],
) -> Template {
    foliage::clipped(tree, |block| {
        let cell = origin + lattice(tree.root.as_ivec3() + tree.pose.cell(block));
        logs.contains(&snapshot.cell_state(cell))
    })
}

#[cfg(test)]
pub(super) fn install(
    session: &mut Session,
    leaves: TreeLeaves,
) -> Result<(RouteSample, Counts), Failure> {
    place(session, leaves, None)
}

/// One fresh session per exposure, as for the cave. The normal stream update
/// consumes the receipt, and exposure sees the new roots from its first frame.
fn place(
    session: &mut Session,
    leaves: TreeLeaves,
    single: Option<TreeSolo>,
) -> Result<(RouteSample, Counts), Failure> {
    let scene = &mut session.scene;
    // Both exposures own the entire stand, including its caster list.
    debug_assert!(scene.forest.is_none());
    let engine = &session.engine;
    let home = scene.world.home;
    let body = scene
        .world
        .worlds
        .iter_mut()
        .find(|w| w.id == home)
        .ok_or_else(|| failure("missing Home terrain"))?;
    if body.snapshot.sequence() != 0 || !scene.fixture_edits.is_empty() {
        return Err(failure("trees require an unedited capture session"));
    }
    let palette = cube_palettes(engine.assets.registry())?.faces[Face::PosZ.index()];
    let library = Library::load().map_err(failure)?;
    let (trees, origin, edits, sample, eye) = if let Some(spec) = single {
        let sky = scene
            .layers
            .as_ref()
            .and_then(|l| {
                l.clouds
                    .ceiling(&scene.world.sys.body(home).key, body.cube.sea_level)
            })
            .ok_or_else(|| failure("tree-solo requires Heimat's live weather"))?;
        let origin = solo::site(&scene.world.sys, home, &body.cube, &sky, spec.light);
        let tree = solo::specimen(&library, spec)?;
        let edits = solo::logs(&tree, origin, palette);
        let foot = body.cube.voxel_center(origin) - 0.5 * DVec3::Z;
        let (sample, eye) = solo::orbit(home, foot, &tree, spec);
        (vec![tree], origin, edits, sample, Some(eye))
    } else {
        let meadow = Meadow {
            cube: &body.cube,
            source: &body.source,
            original: &body.snapshot,
            palette,
        };
        let mut trees = library.edge(false);
        let origin = meadow.site(&trees)?;
        meadow.fit_shore(origin, &mut trees)?;
        let edits = meadow.edits(origin, &mut trees, leaves == TreeLeaves::Blocks);
        (trees, origin, edits, view(&body.cube, home, origin), None)
    };
    let counts = Counts::new(trees.len(), &edits, palette);
    let mut world = VoxelWorld::new(
        body.snapshot.base().clone(),
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(body.cube.root_level()),
    );
    let receipt = world.apply(&edits);
    if receipt.rejected != 0 || receipt.changed_cells != edits.len() {
        return Err(failure("incomplete forest edge edit group"));
    }
    let snapshot = Arc::new(world.snapshot());
    let failed = scene.world.backend.measure_roots(
        &engine.jobs,
        engine.assets.mesh_tables(),
        &[(GridId::Body(home), snapshot.as_ref())],
    );
    if let Some((key, why)) = failed.first() {
        return Err(failure(format!("tree D19 root {key:?} failed ({why})")));
    }
    body.snapshot = snapshot;
    scene.fixture_edits.push(receipt);
    if leaves == TreeLeaves::Instances {
        let logs = wood(palette);
        let models: Vec<_> = trees
            .iter()
            .map(|t| supported(t, origin, &body.snapshot, &logs))
            .collect();
        let checked: Vec<_> = trees
            .into_iter()
            .zip(&models)
            .map(|(site, tree)| Tree { tree, ..site })
            .collect();
        if let Some(eye) = eye {
            scene.solo_cover = foliage::forest::fixture_cover(&checked[0], eye);
            foliage::upload_at(
                &mut session.renderer,
                &session.gpu,
                body,
                origin,
                &checked,
                eye,
            )?;
        } else {
            foliage::upload(&mut session.renderer, &session.gpu, body, origin, &checked)?;
        }
    }
    Ok((sample, counts))
}

pub(super) fn shot(
    source: E5ShotSource,
    path: &Path,
    mut settings: Settings,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let (leaves, single, terrain) = match source {
        E5ShotSource::Trees { leaves } => (leaves, None, HomeTerrain::Authored),
        E5ShotSource::TreeSolo(spec) => {
            if settings.plants.is_none()
                || settings.render.tier < Some(cp_render::settings::Tier::High)
            {
                return Err(failure("tree-solo needs the meadow pass (High or above)"));
            }
            if spec.light == TreeLight::Overcast {
                settings.render.clouds = true;
            }
            (TreeLeaves::Instances, Some(spec), HomeTerrain::Meadow)
        }
        _ => return Err(failure("expected a tree diagnostic")),
    };
    let setup = Setup::e5(settings, pack);
    let mut session = Session::open_on(StreamMode::DETERMINISTIC, None, false, setup, terrain)?;
    session.scene.forest = None;
    session.scene.enable_plants(
        &mut session.renderer,
        &session.gpu,
        &session.engine,
        settings,
    )?;
    session
        .renderer
        .prepare_soft_half(&session.gpu)
        .map_err(failure)?;
    session
        .scene
        .enable_capture_meter(&mut session.renderer, &session.gpu)?;
    session.scene.prepare_catalogue(&session.gpu, SIZE)?;
    let (sample, counts) = place(&mut session, leaves, single)?;
    session.settle(&sample)?;
    session.warm(&sample, 32)?;
    let image = session.image()?;
    let png = crate::image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
        .map_err(failure)?;
    let [cores, tiers, blades] = session.renderer.tree_instances();
    let report = if let Some(spec) = single {
        let meadow = session.scene.meadow_count();
        if meadow == 0
            || counts.trees != 1
            || counts.wood == 0
            || counts.leaf_blocks != 0
            || cores + tiers == 0
        {
            return Err(failure(
                "tree-solo requires a populated meadow and one supported crown",
            ));
        }
        Json::object()
            .with("kind", "tree-solo")
            .with("species", spec.species)
            .with("template", spec.template)
            .with("distance_m", spec.distance)
            .with("angle_deg", spec.angle)
            .with("light", spec.light.id())
            .with("fov_y_deg", sample.camera.fov_y.to_degrees())
            .with("wood_observer", sample.observer.is_some())
            .with("meadow_instances", meadow)
            .with("canopy_weight", f64::from(session.scene.solo_cover))
    } else {
        Json::object().with("kind", "trees")
    };
    let report = report
        .with("leaves", leaves != TreeLeaves::Bare)
        .with("trees", counts.trees)
        .with("wood_blocks", counts.wood)
        .with("leaf_blocks", counts.leaf_blocks)
        .with("tick", sample.time.tick.0)
        .with("width", image.width)
        .with("height", image.height)
        .with("pipelines", session.live_pipelines()?)
        .with("tree_bytes", session.renderer.tree_bytes())
        .with("broadleaf_cores", cores)
        .with("spruce_tiers", tiers)
        .with("leaf_instances", blades)
        .with("adapter", crate::bench::adapter_json(&session.gpu));
    let mut receipt = path.as_os_str().to_os_string();
    receipt.push(".json");
    crate::write_file(path, &png)?;
    crate::write_file(
        Path::new(&receipt),
        super::encode::report(&super::e5_report(report, settings, pack)).as_bytes(),
    )?;
    writeln!(out, "{}", path.display()).map_err(failure)
}
