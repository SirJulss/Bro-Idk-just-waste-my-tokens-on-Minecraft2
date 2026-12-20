//! A CPU-only harness of the streamer's selection (`cpu.select_us`, E3 A6, L37 (7)) with the
//! universe's eight grids, generators and views: the real `Streamer` in Deterministic mode
//! behind a backend and a sink that keep no meshes on a GPU.
//!
//! H-D2 regression: a distant held eye moves by whole kilometres after
//! quantisation. Neither its movement nor its bias consumes a resting
//! neighbour's slack. Compare deterministic visit counts, never elapsed time.
use super::super::{
    UniverseCamera, ViewMode,
    clock::instant,
    frame::stream_config,
    generators, route,
    tests::home,
    views::{Eyes, VelocityScale, views},
};
use crate::{
    scene::stream_glue::{stream_tables, upload_ranges},
    stage::Engine,
};
use cp_core::{
    coords::ChunkKey,
    face::Face,
    hash::hash_str,
    ids::{BodyId, GridId},
    math::DVec3,
    time::Tick,
};
use cp_mesh::ChunkMesh;
use cp_render::voxel::QUAD_BYTES;
use cp_stream::{
    CubeFrame, Display, FrameReport, GridDesc, GridFrame, GridView, MeshBackend, Refusal,
    RefusedGroup, RenderSink, RootSet, SinkCapacity, SinkChunk, SinkGroup, StreamConfig,
    StreamFrame, StreamMode, Streamer,
};
use cp_universe::{CubeDef, RefFrame, SimTime, SystemDef};
use cp_voxel::{VoxelSnapshot, VoxelWorld, WorldConfig};
use std::{io::Write as _, sync::Arc};

mod telescope_keys;

/// Keeps only the byte count a chunk would upload (as `PreparedBackend` counts it).
struct CpuBackend;

impl MeshBackend for CpuBackend {
    type Mesh = u64;

    fn prepare(&self, _key: ChunkKey, mesh: &ChunkMesh) -> Result<u64, String> {
        Ok(upload_ranges(mesh).0.len() as u64 * QUAD_BYTES)
    }

    fn bytes(mesh: &u64) -> u64 {
        *mesh
    }
}

/// Takes every chunk at once: every upload is resident, the pool never fills.
#[derive(Default)]
struct CpuSink {
    next: u64,
}

impl CpuSink {
    fn id(&mut self) -> SinkChunk {
        self.next += 1;
        SinkChunk(self.next)
    }
}

impl RenderSink<u64> for CpuSink {
    fn insert(
        &mut self,
        _key: ChunkKey,
        _mesh: u64,
        _display: Display,
    ) -> Result<SinkChunk, Refusal<u64>> {
        Ok(self.id())
    }

    fn replace(&mut self, _id: SinkChunk, _mesh: u64) -> Result<(), Refusal<u64>> {
        Ok(())
    }

    fn remove(&mut self, _id: SinkChunk) {}

    fn set_display(&mut self, _id: SinkChunk, _display: Display) {}

    fn apply_group(&mut self, group: SinkGroup<u64>) -> Result<Vec<SinkChunk>, RefusedGroup<u64>> {
        Ok(group.inserts.iter().map(|_| self.id()).collect())
    }

    fn is_resident(&self, _id: SinkChunk) -> bool {
        true
    }

    fn capacity(&self) -> SinkCapacity {
        SinkCapacity {
            pool_free_quads: 1 << 40,
            pool_largest_free_quads: 1 << 40,
            items_free: 1 << 30,
            pending_bytes: 0,
        }
    }
}

/// The universe's grids streamed as `Worlds::load` registers them, with the frame loop's views.
struct Harness {
    sys: SystemDef,
    home: BodyId,
    grids: Vec<(BodyId, CubeDef, Arc<VoxelSnapshot>)>,
    streamer: Streamer<CpuBackend>,
    sink: CpuSink,
    eyes: Eyes,
    frame: u64,
    /// The last frame's grid eyes, by grid, of the views that drew.
    last: Vec<Vec<DVec3>>,
}

/// One frame of the harness.
struct Step {
    report: FrameReport,
    /// A far grid's held eye moved (it jumps by 1 % of its distance, §5.3).
    far_moved: bool,
    /// The home grid's eye moved.
    home_moved: bool,
    /// A grid's set of drawing views changed (the walk then visits every node, §7.5).
    views_changed: bool,
    /// The largest jump of a far grid's held eye (m).
    far_jump_m: f64,
}

