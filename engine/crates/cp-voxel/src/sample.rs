//! Padded samples into reused buffers, and the family sample (STREAMING.md §3.2, §5.2).
//!
//! [`VoxelSnapshot::try_sample_padded_with`] is [`VoxelSnapshot::try_sample_padded`] with the
//! caller's buffer instead of a new 157,216-byte allocation per chunk.
//! [`VoxelSnapshot::try_sample_padded_family`] makes the eight padded children of a parent
//! from one `fill` of their common region (66³ cells instead of 8 · 34³, `(66 + 2)²` columns
//! instead of `8 · (34 + 2)²` for a column-first generator). Both are exact: they give the
//! cells and authored masks of `try_sample_padded`, overrides included, because a fill never
//! depends on the region asked for ([`crate::BaseSource`]) and the overlays are the same.

use core::fmt;

use cp_core::coords::{CHUNK_SIZE, LodKey};
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};

use crate::base::{Cancelled, padded_cells};
use crate::mask::CellMask;
use crate::padded::{PADDED_SIZE, PADDED_VOLUME, PaddedChunk};
use crate::snapshot::{VoxelSnapshot, overlay_face, overlay_interior};

/// Edge of the family region in cells: two chunks plus a one-cell halo on each side.
pub const FAMILY_REGION_SIZE: usize = 2 * CHUNK_SIZE as usize + 2;

/// Number of cells of the family region: `66³ = 287,496` (1,149,984 bytes of states).
pub const FAMILY_REGION_VOLUME: usize =
    FAMILY_REGION_SIZE * FAMILY_REGION_SIZE * FAMILY_REGION_SIZE;

/// Children of one parent.
const FAMILY: usize = 8;

/// The cells that the family sample of `parent` fills: cells of level `parent.level − 1`,
/// `[64 · parent.pos − 1, 64 · parent.pos + 65)` on every axis, the eight children's padded
/// regions together ([`FAMILY_REGION_VOLUME`] cells).
///
/// # Panics
/// If `parent.level == 0`.
#[must_use]
pub fn family_cells(parent: LodKey) -> IAabb {
    assert!(
        parent.level > 0,
        "family_cells: a level-0 chunk has no children"
    );
    let min = parent.pos * (2 * CHUNK_SIZE);
    IAabb::new(min - 1, min + IVec3::splat(2 * CHUNK_SIZE + 1))
}

/// Returned by a cancelled [`VoxelSnapshot::try_sample_padded_with`]: the caller's buffer
/// comes back, with unspecified contents.
pub struct SampleCancelled {
    /// The buffer that was passed in ([`PADDED_VOLUME`] cells).
    pub cells: Box<[BlockStateId]>,
}

impl fmt::Debug for SampleCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleCancelled")
            .field("cells", &self.cells.len())
            .finish()
    }
}

impl fmt::Display for SampleCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&Cancelled, f)
    }
}

impl std::error::Error for SampleCancelled {}

/// Per-thread scratch of the family sample: the 66³ region (allocated on first use,
/// 1,149,984 bytes) and up to eight spare padded buffers (157,216 bytes each), about 2.4 MB in
/// all. Reusing it, a family sample allocates only the padded buffers it has no spare for.
#[derive(Default)]
pub struct FamilyScratch {
    /// The family region in `fill` layout; empty until the first family sample.
    region: Vec<BlockStateId>,
    /// Spare buffers of [`PADDED_VOLUME`] cells.
    spare: Vec<Box<[BlockStateId]>>,
}

impl FamilyScratch {
    /// An empty scratch; it allocates on its first family sample.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Takes the cells of a padded chunk back for the next family sample
    /// ([`PaddedChunk::into_parts`]); the authored mask is dropped. Keeps at most eight spare
    /// buffers and drops the others.
    pub fn recycle(&mut self, padded: PaddedChunk) {
        let (_, cells, _) = padded.into_parts();
        if self.spare.len() < FAMILY {
            self.spare.push(cells);
        }
    }
}

impl fmt::Debug for FamilyScratch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FamilyScratch")
            .field("region_cells", &self.region.len())
            .field("spare_buffers", &self.spare.len())
            .finish()
    }
}

/// Copies the padded region of the child at cell offset `offset` (`32 · (dx, dy, dz)`) out of
/// the family region into `cells` (padded index order).
fn copy_child(region: &[BlockStateId], offset: IVec3, cells: &mut [BlockStateId]) {
    const S: usize = FAMILY_REGION_SIZE;
    const P: usize = PADDED_SIZE;
    let [ox, oy, oz] = offset.to_array().map(|o| o as usize);
    for py in 0..P {
        for pz in 0..P {
            let from = ox + (oz + pz) * S + (oy + py) * S * S;
            let to = pz * P + py * P * P;
            cells[to..to + P].copy_from_slice(&region[from..from + P]);
        }
    }
}

