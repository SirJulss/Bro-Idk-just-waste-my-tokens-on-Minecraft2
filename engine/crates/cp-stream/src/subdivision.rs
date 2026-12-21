//! L4 terrain envelope. One coarse voxel remains the unit of selection,
//! editing and caching. The mesh can expose its eight L3 children.
//! Worker jobs derive the parent and patches together from the edited fine grid.
//! In particular a job's halo must agree with the interior of its neighbour.

use crate::CubeFrame;
use cp_core::{
    coords::LodKey,
    face::Face,
    hash::hash_combine,
    ids::BlockStateId,
    math::{IAabb, IVec3},
};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape, padded_cells};
use std::sync::Arc;

const PARENT: u8 = 4;
const ENVELOPE_FLAG: u32 = 1 << 31;
// Bump for any change to the parent rule, patch, joint or chart.
const SUBDIVISION_VERSION: u64 = 1;
const AIR: BlockStateId = BlockStateId::AIR;
type Octet = [BlockStateId; 8];
type Patch = cp_mesh::Refinement;

struct Envelope {
    base: Arc<dyn BaseSource>,
    cube: CubeFrame,
    id: GeneratorIdentity,
}

/// Bind the L3 cover to the L4 mesh of a land body. Call only for the
/// render snapshot. The plain voxel world keeps its own identity.
#[must_use]
pub fn land_mesh_source(base: Arc<dyn BaseSource>, cube: CubeFrame) -> Arc<dyn BaseSource> {
    let mut id = base.identity().clone();
    if id.key != "cubeplanet:cube_land" || id.version & ENVELOPE_FLAG != 0 {
        return base;
    }
    id.version |= ENVELOPE_FLAG;
    id.macro_hash = hash_combine(id.macro_hash, SUBDIVISION_VERSION);
    for coordinate in cube.centre.to_array().into_iter().chain([cube.half_edge]) {
        id.macro_hash = hash_combine(id.macro_hash, coordinate.to_bits());
    }
    Arc::new(Envelope { base, cube, id })
}

// The datum is a moved plane. Keep both incident rows from one and the
// same L4 source, including tangent coordinates in the edge wedge.
#[cfg(test)]
fn joint(cube: &CubeFrame, p: IVec3) -> bool {
    let v = (p * 16 + IVec3::splat(8)).as_dvec3() - cube.centre;
    v.abs()
        .to_array()
        .iter()
        .any(|d| (*d - cube.half_edge).abs() <= 16.)
}

// A joint touches an entire plane, even in a family apron. Evaluate
// three lines once instead of testing every voxel centre in f64.
fn joint_planes(cube: &CubeFrame, region: IAabb) -> [Vec<bool>; 3] {
    std::array::from_fn(|axis| {
        (region.min[axis]..region.max[axis])
            .map(|k| {
                let p = f64::from(k * 16 + 8) - cube.centre[axis];
                (p.abs() - cube.half_edge).abs() <= 16.
            })
            .collect()
    })
}

fn chart(cube: &CubeFrame, p: IVec3) -> Face {
    Face::from_dominant_axis((p * 16 + IVec3::splat(8)).as_dvec3() - cube.centre)
}

// Follow x + 2z + 4y. Prefer the outer row so a whole occupied block
// keeps its surface material on all six faces.
fn surface_index(face: Face) -> usize {
    if face.is_negative() {
        0
    } else {
        [1, 4, 2][face.axis()]
    }
}

fn parent_state(cells: Octet, face: Face) -> BlockStateId {
    let top = cells[surface_index(face)];
    if !top.is_air() {
        return top;
    }
    cells.into_iter().find(|c| !c.is_air()).unwrap_or(AIR)
}

struct Fine {
    b: IAabb,
    cells: Vec<BlockStateId>,
}

impl Fine {
    fn read(
        base: &dyn BaseSource,
        region: IAabb,
        pad: i32,
        cancel: &dyn Fn() -> bool,
    ) -> Result<Self, Cancelled> {
        let b = IAabb::new(region.min * 2, region.max * 2).expand(pad);
        let mut cells = vec![AIR; cp_voxel::region_volume(b)];
        base.fill(3, b, &mut cells, cancel)?;
        Ok(Self { b, cells })
    }

    fn index(&self, p: IVec3) -> usize {
        let size = self.b.max - self.b.min;
        let local = p - self.b.min;
        (local.x + size.x * (local.z + size.z * local.y)) as usize
    }