impl Harness {
    fn new(engine: &Engine, config: StreamConfig) -> Self {
        let (sys, home) = home();
        let mut streamer = Streamer::new(
            config,
            engine.jobs.spawner(),
            Arc::new(CpuBackend),
            stream_tables(engine.assets.registry()),
        )
        .unwrap();
        let mut grids = Vec::new();
        for id in sys.ids() {
            let body = sys.body(id);
            let Some(cube) = body.cube() else { continue };
            let (_, base) = generators::render(&sys, id, engine).unwrap();
            let l = cube.root_level();
            let cfg = WorldConfig {
                cache_bytes: ((128.0 * (f64::from(cube.edge) / 40960.0).powi(2)).max(32.0)
                    * 1048576.0) as usize,
                ..WorldConfig::for_root_level(l)
            };
            let snapshot =
                Arc::new(VoxelWorld::new(base, engine.assets.voxel_tables(), cfg).snapshot());
            streamer
                .add_grid(
                    GridDesc {
                        grid: GridId::Body(id),
                        roots: RootSet::body(l),
                        cache_salt: Some(hash_str(&body.key)),
                        cube: Some(CubeFrame {
                            centre: DVec3::splat(f64::from(cube.grid_offset)),
                            half_edge: cube.half_edge(),
                        }),
                    },
                    &snapshot,
                )
                .unwrap();
            grids.push((id, cube.clone(), snapshot));
        }
        Self {
            sys,
            home,
            last: vec![Vec::new(); grids.len()],
            grids,
            streamer,
            sink: CpuSink::default(),
            eyes: Eyes::default(),
            frame: 0,
        }
    }

    /// One frame at `time` with the eye `eye`; `far` lets the other grids' views draw.
    fn step(&mut self, time: SimTime, eye: UniverseCamera, far: bool) -> Step {
        self.step_view(time, eye, eye, &ViewMode::Eye, far)
    }

    fn step_view(
        &mut self,
        time: SimTime,
        eye: UniverseCamera,
        display: UniverseCamera,
        mode: &ViewMode,
        far: bool,
    ) -> Step {
        self.step_bias(time, eye, display, mode, far, 1.0)
    }

    /// [`Self::step_view`] with the governor's bias of the displayed view.
    fn step_bias(
        &mut self,
        time: SimTime,
        eye: UniverseCamera,
        display: UniverseCamera,
        mode: &ViewMode,
        far: bool,
        bias: f64,
    ) -> Step {
        let f = self.sys.frames_at(time);
        let views = views(eye, display, mode, None, (1920, 1080), bias);
        let desc: Vec<_> = views.iter().map(|v| v.desc).collect();
        let rows: Vec<Vec<GridView>> = self
            .grids
            .iter()
            .map(|(id, cube, _)| {
                views
                    .iter()
                    .map(|v| {
                        let (mut gv, _) = self.eyes.grid(
                            &self.sys,
                            &f,
                            v,
                            *id,
                            cube,
                            Some(self.home),
                            VelocityScale::REAL_TIME,
                        );
                        gv.draw &= far || *id == self.home;
                        gv
                    })
                    .collect()
            })
            .collect();
        let (mut far_moved, mut home_moved, mut views_changed) = (false, false, false);
        let mut far_jump_m = 0.0_f64;
        for (((id, _, _), row), last) in self.grids.iter().zip(&rows).zip(&mut self.last) {
            let now: Vec<DVec3> = row.iter().filter(|g| g.draw).map(|g| g.eye).collect();
            views_changed |= now.len() != last.len();
            if now.len() == last.len() && now != *last {
                if *id == self.home {
                    home_moved = true;
                } else {
                    far_moved = true;
                    for (a, b) in now.iter().zip(last.iter()) {
                        far_jump_m = far_jump_m.max(a.distance(*b));
                    }
                }
            }
            *last = now;
        }
        let grids: Vec<_> = self
            .grids
            .iter()
            .zip(&rows)
            .map(|((id, _, snapshot), row)| GridFrame {
                grid: GridId::Body(*id),
                snapshot,
                receipts: &[],
                views: row,
            })
            .collect();
        let report = self.streamer.update(
            &StreamFrame {
                frame: self.frame,
                clock_ms: (self.frame * 1000 / 60) as u32,
                taa_cut: false,
                views: &desc,
                grids: &grids,
            },
            &mut self.sink,
        );
        self.frame += 1;
        Step {
            report,
            far_moved,
            home_moved,
            views_changed,
            far_jump_m,
        }
    }
}

