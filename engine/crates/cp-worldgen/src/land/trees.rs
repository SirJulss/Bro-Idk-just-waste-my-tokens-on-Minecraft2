//! Candidate sampling shared by voxel trees and the optional foliage layer.
//! Candidate order and position are independent of the requested region and LOD.
pub(super) mod grown;

use super::{LandSource, surface::Layers};
use crate::{
    PaletteRole, Species, TREE_CANOPY_MAX_LEVEL, TREE_GRID, TREE_MAX_RADIUS, TREE_RASTER_MAX_LEVEL,
    TreeInfo,
    cube::{
        shape::CubeFrame,
        tint::TINT_LEVEL,
        trees::{
            FAR_CANOPY_CLUMP_FLOOR, FAR_CANOPY_COVER, FAR_CANOPY_FROM, FAR_CANOPY_FULL,
            FAR_CANOPY_RISE, SHORE_CLEARANCE, TREE_MAX_SLOPE, dominant_species, leaves,
        },
    },
    region::{Region, ceil_div, floor_div},
    trees::{CUBE_TREES, Canvas, FeatureKind, Tree, TreePlacer, close_canopy_columns, shape},
};
use cp_core::{
    det::{clamp, max, min},
    face::Face,
    hash::{Rng, hash_combine},
    ids::BlockStateId,
    math::{DVec3, IVec3, smoothstep},
    noise::Fbm,
};
use cp_voxel::Cancelled;

// These are the cube tree placer streams. A terrain change should not reroll
// the jitter, species or size of every surviving candidate.
const TREES: u64 = 0x4355_4245_5452_000C;
const COVER: u64 = 0x4355_4245_434F_0017;
const FOREST: u64 = 0x4355_4245_464F_0009;
const GROVE: u64 = 0x4355_4245_4752_000A;
const DRY: u64 = 0x4355_4245_4452_000B;
const CANOPY: u64 = 0x4355_4245_4341_0016;
const STAND: u64 = 0x0053_5441_4e44;

// At eight metres the sampling pitch already equals the planting grid.
// Evaluate the continuous crown field once per column from there on.
pub(super) const LAST_TREE_LEVEL: u8 = 2;

// Keep the full crown and one canopy cell inside the owning chart.
const EDGE_MARGIN: f64 = (TREE_MAX_RADIUS + (1 << TREE_CANOPY_MAX_LEVEL) + 1) as f64;

fn unit(draw: u32) -> f64 {
    f64::from(draw) / 65536.
}

// Woodland shares are blurred across the climate grid. Two interleaved
// scales distinguish a sheltered stand from open parkland: the woodland
// contribution and the existing, much smaller groves. The latter still
// carve clearings even in a forest, including the authored meadow.
const WOODLAND_EDGE: f64 = 0.035;
const GROVE_EDGE: f64 = 0.28;

fn closure(wood: f64, woodland: f64) -> f64 {
    smoothstep(WOODLAND_EDGE, 0.095, woodland) * smoothstep(GROVE_EDGE, 0.70, wood)
}

// A sheltered stand can recruit on up to 94% of the otherwise vacant
// sites. Keep barren soils empty and open land at its original density.
fn stocking(wood: f64, density: f64, closed: f64) -> f64 {
    if density <= 0. {
        return 0.;
    }
    let open = wood * density;
    open + (1. - open) * 0.94 * closed
}

// Keep the cube woodland transition, but move it down where colder
// landforms lower the snow line. Its last 60 m are pure spruce.
fn forest_elevation(h: f64, snow_line: f64) -> f64 {
    max(h, 420. + 60. + h - snow_line)
}

// The same exposure field drives the planting grid, the coarse shell
// and the 64 m face map. Leave isolated trees and the snow belt alone.
fn stand_climate(elevation: f64, dry: f64, closed: f64, stand: f64) -> (f64, f64) {
    let cool = smoothstep(0.10, 0.40, -stand) * closed;
    let light = smoothstep(0.10, 0.45, stand) * closed;
    (
        max(elevation, 360. * cool),
        dry * (1. - closed) + 0.65 * light,
    )
}

