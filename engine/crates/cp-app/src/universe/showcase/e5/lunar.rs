//! Four live eyes at the same lunar eclipse. Leave numbered shot 7 at its own epoch.
use super::*;
use cp_core::face::Face;

pub(super) fn totality(
    sys: &SystemDef,
    home: BodyId,
    moon: BodyId,
    meadow: DVec3,
) -> Result<SimTime, Failure> {
    let up = sys.gravity(home).up(meadow);
    // Keep both the moon and the flight camera deep inside the shadow. The circle
    // inscribed in the projected cube gives a sufficient bound at every rotation.
    for sec in (0..super::super::LUNAR_SEARCH_S).step_by(30) {
        let time = SimTime::at(Tick(sec * 60));
        let h = sys.body_frame_at(home, time);
        let m = sys.body_frame_at(moon, time);
        if up.dot((h.point_to_body(m.position) - meadow).normalize()) <= 0.75 {
            continue;
        }
        let star = sys.sun_pose(time).centre;
        let sun = (star - m.position).normalize();
        let offset = h.position - m.position;
        if offset.dot(sun) > 0. && offset.cross(sun).length() < 6000. {
            return Ok(time);
        }
    }
    Err(Failure::new("no high total lunar eclipse over the meadow"))
}

pub(super) fn orbit(home: BodyId, moon: DVec3) -> UniverseCamera {
    let p = moon.normalize() * 42_000.;
    camera(RefFrame::Body(home), p, moon - p, DVec3::Y)
}

pub(super) fn flight(moon: BodyId, home: DVec3) -> UniverseCamera {
    // Beyond the moon but off axis: the upper limb of the foreground cube
    // leaves a strip of sky under the lower edge of the distant ring.
    let axis = home.normalize();
    let p = (axis.cross(DVec3::Y).normalize() * 0.8 - axis * 0.6) * 9500.;
    let up = (home - p).normalize();
    let mut view = camera(RefFrame::Body(moon), p, up - p.normalize(), up);
    view.fov_y = 80f64.to_radians();
    view
}

pub(super) fn pose(scene: &UniverseScene, shot: E5Shot) -> Result<RouteSample, Failure> {
    let sys = scene.system();
    let home = scene.world.home;
    let moon = sys
        .find("cubeplanet:kiesel")
        .ok_or_else(|| Failure::new("missing Pebble"))?;
    let meadow = land_opening(scene, Some(Tick(0)))
        .ok_or_else(|| Failure::new("missing start meadow"))?
        .camera
        .position;
    let time = totality(sys, home, moon, meadow)?;
    let h = sys.body_frame_at(home, time);
    let m = sys.body_frame_at(moon, time);
    let aim = h.point_to_body(m.position);
    let back = m.point_to_body(h.position);
    let view = match shot {
        E5Shot::EclipseFromSpace => orbit(home, aim),
        E5Shot::EclipseFromHome => camera(
            RefFrame::Body(home),
            meadow,
            aim - meadow,
            sys.gravity(home).up(meadow),
        ),
        E5Shot::EclipseRingFar => flight(moon, back),
        E5Shot::EclipseFromKiesel => {
            let p = scene
                .surface_eye(moon, Face::NegX, 0.5, 0.5)
                .ok_or_else(|| Failure::new("missing Pebble ground"))?;
            let up = sys.gravity(moon).up(p);
            let dir = (back - p).normalize();
            let horizon = (dir - up * up.dot(dir)).normalize();
            let mut view = camera(RefFrame::Body(moon), p, horizon + dir, up);
            view.fov_y = 72f64.to_radians();
            view
        }
        _ => unreachable!("only lunar views"),
    };
    Ok(eye(time, view))
}
