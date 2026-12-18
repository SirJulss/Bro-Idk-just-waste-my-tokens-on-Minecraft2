use super::{
    camera::{environment, look, render_frame},
    clock::Clock,
    sky_data::Extras,
    views::{Eyes, VelocityScale, views},
    *,
};
use crate::{
    Failure,
    scene::{
        cube::FlyInput,
        stream_glue::{BiasGovernor, SceneSink, default_cache_dir},
    },
    stage::Engine,
};
use cp_core::{
    frames::BodyFrame,
    ids::{BodyId, GridId},
    math::{DQuat, DVec3},
};
use cp_render::{
    gpu::GpuContext,
    map::MapFrame,
    voxel::{FrameInput, GridPose, VoxelRenderer},
    wgpu,
};
use cp_stream::{FrameReport, GridFrame, StreamConfig, StreamFrame, StreamMode, Streamer};
use cp_universe::{RefFrame, Scene, SimTime, SoiTable, SystemDef, TickUniverse, UniverseView};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};
#[derive(Default)]
struct GridCut {
    held: u32,
    pending: bool,
    by_level: [u32; 21],
    visible: Vec<(DVec3, f64, u8)>,
}

impl GridCut {
    fn update(&mut self, stream: &Streamer<UniverseBackend>, grid: GridId) {
        let chunks = stream.drawn(grid);
        self.held = chunks.len() as u32;
        self.pending = false;
        self.by_level.fill(0);
        self.visible.clear();
        for chunk in chunks {
            self.pending |= !chunk.resident;
            if chunk.resident && !matches!(chunk.display.fade, cp_stream::FadeCmd::Hidden) {
                let half = f64::from(chunk.key.chunk_extent()) * 0.5;
                let centre = chunk.key.origin_voxel().as_dvec3() + DVec3::splat(half);
                self.by_level[usize::from(chunk.key.level)] += 1;
                self.visible.push((centre, half, chunk.key.level));
            }
        }
    }
}

pub struct UniverseScene {
    world: Worlds,
    soi: SoiTable,
    clock: Clock,
    scene: Scene,
    /// L18 control run. Only the SOI selection is held, at the same camera and tick.
    pub(super) held_scene: Option<Scene>,
    env: Option<BodyId>,
    render_env: Option<BodyId>,
    last: Vec<BodyFrame>,
    frame_id: RefFrame,
    eye: UniverseCamera,
    mode: ViewMode,
    observer: Option<UniverseCamera>,
    extras: Extras,
    eyes: Eyes,
    cuts: Vec<GridCut>,
    stats: UniverseStats,
    governor: BiasGovernor,
    stream_mode: StreamMode,
    number: u64,
    clock_ms: u32,
    started: Instant,
    exposure: f64,
    fixed_exposure: Option<f64>,
    /// A solar filter's colour: the frame looks at the sun through it, at the fixed exposure.
    solar_filter: Option<[f32; 3]>,
    cut: bool,
    isolated: Option<BodyId>,
    pub(super) wheel: i32,
    pub(super) hud: bool,
    focus_transition: Option<(UniverseCamera, f64)>,
    eyepiece_fade: f64,
    star_info: Option<String>,
    previous_levels: Vec<u8>,
    event: Cell<Option<(Tick, f64, f64)>>,
    /// The telescope's optical centre at the last frame, in its observer frame (L22).
    optic: Option<(RefFrame, DVec3)>,
    /// The eyepiece's faint stars.
    faint: faint::FaintField,
    /// The map labels' placements over frames (beauty round 2, O3).
    labels: maps::LabelLayout,
}
/// How far (m) the optical centre moved in its observer frame since `previous` (L22). A
/// tripod at rest on a body does not move there, however fast the target's frame turns.
fn optic_travel(
    sys: &SystemDef,
    f: &[BodyFrame],
    previous: (RefFrame, DVec3),
    eye: &UniverseCamera,
) -> f64 {
    let was = UniverseCamera {
        frame: previous.0,
        position: previous.1,
        ..*eye
    };
    was.in_frame(eye.frame, sys, f)
        .position
        .distance(eye.position)
}
/// Streaming settings shared by the live scene and its selection forecast.
pub(super) fn stream_config(mode: StreamMode) -> StreamConfig {
    StreamConfig {
        mode,
        disk: default_cache_dir().map(cp_stream::DiskCacheConfig::new),
        frustum_core_occlusion: true,
        omni_detail_radius_m: Some(312.0),
        ..Default::default()
    }
}

