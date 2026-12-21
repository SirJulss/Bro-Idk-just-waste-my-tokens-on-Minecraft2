//! Meadow placement on the six oriented tops of the edited voxel grid.

use crate::{Failure, scene::generators::CubeSource, stage::Engine, universe::worlds::World};
use cp_core::{
    coords::{CHUNK_SIZE, LodKey},
    face::Face,
    hash::{Rng, hash_ivec3},
    ids::BlockStateId,
    math::{DVec2, IVec3, smoothstep},
    noise::Fbm,
};
use cp_render::voxel::PlantInstance;
use cp_voxel::VoxelSnapshot;
use std::f32::consts::TAU;

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Meadow {
    ground: String,
    moss: Option<String>,
    tufts: f32,
    wood_edge_bonus: f32,
    shore_bonus: f32,
    shore_height_m: f32,
    dry_loss: f32,
    slope_loss: f32,
    patch_size_m: [f64; 2],
    patch_strength: f32,
    fern_chance: f32,
    grass_weights: [f32; 3],
    flower_weights: [f32; 4],
    drift_spacing_m: i32,
    drift_chance: f32,
    drift_radius_m: f32,
    flowers_at_centre: f32,
}

impl Meadow {
    fn read(engine: &Engine) -> Result<Self, Failure> {
        let path = engine
            .assets
            .packs()
            .iter()
            .map(|dir| dir.join("plants/meadow.toml"))
            .find(|path| path.is_file())
            .ok_or_else(|| Failure::new("missing plants/meadow.toml"))?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
        let data: Self =
            toml::from_str(&text).map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
        if !data.valid() {
            return Err(Failure::new(format!(
                "{}: invalid meadow rules",
                path.display()
            )));
        }
        Ok(data)
    }

    fn valid(&self) -> bool {
        let weights = |w: &[f32]| {
            w.iter().all(|v| (0.0..=1.0).contains(v)) && (w.iter().sum::<f32>() - 1.).abs() < 1e-5
        };
        (0.1..=12.).contains(&self.tufts)
            && (0.1..=128.).contains(&self.shore_height_m)
            && self.patch_size_m.iter().all(|m| (3.0..=10.0).contains(m))
            && self.patch_size_m[0] > self.patch_size_m[1]
            && (2..=64).contains(&self.drift_spacing_m)
            && (0.1..=self.drift_spacing_m as f32 * 0.5).contains(&self.drift_radius_m)
            && weights(&self.grass_weights)
            && weights(&self.flower_weights)
            && [
                self.drift_chance,
                self.flowers_at_centre,
                self.slope_loss,
                self.dry_loss,
                self.wood_edge_bonus,
                self.shore_bonus,
                self.patch_strength,
                self.fern_chance,
            ]
            .iter()
            .all(|v| (0.0..=1.0).contains(v))
    }

    fn shore(&self, height: f32) -> f32 {
        (1. - height.abs() / self.shore_height_m).max(0.)
    }

    fn fertility(&self, [dry, canopy]: [f32; 2], height: f32, slope: f32) -> f32 {
        let edge = 4. * canopy * (1. - canopy);
        let shore = self.shore(height);
        (1. + self.wood_edge_bonus * edge + self.shore_bonus * shore)
            * (1. - self.dry_loss * (dry - 0.5))
            * (1. - self.slope_loss * slope)
    }

    fn count(&self, rng: &mut Rng, fertility: f32, density: f32) -> u32 {
        // Round the count stochastically. Sparse patches keep their shorter
        // tufts instead of cutting square, completely bare holes in the turf.
        (self.tufts * fertility * density + rng.f32()) as u32
    }

    // Patch coordinates ignore height, so a drift can climb a step or cross a chunk boundary.
    fn drift(&self, seed: u64, face: Face, cell: IVec3, habitat: f32) -> (u8, f32) {
        let spacing = self.drift_spacing_m;
        let a = cell[face.u_axis()];
        let b = cell[face.v_axis()];
        let patch = IVec3::new(a.div_euclid(spacing), b.div_euclid(spacing), face as i32);
        let mut rng = Rng::new(hash_ivec3(seed, patch), 1);
        if rng.f32() >= self.drift_chance * habitat {
            return (0, 0.);
        }
        let mut delta = |coord: i32| {
            coord.rem_euclid(spacing) as f32 + 0.5 - (0.32 + 0.36 * rng.f32()) * spacing as f32
        };
        let (x, y) = (delta(a), delta(b));
        let radius = self.drift_radius_m * (0.68 + 0.32 * rng.f32());
        let weight = (1. - (x * x + y * y) / (radius * radius)).max(0.);
        let kind = 3 + pick(&self.flower_weights, rng.f32());
        // Exactly one cell owns the centre, even for a centre on an edge.
        // Its first root alone can grow the tall spike.
        if kind == FOXGLOVE {
            let centre = (-0.5..0.5).contains(&x) && (-0.5..0.5).contains(&y);
            return (kind, f32::from(centre && self.flowers_at_centre > 0.));
        }
        (kind, self.flowers_at_centre * weight)
    }
}

