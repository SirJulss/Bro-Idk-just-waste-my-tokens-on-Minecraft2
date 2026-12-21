//! Ray-query triangle data and camera-relative instance table. No GPU required.

use super::{AsUpdate, RaySettings};
use crate::voxel::{ChunkId, CoarseCorners, GridPose, MAX_ITEM_QUADS, MESH_LAYERS, PreparedChunk};
use cp_core::coords::{CHUNK_SIZE, MAX_LOD_LEVEL};
use cp_core::math::{DMat4, DVec3, IVec3};
use cp_core::quad::{PackedQuad, QUAD_INDEX_PATTERN};
use std::collections::BTreeMap;

/// Resident, enabled chunk geometry. Exclude inactive fade layers and masked
/// walls from the submitted quads. Each mesh revision is immutable.
#[derive(Clone, Copy, Debug)]
pub struct ResidentMesh<'a> {
    /// Slot and generation of the scene chunk.
    pub chunk: ChunkId,
    /// Change whenever the geometry, material or active quad subset changes.
    pub revision: u64,
    /// Current grid rotation and translation, in the camera's reference frame.
    pub pose: GridPose,
    /// Grid-local min corner in level-zero voxels.
    pub origin: IVec3,
    /// Cell size is 2^level metres.
    pub level: u8,
    /// The enabled faces in upload order.
    pub quads: &'a [PackedQuad],
    /// Where the G-buffer draws the corners of a coarse mesh.
    pub corners: CoarseCorners,
}

impl<'a> ResidentMesh<'a> {
    /// Borrow an upload for a chunk whose entire mesh is active, with every corner on its
    /// lattice place.
    pub fn from_prepared(
        chunk: ChunkId,
        revision: u64,
        pose: GridPose,
        mesh: &'a PreparedChunk,
    ) -> Self {
        Self {
            chunk,
            revision,
            pose,
            origin: mesh.origin(),
            level: mesh.level(),
            quads: mesh.quads(),
            corners: CoarseCorners::default(),
        }
    }

    fn distance_squared(self, eye: DVec3) -> Result<f64, &'static str> {
        if self.level > MAX_LOD_LEVEL
            || !self.pose.rotation.is_normalized()
            || !self.pose.translation.is_finite()
        {
            return Err("invalid ray mesh pose or level");
        }
        // The box of the chunk as it is drawn, as WGSL `item_bounds`: the far levels move its
        // upper corner with its planes.
        let edge = IVec3::splat(CHUNK_SIZE << self.level);
        let lo = self
            .corners
            .plane_move(self.origin, self.level)
            .min(cp_core::math::Vec3::ZERO)
            .as_dvec3();
        let edge = edge.as_dvec3()
            + self
                .corners
                .plane_move(self.origin + edge, self.level)
                .as_dvec3();
        let point = self.pose.frame_to_grid(eye) - self.origin.as_dvec3();
        if !point.is_finite() {
            return Err("non-finite ray mesh coordinates");
        }
        // Exact point-to-oriented-chunk distance, including negative axes and
        // cases where the chunk's min corner is outside the pickup radius.
        let mut squared = 0.;
        for axis in 0..3 {
            let d = point[axis] - cp_core::det::clamp(point[axis], lo[axis], edge[axis]);
            squared += d * d;
        }
        Ok(squared)
    }

    fn instance(self, eye: DVec3, custom_data: u32) -> TlasInput {
        // Cancel the frame translation before narrowing. A world-space f32
        // transform would lose the entire local mesh on a distant planet.
        let translation =
            (self.pose.translation - eye) + self.pose.rotation * self.origin.as_dvec3();
        let m = DMat4::from_rotation_translation(self.pose.rotation, translation);
        let rows = m.transpose().to_cols_array();
        TlasInput {
            chunk: self.chunk,
            transform: std::array::from_fn(|i| rows[i] as f32),
            custom_data,
            mask: 0xff,
        }
    }
}

/// One indexed triangle geometry per resident chunk. Elements are tightly
/// packed and may be uploaded with bytemuck::cast_slice.
#[derive(Clone, Debug)]
pub struct BlasInput {
    /// Four local positions in metres per quad, Float32x3 at a 12-byte stride.
    pub vertices: Vec<[f32; 3]>,
    /// Two outward-facing triangles per quad.
    pub indices: Vec<u32>,
    /// Material id and face index. Primitive k reads surfaces[k / 2].
    pub surfaces: Vec<[u32; 2]>,
}