    fn children(&self, p: IVec3) -> Octet {
        let i = self.index(p * 2);
        let size = self.b.size();
        let z = size.x as usize;
        let y = z * size.z as usize;
        [0, 1, z, z + 1, y, y + 1, y + z, y + z + 1].map(|d| self.cells[i + d])
    }

    fn patch(&self, p: IVec3, face: Face, cells: Octet) -> Octet {
        if cells.iter().all(|c| c.is_air()) || cells.iter().all(|c| !c.is_air()) {
            return [cells[surface_index(face)]; 8];
        }
        let up = face.normal();
        let foot = p * 2 - if face.is_negative() { up } else { IVec3::ZERO };
        let mut low = 2;
        let mut high = -2;
        let mut winner = foot;
        // A single row on either side resolves the threshold even where the
        // riser crosses a chunk boundary. Greater differences saturate.
        for i in 0..4 {
            let at = foot + face.u_dir() * (i & 1) + face.v_dir() * (i >> 1);
            let mut row = -2;
            for j in -1..=2 {
                if !self.cells[self.index(at + up * j)].is_air() {
                    // A detached span or a canopy with air underneath is
                    // not a height field. Preserve all eight samples.
                    if j > row + 1 {
                        return cells;
                    }
                    row = j;
                }
            }
            low = low.min(row);
            if row > high {
                high = row;
                winner = at;
            }
        }
        if high - low > 1 {
            return cells;
        }
        let (a, b) = (
            self.cells[self.index(winner)],
            self.cells[self.index(winner + up)],
        );
        let mask = [1, 4, 2][face.axis()];
        std::array::from_fn(|k| {
            if (k & mask == 0) != face.is_negative() {
                a
            } else {
                b
            }
        })
    }
}

impl cp_voxel::Subdivision for Envelope {
    fn unrefined(&self) -> &dyn BaseSource {
        &*self.base
    }

    fn parent_state(&self, p: IVec3, children: Octet) -> BlockStateId {
        parent_state(children, chart(&self.cube, p))
    }

    fn fine_padding(&self) -> i32 {
        // Both children of the coarse halo and the outer row used by patch().
        3
    }
}

impl BaseSource for Envelope {
    fn subdivision(&self, level: u8) -> Option<&dyn cp_voxel::Subdivision> {
        (level == PARENT).then_some(self)
    }

    fn identity(&self) -> &GeneratorIdentity {
        &self.id
    }
    fn shape(&self) -> Option<SourceShape> {
        // Child centres can lie 4 m farther out or in than their parent.
        self.base.shape().map(|s| SourceShape {
            core: if s.core.is_empty() {
                s.core
            } else {
                s.core.expand(-4)
            },
            hull: s.hull.expand(4),
        })
    }
    fn subtree_empty(&self, key: LodKey) -> bool {
        self.base.subtree_empty(key)
    }
    fn classify(&self, key: LodKey) -> NodeClass {
        if key.level != PARENT || !key.is_valid() {
            return self.base.classify(key);
        }
        // The inset core and expanded hull already include every fine centre.
        // Outside these proofs a subtree test covers both levels at once.
        if let Some(class) = self.shape().and_then(|s| s.class_of(key)) {
            class
        } else if self.base.subtree_empty(key) {
            NodeClass::Empty
        } else {
            NodeClass::Mixed
        }
    }
    fn fill(
        &self,
        l: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        if l != PARENT {
            return self.base.fill(l, region, out, cancel);
        }
        derive(&*self.base, &self.cube, region, out, None, cancel)
    }
}

/// Accumulate sparse patches once in absolute coordinates, including the
/// apron. A family shares the same fine cells even at interior seams.
#[derive(Default)]
pub(crate) struct Samples {
    patches: Vec<(IVec3, Octet)>,
}