const FOXGLOVE: u8 = 6;
const FERN: u8 = 7;
const FRINGE: u8 = 8;

struct Site {
    // Bits in quarter-turn order (+u, +v, -u, -v).
    lips: u8,
    feet: u8,
    // Edges beside another open top at the same height: stone, gravel
    // or snow. The blades there lean out over the neighbour.
    verges: u8,
    fertility: f32,
    shade: f32,
    flowers: f32,
    growth: f32,
    tint: [f32; 3],
}

fn pick(weights: &[f32], mut sample: f32) -> u8 {
    for (i, &weight) in weights.iter().enumerate() {
        sample -= weight;
        if sample < 0. {
            return i as u8;
        }
    }
    (weights.len() - 1) as u8
}

/// Resolved once per body. Each rotated meadow state carries its own top albedo.
#[derive(Debug)]
pub(super) struct Rules {
    meadow: Meadow,
    tops: Vec<Option<(Face, [f32; 3])>>,
    source: CubeSource,
    seed: u64,
    offset: i32,
    sea_radius: f64,
}

impl Rules {
    pub(super) fn load(engine: &Engine, world: &World) -> Result<Self, Failure> {
        Self::resolve(
            engine,
            world.source.clone(),
            world.cube.generator_seed,
            world.cube.grid_offset,
            world.cube.half_edge() + world.cube.sea_level,
        )
    }

    pub(super) fn resolve(
        engine: &Engine,
        source: CubeSource,
        seed: u64,
        offset: i32,
        sea_radius: f64,
    ) -> Result<Self, Failure> {
        let meadow = Meadow::read(engine)?;
        let registry = engine.assets.registry();
        let mut tops = vec![None; registry.state_count()];
        let materials = engine.assets.gpu_materials();
        for key in std::iter::once(&meadow.ground).chain(&meadow.moss) {
            let ground = registry
                .block(key)
                .ok_or_else(|| Failure::new(format!("unknown meadow ground {key}")))?;
            if ground.orient != cp_content::Orient::Up6 || !ground.solid || !ground.opaque {
                return Err(Failure::new(
                    "meadow ground must be a solid opaque up6 block",
                ));
            }
            let faces = ground
                .faces
                .ok_or_else(|| Failure::new(format!("missing meadow faces on {key}")))?;
            let root = materials[faces[Face::PosY.index()].index()].average_color;
            for face in Face::ALL {
                tops[ground.state_for_up(face).index()] = Some((face, root));
            }
        }
        Ok(Self {
            meadow,
            tops,
            source,
            seed,
            offset,
            sea_radius,
        })
    }

    // Four tint queries per occupied face are enough for a field band-limited to 64 m.
    fn corners(&self, face: Face, origin: IVec3) -> [[f32; 2]; 4] {
        std::array::from_fn(|i| {
            let coord = |axis, bit| f64::from(origin[axis] - self.offset + bit * CHUNK_SIZE);
            let a = coord(face.u_axis(), (i & 1) as i32);
            let b = coord(face.v_axis(), (i >> 1) as i32);
            let [dry, canopy, ..] = self.source.tint(face, a, b);
            [f32::from(dry) / 255., f32::from(canopy) / 255.]
        })
    }

    pub(super) fn column_axis(&self, key: LodKey) -> usize {
        let p = (key.origin_voxel() + IVec3::splat(CHUNK_SIZE / 2 - self.offset)).abs();
        if p.x >= p.y && p.x >= p.z {
            0
        } else if p.y >= p.z {
            1
        } else {
            2
        }
    }

    /// Vertical distance in metres from the outward face of this turf block
    /// to its local water plane. Dry columns get no shore bonus.
    fn height_above_water(&self, cell: IVec3, face: Face) -> f32 {
        let p = cell - IVec3::splat(self.offset);
        let top = f64::from(p.dot(face.normal())) + f64::from(!face.is_negative());
        let radius = if let CubeSource::Land(land) = &self.source {
            let centre = |axis| f64::from(p[axis]) + 0.5;
            let Some(level) = land.water_level(face, centre(face.u_axis()), centre(face.v_axis()))
            else {
                return self.meadow.shore_height_m;
            };
            f64::from(land.cube().edge / 2) + f64::from(level)
        } else {
            self.sea_radius
        };
        (top - radius) as f32
    }

