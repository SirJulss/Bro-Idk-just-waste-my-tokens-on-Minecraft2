//! `cubeplanet:cube_hills` as a [`BaseSource`] (STREAMING.md §4.2–§4.7).

use std::sync::OnceLock;

use cp_core::block::BlockFlags;
use cp_core::coords::{CHUNK_SIZE, LodKey, MAX_LOD_LEVEL};
use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IAabb};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape, chunk_cells};

use super::bounds::{LevelBounds, surface_interval};
use super::field::{CubeChannel, CubeField, CubeHillsConfig, Ground, MIN_LOW_BOUND, slope};
use super::landmarks::{Landmark, Landmarks};
use super::shape::{CubeFrame, CubeShape};
use super::surface::{ColumnSpec, CubeColumn, CubeSurface, DEEPEST_LAYER, last_row_below};
use super::tint;
use super::trees::{
    FAR_CANOPY_RISE, FaceTrees, Placement, TREE_TOP, draws_small, far_canopy, trees_allowed,
};
use crate::config_hash::ConfigHasher;
use crate::error::WorldgenError;
use crate::palette::{TerrainPalette, is_opaque};
use crate::region::{Region, cell_size, checked_request};
use crate::trees::{
    CUBE_TREES, Canvas, FeatureKind, STRUCTURE_TREES, TREE_CANOPY_MAX_LEVEL, TREE_MAX_RADIUS,
    TREE_RASTER_MAX_LEVEL, Tree, TreePart, TreePlacer, close_canopy_columns,
};

/// The block states of the six faces of a cube body, in [`Face::index`] order.
///
/// cp-app builds them with `Registry::rotated(state, Orientation::from_up(face))`, so that grass
/// (`up6`) has its top and logs (`axis3`) their axis along the face normal; the cells a face owns
/// take that face's states. Every palette's [`TerrainPalette::key_hash`] enters the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CubePalettes {
    /// Palette per face, `faces[face.index()]`.
    pub faces: [TerrainPalette; 6],
}

impl CubePalettes {
    /// The same palette on every face (tests and bodies without oriented states).
    #[must_use]
    pub fn uniform(palette: TerrainPalette) -> Self {
        Self {
            faces: [palette; 6],
        }
    }

    /// Rejects the edit sentinel in every palette.
    pub(crate) fn validate(&self) -> Result<(), WorldgenError> {
        self.faces.iter().try_for_each(TerrainPalette::validate)
    }

    /// True when every ground state of every face (grass, dirt, stone, sand, gravel, snow,
    /// slate) is `OPAQUE` in `flags`.
    pub(crate) fn ground_opaque(&self, flags: &[BlockFlags]) -> bool {
        self.faces.iter().all(|p| {
            [p.grass, p.dirt, p.stone, p.sand, p.gravel, p.snow, p.slate]
                .iter()
                .all(|&state| is_opaque(flags, state))
        })
    }

    /// Appends the six key hashes in face order.
    pub(crate) fn hash_into(&self, hasher: &mut ConfigHasher) {
        for palette in &self.faces {
            hasher.u64(palette.key_hash);
        }
    }
}

/// The hull covers this much (m) above the highest ground: the tallest tree cell centre
/// ([`TREE_TOP`]), the far canopy and a margin (STREAMING.md §4.6: 26 m).
const HULL_FEATURES: f64 = 26.0;
/// A cell is Opaque by the interval only this far (m) below its lower bound (STREAMING.md §4.6).
const OPAQUE_MARGIN: f64 = 8.0;
/// Classification scans the columns of a chunk exactly up to this level (STREAMING.md §4.6).
const SCAN_MAX_LEVEL: u8 = 5;
/// The start point: the column centres searched lie on a grid of this many metres ...
const START_GRID: i64 = 8;
/// ... within this distance (m) of the face centre along both chart axes (the whole face on
/// smaller bodies), ...
const START_SEARCH_M: i64 = 4096;
/// ... the surface there lies within these heights (m) above the sea level (land) ...
const START_HEIGHTS: (f64, f64) = (4.0, 40.0);
/// ... and its level-0 slope below this.
const START_SLOPE: f64 = 0.25;

/// `cubeplanet:cube_hills`: the 41 km test body of E3 (STREAMING.md §4).
///
/// Every face carries one height field `H'_L(P)` of 3D noise channels at the column's point `P`
/// on the reference cube (continents, warped hills, warped ridged mountains under a mask,
/// detail; [`CubeHillsConfig`]), band-limited per level, lifted to the sea level within 128 m
/// of an edge (the land bridge). Dry crater terrain instead supports just the diagonal and
/// its inward neighbours and keeps the material of the underlying plains.
/// Ownership, charts and clamped columns follow the cube frame of
/// STREAMING.md §4.2 ([`CubeShape`]): a cell belongs to the face of the dominant axis of its
/// body position, and two faces evaluate the same `P` beyond their edge, so the ground is
/// watertight and bit-continuous across edges and corners by construction, with edges and
/// corners as exact 90° crests.
///
/// # Cells
/// The point rule on every level: a cell is ground iff its height `t` above its owner's
/// reference plane is below `H'_L` of its column; otherwise water iff `t` is below the sea level;
/// otherwise air; under the sea (`H'_L` below the sea level) the last cell below the sea level is
/// water in any case, so that shallow seas stay seas on the coarse levels
/// ([`CubeColumn`](super::surface::CubeColumn)). Ground columns are layered (grass over dirt over stone, sand on beaches and
/// shallow floors, gravel on deep floors, snow above the snow line on gentle slopes, stone or
/// slate on steep ones; the top ground cell always takes the surface layer). Trees stand on the
/// level-0 ground of their face up to level 3 (canopy stand-ins on levels 2–3, as the plane
/// hills draw them); from level 4 to the root level forests rise by up to 12 m as a far canopy
/// with the leaves of their species on top: like a surface layer, a forest column's top cell is
/// leaves even where the canopy is thinner than a cell. Landmarks (`landmarks: true`) are boxes
/// on `+Z` around the start point, drawn over the terrain; the plaza lies at least 1 m above the
/// sea and no lower than the ground of its footprint, the site above it is cleared to air on
/// every level, and the structure set stands on it as on the E1 structure field
/// ([`LandmarkKind::Plaza`](crate::LandmarkKind::Plaza)).
///
/// # Shape
/// The hull reaches 26 m above the highest ground of any level (trees, canopy) or the highest
/// landmark, plus 1 m. The core lies 1 m below the lowest ground of any level and, with the far
/// canopy, a whole cell of each canopy level below it (a forest column's leaves top cell can lie
/// that deep on coarse levels; leaves are not `OPAQUE`), and a whole cell of every level below
/// the sea level where ground lies under the sea (a sea column's last cell below the sea level
/// is water): on Heimat the core's faces lie 1,068 m below the reference surfaces, the hull's
/// 985 m above them.
///
/// # Cost
/// `fill` evaluates `H'` once per owned column of each owner's footprint and per neighbour of
/// one (for the slopes), once per distinct clamped point beyond an edge, polling `cancel` per
/// evaluated column; per owner it fills all air above the footprint's interval plus features
/// and all stone deep below it without evaluating a column. The mountains are evaluated only
/// under their mask.
///
/// # Planning
/// [`BaseSource::shape`] declares the core and the hull (O(1)); `classify` decides by the shape,
/// then (Mixed) by the landmarks, then by the interval of the owners' footprints, then (levels
/// ≤ 5) by an exact column scan that stops at the first column proving Mixed, and calls a chunk
/// that the plaza's clearing reaches Mixed unless it is Empty; `subtree_empty` by the hull and
/// the interval over every level from 0 to the key's.
#[derive(Clone, Debug)]
pub struct CubeHillsSource {
    identity: GeneratorIdentity,
    config: CubeHillsConfig,
    cube: CubeShape,
    frame: CubeFrame,
    field: CubeField,
    palettes: CubePalettes,
    ground_opaque: bool,
    bounds: LevelBounds,
    trees: Option<FaceTrees>,
    landmarks: Landmarks,
    /// The start point S: found when the landmarks need it, otherwise on the first request.
    start: OnceLock<(Face, f64, f64)>,
    shape: SourceShape,
    /// The body's octree root level: the far canopy's coarsest level.
    root_level: u8,
    /// E4 render snapshots only (L29). The original generator stays point sampled.
    cover_through: u8,
    /// Render snapshots of a body with an uneven far lattice only (UNIVERSUM L29).
    mirror: Option<FarMirror>,
}

/// The far canopy stands in for the trees from this level on (the level above the trees'
/// canopy stand-in) up to the root level.
const FAR_CANOPY_MIN_LEVEL: u8 = TREE_CANOPY_MAX_LEVEL + 1;

/// The far levels on which a body's six faces stand on the same planes (UNIVERSUM L29).
///
/// A body whose lattice centre `o` is not a multiple of the cell size has its first plane above
/// a positive face at another height than above a negative one: on Heimat +171 m against +85 m
/// on level 8 and +341 m on level 9. Since L29 a coarse cell covers everything it touches, so
/// the planes show as they are and the far body hangs over to one side. On the levels from
/// [`Self::MIN_LEVEL`] to [`Self::through`] the renderer therefore draws every plane above a
/// negative face [`Self::shift`] metres further in, at the height of a plane of the positive
/// faces, and the render source fills the cells for the planes as drawn. Only planes outside
/// the reference cube move, all of them by the same distance, so the cells stay boxes that meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FarMirror {
    offset: i64,
    limit: i64,
    through: u8,
}

impl FarMirror {
    /// The finest mirrored level (256 m cells). Below it the planes differ by at most 42 m.
    pub const MIN_LEVEL: u8 = 8;

    /// The mirror of the body `frame` whose levels up to `through` are covered and whose covered
    /// hull reaches `half` m from its centre; `None` where the planes agree anyway or where
    /// the move could leave the root set or pull a chunk border along.
    pub(crate) fn new(frame: &CubeFrame, through: u8, half: i64) -> Option<Self> {
        let cell = 1_i64 << Self::MIN_LEVEL;
        let offset = frame.offset();
        // The first plane at or above a negative face, as a distance from the lattice origin.
        let limit = (frame.half_edge_i() - offset).div_euclid(cell) * cell;
        let limit = if limit < frame.half_edge_i() - offset {
            limit + cell
        } else {
            limit
        };
        let mirror = Self {
            offset,
            limit,
            through,
        };
        let shift = mirror.largest_shift(through);
        let border = i64::from(CHUNK_SIZE) * cell;
        let fits = half + shift <= frame.root_extent() - offset.abs()
            && (1..=255).contains(&(limit / cell))
            && (limit + border - 1).div_euclid(border) * border > half + shift - offset;
        (shift > 0 && fits).then_some(mirror)
    }