impl UniverseScene {
    pub fn load(
        r: &mut VoxelRenderer,
        g: &GpuContext,
        e: &Engine,
        options: &UniverseOptions,
    ) -> Result<Self, Failure> {
        let started = Instant::now();
        let world = Worlds::load(r, g, e, stream_config(options.mode))?;
        let time = SimTime::at(options.start_tick);
        let last = world.sys.frames_at(time);
        let h = world.home;
        let home = world.world(h).expect("home terrain");
        let (face, a, b) = home.source.start_point();
        let pos = home.surface(face, a, b, 1.7);
        let target = world.sys.find("cubeplanet:kiesel").map_or(DVec3::X, |m| {
            last[h.index()].point_to_body(last[m.index()].position) - pos
        });
        let eye = route::camera(RefFrame::Body(h), pos, target, world.sys.gravity(h).up(pos));
        let soi = SoiTable::new(&world.sys);
        let mut clock = Clock::default();
        clock.set(time);
        let extras = Extras::load(g, e, r.config().target_format)?;
        Ok(Self {
            world,
            soi,
            clock,
            scene: Scene::Body(h),
            held_scene: None,
            env: Some(h),
            render_env: Some(h),
            last,
            frame_id: eye.frame,
            eye,
            mode: options.view.clone(),
            observer: None,
            extras,
            eyes: Default::default(),
            cuts: Vec::new(),
            stats: UniverseStats {
                startup_ms: started.elapsed().as_secs_f64() * 1000.0,
                ..Default::default()
            },
            governor: BiasGovernor::default(),
            stream_mode: options.mode,
            number: 0,
            clock_ms: 0,
            started,
            exposure: 0.0,
            fixed_exposure: None,
            solar_filter: None,
            cut: true,
            isolated: None,
            wheel: 0,
            hud: false,
            focus_transition: None,
            eyepiece_fade: 0.0,
            star_info: None,
            previous_levels: Vec::new(),
            event: Cell::new(None),
            optic: None,
            faint: Default::default(),
            labels: Default::default(),
        })
    }
    pub fn system(&self) -> &SystemDef {
        &self.world.sys
    }
    pub fn streamer(&self) -> &Streamer<UniverseBackend> {
        &self.world.stream
    }
    /// The cached D19 face colours of a body with a voxel world; `fallback` until all eight of
    /// its root chunks have contributed (§5.5).
    pub(super) fn body_albedo(&self, id: BodyId, fallback: DVec3) -> [DVec3; 6] {
        self.world.backend.albedo(GridId::Body(id), fallback)
    }
    /// How many of a body's eight root chunks have contributed to D19 (§5.5).
    #[cfg(test)]
    pub(super) fn roots_contributed(&self, id: BodyId) -> usize {
        self.world.backend.roots_contributed(GridId::Body(id))
    }
    pub(super) fn reset_refine_samples(&mut self) {
        self.world.stream.reset_refine_samples();
    }
    /// The frame clock (ms) of the last streamed frame, which times the fades.
    pub(super) fn clock_ms(&self) -> u32 {
        self.clock_ms
    }
    pub fn stats(&self) -> &UniverseStats {
        &self.stats
    }
    #[cfg(test)]
    pub(super) fn clearance(&self, b: BodyId, body_position: DVec3) -> f64 {
        self.world
            .world(b)
            .expect("cube body")
            .clearance(body_position)
            .1
    }
    pub fn camera(&self) -> UniverseCamera {
        self.eye
    }
    pub fn view(&self) -> &ViewMode {
        &self.mode
    }
    pub fn set_time(&mut self, t: SimTime) {
        self.clock.set(t);
        self.cut = true
    }
    pub fn set_camera(&mut self, c: UniverseCamera) {
        self.eye = c;
        self.cut = true
    }
    /// Selects the complete shot pose, including its observer, before warming residency.
    pub fn set_sample(&mut self, sample: &RouteSample) {
        self.apply_sample(sample);
        self.cut = true;
    }