    fn site(&self, cell: IVec3, face: Face, climate: [f32; 2], height: f32, slope: f32) -> Site {
        let meadow = &self.meadow;
        let pos = DVec2::new(
            f64::from(cell[face.u_axis()]),
            f64::from(cell[face.v_axis()]),
        );
        let [large, small] = meadow.patch_size_m;
        let growth = Fbm::new(2, large / small, 0.42)
            .sample2(self.seed ^ face as u64, (pos + DVec2::splat(0.5)) / large)
            as f32;
        let canopy = climate[1];
        let shade = smoothstep(0.40, 0.84, canopy);
        let fringe = (4. * canopy * (1. - canopy)).max(meadow.shore(height));
        Site {
            lips: 0,
            feet: 0,
            verges: 0,
            fertility: meadow.fertility(climate, height, slope)
                * (1. + meadow.patch_strength * growth)
                * (1. - 0.65 * shade),
            shade,
            flowers: (0.25 + 0.75 * fringe) * (1. - 0.94 * shade),
            growth: (1.65 * growth + 0.45 * meadow.shore(height)).clamp(-1., 1.),
            // Straw, lime, grass and cool green follow the same mounds as height.
            tint: if growth < -0.16 {
                [1.19, 1.04, 0.83]
            } else if growth < 0. {
                [1.08, 1.06, 0.91]
            } else if growth < 0.16 {
                [0.96, 1., 1.02]
            } else {
                [0.84, 0.95, 1.14]
            },
        }
    }

    fn scatter(
        &self,
        cell: IVec3,
        face: Face,
        site: Site,
        root: [f32; 3],
        density: f32,
        out: &mut Vec<PlantInstance>,
    ) {
        let mut rng = Rng::new(hash_ivec3(self.seed, cell), 0);
        let count = self.meadow.count(&mut rng, site.fertility, density);
        if count == 0 {
            return;
        }
        let (flower, chance) = self.meadow.drift(self.seed, face, cell, site.flowers);
        let fern = self.meadow.fern_chance * site.shade * smoothstep(-0.4, 0.4, site.growth);
        let start = [rng.f32(), rng.f32()];
        // One set of twelve staggered ranks per square metre. A random phase
        // keeps the cells independent, and the step spreads the surviving roots.
        let phase = rng.f32();
        // Both sequences are nonnegative. Avoid a libm truncation per component.
        let fraction = |x: f32| x - (x as u32) as f32;
        for i in 0..count {
            // Jitter a low-discrepancy sequence. Higher tiers extend the same sequence.
            let mut offset = std::array::from_fn(|axis| {
                let stride = [0.7548777, 0.5698403][axis];
                fraction(start[axis] + i as f32 * stride + 0.08 * rng.f32())
            });
            let height = rng.f32() * (1. - 0.72 * site.shade) + 0.52 * site.growth;
            let grass = pick(&self.meadow.grass_weights, height);
            let choice = rng.f32();
            let shape = if i == 0 && choice >= 1. - fern {
                FERN
            } else {
                grass
            };
            let turn = TAU * rng.f32();
            let variation = rng.f32();
            // Flowers share a root with the grass so a dense drift cannot leave a hole.
            if choice < chance && (flower != FOXGLOVE || i == 0) {
                let size = 0.98 + 0.22 * variation + 0.24 * site.growth;
                out.push(PlantInstance::new(
                    cell, face, offset, flower, turn, size, [1.; 3],
                ));
            }
            let mut size = match shape {
                FERN => 0.85 + 0.37 * variation,
                _ => {
                    (0.94 + 0.12 * variation + 0.31 * site.growth).clamp(0.76, 1.30)
                        * (1. - 0.45 * site.shade)
                }
            };
            let value = 0.88 + 0.24 * rng.f32();
            let warmth = (rng.f32() - 0.5) * 0.12 - 0.02 * site.growth;
            let tint = [
                (value + warmth) * site.tint[0],
                value * site.tint[1],
                (value - warmth) * site.tint[2],
            ];
            // Blades carry the ground colour in the existing tint bytes.
            let tint = if shape <= 2 {
                std::array::from_fn(|i| tint[i] * root[i])
            } else {
                tint
            };
            if shape <= 2 && matches!(self.source, CubeSource::Land(_)) {
                // Reserve the low bit of each root coordinate for the nearest
                // lip on that axis. Quantise before ranking so thinning still
                // sees exactly the same bytes on the CPU and in the shader.
                let mut lip = 0.0_f32;
                let mut foot = 0.0_f32;
                for (axis, t) in offset.iter_mut().enumerate() {
                    let bit = 1 << (axis + 2 * usize::from(*t < 0.5));
                    // A verge turns the wind out like a lip but keeps the
                    // full height: the blades spill over the neighbour.
                    let over = (site.lips | site.verges) & bit != 0;
                    if (site.lips | site.feet) & bit != 0 {
                        let reach = smoothstep(0.03, 0.5, (*t - 0.5).abs());
                        if site.lips & bit != 0 {
                            lip = lip.max(reach);
                        } else {
                            foot = foot.max(reach);
                        }
                    }
                    *t = (2. * (*t * 127.).round() + f32::from(over)) / 255.;
                }
                // Lower the skyline unevenly. Longer growth at the foot
                // meets the hanging fringe without another row of roots.
                size *= 1. - lip * (0.25 + 0.31 * variation) + foot * (0.30 + 0.24 * variation);
                size = size.min(1.65);
            }
            let plant = PlantInstance::new(cell, face, offset, shape, turn, size, tint);
            out.push(if shape <= 2 {
                plant.with_lod_rank(fraction(phase + i as f32 * (5. / 12.)))
            } else {
                plant
            });
        }
    }
}