fn species(roll: f64, height: f64, dry: f64) -> Species {
    let spruce = smoothstep(220., 420., height);
    if roll < spruce {
        Species::Spruce
    } else if (roll - spruce) / (1. - spruce) < 0.15 + 0.5 * smoothstep(0.15, 0.6, dry) {
        Species::Birch
    } else {
        Species::Oak
    }
}

struct Site {
    base: [i64; 3],
    species: Species,
    size: f64,
    draws: [u32; 4],
    veteran: bool,
    bush: bool,
    autumn: bool,
}

impl Site {
    fn legacy(&self) -> Tree {
        shape(
            FeatureKind::Tree(self.species),
            self.base,
            self.size,
            self.draws,
            self.veteran,
        )
    }
}

impl LandSource {
    pub(super) fn woodland(&self, w: &[f64; 16]) -> f64 {
        self.def
            .landforms
            .iter()
            .zip(w)
            .map(|(f, w)| f.woodland * w)
            .sum()
    }

    pub(super) fn tree_window(&self, l: u8, b: &Region) -> ([i64; 2], [i64; 2]) {
        if !self.has_growth() {
            return TreePlacer::window(l, b);
        }
        let v = b.voxels(l);
        let r = i64::from(grown::MAX_RADIUS) + (1 << l);
        ([v.min[0] - r, v.max[0] + r], [v.min[2] - r, v.max[2] + r])
    }

    fn tree_limit(&self, p: DVec3, delta: f64) -> f64 {
        let n = &self.def.noise;
        if n.crest_m == 0. {
            return EDGE_MARGIN + 64.;
        }
        // Keep a full crown on the wooded shoulder beyond the highest
        // lip. Exposed spurs clear a wider swath than sheltered passes.
        let mut shoulder = EDGE_MARGIN + 1.5 * n.crest_m;
        if self.has_growth() && shoulder < f64::from(grown::MAX_RADIUS + (1 << LAST_TREE_LEVEL)) {
            shoulder = f64::from(grown::MAX_RADIUS + (1 << LAST_TREE_LEVEL));
        }
        if delta > shoulder + 1.5 * n.crest_m + 16. {
            return shoulder;
        }
        let (width, saddle) = n.rim_profile(self.seed, p);
        shoulder + width * saddle
    }
    /// Dryness, canopy, alpine share and validity at a face-map texel
    /// (64 m, chart coordinates in body metres). Match the planting field
    /// and the landform's snow line without sampling individual trees.
    #[must_use]
    pub fn tint(&self, face: Face, a: f64, b: f64) -> [u8; 4] {
        let [dry, green, alpine, _] = self.canopy_tint(face, a, b);
        [dry, green, alpine, 255]
    }

    /// Ground-map texel for the renderer. Reserved alpha codes distinguish
    /// autumn (250), birch (248), green (246) and spruce (238). Non-grown maps
    /// retain 255. The public climate query always reports full validity.
    #[must_use]
    pub fn canopy_tint(&self, face: Face, a: f64, b: f64) -> [u8; 4] {
        let (p, delta) = self.frame.column_point(face, a, b);
        let h = self.height(TINT_LEVEL, p);
        let water = self.water_level(face, a, b);
        let layers = self.layers(&self.weights(p), TINT_LEVEL, h, [h; 4], water);
        // A negative threshold keeps the dryness channel even in a clearing.
        let (wood, dry, stand) = self.wood(p, -1.);
        let snow = layers.snow_line;
        let shore = f64::from(water.unwrap_or(0)) + SHORE_CLEARANCE;
        let limit = self.tree_limit(p, delta);
        let closed = closure(wood, layers.woodland);
        let (elevation, dryness) = stand_climate(forest_elevation(h, snow), dry, closed, stand);
        let species = dominant_species(elevation, dryness);
        let canopy = if layers.cap == PaletteRole::Grass {
            stocking(wood, layers.density, closed)
                * smoothstep(shore, shore + 2.5, h)
                * (1. - smoothstep(snow - 60., snow, h))
                * smoothstep(limit, limit + 16., delta)
        } else {
            0.
        };
        let byte = |v| (255. * clamp(v, 0., 1.) + 0.5) as u8;
        [
            byte(0.5 + 0.75 * dry),
            byte(canopy),
            byte(smoothstep(snow - 250., snow, h)),
            if !self.has_growth() {
                255
            } else if species == Species::Spruce {
                238
            } else if layers.autumn {
                250
            } else if species == Species::Birch {
                248
            } else {
                246
            },
        ]
    }

