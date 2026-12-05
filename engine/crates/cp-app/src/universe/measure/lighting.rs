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
/// Pair two submissions of the same prepared scene with the same unjittered camera,
/// clock, legacy lighting inputs and item buffers. Only the 8 KiB universe table changes.
pub(super) fn replay(name: RouteName, count: u32) -> Result<Json, Failure> {
    let mut s = Session::configured(StreamMode::DETERMINISTIC, Some(false))?;
    let route = s.scene.route(name)?;
    let first = route.sample(0.);
    s.settle(&first)?;
    let mut deltas = Vec::new();
    let mut active = Vec::new();
    let mut inactive = Vec::new();
    let mut by_eclipse = [Vec::new(), Vec::new()];
    let mut requested = [0usize; 2];
    let world = s.reference_world()?;
    let mut previous_exposure = 0.;
    for i in 0..count {
        let pose = route.sample((f64::from(i) / 60.).min(route.duration_s()));
        let r = s.frame(pose.clone())?;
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
        requested[group] += 1;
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
        if let (Some(a), Some(b)) = (a, b) {
            active.push(a);
            inactive.push(b);
            deltas.push(a - b);
            by_eclipse[group].push(a - b);
        }
    }
    let distribution = |values: &[f64], frames: usize| {
        summary(values).with("frames_requested", frames).with(
            "p99_all",
            crate::bench::schema2::p99_counting_missing_as_slowest(values, frames),
        )
    };
    Ok(distribution(&deltas, count as usize)
        .with("eclipse", distribution(&by_eclipse[1], requested[1]))
        .with("unocculted", distribution(&by_eclipse[0], requested[0]))
        .with("active_ms",summary(&active)).with("inactive_ms",summary(&inactive))
        .with("method","paired deterministic geometry replay, TAA off; same route camera, clock, draws and scene lighting; alternating submission order, active lighting plus eclipse_tiles minus inactive lighting"))
}
