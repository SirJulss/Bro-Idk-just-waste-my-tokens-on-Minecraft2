use super::{failure, generators, glue::UniverseBackend};
use crate::{
    Failure,
    scene::{
        cube::{HEIMAT, face_ground_maps, ground_top, load_body},
        generators::{CubeSource, cube_palettes, cube_shape},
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
/// The body-frame point `height` metres above the ground at `(a, b)` of `face`.
pub(super) fn surface_point(
    cube: &CubeDef,
    source: &CubeSource,
    face: Face,
    a: f64,
    b: f64,
    height: f64,
) -> DVec3 {
    let mut p = face.normal().as_dvec3()
        * (cube.half_edge() + ground_top(cube, source, face, a, b) + height);
    p[face.u_axis()] = a;
    p[face.v_axis()] = b;
    p
}
impl World {
    pub fn ground(&self, face: Face, a: f64, b: f64) -> f64 {
        ground_top(&self.cube, &self.source, face, a, b)
    }
    pub fn surface(&self, face: Face, a: f64, b: f64, height: f64) -> DVec3 {
        surface_point(&self.cube, &self.source, face, a, b, height)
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
    pub pack: crate::content_check::Pack,
    pub sys: Arc<SystemDef>,
    pub orbit_paths: Vec<Vec<DVec3>>,
    pub worlds: Vec<World>,
    pub backend: Arc<UniverseBackend>,
    pub stream: Streamer<UniverseBackend>,
    pub sink: SinkState,
    pub home: BodyId,
}
/// The home system of the asset packs, as the runtime loads it.
fn home_system(e: &Engine) -> Result<(SystemDef, BodyId), Failure> {
    let dir = e
        .assets
        .packs()
        .iter()
        .map(|p| p.join("systems"))
        .find(|p| p.is_dir())
        .ok_or_else(|| Failure::new("missing systems directory"))?;
    load_body(&dir, HEIMAT)
}

/// Only the isolated tree diagnostic replaces Heimat's terrain. Select the
/// source before registering grids, so cache keys and root light use it too.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HomeTerrain {
    Authored,
    Meadow,
}

pub(super) fn flat_meadow(cube: &CubeDef, e: &Engine) -> Result<CubeSource, Failure> {
    let flat = cp_worldgen::CubeFlatSource::new(
        cube.generator_seed,
        cube_shape(cube),
        cube_palettes(e.assets.registry())?,
        &e.tables.flags,
    )
    .map_err(failure)?;
    Ok(CubeSource::Flat(Arc::new(flat)))
}

/// One body's generator and the snapshot of its voxel world, as `Worlds::load` builds them.
fn body_world(
    sys: &SystemDef,
    id: BodyId,
    cube: &CubeDef,
    e: &Engine,
) -> Result<(CubeSource, Arc<VoxelSnapshot>), Failure> {
    let (source, base) = generators::render(sys, id, e)?;
    let cfg = WorldConfig {
        cache_bytes: ((128.0 * (f64::from(cube.edge) / 40960.0).powi(2)).max(32.0) * 1048576.0)
            as usize,
        ..WorldConfig::for_root_level(cube.root_level())
    };
    let snapshot = Arc::new(VoxelWorld::new(base, e.assets.voxel_tables(), cfg).snapshot());
    Ok((source, snapshot))
}
impl Worlds {
    /// D19 without a GPU (L37 (1)): the home system with every body's eight root meshes built
    /// from its snapshot as at load and measured as [`UniverseBackend::measure_roots`] measures
    /// them, without a scene object. Nothing is drawn: `worlds` stays empty, so the light frame
    /// has no light records. `light::calculate` reads the faces by grid, as it reads the
    /// runtime's, so its exposure is the runtime's; the CPU pre-report of L36 (5) meters with
    /// it. A root that fails to build fails the entry, because a body would keep `albedo · tint`.
    #[cfg(test)]
    pub fn without_scene(e: &Engine) -> Result<Self, Failure> {
        let (sys, home) = home_system(e)?;
        let backend = Arc::new(UniverseBackend::new(e.assets.gpu_materials()));
        let mut snapshots = Vec::new();
        for id in sys.ids() {
            let Some(cube) = sys.body(id).cube() else {
                continue;
            };
            let (source, snapshot) = body_world(&sys, id, cube, e)?;
            backend.register_roots(GridId::Body(id), cube, source);
            snapshots.push((GridId::Body(id), snapshot));
        }
        let refs: Vec<_> = snapshots.iter().map(|(g, s)| (*g, &**s)).collect();
        let failed = backend.measure_roots(&e.jobs, e.assets.mesh_tables(), &refs);
        if let Some((key, reason)) = failed.first() {
            return Err(Failure::new(format!(
                "D19 root {:?} of {:?} failed to build ({reason}); {} roots failed",
                key.lod,
                key.grid,
                failed.len()
            )));
        }
        Ok(Self {
            pack: e.pack,
            orbit_paths: Vec::new(),
            sys: Arc::new(sys),
            worlds: Vec::new(),
            stream: Streamer::new(
                StreamConfig::default(),
                e.jobs.spawner(),
                backend.clone(),
                stream_tables(e.assets.registry()),
            )
            .map_err(failure)?,
            backend,
            sink: SinkState::new(),
            home,
        })
    }
    pub fn load(
        r: &mut VoxelRenderer,
        gpu: &GpuContext,
        e: &Engine,
        config: StreamConfig,
        terrain: HomeTerrain,
    ) -> Result<Self, Failure> {
        let (sys, home) = home_system(e)?;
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
            let (source, snapshot) = if id == home && terrain == HomeTerrain::Meadow {
                let source = flat_meadow(cube, e)?;
                let world = VoxelWorld::new(
                    source.base(),
                    e.assets.voxel_tables(),
                    WorldConfig::for_root_level(cube.root_level()),
                );
                (source, Arc::new(world.snapshot()))
            } else {
                body_world(&sys, id, cube, e)?
            };
            let roots = RootSet::body(cube.root_level());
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
                .set_object_far_mirror(object, generators::far_mirror(&source))
                .map_err(failure)?;
            if let CubeSource::Land(land) = &source {
                r.scene_mut()
                    .set_object_land_joint(
                        object,
                        cube.edge / 2,
                        crate::scene::generators::land_joint(land),
                    )
                    .map_err(failure)?;
            }
            r.scene_mut()
                .set_object_covered_sea(object, true)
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
        // D19 (§5.5, L32 (1)): every body's eight root meshes, measured before the first frame,
        // so that all reflected light switches to the measured faces at once and does not wait
        // for the streamer, which builds the roots of a body it refines only when it needs them.
        // A root whose build fails keeps its body on `albedo · tint` until the streamer
        // prepares it; `measure_roots` logs it (L37 (1)).
        let snapshots: Vec<_> = worlds
            .iter()
            .map(|w| (GridId::Body(w.id), &*w.snapshot))
            .collect();
        backend.measure_roots(&e.jobs, e.assets.mesh_tables(), &snapshots);
        Ok(Self {
            pack: e.pack,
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

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::coords::ChunkKey;
    use cp_mesh::{MeshInput, MeshTables, Mesher};
    use cp_voxel::NodeClass;

    /// L37 (1): the GPU-free entry measures the faces the runtime measures. The reference takes
    /// the streamer's route to D19, one root at a time as its single job builds it (classify,
    /// padded sample, mesh) and then the D19 half of `prepare`, on a snapshot built again; the
    /// entry builds all roots at once on the job system, as `Worlds::load` does. `light::calculate`
    /// reads the entry's faces by grid, as it reads the runtime's.
    #[test]
    fn d19_without_a_scene_object_equals_the_streamed_roots_on_heimat_and_kiesel() {
        let engine = Engine::new().unwrap();
        let world = Worlds::without_scene(&engine).unwrap();
        assert!(world.worlds.is_empty(), "nothing is drawn");
        let sys = &world.sys;
        let sentinel = DVec3::splat(-1.);
        let read = super::super::light::albedos(&world);
        for key in ["cubeplanet:heimat", "cubeplanet:kiesel"] {
            let id = sys.find(key).unwrap();
            let grid = GridId::Body(id);
            let cube = sys.body(id).cube().unwrap();
            let faces = world.backend.albedo(grid, sentinel);
            assert!(
                !faces.contains(&sentinel),
                "{key}: all eight roots contributed"
            );
            let reference = UniverseBackend::new(engine.assets.gpu_materials());
            let (source, snapshot) = body_world(sys, id, cube, &engine).unwrap();
            reference.register_roots(grid, cube, source);
            let mut mesher = Mesher::new();
            for lod in RootSet::body(cube.root_level()).keys() {
                // A void root never reaches `prepare`; none of these is void.
                assert_ne!(snapshot.classify(lod), NodeClass::Empty, "{key} {lod:?}");
                let padded = snapshot.sample_padded(lod);
                let mesh = mesher
                    .mesh(&MeshInput {
                        cells: padded.cells(),
                        authored: padded.authored(),
                        level: lod.level,
                        tables: engine.assets.mesh_tables(),
                    })
                    .unwrap();
                reference.root_built(ChunkKey::new(grid, lod), &mesh);
            }
            assert_eq!(reference.albedo(grid, sentinel), faces, "{key}");
            // The light frame reads these faces, not the system file's `albedo · tint`.
            let photo = sys.photometry(id);
            let fallback = DVec3::from_array(photo.tint) * photo.albedo;
            assert_eq!(read[id.index()], faces, "{key}");
            assert_ne!(faces, [fallback; 6], "{key}");
        }
        // A body without a voxel world has no registered roots and keeps its system albedo.
        assert_eq!(
            world.backend.faces(GridId::Body(sys.root()), sentinel),
            None
        );
        // Every body with a cube carries its measured faces.
        for id in sys.ids().filter(|&id| sys.body(id).cube().is_some()) {
            let faces = world.backend.faces(GridId::Body(id), sentinel).unwrap();
            assert!(!faces.contains(&sentinel), "{}", sys.body(id).key);
        }
    }

    /// L37 (1): a root whose build fails at load is logged and returned with its reason, and its
    /// body keeps `albedo · tint` until the streamer prepares that root.
    #[test]
    fn a_failed_root_build_is_reported_and_keeps_albedo_times_tint() {
        let engine = Engine::new().unwrap();
        let (sys, _) = home_system(&engine).unwrap();
        let id = sys.find("cubeplanet:kiesel").unwrap();
        let grid = GridId::Body(id);
        let cube = sys.body(id).cube().unwrap();
        let (source, snapshot) = body_world(&sys, id, cube, &engine).unwrap();
        let backend = UniverseBackend::new(engine.assets.gpu_materials());
        backend.register_roots(grid, cube, source);
        // Tables without a state make every mesh fail.
        let broken = MeshTables {
            flags: &[],
            render: &[],
            cull_group: &[],
        };
        let failed = backend.measure_roots(&engine.jobs, broken, &[(grid, &snapshot)]);
        assert_eq!(failed.len(), 8);
        assert!(
            failed
                .iter()
                .all(|(key, reason)| key.grid == grid && reason.starts_with("mesh: TableLengths")),
            "{failed:?}"
        );
        let fallback = DVec3::new(0.25, 0.5, 0.75);
        assert_eq!(backend.albedo(grid, fallback), [fallback; 6]);
        // Built with the right tables, the same roots measure.
        assert!(
            backend
                .measure_roots(
                    &engine.jobs,
                    engine.assets.mesh_tables(),
                    &[(grid, &snapshot)]
                )
                .is_empty()
        );
        assert!(!backend.albedo(grid, fallback).contains(&fallback));
    }
}
