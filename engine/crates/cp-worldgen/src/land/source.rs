use super::{
    field::Range,
    forms::{Footprint, Interval, Query},
    *,
};
use crate::{
    CubePalettes, CubeShape, FarMirror, TerrainPalette, WorldgenError,
    config_hash::ConfigHasher,
    cube::shape::CubeFrame,
    region::{Region, cell_size, checked_request, last_centre_below},
};
use cp_core::{
    block::BlockFlags,
    coords::LodKey,
    det::{max, min},
    face::Face,
    ids::BlockStateId,
    math::{DVec3, IAabb},
};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape, chunk_cells};
use std::{collections::BTreeMap, sync::OnceLock};

// An owner cone cuts each chart column in one half-line. In doubled metres
// the normal coordinate must meet |tangent|, plus one when the tangent wins
// an axis tie. Equality at the origin belongs to +X.
fn first_owned(frame: CubeFrame, l: u8, face: Face, x: i64, z: i64) -> i64 {
    let o = 2 * frame.offset();
    let threshold =
        |k: i64, axis: usize| (((2 * k + 1) << l) - o).abs() + i64::from(axis < face.axis());
    let lower = threshold(x, face.u_axis())
        .max(threshold(z, face.v_axis()))
        .max(i64::from(face.is_negative()));
    let signed = if face.is_negative() { -o } else { o };
    (lower + signed + (1_i64 << l) - 1) >> (l + 1)
}

// K3 calls back into the last interior columns of both adjoining
// charts. Retain only these boundary rows and only for this fill.
#[derive(Default)]
struct BorderRows {
    rows: BTreeMap<(usize, i64, i64), i64>,
    projections: BTreeMap<[u64; 3], f64>,
}

impl BorderRows {
    fn at(&mut self, face: Face, x: i64, z: i64, sample: impl FnOnce() -> i64) -> i64 {
        *self.rows.entry((face.index(), x, z)).or_insert_with(sample)
    }
}

/// A plain cube world or its independent, conservative render snapshot.
#[derive(Clone, Debug)]
pub struct LandSource {
    pub(super) seed: u64,
    pub(super) def: LandDef,
    pub(super) plan: spans::SitePlan,
    pub(super) frame: CubeFrame,
    cube: CubeShape,
    palettes: CubePalettes,
    id: GeneratorIdentity,
    plain_hash: u64,
    shape: SourceShape,
    start: u8,
    end: u8,
    mirror: Option<FarMirror>,
    pub(super) spawn: OnceLock<(Face, f64, f64)>,
    pub(super) canopy_rows: std::sync::Arc<[trees::grown::CanopyRows]>,
    pub(super) support: Option<std::sync::Arc<cover::support::Support>>,
    opaque: bool,
    transparent_water: bool,
    floor: f64,
}

impl LandSource {
    /// Generator identity key used by cube bodies and save manifests.
    pub const KEY: &'static str = "cubeplanet:cube_land";

    /// Build a point-sampled world. Wet land uses the reference cube as sea level.
    /// Supply a uniform palette when no block requires a face orientation.
    pub fn new(
        seed: u64,
        cube: CubeShape,
        def: LandDef,
        palette: TerrainPalette,
        flags: &[BlockFlags],
    ) -> Result<Self, WorldgenError> {
        Self::new_with_palettes(seed, cube, def, CubePalettes::uniform(palette), flags)
    }

    /// Point-sampled cube with all roles resolved separately for each face.
    /// Rejects missing states and checks conservative bounds before use.
    pub fn new_with_palettes(
        seed: u64,
        cube: CubeShape,
        mut def: LandDef,
        palettes: CubePalettes,
        flags: &[BlockFlags],
    ) -> Result<Self, WorldgenError> {
        let frame = CubeFrame::new(&cube)?;
        palettes.validate()?;
        let r = frame.half_edge();
        let invalid = |s: &str| WorldgenError::InvalidConfig(s.to_owned());
        if !def.valid(r)
            || palettes
                .faces
                .iter()
                .any(|p| p.states().iter().any(|s| s.is_air()))
            || (def.rim == Rim::Sea && cube.sea_level != 0.)
        {
            return Err(invalid("invalid cube land or palette"));
        }
        if def.spans.iter().any(|b| !b.clear_of_edges(cube)) {
            return Err(invalid("span intersects cube edge guard"));
        }
        def.spans.sort_by_key(|s| s.height);
        let mut h = ConfigHasher::new(Self::KEY);
        h.u32(cube.edge).i32(cube.grid_offset).f64(cube.sea_level);
        palettes.hash_into(&mut h);
        def.hash_into(&mut h);
        let id = GeneratorIdentity {
            key: Self::KEY.into(),
            seed,
            version: if def.forest.is_some() { 10 } else { 9 },
            macro_hash: h.finish(),
        };
        let mut low = 0.;
        let mut high = 0.;
        for level in 0..=cp_core::coords::MAX_LOD_LEVEL {
            let q = Query {
                def: &def,
                plan: None,
                seed,
                level,
                radius: r,
                foot: Footprint {
                    lo: DVec3::splat(-r),
                    hi: DVec3::splat(r),
                },
                channels: Range::FULL,
            };
            let Interval(a, b) = def.bounds(q);
            low = min(low, a);
            high = max(high, b);
        }
        high = def.surface_high(high);
        let opaque = palettes.faces.iter().all(|p| def.surface_opaque(flags, p));
        let transparent_water = palettes
            .faces
            .iter()
            .any(|p| !crate::palette::is_opaque(flags, p.water));
        let mut source = Self {
            seed,
            plan: spans::SitePlan::new(&def, frame, cube.root_level())?,
            def,
            frame,
            cube,
            palettes,
            plain_hash: id.macro_hash,
            id,
            shape: SourceShape {
                core: IAabb::EMPTY,
                hull: IAabb::EMPTY,
            },
            start: 4,
            end: 0,
            mirror: None,
            spawn: OnceLock::new(),
            canopy_rows: Default::default(),
            support: None,
            opaque,
            transparent_water,
            floor: low - 1e-7,
        };
        source.shape.core = source.opaque_core();
        // Even the plain source rounds outwards, including the moved joint.
        // The hull encloses every occupied nominal centre, through the root.
        for b in &source.def.spans {
            for l in 0..=cube.root_level() {
                let (_, end) = source.span_rows(l, b);
                high = max(high, frame.height_of(l, b.face, end - 1));
            }
        }
        let hull = frame.half_edge_i() + high.ceil() as i64 + 1;
        if hull + frame.offset().abs() > frame.root_extent() || r + low <= 1. {
            return Err(invalid("cube land lies outside root or reaches centre"));
        }
        source.shape.hull = frame.centred_box(hull);
        if !source.def.spans.is_empty() && (!source.fits() || !source.with_cover(3).fits()) {
            return Err(invalid("site plan exceeds column capacity"));
        }
        Ok(source)
    }