    /// The coarsest mirrored level.
    #[must_use]
    pub fn through(&self) -> u8 {
        self.through
    }

    /// The planes at or below minus this many cells of [`Self::MIN_LEVEL`] move.
    #[must_use]
    pub fn limit_cells(&self) -> u8 {
        (self.limit >> Self::MIN_LEVEL) as u8
    }

    /// How far (m) `level` draws its planes above a negative face further in.
    #[must_use]
    pub fn shift(&self, level: u8) -> i32 {
        if (Self::MIN_LEVEL..=self.through).contains(&level) {
            (2 * self.offset).rem_euclid(1 << level) as i32
        } else {
            0
        }
    }

    /// The lattice coordinate (m) at which `level` draws its plane at `plane`.
    #[must_use]
    pub fn place(&self, level: u8, plane: i32) -> i32 {
        if i64::from(plane) <= -self.limit {
            plane + self.shift(level)
        } else {
            plane
        }
    }

    fn largest_shift(&self, max_level: u8) -> i64 {
        (Self::MIN_LEVEL..=max_level)
            .map(|level| i64::from(self.shift(level)))
            .max()
            .unwrap_or(0)
    }
}

impl CubeHillsSource {
    /// Identity key of this generator.
    pub const KEY: &'static str = "cubeplanet:cube_hills";
    /// Output version; bumped on every change of the generated cells. 2: the plaza lies dry and
    /// open (at least 1 m above the sea, its site cleared) with the structure set on the 8 m
    /// grid. 3: a column under the sea keeps its top cell below the sea level as water on every
    /// level (beauty review E3, round 1: shallow seas drained on the coarse levels). 4: every
    /// face has its own climate. 5: the boreal and the cold face grow spruce from the coast
    /// on, and bare rock lies in strata of stone and slate (beauty review E3, round 3). 6: the
    /// ground near the edges is shaped anew (a varying land bridge, a dike, a height cap),
    /// bushes and boulders stand between the trees, and the strata dip and vary (round 4).
    /// 7: beaches reach as high as the place and its climate say, with shingle on steep shores
    /// and gravel and stone near an edge; the far canopy frays at its rims and its top
    /// breaks into clumps; bushes are humps and tufts instead of boxes (round 5).
    /// 8: on the canopy levels (2 and 3) a crown keeps its own shapes grown by half a cell
    /// instead of the compact stand-in, so its top lies at the lattice plane above the crown's
    /// own top on every level (gate A10: the stand-ins of levels 2 and 3 ended up to a whole
    /// coarse cell apart), and it is closed down to the ground (gate A1: the sky showed under
    /// the floating far crowns, enclosed by them and the ground; acceptance round 2).
    pub const VERSION: u32 = 8;