    // The same 3D noise drives acceptance in the 8 m grid and the far canopy.
    fn wood(&self, p: DVec3, threshold: f64) -> (f64, f64, f64) {
        let noise = |stream, wavelength: f64, octaves| {
            Fbm::new(octaves, 2., 0.5).sample3(hash_combine(self.seed, stream), p / wavelength)
        };
        // A broad dense core leaves coherent clearings where the same
        // 320 m field falls below the lower knee, even at full density.
        let core = smoothstep(-0.13, 0.14, noise(FOREST, 320., 2));
        // Grove and dryness can only reduce the forest factor.
        if core <= threshold {
            return (0., 0., 0.);
        }
        let dry = clamp(noise(DRY, 1400., 2), -1., 1.);
        let grove = 0.8 + 0.2 * clamp(0.5 + 0.8 * noise(GROVE, 60., 1), 0., 1.);
        let wet = 1. - 0.6 * smoothstep(0.2, 0.7, dry);
        // Open glades at the margin without punching through closed woods.
        let stand = if self.has_growth() {
            super::field::patch(hash_combine(self.seed, STAND), 80., p)
        } else {
            0.
        };
        let cover = 1. - smoothstep(0.50, 0.80, stand) * (1. - smoothstep(0.55, 0.90, core));
        (min(core * grove * wet, 1.) * cover, dry, stand)
    }

    /// The frayed edge and clumped top of a distant wood, in metres above ground.
    pub(super) fn far_crown(
        &self,
        face: Face,
        p: DVec3,
        delta: f64,
        h: f64,
        layers: Layers,
        water: Option<i32>,
    ) -> Option<(f64, BlockStateId)> {
        if delta < self.tree_limit(p, delta)
            || layers.cap != PaletteRole::Grass
            || layers.slope > TREE_MAX_SLOPE
            || (layers.woodland <= WOODLAND_EDGE && layers.density <= FAR_CANOPY_COVER.0)
            || h < f64::from(water.unwrap_or(0)) + SHORE_CLEARANCE
        {
            return None;
        }
        let (wood, dry, stand) = self.wood(p, 0.);
        let closed = closure(wood, layers.woodland);
        let density = stocking(wood, layers.density, closed);
        if density <= FAR_CANOPY_COVER.0 {
            return None;
        }
        if density < FAR_CANOPY_COVER.1 {
            let hash = p
                .to_array()
                .into_iter()
                .fold(COVER, |hash, v| hash_combine(hash, v.to_bits()));
            if density
                <= FAR_CANOPY_COVER.0
                    + (FAR_CANOPY_COVER.1 - FAR_CANOPY_COVER.0) * unit((hash >> 48) as u32)
            {
                return None;
            }
        }
        let noise = Fbm::new(2, 2., 0.5).sample3(hash_combine(self.seed, CANOPY), p / 160.);
        let clump = FAR_CANOPY_CLUMP_FLOOR
            + (1. - FAR_CANOPY_CLUMP_FLOOR) * clamp(0.5 + 0.9 * noise, 0., 1.);
        let (elevation, dryness) =
            stand_climate(forest_elevation(h, layers.snow_line), dry, closed, stand);
        let kind = dominant_species(elevation, dryness);
        let full = smoothstep(FAR_CANOPY_FROM, FAR_CANOPY_FULL, density);
        let rise = if let Some(forest) = &self.def.forest {
            forest.canopy_height(kind) * (0.65 + 0.35 * full) * clump
        } else {
            FAR_CANOPY_RISE * full * clump
        };
        Some((rise, leaves(kind, self.palette(face))))
    }