    // The global floor holds for all point levels. On covered ones use
    // the real joint and mirror to find the first potentially empty centre.
    // A far crown can replace a top cell only on dry land above zero.
    fn opaque_core(&self) -> IAabb {
        if !self.opaque {
            return IAabb::EMPTY;
        }
        let mut h = self.floor;
        for l in 0..=self.cube.root_level() {
            for f in [Face::PosX, Face::NegX] {
                // A deep ocean can occupy the last interior root row even
                // when its centre lies below the entire seabed.
                if self.root_ocean(l) && self.transparent_water {
                    let joint = last_centre_below(l, self.frame.reference(f) as f64);
                    h = min(h, self.frame.height_of(l, f, joint));
                }
                if self.covers(l) {
                    let mut row = self.row(l, f, self.floor, true);
                    if self.def.rim == Rim::Sea && self.altitude(l, f, row) == 0. {
                        row -= 1;
                    }
                    h = min(h, self.frame.height_of(l, f, row));
                }
                if self.def.tree_lift() > 0. && l > trees::LAST_TREE_LEVEL {
                    let first = self.row(l, f, 0., false);
                    h = min(h, self.frame.height_of(l, f, first));
                }
            }
        }
        self.frame
            .centred_box(((self.frame.half_edge() + h).floor() as i64).max(0))
    }

    /// The original cube geometry, including the lattice offset in voxels.
    pub fn cube(&self) -> CubeShape {
        self.cube
    }

    /// Validated generator data. Column weights use the order of
    /// `definition().landforms`. The site lists and indices stay immutable.
    #[must_use]
    pub fn definition(&self) -> &LandDef {
        &self.def
    }

    /// Whether the negative outer planes receive the lattice mirror shift.
    /// Use [Self::plane] for the final coordinate, including the sea joint.
    #[must_use]
    pub fn mirrors_planes(&self) -> bool {
        self.mirror.is_some()
    }

    /// Negative outer planes for a render snapshot, also available on the
    /// plain source. The sea joint itself takes precedence (see [Self::plane]).
    #[must_use]
    pub fn far_mirror(&self) -> Option<FarMirror> {
        if self.end != 0 {
            self.mirror
        } else {
            self.cover_plan(3)?.2
        }
    }

    /// Lower bound on exposed ground, in metres above the reference face.
    #[must_use]
    pub fn deepest_open_ground(&self) -> f64 {
        match self.def.rim {
            Rim::Sea => 0.,
            Rim::Dry => self.floor,
        }
    }

    /// All six rotated block palettes, indexed by face.
    #[must_use]
    pub fn palettes(&self) -> &CubePalettes {
        &self.palettes
    }

    /// The resolved block states for this orientation.
    #[must_use]
    pub fn palette(&self, face: Face) -> &TerrainPalette {
        &self.palettes.faces[face.index()]
    }

    /// Cover all eligible levels below the root. The guard bounds the fine field
    /// itself, so no spread allowance enters the hull. Reserve a row for
    /// rounding and the moved sea joint, plus the largest mirror displacement.
    #[must_use]
    pub fn render_cover(&self) -> Self {
        self.with_cover(4)
    }

    /// Render snapshot for the L3/L4 skyline transition. Construct from
    /// the plain source, just like [Self::render_cover].
    #[must_use]
    pub fn cover_from_three(&self) -> Self {
        self.with_cover(3)
    }

