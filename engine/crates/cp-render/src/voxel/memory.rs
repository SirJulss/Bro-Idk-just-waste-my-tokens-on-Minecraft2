//! The memory report of the voxel renderer (docs/STREAMING.md §6.11): bytes of the GPU
//! resources it created, by kind, from their sizes (not what the driver adds for alignment).

/// GPU memory of a [`VoxelRenderer`](super::VoxelRenderer) in bytes, from the resources it
/// created. `total` is the sum of the other fields.
///
/// Not counted: the overlay's font atlas and instance buffer, the frame graph's timestamp
/// query and resolve buffers (a few KiB each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    /// The quad pool.
    pub pool: u64,
    /// The draw item table, the indirect arguments, buckets and counters of both culling
    /// phases, the cull scratch and the static index buffer.
    pub items: u64,
    /// The object table and the uniform buffers.
    pub objects: u64,
    /// The transient render targets of the frame graph (G-buffer, depth, HDR, overdraw).
    pub targets: u64,
    /// The two history textures of temporal anti-aliasing.
    pub history: u64,
    /// The Hi-Z pyramid and the per-item history of the culling phases.
    pub hiz: u64,
    /// The block texture array and the material table.
    pub textures: u64,
    /// The ground map (plane or faces) and its relief.
    pub ground_maps: u64,
    /// Read-back buffers: the counter ring and a pending depth read-back.
    pub staging: u64,
    /// Everything above.
    pub total: u64,
}

impl MemoryReport {
    /// The report with `total` set to the sum of the other fields.
    #[must_use]
    pub fn summed(mut self) -> Self {
        self.total = self.pool
            + self.items
            + self.objects
            + self.targets
            + self.history
            + self.hiz
            + self.textures
            + self.ground_maps
            + self.staging;
        self
    }
}

/// Bytes of a texture with every mip level and layer (no alignment or padding).
pub(crate) fn texture_bytes(texture: &wgpu::Texture) -> u64 {
    let format = texture.format();
    let texel = format
        .block_copy_size(None)
        .or_else(|| format.block_copy_size(Some(wgpu::TextureAspect::DepthOnly)))
        .map_or(4, u64::from);
    let layers = u64::from(texture.depth_or_array_layers());
    (0..texture.mip_level_count())
        .map(|level| {
            let width = (texture.width() >> level).max(1);
            let height = (texture.height() >> level).max(1);
            u64::from(width) * u64::from(height) * texel * layers
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_total_is_the_sum_of_the_parts() {
        let report = MemoryReport {
            pool: 1,
            items: 2,
            objects: 4,
            targets: 8,
            history: 16,
            hiz: 32,
            textures: 64,
            ground_maps: 128,
            staging: 256,
            total: 0,
        }
        .summed();
        assert_eq!(report.total, 511);
    }
}
