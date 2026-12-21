//! Surface decisions shared by the read-only L0 column, filling and tree placement.
//! Heights here are the actual stepped voxel surface. No neighbour's LOD is an input.

use super::{
    LandDef, LandSource, Rim,
    forms::Interval,
    trees::{LAST_TREE_LEVEL, grown},
    water::{FluidKind, Reach, Role, WaterSite},
};
use crate::{
    PaletteRole::{self, *},
    TREE_CANOPY_MAX_LEVEL, TREE_MAX_RADIUS, TerrainPalette,
    config_hash::ConfigHasher,
    cube::{
        field::slope,
        shape::CubeFrame,
        surface::{GRAVEL_DEPTH, ROCK_SLOPE, SNOW_SLOPE, last_row_below},
        trees::TREE_TOP,
    },
    palette::is_opaque,
    region::{Region, cell_size},
};
use cp_core::{
    block::BlockFlags,
    det::{max, min},
    face::Face,
    ids::BlockStateId,
};
use cp_voxel::Cancelled;
use std::cell::OnceCell;

/// Palette keys on one landform. Grass doubles as the moss/ground-cover slot.
/// Grass has green sides. Snow occupies one cap block over bare rock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Skin {
    /// Dry cap. Only a ground role may be used.
    pub top: PaletteRole,
    /// Stone, slate or limestone, exposed on steep ground and under the soil.
    pub rock: PaletteRole,
    /// Thickness below a grass or beach cap, 0 to 16 m.
    pub soil_m: u8,
    /// Snow line on level ground, −4096 to +4096 m.
    pub snow_m: i32,
    /// Chance of a tree in an 8 × 8 m cell in the densest woods, 0 to 1.
    pub tree_density: f64,
}

impl Default for Skin {
    fn default() -> Self {
        Self {
            top: Stone,
            rock: Stone,
            soil_m: 0,
            snow_m: 4096,
            tree_density: 0.,
        }
    }
}

impl Skin {
    pub(super) fn valid(&self) -> bool {
        matches!(
            self.top,
            Grass | Stone | Gravel | Sand | Snow | Slate | Clay | Limestone
        ) && matches!(self.rock, Stone | Slate | Limestone)
            && self.soil_m <= 16
            && (-4096..=4096).contains(&self.snow_m)
            && (0.0..=1.0).contains(&self.tree_density)
    }
    pub(super) fn hash_into(&self, h: &mut ConfigHasher) {
        h.str(self.top.name())
            .str(self.rock.name())
            .u32(u32::from(self.soil_m))
            .i32(self.snow_m)
            .f64(self.tree_density);
    }
}

/// A still inland water surface. Face bounds are half-open in body metres.
/// This is a solved level on existing ground. Routing and bank construction
/// belong to the site plan.
#[derive(Clone, Copy, Debug)]
pub struct Pool {
    pub face: Face,
    pub u: [i32; 2],
    pub v: [i32; 2],
    /// Metres above the reference face, 1..=4096.
    pub level_m: i32,
}
impl Pool {
    pub(super) fn valid(&self, r: f64) -> bool {
        (1..=4096).contains(&self.level_m)
            && [self.u, self.v]
                .into_iter()
                .all(|[a, b]| a < b && f64::from(a) >= 16. - r && f64::from(b) <= r - 16.)
    }
    pub(super) fn hash_into(&self, h: &mut ConfigHasher) {
        h.u32(self.face.index() as u32)
            .i32(self.u[0])
            .i32(self.u[1])
            .i32(self.v[0])
            .i32(self.v[1])
            .i32(self.level_m);
    }
    fn meets(&self, face: Face, u: Interval, v: Interval) -> bool {
        let overlaps = |[a, b]: [i32; 2], p: Interval| f64::from(a) < p.1 && f64::from(b) > p.0;
        self.face == face && overlaps(self.u, u) && overlaps(self.v, v)
    }
}

/// One connected wet interval. A column's three solid spans may cut it into four.
/// Still outlets have neither downstream branches nor a flow direction.
#[derive(Clone, Copy, Debug)]
pub struct ColumnWater {
    /// True for ocean water, whose drawn surface follows the sea joint.
    pub sea: bool,
    pub reach: Reach<'static>,
    /// Bed elevation in 1/256 m.
    pub bed_256: i32,
    pub direction: [i32; 2],
}
impl ColumnWater {
    /// The routing and local refinement API consumes this borrowed site.
    #[must_use]
    pub fn site(&self) -> WaterSite<'_> {
        WaterSite {
            reach: &self.reach,
            bed_256: self.bed_256,
            direction: self.direction,
        }
    }
}