impl VoxelSnapshot {
    /// [`VoxelSnapshot::try_sample_padded`] into the caller's buffer, which must hold exactly
    /// [`PADDED_VOLUME`] cells (its contents do not matter: the fill writes every cell). The
    /// result owns the buffer; [`PaddedChunk::into_parts`] gives it back.
    ///
    /// # Errors
    /// [`SampleCancelled`] with the buffer when `cancel` fires during the fill.
    ///
    /// # Panics
    /// If `cells.len() != PADDED_VOLUME`.
    pub fn try_sample_padded_with(
        &self,
        key: LodKey,
        cancel: &dyn Fn() -> bool,
        mut cells: Box<[BlockStateId]>,
    ) -> Result<PaddedChunk, SampleCancelled> {
        cp_core::profile_scope!("cp_voxel::sample_padded_with");
        assert_eq!(
            cells.len(),
            PADDED_VOLUME,
            "try_sample_padded_with: the buffer must hold exactly 34^3 cells"
        );
        if self
            .base
            .fill(key.level, padded_cells(key), &mut cells, cancel)
            .is_err()
        {
            return Err(SampleCancelled { cells });
        }
        Ok(self.compose_padded(key, cells))
    }

    /// Apply the regular halo and authored mask to a prefilled base buffer.
    /// The caller must supply the same 34³ cells as the base at this key.
    #[must_use]
    pub fn compose_padded(&self, key: LodKey, mut cells: Box<[BlockStateId]>) -> PaddedChunk {
        let authored = self.overlay_padded(key, &mut cells);
        PaddedChunk::new(key, cells, authored)
    }

    /// The eight padded children of `parent` (level `>= 1`) in [`LodKey::children`] order,
    /// from one `base.fill` of [`family_cells`]`(parent)` into `scratch`: each child is the
    /// 34³ block at cell offset `32 · (dx, dy, dz)` with the overrides of the child and of its
    /// six face neighbours applied exactly as [`VoxelSnapshot::try_sample_padded`] applies
    /// them, so every child equals `try_sample_padded(child)`, cells and authored mask.
    ///
    /// The children's buffers come from `scratch` ([`FamilyScratch::recycle`]) or are
    /// allocated.
    ///
    /// # Errors
    /// [`Cancelled`] when `cancel` fires during the fill; `scratch` keeps its buffers.
    ///
    /// # Panics
    /// If `parent.level == 0`.
    pub fn try_sample_padded_family(
        &self,
        parent: LodKey,
        cancel: &dyn Fn() -> bool,
        scratch: &mut FamilyScratch,
    ) -> Result<[PaddedChunk; 8], Cancelled> {
        self.sample_family_using(parent, scratch, |region, cells| {
            self.base.fill(parent.level - 1, region, cells, cancel)
        })
    }

    /// Like [Self::try_sample_padded_family], allowing a mesher to collect fine
    /// detail during the base fill. The callback must produce identical base cells.
    pub fn sample_family_using(
        &self,
        parent: LodKey,
        scratch: &mut FamilyScratch,
        fill: impl FnOnce(IAabb, &mut [BlockStateId]) -> Result<(), Cancelled>,
    ) -> Result<[PaddedChunk; 8], Cancelled> {
        cp_core::profile_scope!("cp_voxel::sample_padded_family");
        let region = family_cells(parent);
        let FamilyScratch {
            region: cells,
            spare,
        } = scratch;
        cells.resize(FAMILY_REGION_VOLUME, BlockStateId::AIR);
        fill(region, cells)?;
        let children = parent.children();
        Ok(core::array::from_fn(|octant| {
            let key = children[octant];
            let mut padded = spare
                .pop()
                .unwrap_or_else(|| vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice());
            copy_child(
                cells,
                LodKey::octant_offset(octant) * CHUNK_SIZE,
                &mut padded,
            );
            let authored = self.overlay_padded(key, &mut padded);
            PaddedChunk::new(key, padded, authored)
        }))
    }

    /// Writes the overrides of `key` and of its six face neighbours over the base cells of
    /// its padded chunk, as [`VoxelSnapshot::try_sample_padded`] does, and returns the chunk's
    /// authored mask.
    fn overlay_padded(&self, key: LodKey, cells: &mut [BlockStateId]) -> Option<Box<CellMask>> {
        let own = self.layers.layer(key);
        if let Some(layer) = own {
            overlay_interior(cells, layer);
        }
        for face in Face::ALL {
            let neighbour = LodKey::new(key.level, key.pos + face.normal());
            if let Some(layer) = self.layers.layer(neighbour) {
                overlay_face(cells, layer, face);
            }
        }
        own.and_then(|layer| layer.authored.clone())
    }
}
