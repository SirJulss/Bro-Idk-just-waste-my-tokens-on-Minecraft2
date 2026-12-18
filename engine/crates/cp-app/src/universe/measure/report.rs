//! Schema 3 extends the E3 route report with observations from the displayed universe.
mod e5;
use super::{SIZE, Session};
use crate::{
    bench::{
        adapter_json,
        schema2::{FrameSample, RouteRun},
        stream::{WARM_UP_FRAMES, machine_json},
        summary_json,
    },
    json::Json,
    stats::Summary,
    universe::{ReportCost, RouteName, UniverseFrameReport, UniverseStats},
};
use cp_core::ids::{BodyId, GridId};
use cp_render::voxel::FarTerrainReach;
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
    e5_cpu: Vec<f64>,
    map: Vec<bool>,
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
    /// Per route frame: whether it recorded `far_terrain` (the CPU side, L32 (8)).
    far_terrain: Vec<bool>,
    /// Per route frame that recorded `far_terrain`: its index and what the pass searched (§8.4,
    /// L37 (3)).
    far_reach: Vec<(usize, FarTerrainReach)>,
    /// Per route frame: the report statistics inside the `views` bucket (§8.4, L37 (7)).
    report: Vec<ReportCost>,
}
pub(super) fn summary(v: &[f64]) -> Json {
    summary_json(&Summary::of(v))
}
/// The E4 frame-thread CPU line's threshold (µs, §9 U22): frames above it are listed one by one.
const CPU_LINE_US: f64 = 500.;
/// The buckets of `universe.cpu_us`, in the order of `UniverseRun::cpu`.
const CPU_BUCKETS: [&str; 5] = ["ephemeris", "views", "lights", "sky_data", "total"];

/// The report statistics inside the `views` bucket on their own (§8.4, L37 (7)), and what the
/// plateau's attribution needs: the cut rebuilds and the frustum and lag counts apart, how many
/// grids were rebuilt and how many chunks the counts tested, and the `views` and `total` buckets
/// on the frames with a sink operation (where every grid's cut is rebuilt) and on the others.
fn report_statistics(cpu: &[Vec<f64>; 5], report: &[ReportCost], samples: &[FrameSample]) -> Json {
    let us: Vec<f64> = report.iter().map(|r| r.us).collect();
    let rebuild: Vec<f64> = report.iter().map(|r| r.cut_rebuild_us).collect();
    let counts: Vec<f64> = report.iter().map(|r| r.us - r.cut_rebuild_us).collect();
    let rebuilds: Vec<f64> = report.iter().map(|r| f64::from(r.cut_rebuilds)).collect();
    let tests: Vec<f64> = report.iter().map(|r| f64::from(r.frustum_tests)).collect();
    let sink = |with: bool, bucket: &[f64]| -> Json {
        let values: Vec<f64> = bucket
            .iter()
            .zip(samples)
            .filter(|(_, s)| (s.stream.sink_ops > 0) == with)
            .map(|(v, _)| *v)
            .collect();
        summary(&values)
    };
    summary(&us)
        .with("cut_rebuild", summary(&rebuild))
        .with("frustum_and_lag", summary(&counts))
        .with("cut_rebuilds", summary(&rebuilds))
        .with("frustum_tests", summary(&tests))
        .with(
            "frames_with_sink_ops",
            samples.iter().filter(|s| s.stream.sink_ops > 0).count(),
        )
        .with("views_with_sink_ops", sink(true, &cpu[1]))
        .with("views_without_sink_ops", sink(false, &cpu[1]))
        .with("total_with_sink_ops", sink(true, &cpu[4]))
        .with("total_without_sink_ops", sink(false, &cpu[4]))
}