    /// The body `shape` with the field of `config` for the world seed `seed`
    /// (`CubeDef.generator_seed`), the states of `palettes` and the flag table `flags` of the
    /// registry the palettes' ids come from (it decides which states are `OPAQUE`).
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] for a parameter out of range, an invalid shape, a palette
    /// with [`BlockStateId::UNCHANGED`], a field whose lower bound lies below −128 m (the land
    /// bridge would not close the edges), a hull that does not fit the root set
    /// (`R + |o| + hull top ≥ E`) or landmarks that do not fit the face.
    pub fn new(
        seed: u64,
        shape: CubeShape,
        config: CubeHillsConfig,
        palettes: CubePalettes,
        flags: &[BlockFlags],
    ) -> Result<Self, WorldgenError> {
        config.validate()?;
        palettes.validate()?;
        let frame = CubeFrame::new(&shape)?;
        let identity = GeneratorIdentity {
            key: Self::KEY.to_owned(),
            version: Self::VERSION,
            seed,
            macro_hash: Self::parameter_hash(&shape, &config, &palettes),
        };
        let field = CubeField::new(seed, &config, shape.sea_level);
        let bounds = LevelBounds::new(&field);
        if bounds.lowest() < MIN_LOW_BOUND {
            return Err(WorldgenError::InvalidConfig(format!(
                "cube hills: the field reaches {:.1} m below the reference surface, below the \
                 land bridge's −128 m",
                bounds.lowest()
            )));
        }
        // Every cell centre the terrain, its water and its features fill on any level lies below
        // this height (m above the reference surface).
        let terrain_top = det::max(bounds.highest() + HULL_FEATURES, shape.sea_level);
        // The half size (m) of the hull below the height `top`, if it fits the root set.
        let hull_fits = |top: f64| {
            let hull_half = frame.half_edge() + top + 1.0;
            if hull_half + frame.offset().abs() as f64 >= frame.root_extent() as f64 {
                return Err(WorldgenError::InvalidConfig(format!(
                    "cube hills: the hull ({hull_half:.0} m from the centre) does not fit the root \
                     set of the {} m cube with grid offset {}",
                    shape.edge, shape.grid_offset
                )));
            }
            Ok(hull_half)
        };
        // The terrain alone must fit before the start point is searched for the landmarks.
        hull_fits(terrain_top)?;
        let (start, landmarks) = if config.landmarks {
            let (a, b) = find_start(&frame, &field);
            let column = [
                (a + frame.offset() as f64 - 0.5) as i64,
                (b + frame.offset() as f64 - 0.5) as i64,
            ];
            let landmarks = Landmarks::around(&frame, &field, column, terrain_top)?;
            (OnceLock::from((Face::PosZ, a, b)), landmarks)
        } else {
            (OnceLock::new(), Landmarks::none())
        };
        let hull_half = hull_fits(det::max(terrain_top, landmarks.top()))?;
        let ground_opaque = palettes.ground_opaque(flags)
            && (!field.dry_impacts || palettes.faces.iter().all(|p| is_opaque(flags, p.water)));
        let trees = (config.tree_density > 0.0)
            .then(|| FaceTrees::new(seed, config.tree_density, config.tree_edge_margin_m));
        let root_level = shape.root_level();
        // Core: every centre with ‖q‖∞ < R + H_lo − 1 is ground; and below the far canopy's
        // leaves, which take a forest column's top cell (up to a cell below the surface on the
        // canopy levels): strictly inside the box.
        let mut lowest_opaque = bounds.lowest();
        if config.far_canopy && trees.is_some() {
            for level in FAR_CANOPY_MIN_LEVEL..=root_level {
                lowest_opaque = det::min(lowest_opaque, bounds.lo(level) - cell_size(level));
            }
        }
        // ... and below the water that takes a sea column's last cell under the sea level: on
        // every level whose ground can lie under the sea, a whole cell below the sea level.
        for level in 0..=root_level {
            if bounds.lo(level) < frame.sea_level() {
                lowest_opaque = det::min(lowest_opaque, frame.sea_level() - cell_size(level));
            }
        }
        let core_half = (frame.half_edge() + lowest_opaque - 1.0).floor() as i64;
        let core = if ground_opaque && core_half > 0 {
            frame.centred_box(core_half)
        } else {
            IAabb::EMPTY
        };
        let hull = frame.centred_box(hull_half.ceil() as i64);
        log::debug!("cube hills source {identity:?}");
        Ok(Self {
            identity,
            config,
            cube: shape,
            frame,
            field,
            palettes,
            ground_opaque,
            bounds,
            trees,
            landmarks,
            start,
            shape: SourceShape { core, hull },
            root_level,
            cover_through: 0,
            mirror: None,
        })
    }

    /// Make a presentation-only source for distant columns (UNIVERSUM L29).
    /// The original source, its queries, all tree levels and the D19 roots stay unchanged.
    /// The separate cache identity prevents either mesh population reaching the other.
    #[must_use]
    pub fn render_cover(&self) -> impl BaseSource + use<> {
        self.covered()
    }

    fn covered(&self) -> Self {
        let mut view = self.clone();
        if let Some((last, half)) = self.cover_extent() {
            view.cover_through = last;
            view.identity.macro_hash = cp_core::hash::hash_combine(
                self.identity.macro_hash,
                cp_core::hash::hash_str("cubeplanet:render-cover-4"),
            );
            view.mirror = FarMirror::new(&self.frame, last, half);
            let mut lift = 0;
            if let Some(mirror) = view.mirror {
                lift = mirror.largest_shift(last);
                view.identity.macro_hash = cp_core::hash::hash_combine(
                    view.identity.macro_hash,
                    cp_core::hash::hash_str("cubeplanet:far-mirror-1"),
                );
            }
            // A covered column can reach half a cell higher than the fine field's highest
            // centre. Never expand past the octree's root box.
            view.shape.hull = self.frame.centred_box(half + lift);
        }
        view
    }

    /// The planes that [`Self::render_cover`]'s cells on the far levels are drawn at, if they are
    /// not the lattice's own. The renderer must draw that source with them.
    #[must_use]
    pub fn far_mirror(&self) -> Option<FarMirror> {
        let (last, half) = self.cover_extent()?;
        FarMirror::new(&self.frame, last, half)
    }

    /// The coarsest covered level and the half size (m) of the hull with its cover.
    fn cover_extent(&self) -> Option<(u8, i64)> {
        let half = i64::from(self.shape.hull.max.x) - self.frame.offset();
        let limit = self.frame.root_extent() - self.frame.offset().abs();
        // Keep the original representation on any level for which the
        // enlarged support would cross the root set.
        (FAR_CANOPY_MIN_LEVEL..self.root_level)
            .rev()
            .map(|level| (level, half + (1_i64 << (level - 1))))
            .find(|&(_, reach)| reach <= limit)
    }

    fn covers(&self, level: u8) -> bool {
        (FAR_CANOPY_MIN_LEVEL..=self.cover_through).contains(&level)
    }

    /// How far (m) the rows of `face` on `level` are drawn below their lattice planes.
    fn lift(&self, level: u8, face: Face) -> f64 {
        match self.mirror {
            Some(mirror) if face.is_negative() => f64::from(mirror.shift(level)),
            _ => 0.0,
        }
    }

    /// The chart coordinates (m) between which `level` draws the lattice cell `k` of one axis.
    fn drawn_span(&self, level: u8, k: i64) -> (f64, f64) {
        let at = |k: i64| {
            let plane = k << level;
            let drawn = match (self.mirror, i32::try_from(plane)) {
                (Some(mirror), Ok(plane)) => i64::from(mirror.place(level, plane)),
                _ => plane,
            };
            (drawn - self.frame.offset()) as f64
        };
        (at(k), at(k + 1))
    }

    /// The largest displacement of the row threshold for the covered levels of a subtree.
    fn cover_margin(&self, max_level: u8) -> f64 {
        let level = max_level.min(self.cover_through);
        if self.covers(level) {
            0.5 * cell_size(level)
        } else {
            0.0
        }
    }

    /// `macro_hash`: the body shape, every parameter in declaration order and the six palette
    /// key hashes, as fixed-width little-endian values.
    fn parameter_hash(shape: &CubeShape, config: &CubeHillsConfig, palettes: &CubePalettes) -> u64 {
        let mut hasher = ConfigHasher::new(Self::KEY);
        hasher
            .u32(shape.edge)
            .i32(shape.grid_offset)
            .f64(shape.sea_level);
        let channel = |hasher: &mut ConfigHasher, c: &CubeChannel| {
            hasher.f64(c.wavelength_m).u32(c.octaves).f64(c.amplitude_m);
        };
        hasher.f64(config.relief_scale);
        channel(&mut hasher, &config.continents);
        hasher.f64(config.continent_offset_m);
        channel(&mut hasher, &config.hills);
        channel(&mut hasher, &config.mountains);
        let mask = &config.mountain_mask;
        hasher
            .f64(mask.wavelength_m)
            .u32(mask.octaves)
            .f64(mask.from)
            .f64(mask.to);
        channel(&mut hasher, &config.detail);
        channel(&mut hasher, &config.warp);
        hasher
            .f64(config.land_bridge_inner_m)
            .f64(config.land_bridge_outer_m)
            .f64(config.snow_line_m)
            .f64(config.snow_line_variation_m)
            .f64(config.tree_density)
            .f64(config.tree_edge_margin_m)
            .u32(u32::from(config.far_canopy))
            .u32(u32::from(config.landmarks));
        // Bodies without craters keep the identity of their stored worlds.
        if config.craters > 0.0 {
            hasher.f64(config.craters);
            if shape.sea_level <= MIN_LOW_BOUND {
                // Dry impacts have their own output revision. Keep all older identities.
                hasher.u32(1);
            }
        }
        palettes.hash_into(&mut hasher);
        hasher.finish()
    }

    /// The parameters.
    #[must_use]
    pub fn config(&self) -> &CubeHillsConfig {
        &self.config
    }

    /// The body.
    #[must_use]
    pub fn cube(&self) -> CubeShape {
        self.cube
    }

    /// The block states of the faces.
    #[must_use]
    pub fn palettes(&self) -> &CubePalettes {
        &self.palettes
    }

    /// `H'` at level 0 (m above the reference surface) of the column at the chart coordinates
    /// `(a, b)` (m, body frame) of `face`; coordinates beyond an edge use the edge point.
    #[must_use]
    pub fn surface_height(&self, face: Face, a: f64, b: f64) -> f64 {
        self.surface_height_at(0, face, a, b)
    }

    /// The deepest ground (m above the reference surface) that can lie open to the sky: no ground
    /// is deeper on a world without a sea, and elsewhere the sea covers what is.
    #[must_use]
    pub fn deepest_open_ground(&self) -> f64 {
        if self.field.dry_impacts {
            MIN_LOW_BOUND
        } else {
            self.frame.sea_level()
        }
    }

    /// `H'_L` (m) of `level`'s band-limited field at the chart coordinates `(a, b)` of `face`:
    /// a cell of `level` in that column is ground iff its height above the reference plane is
    /// below it. Faces that share an edge or a corner return the same bits there.
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[must_use]
    pub fn surface_height_at(&self, level: u8, face: Face, a: f64, b: f64) -> f64 {
        assert!(level <= MAX_LOD_LEVEL, "level {level} out of range");
        let (p, delta) = self.frame.column_point(face, a, b);
        self.field.surface(level, p, delta)
    }

    /// The face that owns the lattice point `lattice` (m): the dominant axis of
    /// `lattice − grid_offset`.
    #[must_use]
    pub fn face_of(&self, lattice: DVec3) -> Face {
        self.frame.owner_of_point(lattice)
    }

    /// The start point S: the land column nearest the `+Z` face centre (on an 8 m grid of
    /// column centres within 4,096 m of it along both chart axes) whose level-0 surface lies 4
    /// to 40 m above the sea level with a slope below 0.25; its face and chart coordinates
    /// `(a, b)` (m). The face centre when no such column exists.
    ///
    /// Found when the source is built with landmarks (they stand around it), otherwise on the
    /// first call (up to about 10⁶ columns of the field; about 0.1 s on Heimat).
    #[must_use]
    pub fn start_point(&self) -> (Face, f64, f64) {
        *self.start.get_or_init(|| {
            let (a, b) = find_start(&self.frame, &self.field);
            (Face::PosZ, a, b)
        })
    }

    /// The ground-map channels (`cp_render` `GroundMap` texel, STREAMING.md §6.8) of the place
    /// `(a, b)` (m) of `face`: r = dryness of the region (0 lush, 128 neither, 255 dry), g =
    /// canopy (share of the ground under crowns, 0–255), b = how alpine (0 well below the snow
    /// line, 255 at or above it), a = 255. Sampled from the field band-limited to 64 m cells, the
    /// texel of the face ground maps; about one column of level 6 per call.
    #[must_use]
    pub fn tint(&self, face: Face, a: f64, b: f64) -> [u8; 4] {
        tint::tint(
            &self.field,
            &self.frame,
            self.config.tree_edge_margin_m,
            face,
            a,
            b,
        )
    }

    /// The landmarks (empty unless the config asks for them).
    #[must_use]
    pub fn landmarks(&self) -> &[Landmark] {
        self.landmarks.list()
    }

    /// Bounds `(low, high)` (m above the reference surface) of `H'` of `level` over the whole
    /// cube (analytic, with a margin of 10⁻⁶ m). At relief 1 about −74 m and +958 m on level 0.
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[must_use]
    pub fn height_bounds(&self, level: u8) -> (f64, f64) {
        (self.bounds.lo(level), self.bounds.hi(level))
    }

    /// A conservative interval `(lo, hi)` (m) of `H'_L` of `level` over the chart rectangle
    /// `a × b` (m) of `face`, O(octaves).
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[must_use]
    pub fn height_interval(&self, level: u8, face: Face, a: [f64; 2], b: [f64; 2]) -> (f64, f64) {
        assert!(level <= MAX_LOD_LEVEL, "level {level} out of range");
        surface_interval(&self.field, &self.frame, face, (level, level), a, b)
    }

    /// The interval of the footprint of the face-local box `local` (cells of `level`): the
    /// columns' centres, for the levels `levels`.
    fn footprint_interval(
        &self,
        face: Face,
        local: &Region,
        level: u8,
        levels: (u8, u8),
    ) -> (f64, f64) {
        let a = [
            self.frame.body(level, local.min[0]),
            self.frame.body(level, local.max[0] - 1),
        ];
        let b = [
            self.frame.body(level, local.min[2]),
            self.frame.body(level, local.max[2] - 1),
        ];
        if self.covers(level) {
            // Include the corner probes even on a request for just one column.
            // A mirrored cell is drawn further in, never further out.
            let d = cell_size(level) * 0.5;
            return surface_interval(
                &self.field,
                &self.frame,
                face,
                (0, level),
                [a[0] - d, self.drawn_span(level, local.max[0] - 1).1],
                [b[0] - d, self.drawn_span(level, local.max[2] - 1).1],
            );
        }
        surface_interval(&self.field, &self.frame, face, levels, a, b)
    }

    /// The highest cell centre (m above the reference plane) a landscape tree of `face` may put
    /// into the face-local box `local` (cells of `level ≤ 3`), or `None` without trees.
    fn tree_top(&self, face: Face, level: u8, local: &Region) -> Option<f64> {
        if level > TREE_CANOPY_MAX_LEVEL {
            return None;
        }
        self.trees_top_in(face, TreePlacer::window(level, local))
    }

    /// The highest cell centre (m above the reference plane) on any level of a landscape tree
    /// of `face` whose trunk column lies in the face-local voxel window `(x, z)`, or `None`
    /// without trees: the level-0 interval of the window plus [`TREE_TOP`].
    fn trees_top_in(&self, face: Face, (x, z): ([i64; 2], [i64; 2])) -> Option<f64> {
        self.trees.as_ref()?;
        let a = [self.frame.body(0, x[0]), self.frame.body(0, x[1] - 1)];
        let b = [self.frame.body(0, z[0]), self.frame.body(0, z[1] - 1)];
        let (_, hi) = surface_interval(&self.field, &self.frame, face, (0, 0), a, b);
        Some(hi + TREE_TOP)
    }

    /// The highest point (m above the reference plane) below which every non-ground cell of the
    /// face-local box `local` of `level` that is not water or a landmark lies: the far canopy on
    /// the levels above the trees, the trees on theirs, given the footprint's upper bound `hi`.
    fn open_top(&self, face: Face, level: u8, local: &Region, hi: f64) -> f64 {
        let canopy = if self.far_canopy(level) {
            hi + FAR_CANOPY_RISE
        } else {
            hi
        };
        let trees = self
            .tree_top(face, level, local)
            .unwrap_or(f64::NEG_INFINITY);
        let pad = if self.covers(level) {
            self.cover_margin(level) + self.lift(level, face)
        } else {
            0.0
        };
        det::max(det::max(canopy, trees), self.frame.sea_level()) + pad
    }

    /// Whether `level` draws the far canopy: forests of a source with trees, from the level
    /// above the trees' canopy stand-in up to the root level (STREAMING.md §4.5).
    fn far_canopy(&self, level: u8) -> bool {
        self.config.far_canopy
            && self.trees.is_some()
            && (FAR_CANOPY_MIN_LEVEL..=self.root_level).contains(&level)
    }

    /// How far (m) below the column surfaces' lower bound the highest cell of `level` must lie
    /// to be `OPAQUE` for sure: the interval margin and a whole cell (a forest column's top cell
    /// takes the canopy's leaves on the far canopy's levels, a sea column's last cell below the
    /// sea level is water on every level; neither is opaque).
    fn opaque_depth(&self, level: u8) -> f64 {
        det::max(OPAQUE_MARGIN, cell_size(level))
    }

    /// The lowest owned row of the column `(x, z)` of `face` within the rows `[h0, h1)` of
    /// `level` (owned rows reach from it upwards: the owner cone grows with the height), `h1`
    /// when the face owns none of them.
    fn owned_from(&self, level: u8, face: Face, (x, z): (i64, i64), [h0, h1]: [i64; 2]) -> i64 {
        let owned = |h: i64| {
            self.frame
                .owner(level, CubeFrame::to_lattice(face, [x, h, z]))
                == face
        };
        let (mut lo, mut hi) = (h0, h1);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if owned(mid) {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    }

    /// A fine probe for a distant column. Sub-cell ejecta fade out before the cover levels.
    fn crest_height(&self, face: Face, a: f64, b: f64) -> f64 {
        let (p, delta) = self.frame.column_point(face, a, b);
        self.field.sample(0, p, delta, false).height
    }

    // Only the occupied row matters. The search order and the early
    // exit are shared by the filling and classification paths.
    fn refine_crest(
        &self,
        level: u8,
        face: Face,
        (x, z): (i64, i64),
        (low, mut top): (f64, f64),
        cancel: &dyn Fn() -> bool,
    ) -> Result<f64, Cancelled> {
        let frame = &self.frame;
        let steps = if level >= 7 { 2_usize } else { 1 };
        // A ridge between probes matters only if it crosses a
        // row plane. Refine near that plane, in local coordinates
        // independent of the requested rectangle. Stop as soon
        // as the extra row is supported by an actual sample.
        let size = cell_size(level);
        let reference = frame.reference(face) as f64 + self.lift(level, face);
        let plane =
            ((reference + det::max(top, frame.sea_level())) / size).ceil() * size - reference;
        // Include steep slopes whose corners can sit well below
        // the crest, even when the remaining distance is large.
        let uncertainty = det::max(size / (8 * steps) as f64, (top - low) * 0.5);
        if plane - top <= uncertainty {
            let (a, b) = (self.drawn_span(level, x), self.drawn_span(level, z));
            let sub = |(from, to): (f64, f64)| (to - from) / (steps * 2) as f64;
            'refine: for dz in 0..=steps * 2 {
                if cancel() {
                    return Err(Cancelled);
                }
                for dx in 0..=steps * 2 {
                    if (dx | dz) & 1 == 0 {
                        continue;
                    }
                    top = det::max(
                        top,
                        self.crest_height(face, a.0 + dx as f64 * sub(a), b.0 + dz as f64 * sub(b)),
                    );
                    if top > plane {
                        break 'refine;
                    }
                }
            }
        }
        // The rim of a small crater can stand between all of these probes. The cell takes the row
        // that it may reach, or a distant crater's edge would show a hole.
        if top <= plane {
            let (a, b) = (self.drawn_span(level, x), self.drawn_span(level, z));
            let (centre, _) = frame.column_point(face, 0.5 * (a.0 + a.1), 0.5 * (b.0 + b.1));
            let hidden =
                self.field
                    .craters
                    .hidden_rim(centre, 0.75 * size, size / (2 * steps) as f64);
            if hidden > 0.0 && plane - top < hidden {
                top = plane + 1.0e-3;
            }
        }
        Ok(top)
    }

    /// Whether ground up to `crest` (m above the reference plane) in a covered column of `level`
    /// rises above the cell that holds the sea level.
    fn rises_over_sea(&self, level: u8, face: Face, crest: f64, pad: f64) -> bool {
        let reference = self.frame.reference(face);
        last_row_below(level, reference, crest + pad)
            > last_row_below(level, reference, self.frame.sea_level() + pad)
    }

    /// The column of `face` at `(x, z)` of `level` with the neighbour heights `[−u, +u, −v, +v]`.
    ///
    /// `sample` is the level's own surface at the column's centre, `crest` the highest ground
    /// that the column has to cover (`height` itself where the level is not covered). The crest
    /// only says how high the column stands. What it is made of, and whether it is land or sea,
    /// follows `height` as on the point sampled levels: a cell is sea where the ground at its
    /// highest point reaches out of the water, but its middle does not. Taking the crest for both
    /// turned every cell that a shore touches into land (13 to 25 % of Heimat's faces on levels 8
    /// and 9), frayed the coasts and lifted the beaches into grass.
    fn column(
        &self,
        level: u8,
        face: Face,
        (x, z): (i64, i64),
        (sample, crest): (Ground, f64),
        around: [Ground; 4],
    ) -> CubeColumn {
        let frame = &self.frame;
        let palette = &self.palettes.faces[face.index()];
        let (a, b) = frame.column_coords(level, x, z);
        let (p, delta) = frame.column_point(face, a, b);
        let sea = frame.sea_level();
        let height = sample.height;
        let gradient = slope(around.map(|s| s.height), cell_size(level));
        // The lowest point of a distant cell, rather than its centre, decides
        // coverage. Offset every row threshold equally so that layers stay ordered.
        let pad = if self.covers(level) {
            self.cover_margin(level) + self.lift(level, face)
        } else {
            0.0
        };
        // The water cell that holds the sea level covers the ground that rises out of it by less
        // than the rest of the cell. Only ground above that cell still needs one of its own.
        let (height, crest) = if height >= sea {
            (height, crest)
        } else if self.covers(level) && self.rises_over_sea(level, face, crest, pad) {
            (crest, crest)
        } else {
            (height, height)
        };
        let (surface, layers, base) = if self.field.dry_impacts {
            let plain_slope = slope(around.map(|s| s.plain), cell_size(level));
            let state = super::surface::dry_material(
                self.identity.seed,
                p,
                delta,
                sample,
                (plain_slope, gradient),
                palette,
            );
            (
                CubeSurface::Stone,
                [(state, DEEPEST_LAYER); 2],
                palette.stone,
            )
        } else {
            let surface = CubeSurface::of(&self.field, p, delta, height, gradient, sea);
            let (layers, base) = surface.layers(palette);
            (surface, layers, base)
        };
        let canopy = if self.far_canopy(level) {
            let margin = self.config.tree_edge_margin_m;
            let allowed = trees_allowed(margin, sea, delta, height, gradient, surface);
            far_canopy(&self.field, palette, p, height, allowed).map(|(top, state)| {
                // The canopy stands on the ground that the column covers.
                let top = top + (crest - height);
                // At the hand-over from tree meshes keep at least half the last
                // canopy cell of height wherever a far crown already exists.
                let top = if self.covers(level) && level == FAR_CANOPY_MIN_LEVEL {
                    det::max(top, crest + 0.5 * cell_size(TREE_CANOPY_MAX_LEVEL))
                } else {
                    top
                };
                (top, state)
            })
        } else {
            None
        };
        CubeColumn::new(&ColumnSpec {
            level,
            reference: frame.reference(face),
            surface: crest + pad,
            layers,
            base,
            sea: sea + pad,
            water: palette.water,
            canopy: canopy.map(|(top, state)| (top + pad, state)),
        })
    }

    /// Fills the cells of `region` that `face` owns (all of them when `single`).
    fn fill_owner(
        &self,
        level: u8,
        region: &Region,
        face: Face,
        single: bool,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let frame = &self.frame;
        // A far Kiesel chunk can extend kilometres beyond a corner. There the clamped
        // surface is often near a row plane, triggering five extra crater probes per
        // column. Clip to the declared hull before probing, retaining the original
        // request's strides and the full neighbour ring for slopes.
        let mut local = CubeFrame::local_box(face, region);
        if self.field.dry_impacts && self.covers(level) {
            let hull = Region::from_aabb(self.shape.hull);
            let (lo, hi) = crate::region::cells_overlapping(level, hull.min[0], hull.max[0]);
            let clip = CubeFrame::local_box(face, &Region::new([lo; 3], [hi; 3]));
            let Some(inside) = local.intersection(&clip) else {
                return Ok(());
            };
            local = inside;
        }
        let [x0, h0, z0] = local.min;
        let [x1, h1, z1] = local.max;
        let (nx, nz) = (local.extent(0), local.extent(2));
        let writer = Writer::new(face, region);
        // Owned rows per column: all of them for a single owner.
        let mut owned = Vec::with_capacity(nx * nz);
        for z in z0..z1 {
            for x in x0..x1 {
                owned.push(if single {
                    h0
                } else {
                    self.owned_from(level, face, (x, z), [h0, h1])
                });
            }
        }
        if owned.iter().all(|&from| from >= h1) {
            return Ok(());
        }
        // Fast paths from the footprint's interval.
        let (lo, hi) = self.footprint_interval(face, &local, level, (level, level));
        let t_low = frame.height_of(level, face, h0);
        let t_high = frame.height_of(level, face, h1 - 1);
        if t_low >= self.open_top(face, level, &local, hi) {
            // Every owned cell lies above the ground, the water and the features: air.
            return Ok(());
        }
        let palette = &self.palettes.faces[face.index()];
        if self.ground_opaque_rows(level, t_high, lo) {
            writer.fill_owned(&local, &owned, nx, out, |_| palette.stone);
            return Ok(());
        }
        // Column-first: one height per owned column of the footprint and per neighbour of one
        // (the slopes); where another face owns a whole column (edges, corners) neither it nor
        // its ring is evaluated unless an owned column needs it.
        let width = nx + 2;
        let mut needed = vec![false; width * (nz + 2)];
        for j in 0..nz {
            for i in 0..nx {
                if owned[j * nx + i] < h1 {
                    for (di, dj) in [(1, 1), (0, 1), (2, 1), (1, 0), (1, 2)] {
                        needed[(j + dj) * width + i + di] = true;
                    }
                }
            }
        }
        // Columns beyond an edge share the clamped point `P` (and `δ`) of their neighbour
        // towards the edge, and so its height: each distinct point is evaluated once. Columns
        // that are not needed keep a NaN height that is never read.
        let r = frame.half_edge();
        let clamped = |k: i64| det::clamp(frame.body(level, k), -r, r).to_bits();
        let missing = Ground {
            height: f64::NAN,
            ..Ground::default()
        };
        let mut heights = vec![missing; width * (nz + 2)];
        for (k, z) in (z0 - 1..z1 + 1).enumerate() {
            let same_b = k > 0 && clamped(z) == clamped(z - 1);
            for (i, x) in (x0 - 1..x1 + 1).enumerate() {
                let index = k * width + i;
                if !needed[index] {
                    continue;
                }
                if i > 0 && !heights[index - 1].height.is_nan() && clamped(x) == clamped(x - 1) {
                    heights[index] = heights[index - 1];
                    continue;
                }
                if same_b && !heights[index - width].height.is_nan() {
                    heights[index] = heights[index - width];
                    continue;
                }
                if cancel() {
                    return Err(Cancelled);
                }
                let (a, b) = frame.column_coords(level, x, z);
                let (p, delta) = frame.column_point(face, a, b);
                heights[index] = self.field.sample(level, p, delta, true);
            }
        }
        // The column of a footprint column without an owned row: a placeholder never read.
        let placeholder = CubeColumn::new(&ColumnSpec {
            level,
            reference: frame.reference(face),
            surface: 0.0,
            layers: [(palette.stone, 0.0); 2],
            base: palette.stone,
            sea: frame.sea_level(),
            water: palette.water,
            canopy: None,
        });
        // A far column represents a footprint, not just its middle. Share fine
        // corner samples across columns. Including the same lattice boundaries on
        // both sides of a chunk makes a slice agree with the whole chunk.
        let steps = if level >= 7 { 2 } else { 1 };
        let stride = nx * steps + 1;
        let mut samples = Vec::new();
        if self.covers(level) {
            let probe = |start: i64, i: usize| {
                let (from, to) = self.drawn_span(level, start + (i / steps) as i64);
                from + (to - from) * (i % steps) as f64 / steps as f64
            };
            samples.reserve(stride * (nz * steps + 1));
            for j in 0..=nz * steps {
                for i in 0..stride {
                    if cancel() {
                        return Err(Cancelled);
                    }
                    samples.push(self.crest_height(face, probe(x0, i), probe(z0, j)));
                }
            }
        }
        let mut columns = Vec::with_capacity(nx * nz);
        for (j, z) in (z0..z1).enumerate() {
            for (i, x) in (x0..x1).enumerate() {
                if owned[j * nx + i] >= h1 {
                    columns.push(placeholder);
                    continue;
                }
                let at = |di: usize, dj: usize| heights[(j + dj) * width + i + di];
                let mut top = at(1, 1).height;
                if !samples.is_empty() {
                    let mut low = top;
                    let k = (j * stride + i) * steps;
                    for row in 0..=steps {
                        let start = k + row * stride;
                        for &height in &samples[start..=start + steps] {
                            low = det::min(low, height);
                            top = det::max(top, height);
                        }
                    }
                    top = self.refine_crest(level, face, (x, z), (low, top), cancel)?;
                }
                columns.push(self.column(
                    level,
                    face,
                    (x, z),
                    (at(1, 1), top),
                    [at(0, 1), at(2, 1), at(1, 0), at(1, 2)],
                ));
            }
        }
        writer.fill_owned(&local, &owned, nx, out, |(column, h)| {
            columns[column].state(h)
        });
        // Trees (levels 0–3), into cells the terrain leaves open. (The structure tree is drawn
        // with the landmarks, after the terrain of every owner.)
        if level > TREE_CANOPY_MAX_LEVEL {
            return Ok(());
        }
        let Some(placer) = &self.trees else {
            return Ok(());
        };
        let place = Placement {
            field: &self.field,
            frame,
            exclusions: self.landmarks.exclusions(),
        };
        let window = TreePlacer::window(level, &local);
        // On the canopy levels the crowns are closed down to the ground: a crown above the
        // box draws into it too.
        let reach = canopy_reach(level, &local);
        let trees: Vec<Tree> = placer
            .trees_in(&place, face, window, draws_small(level), cancel)
            .ok_or(Cancelled)?
            .into_iter()
            .filter(|tree| draws_on(tree, level))
            .filter(|tree| TreePlacer::reaches(tree, level, CUBE_TREES, &reach))
            .collect();
        if trees.is_empty() {
            return Ok(());
        }
        // A tree cell is writable where the face owns it and the terrain left it open.
        let from: Vec<i64> = columns
            .iter()
            .zip(&owned)
            .map(|(column, &own)| column.open_from().max(own))
            .collect();
        let lowest = from.iter().copied().min().unwrap_or(h1).max(h0);
        if lowest >= h1 {
            return Ok(());
        }
        let canvas_region = Region::new([x0, lowest, z0], [x1, reach.max[1], z1]);
        let mut buffer = vec![BlockStateId::AIR; canvas_region.volume()];
        let open_from = |x: i64, z: i64| from[((z - z0) as usize) * nx + (x - x0) as usize];
        let writable = |x: i64, y: i64, z: i64| y >= open_from(x, z);
        {
            let mut canvas = Canvas {
                level,
                region: canvas_region,
                out: &mut buffer,
            };
            for part in CUBE_TREES.drawing_order(level) {
                for tree in &trees {
                    tree.draw(&mut canvas, CUBE_TREES, part, palette, writable);
                }
            }
            if closes_canopy(level) {
                close_canopy_columns(&mut canvas, open_from);
            }
        }
        writer.copy_drawn(&canvas_region, h1, &buffer, out);
        Ok(())
    }

    /// Draws the structure trees of the landmarks into the cells of `region` (cells of `level`,
    /// fill layout) that are air after the terrain, the clearing of the plaza's site and the
    /// boxes: crowns first, then the trunks over them (logs win, as on the E1 structure
    /// field).
    fn draw_structure_trees(&self, level: u8, region: &Region, out: &mut [BlockStateId]) {
        let Some(face) = self.landmarks.face() else {
            return;
        };
        let local = CubeFrame::local_box(face, region);
        let Some(canvas_region) = self
            .landmarks
            .trees()
            .iter()
            .filter_map(|tree| {
                tree.cell_box(level, STRUCTURE_TREES)
                    .and_then(|cells| cells.intersection(&local))
            })
            .reduce(|a, b| a.union(&b))
        else {
            return;
        };
        let palette = &self.palettes.faces[face.index()];
        let writer = Writer::new(face, region);
        let mut buffer = vec![BlockStateId::AIR; canvas_region.volume()];
        {
            let open = |x: i64, h: i64, z: i64| out[writer.index(x, h, z)].is_air();
            let mut canvas = Canvas {
                level,
                region: canvas_region,
                out: &mut buffer,
            };
            for part in [TreePart::Crown, TreePart::Trunk] {
                for tree in self.landmarks.trees() {
                    tree.draw(&mut canvas, STRUCTURE_TREES, part, palette, open);
                }
            }
        }
        writer.copy_drawn(&canvas_region, canvas_region.max[1], &buffer, out);
    }

    /// True when every cell whose centre lies at most `t_high` above the reference plane is
    /// stone, given the footprint's lower bound `lo`: below every layer, and the cell above each
    /// of them ground too.
    fn ground_opaque_rows(&self, level: u8, t_high: f64, lo: f64) -> bool {
        let size = cell_size(level);
        let sea = self.frame.sea_level();
        // A covered sea column reserves its last row for water. The material of
        // the seabed can thus move down to the row immediately below it. Only
        // skip the whole column when that row is outside the request too.
        t_high < lo - det::max(det::max(OPAQUE_MARGIN, DEEPEST_LAYER), size)
            && (!self.covers(level)
                || lo >= sea
                || t_high + 2.0 * size < sea + self.cover_margin(level))
    }

    /// The class of the cells `face` owns in the face-local box `local` (cells of `level`):
    /// `Some(Empty)` or `Some(Opaque)` when proven, `Some(Mixed)` when the scan proved it, `None`
    /// when undecided.
    fn classify_owner(
        &self,
        level: u8,
        face: Face,
        local: &Region,
        single: bool,
    ) -> Option<NodeClass> {
        let frame = &self.frame;
        let (lo, hi) = self.footprint_interval(face, local, level, (level, level));
        let t_low = frame.height_of(level, face, local.min[1]);
        let t_high = frame.height_of(level, face, local.max[1] - 1);
        let open_top = self.open_top(face, level, local, hi);
        if t_low >= open_top {
            return Some(NodeClass::Empty);
        }
        if self.ground_opaque && t_high < lo - self.opaque_depth(level) {
            return Some(NodeClass::Opaque);
        }
        if level > SCAN_MAX_LEVEL {
            return None;
        }
        let covered = self.covers(level);
        let pad = if covered {
            self.cover_margin(level)
        } else {
            0.
        };
        // The exact scan: per column the lowest and highest owned row.
        let [x0, h0, z0] = local.min;
        let [x1, h1, z1] = local.max;
        let (canopy, top_cell) = if self.far_canopy(level) {
            // A forest column's top cell is leaves: opaque only below another ground cell.
            (FAR_CANOPY_RISE, cell_size(level))
        } else {
            (0.0, 0.0)
        };
        let sea = frame.sea_level();
        let (mut may_be_empty, mut may_be_opaque) = (true, self.ground_opaque);
        for z in z0..z1 {
            for x in x0..x1 {
                let from = if single {
                    h0
                } else {
                    self.owned_from(level, face, (x, z), [h0, h1])
                };
                if from >= h1 {
                    continue;
                }
                let (a, b) = frame.column_coords(level, x, z);
                let (p, delta) = frame.column_point(face, a, b);
                let height = self.field.surface(level, p, delta);
                let low = frame.height_of(level, face, from);
                // Coverage only raises the ground. Its original sample is a
                // lower bound, sufficient to prove an opaque interior.
                may_be_empty &= low >= det::max(height + canopy, sea) + pad;
                may_be_opaque &= t_high + top_cell < height + pad
                    && (height >= sea || t_high + cell_size(level) < sea + pad);
                if may_be_empty && covered {
                    // The scanned levels use one interval per axis. All four
                    // corners and any refinement have to clear the lowest row.
                    debug_assert!(level < 7);
                    let mut bottom = height;
                    let mut crest = height;
                    for dz in [-pad, pad] {
                        for dx in [-pad, pad] {
                            let sample = self.crest_height(face, a + dx, b + dz);
                            bottom = det::min(bottom, sample);
                            crest = det::max(crest, sample);
                        }
                    }
                    let top = self
                        .refine_crest(level, face, (x, z), (bottom, crest), &|| false)
                        .ok()?;
                    may_be_empty &= low >= top + canopy + pad;
                }
                if !may_be_empty && !may_be_opaque {
                    return Some(NodeClass::Mixed);
                }
            }
        }
        if may_be_opaque {
            return Some(NodeClass::Opaque);
        }
        // Empty but for the trees: decided by the trees that reach the box.
        if let Some(top) = self.tree_top(face, level, local)
            && t_low < top
            && self.trees_reach(level, face, local)
        {
            return Some(NodeClass::Mixed);
        }
        Some(NodeClass::Empty)
    }

    /// True when a landscape tree of `face` draws (conservatively: its cell box meets) a cell of
    /// the face-local box `local` (cells of `level`).
    fn trees_reach(&self, level: u8, face: Face, local: &Region) -> bool {
        let Some(placer) = &self.trees else {
            return false;
        };
        let place = Placement {
            field: &self.field,
            frame: &self.frame,
            exclusions: self.landmarks.exclusions(),
        };
        let window = TreePlacer::window(level, local);
        placer
            .trees_in(&place, face, window, draws_small(level), &|| false)
            .is_none_or(|trees| {
                trees.iter().any(|tree| {
                    draws_on(tree, level)
                        && TreePlacer::reaches(tree, level, CUBE_TREES, &canopy_reach(level, local))
                })
            })
    }
}