    fn with_cover(&self, start: u8) -> Self {
        if self.end != 0 && self.start <= start {
            return self.clone();
        }
        let mut result = self.clone();
        result.id.macro_hash =
            cp_core::hash::hash_combine(self.plain_hash, 0xC0FE_0000 + u64::from(start));
        if self.end != 0 {
            // Lowering the first level cannot enlarge the existing hull.
            result.start = start;
            result.shape.core = result.opaque_core();
            return result;
        }
        if let Some((end, hull, mirror)) = self.cover_plan(start) {
            result.mirror = mirror;
            result.shape.hull = self.frame.centred_box(hull);
            result.start = start;
            result.end = end;
            if self.has_growth() {
                result.support = Some(Default::default());
                result.canopy_rows = (7..=end)
                    .filter_map(|l| trees::grown::CanopyRows::new(self.frame, l))
                    .collect();
            }
            result.shape.core = result.opaque_core();
        }
        result
    }

    // Share the hull and joint checks with the renderer without cloning the
    // site plan for queries on the plain source.
    fn cover_plan(&self, start: u8) -> Option<(u8, i64, Option<FarMirror>)> {
        let o = self.frame.offset();
        let half = i64::from(self.shape.hull.max.x) - o;
        let limit = self.frame.root_extent() - o.abs();
        for l in (start..self.cube.root_level()).rev() {
            let hull = half + (1_i64 << l);
            if hull > limit {
                continue;
            }
            let mirror = FarMirror::new(&self.frame, l, hull).filter(|mirror| {
                (FarMirror::MIN_LEVEL..=l).all(|level| {
                    let size = 1_i64 << level;
                    let reference = self.frame.half_edge_i() - o;
                    let joint = (reference + size / 2 - 1).div_euclid(size) * size;
                    joint + size - i64::from(mirror.shift(level)) > reference
                })
            });
            // A remainder modulo 2^l cannot shrink as l increases.
            let shift = mirror.map_or(0, |m| i64::from(m.shift(l)));
            return Some((l, hull + shift, mirror));
        }
        None
    }

    /// Whether this level uses outward ground coverage.
    pub fn covers(&self, l: u8) -> bool {
        (self.start..=self.end).contains(&l)
    }

    #[cfg(test)]
    pub(super) fn trial_level(&mut self, l: u8) {
        self.end = l;
    }

    pub(super) fn ground(&self, l: u8, face: Face, x: i64, z: i64) -> i64 {
        if self.covers(l) {
            return self.covered_row(l, face, self.foot(l, face, x, z), None);
        }
        let (a, b) = self.frame.column_coords(l, x, z);
        let p = self.frame.column_point(face, a, b).0;
        let h = self.height(l, p);
        let reference = self.frame.reference(face);
        let mut row = last_centre_below(l, reference as f64 + h) + 1;
        while self.frame.height_of(l, face, row) < h {
            row += 1
        }
        while self.frame.height_of(l, face, row - 1) >= h {
            row -= 1
        }
        row
    }

    fn root_ocean(&self, l: u8) -> bool {
        l == self.cube.root_level() && self.def.rim == Rim::Sea && self.def.noise.sea_depth_m > 0.
    }

    /// K2w and the last inward step of K3. At a wet corner this step can
    /// switch owner even if the approaching chart has a solid column.
    /// Replace just the last interior water cell under that exterior rock.
    /// A body with no such rock keeps the sea all the way to the joint.
    pub(super) fn surface_row(&self, l: u8, face: Face, x: i64, z: i64, mut top: i64) -> i64 {
        if self.def.rim != Rim::Sea || l > self.cube.root_level() {
            return top;
        }
        let joint = |f| last_centre_below(l, self.frame.reference(f) as f64) + 1;
        let sea = joint(face);
        let (a, b) = self.frame.column_coords(l, x, z);
        if (self.covers(l) || self.root_ocean(l)) && top == sea {
            let p = self.frame.column_point(face, a, b).0;
            top -= i64::from(if self.def.noise.sea_depth_m > 0. {
                self.height(0, p) <= -0.5
            } else {
                self.height(l, p) < 0.
            });
        }
        let r = self.frame.half_edge();
        let d = max(a.abs(), b.abs());
        if top >= sea || d < r - cell_size(l) || d >= r {
            return top;
        }
        let cell = CubeFrame::to_lattice(face, [x, sea - 1, z]);
        if self.frame.owner(l, cell) != face {
            return top;
        }
        for (i, p) in [(face.u_axis(), a), (face.v_axis(), b)] {
            if p.abs() < r - cell_size(l) {
                continue;
            }
            let other = Face::from_axis(i, p < 0.);
            if self.ground(l, other, cell[other.u_axis()], cell[other.v_axis()]) > joint(other) {
                return sea;
            }
        }
        top
    }

    #[cfg(test)]
    pub(super) fn drawn_top(&self, l: u8, face: Face, x: i64, z: i64) -> f64 {
        let y = self.altitude(l, face, self.ground(l, face, x, z));
        if self.def.rim == Rim::Sea {
            max(0., y)
        } else {
            y
        }
    }

