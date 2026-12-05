use super::{failure, generators, glue::UniverseBackend};
use crate::{
    Failure,
    scene::{
        cube::{HEIMAT, face_ground_maps, load_body},
        generators::CubeSource,
        stream_glue::{SinkState, stream_tables},
    },
    stage::Engine,
};
use cp_core::{
    face::Face,
    hash::hash_str,
    ids::{BodyId, GridId},
    math::DVec3,
};
use cp_render::{
    gpu::GpuContext,
    voxel::{GridPose, ObjectDesc, ObjectId, VoxelRenderer},
};
use cp_stream::{CubeFrame, GridDesc, RootSet, StreamConfig, Streamer};
use cp_universe::{CubeDef, SystemDef};
use cp_voxel::{VoxelSnapshot, VoxelWorld, WorldConfig};
use std::sync::Arc;
pub(super) struct World {
    pub id: BodyId,
    pub object: ObjectId,
    pub cube: CubeDef,
    pub source: CubeSource,
    pub snapshot: Arc<VoxelSnapshot>,
}
impl World {
    pub fn ground(&self, face: Face, a: f64, b: f64) -> f64 {
        let r = self.cube.half_edge();
        let col = |x: f64| x.floor().clamp(-r, r - 1.0) + 0.5;
        (self
            .source
            .surface_height(face, col(a), col(b))
            .max(self.cube.sea_level)
            - 0.5)
            .ceil()
    }
    pub fn surface(&self, face: Face, a: f64, b: f64, height: f64) -> DVec3 {
        let mut p =
            face.normal().as_dvec3() * (self.cube.half_edge() + self.ground(face, a, b) + height);
        p[face.u_axis()] = a;
        p[face.v_axis()] = b;
        p
    }
    pub fn clearance(&self, p: DVec3) -> (DVec3, f64) {
        let face = Face::from_dominant_axis(p);
        let n = face.normal().as_dvec3();
        (
            n,
            p.dot(n)
                - self.cube.half_edge()
                - self.ground(face, p[face.u_axis()], p[face.v_axis()]),
        )
    }
}
pub(super) struct Worlds {
    pub sys: Arc<SystemDef>,
    pub orbit_paths: Vec<Vec<DVec3>>,
    pub worlds: Vec<World>,
    pub backend: Arc<UniverseBackend>,
    pub stream: Streamer<UniverseBackend>,
    pub sink: SinkState,
    pub home: BodyId,
}
impl Worlds {
    pub fn load(
        r: &mut VoxelRenderer,
        gpu: &GpuContext,
        e: &Engine,
        config: StreamConfig,
    ) -> Result<Self, Failure> {
        let dir = e
            .assets
            .packs()
            .iter()
            .map(|p| p.join("systems"))
            .find(|p| p.is_dir())
            .ok_or_else(|| Failure::new("missing systems directory"))?;
        let (sys, home) = load_body(&dir, HEIMAT)?;
        let backend = Arc::new(UniverseBackend::new(e.assets.gpu_materials()));
        let mut sink = SinkState::new();
        let mut stream = Streamer::new(
            config,
            e.jobs.spawner(),
            backend.clone(),
            stream_tables(e.assets.registry()),
        )
        .map_err(failure)?;
        let mut worlds = Vec::new();
        let mut maps = Vec::new();
        for id in sys.ids() {
            let body = sys.body(id);
            let Some(cube) = body.cube() else { continue };
            if worlds.len() >= 15 {
                return Err(Failure::new("system exceeds available light slots"));
            }
            let (source, base) = generators::build(&sys, id, e)?;
            let l = cube.root_level();
            let roots = RootSet::body(l);
            let cfg = WorldConfig {
                cache_bytes: ((128.0 * (f64::from(cube.edge) / 40960.0).powi(2)).max(32.0)
                    * 1048576.0) as usize,
                ..WorldConfig::for_root_level(l)
            };
            let snapshot = Arc::new(VoxelWorld::new(base, e.assets.voxel_tables(), cfg).snapshot());
            let o = cube.grid_offset;
            let object = r
                .scene_mut()
                .add_object(ObjectDesc {
                    bounds: roots.aabb_voxels(),
                    pose: GridPose::IDENTITY,
                })
                .map_err(failure)?;
            r.scene_mut()
                .set_object_lattice_centre(object, o)
                .map_err(failure)?;
            r.scene_mut()
                .set_object_ground_maps(object, maps.len() as u8)
                .map_err(failure)?;
            maps.push(face_ground_maps(&e.jobs, &source, cube.half_edge()));
            let grid = GridId::Body(id);
            backend.register(grid, object, cube, source.clone());
            sink.register_grid(grid, o);
            stream
                .add_grid(
                    GridDesc {
                        grid,
                        roots,
                        cache_salt: Some(hash_str(&body.key)),
                        cube: Some(CubeFrame {
                            centre: DVec3::splat(o as f64),
                            half_edge: cube.half_edge(),
                        }),
                    },
                    &snapshot,
                )
                .map_err(failure)?;
            worlds.push(World {
                id,
                object,
                cube: cube.clone(),
                source,
                snapshot,
            });
        }
        r.set_body_ground_maps(gpu, &maps).map_err(failure)?;
        Ok(Self {
            orbit_paths: super::map::orbit_paths(&sys),
            sys: Arc::new(sys),
            worlds,
            backend,
            stream,
            sink,
            home,
        })
    }
    pub fn world(&self, id: BodyId) -> Option<&World> {
        self.worlds.iter().find(|w| w.id == id)
    }
}