/// Whether the crowns of `level` are closed down to the ground: the canopy levels, where a
/// crown has no trunk (`TreeStyle::closed_canopy` of [`CUBE_TREES`]).
fn closes_canopy(level: u8) -> bool {
    (TREE_RASTER_MAX_LEVEL + 1..=TREE_CANOPY_MAX_LEVEL).contains(&level)
}

/// The face-local box (cells of `level`) whose trees may draw into `local`: `local` itself,
/// and on the levels that close their crowns down to the ground also the rows above it up
/// to the highest crown of a column of the box (a crown reaches less than [`TREE_TOP`] m above
/// the level-0 ground at its trunk, and that ground lies within the box's rows or below them
/// wherever the column is open).
fn canopy_reach(level: u8, local: &Region) -> Region {
    if !closes_canopy(level) {
        return *local;
    }
    // TREE_TOP is a whole number of metres.
    let rows = ((TREE_TOP as i64) >> level) + 2;
    Region::new(local.min, [local.max[0], local.max[1] + rows, local.max[2]])
}

/// Whether the cube hills draw `feature` on `level` at all: boulders on level 0 only. A
/// boulder is rock like the ground, and grown by half a cell on level 1 (as the features'
/// crowns are) it stood two coarse cells above the downsampled ground, against the rule that
/// the ground of two levels agrees within one coarse cell (contract §5.1).
fn draws_on(feature: &Tree, level: u8) -> bool {
    level == 0 || !matches!(feature.kind, FeatureKind::Boulder(_))
}

