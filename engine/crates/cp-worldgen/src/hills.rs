//! The hills test landscape as a [`BaseSource`].

use cp_core::block::BlockFlags;
use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::ids::BlockStateId;
use cp_core::math::IAabb;
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, chunk_cells};

use std::borrow::Cow;
use std::sync::Arc;

use crate::config_hash::ConfigHasher;
use crate::error::WorldgenError;
use crate::memo::{ColumnEntry, ColumnKey, ColumnMemo};
use crate::palette::{TerrainPalette, is_opaque};
use crate::region::{Region, cell_size, centre, checked_request, last_centre_below};
use crate::strata::Column;
use crate::terrain::{HillsConfig, Terrain};
use crate::trees::{
    Canvas, LANDSCAPE_TREES, TREE_CANOPY_MAX_LEVEL, TREE_MAX_HEIGHT, Tree, TreeInfo, TreePlacer,
};

/// Columns of the ring around a filled region whose heights settle the region's columns
/// ([`Terrain::settle`] reads two columns to each side).
const SETTLE_RING: usize = 2;

/// Cells along x and z of a chunk (`CHUNK_SIZE`) and of its padded region.
const CHUNK: i64 = 32;
const PADDED: usize = 34;
/// Columns along x and z of the height grid of a padded chunk with its settle ring, the grid
/// that [`ColumnMemo`] keeps per column of chunks.
const GRID: usize = PADDED + 2 * SETTLE_RING;

/// A deterministic test landscape on a plane (`+Y` up): rolling hills, a few higher ridge
/// ranges, water up to a sea level, beaches, stony and muddy shores, bare rock and scree on
/// steep slopes, snow caps, dry and lush regions, and mixed woods of oak, birch, spruce and
/// cherry with bushes and boulders ([`HillsConfig`]).
///
/// # Levels (contract §5.1)
/// Column-first: one evaluation of the band-limited height field per column of the requested
/// region (and of the ring of columns around it, for the slopes), at the column centre; a cell
/// is ground iff its centre lies below that height, water iff it is not ground and its centre
/// lies below the sea level. Ground columns are layered by their surface kind, which follows
/// the column's height, its slope (from the neighbouring columns of the same level) and
/// band-limited noise (see `terrain.rs`): grass over dirt over stone, sand on beaches and
/// lake floors, gravel on deep floors, stony shores and scree, clay on muddy shores, snow on
/// high ground, bare stone, slate or limestone on steep slopes. Features (trees, bushes,
/// boulders) have a declared radius (see [`crate::TREE_MAX_RADIUS`]); trees are rasterised up
/// to level 1 with a canopy stand-in up to level 3, bushes and boulders up to level 1.
///
/// # Cost
/// `fill` evaluates the field once per column of the region and its two-column ring, except
/// for rows that are stone in every column whatever its height (below every layer of the
/// lowest surface the level can have, [`HillsSource::height_bounds`]) and regions above
/// everything the landscape holds: those are filled without evaluating anything. The surface
/// rules run only for the columns whose top cells and layers lie in the region (a chunk below
/// or above the surface needs none), and they evaluate the expensive fields (the slope of
/// the snow band, the convexity, the coarse slope of a shore, the alpine band) only where those
/// can change the surface. A chunk or a padded chunk shares the heights and the features of its
/// column of chunks with its classification and with the other chunks of the column, for the
/// last few dozen columns asked for (computed once, by whichever call comes first). None of
/// this changes a cell.
///
/// # Classification
/// [`BaseSource::classify`] is exact-conservative: a chunk is `Opaque` when all its cell
/// centres lie below the lowest of its columns (and the ground states are opaque), `Empty` when
/// they lie above the highest column and the sea level and no tree can reach in, `Mixed`
/// otherwise. It decides from the analytic height bounds of the level where it can and
/// otherwise evaluates the chunk's own columns, stopping at the first column that rules out
/// both `Empty` and `Opaque`; a chunk that the surface crosses therefore costs a few columns.
/// [`BaseSource::subtree_empty`] decides with the analytic bound of the field over all levels,
/// and exactly for level-0 keys.
#[derive(Clone, Debug)]
pub struct HillsSource {
    identity: GeneratorIdentity,
    config: HillsConfig,
    palette: TerrainPalette,
    terrain: Terrain,
    trees: Option<TreePlacer>,
    /// All ground states are `OPAQUE`.
    ground_opaque: bool,
    /// Every feature cell's centre lies below this height (m).
    tree_top: f64,
    /// Every non-air cell's centre lies below this height (m), on every level.
    top_bound: f64,
    /// The heights and features of the last columns of chunks asked for (shared by clones).
    memo: Arc<ColumnMemo>,
}

impl HillsSource {
    /// Identity key of this generator.
    pub const KEY: &'static str = "cubeplanet:hills";
    /// Output version; bumped on every change of the generated cells. 2: surfaces by slope and
    /// noise, regions, four tree species, bushes and boulders (beauty review E2, round 1).
    /// 3: settled columns, damped fine octaves, warped ridges, beaches by width, dunes, spruce
    /// cones, copses, boulder fields, bushes of several mounds and crowns drawn for the distance
    /// (beauty review E2, round 2). 4: micro relief in hummocky regions, warped hills, beaches
    /// decided by whole cells and narrower on most shores, clumped forests, trees anywhere in
    /// their grid cell, sizes that vary more, young trees and veterans (beauty review E2,
    /// round 3). 5: a fine warp that bends the one-metre steps of smooth slopes, micro relief
    /// kept at half height on the low ground of shores, a snow line that wanders more, climbs
    /// on crests and reaches down the gullies (ribs of rock between them, a band of scree of
    /// wandering depth below it), beaches that fray and are missing on some shores, and fringes
    /// of mud or gravel on flat shores without a beach (beauty review E2, round 4). 6: the
    /// relief of the mountains (spurs, gullies and crags), a shelf that lays the last metres of
    /// a shore level with the water, fringes of gravel or mud on every flat shore without a
    /// beach, tilted strata of rock, a patchy lower edge of the snow with windows of rock and
    /// scree in it, snow and rock decided by the unsettled height, an alpine band that stays on
    /// high ground, and cherries in orchards (beauty review E2, round 5). 7: snow and rock in
    /// the snow band decided by the slope of the field of level 3 (no rows of single rock
    /// cells along the crests of the crags, no single snow cells on bare crests), ribs of rock
    /// in blobs, strata of varying thickness, folded from massif to massif, whose bands shift
    /// the kind of rock less, and fringes of shores whose width wanders more (beauty review
    /// E2, round 6).
    pub const VERSION: u32 = 7;