    // K3: hold the total overhang below *every* nonempty remaining
    // projection. Replacing an exterior coordinate by the first real
    // interior centre then only removes constraints and decreases the sum.
    fn wedge_bound(
        &self,
        l: u8,
        face: Face,
        x: i64,
        z: i64,
        edge: DVec3,
        border: &mut BorderRows,
    ) -> f64 {
        let r = self.frame.half_edge();
        let mut outside = 0_u8;
        let mut inner = [0; 3];
        for axis in 0..3 {
            if edge[axis].abs() != r {
                continue;
            }
            outside |= 1 << axis;
            let f = Face::from_axis(axis, edge[axis] < 0.);
            let last = last_centre_below(l, self.frame.reference(f) as f64);
            inner[axis] = if f.is_negative() { -last - 1 } else { last };
        }
        let mut bound = f64::INFINITY;
        let mut keep = outside;
        while keep != 0 {
            let mut p = edge;
            let mut cell = CubeFrame::to_lattice(face, [x, 0, z]);
            for i in 0..3 {
                if (outside ^ keep) & (1 << i) != 0 {
                    cell[i] = inner[i];
                    p[i] = self.frame.body(l, inner[i]);
                }
            }
            let h = if self.covers(l) {
                let n = keep.trailing_zeros() as usize;
                let f = Face::from_axis(n, edge[n] < 0.);
                let (u, v) = (cell[f.u_axis()], cell[f.v_axis()]);
                if keep.count_ones() == 1 {
                    // This is the actual supporting row, including its guard.
                    let row = border.at(f, u, v, || self.ground(l, f, u, v));
                    self.altitude(l, f, row)
                } else {
                    // The surviving edge or corner is degenerate on every
                    // kept axis. All other axes range over the drawn cell.
                    // Set them explicitly: the old owner may no longer be n.
                    // The clipped coordinates encode both the kept axes
                    // and the remaining interior row, across all owners.
                    *border
                        .projections
                        .entry(p.to_array().map(f64::to_bits))
                        .or_insert_with(|| {
                            let mut foot = self.foot(l, f, u, v);
                            for i in 0..3 {
                                if keep & (1 << i) != 0 {
                                    foot.lo[i] = edge[i];
                                    foot.hi[i] = edge[i];
                                }
                            }
                            self.interval(0, 0, foot).1
                        })
                }
            } else {
                self.height(l, p)
            };
            bound = min(bound, h);
            keep = (keep - 1) & outside;
        }
        bound
    }

    fn fill_face(
        &self,
        l: u8,
        face: Face,
        shared: Option<&mut BorderRows>,
        region: Region,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let local = CubeFrame::local_box(face, &region);
        let palette = self.palette(face);
        let mut surface = surface::Surface::new(self, l, face, local);
        let single = shared.is_none();
        let mut own = BorderRows::default();
        let border = shared.unwrap_or(&mut own);
        let r = self.frame.half_edge();
        let inner = r - cell_size(l);
        let hull = f64::from(self.shape.hull.max.x) - self.frame.offset() as f64;
        let sea = last_centre_below(l, self.frame.reference(face) as f64) + 1;
        // The entire outward strip shares its projections. Only the sum
        // of overhangs changes. Slot zero is the current horizontal strip.
        let mut edges = Vec::new();
        let mut corners = self
            .covers(l)
            .then(|| cover::Corners::new(local.min[0], local.extent(0)));
        let canopy = self.canopy_grid(l);
        // Dry support depends on the distance to the rim even inside a
        // block. A wet face can also have a profile after snapping.
        let block = i64::from(self.def.grid.width) >> l;
        let variable_grid =
            self.def.steps.is_some() && self.def.landforms.iter().any(|f| f.grid.width > 1);
        let mut blocks = if block > 1
            && self.def.rim == Rim::Sea
            && !variable_grid
            && !self.def.noise.varies_after_snap()
        {
            vec![(i64::MIN, 0); (local.extent(0) + block as usize).div_ceil(block as usize)]
        } else {
            vec![]
        };
        for z in local.min[2]..local.max[2] {
            if cancel() {
                return Err(Cancelled);
            }
            let b = self.frame.body(l, z).abs();
            if b > hull {
                continue;
            }
            for x in local.min[0]..local.max[0] {
                let a = self.frame.body(l, x).abs();
                if a > hull {
                    continue;
                }
                let distance = max(a, b);
                let exterior = distance >= r;
                let from = if single {
                    local.min[1]
                } else {
                    local.min[1].max(first_owned(self.frame, l, face, x, z))
                };
                if from >= local.max[1] {
                    continue;
                }
                let top = if exterior {
                    if edges.is_empty() {
                        edges.resize(local.extent(0) + 1, (DVec3::NAN, 0.));
                    }
                    let index = if a >= r {
                        0
                    } else {
                        (x - local.min[0]) as usize + 1
                    };
                    let slot = &mut edges[index];
                    let (u, v) = self.frame.column_coords(l, x, z);
                    let edge = self.frame.column_point(face, u, v).0;
                    if slot.0 != edge {
                        *slot = (edge, self.wedge_bound(l, face, x, z, edge, border));
                    }
                    if self.covers(l) {
                        // Keep a cell if its inward corner lies below K3.
                        // This remains symmetric across the shifted joint.
                        let near = |k| max(0., self.span(l, k).abs().0 - r);
                        self.row(l, face, (slot.1 - near(x)) - near(z), true)
                    } else {
                        let excess = max(0., a - r) + max(0., b - r);
                        last_centre_below(l, self.frame.reference(face) as f64 + slot.1 - excess)
                            + 1
                    }
                } else if let Some(memo) = &mut corners {
                    let evaluate =
                        || self.covered_row(l, face, self.foot(l, face, x, z), Some((memo, x, z)));
                    let sample = || match canopy {
                        Some(grid) => grid.at(face, x, z, evaluate),
                        None => surface.support_row(x, z, evaluate),
                    };
                    if !single && distance >= inner {
                        border.at(face, x, z, sample)
                    } else {
                        sample()
                    }
                } else if !blocks.is_empty() {
                    let slot = &mut blocks
                        [(x.div_euclid(block) - local.min[0].div_euclid(block)) as usize];
                    let key = z.div_euclid(block);
                    if slot.0 != key {
                        *slot = (key, self.ground(l, face, x, z));
                    }
                    slot.1
                } else {
                    self.ground(l, face, x, z)
                };
                let top = if !exterior {
                    self.surface_row(l, face, x, z, top)
                } else {
                    top
                };
                let mut write = |begin: i64, end: i64, state| {
                    surface::write_run(region, face, out, [x, z], [begin, end], state);
                };
                // The material pass owns recorded interiors, so a slate or
                // limestone column does not need a provisional stone fill.
                if exterior || !surface.record(x, z, from, top) {
                    write(from, top.min(local.max[1]), palette.stone);
                }
                if exterior && self.def.noise.crest_m > 0. && top > from && top <= local.max[1] {
                    let (u, v) = self.frame.column_coords(l, x, z);
                    let (edge, _) = self.frame.column_point(face, u, v);
                    let p =
                        CubeFrame::to_lattice(face, [x, top - 1, z]).map(|k| self.frame.body(l, k));
                    write(
                        top - 1,
                        top,
                        palette.state(self.edge_cap(DVec3::from_array(p), edge)),
                    );
                }
                let above = top.max(from);
                if !exterior && self.def.rim == Rim::Sea {
                    write(above, sea.min(local.max[1]), palette.water);
                }
                if !exterior && !self.def.spans.is_empty() && above < local.max[1] {
                    let spans = self.spans(l, face, self.span(l, x), self.span(l, z));
                    for (a, b) in spans.iter() {
                        write(a.max(above), b.min(local.max[1]), palette.stone);
                    }
                }
            }
        }
        surface.draw(region, out, cancel)
    }

