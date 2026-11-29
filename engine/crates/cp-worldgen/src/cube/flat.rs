//! `cubeplanet:cube_flat` (STREAMING.md §4.8): every face flat at 3.5 m with the frame and
//! ownership of the cube hills, so its point-rule surface is analytic on every level.

use cp_core::block::BlockFlags;
use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IAabb};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape, chunk_cells};

use super::shape::{CubeFrame, CubeShape};
use super::source::CubePalettes;
use super::surface::{ColumnSpec, CubeColumn};
use crate::config_hash::ConfigHasher;
use crate::error::WorldgenError;
use crate::region::{Region, centre, checked_request};

/// Grass is the top 1 m ...
const GRASS_DEPTH: f64 = 1.0;
/// ... dirt reaches 4 m below the surface, stone lies below.
const DIRT_DEPTH: f64 = 4.0;

/// `cubeplanet:cube_flat`: the cube of `cubeplanet:cube_hills` with every face flat at
/// [`CubeFlatSource::SURFACE_M`] above its reference surface: grass on the top ground cell,
/// dirt to 4 m, stone below; no water and no features.
///
/// A cell is ground iff `‖q‖∞ − R < 3.5` (its owner's height is the largest `|q|`), so the ground
/// is a box and the point-rule surface of level `L` lies above the last cell centre below
/// `Z_F + 3.5`, on every face. `classify` and `subtree_empty` are exact (`classify` for palettes
/// whose grass, dirt and stone are `OPAQUE`); the shape's core and hull are the box rounded to
/// whole voxels. It validates the pop probe (STREAMING.md §8.7).
#[derive(Clone, Debug)]
pub struct CubeFlatSource {
    identity: GeneratorIdentity,
    frame: CubeFrame,
    palettes: CubePalettes,
    ground_opaque: bool,
    shape: SourceShape,
}

impl CubeFlatSource {
    /// Identity key of this generator.
    pub const KEY: &'static str = "cubeplanet:cube_flat";
    /// Output version; bumped on every change of the generated cells.
    pub const VERSION: u32 = 1;
    /// Height of every face's surface above its reference surface (m).
    pub const SURFACE_M: f64 = 3.5;