    /// The landscape of `config` for the world seed `seed`. `flags` is the per-state flag table
    /// of the registry the palette's ids come from; it decides which states count as `OPAQUE`
    /// for [`BaseSource::classify`].
    ///
    /// # Errors
    /// [`WorldgenError::InvalidConfig`] when a parameter is out of its documented range or the
    /// palette contains [`BlockStateId::UNCHANGED`].
    pub fn new(
        seed: u64,
        config: HillsConfig,
        palette: TerrainPalette,
        flags: &[BlockFlags],
    ) -> Result<Self, WorldgenError> {
        config.validate()?;
        palette.validate()?;
        let mut hasher = ConfigHasher::new(Self::KEY);
        config.hash_into(&mut hasher);
        hasher.u64(palette.key_hash);
        let identity = GeneratorIdentity {
            key: Self::KEY.to_owned(),
            version: Self::VERSION,
            seed,
            macro_hash: hasher.finish(),
        };
        let terrain = Terrain::new(seed, &config);
        let trees = (config.tree_density > 0.0).then(|| TreePlacer::new(seed, config.tree_density));
        let ground_opaque = [
            palette.grass,
            palette.dirt,
            palette.stone,
            palette.sand,
            palette.gravel,
            palette.snow,
            palette.clay,
            palette.slate,
            palette.limestone,
        ]
        .iter()
        .all(|&state| is_opaque(flags, state));
        // Features stand on grass, which ends below a bound near the snow line, and below the
        // highest ground. A feature cell's centre lies less than TREE_MAX_HEIGHT above the
        // base, which lies less than one metre above the ground height; 8 m covers the cells
        // of the coarsest canopy level.
        let tree_top = det::min(terrain.grass_top(), terrain.max_height(0))
            + 1.0
            + f64::from(TREE_MAX_HEIGHT)
            + f64::from(1_u32 << TREE_CANOPY_MAX_LEVEL);
        let mut top_bound = det::max(terrain.max_height_all_levels(), terrain.sea_level());
        if trees.is_some() {
            top_bound = det::max(top_bound, tree_top);
        }
        log::debug!("hills source {identity:?}");
        Ok(Self {
            identity,
            config,
            palette,
            terrain,
            trees,
            ground_opaque,
            tree_top,
            top_bound,
            memo: Arc::default(),
        })
    }

    /// The parameters.
    #[must_use]
    pub fn config(&self) -> &HillsConfig {
        &self.config
    }

    /// The block states.
    #[must_use]
    pub fn palette(&self) -> &TerrainPalette {
        &self.palette
    }

    /// Surface height (m) of the band-limited field of `level` at `(x, z)` m: the cells of
    /// `level` whose centre lies below it are ground, when `(x, z)` is their column centre.
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[must_use]
    pub fn height(&self, level: u8, x: f64, z: f64) -> f64 {
        self.terrain.height(level, x, z)
    }

    /// Bounds `(low, high)` in m of [`HillsSource::height`] on `level` over the whole plane.
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[must_use]
    pub fn height_bounds(&self, level: u8) -> (f64, f64) {
        (
            self.terrain.min_height(level),
            self.terrain.max_height(level),
        )
    }

    /// The highest ground voxel of the column `(x, z)` at level 0 (trees and water excluded).
    #[must_use]
    pub fn ground_top(&self, x: i32, z: i32) -> i32 {
        let height = self.terrain.settled_height(0, i64::from(x), i64::from(z));
        // The validated configuration keeps heights within ±1e6 m.
        last_centre_below(0, height) as i32
    }

    /// The wood density at `(x, z)` m in `[0, 1]`: near 1 in the cores of the forests, the
    /// share of tree cells elsewhere (copses, lone trees). 0 without trees.
    #[must_use]
    pub fn wood(&self, x: f64, z: f64) -> f64 {
        self.trees
            .as_ref()
            .map_or(0.0, |placer| placer.wood(x, z, &self.terrain))
    }

    /// The share of the ground at `(x, z)` m under the crowns of trees, in `[0, 1]`: the wood
    /// density ([`HillsSource::wood`]) where the rules of placement let trees stand, faded out
    /// above the water and below the snow line and 0 off grass (beaches, shores, rock). For
    /// maps of the land; it does not change what the source generates. 0 without trees.
    #[must_use]
    pub fn canopy(&self, x: f64, z: f64) -> f64 {
        self.trees
            .as_ref()
            .map_or(0.0, |placer| placer.canopy(x, z, &self.terrain))
    }

    /// The mean height of the snow line (m).
    #[must_use]
    pub fn snow_line(&self) -> f64 {
        self.terrain.snow_line()
    }

    /// The dryness of the region around `(x, z)` m at level 0, in `[-1, 1]`: positive in the
    /// dry heaths (sparse trees, mostly birch, sand in the meadows), negative in the lush
    /// lowlands. Regions are about 1.3 km across.
    #[must_use]
    pub fn dryness(&self, x: f64, z: f64) -> f64 {
        self.terrain.dryness(0, x, z)
    }

    /// The slope (rise over run) of the level-0 ground at the column centre `(x, z)` m.
    #[must_use]
    pub fn slope(&self, x: f64, z: f64) -> f64 {
        self.terrain.slope_at(0, x, z)
    }