/// One level-zero list, including edits in each face neighbour. Cancellation discards the list.
pub(super) fn build(
    rules: &Rules,
    snapshot: &VoxelSnapshot,
    key: LodKey,
    density: f32,
    cancel: &dyn Fn() -> bool,
) -> Option<Vec<PlantInstance>> {
    cp_core::profile_scope!("meadow placement");
    debug_assert_eq!(key.level, 0);
    if cancel() {
        return None;
    }
    let chunk = snapshot.try_sample_padded(key, cancel).ok()?;
    scatter_chunk(rules, key, density, cancel, |p| chunk.get(p.x, p.y, p.z))
}

/// A base fill is independent of the requested box. Two stacked chunks can share
/// the same height and vegetation queries unless an edit touches either halo.
pub(super) fn untouched(snapshot: &VoxelSnapshot, key: LodKey) -> bool {
    snapshot.override_layer(key).is_none()
        && Face::ALL.into_iter().all(|side| {
            snapshot
                .override_layer(LodKey::lod0(key.pos + side.normal()))
                .is_none()
        })
}

pub(super) fn build_pair(
    rules: &Rules,
    snapshot: &VoxelSnapshot,
    keys: [LodKey; 2],
    density: f32,
    cancel: &dyn Fn() -> bool,
) -> Option<[Vec<PlantInstance>; 2]> {
    debug_assert!(keys.iter().all(|&key| untouched(snapshot, key)));
    let region = cp_voxel::padded_cells(keys[0]).union(&cp_voxel::padded_cells(keys[1]));
    let mut cells = vec![BlockStateId::AIR; cp_voxel::region_volume(region)];
    snapshot.base().fill(0, region, &mut cells, cancel).ok()?;
    let collect = |key: LodKey| {
        let origin = key.origin_voxel();
        scatter_chunk(rules, key, density, cancel, |p| {
            cells[cp_voxel::region_index(region, origin + p)]
        })
    };
    Some([collect(keys[0])?, collect(keys[1])?])
}

fn fringe_pose(rng: &mut Rng, quarter: usize, land: bool) -> ([f32; 2], f32, f32) {
    let turn = quarter as f32 * TAU * 0.25;
    let (along, turn, size) = if land {
        // Keep the entire row parallel to the upper lip. The widest root extends
        // 0.511 m either way at unit scale. Reserve 0.52 m for byte rounding and
        // move the shorter rows along the edge to leave irregular gaps.
        let size = 0.8 + 0.14 * rng.f32();
        let along = 0.5 + (rng.f32() - 0.5) * (1. - 1.04 * size);
        (along, turn, size)
    } else {
        let along = 0.39 + 0.22 * rng.f32();
        let turn = turn + 0.4 * (rng.f32() - 0.5);
        (along, turn, 0.8 + 0.4 * rng.f32())
    };
    let offset = [[1., along], [along, 1.], [0., along], [along, 0.]][quarter];
    (offset, turn, size)
}