    /// The body `shape` with the states of `palettes` and the flag table `flags`; `seed` is
    /// recorded in the identity (the flat cube does not use it).
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] for an invalid shape, a palette with
    /// [`BlockStateId::UNCHANGED`] or a body whose ground does not fit the root set.
    pub fn new(
        seed: u64,
        shape: CubeShape,
        palettes: CubePalettes,
        flags: &[BlockFlags],
    ) -> Result<Self, WorldgenError> {
        palettes.validate()?;
        let frame = CubeFrame::new(&shape)?;
        // Ground centres satisfy |q| <= R + 3 on every axis.
        let half = frame.half_edge_i() + 3;
        if half + frame.offset().abs() >= frame.root_extent() {
            return Err(WorldgenError::InvalidConfig(
                "cube flat: the ground does not fit the root set".to_owned(),
            ));
        }
        let mut hasher = ConfigHasher::new(Self::KEY);
        hasher
            .u32(shape.edge)
            .i32(shape.grid_offset)
            .f64(shape.sea_level)
            .f64(Self::SURFACE_M);
        palettes.hash_into(&mut hasher);
        let identity = GeneratorIdentity {
            key: Self::KEY.to_owned(),
            version: Self::VERSION,
            seed,
            macro_hash: hasher.finish(),
        };
        let ground_opaque = palettes.faces.iter().all(|p| {
            [p.grass, p.dirt, p.stone]
                .iter()
                .all(|&state| crate::palette::is_opaque(flags, state))
        });
        // Strictly inside (o − R − 3, o + R + 3): |q| < R + 3, ground. Outside the closed box:
        // |q| > R + 3, so |q| >= R + 3.5 (centres are half-integers or integers), air.
        let ground = frame.centred_box(half);
        let shape = SourceShape {
            core: if ground_opaque { ground } else { IAabb::EMPTY },
            hull: ground,
        };
        log::debug!("cube flat source {identity:?}");
        Ok(Self {
            identity,
            frame,
            palettes,
            ground_opaque,
            shape,
        })
    }

    /// The face that owns the lattice point `lattice` (m).
    #[must_use]
    pub fn face_of(&self, lattice: DVec3) -> Face {
        self.frame.owner_of_point(lattice)
    }

    /// The column of `face` on `level`.
    fn column(&self, level: u8, face: Face) -> CubeColumn {
        let palette = &self.palettes.faces[face.index()];
        CubeColumn::new(&ColumnSpec {
            level,
            reference: self.frame.reference(face),
            surface: Self::SURFACE_M,
            layers: [(palette.grass, GRASS_DEPTH), (palette.dirt, DIRT_DEPTH)],
            base: palette.stone,
            sea: f64::NEG_INFINITY,
            water: palette.water,
            canopy: None,
        })
    }

    /// The smallest and largest `‖q‖∞` over the cell centres of `cells` (cells of `level`).
    fn norm_range(&self, level: u8, cells: &Region) -> (f64, f64) {
        let mut smallest: f64 = 0.0;
        let mut largest: f64 = 0.0;
        for axis in 0..3 {
            let (lo, hi) = (cells.min[axis], cells.max[axis] - 1);
            let (q_lo, q_hi) = (self.frame.body(level, lo), self.frame.body(level, hi));
            largest = det::max(largest, det::max(q_lo.abs(), q_hi.abs()));
            // The centre nearest the cube centre on this axis.
            let size = f64::from(1_u32 << level);
            let guess = ((self.frame.offset() as f64) / size - 0.5).floor() as i64;
            let nearest = [guess - 1, guess, guess + 1, guess + 2, lo, hi]
                .into_iter()
                .filter(|k| (lo..=hi).contains(k))
                .map(|k| self.frame.body(level, k).abs())
                .fold(f64::INFINITY, det::min);
            smallest = det::max(smallest, nearest);
        }
        (smallest, largest)
    }

    /// True when a cell whose centre has `‖q‖∞ = norm` is ground.
    fn ground(&self, norm: f64) -> bool {
        norm - self.frame.half_edge() < Self::SURFACE_M
    }
}

impl BaseSource for CubeFlatSource {
    fn identity(&self) -> &GeneratorIdentity {
        &self.identity
    }

    fn fill(
        &self,
        level: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let region = checked_request(level, region, out);
        out.fill(BlockStateId::AIR);
        if region.is_empty() {
            return Ok(());
        }
        let owners = self.frame.owners(level, &region);
        let columns: [CubeColumn; 6] = core::array::from_fn(|i| self.column(level, Face::ALL[i]));
        let (nx, nz) = (region.extent(0), region.extent(2));
        let o = self.frame.offset() as f64;
        for (row, y) in out
            .chunks_exact_mut(nx * nz)
            .zip(region.min[1]..region.max[1])
        {
            if cancel() {
                return Err(Cancelled);
            }
            let qy = centre(level, y) - o;
            for (cells, z) in row.chunks_exact_mut(nx).zip(region.min[2]..region.max[2]) {
                let qz = centre(level, z) - o;
                for (cell, x) in cells.iter_mut().zip(region.min[0]..region.max[0]) {
                    let face = if owners.single {
                        owners.iter().next().unwrap_or(Face::PosX)
                    } else {
                        Face::from_dominant_axis(DVec3::new(centre(level, x) - o, qy, qz))
                    };
                    let local = CubeFrame::to_local(face, [x, y, z]);
                    *cell = columns[face.index()].state(local[1]);
                }
            }
        }
        Ok(())
    }

    fn classify(&self, key: LodKey) -> NodeClass {
        if !key.is_valid() {
            return NodeClass::Mixed;
        }
        let cells = Region::from_aabb(chunk_cells(key));
        let (smallest, largest) = self.norm_range(key.level, &cells);
        if !self.ground(smallest) {
            NodeClass::Empty
        } else if self.ground(largest) && self.ground_opaque {
            NodeClass::Opaque
        } else {
            NodeClass::Mixed
        }
    }

    fn subtree_empty(&self, key: LodKey) -> bool {
        // The level-0 centres of the key's voxels are the densest set of centres of the key and
        // its descendants; the ground is a box, so none of them is ground iff none of those is.
        key.is_valid() && {
            let voxels = Region::from_aabb(key.aabb_voxels());
            !self.ground(self.norm_range(0, &voxels).0)
        }
    }

