//! Deterministic image probes, emitted as JSON to the caller's writer.
use super::{SIZE, Session, bench, failure, photometry, silhouette};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, options::ProbeName},
};
use cp_core::math::DVec3;
use cp_render::headless::RgbaImage;
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::collections::VecDeque;

pub(super) fn measure(name: ProbeName) -> Result<Json, Failure> {
    with_settings(name, None)
}
pub(super) fn with_settings(
    name: ProbeName,
    settings: Option<super::Settings>,
) -> Result<Json, Failure> {
    let data = match name {
        ProbeName::Holes => {
            return holes(|route| {
                let report = bench::with_settings(route, true, None, settings)?;
                report
                    .get("checks")
                    .cloned()
                    .ok_or_else(|| failure("missing holes readback"))
            });
        }
        ProbeName::Switch => {
            let mut rows = Vec::new();
            for name in [RouteName::Kiesel, RouteName::Thalassa] {
                rows.push(switch(name, settings)?);
            }
            Json::object().with("routes", rows)
        }
        // Every pass opens its own session, so that none depends on the passes before it.
        ProbeName::Handover => photometry::handover(settings)?,
        other => {
            // The on/off direct-sun exposures must sample the same rays.
            let mut s = Session::open_render(
                StreamMode::DETERMINISTIC,
                (other == ProbeName::Phases).then_some(false),
                false,
                settings,
            )?;
            match other {
                ProbeName::Positions => silhouette::positions(&mut s)?,
                ProbeName::Phases => silhouette::phases(&mut s)?,
                ProbeName::Eclipse => photometry::eclipse(&mut s)?,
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
fn image_step(previous: &RgbaImage, image: &RgbaImage) -> f64 {
    image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(previous.pixels.as_chunks::<4>().0)
        .map(|(a, b)| {
            u64::from(
                a[0].abs_diff(b[0])
                    .max(a[1].abs_diff(b[1]))
                    .max(a[2].abs_diff(b[2])),
            )
        })
        .sum::<u64>() as f64
        / f64::from(SIZE.0 * SIZE.1)
}

fn held_scene_pair(
    name: RouteName,
    event: u32,
    held: cp_universe::Scene,
    switched: &[RgbaImage; 3],
    settings: Option<super::Settings>,
) -> Result<(Json, bool), Failure> {
    let mut control = Session::open_render(StreamMode::DETERMINISTIC, None, false, settings)?;
    let route = control.scene.route(name)?;
    let first = route.sample(0.);
    control.settle(&first)?;
    control.warm(&first, 32)?;
    let mut comparison = Vec::new();
    let mut previous = None;
    let mut identical = true;
    for i in 0..=event + 1 {
        if i == event {
            control.scene.held_scene = Some(held);
        }
        let frame = control.frame(route.sample(f64::from(i) / 60.))?;
        if i + 1 < event {
            continue;
        }
        let image = control.image()?;
        let actual = &switched[(i + 1 - event) as usize];
        let changed = actual
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(image.pixels.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        identical &= changed == 0 && frame.scene == held;
        let changed_since_previous = previous.as_ref().map(|p: &RgbaImage| {
            p.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(image.pixels.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        });
        comparison.push(
            Json::object()
                .with("frame", i)
                .with("held_scene", format!("{:?}", frame.scene))
                .with("different_pixels", changed)
                .with("held_changed_pixels", changed_since_previous)
                .with(
                    "switched_image_step",
                    (i >= event).then(|| image_step(&switched[(i - event) as usize], actual)),
                )
                .with(
                    "held_image_step",
                    previous.as_ref().map(|p| image_step(p, &image)),
                ),
        );
        previous = Some(image);
    }
    Ok((Json::from(comparison), identical))
}

fn switch(name: RouteName, settings: Option<super::Settings>) -> Result<Json, Failure> {
    let mut s = Session::open_render(StreamMode::DETERMINISTIC, None, false, settings)?;
    let route = s.scene.route(name)?;
    let first = route.sample(0.0);
    s.settle(&first)?;
    s.warm(&first, 32)?;
    let mut previous = s.image()?;
    let mut before = None;
    let mut history = VecDeque::with_capacity(11);
    let mut events = Vec::new();
    let mut controls = Vec::new();
    let mut max_motion = 0.0_f64;
    let mut bodies = 0u64;
    let mut last_frames = s.scene.system().frames_at(first.time);
    let count = (route.duration_s() * 60.0).ceil() as u32 + 1;
    for i in 0..count {
        let t = f64::from(i) / 60.0;
        let sample = route.sample(t);
        let r = s.frame(sample.clone())?;
        let image = s.image()?;
        let change = image_step(&previous, &image);
        if let Some((_, event, _, images)) = controls.last_mut()
            && *event + 1 == i
        {
            let images: &mut [RgbaImage; 3] = images;
            images[2] = image.clone();
        }
        let ids = (r.frame, r.environment, r.scene);
        if let Some(old) = before.replace(ids)
            && old != ids
        {
            let mut window: Vec<f64> = history.iter().copied().collect();
            window.sort_by(f64::total_cmp);
            let median = (window.len() == 10).then(|| (window[4] + window[5]) * 0.5);
            let raw = median.map(|m| change <= 2.0 * m);
            // Replay every pure scene switch, even when its raw step now passes.
            if old.0 == ids.0 && old.1 == ids.1 && i + 1 < count {
                controls.push((
                    events.len(),
                    i,
                    old.2,
                    [previous.clone(), image.clone(), image.clone()],
                ));
            }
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
                    .with("raw_image_pass", raw),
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
    drop(s);
    for (index, event, held, images) in controls {
        let (pair, same) = held_scene_pair(name, event, held, &images, settings)?;
        let row = std::mem::replace(&mut events[index], Json::Null);
        events[index] = row.with("held_fixed", pair).with("held_identical", same);
    }
    for row in &mut events {
        let raw = row.get("raw_image_pass").and_then(Json::as_bool);
        let held = row.get("held_identical").and_then(Json::as_bool) == Some(true);
        *row =
            std::mem::replace(row, Json::Null).with("image_pass", raw.map(|passed| passed || held));
    }
    Ok(Json::object()
        .with("route", format!("{name:?}"))
        .with("frames", count)
        .with("events", events)
        .with("non_subject_samples", bodies)
        .with("non_subject_max_px", max_motion))
}