    /// The state of the highest ground voxel of the column `(x, z)` at level 0 (grass, sand,
    /// snow, …; trees and water excluded).
    #[must_use]
    pub fn ground_state(&self, x: i32, z: i32) -> BlockStateId {
        let (cx, cz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
        let height = self.terrain.settled_height(0, i64::from(x), i64::from(z));
        let smooth = self.terrain.height(0, cx, cz);
        let slope = self.terrain.slope_at(0, cx, cz);
        let surface = self.terrain.surface(0, cx, cz, height, smooth, slope);
        self.terrain.layers(surface, &self.palette)[0].0
    }

    /// The features (trees, bushes, boulders) whose trunk column lies inside the x/z extent of
    /// `voxels` (its y extent is ignored), ordered by grid cell (z, then x).
    #[must_use]
    pub fn trees_in(&self, voxels: IAabb) -> Vec<TreeInfo> {
        let Some(placer) = &self.trees else {
            return Vec::new();
        };
        placer
            .trees_in(
                [voxels.min.x.into(), voxels.max.x.into()],
                [voxels.min.z.into(), voxels.max.z.into()],
                &self.terrain,
            )
            .iter()
            .map(|tree| tree.info())
            .collect()
    }

    /// The column of chunks whose chunk (offset 1) or padded chunk (offset 0) `region` is along
    /// x and z, with the offset of the region's first column in the column's height grid
    /// ([`Self::column_heights`]); `None` for other regions.
    fn memo_column(level: u8, region: &Region) -> Option<(ColumnKey, usize)> {
        let (x, z) = (region.min[0], region.min[2]);
        let (nx, nz) = (region.extent(0), region.extent(2));
        let key = |x: i64, z: i64| ColumnKey {
            level,
            x: x.div_euclid(CHUNK),
            z: z.div_euclid(CHUNK),
        };
        if nx == PADDED && nz == PADDED && (x + 1) % CHUNK == 0 && (z + 1) % CHUNK == 0 {
            Some((key(x + 1, z + 1), 0))
        } else if nx == CHUNK as usize && nz == CHUNK as usize && x % CHUNK == 0 && z % CHUNK == 0 {
            Some((key(x, z), 1))
        } else {
            None
        }
    }

    /// The padded region of the column of chunks `key` (its y extent is unused).
    fn padded_region(key: ColumnKey) -> Region {
        Region::new(
            [CHUNK * key.x - 1, 0, CHUNK * key.z - 1],
            [CHUNK * key.x + CHUNK + 1, 1, CHUNK * key.z + CHUNK + 1],
        )
    }

    /// The unsettled heights of the padded region of the column of chunks `key` and of its
    /// settle ring: [`GRID`] × [`GRID`] columns from cell `32 * key - 3` on, x fastest, as
    /// [`Terrain::height`] gives them at the column centres. Computed once per column of
    /// chunks ([`ColumnMemo`]); `cancel` is polled once per column evaluated. `known` is an
    /// optional square block of those heights evaluated already: its first column's offset in
    /// the grid along x and z, and the values, x fastest.
    fn column_heights<'e>(
        &self,
        entry: &'e ColumnEntry,
        key: ColumnKey,
        known: Option<(usize, &[f64])>,
        cancel: &dyn Fn() -> bool,
    ) -> Result<&'e [f64], Cancelled> {
        entry.heights(|| {
            let level = key.level;
            let first = [CHUNK * key.x - 3, CHUNK * key.z - 3];
            let (offset, values) = known.unwrap_or((0, &[]));
            let side = values.len().isqrt();
            let block = offset..offset + side;
            let mut heights = Vec::with_capacity(GRID * GRID);
            for (j, z) in (first[1]..first[1] + GRID as i64).enumerate() {
                for (i, x) in (first[0]..first[0] + GRID as i64).enumerate() {
                    if block.contains(&i) && block.contains(&j) {
                        heights.push(values[(j - offset) * side + i - offset]);
                        continue;
                    }
                    if cancel() {
                        return Err(Cancelled);
                    }
                    heights.push(
                        self.terrain
                            .height(level, centre(level, x), centre(level, z)),
                    );
                }
            }
            Ok(heights.into_boxed_slice())
        })
    }

    /// The features `level` may draw whose trunk lies in the window of `region` (the trees
    /// [`TreePlacer::trees_for`] starts from, before its filter), in grid order. For a chunk or a
    /// padded chunk they come from the features of its column of chunks, made once.
    fn landscape_trees(&self, placer: &TreePlacer, level: u8, region: &Region) -> Vec<Tree> {
        let window = TreePlacer::window(level, region);
        let Some((key, _)) = Self::memo_column(level, region) else {
            return placer.candidates(level, window, &self.terrain);
        };
        let entry = self.memo.entry(key);
        let column = TreePlacer::window(level, &Self::padded_region(key));
        let trees = entry.trees(|| {
            placer
                .candidates(level, column, &self.terrain)
                .into_boxed_slice()
        });
        // The column's window holds the region's: the trees whose trunk lies in the region's
        // window, in the same order.
        let inside = |tree: &&Tree| {
            (window.0[0]..window.0[1]).contains(&tree.x)
                && (window.1[0]..window.1[1]).contains(&tree.z)
        };
        trees.iter().filter(inside).copied().collect()
    }

    fn opaque_ground(&self) -> NodeClass {
        if self.ground_opaque {
            NodeClass::Opaque
        } else {
            NodeClass::Mixed
        }
    }

    /// Scans the columns of `cells` (one height each) for what the terrain makes of them:
    /// returns `(may_be_empty, may_be_opaque)`, where `may_be_empty` starts as `empty_possible`
    /// and turns false at the first column with ground above `lowest` (the region's lowest cell
    /// centre), and `may_be_opaque` turns false at the first column that ends at or below
    /// `highest` (its highest cell centre). Stops as soon as both are false: the region is then
    /// mixed, whatever the remaining columns hold. A settled column takes one of the heights
    /// within [`SETTLE_RING`] columns of it, so the scan covers that ring around the region.
    /// A chunk reads the heights of its column of chunks where they are known already, or wait
    /// for them where another call is evaluating them ([`Self::column_heights`]); a scan of its
    /// own that runs to the end (the chunk is empty or opaque) leaves its heights there for the
    /// fill and the other chunks of the column. A surface chunk therefore costs a column or two.
    fn scan_columns(
        &self,
        level: u8,
        cells: &Region,
        [lowest, highest]: [f64; 2],
        empty_possible: bool,
    ) -> (bool, bool) {
        let mut may_be_empty = empty_possible;
        let mut may_be_opaque = true;
        // The point rule: the column's lowest cell is ground iff lowest < height, its highest
        // cell iff highest < height.
        let mut scan = |height: f64| {
            may_be_empty &= height <= lowest;
            may_be_opaque &= highest < height;
            !may_be_empty && !may_be_opaque
        };
        let ring = SETTLE_RING as i64;
        let side = cells.extent(0) + 2 * SETTLE_RING;
        let memo = Self::memo_column(level, cells)
            .map(|(key, offset)| (key, offset, self.memo.entry(key)));
        let mut seen = Vec::with_capacity(side * side);
        for (row, z) in (cells.min[2] - ring..cells.max[2] + ring).enumerate() {
            if let Some((key, offset, entry)) = &memo
                && entry.heights_known_or_coming()
            {
                // The rest of the scan from the column's heights (never cancelled here).
                let Ok(grid) = self.column_heights(entry, *key, None, &|| false) else {
                    return (false, false);
                };
                for j in offset + row..offset + side {
                    for &height in &grid[j * GRID + offset..j * GRID + offset + side] {
                        if scan(height) {
                            return (false, false);
                        }
                    }
                }
                return (may_be_empty, may_be_opaque);
            }
            for x in cells.min[0] - ring..cells.max[0] + ring {
                let height = self
                    .terrain
                    .height(level, centre(level, x), centre(level, z));
                if scan(height) {
                    return (false, false);
                }
                seen.push(height);
            }
        }
        if let Some((key, offset, entry)) = &memo {
            // Never cancelled, so the heights are stored.
            let _ = self.column_heights(entry, *key, Some((*offset, &seen)), &|| false);
        }
        (may_be_empty, may_be_opaque)
    }

    /// True when some tree may draw a cell into `cells` (conservative: its cell box meets
    /// them). `lowest` is the lowest cell centre of the region.
    fn trees_may_reach(&self, level: u8, cells: &Region, lowest: f64) -> bool {
        let Some(placer) = &self.trees else {
            return false;
        };
        level <= TREE_CANOPY_MAX_LEVEL
            && lowest < self.tree_top
            && self
                .landscape_trees(placer, level, cells)
                .iter()
                .any(|tree| TreePlacer::reaches(tree, level, LANDSCAPE_TREES, cells))
    }

    /// Draws the trees into a filled region whose terrain columns are `columns`.
    fn grow_trees(
        &self,
        canvas: &mut Canvas<'_>,
        columns: &[Column],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        let Some(placer) = &self.trees else {
            return Ok(());
        };
        let level = canvas.level;
        let region = canvas.region;
        let lowest_open = columns
            .iter()
            .map(Column::open_from)
            .min()
            .unwrap_or(i64::MAX);
        if level > TREE_CANOPY_MAX_LEVEL
            || centre(level, region.min[1]) >= self.tree_top
            || region.max[1] <= lowest_open
        {
            // No tree cell can lie here, or every cell is ground or water already.
            return Ok(());
        }
        cp_core::profile_scope!("hills.trees");
        // `TreePlacer::trees_for`, from the features of the column of chunks.
        let mut trees = self.landscape_trees(placer, level, &region);
        trees.retain(|tree| TreePlacer::reaches(tree, level, LANDSCAPE_TREES, &region));
        if cancel() {
            return Err(Cancelled);
        }
        // Region extents fit in i64; column index of (x, z) in the column list.
        let nx = region.max[0] - region.min[0];
        let writable = |x: i64, y: i64, z: i64| {
            let index = (z - region.min[2]) * nx + (x - region.min[0]);
            y >= columns[index as usize].open_from()
        };
        // On level 0 crowns (and boulders) first, then trunks: logs win over leaves whatever
        // the order of the features. From level 1 on the other way round: leaves win, so that
        // a coarse trunk does not stick out of its crown. Among crowns the later feature in
        // grid order wins.
        for part in LANDSCAPE_TREES.drawing_order(level) {
            for tree in &trees {
                tree.draw(canvas, LANDSCAPE_TREES, part, &self.palette, writable);
            }
        }
        Ok(())
    }
}