/// Maps face-local cells of one face onto the fill layout of a lattice region.
struct Writer {
    /// Index offset per unit step of face-local x, h and z (h may step backwards).
    strides: [i64; 3],
    /// Index of the face-local cell `(0, 0, 0)` (may lie outside the region).
    origin: i64,
}

impl Writer {
    fn new(face: Face, region: &Region) -> Self {
        let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
        let (sx, sz) = (region.extent(0) as i64, region.extent(2) as i64);
        // Lattice strides of the fill layout: x fastest, then z, then y.
        let lattice = [1, sx * sz, sx];
        let negative = face.is_negative();
        // Lattice coordinate along n of row h: h, or −h − 1 on negative faces.
        let sn = if negative { -lattice[n] } else { lattice[n] };
        let n0 = if negative {
            -1 - region.min[n]
        } else {
            -region.min[n]
        };
        Self {
            strides: [lattice[u], sn, lattice[v]],
            origin: -region.min[u] * lattice[u] + n0 * lattice[n] - region.min[v] * lattice[v],
        }
    }

    #[inline]
    fn index(&self, x: i64, h: i64, z: i64) -> usize {
        // Callers pass cells of the region: the index is in range.
        (self.origin + x * self.strides[0] + h * self.strides[1] + z * self.strides[2]) as usize
    }