    // Two wholly exterior axes imply rock or air only. For each possible
    // retained normal of K3, bound all tangents together: an exterior axis
    // can stay on the edge or retreat to the first interior row. Its drawn
    // footprint extends at most two cells inwards. A covered supporting row
    // rounds UP, so the fine lower endpoint still bounds every such row.
    fn buried_wedge(&self, l: u8, region: Region) -> bool {
        let r = self.frame.half_edge();
        let s = cell_size(l);
        let coords = [0, 1, 2].map(|i| {
            Interval(
                self.frame.body(l, region.min[i]),
                self.frame.body(l, region.max[i] - 1),
            )
        });
        if coords.iter().filter(|v| v.abs().0 >= r).count() < 2 {
            return false;
        }
        let cover = self.covers(l);
        let total = coords.iter().map(|v| max(0., v.abs().1 - r)).sum::<f64>()
            + if cover { 3. * s } else { 0. };
        let level = if cover { 0 } else { l };
        let margin = if cover { 2. * s } else { s };
        for face in Face::ALL {
            let x = coords[face.axis()];
            if (if face.is_negative() { -x.0 } else { x.1 }) < r {
                continue;
            }
            let tangent = |axis: usize| {
                let v = coords[axis];
                Interval(
                    min(r - margin, max(-r, v.0 - margin)),
                    max(-r + margin, min(r, v.1 + margin)),
                )
            };
            let u = tangent(face.u_axis());
            let v = tangent(face.v_axis());
            let foot = Footprint {
                lo: self.frame.column_point(face, u.0, v.0).0,
                hi: self.frame.column_point(face, u.1, v.1).0,
            };
            if self.interval(level, level, foot).0 <= total {
                return false;
            }
        }
        true
    }