impl BlasInput {
    /// Apply the voxel vertex-pulling corner order to a chunk-local mesh.
    ///
    /// # Errors
    /// Malformed packed words, unsupported level, empty or oversized mesh.
    pub fn new(quads: &[PackedQuad], level: u8) -> Result<Self, &'static str> {
        Self::placed(quads, level, IVec3::ZERO, CoarseCorners::default())
    }

    /// [`Self::new`] with the corners where the G-buffer draws them, for a chunk at `origin`.
    fn placed(
        quads: &[PackedQuad],
        level: u8,
        origin: IVec3,
        corners: CoarseCorners,
    ) -> Result<Self, &'static str> {
        if level > MAX_LOD_LEVEL
            || quads.is_empty()
            || quads.len() > MAX_ITEM_QUADS as usize * MESH_LAYERS
        {
            return Err("invalid BLAS geometry size or level");
        }
        let mut vertices = Vec::with_capacity(quads.len() * 4);
        let mut indices = Vec::with_capacity(quads.len() * 6);
        let mut surfaces = Vec::with_capacity(quads.len());
        for (i, &quad) in quads.iter().enumerate() {
            quad.validate_at_level(level)
                .map_err(|_| "invalid packed ray quad")?;
            let base = vertices.len() as u32;
            vertices.extend(
                corners
                    .vertices(quad, (i, quads.len()), origin, level)
                    .map(|p| p.to_array()),
            );
            indices.extend(QUAD_INDEX_PATTERN.map(|i| base + i));
            surfaces.push([u32::from(quad.material().0), quad.face().index() as u32]);
        }
        Ok(Self {
            vertices,
            indices,
            surfaces,
        })
    }

    /// Safe wgpu size descriptor. This path traces opaque triangle geometry.
    #[must_use]
    pub fn descriptor(&self) -> wgpu::BlasTriangleGeometrySizeDescriptor {
        wgpu::BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: self.vertices.len() as u32,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(self.indices.len() as u32),
            flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
        }
    }
}

/// One frame's instance before binding its GPU BLAS handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TlasInput {
    /// Geometry key in [RayScene].
    pub chunk: ChunkId,
    /// Camera-relative affine transform as three rows of four floats.
    pub transform: [f32; 12],
    /// Lower 24 bits only. Index into [RayFrame::quad_offsets].
    pub custom_data: u32,
    /// Visibility mask shared by shadow and diffuse rays.
    pub mask: u8,
}

impl TlasInput {
    /// Pair an input with the corresponding uploaded BLAS, without submitting work.
    pub fn bind(self, blas: &wgpu::Blas) -> wgpu::TlasInstance {
        wgpu::TlasInstance::new(blas, self.transform, self.custom_data, self.mask)
    }
}

/// Complete CPU input for one TLAS and the corresponding BLAS build list.
#[derive(Clone, Debug, Default)]
pub struct RayFrame {
    /// Current in-range geometry in stable chunk order.
    pub instances: Vec<TlasInput>,
    /// Keys of new BLAS data to upload this frame, in build order.
    pub builds: Vec<ChunkId>,
    /// Count of requests waiting for a later budget.
    pub deferred: usize,
    /// First quad of each instance in the concatenated surfaces array.
    pub quad_offsets: Vec<u32>,
}

#[derive(Debug)]
struct Cached {
    revision: u64,
    level: u8,
    corners: CoarseCorners,
    built: u64,
    geometry: BlasInput,
}

impl Cached {
    fn matches(&self, item: ResidentMesh<'_>) -> bool {
        self.revision == item.revision
            && self.level == item.level
            && self.corners == item.corners
            && self.geometry.surfaces.len() == item.quads.len()
    }
}

/// Cache of CPU inputs keyed by generation-safe chunk ids.
#[derive(Debug, Default)]
pub struct RayScene {
    cache: BTreeMap<ChunkId, Cached>,
    #[cfg(any(test, feature = "ray-query"))]
    surface_revision: u64,
}

impl RayScene {
    #[cfg(any(test, feature = "ray-query"))]
    pub(super) fn surface_key(&self, material_count: usize) -> (u64, usize) {
        (self.surface_revision, material_count)
    }