    /// Writes `state((column, h))` into every owned cell of the face-local box `local`
    /// (`owned[column]` is the column's lowest owned row; columns x fastest, `nx` per row).
    fn fill_owned(
        &self,
        local: &Region,
        owned: &[i64],
        nx: usize,
        out: &mut [BlockStateId],
        state: impl Fn((usize, i64)) -> BlockStateId,
    ) {
        let [x0, h0, z0] = local.min;
        let [x1, h1, z1] = local.max;
        for h in h0..h1 {
            for (j, z) in (z0..z1).enumerate() {
                for (i, x) in (x0..x1).enumerate() {
                    let column = j * nx + i;
                    if h >= owned[column] {
                        out[self.index(x, h, z)] = state((column, h));
                    }
                }
            }
        }
    }

    /// Copies the cells a canvas drew (everything but air) below the row `rows_end` into
    /// `out` (the canvas may reach above the region).
    fn copy_drawn(
        &self,
        canvas: &Region,
        rows_end: i64,
        buffer: &[BlockStateId],
        out: &mut [BlockStateId],
    ) {
        let mut cells = buffer.iter();
        for h in canvas.min[1]..canvas.max[1].min(rows_end) {
            for z in canvas.min[2]..canvas.max[2] {
                for x in canvas.min[0]..canvas.max[0] {
                    if let Some(&state) = cells.next()
                        && !state.is_air()
                    {
                        out[self.index(x, h, z)] = state;
                    }
                }
            }
        }
    }
}

/// The rings of the start point search: the column centres `(8m + ½, 8n + ½)` m with
/// `max(|m|, |n|)` up to this many lie within [`START_SEARCH_M`] of the face centre (and on the
/// face).
fn start_rings(frame: &CubeFrame) -> i64 {
    frame.half_edge_i().min(START_SEARCH_M) / START_GRID
}

/// The start column on the `+Z` face: the nearest column centre `(8m + ½, 8n + ½)` m to the face
/// centre (ties to the smaller `(m, n)`, `max(|m|, |n|)` at most [`start_rings`]) with a surface
/// of 4 to 40 m above the sea level and a slope below 0.25.
fn find_start(frame: &CubeFrame, field: &CubeField) -> (f64, f64) {
    let face = Face::PosZ;
    let sea = frame.sea_level();
    let height = |a: f64, b: f64| {
        let (p, delta) = frame.column_point(face, a, b);
        field.surface(0, p, delta)
    };
    let suitable = |a: f64, b: f64| {
        let h = height(a, b) - sea;
        if !(START_HEIGHTS.0..=START_HEIGHTS.1).contains(&h) {
            return false;
        }
        let around = [
            height(a - 1.0, b),
            height(a + 1.0, b),
            height(a, b - 1.0),
            height(a, b + 1.0),
        ];
        slope(around, 1.0) < START_SLOPE
    };
    let rings = start_rings(frame);
    let coordinate = |m: i64| (m * START_GRID) as f64 + 0.5;
    let mut best: Option<(f64, i64, i64)> = None;
    let consider = |m: i64, n: i64, best: &mut Option<(f64, i64, i64)>| {
        let (a, b) = (coordinate(m), coordinate(n));
        let distance = a * a + b * b;
        let better =
            best.is_none_or(|(d, bm, bn)| distance < d || (distance == d && (m, n) < (bm, bn)));
        if better && suitable(a, b) {
            *best = Some((distance, m, n));
        }
    };
    for ring in 0..=rings {
        // Every column of ring `ring` lies at least `8 ring − ½` m from the centre.
        let nearest = (ring * START_GRID) as f64 - 1.0;
        if let Some((distance, _, _)) = best
            && nearest > 0.0
            && nearest * nearest > distance
        {
            break;
        }
        if ring == 0 {
            consider(0, 0, &mut best);
            continue;
        }
        for k in -ring..=ring {
            consider(k, -ring, &mut best);
            consider(k, ring, &mut best);
        }
        for k in -ring + 1..ring {
            consider(-ring, k, &mut best);
            consider(ring, k, &mut best);
        }
    }
    best.map_or((0.5, 0.5), |(_, m, n)| (coordinate(m), coordinate(n)))
}

impl BaseSource for CubeHillsSource {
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
        cp_core::profile_scope!("cube_hills.fill");
        let region = checked_request(level, region, out);
        out.fill(BlockStateId::AIR);
        if region.is_empty() {
            return Ok(());
        }
        let owners = self.frame.owners(level, &region);
        for face in owners.iter() {
            self.fill_owner(level, &region, face, owners.single, out, cancel)?;
        }
        if let Some(face) = self.landmarks.face() {
            self.landmarks
                .draw(level, &region, out, &self.palettes.faces[face.index()]);
            self.draw_structure_trees(level, &region, out);
        }
        Ok(())
    }

    fn classify(&self, key: LodKey) -> NodeClass {
        cp_core::profile_scope!("cube_hills.classify");
        if !key.is_valid() {
            return NodeClass::Mixed;
        }
        if let Some(class) = self.shape.class_of(key) {
            return class;
        }
        let level = key.level;
        let cells = Region::from_aabb(chunk_cells(key));
        if self.landmarks.meet(level, &cells) {
            return NodeClass::Mixed;
        }
        let owners = self.frame.owners(level, &cells);
        let mut class: Option<NodeClass> = None;
        for face in owners.iter() {
            let local = CubeFrame::local_box(face, &cells);
            let owner = self.classify_owner(level, face, &local, owners.single);
            class = match (class, owner) {
                (_, None | Some(NodeClass::Mixed)) => return NodeClass::Mixed,
                (None, owner) => owner,
                (Some(a), Some(b)) if a == b => Some(a),
                _ => return NodeClass::Mixed,
            };
        }
        match class {
            // The clearing of the plaza's site turns cells into air: only air stays what it is.
            Some(NodeClass::Empty) => NodeClass::Empty,
            Some(_) if self.landmarks.clears(level, &cells) => NodeClass::Mixed,
            class => class.unwrap_or(NodeClass::Mixed),
        }
    }

    fn subtree_empty(&self, key: LodKey) -> bool {
        if !key.is_valid() {
            return false;
        }
        if self.shape.subtree_empty(key) {
            return true;
        }
        // Every cell centre of the key and its descendants lies inside the key's voxel box, so
        // the box's level-0 cells stand for all of them.
        let voxels = Region::from_aabb(key.aabb_voxels());
        if self.landmarks.meet(0, &voxels) {
            return false;
        }
        let frame = &self.frame;
        // The mirrored levels of the subtree draw up to this much further in.
        let inward = self
            .mirror
            .map_or(0.0, |mirror| mirror.largest_shift(key.level) as f64);
        for face in frame.owners(0, &voxels).iter() {
            let local = CubeFrame::local_box(face, &voxels);
            let (_, hi) = if self.cover_margin(key.level) > 0.0 {
                // A subtree includes the outside corners, half a metre past
                // the first and last level-0 cell centres.
                let edge = |i| frame.body(0, i) - 0.5;
                surface_interval(
                    &self.field,
                    frame,
                    face,
                    (0, key.level),
                    [edge(local.min[0]), edge(local.max[0]) + inward],
                    [edge(local.min[2]), edge(local.max[2]) + inward],
                )
            } else {
                self.footprint_interval(face, &local, 0, (0, key.level))
            };
            let mut top = det::max(hi + FAR_CANOPY_RISE, frame.sea_level())
                    // The comparison below is against the first *fine* centre.
                    // A covered coarse cell can reach down to its lower plane,
                    // exactly half a metre below that fine centre.
                    + if self.cover_margin(key.level) > 0.0 {0.5} else {0.}
                    + if face.is_negative() {inward} else {0.};
            // Trees reach furthest from their trunk on the coarsest level that draws them.
            let reach = i64::from(TREE_MAX_RADIUS) + (1_i64 << TREE_CANOPY_MAX_LEVEL) + 1;
            let window = (
                [local.min[0] - reach, local.max[0] + reach],
                [local.min[2] - reach, local.max[2] + reach],
            );
            if let Some(trees) = self.trees_top_in(face, window) {
                top = det::max(top, trees);
            }
            if frame.height_of(0, face, local.min[1]) < top {
                return false;
            }
        }
        true
    }

    fn shape(&self) -> Option<SourceShape> {
        Some(self.shape)
    }
}