/// The eye of the `night` route's kind: standing 1.7 m above Heimat's start point, at rest in
/// Heimat's frame, looking towards Kiesel at `time`.
fn standing_eye(sys: &SystemDef, home: BodyId, time: SimTime, engine: &Engine) -> UniverseCamera {
    let kiesel = sys.find("cubeplanet:kiesel").unwrap();
    let f = sys.frames_at(time);
    let (src, _) = generators::render(sys, home, engine).unwrap();
    let cube = sys.body(home).cube().unwrap();
    let (face, a, b) = src.start_point();
    assert_eq!(face, Face::PosZ);
    let mut pos = face.normal().as_dvec3()
        * (cube.half_edge()
            + 1.7
            + (src.surface_height(face, a, b).max(cube.sea_level) - 0.5).ceil());
    pos[face.u_axis()] = a;
    pos[face.v_axis()] = b;
    route::camera(
        RefFrame::Body(home),
        pos,
        f[home.index()].point_to_body(f[kiesel.index()].position) - pos,
        face.normal().as_dvec3(),
    )
}

/// Visits and `select_us` of a run of frames.
#[derive(Default)]
struct Run {
    visits: Vec<f64>,
    select_us: Vec<f64>,
    /// Frames in which a far grid's held eye jumped, with the frame's visits and the jump (m).
    jumps: Vec<(u32, f64)>,
}

impl Run {
    fn push(&mut self, step: &Step) {
        self.visits.push(f64::from(step.report.visits));
        self.select_us.push(step.report.select_us);
        if step.far_moved && !step.views_changed {
            self.jumps.push((step.report.visits, step.far_jump_m));
        }
    }

    /// `name: frames, jumps, visits per frame (mean, max), select_us (P50, P99, max)`.
    fn line(&self, name: &str) -> String {
        let visits = crate::stats::Summary::of(&self.visits);
        let us = crate::stats::Summary::of(&self.select_us);
        format!(
            "{name}: {} frames, {} far-eye jumps, visits per frame mean {:.0} max {:.0}, \
             select_us P50 {:.1} P99 {:.1} max {:.1}",
            self.visits.len(),
            self.jumps.len(),
            visits.mean,
            visits.max,
            us.p50,
            us.p99,
            us.max
        )
    }
}