/// Every route frame whose E4 frame-thread CPU total exceeds the line (§8.4, L37 (7)): its index,
/// route time and bucket values (µs), the report statistics and cut rebuilds inside `views`, and
/// the stream counters the rebuilds depend on (its sink operations and the chunks held over all
/// grids, which every rebuild walks).
fn frames_over_line(cpu: &[Vec<f64>; 5], report: &[ReportCost], samples: &[FrameSample]) -> Json {
    let frames = (0..cpu[4].len())
        .filter(|&i| cpu[4][i] > CPU_LINE_US)
        .filter_map(|i| {
            let (r, s) = (report.get(i)?, samples.get(i)?);
            let mut frame = Json::object().with("frame", i).with("t", s.t);
            for (k, bucket) in CPU_BUCKETS.into_iter().zip(cpu) {
                frame = frame.with(k, bucket[i]);
            }
            Some(
                frame
                    .with("report_statistics", r.us)
                    .with("cut_rebuild", r.cut_rebuild_us)
                    .with("cut_rebuilds", r.cut_rebuilds)
                    .with("cut_chunks", r.cut_chunks)
                    .with("frustum_tests", r.frustum_tests)
                    .with("sink_ops", s.stream.sink_ops)
                    .with("held", s.stream.resident),
            )
        })
        .collect::<Vec<_>>();
    Json::from(frames)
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
        self.e5_cpu.push(stats.e5_cpu_us);
        self.map
            .push(matches!(view, crate::universe::ViewMode::Map(_)));
        self.report.push(stats.report);
        self.stars.push(stats.stars_drawn.into());
        self.points.push(stats.points_drawn.into());
        self.far_terrain.push(stats.far_terrain);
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
    /// What route frame `i`'s `far_terrain` pass searched, read from the renderer after the
    /// frame; `None` when the frame did not record the pass.
    pub fn record_far_terrain(&mut self, i: usize, reach: Option<&FarTerrainReach>) {
        if let Some(reach) = reach {
            self.far_reach.push((i, *reach));
        }
    }
    pub fn json_with_settings(
        self,
        run: &RouteRun,
        startup: f64,
        lighting: Json,
        settings: Option<super::Settings>,
    ) -> Json {
        let Some(settings) = settings else {
            return self.json(run, startup, lighting);
        };
        let gpu = e5::gpu(run, &self.map, settings);
        let cpu = e5::cpu(run, &self.cpu[4], &self.e5_cpu);
        self.json(run, startup, Json::Null)
            .with("e5_gpu_ms", gpu)
            .with("e5_cpu_us", cpu)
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
        let timed = run
            .samples
            .iter()
            .filter_map(|s| run.gpu.get(&s.render_frame));
        let far = far_terrain_line(&run.samples, &self.far_terrain, &run.gpu);
        let sky_and_far: Vec<_> = timed
            .filter_map(|gpu| Some(gpu.pass("sky_layer")? + gpu.pass("far_terrain").unwrap_or(0.)))
            .collect();
        gpu = gpu
            .with(
                "far_terrain",
                far.with("frames_with_sky_timestamp", sky_and_far.len())
                    .with(
                        "per_frame",
                        far_terrain_frames(&run.samples, &self.far_reach, &run.gpu),
                    ),
            )
            .with(
                "sky_layer_including_far_terrain",
                summary(&sky_and_far).with(
                    "p99_all",
                    crate::bench::schema2::p99_counting_missing_as_slowest(
                        &sky_and_far,
                        run.samples.len(),
                    ),
                ),
            );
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
        for (k, v) in CPU_BUCKETS.into_iter().zip(&self.cpu) {
            cpu = cpu.with(k, summary(v));
        }
        let cpu = cpu
            .with(
                "report_statistics",
                report_statistics(&self.cpu, &self.report, &run.samples),
            )
            .with(
                "frames_over_line",
                frames_over_line(&self.cpu, &self.report, &run.samples),
            );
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

/// U22's `far_terrain` line over the frames that draw it (L32 (8)): the GPU times of the route
/// frames that recorded the pass, with `p99_all` counting each such frame whose timestamp did
/// not arrive as slower than every measured one. `frames_recorded` is the CPU-side count.
fn far_terrain_line(
    samples: &[crate::bench::schema2::FrameSample],
    recorded: &[bool],
    gpu: &BTreeMap<u64, crate::bench::schema2::GpuFrame>,
) -> Json {
    let mut times = Vec::new();
    let mut frames = 0usize;
    let mut unrecorded = 0usize;
    for (sample, &drawn) in samples.iter().zip(recorded) {
        let time = gpu
            .get(&sample.render_frame)
            .and_then(|g| g.pass("far_terrain"));
        if drawn {
            frames += 1;
            times.extend(time);
        } else {
            unrecorded += usize::from(time.is_some());
        }
    }
    summary(&times)
        .with("active_frames", times.len())
        .with("frames_recorded", frames)
        .with(
            "p99_all",
            crate::bench::schema2::p99_counting_missing_as_slowest(&times, frames),
        )
        .with("timestamps_without_cpu_record", unrecorded)
}

/// `far_terrain` frame by frame over the route frames that recorded it (§8.4, L37 (3)): the
/// route frame and time, the pass's GPU time (null where the timestamp did not arrive), the
/// pixels of each handed-over slot's reach rectangle by slot, the slots whose reach is the whole
/// screen, and the pixels of the box around the rectangles and of the hulls' box.
fn far_terrain_frames(
    samples: &[crate::bench::schema2::FrameSample],
    reach: &[(usize, FarTerrainReach)],
    gpu: &BTreeMap<u64, crate::bench::schema2::GpuFrame>,
) -> Json {
    let frames = reach
        .iter()
        .filter_map(|(i, reach)| {
            let sample = samples.get(*i)?;
            let mut slots = Json::object();
            let mut whole = Vec::new();
            for slot in
                (0..cp_render::bodies::MAX_LIGHT_SLOTS).filter(|s| reach.slots & (1 << s) != 0)
            {
                slots = slots.with(&slot.to_string(), reach.reach_px[slot]);
                if reach.whole_screen(slot) {
                    whole.push(Json::from(slot));
                }
            }
            Some(
                Json::object()
                    .with("frame", *i)
                    .with("t", sample.t)
                    .with(
                        "ms",
                        gpu.get(&sample.render_frame)
                            .and_then(|g| g.pass("far_terrain")),
                    )
                    .with("reach_px", slots)
                    .with("whole_screen", whole)
                    .with("search_px", reach.search_px)
                    .with("hulls_px", reach.hulls_px),
            )
        })
        .collect::<Vec<_>>();
    Json::from(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::schema2::{FrameSample, GpuFrame};

    #[test]
    fn far_terrain_p99_counts_every_frame_that_records_the_pass() {
        // 200 route frames; frames 0..150 record the pass, 3 of them without a timestamp.
        let samples: Vec<_> = (0..200u64)
            .map(|frame| FrameSample {
                render_frame: frame,
                ..Default::default()
            })
            .collect();
        let recorded: Vec<_> = (0..200).map(|i| i < 150).collect();
        let mut gpu = BTreeMap::new();
        for frame in 0..200u64 {
            let mut passes = vec![("sky_layer".to_owned(), 0.1)];
            if frame < 150 && ![7, 70, 140].contains(&frame) {
                passes.push(("far_terrain".to_owned(), 0.01 * (frame % 20) as f64));
            }
            gpu.insert(
                frame,
                GpuFrame {
                    total_ms: 1.,
                    passes,
                },
            );
        }
        let line = far_terrain_line(&samples, &recorded, &gpu);
        assert_eq!(
            line.get("frames_recorded").and_then(Json::as_i64),
            Some(150)
        );
        assert_eq!(line.get("active_frames").and_then(Json::as_i64), Some(147));
        assert_eq!(
            line.get("timestamps_without_cpu_record")
                .and_then(Json::as_i64),
            Some(0)
        );
        // Three missing of 150 lie beyond the 99th percentile (rank 149): no P99 can be given.
        assert_eq!(line.get("p99_all"), Some(&Json::Null));
        // With one missing timestamp the rank-149 value of 150 is the slowest measured one.
        gpu.get_mut(&70)
            .unwrap()
            .passes
            .push(("far_terrain".into(), 0.05));
        gpu.get_mut(&140)
            .unwrap()
            .passes
            .push(("far_terrain".into(), 0.05));
        let line = far_terrain_line(&samples, &recorded, &gpu);
        assert_eq!(line.get("p99_all").and_then(Json::as_f64), Some(0.01 * 19.));
        // A timestamp on a frame the CPU did not record is counted apart, never in the line.
        gpu.get_mut(&180)
            .unwrap()
            .passes
            .push(("far_terrain".into(), 9.));
        let line = far_terrain_line(&samples, &recorded, &gpu);
        assert_eq!(
            line.get("timestamps_without_cpu_record")
                .and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(line.get("p99_all").and_then(Json::as_f64), Some(0.01 * 19.));
    }

    /// The report statistics stay inside `views` and are reported apart; frames above 0.5 ms are
    /// listed with their buckets (§8.4, L37 (7)).
    #[test]
    fn cpu_report_statistics_and_frames_over_the_line() {
        // Four frames; frames 1 and 3 had sink operations and rebuilt all eight cuts.
        let samples: Vec<_> = (0..4u32)
            .map(|i| {
                let mut sample = FrameSample {
                    t: f64::from(i) / 60.,
                    ..Default::default()
                };
                sample.stream.sink_ops = [0, 12, 0, 3][i as usize];
                sample.stream.resident = 1200 + i;
                sample
            })
            .collect();
        let report: Vec<_> = (0..4u32)
            .map(|i| {
                let rebuilt = [0, 12, 0, 3][i as usize] > 0;
                ReportCost {
                    us: if rebuilt { 300. } else { 40. },
                    cut_rebuild_us: if rebuilt { 250. } else { 0. },
                    cut_rebuilds: if rebuilt { 8 } else { 0 },
                    cut_chunks: if rebuilt { 1210 } else { 0 },
                    frustum_tests: 2000 + i,
                }
            })
            .collect();
        let views = [50., 320., 52., 330.];
        let cpu: [Vec<f64>; 5] = [
            vec![8.; 4],
            views.to_vec(),
            vec![60.; 4],
            vec![30.; 4],
            views.iter().map(|v| v + 98. + 150.).collect(),
        ];
        let stats = report_statistics(&cpu, &report, &samples);
        assert_eq!(stats.get("p50").and_then(Json::as_f64), Some(40.));
        assert_eq!(stats.get("max").and_then(Json::as_f64), Some(300.));
        assert_eq!(
            stats.at("cut_rebuild.max").and_then(Json::as_f64),
            Some(250.)
        );
        assert_eq!(
            stats.at("frustum_and_lag.max").and_then(Json::as_f64),
            Some(50.)
        );
        assert_eq!(
            stats.at("cut_rebuilds.max").and_then(Json::as_f64),
            Some(8.)
        );
        assert_eq!(
            stats.get("frames_with_sink_ops").and_then(Json::as_i64),
            Some(2)
        );
        assert_eq!(
            stats.at("views_with_sink_ops.min").and_then(Json::as_f64),
            Some(320.)
        );
        assert_eq!(
            stats
                .at("views_without_sink_ops.max")
                .and_then(Json::as_f64),
            Some(52.)
        );
        assert_eq!(
            stats.at("total_with_sink_ops.count").and_then(Json::as_i64),
            Some(2)
        );
        // Totals 298, 568, 300 and 578 µs: frames 1 and 3 exceed the line.
        let Json::Array(over) = frames_over_line(&cpu, &report, &samples) else {
            panic!("an array")
        };
        assert_eq!(over.len(), 2);
        let first = &over[0];
        assert_eq!(first.get("frame").and_then(Json::as_i64), Some(1));
        assert_eq!(first.get("t").and_then(Json::as_f64), Some(1. / 60.));
        assert_eq!(first.get("views").and_then(Json::as_f64), Some(320.));
        assert_eq!(first.get("total").and_then(Json::as_f64), Some(568.));
        assert_eq!(first.get("ephemeris").and_then(Json::as_f64), Some(8.));
        assert_eq!(
            first.get("report_statistics").and_then(Json::as_f64),
            Some(300.)
        );
        assert_eq!(first.get("cut_rebuild").and_then(Json::as_f64), Some(250.));
        assert_eq!(first.get("cut_rebuilds").and_then(Json::as_i64), Some(8));
        assert_eq!(first.get("cut_chunks").and_then(Json::as_i64), Some(1210));
        assert_eq!(first.get("sink_ops").and_then(Json::as_i64), Some(12));
        assert_eq!(first.get("held").and_then(Json::as_i64), Some(1201));
        assert_eq!(over[1].get("frame").and_then(Json::as_i64), Some(3));
    }

    #[test]
    fn far_terrain_reports_each_drawing_frame_with_its_reach() {
        let samples: Vec<_> = (0..4u64)
            .map(|frame| FrameSample {
                t: frame as f64 / 60.,
                render_frame: 100 + frame,
                ..Default::default()
            })
            .collect();
        let mut gpu = BTreeMap::new();
        gpu.insert(
            101,
            GpuFrame {
                total_ms: 1.,
                passes: vec![("far_terrain".to_owned(), 0.25)],
            },
        );
        let mut small = FarTerrainReach {
            slots: 1 << 2,
            search_px: 2500,
            hulls_px: 2304,
            screen_px: 1920 * 1080,
            ..Default::default()
        };
        small.reach_px[2] = 2500;
        let mut whole = small;
        whole.slots |= 1 << 5;
        whole.reach_px[5] = whole.screen_px;
        whole.search_px = whole.screen_px;
        // Frame 1 has its timestamp, frame 3 lost it; frames 0 and 2 drew no far body.
        let mut run = UniverseRun::default();
        run.record_far_terrain(0, None);
        run.record_far_terrain(1, Some(&small));
        run.record_far_terrain(2, None);
        run.record_far_terrain(3, Some(&whole));
        let frames = far_terrain_frames(&samples, &run.far_reach, &gpu);
        let Json::Array(frames) = frames else {
            panic!("an array: {frames:?}")
        };
        assert_eq!(frames.len(), 2);
        let first = &frames[0];
        assert_eq!(first.get("frame").and_then(Json::as_i64), Some(1));
        assert_eq!(first.get("t").and_then(Json::as_f64), Some(1. / 60.));
        assert_eq!(first.get("ms").and_then(Json::as_f64), Some(0.25));
        assert_eq!(first.at("reach_px.2").and_then(Json::as_i64), Some(2500));
        assert_eq!(first.at("reach_px.5"), None);
        assert_eq!(first.get("whole_screen"), Some(&Json::Array(Vec::new())));
        assert_eq!(first.get("search_px").and_then(Json::as_i64), Some(2500));
        assert_eq!(first.get("hulls_px").and_then(Json::as_i64), Some(2304));
        let last = &frames[1];
        assert_eq!(last.get("frame").and_then(Json::as_i64), Some(3));
        assert_eq!(last.get("ms"), Some(&Json::Null));
        assert_eq!(
            last.at("reach_px.5").and_then(Json::as_i64),
            Some(1920 * 1080)
        );
        assert_eq!(
            last.get("whole_screen"),
            Some(&Json::Array(vec![Json::from(5usize)]))
        );
        assert_eq!(
            last.get("search_px").and_then(Json::as_i64),
            Some(1920 * 1080)
        );
    }
}
