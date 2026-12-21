//! Same-geometry control for the E4 lighting pass. Executed outside the paced benchmark.
use super::{SIZE, Session, failure, report::summary};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, RouteSample, Target, UniverseCamera, ViewMode, camera::look},
};
use cp_core::math::DVec3;
use cp_render::voxel::FrameInput;
use cp_stream::StreamMode;
use cp_universe::RefFrame;

pub(super) fn displayed(
    s: &Session,
    sample: &RouteSample,
    report: &crate::universe::UniverseFrameReport,
) -> Result<UniverseCamera, Failure> {
    let sys = s.scene.system();
    let f = sys.frames_at(sample.time);
    let eye = sample.camera.in_frame(RefFrame::System, sys, &f);
    let camera = match &sample.view {
        ViewMode::Eye => eye,
        ViewMode::Map(map) => map.camera(eye, sys, &f),
        ViewMode::Telescope(t) => {
            let mut c = eye;
            c.fov_y = t.eyepiece_fov_deg.to_radians();
            if t.tracking {
                let direction = match t.target {
                    Some(Target::Body(body)) => {
                        Some(t.point_direction(f[body.index()], c.position))
                    }
                    Some(Target::Star(id)) => {
                        let star =
                            cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).star(id);
                        star.zip(sys.placement()).map(|(star, place)| {
                            place.direction_from_galaxy(
                                cp_core::frames::GalaxyPos::delta(
                                    &cp_universe::HOME_POSITION,
                                    &star.position,
                                )
                                .normalize(),
                            )
                        })
                    }
                    None => None,
                };
                if let Some(dir) = direction {
                    let up = report.environment.map_or(c.orientation * DVec3::Y, |b| {
                        let frame = f[b.index()];
                        frame
                            .direction_to_parent(sys.gravity(b).up(frame.point_to_body(c.position)))
                    });
                    c.orientation = look(dir, up);
                }
            }
            c
        }
    };
    Ok(camera.in_frame(report.frame, sys, &f))
}
fn timestamp(s: &mut Session, frame: u64) -> Result<Option<f64>, Failure> {
    s.wait()?;
    Ok(s.renderer
        .latest_timings()
        .filter(|t| t.frame == frame)
        .and_then(|t| {
            t.pass("lighting")
                .map(|p| p.gpu_ms + t.pass("eclipse_tiles").map_or(0.0, |tiles| tiles.gpu_ms))
        }))
}
/// One route frame of the paired replay.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Paired {
    /// The route frame.
    frame: u32,
    /// Its route time (s).
    t: f64,
    /// 1 for the eclipse group (a lit slot with an occluder), 0 for the unocculted frames.
    group: usize,
    /// GPU ms of the lighting with the universe table (lighting plus eclipse_tiles) and without
    /// it, where both timestamps arrived.
    times: Option<(f64, f64)>,
    /// Chunks the streamer counts in the Primary frustum.
    in_frustum: u32,
    /// Catalogue stars the sky drew.
    stars: u32,
}

/// Frames of the windows in which the replay localises its deltas (0.5 s, as the timeline).
const WINDOW_FRAMES: usize = 30;

/// G2 measures the selected E5 tier once. Its G6 control is a separate
/// guarded E4 bench with the paired replay below, never a second renderer
/// hidden inside the High, Ultra or Maximum route run.
pub(super) fn for_bench(
    name: RouteName,
    count: u32,
    check: bool,
    setup: super::Setup,
) -> Result<Json, Failure> {
    if check || setup.settings.is_some() {
        return Ok(Json::Null);
    }
    replay(name, count, setup)
}

#[test]
fn g6_does_not_mix_an_e4_control_into_a_paced_e5_capture() {
    let settings = crate::settings::Settings::measurement(None, None).unwrap();
    for (name, check, settings) in [
        (RouteName::Night, true, None),
        (RouteName::Night, false, Some(settings)),
        (RouteName::Forest, false, Some(settings)),
        (RouteName::Orbit, true, Some(settings)),
    ] {
        let setup = super::Setup {
            settings,
            ..super::Setup::e4()
        };
        assert_eq!(for_bench(name, 3, check, setup).unwrap(), Json::Null);
    }
}