/// The eye rests on Heimat and only the clock runs, first at the `night` route's real time,
/// then at the 100-fold rate of its second half (§8.3). Far-eye jumps may
/// visit the far grids, but should not wake the resting near grid.
/// `select_us` is wall-clock time of this CPU harness, printed, never asserted.
#[test]
fn a_far_grids_eye_jump_leaves_the_resting_near_grid_asleep() {
    let engine = Engine::new().unwrap();
    let config = StreamConfig {
        disk: None,
        ..stream_config(StreamMode::DETERMINISTIC)
    };
    let mut h = Harness::new(&engine, config);
    // The `night` route's first frame (MESSLAUF, U16's night start).
    let epoch = Tick(214_800);
    let eye = standing_eye(&h.sys, h.home, SimTime::at(epoch), &engine);
    let mut settle = 0;
    while !h.streamer.is_settled() {
        h.step(SimTime::at(epoch), eye, true);
        settle += 1;
        assert!(settle < 4000, "the harness did not settle");
    }
    let mut rest = Run::default();
    let mut held = 0;
    for _ in 0..60 {
        let step = h.step(SimTime::at(epoch), eye, true);
        held = step.report.resident;
        rest.push(&step);
    }
    let nodes = h.streamer.node_count();
    // The frame thread's cut rebuild on a frame with a sink operation (`GridCut::update` of all
    // eight grids, L37 (7)): each `Streamer::drawn` walks every held chunk of every grid.
    let started = std::time::Instant::now();
    for _ in 0..50 {
        for (id, _, _) in &h.grids {
            std::hint::black_box(h.streamer.drawn(GridId::Body(*id)));
        }
    }
    let rebuild_us = started.elapsed().as_secs_f64() * 1e6 / 50.;
    // The far grids hold only their roots: every other node is Heimat's.
    let far_nodes: usize = h
        .grids
        .iter()
        .filter(|(id, _, _)| *id != h.home)
        .map(|(id, _, _)| h.streamer.cut(GridId::Body(*id)).len())
        .sum();
    let mut real = Run::default();
    for k in 1..=600 {
        let step = h.step(instant(epoch, f64::from(k) / 60.), eye, true);
        assert!(!step.home_moved, "the eye rests in Heimat's frame");
        real.push(&step);
    }
    let fast = |k: u32| instant(epoch, 10. + f64::from(k) * 100. / 60.);
    let mut lapse = Run::default();
    for k in 1..=600 {
        let step = h.step(fast(k), eye, true);
        assert!(!step.home_moved, "the eye rests in Heimat's frame");
        lapse.push(&step);
    }
    // The same clock without the far grids' views: one full walk for the changed view set,
    // then nothing, though every body still moves.
    let mut control = Run::default();
    for k in 601..=1200 {
        let step = h.step(fast(k), eye, false);
        assert!(!step.far_moved && !step.home_moved);
        if k > 610 {
            control.push(&step);
        }
    }
    writeln!(
        std::io::stdout().lock(),
        "select_us, CPU harness (night's standing eye at tick 214,800; wall clock, not a \
         gate): settled after {settle} frames, {nodes} live nodes, {far_nodes} of them in the \
         far grids; {held} held chunks, the eight cuts listed in {rebuild_us:.0} us (mean of \
         50)\n  {}\n  {}\n  {}, jumps (visits, km) {:?}\n  {}",
        rest.line("at rest"),
        real.line("real time"),
        lapse.line("100-fold"),
        lapse
            .jumps
            .iter()
            .map(|j| (j.0, (j.1 / 1e3).round()))
            .collect::<Vec<_>>(),
        control.line("100-fold without the far views")
    )
    .unwrap();
    assert_eq!(rest.visits.iter().sum::<f64>(), 0., "visits at rest");
    assert!(lapse.jumps.len() >= 50, "{} jumps", lapse.jumps.len());
    // Before H-D2 the median jump exceeded 1000 visits, at least
    // twenty times the far population. Bound every frame, including the
    // ones after each jump, so deferring the same work cannot pass.
    assert!(far_nodes > 0 && far_nodes < nodes as usize);
    for run in [&real, &lapse] {
        assert!(
            run.visits.iter().all(|&n| n <= far_nodes as f64),
            "more visits than the {far_nodes} far nodes: {}",
            run.line("moving")
        );
    }
    assert_eq!(
        control.visits.iter().sum::<f64>(),
        0.,
        "visits without the far views"
    );
}

/// R17: the first image starts with a coarser primary camera and a second frustum.
/// Inspect every intermediate cut, including those before the first settled frame.
#[test]
fn r17_a_secondary_view_can_refine_during_bootstrap() {
    use crate::universe::{TelescopeDesc, map::MapState};
    let engine = Engine::new().unwrap();
    let time = SimTime::at(Tick(214_800));
    for map in [false, true] {
        let config = StreamConfig {
            disk: None,
            ..stream_config(StreamMode::DETERMINISTIC)
        };
        let mut h = Harness::new(&engine, config);
        let eye = standing_eye(&h.sys, h.home, time, &engine);
        let (display, mode) = if map {
            let mut m = MapState::open(eye);
            m.distance_m = 4096.;
            (
                m.camera(eye, &h.sys, &h.sys.frames_at(time)),
                ViewMode::Map(m),
            )
        } else {
            let t = TelescopeDesc {
                eyepiece_fov_deg: 2.,
                ..Default::default()
            };
            let mut display = eye;
            display.fov_y = t.eyepiece_fov_deg.to_radians();
            (display, ViewMode::Telescope(t))
        };
        for _ in 0..1000 {
            h.step_view(time, eye, display, &mode, true);
            h.streamer
                .validate()
                .unwrap_or_else(|e| panic!("map={map} frame {}: {e:?}", h.frame));
            if h.streamer.is_settled() {
                break;
            }
        }
        assert!(h.streamer.is_settled());
    }
}