/// L0 ground and disconnected heights in body metres above the reference face.
/// Weights are in landform file order and padded with zeros. Solid spans are
/// bottom first, water sites top first. Empty slots follow occupied slots.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    /// First open ground row in metres, before adding spans or trees.
    pub top_m: i32,
    pub weights: [f64; 16],
    /// Central difference of the four adjacent ground heights in m/m.
    pub slope: f64,
    pub surface: PaletteRole,
    pub rock: PaletteRole,
    pub spans: [Option<[i32; 2]>; 3],
    pub water: [Option<ColumnWater>; 4],
}

impl LandDef {
    fn has_surface(&self) -> bool {
        !self.pools.is_empty() || self.landforms.iter().any(|f| f.skin != Skin::default())
    }
    pub(super) fn tree_lift(&self) -> f64 {
        if self.landforms.iter().any(|f| f.skin.tree_density > 0.) {
            if self.forest.is_some() {
                grown::TOP
            } else {
                TREE_TOP
            }
        } else {
            0.
        }
    }
    // Round to the nearest number of canopy rows, rounding half rows down.
    pub(super) fn canopy_rows(&self, l: u8, rise: f64) -> i64 {
        if self.forest.is_some() {
            // The widest pitches always tint the top cell. Rounding
            // even a 34 m stand up to 64 m would exceed the tree hull.
            (min(rise, 32.) / cell_size(l) - 0.5).ceil() as i64
        } else {
            i64::from(rise > 0.5 * cell_size(l))
        }
    }

    pub(super) fn max_canopy_rows(&self, l: u8) -> i64 {
        let height = self
            .forest
            .as_ref()
            .map_or(crate::cube::trees::FAR_CANOPY_RISE, |f| f.far_lift());
        self.canopy_rows(l, height)
    }

    pub(super) fn tree_margin(&self) -> f64 {
        if self.tree_lift() > 0. {
            if self.forest.is_some() {
                f64::from(grown::MAX_RADIUS + (1 << LAST_TREE_LEVEL))
            } else {
                f64::from(TREE_MAX_RADIUS + (1 << TREE_CANOPY_MAX_LEVEL) + 1)
            }
        } else {
            0.
        }
    }
    pub(super) fn opaque_margin(&self, l: u8) -> f64 {
        // Far leaves can replace the highest solid cell even if a crown is sub-cell.
        if l > LAST_TREE_LEVEL && self.tree_lift() > 0. {
            cell_size(l)
        } else {
            0.
        }
    }
    pub(super) fn surface_high(&self, ground: f64) -> f64 {
        self.pools.iter().fold(ground + self.tree_lift(), |h, p| {
            max(h, f64::from(p.level_m))
        })
    }
    pub(super) fn surface_opaque(&self, flags: &[BlockFlags], p: &TerrainPalette) -> bool {
        let solid = |role| is_opaque(flags, p.state(role));
        solid(Stone)
            && (self.forest.is_none()
                || [p.log, p.log_birch, p.log_spruce, p.log_cherry]
                    .into_iter()
                    .all(|id| is_opaque(flags, id)))
            && (!self.has_surface()
                || ([Dirt, Snow, Sand, Gravel].into_iter().all(solid)
                    && self
                        .landforms
                        .iter()
                        .all(|f| solid(f.skin.top) && solid(f.skin.rock))))
    }
    pub(super) fn pool_meets(&self, face: Face, u: Interval, v: Interval, low: f64) -> bool {
        self.pools
            .iter()
            .any(|p| f64::from(p.level_m) > low && p.meets(face, u, v))
    }
    fn pool_level(&self, face: Face, a: f64, b: f64) -> Option<i32> {
        self.pools
            .iter()
            .filter(|p| {
                p.face == face
                    && (f64::from(p.u[0])..f64::from(p.u[1])).contains(&a)
                    && (f64::from(p.v[0])..f64::from(p.v[1])).contains(&b)
            })
            .map(|p| p.level_m)
            .max()
    }
}

/// The cap occupies one row. On a two-metre grassy step the exposed first
/// metre of soil also carries turf. Buried soil keeps its usual depth.
#[derive(Clone, Copy)]
pub(super) struct Layers {
    pub cap: PaletteRole,
    pub rock: PaletteRole,
    pub soil: PaletteRole,
    pub soil_m: u8,
    pub grass_lip: bool,
    pub snow_line: f64,
    pub density: f64,
    pub woodland: f64,
    pub autumn: bool,
    pub slope: f64,
}

