//! E4's mesh backend. It also measures the body albedo of D19 from the root-level meshes
//! (UNIVERSUM.md §5.5): candidates by root chunk, replaced when the chunk is prepared again.
//! The eight root meshes of every body are built for D19 at load
//! ([`UniverseBackend::measure_roots`]), so the measured faces do not wait for the streamer.
//! The same measurement runs without a scene object for CPU work ([`UniverseBackend::register_roots`],
//! L37 (1)).
use super::albedo::{BodyAlbedo, RootChunk, RootQuad};
use crate::scene::{generators::CubeSource, stream_glue::PreparedBackend};
use cp_core::{coords::ChunkKey, face::Face, ids::GridId, math::DVec3};
use cp_jobs::JobSystem;
use cp_mesh::{ChunkMesh, Layer, MeshInput, MeshTables, Mesher};
use cp_render::voxel::{ObjectId, PreparedChunk};
use cp_stream::{MeshBackend, RootSet};
use cp_universe::CubeDef;
use cp_voxel::{NodeClass, VoxelSnapshot};
use std::{
    collections::BTreeMap,
    sync::{OnceLock, PoisonError, RwLock},
};

struct Roots {
    cube: CubeDef,
    src: CubeSource,
    albedo: BodyAlbedo,
}
pub struct UniverseBackend {
    inner: PreparedBackend,
    colors: Vec<cp_render::material::GpuMaterial>,
    roots: RwLock<BTreeMap<GridId, Roots>>,
}
impl UniverseBackend {
    pub(super) fn new(colors: Vec<cp_render::material::GpuMaterial>) -> Self {
        Self {
            inner: PreparedBackend::new(),
            colors,
            roots: Default::default(),
        }
    }
    /// Registers `grid` with the object that draws it and with the data of its D19 roots.
    pub(super) fn register(&self, grid: GridId, obj: ObjectId, cube: &CubeDef, src: CubeSource) {
        self.inner.register(grid, obj);
        self.register_roots(grid, cube, src);
    }
    /// The D19 half of [`Self::register`]: the cube and the generator of `grid`, whose root
    /// meshes [`Self::measure_roots`] measures, without a scene object. A grid registered only
    /// so has measured faces but no chunk that can be prepared for drawing: the GPU-free entry
    /// of L37 (1) ([`super::Worlds::without_scene`]).
    pub(super) fn register_roots(&self, grid: GridId, cube: &CubeDef, src: CubeSource) {
        self.roots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                grid,
                Roots {
                    cube: cube.clone(),
                    src,
                    albedo: Default::default(),
                },
            );
    }
    /// The six cached D19 face colours of `grid`; `fallback` (the system file's
    /// `albedo · tint`) until all eight root chunks have contributed.
    pub(super) fn albedo(&self, grid: GridId, fallback: DVec3) -> [DVec3; 6] {
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        roots[&grid].albedo.faces(fallback)
    }
    /// The six face colours of `grid` as `light::calculate` reads them, by grid: those of
    /// [`Self::albedo`], or `None` for a grid whose roots are not registered (a body without a
    /// voxel world). The runtime's grids and those of the GPU-free entry read alike (L37 (1)).
    pub(super) fn faces(&self, grid: GridId, fallback: DVec3) -> Option<[DVec3; 6]> {
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        roots.get(&grid).map(|r| r.albedo.faces(fallback))
    }
    /// How many of the eight root chunks of `grid` have contributed.
    #[cfg(test)]
    pub(super) fn roots_contributed(&self, grid: GridId) -> usize {
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        roots[&grid].albedo.contributed()
    }
    /// Records that the root chunk `key` is void: it contributes no candidate and counts as
    /// contributed (§5.5).
    fn root_void(&self, key: ChunkKey) {
        if let Some(root) = self
            .roots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&key.grid)
            && key.lod.level == root.cube.root_level()
        {
            root.albedo.set_void(key.lod.pos.to_array(), true);
        }
    }
    /// Builds the eight root meshes of every body in `worlds` from its snapshot, as the
    /// streamer's single jobs do (classify, padded sample, mesh with the same tables), and takes
    /// their candidates, all on `jobs` before the first frame. Every body therefore switches to
    /// its measured faces at load, Heimat included: the streamer prepares the roots of a body it
    /// refines only when it needs them, so waiting for its `prepare` made the instant of the
    /// switch depend on the streaming history (Heimat had 2 of 8 roots after one settle,
    /// L32 (1), (10)). A root that classifies empty is void. A root whose build fails keeps
    /// nothing, so its body stays on `albedo · tint` until the streamer prepares that root; the
    /// failure is logged and returned with its reason (L37 (1)). The streamer's own `prepare` of
    /// a root later replaces these candidates (the same ones while the world is unedited). The
    /// build state of the roots is not read from the streamer each frame any more: it changes
    /// only through edits, which E4 does not make, and the reading (`Streamer::cut`, a pass over
    /// the whole node arena) cost up to 92 µs per frame at the median and up to 2.8 ms (review
    /// of round 4). Edits will have to measure the roots they touch again.
    pub(super) fn measure_roots(
        &self,
        jobs: &JobSystem,
        tables: MeshTables<'_>,
        worlds: &[(GridId, &VoxelSnapshot)],
    ) -> Vec<(ChunkKey, String)> {
        let mut keys: Vec<(ChunkKey, &VoxelSnapshot)> = Vec::new();
        {
            let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
            for (grid, snapshot) in worlds {
                let Some(root) = roots.get(grid) else {
                    continue;
                };
                for lod in RootSet::body(root.cube.root_level()).keys() {
                    keys.push((ChunkKey::new(*grid, lod), *snapshot));
                }
            }
        }
        let built: Vec<OnceLock<Built>> = keys.iter().map(|_| OnceLock::new()).collect();
        jobs.par_for(keys.len(), 1, |i| {
            let (key, snapshot) = keys[i];
            // Each index is built exactly once.
            let _ = built[i].set(self.build_root(key, snapshot, tables));
        });
        // In key order. The means do not depend on it anyway: per column the greatest height
        // wins, the first chunk in key order on a tie.
        let mut failed = Vec::new();
        for ((key, _), outcome) in keys.into_iter().zip(built) {
            match outcome.into_inner().expect("par_for runs every index") {
                Built::Chunk(chunk) => self.root_prepared(key, chunk),
                Built::Void => self.root_void(key),
                Built::Failed(reason) => {
                    log::warn!(
                        "D19: root chunk {:?} of {:?} failed to build at load ({reason}); its body \
                         keeps albedo · tint until the streamer prepares that root (L37 (1))",
                        key.lod,
                        key.grid
                    );
                    failed.push((key, reason));
                }
            }
        }
        failed
    }
    /// One root chunk of [`Self::measure_roots`], as the streamer's single job builds it:
    /// classify, padded sample, mesh with the same tables; its D19 candidates.
    fn build_root(&self, key: ChunkKey, snapshot: &VoxelSnapshot, tables: MeshTables<'_>) -> Built {
        if snapshot.classify(key.lod) == NodeClass::Empty {
            return Built::Void;
        }
        let padded = snapshot.sample_padded(key.lod);
        match Mesher::new().mesh(&MeshInput {
            cells: padded.cells(),
            authored: padded.authored(),
            level: key.lod.level,
            tables,
        }) {
            Ok(mesh) => self.candidates(key, &mesh).map_or_else(
                || Built::Failed("no D19 candidates: the grid is not registered".to_owned()),
                Built::Chunk,
            ),
            Err(error) => Built::Failed(format!("mesh: {error:?}")),
        }
    }
    /// The D19 half of [`MeshBackend::prepare`]: the root chunk `key` was built with `mesh`, and
    /// its candidates replace those it gave (a chunk below the root level gives none).
    pub(super) fn root_built(&self, key: ChunkKey, mesh: &ChunkMesh) {
        if let Some(chunk) = self.candidates(key, mesh) {
            self.root_prepared(key, chunk);
        }
    }
    /// The D19 candidates of the root chunk `key` from its mesh (§5.5); `None` for a key below
    /// the root level or of a grid that is not registered.
    fn candidates(&self, key: ChunkKey, mesh: &ChunkMesh) -> Option<RootChunk> {
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        let r = roots.get(&key.grid)?;
        if key.lod.level != r.cube.root_level() {
            return None;
        }
        let cell = i64::from(key.lod.cell_size());
        // Whole-body lattice index of the chunk's first cell: the origin is a multiple of it.
        let origin = key
            .lod
            .origin_voxel()
            .to_array()
            .map(|v| i64::from(v) / cell);
        let tint = |f: Face, a: f64, b: f64| r.src.canopy_tint(f, a, b);
        let mut chunk = RootChunk::default();
        for layer in Layer::ALL {
            for f in Face::ALL {
                for quad in &mesh.quads[mesh.layer(layer).regular(f)] {
                    let local = quad.cell();
                    // The colour of the quad's own material, the one the G-buffer draws.
                    let material = &self.colors[quad.material().index()];
                    chunk.add(
                        &RootQuad {
                            face: f,
                            cell: core::array::from_fn(|i| origin[i] + i64::from(local[i])),
                            width: u32::from(quad.width()),
                            height: u32::from(quad.height()),
                            colour: DVec3::from_array(material.average_color.map(f64::from)),
                            tint_class: material.tint_class,
                            foliage: material.variation & cp_render::material::variation::FOLIAGE
                                != 0
                                && !quad.is_authored(),
                        },
                        cell as f64,
                        f64::from(r.cube.grid_offset),
                        &tint,
                    );
                }
            }
        }
        Some(chunk)
    }
    /// The root chunk `key` was prepared with `chunk`: it replaces the candidates it gave.
    fn root_prepared(&self, key: ChunkKey, chunk: RootChunk) {
        if let Some(root) = self
            .roots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&key.grid)
        {
            root.albedo.prepared(key.lod.pos.to_array(), chunk);
        }
    }
}
impl MeshBackend for UniverseBackend {
    type Mesh = PreparedChunk;
    fn bytes(m: &Self::Mesh) -> u64 {
        PreparedBackend::bytes(m)
    }
    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<Self::Mesh, String> {
        let prepared = self.inner.prepare(key, mesh)?;
        self.root_built(key, mesh);
        Ok(prepared)
    }
}
/// The outcome of one root build at load ([`UniverseBackend::measure_roots`]).
enum Built {
    Chunk(RootChunk),
    Void,
    /// The build failed; the reason is logged.
    Failed(String),
}