    fn tree_candidate(
        &self,
        face: Face,
        seed: u64,
        cell: [i64; 2],
        window: ([i64; 2], [i64; 2]),
    ) -> Option<Site> {
        let mut rng = Rng::new(
            hash_combine(hash_combine(seed, cell[0] as u64), cell[1] as u64),
            0,
        );
        let mut draw = || rng.range_u32(0, 1 << 16);
        let exists = unit(draw());
        let grid = i64::from(TREE_GRID);
        let first = cell.map(|k| k * grid + i64::from(draw() % TREE_GRID.unsigned_abs()));
        // In sheltered woods, a tree rejected on a steep step can root on
        // another quarter of its own cell. Resolve that choice before clipping
        // the site so neighbouring chunk queries agree on the same trunk.
        // TREE_GRID is a power of two, including for negative lattice cells.
        let other = |k: i64| k ^ (grid / 2);
        let [a, b] = first;
        let probes = [first, [other(a), other(b)]];
        let ([x0, x1], [z0, z1]) = window;
        let wanted = |[x, z]: [i64; 2]| (x0..x1).contains(&x) && (z0..z1).contains(&z);
        if !probes.into_iter().any(wanted) {
            return None;
        }
        let mut probes = probes.into_iter();
        let ([x, z], base, top, soil, water, wood, dry, closed, stand) = loop {
            let [x, z] = probes.next()?;
            let (a, b) = self.frame.column_coords(0, x, z);
            let (p, delta) = self.frame.column_point(face, a, b);
            if delta < self.tree_limit(p, delta) {
                return None;
            }
            let (wood, dry, stand) = self.wood(p, min(exists, GROVE_EDGE));
            if exists >= wood && wood <= GROVE_EDGE {
                return None;
            }
            let w = self.weights(p);
            let density = self
                .def
                .landforms
                .iter()
                .zip(w)
                .map(|(f, w)| f.skin.tree_density * w)
                .sum::<f64>();
            let closed = closure(wood, self.woodland(&w));
            let sheltered = closed >= 0.7;
            if ([x, z] != first && !sheltered) || exists >= stocking(wood, density, closed) {
                return None;
            }
            let water = self.water_level(face, a, b);
            let h = self.height(0, p);
            if h < f64::from(water.unwrap_or(0)) + SHORE_CLEARANCE {
                return None;
            }
            let around = |radius: f64| {
                [(-radius, 0.), (radius, 0.), (0., -radius), (0., radius)]
                    .map(|(i, j)| self.height(0, self.frame.column_point(face, a + i, b + j).0))
            };
            // Use the same stepped rows as the actual L0 cap. Raw heights
            // can put a tree on snow on the other side of a one-metre lip.
            let reference = self.frame.reference(face);
            let row = |y| crate::cube::surface::last_row_below(0, reference, y) + 1;
            let base = row(h);
            let top = (base - reference) as f64;
            let near = around(1.).map(|y| (row(y) - reference) as f64);
            let soil = self.layers(&w, 0, top, near, water);
            if soil.cap != PaletteRole::Grass {
                return None;
            }
            // A flat shelf lip can pass the trunk slope test. Keep the whole
            // crown's radius away from a drop on either side of the trunk.
            let radius = f64::from(TREE_MAX_RADIUS);
            if soil.slope > TREE_MAX_SLOPE
                || around(radius)
                    .into_iter()
                    .any(|y| (y - h).abs() > radius * TREE_MAX_SLOPE)
            {
                if sheltered {
                    continue;
                }
                return None;
            }
            if !wanted([x, z]) {
                return None;
            }
            if !self.def.spans.is_empty()
                && self
                    .spans(0, face, self.span(0, x), self.span(0, z))
                    .iter()
                    .any(|(lo, hi)| {
                        let r = self.frame.reference(face);
                        ((hi - r) as f64) > h && ((lo - r) as f64) < h + self.def.tree_lift()
                    })
            {
                return None;
            }
            break ([x, z], base, top, soil, water, wood, dry, closed, stand);
        };
        let size_draw = unit(draw());
        // Sheltered groves retain moisture, so more oak survives there.
        let (elevation, dryness) =
            stand_climate(forest_elevation(top, soil.snow_line), dry, closed, stand);
        let roll = unit(draw());
        let draws = [draw(), draw(), draw(), draw()];
        let age = unit(draw());
        // Keep the older, broad crowns above the younger birch stands.
        let veteran = age >= 0.94;
        let mut species = species(
            roll,
            elevation,
            if veteran {
                dry * (1. - closed)
            } else {
                dryness
            },
        );
        let mut size = clamp(0.2 + 0.45 * wood + 0.8 * (size_draw - 0.5), 0.05, 1.);
        if age < 0.12 {
            size *= 0.35;
        }
        // Never add another draw or another site to the original grid.
        // On temperate banks a small number of broadleaves flower.
        // Short saplings take the bush habit at the edge of the wood.
        let mut bush = false;
        if self.has_growth() {
            if species != Species::Spruce && age < 0.12 {
                bush = true;
            } else if species != Species::Spruce
                && !soil.autumn
                && water.is_some()
                && top < f64::from(water.unwrap_or(0)) + 35.
                && dry < 0.22
                && unit(draws[0]) < 0.09
            {
                species = Species::Cherry;
            } else if species != Species::Birch && !grown::large(seed, cell) {
                // The full-size class retains its 24 m grid. Recruit younger
                // trees into vacancies below it only inside a stand.
                if unit(draws[1]) >= closed {
                    return None;
                }
                size *= 0.63;
            }
        }
        Some(Site {
            base: [x, base, z],
            species,
            size,
            draws,
            veteran,
            bush,
            autumn: soil.autumn,
        })
    }