impl LandSource {
    /// Read a one-metre column at the given face coordinates in body metres.
    /// Returns None outside the face. The plain and the covered view agree here.
    #[must_use]
    pub fn column(&self, face: Face, u: i32, v: i32) -> Option<Column> {
        let r = self.frame.half_edge_i();
        if ![u, v].iter().all(|&x| (-r..r).contains(&i64::from(x))) {
            return None;
        }
        let [x, z] = [u, v].map(|x| i64::from(x) + self.frame.offset());
        let (a, b) = self.frame.column_coords(0, x, z);
        let point = self.frame.column_point(face, a, b).0;
        let weights = self.weights(point);
        let water = self.water_level(face, a, b);
        let reference = self.frame.reference(face);
        let row = |i, j| self.surface_row(0, face, i, j, self.ground(0, face, i, j)) - reference;
        let top_m = row(x, z) as i32;
        let neighbors =
            [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)].map(|(i, j)| row(i, j) as f64);
        let layers = self.layers(&weights, 0, f64::from(top_m), neighbors, water);
        let mut col = Column {
            top_m,
            weights,
            slope: layers.slope,
            surface: layers.cap,
            rock: layers.rock,
            spans: [None; 3],
            water: [None; 4],
        };
        let spans = self.spans(0, face, self.span(0, x), self.span(0, z));
        for (slot, (bottom, top)) in col.spans.iter_mut().zip(spans.iter()) {
            *slot = Some([(bottom - reference) as i32, (top - reference) as i32]);
        }
        if spans.contains(reference + i64::from(top_m)) {
            col.surface = col.rock;
        }
        if let Some(level) = water {
            let mut bed = top_m;
            let mut count = 0;
            for [lo, hi] in col.spans.into_iter().flatten().chain([[level, level]]) {
                let ceiling = lo.min(level);
                if ceiling > bed {
                    col.water[count] = Some(ColumnWater {
                        sea: level == 0,
                        reach: Reach {
                            level_m: ceiling,
                            kind: FluidKind::Water,
                            role: Role::Lake { last_level: 5 },
                            flow: 0,
                            outlet: true,
                            next: &[],
                            edge_port: None,
                        },
                        bed_256: bed * 256,
                        direction: [0; 2],
                    });
                    count += 1;
                }
                bed = bed.max(hi);
                if bed >= level {
                    break;
                }
            }
            col.water[..count].reverse();
        }
        Some(col)
    }
    /// Local water datum in metres above the reference face at body
    /// coordinates (a, b). Includes the shore even where ground covers the
    /// water. Dry faces outside pools return None. Use [Self::column] for
    /// the intervals which actually hold water between solid spans.
    #[must_use]
    pub fn water_level(&self, face: Face, a: f64, b: f64) -> Option<i32> {
        self.def
            .pool_level(face, a, b)
            .or_else(|| (self.def.rim == Rim::Sea).then_some(0))
    }
    // At 64 m and above the material uses two one-cell secants, pairing odd
    // indices with their even successors. The pairs are fixed in the lattice
    // (including negative coordinates), so padded chunks hold all endpoints.
    // A secant that would cross the rim ends at its last interior column.
    fn neighbors(&self, l: u8, x: i64, z: i64, h: f64, at: impl Fn(i64, i64) -> f64) -> [f64; 4] {
        if l < 6 {
            return [at(x - 1, z), at(x + 1, z), at(x, z - 1), at(x, z + 1)];
        }
        let other = |i: i64| ((i + 1) ^ 1) - 1;
        let inside = |i| self.frame.body(l, i).abs() < self.frame.half_edge();
        let u = other(x);
        let v = other(z);
        // Keep the sign of each secant on both ends of a pair. Reversing
        // the aspect on even columns would give a chequered snow line.
        let a = if inside(u) { at(u, z) } else { h };
        let b = if inside(v) { at(x, v) } else { h };
        let [left, right] = if u < x { [a, h] } else { [h, a] };
        let [back, front] = if v < z { [b, h] } else { [h, b] };
        [left, right, back, front]
    }

    // At 64 m and above the conservative mesh can be hundreds of
    // metres above a valley. Its elevation certifies visibility only.
    // Classify the material at the actual ground, with the same secant
    // baseline as the drawing level to avoid single-voxel slope noise.
    fn skin_profile(
        &self,
        l: u8,
        face: Face,
        [x, z]: [i64; 2],
        drawn: f64,
        cache: Option<&Surface<'_>>,
        at: impl Fn(i64, i64) -> f64,
    ) -> (f64, [f64; 4]) {
        if l < 6 || self.def.noise.sea_depth_m == 0. {
            return (drawn, self.neighbors(l, x, z, drawn, at));
        }
        let sample = |i, j| {
            let evaluate = || {
                let (a, b) = self.frame.column_coords(l, i, j);
                self.height(0, self.frame.column_point(face, a, b).0)
            };
            // A 2 by 2 secant tile requests each fine height three times.
            // Reuse it only inside this chart fill. Cropped neighbours
            // fall back to precisely the same point evaluation.
            if let Some(c) = cache
                && c.local.contains([i, c.local.min[1], j])
            {
                *c.fine[c.index(i, j)].get_or_init(evaluate)
            } else {
                evaluate()
            }
        };
        let h = sample(x, z);
        (h, self.neighbors(l, x, z, h, sample))
    }

    pub(super) fn layers(
        &self,
        w: &[f64; 16],
        l: u8,
        h: f64,
        neighbors: [f64; 4],
        water: Option<i32>,
    ) -> Layers {
        let mut skin = Skin::default();
        let mut best = 0.;
        let mut snow = 0.;
        let mut density = 0.;
        let mut autumn = false;
        for (f, &v) in self.def.landforms.iter().zip(w) {
            if v > best {
                best = v;
                skin = f.skin;
                autumn = self
                    .def
                    .forest
                    .as_ref()
                    .is_some_and(|forest| forest.autumn(&f.key));
            }
            density += v * f.skin.tree_density;
            snow += v * f64::from(f.skin.snow_m);
        }
        let size = cell_size(l);
        // A far secant has one cell of run, half a central difference.
        let run = if l >= 6 { size * 0.5 } else { size };
        let gradient = slope(neighbors, run);
        // Use the face's +v direction as local north. Snow lasts lower
        // on north-facing slopes. The tree line keeps the old allowance
        // for steep shoulders, which only the forest reads.
        let south = (neighbors[3] - neighbors[2]) / (2. * run);
        let snow_line = snow + 36. * gradient + 72. * south;
        // Above the snow line every open top holds snow: treads, brinks
        // and the feet of risers alike, and rock shows on the risers below
        // each cap. A threshold that rises with the one-metre gradient or
        // aspect follows the stair pattern of the voxel slope and scatters
        // green or bare cells over a snowfield in a regular grid. So the
        // shade of a north-facing slope only lowers the line, by at most
        // the drop of a 45 degree slope. Rock stays bare on steep faces,
        // where a cell has a wall both above and below it, and on a sharp
        // crest, two cells above both sides of one axis. The far secant
        // levels draw a whole flank per cell and keep the slope rule, whose
        // root means the body's measured albedo is pinned to.
        let near = l < 6;
        let line = snow + 72. * max(-1., min(0., south));
        let far_snowy =
            !near && gradient <= 1.75 && h >= snow_line + 68. * max(0., gradient - SNOW_SLOPE);
        let wet = water.is_some_and(|w| h <= f64::from(w) + 2.);
        let up = neighbors.iter().copied().fold(h, max) - h;
        let down = h - neighbors.into_iter().fold(h, min);
        let sharp = |a: f64, b: f64| h - max(a, b) >= 2. * size;
        let crest = sharp(neighbors[0], neighbors[1]) || sharp(neighbors[2], neighbors[3]);
        let rock = skin.rock;
        let turf =
            l == 0 && skin.top == Grass && ((up <= 2. && down <= 2.) || (up == 0. && down == 3.));
        // Fallen stone also settles in the small pockets between two
        // rising sides at the base. Leave ordinary grass steps alone.
        let pocket =
            l == 0 && up == 2. && down == 0. && neighbors.iter().filter(|&&y| y > h).count() >= 2;
        let face = up >= 2. * size && down >= 2. * size;
        let cap = if !self.def.has_surface() {
            Stone
        } else if near && h >= line && !wet {
            if crest || face { rock } else { Snow }
        } else if pocket || (up >= 3. * size && up > down) {
            Gravel
        } else if !turf && (down >= 2. * size || (gradient > ROCK_SLOPE && !far_snowy)) {
            rock
        } else if let Some(w) = water
            && wet
        {
            if h < f64::from(w) - GRAVEL_DEPTH {
                Gravel
            } else {
                Sand
            }
        } else if far_snowy {
            Snow
        } else {
            skin.top
        };
        let soil = match cap {
            Grass => Dirt,
            Sand => Sand,
            _ => rock,
        };
        Layers {
            cap,
            rock,
            soil,
            soil_m: skin.soil_m,
            grass_lip: cap == Grass && l == 0 && down >= 2.,
            snow_line,
            density,
            woodland: self.woodland(w),
            autumn,
            slope: gradient,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Record {
    from: i64,
    top: i64,
    present: bool,
}

// Fill a half-open chart column in storage order, with a contiguous
// write on either X face. No face conversion in the strided inner loop.
#[inline]
pub(super) fn write_run(
    region: Region,
    face: Face,
    out: &mut [BlockStateId],
    [x, z]: [i64; 2],
    [begin, end]: [i64; 2],
    state: BlockStateId,
) {
    if begin >= end {
        return;
    }
    let y = if face.is_negative() { end - 1 } else { begin };
    let [i, j, k] = CubeFrame::to_lattice(face, [x, y, z]);
    let first = region.index(i, j, k);
    let n = (end - begin) as usize;
    let stride = [1, region.extent(0) * region.extent(2), region.extent(0)][face.axis()];
    if stride == 1 {
        out[first..first + n].fill(state);
    } else {
        for t in 0..n {
            out[first + t * stride] = state;
        }
    }
}

/// One chart's already computed terrain. The drawing pass reads only heights
/// and re-evaluates the missing one-column halo, never a neighbour's material.
pub(super) struct Surface<'a> {
    src: &'a LandSource,
    level: u8,
    face: Face,
    local: Region,
    support: Option<super::cover::support::Window>,
    rows: Vec<Record>,
    fine: Vec<OnceCell<f64>>,
}
impl<'a> Surface<'a> {
    pub fn new(src: &'a LandSource, level: u8, face: Face, local: Region) -> Self {
        let rows = if src.def.has_surface() {
            vec![Record::default(); local.extent(0) * local.extent(2)]
        } else {
            Vec::new()
        };
        let fine = if level >= 6 && src.def.noise.sea_depth_m != 0. {
            vec![OnceCell::new(); rows.len()]
        } else {
            Vec::new()
        };
        Self {
            src,
            level,
            face,
            local,
            support: src
                .support
                .as_ref()
                .filter(|_| src.covers(level))
                .and_then(|grid| grid.window(level, face, local)),
            rows,
            fine,
        }
    }
    fn index(&self, x: i64, z: i64) -> usize {
        (x - self.local.min[0]) as usize + (z - self.local.min[2]) as usize * self.local.extent(0)
    }
    pub fn record(&mut self, x: i64, z: i64, from: i64, top: i64) -> bool {
        if !self.rows.is_empty() {
            let index = self.index(x, z);
            self.rows[index] = Record {
                from,
                top,
                present: true,
            };
        }
        !self.rows.is_empty()
    }
    fn at(&self, x: i64, z: i64) -> Record {
        self.rows[self.index(x, z)]
    }
    pub fn support_row(&self, x: i64, z: i64, sample: impl FnOnce() -> i64) -> i64 {
        match &self.support {
            Some(grid) => grid.at(x, z, sample),
            None => sample(),
        }
    }
    fn height(&self, x: i64, z: i64) -> f64 {
        let l = self.level;
        let f = self.face;
        if self.local.contains([x, self.local.min[1], z]) {
            let row = self.at(x, z);
            if row.present {
                return self.src.altitude(l, f, row.top);
            }
        }
        let row = self.support_row(x, z, || self.src.ground(l, f, x, z));
        let top = self.src.surface_row(l, f, x, z, row);
        self.src.altitude(l, f, top)
    }
    fn profile(
        &self,
        x: i64,
        z: i64,
        top: i64,
    ) -> (Layers, Option<i32>, Option<(i64, BlockStateId)>) {
        let s = self.src;
        let f = self.face;
        let l = self.level;
        let (a, b) = s.frame.column_coords(l, x, z);
        let (p, delta) = s.frame.column_point(f, a, b);
        let drawn = s.altitude(l, f, top);
        let (h, neighbors) =
            s.skin_profile(l, f, [x, z], drawn, Some(self), |i, j| self.height(i, j));
        let water = s.water_level(f, a, b);
        let layers = s.layers(&s.weights(p), l, h, neighbors, water);
        let canopy = if l > LAST_TREE_LEVEL && l <= s.cube().root_level() && drawn > 0. {
            s.far_crown(f, p, delta, h, layers, water)
                .map(|(rise, state)| {
                    let extra = s.def.canopy_rows(l, rise);
                    (top + extra, state)
                })
        } else {
            None
        };
        (layers, water, canopy)
    }
    pub fn draw(
        self,
        region: Region,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let s = self.src;
        let l = self.level;
        let f = self.face;
        let [x0, _, z0] = self.local.min;
        let [x1, end, z1] = self.local.max;
        let p = s.palette(f);
        let canopy_rows = if l > LAST_TREE_LEVEL {
            s.def.max_canopy_rows(l)
        } else {
            0
        };
        let index = |x, y, z| {
            let [i, j, k] = CubeFrame::to_lattice(f, [x, y, z]);
            region.index(i, j, k)
        };
        for z in z0..z1 {
            if cancel() {
                return Err(Cancelled);
            }
            for x in x0..x1 {
                let Record { top, from, present } = self.at(x, z);
                if !present || (top + canopy_rows <= from && s.def.pools.is_empty()) {
                    continue;
                }
                let (layers, water, crown) = self.profile(x, z, top);
                let rock = p.state(layers.rock);
                let bottom = top - 1 - (i64::from(layers.soil_m) >> l);
                write_run(region, f, out, [x, z], [from, bottom.min(end)], rock);
                for y in from.max(bottom)..(top - 1).min(end) {
                    out[index(x, y, z)] = p.state(layers.soil);
                }
                let spans =
                    (!s.def.spans.is_empty()).then(|| s.spans(l, f, s.span(l, x), s.span(l, z)));
                let exposed = spans.as_ref().is_none_or(|b| !b.contains(top));
                if exposed && layers.grass_lip && (from..end).contains(&(top - 2)) {
                    out[index(x, top - 2, z)] = p.grass;
                }
                if from < top && top <= end {
                    out[index(x, top - 1, z)] = if exposed { p.state(layers.cap) } else { rock };
                }
                if let Some(level) = water
                    && level > 0
                    && l <= 5
                {
                    let last = last_row_below(l, s.frame.reference(f), f64::from(level));
                    for y in from.max(top)..(last + 1).min(end) {
                        let slot = &mut out[index(x, y, z)];
                        if slot.is_air() {
                            *slot = p.water;
                        }
                    }
                }
                if let Some((crown, leaves)) = crown
                    && exposed
                {
                    // Fill from ground, including when a vertical crop only
                    // sees the underside of a multi-row canopy.
                    for y in top.min(crown - 1).max(from)..crown.min(end) {
                        if spans.as_ref().is_none_or(|b| !b.contains(y)) {
                            out[index(x, y, z)] = leaves;
                        }
                    }
                }
            }
        }
        if l <= LAST_TREE_LEVEL && s.def.tree_lift() > 0. {
            s.raster_trees(
                l,
                f,
                self.local,
                |x, z| self.at(x, z).top,
                |x, y, z, state| {
                    let record = self.at(x, z);
                    if !record.present || y < record.from {
                        return;
                    }
                    let here = &mut out[index(x, y, z)];
                    // Only grown L0 wood can occupy buried root cells.
                    if here.is_air() || (l == 0 && s.has_growth() && y < record.top) {
                        *here = state;
                    }
                },
                cancel,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
impl LandSource {
    /// Far cap of one +Z column with four adjacent elevations supplied by
    /// the precomputed tile cache. Neighbours are ordered −u, +u, −v, +v.
    pub(super) fn tree_voxel_far(
        &self,
        l: u8,
        u: i32,
        v: i32,
        top: i32,
        neighbors: [i32; 4],
    ) -> (Layers, Option<(i32, BlockStateId)>) {
        let f = Face::PosZ;
        let (a, b) = self.frame.column_coords(l, i64::from(u), i64::from(v));
        let (p, delta) = self.frame.column_point(f, a, b);
        let h = f64::from(top);
        let water = self.water_level(f, a, b);
        let (x, z) = (i64::from(u), i64::from(v));
        let (h, adjacent) = self.skin_profile(l, f, [x, z], h, None, |i, j| {
            let k = if i < x {
                0
            } else if i > x {
                1
            } else if j < z {
                2
            } else {
                3
            };
            f64::from(neighbors[k])
        });
        let layers = self.layers(&self.weights(p), l, h, adjacent, water);
        let canopy = (top > 0)
            .then(|| self.far_crown(f, p, delta, h, layers, water))
            .flatten()
            .map(|(rise, state)| {
                let extra = self.def.canopy_rows(l, rise) as i32;
                (top + (extra << l), state)
            });
        (layers, canopy)
    }

    /// The perspective plates consume the same tree voxels as the generator.
    /// The arguments and output heights are in body metres above the +Z face.
    pub(super) fn tree_voxels(
        &self,
        l: u8,
        u: i32,
        v: i32,
        n: i32,
        tops: &[i32],
        mut emit: impl FnMut(usize, i32, BlockStateId),
    ) {
        if self.def.tree_lift() == 0. {
            return;
        }
        let (x0, z0) = (i64::from(u), i64::from(v));
        let n = i64::from(n);
        let to_row = |h: i32| self.row(l, Face::PosZ, f64::from(h), true);
        let mut low = i64::MAX;
        let mut high = i64::MIN;
        let rows = tops
            .iter()
            .map(|&h| {
                let row = to_row(h);
                low = low.min(row);
                high = high.max(row);
                row
            })
            .collect::<Vec<_>>();
        let local = Region::new(
            [x0, low, z0],
            [
                x0 + n,
                high + (self.def.tree_lift() as i64 >> l) + 2,
                z0 + n,
            ],
        );
        let idx = |x: i64, z: i64| ((z - z0) * n + (x - x0)) as usize;
        let top = |row| self.altitude(l, Face::PosZ, row) as i32;
        assert!(l <= LAST_TREE_LEVEL);
        self.raster_trees(
            l,
            Face::PosZ,
            local,
            |x, z| rows[idx(x, z)],
            |x, y, z, state| emit(idx(x, z), top(y + 1), state),
            &|| false,
        )
        .expect("an unconditional query cannot be cancelled");
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BoxSpan, Landform, Shelf, trials::HOME};
    use super::*;
    use crate::{ROLE_COUNT, palette::numbered_palette};
    use cp_core::{
        coords::LodKey,
        math::{IAabb, IVec3},
    };
    use cp_voxel::{BaseSource, NodeClass};

    fn flat(h: f64) -> LandDef {
        let mut d = LandDef::default();
        d.macro_form.datum = h;
        d.rim = Rim::Sea;
        d.landforms = vec![Landform {
            skin: Skin {
                top: Grass,
                soil_m: 2,
                snow_m: 100,
                rock: Slate,
                tree_density: 0.,
            },
            ..Default::default()
        }];
        d
    }
    fn world(d: LandDef) -> LandSource {
        let mut flags = [BlockFlags::OPAQUE; ROLE_COUNT + 1];
        flags[numbered_palette().grass.index()] = BlockFlags::CUTOUT;
        LandSource::new(1, HOME, d, numbered_palette(), &flags).unwrap()
    }

    #[test]
    fn shallow_steps_keep_grass_and_recessed_feet_collect_gravel() {
        let src = world(flat(20.));
        let mut weights = [0.; 16];
        weights[0] = 1.;
        let cap = |n| src.layers(&weights, 0, 20., n, None).cap;
        assert_eq!(cap([20., 21., 21., 20.]), Grass);
        assert_eq!(cap([20., 22., 20., 20.]), Grass);
        assert_eq!(cap([20., 22., 21., 20.]), Gravel);
        assert_eq!(cap([19., 22., 21., 20.]), Grass);
    }

    #[test]
    fn wear_varies_even_across_the_shallow_end_of_a_slope() {
        let mut def = flat(20.);
        def.noise.tread_m = 2.;
        let src = world(def);
        let mut untouched = 0;
        for i in 0..256 {
            let h = src.surface_height(Face::PosZ, 17.5, 16. * f64::from(i));
            assert!((18.0..=20.).contains(&h));
            untouched += usize::from(h == 20.);
        }
        assert!(untouched < 16, "{untouched} columns with no contour offset");
    }
    fn sample(src: &LandSource, v: i32, h: i32) -> BlockStateId {
        let p = IVec3::new(0, v, 20480 + h) + IVec3::splat(HOME.grid_offset);
        let mut cell = [BlockStateId::AIR];
        src.fill(0, IAabb::from_min_size(p, IVec3::ONE), &mut cell, &|| false)
            .unwrap();
        let k = LodKey {
            level: 0,
            pos: p >> 5,
        };
        if !cell[0].is_air() {
            assert_ne!(src.classify(k), NodeClass::Empty);
            assert!(!src.subtree_empty(k));
            assert!(src.shape().unwrap().hull.contains(p));
        }
        if cell[0] == src.palette(Face::PosZ).grass {
            assert_ne!(src.classify(k), NodeClass::Opaque);
        }
        cell[0]
    }

    #[test]
    fn only_the_outward_cell_has_skin() {
        let mut d = flat(43.);
        d.macro_form.shelf = Some(Shelf {
            from: 0.,
            to: 100.,
            rise: 80.,
        });
        let s = world(d);
        let p = numbered_palette();
        for src in [s.clone(), s.render_cover()] {
            assert_eq!(sample(&src, -20, 42), p.grass);
            assert_eq!(sample(&src, -20, 41), p.dirt);
            assert_eq!(sample(&src, -20, 40), p.dirt);
            assert_eq!(sample(&src, -20, 39), p.slate);
            assert_eq!(sample(&src, -1, 42), p.gravel);
            // Above the snow line even the brink of the wall holds snow;
            // the rock shows on the wall below it.
            assert_eq!(sample(&src, 0, 122), p.snow);
            assert_eq!(sample(&src, 0, 121), p.slate);
            assert_eq!(sample(&src, 20, 122), p.snow);
            assert_eq!(sample(&src, 20, 121), p.slate);
            let col = src.column(Face::PosZ, 0, -1).unwrap();
            assert_eq!(col.top_m, 43);
            assert_eq!(col.slope, 40.);
            assert_eq!(col.surface, Gravel);
            assert_eq!(col.weights[0], 1.);
        }
        assert_eq!(sample(&world(flat(1.)), 20, 0), p.sand);
    }

    #[test]
    fn turf_covers_the_first_two_visible_metres_only() {
        let p = numbered_palette();
        for rise in 1..=3 {
            let mut d = flat(43.);
            d.macro_form.shelf = Some(Shelf {
                from: 0.,
                to: 100.,
                rise: f64::from(rise),
            });
            let src = world(d);
            for s in [&src, &src.render_cover()] {
                let top = 43 + rise;
                assert_eq!(sample(s, 0, top - 1), p.grass);
                let second = if rise == 1 { p.dirt } else { p.grass };
                assert_eq!(sample(s, 0, top - 2), second);
                assert_eq!(sample(s, 0, top - 3), p.dirt);
                assert_eq!(sample(s, 0, top - 4), p.slate);
            }
        }
    }

    #[test]
    fn snow_follows_slope_and_aspect_at_equal_height() {
        let src = world(flat(100.));
        let w = src.column(Face::PosZ, 0, 0).unwrap().weights;
        let cap = |n| src.layers(&w, 0, 100., n, None).cap;
        assert_eq!(cap([100.; 4]), Snow);
        // A stair tread holds snow whatever the one-metre gradient, and a
        // sunny aspect does not lift the line over single cells.
        assert_eq!(cap([99., 100., 100., 100.]), Snow);
        assert_eq!(cap([100., 100., 99., 100.]), Snow);
        assert_eq!(cap([100., 100., 100., 99.]), Snow);
        // Shade lowers it.
        let low = |n| src.layers(&w, 0, 80., n, None).cap;
        assert_eq!(low([80.; 4]), Grass);
        assert_eq!(low([80., 80., 81., 79.]), Snow);
        // A far secant has the same signed rise at its two endpoints.
        let hill = |_, z| 128. + 64. * z as f64;
        for z in [-1, 0] {
            let [_, _, a, b] = src.neighbors(6, 0, z, hill(0, z), hill);
            assert_eq!(b - a, 64.);
        }
    }

    #[test]
    fn snowfields_hold_no_grass_and_bare_rock_only_on_crests() {
        let src = world(flat(100.));
        let w = src.column(Face::PosZ, 0, 0).unwrap().weights;
        let cap = |h, n| src.layers(&w, 0, h, n, None).cap;
        // Brinks, pockets and the feet of risers of a snowy stair keep snow.
        assert_eq!(cap(100., [100., 97., 101., 100.]), Snow);
        assert_eq!(cap(100., [102., 100., 102., 100.]), Snow);
        assert_eq!(cap(100., [104., 99., 100., 100.]), Snow);
        // Every tread of a long one-metre stair is snow; a face of two-metre
        // walls above and below stays rock.
        for rise in 0..=4 {
            for h in 100..160 {
                let h = f64::from(h);
                let r = f64::from(rise);
                for around in [[h - r, h + r, h, h], [h, h, h + r, h - r]] {
                    assert_eq!(cap(h, around), if rise < 2 { Snow } else { Slate });
                }
            }
        }
        // The shade of a cliff lowers the line no more than a 45 degree slope.
        assert_eq!(cap(20., [20., 20., 60., 0.]), Gravel);
        // A sharp crest is blown bare, a rough tread is not.
        assert_eq!(cap(140., [138., 137., 140., 140.]), Slate);
        assert_eq!(cap(140., [140., 140., 136., 138.]), Slate);
        assert_eq!(cap(140., [139., 138., 140., 140.]), Snow);
        // Below the snow line the meadow stays green.
        assert_eq!(cap(60., [59., 61., 60., 60.]), Grass);
    }

    #[test]
    fn far_skin_uses_the_same_secants_across_odd_chunk_boundaries() {
        let mut d = flat(43.);
        d.macro_form.shelf = Some(Shelf {
            from: 0.,
            to: 800.,
            rise: 1024.,
        });
        let src = world(d).render_cover();
        let face = Face::PosZ;
        for l in 6..=9 {
            let z = HOME.grid_offset >> l;
            let lo = src.row(l, face, -100., false) as i32;
            let hi = src.row(l, face, 1100., true) as i32;
            let region = IAabb::from_min_size(IVec3::new(-3, z - 3, lo), IVec3::new(7, 7, hi - lo));
            let layout = Region::from_aabb(region);
            let mut many = vec![BlockStateId::AIR; layout.volume()];
            src.fill(l, region, &mut many, &|| false).unwrap();
            for x in -3..4 {
                for y in z - 3..z + 4 {
                    let row = src.ground(l, face, x, i64::from(y)) - 1;
                    let point = IVec3::new(x as i32, y, row as i32);
                    let mut one = [BlockStateId::AIR];
                    src.fill(
                        l,
                        IAabb::from_min_size(point, IVec3::ONE),
                        &mut one,
                        &|| false,
                    )
                    .unwrap();
                    assert_eq!(
                        one[0],
                        many[layout.index(x, i64::from(y), row)],
                        "L{l} at {point}"
                    );
                }
            }
        }
    }

    #[test]
    fn inland_water_respects_stacked_solid_spans_and_bounds() {
        let mut d = flat(15.);
        d.pools.push(Pool {
            face: Face::PosZ,
            u: [-32, 32],
            v: [-32, 32],
            level_m: 150,
        });
        for h in [30, 60, 90] {
            d.spans.push(BoxSpan {
                face: Face::PosZ,
                u: [-8, 8],
                v: [-8, 8],
                height: [h, h + 3],
            });
        }
        let s = world(d);
        for src in [s.clone(), s.render_cover()] {
            let c = src.column(Face::PosZ, 0, 0).unwrap();
            assert_eq!(c.spans, [Some([30, 33]), Some([60, 63]), Some([90, 93])]);
            let sites = c.water.map(|w| {
                let w = w.unwrap();
                let site = w.site();
                (site.reach.level_m, site.bed_256 / 256)
            });
            assert_eq!(sites, [(150, 93), (90, 63), (60, 33), (30, 15)]);
            assert_eq!(sample(&src, 0, 149), src.palette(Face::PosZ).water);
            assert_eq!(sample(&src, 0, 92), src.palette(Face::PosZ).stone);
            assert!(sample(&src, 0, 150).is_air());
            assert!(sample(&src, 32, 149).is_air());
        }
    }
}