#[cfg(test)]
mod coast_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{ROLE_COUNT, numbered_palette};
    use cp_core::math::IVec3;
    use cp_voxel::{padded_cells, region_volume};

    fn flags() -> Vec<BlockFlags> {
        let solid = BlockFlags::SOLID | BlockFlags::OPAQUE;
        let palette = numbered_palette();
        let mut flags = vec![solid; ROLE_COUNT + 1];
        flags[0] = BlockFlags::empty();
        flags[palette.water.index()] = BlockFlags::FLUID;
        for leaves in [
            palette.leaves,
            palette.leaves_birch,
            palette.leaves_spruce,
            palette.leaves_cherry,
        ] {
            flags[leaves.index()] = BlockFlags::SOLID | BlockFlags::CUTOUT;
        }
        flags
    }

    pub(super) fn heimat(landmarks: bool) -> CubeHillsSource {
        let config = CubeHillsConfig {
            landmarks,
            ..CubeHillsConfig::default()
        };
        CubeHillsSource::new(
            14159,
            CubeShape {
                edge: 40_960,
                grid_offset: 1365,
                sea_level: 0.0,
            },
            config,
            CubePalettes::uniform(numbered_palette()),
            &flags(),
        )
        .unwrap()
    }

    fn fill(source: &CubeHillsSource, level: u8, region: IAabb) -> Vec<BlockStateId> {
        let mut out = vec![BlockStateId::UNCHANGED; region_volume(region)];
        source.fill(level, region, &mut out, &|| false).unwrap();
        out
    }

    #[test]
    fn covered_columns_agree_across_request_boundaries() {
        let base = heimat(false);
        let covered = base.render_cover();
        assert_ne!(base.identity(), covered.identity());
        // Cross a face, an edge and a three-face corner, with both signs of height.
        for point in [
            IVec3::new(1365, 1365, 21845),
            IVec3::new(-19115, 1365, 21845),
            IVec3::new(21845, -19115, -19115),
        ] {
            for level in 0..=base.root_level {
                let centre = point >> u32::from(level);
                let region = IAabb::from_min_size(centre - IVec3::splat(2), IVec3::splat(5));
                let mut whole = vec![BlockStateId::UNCHANGED; region_volume(region)];
                covered.fill(level, region, &mut whole, &|| false).unwrap();
                if level < FAR_CANOPY_MIN_LEVEL || level == base.root_level {
                    assert_eq!(whole, fill(&base, level, region));
                    continue;
                }
                let r = checked_request(level, region, &whole);
                for x in r.min[0]..r.max[0] {
                    for y in r.min[1]..r.max[1] {
                        for z in r.min[2]..r.max[2] {
                            let p = IVec3::new(x as i32, y as i32, z as i32);
                            let mut one = [BlockStateId::UNCHANGED];
                            covered
                                .fill(
                                    level,
                                    IAabb::from_min_size(p, IVec3::ONE),
                                    &mut one,
                                    &|| false,
                                )
                                .unwrap();
                            assert_eq!(one[0], whole[r.index(x, y, z)], "level {level}, {p:?}");
                        }
                    }
                }
            }
        }
    }

    /// UNIVERSUM.md L29, U12: seen as a whole, the far body may not hang over to one side.
    #[test]
    fn the_far_levels_stand_equally_high_on_opposite_faces() {
        let base = heimat(false);
        let mirror = base.far_mirror().expect("Heimat's lattice is uneven");
        assert_eq!((mirror.limit_cells(), mirror.through()), (75, 9));
        let (o, r) = (base.frame.offset() as i32, base.frame.half_edge_i() as i32);
        for level in 0..=base.root_level {
            let size = 1 << level;
            let planes = |sign: i32| {
                let mut above: Vec<i32> = (-32_768 / size..=32_768 / size)
                    .map(|k| sign * (mirror.place(level, k * size) - o) - r)
                    .filter(|&t| (1..=4 * size).contains(&t))
                    .collect();
                above.sort_unstable();
                above
            };
            let mirrored = (FarMirror::MIN_LEVEL..=mirror.through()).contains(&level);
            assert_eq!(planes(1) == planes(-1), mirrored || 2 * o % size == 0);
            // Cells keep a positive size.
            let drawn: Vec<i32> = (-32_768 / size..=32_768 / size)
                .map(|k| mirror.place(level, k * size))
                .collect();
            assert!(drawn.windows(2).all(|w| w[0] < w[1]), "level {level}");
        }
        assert_ne!(
            base.render_cover().identity().macro_hash,
            base.identity().macro_hash
        );
    }

    /// Every level-0 voxel of the ground lies in a filled cell as that cell is drawn, next to
    /// the edges of the negative faces too, where the cells move sideways.
    #[test]
    fn mirrored_cells_cover_the_ground_they_are_drawn_over() {
        let base = heimat(false);
        let mirror = base.far_mirror().unwrap();
        let covered = base.render_cover();
        let (o, r) = (base.frame.offset() as i32, base.frame.half_edge_i() as i32);
        let cell_at = |level: u8, v: i32| {
            let k = v >> level;
            if v < mirror.place(level, k << level) {
                k - 1
            } else {
                k
            }
        };
        let mut sideways = 0;
        for level in 8..=9 {
            for face in Face::ALL {
                for along in (-r + 40..r).step_by(1777) {
                    for inner in [0, 30, 60, 84, 90, 169, 171, 340, 2000] {
                        for (a, b) in [(inner - r, along), (along, inner - r)] {
                            let top =
                                base.surface_height(face, f64::from(a) + 0.5, f64::from(b) + 0.5);
                            // The centre of the highest ground voxel of the column.
                            let t = (top - 0.5).ceil() as i32 - 1;
                            let mut v = IVec3::ZERO;
                            v[face.u_axis()] = a + o;
                            v[face.v_axis()] = b + o;
                            v[face.axis()] = if face.is_negative() {
                                o - r - t - 1
                            } else {
                                o + r + t
                            };
                            let mut out = [BlockStateId::UNCHANGED];
                            base.fill(0, IAabb::from_min_size(v, IVec3::ONE), &mut out, &|| false)
                                .unwrap();
                            if out[0].is_air() {
                                continue;
                            }
                            let cell = v.map(|v| cell_at(level, v));
                            sideways += i32::from(cell != v >> i32::from(level));
                            covered
                                .fill(
                                    level,
                                    IAabb::from_min_size(cell, IVec3::ONE),
                                    &mut out,
                                    &|| false,
                                )
                                .unwrap();
                            assert!(
                                !out[0].is_air(),
                                "{face:?} level {level}: {v:?} in {cell:?}"
                            );
                            let key = LodKey::containing(level, cell << u32::from(level));
                            assert_ne!(covered.classify(key), NodeClass::Empty);
                            assert!(!covered.subtree_empty(key));
                        }
                    }
                }
            }
        }
        assert!(sideways > 1000, "{sideways}");
    }

    #[test]
    fn writer_maps_face_local_cells_onto_the_region() {
        let region = Region::new([-3, 5, 7], [2, 9, 10]);
        for face in Face::ALL {
            let writer = Writer::new(face, &region);
            let local = CubeFrame::local_box(face, &region);
            for h in local.min[1]..local.max[1] {
                for z in local.min[2]..local.max[2] {
                    for x in local.min[0]..local.max[0] {
                        let cell = CubeFrame::to_lattice(face, [x, h, z]);
                        assert_eq!(
                            writer.index(x, h, z),
                            region.index(cell[0], cell[1], cell[2])
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn regions_far_above_and_below_take_the_fast_paths() {
        let source = heimat(false);
        let o = 1365;
        // Above the +Z face centre: 2 km up, all air; 2 km down: all stone.
        let up = IAabb::new(
            IVec3::new(o - 8, o - 8, o + 22_500),
            IVec3::new(o + 8, o + 8, o + 22_510),
        );
        assert!(fill(&source, 0, up).iter().all(|s| s.is_air()));
        let down = IAabb::new(
            IVec3::new(o - 8, o - 8, o + 18_000),
            IVec3::new(o + 8, o + 8, o + 18_010),
        );
        let stone = numbered_palette().stone;
        assert!(fill(&source, 0, down).iter().all(|&s| s == stone));
        // The cube centre region is stone too, whatever its owners.
        let centre = IAabb::new(IVec3::splat(o - 3), IVec3::splat(o + 3));
        assert!(fill(&source, 0, centre).iter().all(|&s| s == stone));
    }

    #[test]
    fn cancel_stops_the_fill() {
        let source = heimat(false);
        let key = LodKey::containing(0, IVec3::new(1365, 1365, 21_845));
        let mut out = vec![BlockStateId::AIR; region_volume(padded_cells(key))];
        assert_eq!(
            source.fill(0, padded_cells(key), &mut out, &|| true),
            Err(Cancelled)
        );
    }

    #[test]
    fn start_point_and_landmarks() {
        let source = heimat(true);
        let (face, a, b) = source.start_point();
        assert_eq!(face, Face::PosZ);
        let h = source.surface_height(face, a, b);
        assert!((4.0..=40.0).contains(&h), "{h}");
        assert!(a.abs() < 5000.0 && b.abs() < 5000.0);
        // Six towers, two fins, the plaza and the structure set.
        let landmarks = source.landmarks();
        let towers = landmarks
            .iter()
            .filter(|l| matches!(l.kind, super::super::landmarks::LandmarkKind::Tower { .. }))
            .count();
        assert_eq!(towers, 6);
        assert!(landmarks.len() >= 9 + 5);
        assert!(heimat(false).landmarks().is_empty());
        // Landmarks change the identity.
        assert_ne!(source.identity(), heimat(false).identity());
        // The start point does not depend on whether the landmarks need it.
        assert_eq!(heimat(false).start_point(), source.start_point());
    }

    /// Heimat's shape with the sea level `sea` (m) and the default field without landmarks.
    fn heimat_with_sea(sea: f64, config: CubeHillsConfig) -> CubeHillsSource {
        CubeHillsSource::new(
            14159,
            CubeShape {
                edge: 40_960,
                grid_offset: 1365,
                sea_level: sea,
            },
            config,
            CubePalettes::uniform(numbered_palette()),
            &flags(),
        )
        .unwrap()
    }

    #[test]
    fn far_crowns_are_closed_down_to_the_ground() {
        // Levels 2 and 3 around the start point on +Z (up is +z there): no open cell lies
        // below a leaf cell of its column (gate A1: the sky showed under floating crowns),
        // whatever part of the column a region holds.
        let source = heimat(false);
        let palette = &source.palettes.faces[Face::PosZ.index()];
        let leaves = [
            palette.leaves,
            palette.leaves_birch,
            palette.leaves_spruce,
            palette.leaves_cherry,
        ];
        let (face, a, b) = source.start_point();
        assert_eq!(face, Face::PosZ);
        let o = 1365.0;
        for level in [2_u8, 3] {
            let mut crowns = 0;
            let size = f64::from(1_u32 << level) * 32.0;
            for (i, j) in (-4..4).flat_map(|i| (-4..4).map(move |j| (i, j))) {
                let (a, b) = (a + f64::from(i) * size, b + f64::from(j) * size);
                let height = source.surface_height(face, a, b);
                let voxel = DVec3::new(a + o, b + o, 21_845.0 + height)
                    .floor()
                    .as_ivec3();
                let key = LodKey::containing(level, voxel);
                let cells = chunk_cells(key);
                let whole = fill(&source, level, cells);
                let n = 32_usize;
                for column in 0..n * n {
                    let (x, y) = (column % n, column / n);
                    // Fill layout: x fastest, then z, then y.
                    let at = |z: usize| whole[x + n * z + n * n * y];
                    let mut below_leaf = false;
                    for z in (0..n).rev() {
                        let state = at(z);
                        if leaves.contains(&state) {
                            below_leaf = true;
                            crowns += 1;
                        } else if state.is_air() {
                            assert!(
                                !below_leaf,
                                "level {level} {key:?} column ({x}, {y}) row {z}"
                            );
                        } else {
                            below_leaf = false;
                        }
                    }
                }
                // The lower half of the chunk alone gives the same cells: a crown above a
                // region closes the region's rows too.
                let mut half = cells;
                half.max.z = cells.min.z + 16;
                let lower = fill(&source, level, half);
                for y in 0..n {
                    for z in 0..16 {
                        for x in 0..n {
                            assert_eq!(
                                lower[x + n * z + n * 16 * y],
                                whole[x + n * z + n * n * y],
                                "level {level} {key:?} ({x}, {y}, {z})"
                            );
                        }
                    }
                }
            }
            assert!(crowns > 200, "level {level}: {crowns} leaf cells");
        }
    }

    #[test]
    fn a_clearing_turns_opaque_chunks_mixed_and_leaves_empty_ones_empty() {
        let mut source = heimat(true);
        let o = 1365;
        // 60 m below the reference plane of +Z near its centre: stone by the interval; 500 m
        // above it (inside the hull): air by the interval.
        let deep = LodKey::containing(0, IVec3::new(o + 8, o + 8, 21_845 - 60));
        let high = LodKey::containing(0, IVec3::new(o + 8, o + 8, 21_845 + 500));
        let shape = BaseSource::shape(&source).unwrap();
        assert_eq!(shape.class_of(deep), None);
        assert_eq!(shape.class_of(high), None);
        assert_eq!(source.classify(deep), NodeClass::Opaque);
        assert_eq!(source.classify(high), NodeClass::Empty);
        for key in [deep, high] {
            let cells = Region::from_aabb(chunk_cells(key));
            let min = cells.min.map(|c| c + 3);
            source
                .landmarks
                .add_clearing(Region::new(min, min.map(|c| c + 2)));
        }
        assert_eq!(source.classify(deep), NodeClass::Mixed);
        let out = fill(&source, 0, chunk_cells(deep));
        assert_eq!(out.iter().filter(|s| s.is_air()).count(), 8);
        assert_eq!(source.classify(high), NodeClass::Empty);
        assert!(
            fill(&source, 0, chunk_cells(high))
                .iter()
                .all(|s| s.is_air())
        );
        // On level 2 the 2 m box holds no cell centre: nothing is cleared.
        let coarse = LodKey::new(2, deep.pos >> 2);
        assert!(
            !source
                .landmarks
                .clears(2, &Region::from_aabb(chunk_cells(coarse)))
        );
    }

    #[test]
    fn the_start_point_is_land_above_the_sea_level() {
        // With the sea 30 m above the reference surface S stands 4 to 40 m above the water, not
        // 4 m above the reference surface (26 m under water).
        let source = heimat_with_sea(30.0, CubeHillsConfig::default());
        let (face, a, b) = source.start_point();
        let h = source.surface_height(face, a, b);
        assert!((34.0..=70.0).contains(&h), "S at ({a}, {b}): H' {h}");
        let around = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)]
            .map(|(da, db)| source.surface_height(face, a + da, b + db));
        assert!(slope(around, 1.0) < START_SLOPE);
        // The plaza 200 m from S keeps its top at least 1 m above that sea.
        let lifted = heimat_with_sea(
            30.0,
            CubeHillsConfig {
                landmarks: true,
                ..CubeHillsConfig::default()
            },
        );
        assert_eq!(lifted.start_point(), (face, a, b));
        let plaza = lifted
            .landmarks()
            .iter()
            .find(|l| l.kind == super::super::landmarks::LandmarkKind::Plaza)
            .unwrap();
        let top = f64::from(plaza.bounds.max.z) - 21_845.0;
        assert!(top >= 31.0, "{top}");
        // On Heimat itself (sea level 0) the band is the contract's 4–40 m.
        let (face, a, b) = heimat(false).start_point();
        assert_eq!((face, a, b), (Face::PosZ, -679.5, 1584.5));
    }

    #[test]
    fn the_start_point_is_searched_lazily_and_near_the_face_centre() {
        // Without landmarks the source is built without searching S ...
        let source = heimat(false);
        assert!(source.start.get().is_none());
        let s = source.start_point();
        assert_eq!(source.start.get(), Some(&s));
        // ... with them S is known at once.
        assert!(heimat(true).start.get().is_some());
        // The search covers 4,096 m around the face centre (Heimat: 512 rings of 8 m, not the
        // 2,560 rings of the whole face) or the whole face of a smaller body.
        assert_eq!(start_rings(&heimat(false).frame), 512);
        let kiesel = CubeFrame::new(&CubeShape {
            edge: 5500,
            grid_offset: 0,
            sea_level: 0.0,
        })
        .unwrap();
        assert_eq!(start_rings(&kiesel), 2750 / 8);
        // A field without any suitable land (hills of 2 m, no continents, no mountains) falls
        // back to the face centre after the capped search.
        let low = CubeHillsConfig {
            continents: CubeChannel {
                amplitude_m: 0.0,
                ..CubeHillsConfig::default().continents
            },
            continent_offset_m: 0.0,
            hills: CubeChannel {
                amplitude_m: 2.0,
                ..CubeHillsConfig::default().hills
            },
            mountains: CubeChannel {
                amplitude_m: 0.0,
                ..CubeHillsConfig::default().mountains
            },
            ..CubeHillsConfig::default()
        };
        let flat = heimat_with_sea(0.0, low);
        assert!(flat.start.get().is_none());
        assert_eq!(flat.start_point(), (Face::PosZ, 0.5, 0.5));
    }

    #[test]
    #[allow(clippy::print_stdout)]
    fn heimat_core_and_hull() {
        let source = heimat(true);
        let shape = BaseSource::shape(&source).unwrap();
        let (o, r) = (1365, 20_480);
        // Symmetric about the cube centre (lattice o).
        for axis in 0..3 {
            assert_eq!(shape.core.min[axis] + shape.core.max[axis], 2 * o);
            assert_eq!(shape.hull.min[axis] + shape.hull.max[axis], 2 * o);
        }
        let core = shape.core.max.x - o;
        let hull = shape.hull.max.x - o;
        println!(
            "Heimat core half-size R - {} m, hull R + {} m",
            r - core,
            hull - r
        );
        // The core lies a level-10 cell (1,024 m) and the lowest field below the surface, the
        // hull 26 m + 1 m above the highest ground (the 256 m towers stand lower).
        assert!((1040..=1110).contains(&(r - core)), "{core}");
        assert!((980..=990).contains(&(hull - r)), "{hull}");
        // Without trees the core lies a level-10 cell below the sea level as well (generator
        // version 3: a sea column's last cell below the sea level is water on every level, so
        // ground is certain only a whole cell below the sea; before, the core reached up to
        // the field's lowest bound, 70 to 80 m below the surface).
        let bare = CubeHillsSource::new(
            14159,
            CubeShape {
                edge: 40_960,
                grid_offset: 1365,
                sea_level: 0.0,
            },
            CubeHillsConfig {
                tree_density: 0.0,
                ..CubeHillsConfig::default()
            },
            CubePalettes::uniform(numbered_palette()),
            &flags(),
        )
        .unwrap();
        let core = BaseSource::shape(&bare).unwrap().core.max.x - o;
        assert_eq!(r - core, 1025, "{core}");
    }

    #[test]
    fn invalid_configs_are_rejected() {
        let shape = CubeShape {
            edge: 40_960,
            grid_offset: 1365,
            sea_level: 0.0,
        };
        let palettes = CubePalettes::uniform(numbered_palette());
        let deep = CubeHillsConfig {
            continent_offset_m: 100.0,
            ..CubeHillsConfig::default()
        };
        assert!(CubeHillsSource::new(1, shape, deep, palettes, &flags()).is_err());
        // A 7 km cube (root level 7) leaves 596 m above its faces: the full relief (hull about
        // 985 m) does not fit, the relief scaled by its size does; Kiesel's 1,346 m fit both.
        let small = CubeShape {
            edge: 7000,
            grid_offset: 0,
            sea_level: 0.0,
        };
        let full = CubeHillsConfig::default();
        assert!(CubeHillsSource::new(1, small, full.clone(), palettes, &flags()).is_err());
        let scaled = CubeHillsConfig {
            relief_scale: 7000.0 / 40_960.0,
            ..CubeHillsConfig::default()
        };
        assert!(CubeHillsSource::new(1, small, scaled, palettes, &flags()).is_ok());
        let kiesel = CubeShape {
            edge: 5500,
            grid_offset: 0,
            sea_level: 0.0,
        };
        assert!(CubeHillsSource::new(1, kiesel, full, palettes, &flags()).is_ok());
        let mut broken = numbered_palette();
        broken.sand = BlockStateId::UNCHANGED;
        let broken = CubePalettes::uniform(broken);
        assert!(
            CubeHillsSource::new(1, shape, CubeHillsConfig::default(), broken, &flags()).is_err()
        );
    }
}