    fn candidates(
        &self,
        face: Face,
        window: ([i64; 2], [i64; 2]),
        cancel: &dyn Fn() -> bool,
    ) -> Result<Vec<Site>, Cancelled> {
        let mut result = Vec::new();
        if self.def.tree_lift() == 0. {
            return Ok(result);
        }
        let seed = hash_combine(hash_combine(self.seed, TREES), face.index() as u64);
        let grid = i64::from(TREE_GRID);
        let cells = |[a, b]: [i64; 2]| {
            let r = self.frame.half_edge_i();
            let o = self.frame.offset();
            floor_div(a.max(o - r), grid)..ceil_div(b.min(o + r), grid)
        };
        for z in cells(window.1) {
            for x in cells(window.0) {
                if cancel() {
                    return Err(Cancelled);
                }
                if let Some(tree) = self.tree_candidate(face, seed, [x, z], window) {
                    result.push(tree);
                }
            }
        }
        Ok(result)
    }

    /// Trunks in a half-open rectangle in body metres on a face. Bases are
    /// absolute lattice voxels, including the offset and signed face transform.
    #[must_use]
    pub fn trees_in(&self, face: Face, u: [i32; 2], v: [i32; 2]) -> Vec<TreeInfo> {
        let lattice = |x: i32| i64::from(x) + self.frame.offset();
        self.candidates(face, (u.map(lattice), v.map(lattice)), &|| false)
            .expect("an unconditional query cannot be cancelled")
            .into_iter()
            .map(|site| {
                if let Some(forest) = &self.def.forest {
                    return site.grow(forest, face, self.seed).info(face);
                }
                let tree = site.legacy();
                let mut info = tree.info();
                let base = CubeFrame::to_lattice(face, [tree.x, tree.base, tree.z]);
                info.base = IVec3::from_array(base.map(|k| k as i32));
                info
            })
            .collect()
    }