fn scatter_chunk(
    rules: &Rules,
    key: LodKey,
    density: f32,
    cancel: &dyn Fn() -> bool,
    at: impl Fn(IVec3) -> BlockStateId,
) -> Option<Vec<PlantInstance>> {
    let origin = key.pos * CHUNK_SIZE;
    let land = matches!(rules.source, CubeSource::Land(_));
    let mut corners = [None; 6];
    let mut plants = Vec::new();
    for y in 0..CHUNK_SIZE {
        if cancel() {
            return None;
        }
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let local = IVec3::new(x, y, z);
                let state = at(local);
                let Some((face, root)) = rules.tops[state.index()] else {
                    continue;
                };
                if !at(local + face.normal()).is_air() {
                    continue;
                }
                let cell = origin + local;
                let samples =
                    corners[face.index()].get_or_insert_with(|| rules.corners(face, origin));
                let fraction = |axis| (local[axis] as f32 + 0.5) / CHUNK_SIZE as f32;
                let (u, v) = (fraction(face.u_axis()), fraction(face.v_axis()));
                let climate = std::array::from_fn(|i| {
                    let row = |a: usize| samples[a][i] * (1. - u) + samples[a + 1][i] * u;
                    row(0) * (1. - v) + row(2) * v
                });
                let height = rules.height_above_water(cell, face);
                let mut steps = 0;
                let mut lips = 0u8;
                let mut feet = 0u8;
                let mut verges = 0u8;
                for side in Face::ALL {
                    if side.axis() == face.axis() {
                        continue;
                    }
                    let adjacent = local + side.normal();
                    let next = at(adjacent);
                    steps += i32::from(next != state);
                    let quarter = usize::from(side.axis() == face.v_axis())
                        + 2 * usize::from(side.is_negative());
                    if next.is_air() {
                        lips |= 1 << quarter;
                    } else if land && next != state {
                        // Only the six face halos track edits. At a chunk
                        // corner keep ordinary growth to avoid a diagonal read.
                        let high = adjacent + face.normal();
                        if (0..CHUNK_SIZE).contains(&high[side.axis()])
                            || (0..CHUNK_SIZE).contains(&high[face.axis()])
                        {
                            let above = at(high);
                            if above == state {
                                feet |= 1 << quarter;
                            } else if above.is_air() {
                                verges |= 1 << quarter;
                            }
                        }
                    }
                }
                let mut site = rules.site(cell, face, climate, height, steps as f32 / 4.);
                site.lips = lips;
                site.feet = feet;
                site.verges = verges;
                // Own streams per edge, so that no two edges carry the same blades.
                let edge_hash = hash_ivec3(rules.seed, cell);
                while lips != 0 {
                    let quarter = lips.trailing_zeros() as usize;
                    lips &= lips - 1;
                    let mut rng = Rng::new(edge_hash, 2 + quarter as u64);
                    let (offset, turn, size) = fringe_pose(&mut rng, quarter, land);
                    let value = 0.9 + 0.2 * rng.f32();
                    plants.push(PlantInstance::new(
                        cell,
                        face,
                        offset,
                        FRINGE,
                        turn,
                        size,
                        std::array::from_fn(|i| value * site.tint[i] * root[i]),
                    ));
                }
                rules.scatter(cell, face, site, root, density, &mut plants);
            }
        }
    }
    Some(plants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::generators::cube_palettes;
    use cp_voxel::{CellEdit, VoxelWorld, WorldConfig};
    use cp_worldgen::{CubeFlatSource, CubeShape};
    use std::sync::Arc;

    #[test]
    fn invalid_weights_and_singular_patch_sizes_are_rejected() {
        let mut meadow = Meadow::read(&Engine::new().unwrap()).unwrap();
        meadow.flower_weights[2] = f32::NAN;
        assert!(!meadow.valid());
        meadow.flower_weights = [0.25; 4];
        meadow.drift_spacing_m = 0;
        assert!(!meadow.valid());
        meadow.drift_spacing_m = 8;
        meadow.grass_weights = [0.75; 3];
        assert!(!meadow.valid());
    }

    #[test]
    fn high_covers_at_least_half_the_meadow_even_in_dry_woods() {
        let meadow = Meadow::read(&Engine::new().unwrap()).unwrap();
        for climate in [[0.5, 0.], [1., 1.]] {
            let fertility = meadow.fertility(climate, 20., 0.);
            let mut covered = 0;
            let mut total = 0;
            for x in -24..=24 {
                for z in -24..=24 {
                    if x * x + z * z <= 24 * 24 {
                        total += 1;
                        let hash = hash_ivec3(17, IVec3::new(x, 991, z));
                        let count =
                            |density| meadow.count(&mut Rng::new(hash, 0), fertility, density);
                        covered += i32::from(count(1.) > 0);
                        assert!(count(1.) <= count(1.55) && count(1.55) <= count(2.));
                    }
                }
            }
            assert!(2 * covered >= total);
        }
        let plain = meadow.fertility([0.5, 0.], 20., 0.);
        assert!(meadow.fertility([0.5, 0.5], 20., 0.) > plain);
        assert!(meadow.fertility([0.5, 0.], 1., 0.) > plain);
        assert!(meadow.fertility([1., 0.], 20., 0.) < plain);
        assert!(meadow.fertility([0.5, 0.], 20., 1.) < plain);
    }

    fn flat_meadow(engine: &Engine) -> (Rules, VoxelWorld, LodKey) {
        // The last grass cell is 989 + 2 = 991, local y = 31.
        let shape = CubeShape {
            edge: 1978,
            grid_offset: 0,
            sea_level: 0.,
        };
        let flat = CubeFlatSource::new(
            97,
            shape,
            cube_palettes(engine.assets.registry()).unwrap(),
            &engine.tables.flags,
        )
        .unwrap();
        let source = CubeSource::Flat(Arc::new(flat));
        let rules = Rules::resolve(engine, source.clone(), 97, 0, 989.).unwrap();
        let world = VoxelWorld::new(
            source.base(),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(shape.root_level()),
        );
        let key = LodKey::new(0, IVec3::new(0, 30, 0));
        (rules, world, key)
    }

    #[test]
    fn land_plants_follow_local_water_and_the_rotated_grass_palette() {
        use cp_worldgen::land::{LandDef, LandSource, Pool};

        let engine = Engine::new().unwrap();
        let shape = CubeShape {
            edge: 5500,
            grid_offset: 17,
            sea_level: 0.,
        };
        let mut def = LandDef::default();
        def.macro_form.datum = 23.;
        def.landforms[0].skin.top = cp_worldgen::PaletteRole::Grass;
        def.pools = Face::ALL
            .into_iter()
            .map(|face| Pool {
                face,
                u: [-10, 10],
                v: [0, 4],
                level_m: 21,
            })
            .collect();
        let src = Arc::new(
            LandSource::new_with_palettes(
                97,
                shape,
                def,
                cube_palettes(engine.assets.registry()).unwrap(),
                &engine.tables.flags,
            )
            .unwrap(),
        );
        let rules = Rules::resolve(
            &engine,
            CubeSource::Land(src.clone()),
            97,
            shape.grid_offset,
            2750.,
        )
        .unwrap();
        let snapshot = VoxelWorld::new(
            Arc::new(src.cover_from_three()),
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(shape.root_level()),
        )
        .snapshot();
        for face in Face::ALL {
            let ground = src.palette(face).grass;
            assert_eq!(rules.tops[ground.index()].unwrap().0, face);
            let cap = IVec3::splat(shape.grid_offset)
                + face.normal() * (2773 - i32::from(!face.is_negative()));
            let near = rules.height_above_water(cap, face);
            assert_eq!(near, 2.);
            assert!(rules.meadow.shore(near) > 0.);
            let dry = rules.height_above_water(cap - face.v_dir(), face);
            assert_eq!(rules.meadow.shore(dry), 0.);
            let key = LodKey::containing(0, cap);
            // Same slope and climate. The upper step spills over the lip and
            // the lower step grows towards it.
            let profile = |neighbour: BlockStateId, above: BlockStateId| {
                let side = cap + face.u_dir();
                let plants = scatter_chunk(&rules, key, 1., &|| false, |local| {
                    let p = key.origin_voxel() + local;
                    if p == side {
                        neighbour
                    } else if p == side + face.normal() {
                        above
                    } else if p == cap
                        || (p - cap).length_squared() == 1 && p != cap + face.normal()
                    {
                        ground
                    } else {
                        BlockStateId::AIR
                    }
                })
                .unwrap();
                let blades = plants.iter().filter(|p| p.cell() == cap && p.shape() < 3);
                let count = blades.clone().count();
                (count, blades.map(|p| p.size()).sum::<f32>())
            };
            let soil = src.palette(face).dirt;
            let plain = profile(soil, BlockStateId::AIR);
            let lower = profile(soil, ground);
            let upper = profile(BlockStateId::AIR, BlockStateId::AIR);
            assert_eq!(plain.0, upper.0);
            assert_eq!(plain.0, lower.0);
            assert!(
                upper.1 < plain.1 && plain.1 < lower.1,
                "{face:?}: {upper:?} {plain:?} {lower:?}"
            );
            let isolated = scatter_chunk(&rules, key, 1., &|| false, |local| {
                if key.origin_voxel() + local == cap {
                    ground
                } else {
                    BlockStateId::AIR
                }
            })
            .unwrap();
            let mut rows = isolated.iter().filter(|p| p.shape() == FRINGE);
            assert_eq!(rows.clone().count(), 4);
            assert!(rows.all(|p| p.cell() == cap && p.size() <= 0.94));
            let plants = build(&rules, &snapshot, key, 1., &|| false).unwrap();
            assert!(!plants.is_empty(), "no meadow on {face:?}");
            assert!(
                plants
                    .iter()
                    .all(|p| p.cell()[face.axis()] == cap[face.axis()])
            );
        }
    }

    #[test]
    fn packed_land_fringe_roots_and_tips_stay_on_the_upper_third() {
        let source = include_str!("../../../../../content/base/plants/shapes.toml");
        let (table, stride) = super::super::table(source).unwrap();
        let fringe = &table[usize::from(FRINGE) * stride as usize..];
        for quarter in 0..4 {
            let mut rng = Rng::new(17, 2 + quarter as u64);
            for _ in 0..256 {
                let (offset, turn, size) = fringe_pose(&mut rng, quarter, true);
                assert_eq!(turn, quarter as f32 * TAU * 0.25);
                assert_eq!(offset[quarter % 2], f32::from(quarter < 2));
                let along = (offset[1 - quarter % 2] * 255.).round() / 255.;
                let row = PlantInstance::new(
                    IVec3::ZERO,
                    Face::PosY,
                    offset,
                    FRINGE,
                    turn,
                    size,
                    [1.; 3],
                );
                let scale = row.size();
                for blade in fringe {
                    let [x, y, z, taper] = blade.root;
                    let [dx, dy, dz, _] = blade.across;
                    let width = scale * dx.hypot(dz);
                    assert!((0.04..=0.08).contains(&width));
                    assert_eq!(dy, 0.);
                    assert!((0.0..0.02).contains(&y) && x + 0.5 * dx.abs() <= 0.);
                    let root = z.abs() + 0.5 * dz.abs();
                    let tip = (z + blade.along[2]).abs() + 0.5 * dz.abs() * taper;
                    assert!(scale * root.max(tip) <= along.min(1. - along));
                    assert!(x + blade.along[0] > 0.);
                    let drop = -scale * (y + blade.along[1]);
                    assert!(drop > 0. && drop <= 1. / 3.);
                }
            }
        }
    }

    #[test]
    fn grass_and_moss_use_the_painted_top_on_every_face() {
        let engine = Engine::new().unwrap();
        let (rules, _, _) = flat_meadow(&engine);
        let materials = engine.assets.gpu_materials();
        let registry = engine.assets.registry();
        for (ground, top) in [
            ("cubeplanet:grass", "cubeplanet:grass_top"),
            ("cubeplanet:moss", "cubeplanet:moss"),
        ] {
            let block = registry.block(ground).unwrap();
            let colour = materials[registry.material(top).unwrap().index()].average_color;
            for face in Face::ALL {
                assert_eq!(
                    rules.tops[block.state_for_up(face).index()],
                    Some((face, colour))
                );
            }
        }
        assert!(rules.tops[registry.state("cubeplanet:stone").unwrap().index()].is_none());
    }

    #[test]
    fn staggered_rank_preserves_the_shape_on_every_face() {
        for face in Face::ALL {
            for angle in 0..256 {
                let root = PlantInstance::new(
                    IVec3::Y,
                    face,
                    [0.3, 0.7],
                    2,
                    angle as f32 * TAU / 256.,
                    1.,
                    [1.; 3],
                );
                for rank in [0., 0.08, 0.3, 0.5, 0.99] {
                    let adjusted = root.with_lod_rank(rank);
                    assert_eq!(adjusted.shape(), root.shape());
                    let error = (rank - adjusted.lod_rank()).abs();
                    assert!(error.min(1. - error) < 0.03);
                }
            }
        }
    }

    #[test]
    fn grass_covers_open_ground_at_each_draw_distance() {
        let (mut rules, _, key) = flat_meadow(&Engine::new().unwrap());
        rules.meadow.drift_chance = 0.;
        let mut totals = [0; 3];
        let mut occupied = [0; 3];
        let mut list = Vec::new();
        for i in 0..1024 {
            let cell = key.origin_voxel() + IVec3::new(i % 32, 31, i / 32);
            let site = rules.site(cell, Face::PosY, [0.5, 0.], 20., 0.);
            list.clear();
            rules.scatter(cell, Face::PosY, site, [1.; 3], 1., &mut list);
            let mut here = [0; 3];
            for plant in &list {
                let rank = plant.lod_rank();
                here[0] += 1;
                here[1] += i32::from(rank < 0.30);
                here[2] += i32::from(rank < 0.08);
            }
            for j in 0..3 {
                totals[j] += here[j];
                occupied[j] += i32::from(here[j] > 0);
            }
        }
        let blades = totals.map(|n| n as f32 * 11. / 1024.);
        assert!((105.0..140.).contains(&blades[0]), "{blades:?}");
        assert!((30.0..44.).contains(&blades[1]), "{blades:?}");
        assert!((8.0..13.).contains(&blades[2]), "{blades:?}");
        assert_eq!(occupied[0], 1024);
        assert_eq!(occupied[1], 1024);
        assert!(occupied[2] >= 800, "{occupied:?}");
        if let Some(dir) = std::env::var_os("CP_LIGHT_COST_OUT") {
            let dir = std::path::Path::new(&dir);
            std::fs::create_dir_all(dir).unwrap();
            let [near, middle, far] = blades;
            std::fs::write(
                dir.join("flat-meadow.csv"),
                format!("area_m2,near_blades_per_m2,middle_blades_per_m2,far_blades_per_m2\n1024,{near},{middle},{far}\n"),
            )
            .unwrap();
        }
    }

    #[test]
    fn the_meadow_is_dense_and_neighbouring_cells_share_patches() {
        let (rules, world, key) = flat_meadow(&Engine::new().unwrap());
        let list = build(&rules, &world.snapshot(), key, 1., &|| false).unwrap();
        let mut cells = [0_i32; 1024];
        for item in &list {
            let p = item.cell();
            cells[(p.x + 32 * p.z) as usize] += 1;
        }
        assert!(list.len() >= 6 * cells.len());
        let difference = |gap: usize| {
            cells
                .as_chunks::<32>()
                .0
                .iter()
                .map(|row| (0..22).map(|i| (row[i] - row[i + gap]).abs()).sum::<i32>())
                .sum::<i32>()
        };
        assert!(difference(1) > 0 && difference(1) * 2 < difference(9));
    }

    #[test]
    fn foxgloves_grow_singly_even_on_maximum() {
        let (mut rules, world, key) = flat_meadow(&Engine::new().unwrap());
        rules.meadow.flower_weights = [0., 0., 0., 1.];
        rules.meadow.drift_chance = 1.;
        let list = build(&rules, &world.snapshot(), key, 2., &|| false).unwrap();
        let mut patches = std::collections::BTreeSet::new();
        for item in list.iter().filter(|item| item.shape() == 6) {
            let p = item.cell();
            let spacing = rules.meadow.drift_spacing_m;
            assert!(patches.insert((p.x / spacing, p.z / spacing)));
        }
        assert!(patches.len() > 5);
    }

    #[test]
    fn a_shared_column_matches_single_chunks_until_an_edit_reaches_the_halo() {
        let engine = Engine::new().unwrap();
        let (rules, mut world, key) = flat_meadow(&engine);
        assert_eq!(rules.column_axis(key), 1);
        let keys = [key, LodKey::lod0(key.pos + IVec3::Y)];
        let snapshot = world.snapshot();
        let pair = build_pair(&rules, &snapshot, keys, 1., &|| false).unwrap();
        assert_eq!(
            pair,
            keys.map(|k| build(&rules, &snapshot, k, 1., &|| false).unwrap())
        );
        assert!(build_pair(&rules, &snapshot, keys, 1., &|| true).is_none());
        world.apply(&[CellEdit {
            cell: IVec3::new(0, 992, 0),
            state: engine.assets.registry().state("cubeplanet:stone").unwrap(),
        }]);
        assert!(keys.into_iter().all(|k| !untouched(&world.snapshot(), k)));
    }

    #[test]
    fn only_air_beside_a_grass_block_gets_an_overhang() {
        let engine = Engine::new().unwrap();
        let (rules, mut world, key) = flat_meadow(&engine);
        let cell = IVec3::new(14, 991, 17);
        let stone = engine.assets.registry().state("cubeplanet:stone").unwrap();
        for (state, count) in [(cp_core::ids::BlockStateId::AIR, 4), (stone, 0)] {
            world.apply(&[CellEdit { cell, state }]);
            let list = build(&rules, &world.snapshot(), key, 1., &|| false).unwrap();
            let edges: Vec<_> = list.iter().filter(|p| p.shape() == 8).collect();
            assert_eq!(edges.len(), count);
            assert!(
                edges
                    .iter()
                    .all(|p| (p.cell() - cell).length_squared() == 1)
            );
            // The edges around a hole do not repeat one another (sizes have 51 steps, so one
            // pair may agree by chance).
            let mut sizes: Vec<_> = edges.iter().map(|p| p.size()).collect();
            sizes.sort_by(f32::total_cmp);
            sizes.dedup();
            assert!(sizes.len() + 1 >= count);
            assert!(sizes.iter().all(|s| (0.79..=1.21).contains(s)));
        }
    }

    #[test]
    fn edits_above_the_chunk_hide_its_grass_but_not_in_older_snapshots() {
        let engine = Engine::new().unwrap();
        let (rules, mut world, key) = flat_meadow(&engine);
        let old = world.snapshot();
        let stone = engine.assets.registry().state("cubeplanet:stone").unwrap();
        let edits = (0..32)
            .flat_map(|x| {
                (0..32).map(move |z| CellEdit {
                    cell: IVec3::new(x, 992, z),
                    state: stone,
                })
            })
            .collect::<Vec<_>>();
        world.apply(&edits);
        assert!(
            build(&rules, &world.snapshot(), key, 1., &|| false)
                .unwrap()
                .is_empty()
        );
        let mut high = build(&rules, &old, key, 1., &|| false).unwrap();
        assert!(high.len() > 1024);
        let maximum = build(&rules, &old, key, 2., &|| false).unwrap();
        assert!(maximum.len() > high.len());
        assert_eq!(build(&rules, &old, key, 1., &|| false).unwrap(), high);
        assert!(high.iter().all(|p| p.cell().y == 991));
        high.dedup_by_key(|plant| plant.cell());
        assert!(high.len() >= 512);
        assert!(build(&rules, &old, key, 1., &|| true).is_none());
    }
}
