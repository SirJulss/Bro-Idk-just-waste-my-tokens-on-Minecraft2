//! Accumulate immutable root contributions by chunk key, also on retries.
use super::albedo::FaceSums;
use crate::scene::{generators::CubeSource, stream_glue::PreparedBackend};
use cp_core::{coords::ChunkKey, face::Face, ids::GridId, math::DVec3};
use cp_mesh::{ChunkMesh, Layer};
use cp_render::voxel::{ObjectId, PreparedChunk};
use cp_stream::MeshBackend;
use cp_universe::CubeDef;
use std::{
    collections::BTreeMap,
    sync::{PoisonError, RwLock},
};

struct Roots {
    cube: CubeDef,
    src: CubeSource,
    sums: BTreeMap<[i32; 3], FaceSums>,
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
    pub(super) fn register(&self, grid: GridId, obj: ObjectId, cube: &CubeDef, src: CubeSource) {
        self.inner.register(grid, obj);
        self.roots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                grid,
                Roots {
                    cube: cube.clone(),
                    src,
                    sums: Default::default(),
                },
            );
    }
    pub(super) fn albedo(&self, grid: GridId, fallback: DVec3) -> [DVec3; 6] {
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        FaceSums::mean(roots[&grid].sums.values(), fallback)
    }
}
impl MeshBackend for UniverseBackend {
    type Mesh = PreparedChunk;
    fn bytes(m: &Self::Mesh) -> u64 {
        PreparedBackend::bytes(m)
    }
    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<Self::Mesh, String> {
        let prepared = self.inner.prepare(key, mesh)?;
        let roots = self.roots.read().unwrap_or_else(PoisonError::into_inner);
        let r = &roots[&key.grid];
        if key.lod.level != r.cube.root_level() {
            return Ok(prepared);
        }
        let mut sum = FaceSums::default();
        let unit = f64::from(key.lod.cell_size());
        let origin =
            key.lod.origin_voxel().as_dvec3() - DVec3::splat(f64::from(r.cube.grid_offset));
        for layer in Layer::ALL {
            for f in Face::ALL {
                for quad in &mesh.quads[mesh.layer(layer).regular(f)] {
                    let p = origin + DVec3::from_array(quad.cell().map(f64::from)) * unit;
                    let mut centre = p;
                    centre[f.u_axis()] += 0.5 * f64::from(quad.width()) * unit;
                    centre[f.v_axis()] += 0.5 * f64::from(quad.height()) * unit;
                    if !f.is_negative() {
                        centre[f.axis()] += unit
                    }
                    if Face::from_dominant_axis(centre) != f {
                        continue;
                    }
                    let tint = r.src.tint(f, centre[f.u_axis()], centre[f.v_axis()]);
                    let material = &self.colors[quad.material().index()];
                    let c = DVec3::from_array(material.average_color.map(f64::from));
                    let area = u64::from(quad.width()) * u64::from(quad.height());
                    let tint = super::albedo::ground_tint(tint, material.tint_class);
                    sum.add(f, c * tint, area);
                }
            }
        }
        drop(roots);
        if let Some(root) = self
            .roots
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&key.grid)
        {
            root.sums.insert(key.lod.pos.to_array(), sum);
        }
        Ok(prepared)
    }
}