    // Inside a chart, compare with the actual first and last drawn row.
    // T3 rounds the L0 upper bound up. K2w can demote the last inner
    // cell to water only if this rounded top is the sea joint itself.
    // A sub-cell canopy replaces the top row. Larger ones can occupy
    // several rows above it. Near crowns are bounded at their L0 roots.
    fn interior_class(&self, l: u8, face: Face, b: Region, split: bool) -> NodeClass {
        let s = cell_size(l);
        let trees = self.def.tree_lift() > 0.;
        let near = trees && l <= trees::LAST_TREE_LEVEL;
        let far = trees && !near && l <= self.cube.root_level();
        let first = if self.covers(l) || near { 0 } else { l };
        let last = if self.covers(l) { 0 } else { l };
        let corner = |v: [i64; 3], k: i64| {
            let p = |i| {
                let i = v[i] - k;
                if self.covers(l) {
                    self.plane(l, i + k)
                } else {
                    self.frame.body(l, i)
                }
            };
            self.frame.column_point(face, p(0), p(2)).0
        };
        let foot = Footprint {
            lo: corner(b.min, 0),
            hi: corner(b.max, 1),
        };
        let Interval(lo, hi) = self.interval(first, last, foot);
        let reference = self.frame.reference(face);
        let sea = last_centre_below(l, reference as f64) + 1;
        let wet = self.def.rim == Rim::Sea;
        let row = |h| {
            if self.covers(l) {
                self.row(l, face, h, true)
            } else {
                last_centre_below(l, reference as f64 + h) + 1
            }
        };
        let low = row(lo);
        if self.opaque
            && b.max[1] + i64::from(far) <= low
            && (!(self.covers(l) || self.root_ocean(l)) || !wet || low != sea || b.max[1] < sea)
        {
            return NodeClass::Opaque;
        }
        let high = if wet || self.covers(l) {
            row(hi).max(sea)
        } else {
            row(hi)
        };
        let extra = if far { self.def.max_canopy_rows(l) } else { 0 };
        if b.min[1] >= high + extra {
            if !near {
                return NodeClass::Empty;
            }
            let offset = self.frame.offset() as f64;
            let (a, c) = self.tree_window(l, &b);
            let p = |i| {
                self.frame
                    .column_point(face, a[i] as f64 - offset, c[i] as f64 - offset)
                    .0
            };
            let root = self.interval(0, 0, Footprint { lo: p(0), hi: p(1) }).1;
            if root < crate::cube::trees::SHORE_CLEARANCE
                || b.min[1] as f64 * s - reference as f64 > root + self.def.tree_lift()
            {
                return NodeClass::Empty;
            }
        }
        if split {
            let mut answer = None;
            for i in 0..4 {
                let mut part = b;
                for (j, a) in [0, 2].into_iter().enumerate() {
                    let mid = (b.min[a] + b.max[a]) >> 1;
                    if i & (1 << j) == 0 {
                        part.max[a] = mid;
                    } else {
                        part.min[a] = mid;
                    }
                }
                let class = self.interior_class(l, face, part, false);
                if class == NodeClass::Mixed || answer.is_some_and(|c| c != class) {
                    return NodeClass::Mixed;
                }
                answer = Some(class);
            }
            return answer.expect("four tiles");
        }
        NodeClass::Mixed
    }

    // No guard samples enter planning. The footprint includes every column
    // centre and displaced plane. Empty must hold for *all* potential owners.
    fn class(&self, key: LodKey, subtree: bool) -> NodeClass {
        if !key.is_valid() {
            return NodeClass::Mixed;
        }
        let l = key.level;
        let region = Region::from_aabb(chunk_cells(key));
        let s = cell_size(l);
        let r = self.frame.half_edge();
        let pad = if self.end >= self.start && l >= self.start {
            2. * s
        } else {
            0.
        };
        let mut empty = true;
        let mut solid = self.opaque;
        let owners = self.frame.owners(l, &region);
        if !subtree && owners.single && self.def.spans.is_empty() && self.def.pools.is_empty() {
            let f = owners.iter().next().expect("single owner");
            let b = CubeFrame::local_box(f, &region);
            if [0, 2].into_iter().all(|i| {
                self.frame.body(l, b.min[i]) > -r + s && self.frame.body(l, b.max[i] - 1) < r - s
            }) {
                return self.interior_class(l, f, b, l <= 6);
            }
        }
        if !subtree && self.opaque && self.buried_wedge(l, region) {
            return NodeClass::Opaque;
        }
        let trees = self.def.tree_lift();
        let margin = pad + self.def.tree_margin();
        // A plateau also fills whole chunks *outside* a cube edge. The
        // ordinary one-chart lower bound there would classify even the
        // interior of a kilometre-wide wedge as mixed. Bound all of K3's
        // supporting projections together, including the first inner row.
        if self.opaque
            && !subtree
            && !self.def.needs_noise()
            && !self.def.noise.varies_after_snap()
            && self.def.rounds.is_empty()
            && self.def.valley.is_none()
            && self.def.blades.is_none()
            && trees == 0.
            && self.def.landforms.len() == 1
            && self.def.landforms[0].grid.width == 1
            && self.def.landforms[0].grid.jitter_m == 0.
            && self.def.landforms[0].carve_m == 0.
        {
            let extent = |i: usize| {
                let lo = self.frame.body(l, region.min[i]);
                let hi = self.frame.body(l, region.max[i] - 1);
                Interval(lo, hi)
            };
            let sum = (0..3).map(|i| max(0., extent(i).abs().1 - r)).sum::<f64>();
            let m = self.def.macro_form;
            let mut floor = m.datum - self.def.carve_m - self.def.grid.jitter_m;
            if let Some(shelf) = m.shelf {
                let y = extent(1);
                let margin = pad + f64::from(self.def.grid.width);
                if max(-r, min(r - s, y.0) - margin) >= shelf.from
                    && min(r, max(-r + s, y.1) + margin) < shelf.to
                {
                    floor += shelf.rise;
                }
            }
            if sum < floor {
                return NodeClass::Opaque;
            }
        }
        // All six charts for a subtree, whose finer centres can change owner.
        for face in Face::ALL {
            if !subtree && !owners.iter().any(|a| a == face) {
                continue;
            }
            let b = CubeFrame::local_box(face, &region);
            let min_h = b.min[1] as f64 * s - self.frame.reference(face) as f64;
            let max_h = b.max[1] as f64 * s - self.frame.reference(face) as f64;
            let axis = |i: usize| {
                Interval(
                    b.min[i] as f64 * s - self.frame.offset() as f64 - margin,
                    b.max[i] as f64 * s - self.frame.offset() as f64 + margin,
                )
            };
            let a = axis(0);
            let c = axis(2);
            if max_h + r < max(a.abs().0, c.abs().0) {
                continue;
            }
            let p = |x, z| self.frame.column_point(face, x, z).0;
            let foot = Footprint {
                lo: p(a.0, c.0),
                hi: p(a.1, c.1),
            };
            let Interval(low, high) = self.interval(
                if subtree || self.covers(l) || (trees > 0. && l <= trees::LAST_TREE_LEVEL) {
                    0
                } else {
                    l
                },
                l,
                foot,
            );
            let (span, inside_box) = self.span_class(l, face, b, subtree);
            let wet = (self.def.rim == Rim::Sea && min_h < 0.)
                || self.def.pool_meets(face, a, c, min_h - pad);
            let overhang = max(0., a.abs().0 - r) + max(0., c.abs().0 - r);
            empty &= min_h - pad + overhang > high + trees && !wet && !span;
            solid &= (max_h + pad + self.def.opaque_margin(l) < low || inside_box)
                && (!self.root_ocean(l) || max_h < -s)
                && a.abs().1 < r
                && c.abs().1 < r;
            if !empty && !solid {
                return NodeClass::Mixed;
            }
        }
        if empty {
            NodeClass::Empty
        } else if solid {
            NodeClass::Opaque
        } else {
            NodeClass::Mixed
        }
    }
}