/// Pair two submissions of the same prepared scene with the same unjittered camera,
/// clock, legacy lighting inputs and item buffers. Only the 8 KiB universe table changes.
pub(super) fn replay(name: RouteName, count: u32, setup: super::Setup) -> Result<Json, Failure> {
    let mut s = Session::open_render(StreamMode::DETERMINISTIC, Some(false), false, setup)?;
    let route = s.scene.route(name)?;
    let first = route.sample(0.);
    s.settle(&first)?;
    let mut paired = Vec::with_capacity(count as usize);
    let world = s.reference_world()?;
    let mut previous_exposure = 0.;
    for i in 0..count {
        let t = (f64::from(i) / 60.).min(route.duration_s());
        let pose = route.sample(t);
        let r = s.frame(pose.clone())?;
        let in_frustum = r.stream.in_frustum;
        let stars = s.scene.stats().stars_drawn;
        let camera = displayed(&s, &pose, &r)?;
        let sys = s.scene.system();
        let frames = sys.frames_at(pose.time);
        let light = crate::universe::light::calculate(
            &world,
            crate::universe::light::LightInput {
                frames: &frames,
                camera,
                env: r.environment,
                mode: &pose.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: if r.render.taa_cut {
                    0.
                } else {
                    previous_exposure
                },
                dt: 1. / 60.,
                isolate: None,
                // The replay mirrors the live frame.
                perception: true,
            },
        );
        previous_exposure = f64::from(light.sky.exposure);
        let group = usize::from(
            light
                .data
                .lights
                .iter()
                .enumerate()
                .any(|(slot, light_rec)| {
                    light.data.header[1] & (1 << slot) != 0 && light_rec.occluders[0] != 0
                }),
        );
        let c = camera.render();
        let render = |s: &mut Session| {
            s.renderer
                .render(
                    &s.gpu,
                    &FrameInput {
                        camera: &c,
                        lighting: &light.lighting,
                        target: s.target.view(),
                        target_size: SIZE,
                        overlay: None,
                    },
                )
                .map_err(failure)
        };
        let mut times = [None; 2];
        for active in [i % 2 == 0, i % 2 != 0] {
            let table = active.then(|| light.data.bytes().as_slice());
            s.renderer.set_universe(&s.gpu, table).map_err(failure)?;
            let submission = render(&mut s)?;
            times[usize::from(active)] = timestamp(&mut s, submission.frame)?;
        }
        let [b, a] = times;
        paired.push(Paired {
            frame: i,
            t,
            group,
            times: a.zip(b),
            in_frustum,
            stars,
        });
    }
    Ok(paired_json(&paired))
}

