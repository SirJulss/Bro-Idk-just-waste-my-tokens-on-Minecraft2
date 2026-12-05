//! Deterministic image probes, emitted as JSON to the caller's writer.
use super::{SIZE, Session, bench, failure, photometry, silhouette};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, options::ProbeName},
};
use cp_core::math::DVec3;
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::collections::VecDeque;

pub(super) fn measure(name: ProbeName) -> Result<Json, Failure> {
    let data = match name {
        ProbeName::Holes => {
            return holes(|route| {
                let report = bench::measure(route, true, None)?;
                report
                    .get("checks")
                    .cloned()
                    .ok_or_else(|| failure("missing holes readback"))
            });
        }
        ProbeName::Switch => {
            let mut rows = Vec::new();
            for name in [RouteName::Kiesel, RouteName::Thalassa] {
                rows.push(switch(name)?);
            }
            Json::object().with("routes", rows)
        }
        other => {
            // The on/off direct-sun exposures must sample the same rays.
            let mut s = Session::configured(
                StreamMode::DETERMINISTIC,
                (other == ProbeName::Phases).then_some(false),
            )?;
            match other {
                ProbeName::Positions => silhouette::positions(&mut s)?,
                ProbeName::Phases => silhouette::phases(&mut s)?,
                ProbeName::Eclipse => photometry::eclipse(&mut s)?,
                ProbeName::Handover => photometry::handover(&mut s)?,
                ProbeName::Shimmer => photometry::shimmer(&mut s)?,
                _ => unreachable!("route probes handled above"),
            }
        }
    };
    Ok(report(name, data))
}
fn report(name: ProbeName, data: Json) -> Json {
    Json::object()
        .with("schema", super::REPORT_SCHEMA)
        .with("probe", format!("{name:?}").to_lowercase())
        .with("data", data)
}
/// The acceptance already has the exact same frozen route readbacks as the CLI probe.
pub(super) fn holes(
    mut checks: impl FnMut(RouteName) -> Result<Json, Failure>,
) -> Result<Json, Failure> {
    let mut rows = Vec::new();
    for route in [RouteName::Kiesel, RouteName::Thalassa] {
        rows.push(
            Json::object()
                .with("route", format!("{route:?}"))
                .with("checks", checks(route)?),
        );
    }
    Ok(report(
        ProbeName::Holes,
        Json::object().with("routes", rows),
    ))
}
fn switch(name: RouteName) -> Result<Json, Failure> {
    let mut s = Session::open(StreamMode::DETERMINISTIC)?;
    let route = s.scene.route(name)?;
    let first = route.sample(0.0);
    s.settle(&first)?;
    s.warm(&first, 32)?;
    let mut previous = s.image()?;
    let mut before = None;
    let mut history = VecDeque::with_capacity(11);
    let mut events = Vec::new();
    let mut max_motion = 0.0_f64;
    let mut bodies = 0u64;
    let mut last_frames = s.scene.system().frames_at(first.time);
    let count = (route.duration_s() * 60.0).ceil() as u32 + 1;
    for i in 0..count {
        let t = f64::from(i) / 60.0;
        let sample = route.sample(t);
        let r = s.frame(sample.clone())?;
        let image = s.image()?;
        let change = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(previous.pixels.as_chunks::<4>().0)
            .map(|(a, b)| {
                a[0].abs_diff(b[0])
                    .max(a[1].abs_diff(b[1]))
                    .max(a[2].abs_diff(b[2])) as u64
            })
            .sum::<u64>() as f64
            / f64::from(SIZE.0 * SIZE.1);
        let ids = (r.frame, r.environment, r.scene);
        if before.replace(ids).is_some_and(|old| old != ids) {
            let mut window: Vec<f64> = history.iter().copied().collect();
            window.sort_by(f64::total_cmp);
            let median = (window.len() == 10).then(|| (window[4] + window[5]) * 0.5);
            events.push(
                Json::object()
                    .with("t", t)
                    .with("F", format!("{:?}", r.frame))
                    .with("N", r.environment.map(|b| b.0))
                    .with("scene", format!("{:?}", r.scene))
                    .with("taa_cut", r.render.taa_cut)
                    .with("instant_switches", r.stream.instant_switches)
                    .with("image_step", change)
                    .with("preceding_median", median)
                    .with("image_pass", median.map(|m| change <= 2.0 * m)),
            );
        }
        let sys = s.scene.system();
        let frames = sys.frames_at(sample.time);
        let c = sample.camera.in_frame(r.frame, sys, &frames);
        let focal = 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan();
        let project = |p: DVec3| {
            let v = c.orientation.conjugate() * (p - c.position);
            (v.z < 0.0).then(|| v.truncate() * (-focal / v.z))
        };
        for id in sys
            .ids()
            .filter(|id| sys.body(*id).cube().is_some() && r.frame != RefFrame::Body(*id))
        {
            let pos = sys
                .ref_frame(r.frame, &frames)
                .point_to_body(frames[id.index()].position);
            if 2.0 * sys.body(id).reference_radius() * focal / pos.distance(c.position) < 16.0 {
                continue;
            }
            let last = sys
                .ref_frame(r.frame, &last_frames)
                .point_to_body(last_frames[id.index()].position);
            if let (Some(a), Some(b)) = (project(last), project(pos))
                && b.x.abs() < f64::from(SIZE.0) / 2.0
                && b.y.abs() < f64::from(SIZE.1) / 2.0
            {
                max_motion = max_motion.max(a.distance(b));
                bodies += 1;
            }
        }
        last_frames = frames;
        history.push_back(change);
        if history.len() > 10 {
            history.pop_front();
        }
        previous = image;
    }
    if before.is_none() {
        return Err(failure("empty switch replay"));
    }
    Ok(Json::object()
        .with("route", format!("{name:?}"))
        .with("frames", count)
        .with("events", events)
        .with("non_subject_samples", bodies)
        .with("non_subject_max_px", max_motion))
}