impl BaseSource for LandSource {
    fn identity(&self) -> &GeneratorIdentity {
        &self.id
    }
    fn shape(&self) -> Option<SourceShape> {
        Some(self.shape)
    }
    fn fill(
        &self,
        l: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let region = checked_request(l, region, out);
        if cancel() {
            return Err(Cancelled);
        }
        out.fill(BlockStateId::AIR);
        if region.is_empty() {
            return Ok(());
        }
        let hull = self.shape.hull;
        if (0..3).any(|i| {
            self.frame.body(l, region.min[i]) > f64::from(hull.max[i]) - self.frame.offset() as f64
                || self.frame.body(l, region.max[i] - 1)
                    < f64::from(hull.min[i]) - self.frame.offset() as f64
        }) {
            return Ok(());
        }
        let owners = self.frame.owners(l, &region);
        let mut border = BorderRows::default();
        for f in owners.iter() {
            let shared = (!owners.single).then_some(&mut border);
            self.fill_face(l, f, shared, region, out, cancel)?
        }
        Ok(())
    }
    fn classify(&self, key: LodKey) -> NodeClass {
        self.shape
            .class_of(key)
            .unwrap_or_else(|| self.class(key, false))
    }
    fn subtree_empty(&self, key: LodKey) -> bool {
        self.shape.subtree_empty(key) || self.class(key, true) == NodeClass::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::IVec3;

    #[test]
    fn overlapping_cover_and_apron_jobs_match_uncached_columns() {
        let plain = trials::heimat();
        let cached = plain.cover_from_three();
        let mut reference = cached.clone();
        reference.support = None;
        assert!(plain.support.is_none() && cached.support.is_some());
        for l in 3..=6 {
            for f in Face::ALL {
                let i = cached.frame.offset() >> l;
                let y = cached.ground(l, f, -i, i);
                let p = CubeFrame::to_lattice(f, [-i, y, i]);
                let origin = IVec3::from_array(p.map(|k| k as i32)) - IVec3::splat(8);
                for shift in [0, -3, 5, 0] {
                    let area = IAabb::from_min_size(origin + IVec3::splat(shift), IVec3::splat(16));
                    let mut expected = [BlockStateId::AIR; 4096];
                    let mut actual = expected;
                    reference.fill(l, area, &mut expected, &|| false).unwrap();
                    cached.fill(l, area, &mut actual, &|| false).unwrap();
                    assert_eq!(expected, actual, "L{l} {f:?} offset {shift}");
                }
            }
        }
    }

    #[test]
    fn certified_columns_agree_with_filled_crowns_and_wet_rows() {
        use cp_core::hash::Rng;
        let mut rng = Rng::new(14159, 4001);
        let mut proofs = [0; 2];
        let mut cells = vec![BlockStateId::AIR; 32768];
        let land = trials::heimat();
        for src in [&land, &land.render_cover(), &land.cover_from_three()] {
            for l in 0..=9 {
                for face in Face::ALL {
                    let mut point = IVec3::ZERO;
                    for j in [face.u_axis(), face.v_axis()] {
                        point[j] = rng.range_u32(0, 32000) as i32 - 16000 + src.cube.grid_offset;
                    }
                    let h = src.drawn_top(
                        l,
                        face,
                        i64::from(point[face.u_axis()] >> l),
                        i64::from(point[face.v_axis()] >> l),
                    );
                    point[face.axis()] = src.cube.grid_offset
                        + (src.frame.half_edge_i() as i32 + h as i32) * face.normal()[face.axis()];
                    let k = LodKey::containing(l, point);
                    for shift in [-1, 0, 1] {
                        let k = LodKey::new(l, k.pos + face.normal() * shift);
                        let class = src.classify(k);
                        if class == NodeClass::Mixed {
                            continue;
                        }
                        src.fill(l, chunk_cells(k), &mut cells, &|| false).unwrap();
                        let p = src.palette(face);
                        let translucent = [
                            p.water,
                            p.leaves,
                            p.leaves_birch,
                            p.leaves_spruce,
                            p.leaves_cherry,
                        ];
                        if class == NodeClass::Opaque {
                            proofs[0] += 1;
                            assert!(
                                cells
                                    .iter()
                                    .all(|v| !v.is_air() && !translucent.contains(v)),
                                "{k:?}"
                            );
                        } else {
                            proofs[1] += 1;
                            assert!(cells.iter().all(|v| v.is_air()), "{k:?}");
                        }
                    }
                }
            }
        }
        assert!(proofs.into_iter().all(|n| n > 40));
    }

    #[test]
    fn far_crowns_do_not_cost_a_root_cell_of_core() {
        let src = trials::heimat().render_cover();
        assert!(src.shape.core.max.x - src.cube.grid_offset >= 20_000);
    }

    #[test]
    fn earlier_cover_is_independent_of_previous_snapshot() {
        let src = trials::heimat();
        let earlier = src.cover_from_three();
        let through_default = src.render_cover().cover_from_three();
        assert!(through_default.covers(3));
        assert_eq!(earlier.id, through_default.id);
        assert_eq!(earlier.id, earlier.render_cover().id);
    }

    #[test]
    fn edge_rolloff_preserves_ridges_inland() {
        let mut src = trials::heimat();
        // Isolate the original shoulder multiplication before crest uplift.
        src.def.noise.crest_m = 0.;
        let r = src.frame.half_edge();
        let points = [DVec3::splat(r), DVec3::new(r, 0., r), DVec3::new(0., 0., r)];
        src.def.noise.edge_m = 0.;
        let original = points.map(|p| src.height(0, p));
        src.def.noise.edge_m = 2048.;
        src.def.noise.edge_share = [0.35, 0.02];
        for ((p, h), factor) in points.into_iter().zip(original).zip([0.02, 0.35, 1.]) {
            let actual = src.height(0, p);
            assert!((actual - h * factor).abs() < 1e-8);
            let i = src.interval(0, 0, Footprint::point(p));
            assert!(i.0 <= actual && actual <= i.1);
        }
    }

    #[test]
    fn classify_buried_wedge_without_sampling() {
        let mut d = trials::previous_relief().def;
        d.macro_form.datum = 480.;
        d.macro_form.hills = 20.;
        let src = trials::build(14159, trials::HOME, d).render_cover();
        for pos in [IVec3::new(684, -600, -596), IVec3::new(684, -600, -600)] {
            let k = LodKey::new(0, pos);
            let mut cells = vec![BlockStateId::AIR; 32768];
            src.fill(0, chunk_cells(k), &mut cells, &|| false).unwrap();
            assert!(cells.iter().all(|c| *c == src.palette(Face::PosX).stone));
            assert_eq!(src.classify(k), NodeClass::Opaque);
        }
    }

    #[test]
    fn column_starts_match_the_scalar_owner_including_ties() {
        for offset in [-1365, -2, 0, 1, 1365] {
            let frame = CubeFrame::new(&CubeShape {
                grid_offset: offset,
                ..trials::HOME
            })
            .unwrap();
            for l in 0..=10 {
                let o = i64::from(offset) >> l;
                for face in Face::ALL {
                    for x in o - 6..=o + 6 {
                        for z in o - 6..=o + 6 {
                            let y = first_owned(frame, l, face, x, z);
                            let owner = |h| frame.owner(l, CubeFrame::to_lattice(face, [x, h, z]));
                            assert_eq!(owner(y), face);
                            assert_ne!(owner(y - 1), face);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wedge_and_owned_runs_match_independent_fills() {
        // A shared edge row may be needed on the other chart before
        // the generating face is visited. A singleton has no such reuse.
        for src in [
            trials::heimat().render_cover(),
            trials::cliff_dry().render_cover(),
        ] {
            for l in [3, 5, 9] {
                for x in [-20480, 20480] {
                    for z in [-20480, 20480] {
                        let centre = IVec3::new(x, 0, z) + IVec3::splat(src.cube.grid_offset);
                        let min = (centre >> l) - IVec3::splat(2);
                        let b = IAabb::from_min_size(min, IVec3::splat(5));
                        let mut cells = [BlockStateId::AIR; 125];
                        src.fill(l, b, &mut cells, &|| false).unwrap();
                        for (i, state) in cells.into_iter().enumerate() {
                            let i = i as i32;
                            let p = min + IVec3::new(i % 5, i / 25, i / 5 % 5);
                            let mut one = [BlockStateId::AIR];
                            src.fill(l, IAabb::from_min_size(p, IVec3::ONE), &mut one, &|| false)
                                .unwrap();
                            assert_eq!(one[0], state, "L{l} at {p}");
                        }
                    }
                }
            }
        }
    }
}