/// The replay's report: the paired deltas over all frames and by lighting group, with `p99_all`
/// over the frames each group requested; the scene counters of the replayed frames, which a
/// comparison between two builds reports for both (L37 (6)); and, to localise the deltas, their
/// course in windows of 0.5 s and, by group, the frames at or above its `p99_all` (a frame
/// without both timestamps counts as slower than every measured one and comes first).
fn paired_json(paired: &[Paired]) -> Json {
    let delta = |p: &Paired| p.times.map(|(a, b)| a - b);
    let deltas: Vec<f64> = paired.iter().filter_map(delta).collect();
    let active: Vec<f64> = paired.iter().filter_map(|p| Some(p.times?.0)).collect();
    let inactive: Vec<f64> = paired.iter().filter_map(|p| Some(p.times?.1)).collect();
    let group = |g: usize| paired.iter().filter(move |p| p.group == g);
    let requested = [group(0).count(), group(1).count()];
    let by_group = [0, 1].map(|g| group(g).filter_map(delta).collect::<Vec<_>>());
    let distribution = |values: &[f64], frames: usize| {
        summary(values).with("frames_requested", frames).with(
            "p99_all",
            crate::bench::schema2::p99_counting_missing_as_slowest(values, frames),
        )
    };
    let in_frustum: Vec<f64> = paired.iter().map(|p| f64::from(p.in_frustum)).collect();
    let stars: Vec<f64> = paired.iter().map(|p| f64::from(p.stars)).collect();
    let scene = Json::object()
        .with(
            "in_frustum",
            Json::object()
                .with(
                    "mean",
                    in_frustum.iter().sum::<f64>() / in_frustum.len().max(1) as f64,
                )
                .with("max", in_frustum.iter().copied().fold(0., f64::max)),
        )
        .with("stars_drawn", summary(&stars))
        .with(
            "frames",
            Json::object()
                .with("unocculted", requested[0])
                .with("eclipse", requested[1]),
        );
    let windows = paired
        .chunks(WINDOW_FRAMES)
        .map(|window| {
            let of = |values: Vec<f64>| {
                let s = crate::stats::Summary::of(&values);
                (!values.is_empty()).then_some((s.p50, s.max))
            };
            let deltas = of(window.iter().filter_map(delta).collect());
            let active = of(window.iter().filter_map(|p| Some(p.times?.0)).collect());
            let inactive = of(window.iter().filter_map(|p| Some(p.times?.1)).collect());
            Json::object()
                .with("t", window[0].t)
                .with("frames", window.len())
                .with(
                    "eclipse_frames",
                    window.iter().filter(|p| p.group == 1).count(),
                )
                .with(
                    "timed_frames",
                    window.iter().filter(|p| p.times.is_some()).count(),
                )
                .with("delta_p50", deltas.map(|d| d.0))
                .with("delta_max", deltas.map(|d| d.1))
                .with("active_p50", active.map(|a| a.0))
                .with("inactive_p50", inactive.map(|i| i.0))
                .with(
                    "in_frustum_mean",
                    window.iter().map(|p| f64::from(p.in_frustum)).sum::<f64>()
                        / window.len() as f64,
                )
        })
        .collect::<Vec<_>>();
    let tail = |g: usize| {
        let mut frames: Vec<&Paired> = group(g).collect();
        // The slowest first: frames without both timestamps, then by delta, then in order.
        frames.sort_by(|a, b| match (delta(a), delta(b)) {
            (None, None) => a.frame.cmp(&b.frame),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(x), Some(y)) => y.total_cmp(&x).then(a.frame.cmp(&b.frame)),
        });
        let n = frames.len();
        let rank = ((0.99 * n as f64).ceil() as usize).clamp(1, n.max(1));
        frames
            .into_iter()
            .take((n + 1).saturating_sub(rank))
            .map(|p| {
                Json::object()
                    .with("frame", p.frame)
                    .with("t", p.t)
                    .with("delta_ms", delta(p))
                    .with("active_ms", p.times.map(|t| t.0))
                    .with("inactive_ms", p.times.map(|t| t.1))
                    .with("in_frustum", p.in_frustum)
            })
            .collect::<Vec<_>>()
    };
    distribution(&deltas, paired.len())
        .with("eclipse", distribution(&by_group[1], requested[1]))
        .with("unocculted", distribution(&by_group[0], requested[0]))
        .with("active_ms",summary(&active)).with("inactive_ms",summary(&inactive))
        .with("method","paired deterministic geometry replay, TAA off; same route camera, clock, draws and scene lighting; alternating submission order, active lighting plus eclipse_tiles minus inactive lighting")
        .with("scene", scene)
        .with("windows", windows)
        .with(
            "p99_frames",
            Json::object()
                .with("unocculted", tail(0))
                .with("eclipse", tail(1)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 100 replayed frames: frames 40–59 in the eclipse group, delta = frame / 128 ms (exact), frame 7
    /// without its timestamps; the chunks in the frustum rise by one per frame.
    fn frames() -> Vec<Paired> {
        (0..100u32)
            .map(|frame| {
                let delta = f64::from(frame) / 128.;
                Paired {
                    frame,
                    t: f64::from(frame) / 60.,
                    group: usize::from((40..60).contains(&frame)),
                    times: (frame != 7).then_some((1. + delta, 1.)),
                    in_frustum: 200 + frame,
                    stars: 4000 + frame % 3,
                }
            })
            .collect()
    }

    #[test]
    fn paired_replay_reports_its_scene_counters() {
        let report = paired_json(&frames());
        // The gated distributions are those of round 4.
        assert_eq!(report.get("count").and_then(Json::as_i64), Some(99));
        assert_eq!(
            report.get("frames_requested").and_then(Json::as_i64),
            Some(100)
        );
        assert_eq!(
            report.at("eclipse.frames_requested").and_then(Json::as_i64),
            Some(20)
        );
        assert_eq!(
            report.at("eclipse.max").and_then(Json::as_f64),
            Some(59. / 128.)
        );
        assert_eq!(
            report.at("eclipse.p99_all").and_then(Json::as_f64),
            Some(59. / 128.)
        );
        // 79 of the 80 unocculted frames are timed: their P99 rank (80) is the missing frame.
        assert_eq!(
            report
                .at("unocculted.frames_requested")
                .and_then(Json::as_i64),
            Some(80)
        );
        assert_eq!(report.at("unocculted.p99_all"), Some(&Json::Null));
        assert_eq!(
            report.at("active_ms.count").and_then(Json::as_i64),
            Some(99)
        );
        // The scene counters of L37 (6).
        assert_eq!(
            report.at("scene.in_frustum.mean").and_then(Json::as_f64),
            Some(249.5)
        );
        assert_eq!(
            report.at("scene.in_frustum.max").and_then(Json::as_f64),
            Some(299.)
        );
        assert_eq!(
            report.at("scene.stars_drawn.max").and_then(Json::as_f64),
            Some(4002.)
        );
        assert_eq!(
            report.at("scene.frames.unocculted").and_then(Json::as_i64),
            Some(80)
        );
        assert_eq!(
            report.at("scene.frames.eclipse").and_then(Json::as_i64),
            Some(20)
        );
    }

    #[test]
    fn paired_replay_localises_its_deltas() {
        let report = paired_json(&frames());
        let Some(Json::Array(windows)) = report.get("windows") else {
            panic!("windows")
        };
        // Windows of 30 frames: 0–29, 30–59, 60–89, 90–99.
        assert_eq!(windows.len(), 4);
        let second = &windows[1];
        assert_eq!(second.get("t").and_then(Json::as_f64), Some(0.5));
        assert_eq!(second.get("frames").and_then(Json::as_i64), Some(30));
        assert_eq!(
            second.get("eclipse_frames").and_then(Json::as_i64),
            Some(20)
        );
        assert_eq!(
            second.get("delta_max").and_then(Json::as_f64),
            Some(59. / 128.)
        );
        assert_eq!(
            second.get("delta_p50").and_then(Json::as_f64),
            Some(44. / 128.)
        );
        assert_eq!(second.get("inactive_p50").and_then(Json::as_f64), Some(1.));
        assert_eq!(
            second.get("in_frustum_mean").and_then(Json::as_f64),
            Some(244.5)
        );
        assert_eq!(
            windows[0].get("timed_frames").and_then(Json::as_i64),
            Some(29)
        );
        assert_eq!(windows[3].get("frames").and_then(Json::as_i64), Some(10));
        // The frames at or above each group's p99_all, the slowest first: one of 80 and one of
        // 20 frames; the untimed frame 7 is the unocculted group's.
        let Some(Json::Array(eclipse)) = report.at("p99_frames.eclipse") else {
            panic!("eclipse tail")
        };
        assert_eq!(eclipse.len(), 1);
        assert_eq!(eclipse[0].get("frame").and_then(Json::as_i64), Some(59));
        assert_eq!(
            eclipse[0].get("delta_ms").and_then(Json::as_f64),
            Some(59. / 128.)
        );
        assert_eq!(
            eclipse[0].get("in_frustum").and_then(Json::as_i64),
            Some(259)
        );
        let Some(Json::Array(unocculted)) = report.at("p99_frames.unocculted") else {
            panic!("unocculted tail")
        };
        assert_eq!(unocculted.len(), 1);
        assert_eq!(unocculted[0].get("frame").and_then(Json::as_i64), Some(7));
        assert_eq!(unocculted[0].get("delta_ms"), Some(&Json::Null));
        // 400 unocculted frames: rank ⌈0.99 · 400⌉ = 396, so the slowest five are the P99 tail,
        // ordered by delta and then by frame; the last of them is the P99.
        let many: Vec<_> = (0..400u32)
            .map(|frame| Paired {
                frame,
                times: Some((1. + f64::from(frame % 200) / 1000., 1.)),
                ..Default::default()
            })
            .collect();
        let report = paired_json(&many);
        let Some(Json::Array(tail)) = report.at("p99_frames.unocculted") else {
            panic!("tail")
        };
        let frames: Vec<_> = tail
            .iter()
            .filter_map(|f| f.get("frame").and_then(Json::as_i64))
            .collect();
        assert_eq!(frames, [199, 399, 198, 398, 197]);
        assert_eq!(
            report.at("unocculted.p99_all").and_then(Json::as_f64),
            tail[4].get("delta_ms").and_then(Json::as_f64)
        );
    }
}