    fn apply_sample(&mut self, sample: &RouteSample) {
        self.clock.set(sample.time);
        self.eye = sample.camera;
        self.set_view(sample.view.clone());
        self.observer = sample.observer;
    }
    pub fn set_view(&mut self, v: ViewMode) {
        let change = match (&self.mode, &v) {
            (ViewMode::Telescope(a), ViewMode::Telescope(b)) => {
                a.eyepiece_fov_deg != b.eyepiece_fov_deg
            }
            (ViewMode::Telescope(_), _) | (_, ViewMode::Telescope(_)) => true,
            _ => false,
        };
        self.cut |= change;
        if change {
            self.eyepiece_fade = 0.15;
        }
        if !matches!(v, ViewMode::Map(_)) {
            self.focus_transition = None;
            self.star_info = None;
        }
        self.mode = v
    }
    pub(super) fn focus_map(&mut self, m: MapState) {
        let start =
            self.displayed(&self.last)
                .in_frame(RefFrame::System, self.system(), &self.last);
        self.focus_transition = Some((start, 0.0));
        self.set_view(ViewMode::Map(m));
    }
    pub(super) fn pick_star(&mut self, size: (u32, u32), cursor: (f64, f64)) {
        let ViewMode::Map(m) = &self.mode else { return };
        let view = maps::MapView {
            sys: self.system(),
            frames: &self.last,
            camera: self.displayed(&self.last),
            size,
        };
        self.star_info = view
            .pick(
                m,
                &self.extras.stars,
                cp_core::math::DVec2::new(cursor.0, cursor.1),
            )
            .and_then(|(s, d)| {
                let star =
                    cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).star(s.id)?;
                Some(format!(
                    "Stern {}  {:.2} pc  {:.0} K  {:.3} Lsol",
                    s.id.0,
                    d / cp_universe::PARSEC,
                    star.temperature,
                    star.solar_luminosities()
                ))
            });
    }
    pub fn isolate(&mut self, id: Option<BodyId>) {
        self.isolated = id
    }
    pub(super) fn set_fixed_exposure(&mut self, value: f64) {
        self.fixed_exposure = Some(value);
    }
    /// Looks through a solar filter: the fixed `exposure` and the filter's colour on the sun's
    /// image (beauty round 1, action 5). Unlike a measurement's fixed exposure the frame keeps the
    /// eye's perception.
    pub(super) fn set_solar_filter(&mut self, exposure: f64, tint: [f32; 3]) {
        self.fixed_exposure = Some(exposure);
        self.solar_filter = Some(tint);
    }
    pub fn route(&self, name: RouteName) -> Result<Route, Failure> {
        let r = Route::build(&self.world, name)?;
        if let Some(a) = &r.transfer {
            self.event.set(Some((a.event, a.jumps.0, a.jumps.1)))
        }
        Ok(r)
    }
    pub(super) fn surface_eye(
        &self,
        id: BodyId,
        face: cp_core::face::Face,
        a: f64,
        b: f64,
    ) -> Option<DVec3> {
        self.world.world(id).map(|w| w.surface(face, a, b, 1.7))
    }
    pub fn showcase(&self, index: usize) -> Option<RouteSample> {
        showcase::resolve(self, index)
    }
    /// The map labels as the last frame drew them (beauty round 2, O3); empty outside the map.
    pub(crate) fn map_labels(&self) -> &[maps::DrawnLabel] {
        self.labels.drawn()
    }
    pub(super) fn telescope(&self) -> ViewMode {
        let eye = self
            .eye
            .in_frame(RefFrame::System, self.system(), &self.last);
        let forward = eye.orientation * DVec3::NEG_Z;
        let nearest = self
            .system()
            .ids()
            .filter(|b| Some(*b) != self.env)
            .max_by(|a, b| {
                let dot = |id: BodyId| {
                    forward.dot((self.last[id.index()].position - eye.position).normalize_or_zero())
                };
                dot(*a).total_cmp(&dot(*b))
            });
        ViewMode::Telescope(TelescopeDesc {
            target: nearest.map(Target::Body),
            ..Default::default()
        })
    }
    fn fly(&mut self, f: &[BodyFrame], dt: f64, input: &FlyInput) {
        let sys = &self.world.sys;
        let mut c = self.eye;
        let rf = sys.ref_frame(c.frame, f);
        let mut p = rf.point_to_parent(c.position);
        let root = sys.root();
        let star = f[root.index()];
        let r = sys.body(root).reference_radius();
        let starq = star.point_to_body(p);
        let mut altitude = (starq.abs() - DVec3::splat(r)).max(DVec3::ZERO).length() - 0.5 * r;
        let mut up = c.orientation * DVec3::Y;
        for w in &self.world.worlds {
            let b = f[w.id.index()];
            let q = b.point_to_body(p);
            let a = sys.gravity(w.id).altitude(q);
            if Some(w.id) == self.env {
                let clearance = w.clearance(q).1;
                altitude = altitude.min(clearance.max(0.0));
                up = rf.direction_to_body(b.direction_to_parent(sys.gravity(w.id).up(q)));
                let mix = smooth(
                    (2.0 * w.cube.atmosphere_height).max(20000.0),
                    (2.0 * w.cube.atmosphere_height).max(20000.0) + 10000.0,
                    a,
                );
                let delta = b.orientation.conjugate() * self.last[w.id.index()].orientation;
                c.orientation = DQuat::IDENTITY.slerp(delta, mix) * c.orientation;
            } else {
                altitude = altitude.min(a)
            }
        }
        c.orientation = (DQuat::from_axis_angle(up, -input.yaw)
            * c.orientation
            * DQuat::from_rotation_x(input.pitch))
        .normalize();
        let forward = c.orientation * DVec3::NEG_Z;
        let projected = up - forward * up.dot(forward);
        if let Some(vertical) = projected.try_normalize() {
            let current = c.orientation * DVec3::Y;
            let roll = forward
                .dot(current.cross(vertical))
                .atan2(current.dot(vertical))
                .clamp(-dt, dt);
            c.orientation = DQuat::from_axis_angle(forward, roll) * c.orientation;
        }
        let motion = (c.orientation * DVec3::X) * input.motion.x
            + up * input.motion.y
            + forward * input.motion.z;
        c.velocity = motion.normalize_or_zero() * camera::speed(altitude, input.fast, self.wheel);
        c.position += c.velocity * dt;
        p = rf.point_to_parent(c.position);
        if let Some(w) = self.env.and_then(|id| self.world.world(id)) {
            let b = f[w.id.index()];
            let q = b.point_to_body(p);
            let (n, h) = w.clearance(q);
            if h < 1.7 {
                p = b.point_to_parent(q + n * (1.7 - h));
            }
        }
        let q = star.point_to_body(p);
        let safe = camera::outside_star(q, r);
        if safe != q {
            p = star.point_to_parent(safe)
        }
        c.position = rf.point_to_body(p);
        self.eye = c;
    }
    fn displayed(&self, f: &[BodyFrame]) -> UniverseCamera {
        let s = self.system();
        match &self.mode {
            ViewMode::Eye => self.eye,
            ViewMode::Map(m) => {
                let mut c = m.camera(self.eye, s, f);
                if let Some((from, elapsed)) = self.focus_transition {
                    let u = smooth(0.0, 1.0, elapsed);
                    c.position = from.position.lerp(c.position, u);
                    c.orientation = from.orientation.slerp(c.orientation, u);
                }
                c
            }
            ViewMode::Telescope(t) => {
                let mut c = self.eye.in_frame(RefFrame::System, s, f);
                c.fov_y = t.eyepiece_fov_deg.to_radians();
                if t.tracking {
                    let dir = match t.target {
                        Some(Target::Body(b)) => Some(t.point_direction(f[b.index()], c.position)),
                        Some(Target::Star(id)) => self
                            .extras
                            .star_direction(id)
                            .and_then(|d| s.placement().map(|p| p.direction_from_galaxy(d))),
                        None => None,
                    };
                    if let Some(d) = dir {
                        let up = self.env.map_or(c.orientation * DVec3::Y, |b| {
                            let frame = f[b.index()];
                            frame.direction_to_parent(
                                s.gravity(b).up(frame.point_to_body(c.position)),
                            )
                        });
                        c.orientation = look(d, up);
                    }
                }
                c
            }
        }
    }
    fn stream(
        &mut self,
        r: &mut VoxelRenderer,
        f: &[BodyFrame],
        c: UniverseCamera,
        size: (u32, u32),
        cut: bool,
        scale: VelocityScale,
    ) -> FrameReport {
        let start = Instant::now();
        let bias = if self.world.stream.mode() == StreamMode::Realtime {
            self.governor.observe(r.latest_timings())
        } else {
            1.0
        };
        let views = views(self.eye, c, &self.mode, self.observer, size, bias);
        let mut rows = Vec::new();
        let mut flags = Vec::new();
        for w in &self.world.worlds {
            let mut quant = false;
            let row = views
                .iter()
                .map(|v| {
                    // Each converted camera velocity is relative to this particular grid.
                    // The streamer predicts in wall time: `scale` converts it per part.
                    let (mut gv, far) =
                        self.eyes
                            .grid(&self.world.sys, f, v, w.id, &w.cube, self.env, scale);
                    gv.draw &= self.isolated.is_none_or(|id| id == w.id);
                    quant |= far;
                    gv
                })
                .collect::<Vec<_>>();
            flags.push((quant, row.iter().any(|v| v.draw)));
            rows.push(row);
        }
        let grids = self
            .world
            .worlds
            .iter()
            .zip(&rows)
            .map(|(w, row)| GridFrame {
                grid: GridId::Body(w.id),
                snapshot: &w.snapshot,
                receipts: &[],
                views: row,
            })
            .collect::<Vec<_>>();
        let desc = views.iter().map(|v| v.desc).collect::<Vec<_>>();
        self.clock_ms = if self.world.stream.mode().is_reproducible() {
            (self.number * 1000 / 60) as u32
        } else {
            self.started.elapsed().as_millis() as u32
        };
        let views_us = start.elapsed().as_secs_f64() * 1e6;
        let report = self.world.stream.update(
            &StreamFrame {
                frame: self.number,
                clock_ms: self.clock_ms,
                taa_cut: cut,
                views: &desc,
                grids: &grids,
            },
            &mut SceneSink::new(r.scene_mut(), &mut self.world.sink),
        );
        let reporting = Instant::now();
        let mut cost = ReportCost::default();
        self.number += 1;
        self.stats.grids.clear();
        self.stats.views.clear();
        let mut lag = vec![(0u32, 0u32); views.len()];
        let new_cuts = self.cuts.len() != self.world.worlds.len();
        self.cuts
            .resize_with(self.world.worlds.len(), GridCut::default);
        for (((w, cut), (quantised, draw)), row) in self
            .world
            .worlds
            .iter()
            .zip(&mut self.cuts)
            .zip(flags)
            .zip(rows)
        {
            let grid = GridId::Body(w.id);
            // Held keys and display commands only change at a sink operation.
            // Outstanding uploads can separately become resident on the next poll.
            if new_cuts || report.sink_ops != 0 || cut.pending {
                let rebuild = Instant::now();
                cut.update(&self.world.stream, grid);
                cost.cut_rebuild_us += rebuild.elapsed().as_secs_f64() * 1e6;
                cost.cut_rebuilds += 1;
                cost.cut_chunks += cut.held;
            }
            let drawing = row.iter().filter(|g| g.draw).count();
            cost.frustum_tests += (cut.visible.len() * drawing) as u32;
            let mut in_frustum = 0;
            let frusta: Vec<_> = views
                .iter()
                .zip(&row)
                .map(|(v, g)| {
                    cp_core::math::Frustum::from_rotation_fov(
                        cp_core::math::Mat3::from_quat(g.view_to_grid.as_quat()).transpose(),
                        v.desc.fov_y as f32,
                        v.desc.aspect as f32,
                    )
                })
                .collect();
            for &(centre, half, level) in &cut.visible {
                let half = DVec3::splat(half);
                for (i, (v, g)) in views.iter().zip(&row).enumerate() {
                    if g.draw
                        && frusta[i].intersects_aabb((centre - g.eye).as_vec3(), half.as_vec3())
                    {
                        if i == 0 {
                            in_frustum += 1
                        }
                        if v.desc.kind == ViewKind::Primary {
                            continue;
                        }
                        let distance = ((centre - g.eye).abs() - half)
                            .max(DVec3::ZERO)
                            .length()
                            .max(1.0);
                        let px = represent::pixels(
                            f64::from(1u32 << level),
                            distance,
                            v.desc.fov_y,
                            size.1.min(1080),
                        );
                        lag[i].0 += u32::from(level > 0 && px > 6.0 * 1.15 * v.desc.lod_bias);
                        lag[i].1 += 1;
                    }
                }
            }
            self.stats.grids.push(GridStats {
                grid,
                resident: cut.held,
                in_frustum,
                drawn_by_level: cut.by_level,
                draw,
                quantised,
            });
        }
        for (v, (n, total)) in views.iter().zip(lag) {
            self.stats.views.push(ViewStats {
                id: v.desc.id,
                kind: v.desc.kind,
                lag_share: if v.desc.kind == ViewKind::Primary {
                    report.lag_share
                } else {
                    f64::from(n) / f64::from(total.max(1))
                },
            })
        }
        // The gated `views` bucket keeps the report statistics (L37 (7)); they are also
        // reported on their own.
        cost.us = reporting.elapsed().as_secs_f64() * 1e6;
        self.stats.cpu_us[1] = views_us + cost.us;
        self.stats.report = cost;
        report
    }
    /// Warms the selected pose for tools on the 60 Hz frame clock (STREAMING.md K7).
    /// A paced benchmark resumes its requested mode once this cut is resident.
    pub fn settle(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        size: (u32, u32),
    ) -> Result<(), Failure> {
        self.settle_report(r, g, size).map(|_| ())
    }

    fn settle_report(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        size: (u32, u32),
    ) -> Result<FrameReport, Failure> {
        let mode = if self.stream_mode.is_reproducible() {
            self.stream_mode
        } else {
            StreamMode::DETERMINISTIC
        };
        self.settle_in_mode(r, g, size, mode, Duration::from_secs(15 * 60))
    }

    pub(super) fn settle_interactive(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        size: (u32, u32),
    ) -> Result<(), Failure> {
        self.settle_in_mode(r, g, size, StreamMode::Settle, Duration::from_secs(300))
            .map(|_| ())
    }

    fn settle_in_mode(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        size: (u32, u32),
        mode: StreamMode,
        timeout: Duration,
    ) -> Result<FrameReport, Failure> {
        if size.0 == 0 || size.1 == 0 {
            return Err(Failure::new("empty viewport"));
        }
        self.world.stream.set_mode(mode);
        let f = self.system().frames_at(self.clock.time);
        let eye = self.eye.in_frame(RefFrame::System, self.system(), &f);
        self.env = environment(self.system(), &f, eye.position, self.env);
        let c = self.displayed(&f);
        let start = Instant::now();
        if mode == StreamMode::Settle {
            self.started = start;
        }
        let result = loop {
            let report = self.stream(r, &f, c, size, false, VelocityScale::REAL_TIME);
            r.scene_mut().flush_all_uploads(g);
            if start.elapsed() >= timeout {
                break Err(Failure::new(format!(
                    "universe settle exceeded {} s at frame {} ({} resident, {} queued, {} running). Open conditions: {:?}",
                    timeout.as_secs(),
                    report.frame,
                    report.resident,
                    report.queued,
                    report.running,
                    self.world.stream.settle_blockers()
                )));
            }
            if self.world.stream.is_settled() {
                break Ok(report);
            }
            if mode == StreamMode::Settle && report.sink_ops == 0 && report.results == 0 {
                std::thread::sleep(Duration::from_millis(1))
            }
        };
        self.world.stream.set_mode(self.stream_mode);
        if !self.stream_mode.is_reproducible() {
            self.number = self.number.next_multiple_of(64);
            self.started = Instant::now();
        }
        result
    }
    /// Simulation seconds per real second between two scripted camera samples.
    /// Subtract whole ticks before converting to preserve fractional steps at large epochs.
    fn playback_rate(from: SimTime, to: SimTime, real_dt: f64) -> f64 {
        if real_dt <= 0.0 || to.tick < from.tick {
            return 0.0;
        }
        let ticks = (to.tick.0 - from.tick.0) as f64 + (to.frac - from.frac);
        ticks.max(0.0) * cp_core::time::TICK_DT / real_dt
    }

    /// One deterministic shutter-history step. Only a submitted frame advances TAA and
    /// the previous render pose. The end samples wait for residency at their actual pose.
    pub(super) fn stream_step(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        size: (u32, u32),
        sample: &RouteSample,
        settle: bool,
    ) -> Result<FrameReport, Failure> {
        let rate = Self::playback_rate(self.clock.time, sample.time, cp_core::time::TICK_DT);
        self.apply_sample(sample);
        if settle {
            return self.settle_report(r, g, size);
        }
        let frames = self.system().frames_at(sample.time);
        let eye = self.eye.in_frame(RefFrame::System, self.system(), &frames);
        self.env = environment(self.system(), &frames, eye.position, self.env);
        let camera = self.displayed(&frames);
        Ok(self.stream(
            r,
            &frames,
            camera,
            size,
            false,
            VelocityScale::scripted(rate),
        ))
    }

    pub fn frame(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        target: &wgpu::TextureView,
        size: (u32, u32),
        ctl: &FrameControls,
    ) -> Result<UniverseFrameReport, Failure> {
        self.frame_after_stream(r, g, target, size, ctl, None)
    }

    pub(super) fn frame_after_stream(
        &mut self,
        r: &mut VoxelRenderer,
        g: &GpuContext,
        target: &wgpu::TextureView,
        size: (u32, u32),
        ctl: &FrameControls,
        streamed: Option<FrameReport>,
    ) -> Result<UniverseFrameReport, Failure> {
        if size.0 == 0 || size.1 == 0 {
            return Err(Failure::new("empty viewport"));
        }
        let start = Instant::now();
        let previous = self.clock.time;
        if let Some((_, t)) = &mut self.focus_transition {
            *t += ctl.dt_s.max(0.0);
            if *t >= 1.0 || ctl.route_sample.is_some() {
                self.focus_transition = None
            }
        }
        if let Some(s) = &ctl.route_sample {
            self.apply_sample(s);
        } else {
            self.clock.advance(ctl.dt_s, ctl.warp);
            self.observer = None
        }
        let time = self.clock.time;
        let f = self.system().frames_at(time);
        if ctl.route_sample.is_none() {
            self.fly(&f, ctl.dt_s.clamp(0.0, 0.1), &ctl.fly)
        }
        let eye = self.eye.in_frame(RefFrame::System, self.system(), &f);
        self.env = environment(self.system(), &f, eye.position, self.env);
        let tick = TickUniverse::new(self.system(), &self.soi, time.tick);
        self.scene = self.held_scene.unwrap_or_else(|| {
            tick.scene_of(
                self.eye
                    .in_frame(RefFrame::System, self.system(), tick.frames())
                    .position,
                Some(self.scene),
            )
        });
        self.eye = self.eye.in_frame(
            self.env.map_or(RefFrame::System, RefFrame::Body),
            self.system(),
            &f,
        );
        let c = self
            .displayed(&f)
            .in_frame(RefFrame::System, self.system(), &f);
        self.render_env = if matches!(self.mode, ViewMode::Map(_)) {
            environment(self.system(), &f, c.position, self.render_env)
        } else {
            self.env
        };
        let frame = render_frame(self.system(), self.render_env, &self.mode, |b| {
            self.system().body(b).cube().is_some()
                && represent::pixels(
                    2.0 * self.system().body(b).reference_radius(),
                    c.position.distance(f[b.index()].position),
                    c.fov_y,
                    size.1,
                ) >= 2.0
        });
        self.stats.rebased = self.frame_id != frame;
        if self.stats.rebased {
            r.rebase(
                self.system()
                    .relative_transform(self.frame_id, frame, &self.last),
            );
        }
        self.frame_id = frame;
        let c = c.in_frame(frame, self.system(), &f);
        let rf = self.system().ref_frame(frame, &f);
        let altitude = self.render_env.map_or_else(
            || {
                self.world
                    .worlds
                    .iter()
                    .map(|w| {
                        self.system()
                            .gravity(w.id)
                            .altitude(f[w.id.index()].point_to_body(eye.position))
                    })
                    .fold(f64::INFINITY, f64::min)
            },
            |b| {
                self.system()
                    .gravity(b)
                    .altitude(f[b.index()].point_to_body(rf.point_to_parent(c.position)))
            },
        );
        let limit = match &self.mode {
            ViewMode::Map(m) => (0.2 * m.distance_m).max(50.0),
            _ => (0.1 * altitude).max(50.0),
        };
        // L22: the telescope renders in its target's frame, where a tripod at rest travels
        // with the frame's rotation. Its translation cut tests the optical centre in the
        // observer frame; the renderer keeps the angle and lens tests and reprojects with
        // the actual previous view. A real jump still cuts, undeclared.
        let optic = matches!(self.mode, ViewMode::Telescope(_))
            .then_some((self.eye.frame, self.eye.position));
        let jumped = match (optic, self.optic) {
            (Some(_), Some(previous)) => {
                optic_travel(self.system(), &f, previous, &self.eye) > limit
            }
            _ => false,
        };
        self.optic = optic;
        r.set_taa_cut_distance(if optic.is_some() { f64::MAX } else { limit });
        if self.cut || jumped {
            r.reset_temporal_history()
        }
        let cut = r.is_taa_cut(&c.render(), size);
        self.stats.declared_cut = self.cut;
        self.cut = false;
        self.stats.representation_switches = 0;
        for (i, w) in self.world.worlds.iter().enumerate() {
            let body = f[w.id.index()];
            let rot = rf.orientation.conjugate() * body.orientation;
            let centre = rf.point_to_body(body.position);
            let pose = GridPose {
                rotation: rot,
                translation: centre - rot * DVec3::splat(w.cube.grid_offset as f64),
            };
            let level = if self.isolated.is_none_or(|id| id == w.id)
                && !represent::behind_sun(self.system(), &f, rf.point_to_parent(c.position), w.id)
            {
                represent::fade(represent::pixels(
                    w.cube.edge.into(),
                    centre.distance(c.position),
                    c.fov_y,
                    size.1,
                ))
            } else {
                0
            };
            if self.previous_levels.len() == i {
                self.previous_levels.push(level)
            } else {
                self.stats.representation_switches += u32::from(self.previous_levels[i] != level);
                self.previous_levels[i] = level;
            }
            let sc = r.scene_mut();
            sc.set_object_pose(w.object, pose).map_err(failure)?;
            sc.set_object_light(w.object, slot(i, w.id, self.render_env) as u8)
                .map_err(failure)?;
            sc.set_object_fade(w.object, level).map_err(failure)?;
            sc.set_object_moving(w.object, frame != RefFrame::Body(w.id))
                .map_err(failure)?;
        }
        self.stats.cpu_us[0] = start.elapsed().as_secs_f64() * 1e6;
        let stream = streamed.unwrap_or_else(|| {
            let scale = if ctl.route_sample.is_some() {
                VelocityScale::scripted(Self::playback_rate(previous, time, ctl.dt_s))
            } else {
                VelocityScale::interactive(ctl.warp)
            };
            self.stream(r, &f, c, size, cut, scale)
        });
        let l = Instant::now();
        let mut light = light::calculate(
            &self.world,
            light::LightInput {
                frames: &f,
                camera: c,
                env: self.render_env,
                mode: &self.mode,
                width: size.0,
                height: size.1,
                old_exposure: self
                    .fixed_exposure
                    .unwrap_or(if cut { 0.0 } else { self.exposure }),
                dt: if self.fixed_exposure.is_some() {
                    0.0
                } else {
                    ctl.dt_s
                },
                isolate: self.isolated,
                // A fixed exposure measures the physical image (`probe handover`); a solar
                // filter is the eye's.
                perception: self.fixed_exposure.is_none() || self.solar_filter.is_some(),
            },
        );
        if let Some(tint) = self.solar_filter {
            for (flux, t) in light.sky.sun_flux_rgb.iter_mut().zip(tint) {
                *flux *= t;
            }
        }
        self.stats.cpu_us[2] = l.elapsed().as_secs_f64() * 1e6;
        let sky = Instant::now();
        self.exposure = light.sky.exposure.into();
        r.set_space(light.space, light.clouds);
        r.set_pre_exposure(light.sky.exposure);
        r.set_universe(g, Some(light.data.bytes()))
            .map_err(failure)?;
        r.set_clock_ms(self.clock_ms);
        r.set_cube_body(if let RefFrame::Body(id) = frame {
            Some(self.system().body(id).reference_radius() as f32)
        } else {
            None
        });
        light.apply_diffuse(&mut self.extras.sky);
        self.extras.sky.set_frame(&light.sky);
        // The eyepiece's faint stars (beauty round 1, action 7), fixed in galaxy axes.
        let eyepiece = match &self.mode {
            ViewMode::Telescope(t) if t.eyepiece_fov_deg <= faint::FAINT_EYEPIECE_DEG => Some((
                light.sky.galaxy_to_render.conjugate() * c.orientation * DVec3::NEG_Z,
                0.5 * c.fov_y,
            )),
            _ => None,
        };
        if let Some(stars) = self.faint.update(eyepiece) {
            self.extras
                .sky
                .set_faint_stars(g, &stars)
                .map_err(failure)?;
        }
        let map_view = maps::MapView {
            sys: &self.world.sys,
            frames: &f,
            camera: c,
            size,
        };
        let mut hud = self.hud.then(|| hud::panel(self, c, altitude, ctl.warp));
        if let Some(hud) = &mut hud {
            use cp_render::overlay::OverlayColor;
            let name = self
                .render_env
                .map_or("Raum", |b| self.system().body(b).display_name.as_str());
            let mut rows = vec![format!(
                "N {name} | Szene {:?} | t {:.2} s",
                self.scene,
                time.seconds()
            )];
            if let Some(t) = r.latest_timings() {
                for pass in ["sky_layer", "overlay_3d"] {
                    if let Some(p) = t.pass(pass) {
                        rows.push(format!("{pass} {:.3} ms", p.gpu_ms));
                    }
                }
            }
            hud.text_panel(
                8,
                (8 + 16 * (3 + self.stats.grids.len())) as i32,
                1,
                &rows.iter().map(String::as_str).collect::<Vec<_>>(),
                OverlayColor::WHITE,
                OverlayColor::PANEL,
            );
        }
        let map = match &self.mode {
            ViewMode::Map(m) => {
                let overlay = hud.get_or_insert_with(Default::default);
                self.labels.update(&map_view, m, ctl.dt_s);
                self.labels.draw(&map_view, m, overlay);
                if let Some(text) = &self.star_info {
                    use cp_render::overlay::OverlayColor;
                    overlay.text_panel(
                        10,
                        size.1.saturating_sub(50) as i32,
                        1,
                        &[text],
                        OverlayColor::WHITE,
                        OverlayColor::PANEL,
                    );
                }
                map_view.overlays(
                    m,
                    &self.world.orbit_paths,
                    &self.soi,
                    self.scene,
                    self.eye,
                    time.tick,
                    &map::marker_tints(&light::albedos(&self.world)),
                )
            }
            _ => {
                self.labels.clear();
                MapFrame {
                    eyepiece: matches!(self.mode, ViewMode::Telescope(_)),
                    ..Default::default()
                }
            }
        };
        self.extras.map.set_frame(&map);
        if self.eyepiece_fade > 0.0 {
            let alpha = (255.0 * smooth(0.0, 0.15, self.eyepiece_fade)).round() as u8;
            hud.get_or_insert_with(Default::default).rect(
                0,
                0,
                size.0,
                size.1,
                cp_render::overlay::OverlayColor([0, 0, 0, alpha]),
            );
            self.eyepiece_fade = (self.eyepiece_fade - ctl.dt_s.max(0.0)).max(0.0);
        }
        self.stats.cpu_us[3] = sky.elapsed().as_secs_f64() * 1e6;
        self.last = f;
        let render = r
            .render_sky_and_map(
                g,
                &FrameInput {
                    camera: &c.render(),
                    lighting: &light.lighting,
                    target,
                    target_size: size,
                    overlay: hud.as_ref(),
                },
                &mut self.extras.sky,
                &mut self.extras.map,
            )
            .map_err(failure)?;
        self.stats.far_terrain = r.far_terrain_recorded();
        let sk = self.extras.sky.stats();
        self.stats.stars_drawn = sk.stars_drawn;
        self.stats.points_drawn = sk.points_drawn;
        self.stats.hand_over = self
            .event
            .get()
            .filter(|(tick, _, _)| previous.tick < *tick && time.tick >= *tick);
        Ok(UniverseFrameReport {
            stream,
            render,
            time,
            frame,
            scene: self.scene,
            environment: self.render_env,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telescope_cut_measures_the_tripod_in_its_observer_frame() {
        let (s, h) = crate::universe::tests::home();
        let planet = s.find("cubeplanet:thalassa").unwrap();
        let ground = DVec3::X * (s.body(h).reference_radius() + 1.7);
        let tripod = route::camera(RefFrame::Body(h), ground, DVec3::X, DVec3::Y);
        let before = s.frames_at(SimTime::at(Tick(600)));
        let after = s.frames_at(SimTime::at(Tick(601)));
        // In Thalassa's rotating frame the resting tripod moves far more than 50 m a frame.
        let in_target = |f: &[BodyFrame]| tripod.in_frame(RefFrame::Body(planet), &s, f).position;
        assert!(in_target(&before).distance(in_target(&after)) > 50.0);
        // In its observer frame it does not move; a step of 60 m does.
        let rest = (tripod.frame, tripod.position);
        assert_eq!(optic_travel(&s, &after, rest, &tripod), 0.0);
        let stepped = UniverseCamera {
            position: ground + DVec3::Y * 60.0,
            ..tripod
        };
        assert!((optic_travel(&s, &after, rest, &stepped) - 60.0).abs() < 1e-9);
        // A change of the observer frame alone is no translation.
        let system = tripod.in_frame(RefFrame::System, &s, &after);
        assert!(optic_travel(&s, &after, rest, &system) < 1e-3);
    }

    #[test]
    fn scripted_stream_velocity_uses_elapsed_wall_time() {
        let tick = 1_u64 << 55;
        let from = SimTime::new(Tick(tick), 0.25);
        let to = SimTime::new(Tick(tick + 20), 0.75);
        let dt = cp_core::time::TICK_DT;
        assert!((UniverseScene::playback_rate(from, to, dt) - 20.5).abs() < 1e-12);
        assert_eq!(UniverseScene::playback_rate(from, from, dt), 0.0);
    }
}