    fn shape(&self) -> Option<SourceShape> {
        Some(self.shape)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{ROLE_COUNT, numbered_palette};
    use cp_core::hash::Rng;
    use cp_core::math::IVec3;
    use cp_voxel::region_volume;

    fn source() -> CubeFlatSource {
        let solid = BlockFlags::SOLID | BlockFlags::OPAQUE;
        let mut flags = vec![solid; ROLE_COUNT + 1];
        flags[0] = BlockFlags::empty();
        // R = 1500 m, root level 6 (E = 2048).
        CubeFlatSource::new(
            3,
            CubeShape {
                edge: 3000,
                grid_offset: 37,
                sea_level: 0.0,
            },
            CubePalettes::uniform(numbered_palette()),
            &flags,
        )
        .unwrap()
    }

    #[test]
    fn classify_and_subtree_are_exact() {
        let flat = source();
        let palette = numbered_palette();
        let mut rng = Rng::new(31, 1);
        let mut counts = [0; 3];
        for _ in 0..1500 {
            let level = rng.range_u32(0, 6) as u8;
            let extent = 32 << level;
            // Keys around the faces, edges and corners: per axis near o − R, o + R or o.
            let pick = |rng: &mut Rng| {
                let around = [37 - 1500, 37 + 1500, 37][rng.range_u32(0, 3) as usize];
                (around + rng.range_u32(0, 600) as i32 - 300).div_euclid(extent)
            };
            let key = LodKey::new(
                level,
                IVec3::new(pick(&mut rng), pick(&mut rng), pick(&mut rng)),
            );
            let region = chunk_cells(key);
            let mut out = vec![BlockStateId::UNCHANGED; region_volume(region)];
            flat.fill(level, region, &mut out, &|| false).unwrap();
            let all_air = out.iter().all(|s| s.is_air());
            let all_ground = out
                .iter()
                .all(|&s| s == palette.grass || s == palette.dirt || s == palette.stone);
            let expected = if all_air {
                NodeClass::Empty
            } else if all_ground {
                NodeClass::Opaque
            } else {
                NodeClass::Mixed
            };
            assert_eq!(flat.classify(key), expected, "{key:?}");
            counts[expected as usize] += 1;
            // Exact subtree answer: compare with the level-0 descendants of a small key.
            if level <= 1 {
                let descendants_air = if level == 0 {
                    all_air
                } else {
                    key.children().iter().all(|&child| {
                        let region = chunk_cells(child);
                        let mut cells = vec![BlockStateId::AIR; region_volume(region)];
                        flat.fill(0, region, &mut cells, &|| false).unwrap();
                        cells.iter().all(|s| s.is_air())
                    }) && all_air
                };
                assert_eq!(flat.subtree_empty(key), descendants_air, "{key:?}");
            }
            if let Some(class) = flat.shape().unwrap().class_of(key) {
                assert_eq!(class, expected, "{key:?}");
            }
        }
        assert!(counts.iter().all(|&c| c > 100), "{counts:?}");
    }

    #[test]
    fn faces_are_flat_at_three_and_a_half_metres() {
        let flat = source();
        let palette = numbered_palette();
        let o = 37;
        // The column at the +Y face centre, level 0: Z_F = R + o = 1537, the surface at
        // 1540.5, so the top ground cell is y = 1539 (centre 2.5 m above the reference plane).
        let column = IAabb::new(
            IVec3::new(o, o + 1490, o),
            IVec3::new(o + 1, o + 1510, o + 1),
        );
        let mut out = vec![BlockStateId::UNCHANGED; region_volume(column)];
        flat.fill(0, column, &mut out, &|| false).unwrap();
        let top = out.iter().rposition(|s| !s.is_air()).unwrap() as i32 + column.min.y;
        assert_eq!(top, o + 1500 + 2);
        assert_eq!(out[(top - column.min.y) as usize], palette.grass);
        assert_eq!(out[(top - 1 - column.min.y) as usize], palette.dirt);
        assert_eq!(out[(top - 6 - column.min.y) as usize], palette.stone);
    }
}
