//! Fixed showcase cameras and deterministic 60 Hz route histories.
use super::{Session, failure};
use crate::{
    Failure, image,
    universe::{Route, RouteName, RouteSample, options::ShotSource},
    write_file,
};
use cp_stream::StreamMode;
use std::path::Path;

/// Renders a 1080p sRGB PNG, including 32 settled TAA frames for a fixed pose.
pub fn run(source: &ShotSource, path: &Path) -> Result<(), Failure> {
    let mut session = Session::open(StreamMode::DETERMINISTIC)?;
    match *source {
        ShotSource::Camera(index) => {
            let sample = session
                .scene
                .showcase(index)
                .ok_or_else(|| failure(format!("cannot resolve showcase camera {index}")))?;
            let motion = match index {
                24..=25 => Some(RouteName::Night),
                26..=27 => Some(RouteName::Telescope),
                28..=29 => Some(RouteName::Zoom),
                30..=31 => Some(RouteName::Transfer),
                _ => None,
            };
            if let Some(name) = motion {
                let route = session.scene.route(name)?;
                // Invert the route's monotone game clock, including the transfer's warp.
                // The authored pose supplies the exact final sample of each pair.
                let mut lo = 0.0;
                let mut hi = route.duration_s();
                for _ in 0..56 {
                    let mid = (lo + hi) * 0.5;
                    if route.sample(mid).time.seconds() < sample.time.seconds() {
                        lo = mid
                    } else {
                        hi = mid
                    }
                }
                replay(
                    &mut session,
                    &route,
                    if sample.time == route.sample(0.).time {
                        0.
                    } else {
                        hi
                    },
                    sample,
                )?;
            } else {
                if let Some(exposure) = crate::universe::showcase::fixed_exposure(index) {
                    match crate::universe::showcase::solar_filter(index) {
                        Some(tint) => session.scene.set_solar_filter(exposure, tint),
                        None => session.scene.set_fixed_exposure(exposure),
                    }
                }
                session.settle(&sample)?;
                session.warm(&sample, 32)?;
            }
        }
        ShotSource::Route { route, time_s } => {
            let route = session.scene.route(route)?;
            if !(0.0..=route.duration_s()).contains(&time_s) {
                return Err(failure("shot time outside route"));
            }
            replay(&mut session, &route, time_s, route.sample(time_s))?;
        }
    }
    let im = session.image()?;
    write_file(
        path,
        &image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb).map_err(failure)?,
    )
}
fn replay(
    session: &mut Session,
    route: &Route,
    time_s: f64,
    final_sample: RouteSample,
) -> Result<(), Failure> {
    use crate::shot::replay::{renders_step, route_steps};
    let (_, steps) = route_steps(time_s);
    // Keep an authored surface feature in the same eyepiece throughout its history.
    let tracked = if let crate::universe::ViewMode::Telescope(t) = &final_sample.view {
        (t.body_point != cp_core::math::DVec3::ZERO).then_some((
            t.target,
            t.body_point,
            t.eyepiece_fov_deg,
        ))
    } else {
        None
    };
    for k in 0..=steps {
        let mut sample = if k == steps {
            final_sample.clone()
        } else {
            route.sample(time_s - f64::from(steps - k) / 60.)
        };
        if let (Some((target, point, fov)), crate::universe::ViewMode::Telescope(t)) =
            (tracked, &mut sample.view)
            && t.target == target
            && t.eyepiece_fov_deg == fov
        {
            t.body_point = point;
        }
        let streamed = session.scene.stream_step(
            &mut session.renderer,
            &session.gpu,
            super::SIZE,
            &sample,
            k == 0 || k == steps,
        )?;
        if renders_step(k, steps) {
            session.scene.frame_after_stream(
                &mut session.renderer,
                &session.gpu,
                session.target.view(),
                super::SIZE,
                &crate::universe::FrameControls {
                    dt_s: 1. / 30.,
                    warp: 0,
                    fly: Default::default(),
                    route_sample: Some(sample),
                },
                Some(streamed),
            )?;
            session.wait()?;
        } else {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
        }
    }
    Ok(())
}
