//! Schema 3 extends the E3 route report with observations from the displayed universe.
use super::{SIZE, Session};
use crate::{
    bench::{
        adapter_json,
        schema2::RouteRun,
        stream::{WARM_UP_FRAMES, machine_json},
        summary_json,
    },
    json::Json,
    stats::Summary,
    universe::{RouteName, UniverseFrameReport, UniverseStats},
};
use cp_core::ids::{BodyId, GridId};
use cp_universe::{RefFrame, Scene};
use std::collections::BTreeMap;

pub(super) fn header(s: &Session, name: RouteName, check: bool) -> Json {
    let cfg = s.scene.streamer().config();
    let method = if check {
        "deterministic 60 Hz replay, validation every frame, frozen depth and holes view every 30 frames"
    } else {
        "paced 60 Hz, at most two frames in flight, same-frame GPU timestamps or latency bound"
    };
    let config = Json::object()
        .with("tau_px", cfg.tau_px)
        .with("max_resident", cfg.max_resident)
        .with("max_in_frustum", cfg.max_in_frustum)
        .with("frame_hz", 60u32)
        .with("warm_up_frames", WARM_UP_FRAMES)
        .with(
            "disk_cache",
            if cfg.disk.is_some() {
                "configured"
            } else {
                "off"
            },
        );
    Json::object()
        .with("schema", super::REPORT_SCHEMA)
        .with("tool", "cpe universe bench")
        .with("scene", "universe")
        .with("mode", if check { "check" } else { "route" })
        .with("route", format!("{name:?}").to_lowercase())
        .with(
            "build",
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        )
        .with("generator", "system body definitions")
        .with("adapter", adapter_json(&s.gpu))
        .with("machine", machine_json(&s.engine))
        .with("quality_tier", s.gpu.caps.tier.id())
        .with("draw_path", s.renderer.draw_mode().id())
        .with("hiz_enabled", s.renderer.hiz())
        .with("temporal_aa", s.renderer.temporal_aa())
        .with("resolution", vec![Json::from(SIZE.0), Json::from(SIZE.1)])
        .with("config", config)
        .with("method", method)
}
#[derive(Default)]
struct Grid {
    resident: Vec<f64>,
    frustum: u32,
    levels: [u64; 21],
    draw: u32,
    quantised: u32,
}
#[derive(Default)]
pub(super) struct UniverseRun {
    grids: BTreeMap<GridId, Grid>,
    views: BTreeMap<String, Vec<f64>>,
    cpu: [Vec<f64>; 5],
    stars: Vec<f64>,
    points: Vec<f64>,
    previous: Option<(RefFrame, Option<BodyId>, Scene)>,
    changes: [u32; 3],
    rebases: u32,
    declared: u32,
    undeclared: u32,
    switches: u64,
    handover: Vec<Json>,
    timeline: Vec<(usize, Json)>,
    galaxy_frames: Vec<u64>,
}
pub(super) fn summary(v: &[f64]) -> Json {
    summary_json(&Summary::of(v))
}
impl UniverseRun {
    pub fn record(
        &mut self,
        stats: &UniverseStats,
        r: &UniverseFrameReport,
        i: usize,
        view: &crate::universe::ViewMode,
    ) {
        if matches!(view,crate::universe::ViewMode::Map(m) if m.distance_m>=300.*cp_universe::PARSEC)
        {
            self.galaxy_frames.push(r.render.frame);
        }
        for row in &stats.grids {
            let g = self.grids.entry(row.grid).or_default();
            g.resident.push(f64::from(row.resident));
            g.frustum = g.frustum.max(row.in_frustum);
            for (sum, n) in g.levels.iter_mut().zip(row.drawn_by_level) {
                *sum += u64::from(n);
            }
            g.draw += u32::from(row.draw);
            g.quantised += u32::from(row.quantised);
        }
        for v in &stats.views {
            self.views
                .entry(format!("{:?}", v.kind))
                .or_default()
                .push(v.lag_share);
        }
        for (samples, value) in self.cpu.iter_mut().zip(stats.cpu_us) {
            samples.push(value);
        }
        self.cpu[4].push(stats.cpu_us.iter().sum());
        self.stars.push(stats.stars_drawn.into());
        self.points.push(stats.points_drawn.into());
        let current = (r.frame, r.environment, r.scene);
        if let Some(old) = self.previous.replace(current) {
            for (count, changed) in self.changes.iter_mut().zip([
                old.0 != current.0,
                old.1 != current.1,
                old.2 != current.2,
            ]) {
                *count += u32::from(changed);
            }
        }
        self.rebases += u32::from(stats.rebased);
        self.declared += u32::from(r.render.taa_cut && stats.declared_cut);
        self.undeclared += u32::from(r.render.taa_cut && !stats.declared_cut);
        self.switches += u64::from(stats.representation_switches);
        if let Some((tick, p, v)) = stats.hand_over {
            self.handover.push(
                Json::object()
                    .with("tick", tick.0)
                    .with("position_jump_m", p)
                    .with("velocity_jump_m_s", v),
            );
        }
        if i.is_multiple_of(30) {
            self.timeline.push((
                i,
                Json::object()
                    .with("F", format!("{:?}", r.frame))
                    .with("N", r.environment.map(|b| b.0))
                    .with("scene", format!("{:?}", r.scene)),
            ));
        }
    }
    pub fn json(self, run: &RouteRun, startup: f64, lighting: Json) -> Json {
        let frame_ms = run.frame_ms();
        let timeline = self
            .timeline
            .into_iter()
            .map(|(i, j)| {
                let s = &run.samples[i];
                j.with("t", s.t)
                    .with("altitude_m", s.altitude)
                    .with("height_m", s.height)
                    .with("speed_m_s", s.speed)
                    .with("frame_ms", frame_ms[i])
                    .with("resident", s.stream.resident)
            })
            .collect::<Vec<_>>();
        let mut gpu = Json::object();
        for pass in ["sky_layer", "overlay_3d", "lighting"] {
            let values: Vec<_> = run
                .samples
                .iter()
                .filter_map(|s| run.gpu.get(&s.render_frame)?.pass(pass))
                .collect();
            gpu = gpu.with(
                pass,
                (!values.is_empty()).then(|| {
                    summary(&values).with(
                        "p99_all",
                        crate::bench::schema2::p99_counting_missing_as_slowest(
                            &values,
                            run.samples.len(),
                        ),
                    )
                }),
            );
        }
        let galaxy: Vec<_> = self
            .galaxy_frames
            .iter()
            .filter_map(|f| run.gpu.get(f)?.pass("sky_layer"))
            .collect();
        gpu = gpu.with(
            "galaxy_volume",
            (!self.galaxy_frames.is_empty()).then(|| {
                summary(&galaxy)
                    .with("frames_requested", self.galaxy_frames.len())
                    .with(
                        "p99_all",
                        crate::bench::schema2::p99_counting_missing_as_slowest(
                            &galaxy,
                            self.galaxy_frames.len(),
                        ),
                    )
            }),
        );
        let grids = self
            .grids
            .into_iter()
            .map(|(id, g)| {
                Json::object()
                    .with("grid", format!("{id:?}"))
                    .with("resident", summary(&g.resident))
                    .with("in_frustum_max", g.frustum)
                    .with(
                        "drawn_by_level",
                        g.levels.into_iter().map(Json::from).collect::<Vec<_>>(),
                    )
                    .with("draw_frames", g.draw)
                    .with("quantised_frames", g.quantised)
            })
            .collect::<Vec<_>>();
        let views = self
            .views
            .into_iter()
            .map(|(kind, v)| {
                Json::object()
                    .with("kind", kind)
                    .with("active_frames", v.len())
                    .with("lag_share", summary(&v))
            })
            .collect::<Vec<_>>();
        let mut cpu = Json::object();
        for (k, v) in ["ephemeris", "views", "lights", "sky_data", "total"]
            .into_iter()
            .zip(self.cpu)
        {
            cpu = cpu.with(k, summary(&v));
        }
        Json::object()
            .with("grids", grids)
            .with("views", views)
            .with("cpu_us", cpu)
            .with("gpu_ms", gpu.with("lighting_delta", lighting))
            .with("startup_ms", startup)
            .with("frame_changes", self.changes[0])
            .with("environment_changes", self.changes[1])
            .with("scene_changes", self.changes[2])
            .with("rebases", self.rebases)
            .with("declared_cuts", self.declared)
            .with("undeclared_cuts", self.undeclared)
            .with("representation_switches", self.switches)
            .with("hand_over", self.handover)
            .with("stars_drawn", summary(&self.stars))
            .with("points_drawn", summary(&self.points))
            .with("timeline", timeline)
    }
}