    #[cfg(any(test, feature = "ray-query"))]
    pub(super) fn surface_words(
        &self,
        material_count: usize,
    ) -> Result<Vec<[u32; 2]>, &'static str> {
        // Same stable order as the instance offsets built in prepare().
        let capacity = self
            .cache
            .values()
            .map(|mesh| mesh.geometry.surfaces.len())
            .sum();
        let mut words = Vec::with_capacity(capacity);
        for mesh in self.cache.values() {
            let surfaces = &mesh.geometry.surfaces;
            if surfaces
                .iter()
                .any(|pair| pair[0] as usize >= material_count)
            {
                return Err("invalid ray material id");
            }
            words.extend_from_slice(surfaces);
        }
        Ok(words)
    }

    #[cfg(any(test, feature = "ray-query"))]
    pub(super) fn release_build_inputs(&mut self, frame: &RayFrame) {
        // The native BLAS owns geometry after the upload, and the original
        // packed quads remain available in the scene for an explicit refresh.
        // Keep only what the per-instance material lookup still needs.
        for id in &frame.builds {
            if let Some(entry) = self.cache.get_mut(id) {
                entry.geometry.vertices = Vec::new();
                entry.geometry.indices = Vec::new();
            }
        }
    }

    /// Prepare at most `budget` BLAS meshes. Changed or missing meshes come
    /// first in chunk order, then unchanged refreshes in oldest-first order.
    /// Always rebuild camera-relative TLAS inputs. A deferred replacement
    /// cannot keep its outdated geometry visible.
    ///
    /// # Errors
    /// Invalid settings, camera, mesh, duplicate ids, or table overflow.
    pub fn prepare(
        &mut self,
        resident: &[ResidentMesh<'_>],
        eye: DVec3,
        settings: RaySettings,
        frame: u64,
        budget: usize,
    ) -> Result<RayFrame, &'static str> {
        settings.validate()?;
        if !eye.is_finite() {
            return Err("invalid ray camera");
        }
        let mut visible = BTreeMap::new();
        let mut pending = Vec::new();
        let range = f64::from(settings.range_m);
        let mut quads = 0u32;
        for &item in resident {
            if item.quads.is_empty() || item.distance_squared(eye)? > range * range {
                continue;
            }
            if visible.insert(item.chunk, item).is_some() {
                return Err("duplicate ray chunk");
            }
            let count = u32::try_from(item.quads.len()).map_err(|_| "too many ray quads")?;
            quads = quads
                .checked_add(count)
                .ok_or("ray surface table overflow")?;
            let cached = self
                .cache
                .get(&item.chunk)
                .filter(|entry| entry.matches(item));
            if let Some(entry) = cached {
                let due = match settings.as_update {
                    AsUpdate::OnChange => false,
                    AsUpdate::EveryFrame => true,
                    AsUpdate::EveryN(n) => frame.saturating_sub(entry.built) >= u64::from(n),
                };
                if due {
                    pending.push((true, entry.built, item.chunk));
                }
            } else {
                pending.push((false, 0, item.chunk));
            }
        }
        if visible.len() > 1 << 24 {
            return Err("ray instance index exceeds 24 bits");
        }
        pending.sort_unstable();
        let mut result = RayFrame {
            deferred: pending.len().saturating_sub(budget),
            ..Default::default()
        };
        // Stage validation and expansion first, so one bad mesh cannot leave
        // half of a failed frame resident in the next frame.
        let mut changes = Vec::new();
        for (_, _, id) in pending.into_iter().take(budget) {
            let item = visible[&id];
            let geometry = BlasInput::placed(item.quads, item.level, item.origin, item.corners)?;
            changes.push((
                id,
                Cached {
                    revision: item.revision,
                    level: item.level,
                    corners: item.corners,
                    built: frame,
                    geometry,
                },
            ));
            result.builds.push(id);
        }
        #[cfg(any(test, feature = "ray-query"))]
        let previous = self.cache.len();
        self.cache
            .retain(|id, entry| visible.get(id).is_some_and(|item| entry.matches(*item)));
        // Retention removes every stale revision. Replacing N chunks with N
        // others changes the tables too, even though final counts coincide.
        // An unchanged BLAS refresh replaces an existing key and is free here.
        #[cfg(any(test, feature = "ray-query"))]
        let kept = self.cache.len();
        self.cache.extend(changes);
        #[cfg(any(test, feature = "ray-query"))]
        if kept != previous || self.cache.len() != kept {
            self.surface_revision = self.surface_revision.wrapping_add(1);
        }
        let mut offset = 0;
        for (&id, entry) in &self.cache {
            let slot = result.instances.len() as u32;
            result.instances.push(visible[&id].instance(eye, slot));
            result.quad_offsets.push(offset);
            offset += entry.geometry.surfaces.len() as u32;
        }
        Ok(result)
    }

    /// The cached chunk-local geometry for a current instance.
    #[must_use]
    pub fn geometry(&self, id: ChunkId) -> Option<&BlasInput> {
        self.cache.get(&id).map(|entry| &entry.geometry)
    }
}
