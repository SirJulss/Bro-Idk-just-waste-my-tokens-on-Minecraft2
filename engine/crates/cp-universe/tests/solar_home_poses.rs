//! Poses used by the standalone U14 readbacks and the sunrise preview, recorded with the moon of
//! the frozen pack.
use cp_core::{
    math::{DMat3, DQuat, DVec3},
    time::Tick,
};
use cp_universe::{SimTime, SunEventKind, SystemDef};
use std::path::Path;

#[test]
fn shipped_eclipse_and_sunrise_poses() {
    let sys = SystemDef::from_toml(
        include_str!("../../../content/frozen/e4/systems/home.toml"),
        Path::new("home.toml"),
    )
    .unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let moon = sys.find("cubeplanet:kiesel").unwrap();
    let views: [([f32; 3], [f32; 4]); 8] = include!("../../cp-render/tests/common/home_views.in");
    for (i, tick) in [0, 36000, 62388, 187524, 376698, 470000, 0, 187524]
        .into_iter()
        .enumerate()
    {
        let (body, site) = if i < 6 {
            (home, DVec3::Z * 20480.)
        } else {
            (moon, DVec3::NEG_X * 2750.)
        };
        let t = SimTime::at(Tick(tick));
        let f = sys.body_frame_at(body, t);
        let star = sys.sun_pose(t);
        let view = (
            (f.point_to_body(star.centre) - site).as_vec3().to_array(),
            (f.orientation.conjugate() * star.rotation)
                .as_quat()
                .to_array(),
        );
        assert_eq!(view, views[i]);
    }
    let mut events = Vec::new();
    sys.sun_events(
        home,
        DVec3::Z * 20480.,
        DVec3::Z,
        Tick(0),
        Tick(60 * 8000),
        &mut events,
    );
    let rise = events
        .iter()
        .find(|e| e.kind == SunEventKind::Rise)
        .unwrap()
        .tick;
    let tick = Tick(rise.0 + 780); // 13 seconds after first contact
    let time = SimTime::at(tick);
    let f = sys.body_frame_at(home, time);
    let centre = f.point_to_body(sys.sun_pose(time).centre) - DVec3::Z * 20480.;
    let right = centre.cross(DVec3::Z).normalize();
    let camera = DQuat::from_mat3(&DMat3::from_cols(right, DVec3::Z, right.cross(DVec3::Z)));
    let sunrise: ([f32; 3], [f32; 4]) = include!("../../cp-render/tests/common/sunrise.in");
    assert_eq!(tick.0, 376698);
    assert_eq!(
        (
            (camera.conjugate() * centre).as_vec3().to_array(),
            (camera.conjugate() * f.orientation.conjugate() * sys.sun_pose(time).rotation)
                .as_quat()
                .to_array()
        ),
        sunrise
    );
    let poses: [[[f32; 4]; 4]; 2] = include!("../../cp-render/tests/common/home_eclipses.in");
    let mut prev = [f64::INFINITY; 2];
    let mut seen = [false; 2];
    for t in (0..60 * 16000).step_by(2) {
        let frames = sys.frames_at(SimTime::at(Tick(t)));
        let sun = (-frames[home.index()].position).normalize();
        let delta = frames[moon.index()].position - frames[home.index()].position;
        let kind = usize::from(delta.dot(sun) < 0.);
        let impact = delta.cross(sun).length();
        if impact > prev[kind] && prev[kind] < 20480. && !seen[kind] && t >= 2 {
            let time = SimTime::at(Tick(t - 2));
            let (receiver, occ) = if kind == 0 {
                (home, moon)
            } else {
                (moon, home)
            };
            let f = sys.body_frame_at(receiver, time);
            let star = sys.sun_pose(time);
            let b = sys.body_frame_at(occ, time);
            assert_eq!(time.tick.0, [62388, 187524][kind]);
            assert_eq!(
                [
                    f.point_to_body(star.centre)
                        .as_vec3()
                        .extend(star.half_extent.x as f32)
                        .to_array(),
                    (f.orientation.conjugate() * star.rotation)
                        .as_quat()
                        .to_array(),
                    f.point_to_body(b.position)
                        .as_vec3()
                        .extend(sys.body(occ).reference_radius() as f32)
                        .to_array(),
                    (f.orientation.conjugate() * b.orientation)
                        .as_quat()
                        .to_array()
                ],
                poses[kind]
            );
            seen[kind] = true;
        }
        prev[kind] = impact;
        if seen == [true, true] {
            break;
        }
    }
    assert_eq!(seen, [true, true]);
}