impl Samples {
    pub fn single(
        &mut self,
        snapshot: &cp_voxel::VoxelSnapshot,
        key: LodKey,
        cube: Option<&CubeFrame>,
        mut cells: Box<[BlockStateId]>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<cp_voxel::PaddedChunk, cp_voxel::SampleCancelled> {
        self.patches.clear();
        let Some((source, cube)) = snapshot.base().subdivision(key.level).zip(cube) else {
            return snapshot.try_sample_padded_with(key, cancel, cells);
        };
        if derive(
            source.unrefined(),
            cube,
            padded_cells(key),
            &mut cells,
            Some((self, Some(snapshot))),
            cancel,
        )
        .is_err()
        {
            return Err(cp_voxel::SampleCancelled { cells });
        }
        Ok(snapshot.compose_padded(key, cells))
    }

    pub fn family(
        &mut self,
        snapshot: &cp_voxel::VoxelSnapshot,
        parent: LodKey,
        cube: Option<&CubeFrame>,
        scratch: &mut cp_voxel::FamilyScratch,
        cancel: &dyn Fn() -> bool,
    ) -> Result<[cp_voxel::PaddedChunk; 8], Cancelled> {
        self.patches.clear();
        let Some((source, cube)) = snapshot.base().subdivision(parent.level - 1).zip(cube) else {
            return snapshot.try_sample_padded_family(parent, cancel, scratch);
        };
        snapshot.sample_family_using(parent, scratch, |region, cells| {
            derive(
                source.unrefined(),
                cube,
                region,
                cells,
                Some((self, Some(snapshot))),
                cancel,
            )
        })
    }

    pub fn patches(&self, key: LodKey) -> Vec<Patch> {
        let b = padded_cells(key);
        self.patches
            .iter()
            .filter(|(p, _)| b.contains(*p))
            .map(|&(p, cells)| ((p - key.pos * 32).to_array().map(|x| x as i8), cells))
            .collect()
    }
}

fn derive(
    base: &dyn BaseSource,
    cube: &CubeFrame,
    region: IAabb,
    out: &mut [BlockStateId],
    mut detail: Option<(&mut Samples, Option<&cp_voxel::VoxelSnapshot>)>,
    cancel: &dyn Fn() -> bool,
) -> Result<(), Cancelled> {
    let [xs, ys, zs] = joint_planes(cube, region);
    if xs.contains(&true) || ys.contains(&true) || zs.contains(&true) {
        base.fill(PARENT, region, out, cancel)?;
    }
    let mut fine = Fine::read(base, region, i32::from(detail.is_some()), cancel)?;
    let mut edited = Vec::new();
    if let Some((_, Some(snapshot))) = &detail {
        snapshot.visit_overrides(PARENT - 1, fine.b, |p, state| {
            let i = fine.index(p);
            fine.cells[i] = state;
            let parent = p >> 1;
            if region.contains(parent) {
                if edited.is_empty() {
                    edited.resize(out.len(), false);
                }
                edited[cp_voxel::region_index(region, parent)] = true;
            }
        });
    }
    let mut n = 0;
    for (y, joint_y) in (region.min.y..region.max.y).zip(ys) {
        if cancel() {
            return Err(Cancelled);
        }
        for (z, &joint_z) in (region.min.z..region.max.z).zip(&zs) {
            let joint_line = joint_y || joint_z;
            if joint_line && edited.is_empty() {
                n += xs.len();
                continue;
            }
            for (x, &joint_x) in (region.min.x..region.max.x).zip(&xs) {
                let p = IVec3::new(x, y, z);
                let index = n;
                n += 1;
                // Native water rows stay intact except where the player
                // explicitly changed a fine cell. Its half planes follow the
                // moved coarse endpoints just like every other L4 patch.
                let exact = !edited.is_empty() && edited[index];
                if !exact && (joint_line || joint_x) {
                    continue;
                }
                let cells = fine.children(p);
                if cells[1..].iter().all(|&s| s == cells[0]) {
                    out[index] = cells[0];
                    continue;
                }
                let face = chart(cube, p);
                let parent = parent_state(cells, face);
                out[index] = parent;
                // An untouched, fully occupied octet already has the surface state.
                if let Some((samples, _)) = detail.as_mut()
                    && (exact || cells.contains(&AIR))
                {
                    // A player's one-row pit must survive the procedural spread threshold.
                    let octet = if exact {
                        cells
                    } else {
                        fine.patch(p, face, cells)
                    };
                    if octet.iter().any(|&v| v != parent) {
                        samples.patches.push((p, octet));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Procedural patches for standalone CPU mesh probes. Worker jobs use
/// [Samples] to obtain both cells and patches from a single read.
pub fn refine(
    base: &dyn BaseSource,
    key: LodKey,
    cube: Option<&CubeFrame>,
    cancel: &dyn Fn() -> bool,
) -> Result<Vec<Patch>, Cancelled> {
    let Some((source, cube)) = base.subdivision(key.level).zip(cube) else {
        return Ok(Vec::new());
    };
    let mut samples = Samples::default();
    let mut cells = vec![AIR; cp_voxel::PADDED_VOLUME];
    derive(
        source.unrefined(),
        cube,
        padded_cells(key),
        &mut cells,
        Some((&mut samples, None)),
        cancel,
    )?;
    Ok(samples.patches(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::DVec3;

    #[test]
    fn one_fine_read_per_single_or_family_and_no_interior_patches() {
        use crate::produce::tests_support::{ShapedCube, voxel_tables};
        use cp_voxel::{FamilyScratch, PADDED_VOLUME, VoxelWorld, WorldConfig};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Stone {
            id: GeneratorIdentity,
            reads: AtomicUsize,
        }
        impl BaseSource for Stone {
            fn identity(&self) -> &GeneratorIdentity {
                &self.id
            }
            fn fill(
                &self,
                l: u8,
                b: IAabb,
                out: &mut [BlockStateId],
                _: &dyn Fn() -> bool,
            ) -> Result<(), Cancelled> {
                assert_eq!(l, 3);
                let i = self.reads.fetch_add(1, Ordering::Relaxed);
                assert_eq!(b.size(), IVec3::splat([70, 134][i]));
                out.fill(BlockStateId(1));
                Ok(())
            }
            fn classify(&self, _: LodKey) -> NodeClass {
                NodeClass::Opaque
            }
            fn subtree_empty(&self, _: LodKey) -> bool {
                false
            }
        }
        let source = Arc::new(Stone {
            id: ShapedCube::land(2000).identity().clone(),
            reads: AtomicUsize::new(0),
        });
        let cube = CubeFrame {
            centre: DVec3::ZERO,
            half_edge: 2000.,
        };
        let snapshot = VoxelWorld::new(
            land_mesh_source(source.clone(), cube),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        )
        .snapshot();
        let mut samples = Samples::default();
        let key = LodKey::new(4, IVec3::ZERO);
        let single = samples
            .single(
                &snapshot,
                key,
                Some(&cube),
                vec![AIR; PADDED_VOLUME].into_boxed_slice(),
                &|| false,
            )
            .unwrap();
        assert!(samples.patches.is_empty());
        let family = samples
            .family(
                &snapshot,
                key.parent().unwrap(),
                Some(&cube),
                &mut FamilyScratch::new(),
                &|| false,
            )
            .unwrap();
        assert_eq!(family[0].cells(), single.cells());
        assert!(samples.patches.is_empty());
        assert_eq!(source.reads.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn dug_pit_survives_an_unchanged_parent_and_invalidates_the_neighbour() {
        for half_edge in [900., 1008.] {
            check_pit(half_edge);
        }
    }

    fn check_pit(half_edge: f64) {
        use crate::produce::tests_support::{ShapedCube, voxel_tables};
        use cp_voxel::{CellEdit, PADDED_VOLUME, VoxelSnapshot, VoxelWorld, WorldConfig};
        let cube = CubeFrame {
            centre: DVec3::ZERO,
            half_edge,
        };
        let mut world = VoxelWorld::new(
            land_mesh_source(Arc::new(ShapedCube::land(1008)), cube),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        );
        // Dig the top 8 m of a solid parent at the -X boundary.
        let origin = IVec3::new(0, 1000, 96);
        let key = LodKey::containing(4, origin);
        let left = LodKey::new(4, key.pos - IVec3::X);
        let dig = |offset: IVec3| {
            (0..512)
                .map(|i| CellEdit {
                    cell: origin + offset + IVec3::new(i & 7, (i >> 6) & 7, (i >> 3) & 7),
                    state: AIR,
                })
                .collect::<Vec<_>>()
        };
        let stamp =
            |s: &VoxelSnapshot, k| s.apron_stamp(k, |id| if id.is_air() { "air" } else { "stone" });
        let before = world.snapshot();
        world.apply(&dig(IVec3::ZERO));
        let first = world.snapshot();
        let sample = |s: &VoxelSnapshot, k| {
            let mut samples = Samples::default();
            let padded = samples
                .single(
                    s,
                    k,
                    Some(&cube),
                    vec![AIR; PADDED_VOLUME].into_boxed_slice(),
                    &|| false,
                )
                .unwrap();
            assert_eq!(padded.cells(), s.sample_padded(k).cells());
            let local = (origin >> 4_i32) - k.pos * 32;
            samples
                .patches(k)
                .into_iter()
                .find(|(p, _)| p.map(i32::from) == local.to_array())
                .unwrap()
                .1
        };
        for k in [key, left] {
            assert_ne!(stamp(&before, k), stamp(&first, k));
            let patch = sample(&first, k);
            assert_eq!(patch[4], AIR);
            assert_eq!(patch[5], BlockStateId(1));
        }
        let receipt = world.apply(&dig(IVec3::X * 8));
        let next = world.snapshot();
        assert_eq!(first.override_layer(key), next.override_layer(key));
        for k in [key, left] {
            assert!(receipt.dirty.contains(&k));
            assert_ne!(stamp(&first, k), stamp(&next, k));
            assert_eq!(sample(&next, k)[5], AIR);
        }
        // Three remaining solids would disappear under the ordinary majority rule.
        for offset in [IVec3::Z, IVec3::X + IVec3::Z, -IVec3::Y] {
            world.apply(&dig(offset * 8));
        }
        let last = world.snapshot();
        let octet = sample(&last, key);
        assert_eq!(octet.iter().filter(|s| !s.is_air()).count(), 3);
        assert_eq!(
            last.sample(key).get(cp_core::coords::cell_index(0, 30, 6)),
            BlockStateId(1)
        );
    }

    #[test]
    fn subdivision_identity_is_versioned_and_idempotent() {
        use crate::produce::tests_support::ShapedCube;
        let cube = CubeFrame {
            centre: DVec3::ZERO,
            half_edge: 1000.,
        };
        let source = land_mesh_source(Arc::new(ShapedCube::land(1000)), cube);
        assert_eq!(source.identity().stable_hash(), 0xc06f0aebb25d24a5);
        assert!(Arc::ptr_eq(
            &source,
            &land_mesh_source(source.clone(), cube)
        ));
    }

    #[test]
    fn one_row_keeps_the_highest_stack_two_rows_keep_the_notch() {
        let s = BlockStateId(1);
        for face in Face::ALL {
            let up = face.normal();
            let b = IAabb::new(IVec3::splat(-1), IVec3::splat(3));
            let mut field = Fine {
                b,
                cells: vec![AIR; 64],
            };
            let foot = if face.is_negative() { -up } else { IVec3::ZERO };
            for i in 0_i32..4 {
                let p = foot + (i & 1) * face.u_dir() + (i >> 1) * face.v_dir();
                let below = field.index(p - up);
                field.cells[below] = s;
                let index = field.index(p);
                field.cells[index] = s;
                if i > 0 {
                    let index = field.index(p + up);
                    field.cells[index] = s;
                }
            }
            assert_eq!(
                field.patch(IVec3::ZERO, face, field.children(IVec3::ZERO)),
                [s; 8]
            );
            let index = field.index(foot);
            field.cells[index] = AIR;
            assert_eq!(
                field
                    .patch(IVec3::ZERO, face, field.children(IVec3::ZERO))
                    .iter()
                    .filter(|v| v.is_air())
                    .count(),
                2
            );
        }
    }

    #[test]
    fn the_skin_is_on_the_outer_half_on_every_chart() {
        for face in Face::ALL {
            let mut cells = [BlockStateId(1); 8];
            let offset = if face.is_negative() {
                IVec3::ZERO
            } else {
                face.normal()
            };
            cells[(offset.x + 2 * offset.z + 4 * offset.y) as usize] = BlockStateId(2);
            assert_eq!(parent_state(cells, face), BlockStateId(2));
        }
    }

    #[test]
    fn joint_planes_match_the_scalar_rule_in_full_and_cropped_requests() {
        let cube = CubeFrame {
            centre: DVec3::new(1365., -15., 8.),
            half_edge: 20480.,
        };
        for face in Face::ALL {
            let p = (cube.centre.as_ivec3() + face.normal() * 20480) >> 4;
            let region = IAabb::from_min_size(p - IVec3::splat(4), IVec3::new(9, 7, 11));
            let [xs, ys, zs] = joint_planes(&cube, region);
            for (j, &y) in ys.iter().enumerate() {
                for (k, &z) in zs.iter().enumerate() {
                    for (i, &x) in xs.iter().enumerate() {
                        let at = region.min + IVec3::new(i as i32, j as i32, k as i32);
                        assert_eq!(x || y || z, joint(&cube, at));
                    }
                }
            }
        }
    }

    #[test]
    fn joints_keep_the_coarse_water_row_on_every_axis() {
        let cube = CubeFrame {
            centre: DVec3::splat(1365.),
            half_edge: 20480.,
        };
        for face in Face::ALL {
            let pos = IVec3::splat(1365) + face.normal() * 20480;
            assert!(joint(&cube, pos >> 4));
            assert!(!joint(&cube, (pos + face.normal() * 64) >> 4));
        }
    }
}