impl BaseSource for HillsSource {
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
        cp_core::profile_scope!("hills.fill");
        let region = checked_request(level, region, out);
        if region.is_empty() {
            return Ok(());
        }
        if centre(level, region.min[1]) >= self.top_bound {
            // Above every ground, water and tree cell of every level: all air, exactly.
            out.fill(BlockStateId::AIR);
            return Ok(());
        }
        // Rows up to here are stone in every column: below every layer of the lowest surface
        // the level can have. Trees and water only take cells the ground leaves open.
        let base_top = self.terrain.base_top(level);
        if region.max[1] - 1 <= base_top {
            out.fill(self.palette.stone);
            return Ok(());
        }
        // Column-first: one height per column and per column of the two rings around the
        // region (the neighbours that settle the columns and give the slopes), then the
        // settled columns, then the cells in memory order.
        let (nx, nz) = (region.extent(0), region.extent(2));
        let ring = SETTLE_RING;
        let (width, depth) = (nx + 2 * ring, nz + 2 * ring);
        let reach = ring as i64;
        // A chunk or a padded chunk takes the heights of its column of chunks, which its
        // classification or another chunk of the column may have evaluated already.
        let entry;
        let heights: Cow<'_, [f64]> = if let Some((key, offset)) = Self::memo_column(level, &region)
        {
            entry = self.memo.entry(key);
            let grid = self.column_heights(&entry, key, None, cancel)?;
            if offset == 0 {
                Cow::Borrowed(grid)
            } else {
                Cow::Owned(
                    (offset..offset + depth)
                        .flat_map(|j| &grid[j * GRID + offset..j * GRID + offset + width])
                        .copied()
                        .collect(),
                )
            }
        } else {
            let mut heights = Vec::with_capacity(width * depth);
            for z in region.min[2] - reach..region.max[2] + reach {
                for x in region.min[0] - reach..region.max[0] + reach {
                    if cancel() {
                        return Err(Cancelled);
                    }
                    heights.push(
                        self.terrain
                            .height(level, centre(level, x), centre(level, z)),
                    );
                }
            }
            Cow::Owned(heights)
        };
        let settled = Terrain::settle(level, &heights, width, depth);
        let cell = cell_size(level);
        // The rows whose cells follow the columns (the ones below are stone in every column).
        let rows = [region.min[1].max(base_top + 1), region.max[1]];
        let mut columns = Vec::with_capacity(nx * nz);
        for (j, z) in (region.min[2]..region.max[2]).enumerate() {
            for (i, x) in (region.min[0]..region.max[0]).enumerate() {
                // Polled per column here as well: the heights may have come from the memo.
                if cancel() {
                    return Err(Cancelled);
                }
                let height = settled[j * nx + i];
                if !Terrain::surface_decides(level, height, rows) {
                    // The region holds none of the cells the surface kind decides: only
                    // buried base cells, or water and air above the ground.
                    columns.push(self.terrain.bare_column(level, height, &self.palette));
                    continue;
                }
                // The slope of the unsettled field, from the neighbouring columns.
                let at = |di: usize, dj: usize| heights[(j + dj) * width + i + di];
                let slope = Terrain::slope(
                    [
                        at(ring - 1, ring),
                        at(ring + 1, ring),
                        at(ring, ring - 1),
                        at(ring, ring + 1),
                    ],
                    cell,
                );
                columns.push(self.terrain.column(
                    level,
                    (centre(level, x), centre(level, z)),
                    (height, at(ring, ring)),
                    slope,
                    &self.palette,
                ));
            }
        }
        for (row, y) in out
            .chunks_exact_mut(columns.len())
            .zip(region.min[1]..region.max[1])
        {
            if y <= base_top {
                row.fill(self.palette.stone);
                continue;
            }
            for (cell, column) in row.iter_mut().zip(&columns) {
                *cell = column.state(y);
            }
        }
        let mut canvas = Canvas { level, region, out };
        self.grow_trees(&mut canvas, &columns, cancel)
    }

    fn classify(&self, key: LodKey) -> NodeClass {
        cp_core::profile_scope!("hills.classify");
        if !key.is_valid() {
            return NodeClass::Mixed;
        }
        let level = key.level;
        let cells = Region::from_aabb(chunk_cells(key));
        let lowest = centre(level, cells.min[1]);
        let highest = centre(level, cells.max[1] - 1);
        // The top cell of a column that lies level with the water holds water (the shallows):
        // a chunk that may contain such a cell is never opaque.
        let shallows = highest >= self.terrain.sea_level() - cell_size(level);
        // Decided by the analytic bounds, without evaluating the field.
        if highest < self.terrain.min_height(level) && !shallows {
            return self.opaque_ground();
        }
        if lowest >= self.top_bound {
            return NodeClass::Empty;
        }
        // Open cells below the sea level hold water: such a chunk is never empty.
        let above_sea = lowest >= self.terrain.sea_level();
        // No column of this level reaches the lowest centre: no ground and no water.
        let above_ground = above_sea && lowest >= self.terrain.max_height(level);
        let (may_be_empty, may_be_opaque) = if above_ground {
            (true, false)
        } else {
            // Exact: this chunk's own columns, until the answer is known to be Mixed.
            self.scan_columns(level, &cells, [lowest, highest], above_sea)
        };
        if may_be_opaque && !shallows {
            self.opaque_ground()
        } else if !may_be_empty || self.trees_may_reach(level, &cells, lowest) {
            NodeClass::Mixed
        } else {
            NodeClass::Empty
        }
    }

    fn subtree_empty(&self, key: LodKey) -> bool {
        if !key.is_valid() {
            return false;
        }
        // Every cell of the key and of its descendants has its centre at least half a metre
        // above the key's floor.
        let lowest = f64::from(key.origin_voxel().y) + 0.5;
        if lowest >= self.top_bound {
            return true;
        }
        // Finer levels see more octaves than any bound evaluated here, so below the global
        // bound only a level-0 key (no descendants) can be decided, exactly.
        key.level == 0 && self.classify(key) == NodeClass::Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{ROLE_COUNT, numbered_palette};
    use crate::strata::layered_state;
    use crate::trees::{Tree, TreePart, TreeStyle};
    use cp_core::coords::MAX_LOD_LEVEL;
    use cp_core::math::IVec3;

    const AIR: BlockStateId = BlockStateId::AIR;

    /// Role `i` is state `i + 1`: grass 1, dirt 2, stone 3, sand 4, gravel 5, snow 6, water 7,
    /// oak log 8, oak leaves 9, birch 10 and 11, spruce 12 and 13, cherry 14 and 15, clay 16,
    /// slate 17, limestone 18.
    fn palette() -> TerrainPalette {
        numbered_palette()
    }

    fn flags() -> Vec<BlockFlags> {
        let solid = BlockFlags::SOLID | BlockFlags::OPAQUE;
        let palette = palette();
        let mut flags = vec![solid; ROLE_COUNT + 1];
        flags[0] = BlockFlags::empty();
        flags[palette.water.index()] = BlockFlags::FLUID;
        for log in [
            palette.log,
            palette.log_birch,
            palette.log_spruce,
            palette.log_cherry,
        ] {
            flags[log.index()] = solid | BlockFlags::STRUCTURAL;
        }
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

    /// The states that features are made of.
    fn is_feature(palette: &TerrainPalette, state: BlockStateId) -> bool {
        [
            palette.log,
            palette.leaves,
            palette.log_birch,
            palette.leaves_birch,
            palette.log_spruce,
            palette.leaves_spruce,
            palette.log_cherry,
            palette.leaves_cherry,
        ]
        .contains(&state)
    }

    fn source(seed: u64) -> HillsSource {
        HillsSource::new(seed, HillsConfig::default(), palette(), &flags()).unwrap()
    }

    /// The last feature of `trees` (grid order) that draws `part` into the cell, with `style`.
    fn feature_state(
        trees: &[Tree],
        level: u8,
        style: TreeStyle,
        part: TreePart,
        cell: [i64; 3],
        palette: &TerrainPalette,
    ) -> Option<BlockStateId> {
        trees
            .iter()
            .rev()
            .find(|t| t.has_cell(level, style, part, cell))
            .map(|t| t.state(part, palette))
    }

    /// The landscape cell by cell, the slow and obvious way: the point rule per cell with the
    /// slope from the four neighbouring columns, every feature of a wide window tested against
    /// every cell (trunks win over crowns; among crowns the last feature in grid order).
    fn reference(source: &HillsSource, level: u8, region: &Region) -> Vec<BlockStateId> {
        let voxels = region.voxels(level);
        let margin = 64;
        let trees: Vec<Tree> = source.trees.as_ref().map_or_else(Vec::new, |placer| {
            placer.trees_in_level(
                level,
                [voxels.min[0] - margin, voxels.max[0] + margin],
                [voxels.min[2] - margin, voxels.max[2] + margin],
                &source.terrain,
            )
        });
        let palette = source.palette;
        let terrain = &source.terrain;
        let mut out = Vec::with_capacity(region.volume());
        for y in region.min[1]..region.max[1] {
            for z in region.min[2]..region.max[2] {
                for x in region.min[0]..region.max[0] {
                    let (cx, cz) = (centre(level, x), centre(level, z));
                    let height = terrain.settled_height(level, x, z);
                    let slope = terrain.slope_at(level, cx, cz);
                    let smooth = terrain.height(level, cx, cz);
                    let layers = terrain.layers(
                        terrain.surface(level, cx, cz, height, smooth, slope),
                        &palette,
                    );
                    let cell = [x, y, z];
                    // The part drawn last wins: logs on level 0, leaves from level 1 on.
                    let [first, last] = LANDSCAPE_TREES.drawing_order(level);
                    let feature =
                        |part| feature_state(&trees, level, LANDSCAPE_TREES, part, cell, &palette);
                    let state = if let Some(ground) =
                        layered_state(level, y, height, &layers, palette.stone)
                    {
                        ground
                    } else if centre(level, y) < terrain.sea_level() {
                        palette.water
                    } else if let Some(state) = feature(last) {
                        state
                    } else if let Some(state) = feature(first) {
                        state
                    } else {
                        AIR
                    };
                    out.push(state);
                }
            }
        }
        out
    }

    fn fill(source: &HillsSource, level: u8, region: &Region) -> Vec<BlockStateId> {
        let mut out = vec![BlockStateId::UNCHANGED; region.volume()];
        let aabb = IAabb::new(
            IVec3::new(
                region.min[0] as i32,
                region.min[1] as i32,
                region.min[2] as i32,
            ),
            IVec3::new(
                region.max[0] as i32,
                region.max[1] as i32,
                region.max[2] as i32,
            ),
        );
        source.fill(level, aabb, &mut out, &|| false).unwrap();
        out
    }

    /// A region of `size` cells around the surface at the voxel column `(x, z)`.
    fn surface_region(source: &HillsSource, level: u8, x: i64, z: i64, size: [i64; 3]) -> Region {
        let height = source.height(level, x as f64, z as f64);
        let cy = last_centre_below(level, height);
        let c = [x >> level, cy, z >> level];
        Region::new(
            [c[0] - size[0] / 2, c[1] - size[1] / 2, c[2] - size[2] / 2],
            [
                c[0] + (size[0] + 1) / 2,
                c[1] + (size[1] + 1) / 2,
                c[2] + (size[2] + 1) / 2,
            ],
        )
    }

    #[test]
    fn fill_equals_the_reference_on_every_tree_level() {
        let source = source(42);
        // Find a forest, a coast and a ridge.
        let trees = source.trees_in(IAabb::new(IVec3::splat(-400), IVec3::splat(400)));
        assert!(!trees.is_empty());
        let forest = trees[trees.len() / 2].base;
        let mut places = vec![(i64::from(forest.x), i64::from(forest.z))];
        let mut coast = None;
        let mut ridge = None;
        for i in 0..4000_i64 {
            let (x, z) = ((i % 63) * 97 - 3000, (i / 63) * 89 - 3000);
            let height = source.height(0, x as f64, z as f64);
            if coast.is_none() && (-1.0..1.0).contains(&height) {
                coast = Some((x, z));
            }
            if ridge.is_none() && height > 45.0 {
                ridge = Some((x, z));
            }
        }
        places.extend(coast);
        places.extend(ridge);
        assert_eq!(places.len(), 3, "landscape lacks a coast or a ridge");
        let mut cells_with_trees = 0;
        for &(x, z) in &places {
            for level in 0..=4_u8 {
                for size in [[34, 34, 34], [7, 41, 13]] {
                    let region = surface_region(&source, level, x, z, size);
                    let filled = fill(&source, level, &region);
                    assert_eq!(
                        filled,
                        reference(&source, level, &region),
                        "{level} {x} {z}"
                    );
                    cells_with_trees += filled
                        .iter()
                        .filter(|&&s| is_feature(&source.palette, s))
                        .count();
                }
            }
        }
        assert!(cells_with_trees > 100, "{cells_with_trees}");
    }

    #[test]
    fn chunks_above_and_below_the_surface_equal_the_reference() {
        // The chunk-aligned regions take their heights and features from the memo of their
        // column of chunks, and columns whose layers the region does not hold skip their
        // surface: chunks, padded chunks and their neighbours above and below the surface, on
        // every level with trees and one without, filled in an order that lets each reuse
        // what the previous ones left (classification first, as a streaming job does).
        let source = scene_like_source();
        let trees = source.trees_in(IAabb::new(
            IVec3::new(900, 0, 2500),
            IVec3::new(1400, 0, 2900),
        ));
        assert!(!trees.is_empty());
        let forest = trees[trees.len() / 3].base;
        let mut skipped = 0;
        for (x, z) in [(forest.x, forest.z), (-256, -2283)] {
            for level in 0..=4_u8 {
                let ground = source.ground_top(x, z);
                let surface = LodKey::containing(level, IVec3::new(x, ground, z));
                for dy in -1..=1 {
                    let key = LodKey::new(level, surface.pos + IVec3::Y * dy);
                    let _ = source.classify(key);
                    let aabb = if dy == 0 {
                        chunk_cells(key)
                    } else {
                        cp_voxel::padded_cells(key)
                    };
                    let region = Region::from_aabb(aabb);
                    assert_eq!(
                        fill(&source, level, &region),
                        reference(&source, level, &region),
                        "{key:?}"
                    );
                    let height = source
                        .terrain
                        .settled_height(level, region.min[0], region.min[2]);
                    skipped += usize::from(!Terrain::surface_decides(
                        level,
                        height,
                        [region.min[1], region.max[1]],
                    ));
                }
            }
        }
        // The chunks below and above the surface skip the surfaces of their columns.
        assert!(skipped >= 5, "{skipped}");
    }

    #[test]
    fn memoised_features_equal_the_plain_evaluation() {
        let source = scene_like_source();
        let placer = source.trees.as_ref().unwrap();
        for level in 0..=TREE_CANOPY_MAX_LEVEL {
            for (x, z) in [(1144, 2701), (1063, 3196), (-3000, 512)] {
                let key = LodKey::containing(level, IVec3::new(x, 20, z));
                let regions = [
                    Region::from_aabb(cp_voxel::padded_cells(key)),
                    Region::from_aabb(chunk_cells(key)),
                    // Not chunk-aligned: evaluated on its own.
                    Region::from_aabb(IAabb::new(
                        IVec3::new(x >> level, 0, z >> level),
                        IVec3::new((x >> level) + 7, 9, (z >> level) + 5),
                    )),
                ];
                for region in regions {
                    let mut memoised = source.landscape_trees(placer, level, &region);
                    memoised
                        .retain(|tree| TreePlacer::reaches(tree, level, LANDSCAPE_TREES, &region));
                    let plain = placer.trees_for(level, &region, LANDSCAPE_TREES, &source.terrain);
                    assert_eq!(memoised, plain, "{level} {region:?}");
                }
            }
        }
    }

    /// The landscape of cp-app's hills scene: taller ridges with snow.
    fn scene_like_source() -> HillsSource {
        let config = HillsConfig {
            hill_amplitude: 26.0,
            ridge_height: 96.0,
            snow_line: 64.0,
            ..HillsConfig::default()
        };
        HillsSource::new(0x00C0_FFEE_2026, config, palette(), &flags()).unwrap()
    }

    #[test]
    fn regions_at_and_above_the_content_bound() {
        let source = source(42);
        // The highest place of a scan, where the ridges come closest to the bound.
        let (x, z) = (0..400_i64)
            .map(|i| ((i % 20) * 211 - 2000, (i / 20) * 199 - 2000))
            .max_by(|a, b| {
                let height = |p: &(i64, i64)| source.height(0, p.0 as f64, p.1 as f64);
                height(a).total_cmp(&height(b))
            })
            .unwrap();
        for level in 0..=3_u8 {
            let first_free = last_centre_below(level, source.top_bound) + 1;
            let (cx, cz) = (x >> level, z >> level);
            // Entirely above the bound (filled without evaluating anything) and straddling it.
            for (low, high) in [
                (first_free, first_free + 6),
                (first_free - 4, first_free + 2),
            ] {
                let region = Region::new([cx - 3, low, cz - 3], [cx + 3, high, cz + 3]);
                let filled = fill(&source, level, &region);
                assert_eq!(filled, reference(&source, level, &region), "{level} {low}");
                if low == first_free {
                    assert!(filled.iter().all(|s| s.is_air()));
                }
            }
        }
    }

    #[test]
    fn regions_at_and_below_the_stone_bound() {
        let source = source(42);
        for level in 0..=6_u8 {
            let top = source.terrain.base_top(level);
            for (x, z) in [(0_i64, 0_i64), (-1234, 777), (5000, -40)] {
                let (cx, cz) = (x >> level, z >> level);
                // Entirely at or below the bound (filled without evaluating anything) and
                // straddling it.
                for (low, high) in [(top - 6, top + 1), (top - 2, top + 5)] {
                    let region = Region::new([cx - 3, low, cz - 2], [cx + 4, high, cz + 3]);
                    let filled = fill(&source, level, &region);
                    assert_eq!(filled, reference(&source, level, &region), "{level} {low}");
                    if high == top + 1 {
                        assert!(filled.iter().all(|&s| s == source.palette.stone));
                    }
                }
            }
            // From just below the bound up through the ground surface and the trees.
            let surface = surface_region(&source, level, 100, -200, [5, 7, 5]);
            let region = Region::new(
                [surface.min[0], top - 1, surface.min[2]],
                [surface.max[0], surface.max[1], surface.max[2]],
            );
            assert_eq!(
                fill(&source, level, &region),
                reference(&source, level, &region)
            );
        }
    }

    /// The classification the slow way: the exact height bounds of all the chunk's columns,
    /// then the same three tests, with no shortcut and no early exit.
    /// The classification the slow way: the analytic bounds of the level, then the extreme
    /// heights of all the columns that settle the chunk's columns, with no early exit.
    fn reference_classify(source: &HillsSource, key: LodKey) -> NodeClass {
        let level = key.level;
        let terrain = &source.terrain;
        let cells = Region::from_aabb(chunk_cells(key));
        let lowest = centre(level, cells.min[1]);
        let highest = centre(level, cells.max[1] - 1);
        let shallows = highest >= terrain.sea_level() - cell_size(level);
        if highest < terrain.min_height(level) && !shallows {
            return source.opaque_ground();
        }
        if lowest >= source.top_bound {
            return NodeClass::Empty;
        }
        // Every height that may settle a column of the chunk: the chunk's columns and the
        // ring of SETTLE_RING columns around them.
        let ring = SETTLE_RING as i64;
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        for z in cells.min[2] - ring..cells.max[2] + ring {
            for x in cells.min[0] - ring..cells.max[0] + ring {
                let height = terrain.height(level, centre(level, x), centre(level, z));
                low = det::min(low, height);
                high = det::max(high, height);
            }
        }
        let above_sea = lowest >= terrain.sea_level();
        let above_ground = above_sea && lowest >= terrain.max_height(level);
        let opaque = !above_ground && highest < low && !shallows;
        let empty = above_sea && (above_ground || high <= lowest);
        if opaque {
            source.opaque_ground()
        } else if !empty || source.trees_may_reach(level, &cells, lowest) {
            NodeClass::Mixed
        } else {
            NodeClass::Empty
        }
    }

    #[test]
    fn classify_equals_the_full_column_scan() {
        let normal_flags = flags();
        let mut dirt_not_opaque = flags();
        dirt_not_opaque[2] = BlockFlags::SOLID;
        let without_trees = HillsConfig {
            tree_density: 0.0,
            ..HillsConfig::default()
        };
        let sources = [
            source(42),
            HillsSource::new(42, without_trees, palette(), &flags()).unwrap(),
            HillsSource::new(7, HillsConfig::default(), palette(), &dirt_not_opaque).unwrap(),
        ];
        let mut rng = cp_core::hash::Rng::new(9, 9);
        let (mut empty, mut opaque, mut mixed) = (0, 0, 0);
        for source in &sources {
            for level in 0..=8_u8 {
                for _ in 0..12 {
                    let x = rng.range_u32(0, 12_000) as i32 - 6000;
                    let z = rng.range_u32(0, 12_000) as i32 - 6000;
                    let ground = IVec3::new(x, source.ground_top(x, z), z);
                    let surface = LodKey::containing(level, ground);
                    for dy in -2..=3 {
                        let key = LodKey::new(level, surface.pos + IVec3::Y * dy);
                        let class = source.classify(key);
                        assert_eq!(class, reference_classify(source, key), "{key:?}");
                        // And it is true of the cells (contract §5.1): Empty is all air,
                        // Opaque all opaque.
                        if level <= 4 && class != NodeClass::Mixed {
                            let cells = chunk_cells(key);
                            let mut out = vec![AIR; 32 * 32 * 32];
                            source.fill(level, cells, &mut out, &|| false).unwrap();
                            let table = if std::ptr::eq(source, &sources[2]) {
                                &dirt_not_opaque
                            } else {
                                &normal_flags
                            };
                            let ok = |state: &BlockStateId| match class {
                                NodeClass::Empty => state.is_air(),
                                _ => is_opaque(table, *state),
                            };
                            assert!(out.iter().all(ok), "{key:?} {class:?}");
                        }
                        match class {
                            NodeClass::Empty => empty += 1,
                            NodeClass::Opaque => opaque += 1,
                            NodeClass::Mixed => mixed += 1,
                        }
                    }
                }
            }
        }
        assert!(
            empty > 100 && opaque > 100 && mixed > 100,
            "{empty} {opaque} {mixed}"
        );
    }

    #[test]
    fn padded_halos_equal_the_neighbour_cells() {
        let source = source(5);
        let trees = source.trees_in(IAabb::new(IVec3::splat(-200), IVec3::splat(200)));
        let tree = trees[0].base;
        for level in 0..=3_u8 {
            let key = LodKey::containing(level, tree);
            let padded = cp_voxel::padded_cells(key);
            let mut halo = vec![AIR; cp_voxel::region_volume(padded)];
            source.fill(level, padded, &mut halo, &|| false).unwrap();
            // Every cell of the padded fill equals the same cell of a fill of its own chunk.
            for neighbour in (0..27).map(|i| IVec3::new(i % 3 - 1, i / 9 - 1, (i / 3) % 3 - 1)) {
                let other = LodKey::new(level, key.pos + neighbour);
                let cells = chunk_cells(other);
                let mut chunk = vec![AIR; 32 * 32 * 32];
                source.fill(level, cells, &mut chunk, &|| false).unwrap();
                for y in cells.min.y..cells.max.y {
                    for z in cells.min.z..cells.max.z {
                        for x in cells.min.x..cells.max.x {
                            let cell = IVec3::new(x, y, z);
                            if padded.contains(cell) {
                                assert_eq!(
                                    halo[cp_voxel::region_index(padded, cell)],
                                    chunk[cp_voxel::region_index(cells, cell)]
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cancel_stops_the_fill() {
        let source = source(1);
        let region = cp_voxel::padded_cells(LodKey::lod0(IVec3::ZERO));
        let mut out = vec![AIR; cp_voxel::region_volume(region)];
        assert_eq!(source.fill(0, region, &mut out, &|| true), Err(Cancelled));
        let calls = core::cell::Cell::new(0);
        let late = || {
            calls.set(calls.get() + 1);
            calls.get() > 500
        };
        assert_eq!(source.fill(0, region, &mut out, &late), Err(Cancelled));
        assert_eq!(calls.get(), 501);
    }

    #[test]
    #[should_panic(expected = "fill: the output holds")]
    fn a_wrong_buffer_length_is_a_bug() {
        let source = source(1);
        let mut out = vec![AIR; 10];
        let _ = source.fill(0, chunk_cells(LodKey::lod0(IVec3::ZERO)), &mut out, &|| {
            false
        });
    }

    #[test]
    fn identity_covers_seed_config_and_palette() {
        let a = source(1);
        assert_eq!(a.identity().key, "cubeplanet:hills");
        assert_eq!(a.identity().version, HillsSource::VERSION);
        assert_eq!(a.identity().seed, 1);
        assert_eq!(a.identity(), source(1).identity());
        assert_ne!(a.identity(), source(2).identity());
        let config = HillsConfig {
            sea_level: 3,
            ..HillsConfig::default()
        };
        let b = HillsSource::new(1, config, palette(), &flags()).unwrap();
        assert_ne!(a.identity().macro_hash, b.identity().macro_hash);
        let other_palette = TerrainPalette {
            key_hash: 77,
            ..palette()
        };
        let c = HillsSource::new(1, HillsConfig::default(), other_palette, &flags()).unwrap();
        assert_ne!(a.identity().macro_hash, c.identity().macro_hash);
        let bad = TerrainPalette {
            water: BlockStateId::UNCHANGED,
            ..palette()
        };
        assert!(HillsSource::new(1, HillsConfig::default(), bad, &flags()).is_err());
    }

    #[test]
    fn invalid_keys_get_safe_answers() {
        let source = source(1);
        let key = LodKey::new(MAX_LOD_LEVEL + 1, IVec3::ZERO);
        assert_eq!(source.classify(key), NodeClass::Mixed);
        assert!(!source.subtree_empty(key));
    }

    #[test]
    fn without_opaque_ground_nothing_is_opaque() {
        let mut flags = flags();
        flags[2] = BlockFlags::SOLID; // dirt not opaque
        let source = HillsSource::new(1, HillsConfig::default(), palette(), &flags).unwrap();
        let deep = LodKey::new(2, IVec3::new(0, -3, 0));
        assert_eq!(source.classify(deep), NodeClass::Mixed);
        assert_eq!(self::source(1).classify(deep), NodeClass::Opaque);
    }

    #[test]
    fn helpers_agree_with_the_fill() {
        let source = source(3);
        // The ground states of the test palette are the ids 1 to 6 and 16 to 18.
        let is_ground =
            |state: BlockStateId| (1..=6).contains(&state.0) || (16..=18).contains(&state.0);
        for (x, z) in [(0, 0), (-77, 140), (1000, -3)] {
            let top = source.ground_top(x, z);
            let column = IAabb::new(IVec3::new(x, top - 2, z), IVec3::new(x + 1, top + 2, z + 1));
            let mut out = vec![AIR; 4];
            source.fill(0, column, &mut out, &|| false).unwrap();
            assert!(out[..3].iter().all(|&s| is_ground(s)), "{out:?}");
            assert!(!is_ground(out[3]), "{out:?}");
        }
        let (low, high) = source.height_bounds(0);
        assert!(low < high);
        assert!(
            source
                .trees_in(IAabb::new(IVec3::ZERO, IVec3::ZERO))
                .is_empty()
        );
    }
}