    /// Draw on the local chart before applying the face transform. The canopy
    /// closes to the ground over at most tree_lift metres, so a request for a
    /// single cell and one for the full column include exactly the same crowns.
    pub(super) fn raster_trees(
        &self,
        l: u8,
        face: Face,
        local: Region,
        ground: impl Fn(i64, i64) -> i64,
        mut put: impl FnMut(i64, i64, i64, BlockStateId),
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let sites = self.candidates(face, self.tree_window(l, &local), cancel)?;
        if sites.is_empty() {
            return Ok(());
        }
        if l == 0
            && let Some(forest) = &self.def.forest
        {
            for site in sites {
                if cancel() {
                    return Err(Cancelled);
                }
                site.grow(forest, face, self.seed)
                    .logs(face, self.palette(face), |p, id| {
                        if local.contains(p) {
                            put(p[0], p[1], p[2], id);
                        }
                    });
            }
            return Ok(());
        }
        let closes = l > TREE_RASTER_MAX_LEVEL;
        let mut reach = local;
        let rows = (self.def.tree_lift() as i64 >> l) + 1;
        if closes {
            reach.max[1] += rows;
        }
        let mut cells = vec![BlockStateId::AIR; reach.volume()];
        let mut canvas = Canvas {
            level: l,
            region: reach,
            out: &mut cells,
        };
        let writable = |x, y, z| {
            let base = ground(x, z);
            y >= base && (!closes || y < base + rows)
        };
        if let Some(forest) = &self.def.forest {
            let pal = self.palette(face);
            if !closes {
                for site in &sites {
                    site.grow(forest, face, self.seed).logs(face, pal, |p, id| {
                        let [x, y, z] = p.map(|a| a >> l);
                        if reach.contains([x, y, z]) && writable(x, y, z) {
                            canvas.out[reach.index(x, y, z)] = id;
                        }
                    });
                }
            }
            for site in &sites {
                if cancel() {
                    return Err(Cancelled);
                }
                site.grow(forest, face, self.seed)
                    .crowns(face, pal, &mut canvas, &writable);
            }
        } else {
            let trees: Vec<_> = sites
                .iter()
                .map(Site::legacy)
                .filter(|t| TreePlacer::reaches(t, l, CUBE_TREES, &reach))
                .collect();
            for part in CUBE_TREES.drawing_order(l) {
                for tree in &trees {
                    tree.draw(&mut canvas, CUBE_TREES, part, self.palette(face), writable);
                }
            }
        }
        if closes {
            close_canopy_columns(&mut canvas, ground);
        }
        for y in local.min[1]..local.max[1] {
            if cancel() {
                return Err(Cancelled);
            }
            for z in local.min[2]..local.max[2] {
                for x in local.min[0]..local.max[0] {
                    let state = cells[reach.index(x, y, z)];
                    if !state.is_air() {
                        put(x, y, z, state);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        LandDef, Landform, Shelf, Skin,
        trials::{HOME, build},
    };
    use super::*;
    use cp_core::{coords::LodKey, math::IAabb};
    use cp_voxel::{BaseSource, NodeClass, region_volume};

    pub(super) fn woods(density: f64) -> LandSource {
        let mut d = LandDef::default();
        d.macro_form.datum = 65.;
        d.macro_form.shelf = Some(Shelf {
            from: 0.,
            to: 400.,
            rise: 80.,
        });
        d.landforms = vec![Landform {
            skin: Skin {
                top: PaletteRole::Grass,
                tree_density: density,
                ..Default::default()
            },
            ..Default::default()
        }];
        build(14159, HOME, d)
    }

    #[test]
    fn trees_keep_clear_of_walls_and_are_rooted_on_both_face_signs() {
        assert!(
            woods(0.)
                .trees_in(Face::PosZ, [-400, 400], [-400, 400])
                .is_empty()
        );
        let src = woods(1.);
        for face in [Face::PosZ, Face::NegZ] {
            let trees = src.trees_in(face, [-400, 400], [-400, 400]);
            assert!(trees.len() > 64);
            for t in trees.iter().take(128) {
                let v = t.base.y - HOME.grid_offset;
                assert!(!(-6..6).contains(&v));
                let base = if face.is_negative() {
                    -t.base.z - 1 + HOME.grid_offset
                } else {
                    t.base.z - HOME.grid_offset
                };
                assert_eq!(base, 20480 + if (0..400).contains(&v) { 145 } else { 65 });
                let mut one = [BlockStateId::AIR];
                src.fill(
                    0,
                    IAabb::from_min_size(t.base, IVec3::ONE),
                    &mut one,
                    &|| false,
                )
                .unwrap();
                let pal = src.palette(face);
                assert!([pal.log, pal.log_birch, pal.log_spruce].contains(&one[0]));
            }
        }
    }

    #[test]
    fn spruce_belt_tracks_the_local_snow_line_at_both_scales() {
        let mut d = woods(1.).definition().clone();
        d.landforms[0].skin.snow_m = 180;
        let src = build(14159, HOME, d);
        let face = Face::PosZ;
        // The shelf lies at 145 m, far below the old fixed spruce limit.
        let trees = src.trees_in(face, [-400, 400], [16, 384]);
        assert!(trees.len() > 64);
        assert!(
            trees
                .iter()
                .all(|t| t.kind == FeatureKind::Tree(Species::Spruce))
        );
        let mut crowns = 0;
        let o = HOME.grid_offset >> 4;
        for x in -24..24 {
            for z in 1..24 {
                if let (_, Some((_, id))) = src.tree_voxel_far(4, x + o, z + o, 145, [145; 4]) {
                    assert_eq!(id, src.palette(face).leaves_spruce);
                    crowns += 1;
                }
            }
        }
        assert!(crowns > 16);
    }

    #[test]
    fn a_fractional_crest_rounding_to_the_snow_line_is_bare() {
        let mut d = woods(1.).definition().clone();
        d.macro_form.datum = 64.9;
        d.landforms[0].skin.snow_m = 145;
        let src = build(14159, HOME, d);
        let face = Face::PosZ;
        assert_eq!(src.column(face, 0, 100).unwrap().surface, PaletteRole::Snow);
        assert!(src.trees_in(face, [-400, 400], [16, 384]).is_empty());
        assert!(!src.trees_in(face, [-400, 400], [-384, -16]).is_empty());
    }

    #[test]
    fn dense_woods_keep_clearings() {
        let src = woods(1.);
        let mut open = 0;
        let mut dense = 0;
        let mut sum = 0.;
        for x in -64..64 {
            for z in -64..64 {
                let p = DVec3::new(f64::from(16 * x), f64::from(16 * z), 20480.);
                let w = src.wood(p, 0.).0;
                open += usize::from(w == 0.);
                dense += usize::from(w > 0.75);
                sum += w;
            }
        }
        let n = 128 * 128;
        assert!(open > n / 20 && dense > n / 5, "open {open}, dense {dense}");
        assert!(sum > 0.4 * n as f64, "mean density {}", sum / n as f64);
    }

    #[test]
    fn eight_metre_cells_use_the_same_crown_as_the_far_query() {
        let src = woods(1.).render_cover();
        let o = HOME.grid_offset >> 3;
        let face = Face::PosZ;
        let start = IVec3::new(o - 16, o + 2, ((HOME.grid_offset + 20480 + 145) >> 3) - 2);
        let region = IAabb::from_min_size(start, IVec3::new(32, 32, 6));
        let mut cells = vec![BlockStateId::AIR; region_volume(region)];
        src.fill(3, region, &mut cells, &|| false).unwrap();
        let mut count = 0;
        for i in 0..1024 {
            let x = start.x + i % 32;
            let y = start.y + i / 32;
            let top = src.ground(3, face, i64::from(x), i64::from(y));
            let h = src.altitude(3, face, top) as i32;
            if let Some((height, leaves)) = src.tree_voxel_far(3, x, y, h, [h; 4]).1 {
                let z = top as i32 + (height - h) / 8 - 1;
                let k = cp_voxel::region_index(region, IVec3::new(x, y, z));
                assert_eq!(cells[k], leaves);
                count += 1;
            }
        }
        assert!(count > 16);
    }

    #[test]
    fn canopy_is_independent_of_region_and_class_includes_it() {
        let src = woods(1.).render_cover();
        let trees = src.trees_in(Face::PosZ, [-400, 400], [-400, 400]);
        let mut near = 0;
        let mut far = 0;
        for l in 0..=4 {
            let b = trees[0].base >> l;
            let region = IAabb::from_min_size(b - IVec3::splat(8), IVec3::new(16, 16, 28));
            let mut cells = vec![BlockStateId::AIR; region_volume(region)];
            src.fill(l, region, &mut cells, &|| false).unwrap();
            for (i, &state) in cells.iter().enumerate() {
                let pal = src.palette(Face::PosZ);
                if ![pal.leaves, pal.leaves_birch, pal.leaves_spruce].contains(&state) {
                    continue;
                }
                if l < 4 {
                    near += 1
                } else {
                    far += 1
                }
                if i % 7 != 0 {
                    continue;
                }
                let i = i as i32;
                let p = region.min + IVec3::new(i % 16, i / (16 * 28), i / 16 % 28);
                let mut one = [BlockStateId::AIR];
                src.fill(l, IAabb::from_min_size(p, IVec3::ONE), &mut one, &|| false)
                    .unwrap();
                assert_eq!(one[0], state, "L{l}, {p:?}");
                let k = LodKey {
                    level: l,
                    pos: p >> 5,
                };
                assert_eq!(src.classify(k), NodeClass::Mixed);
                assert!(!src.subtree_empty(k));
            }
        }
        assert!(near > 0 && far > 0);
    }
}
