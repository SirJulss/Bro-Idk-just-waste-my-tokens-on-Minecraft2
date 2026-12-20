//! U20's key comparison on the CPU: the `telescope` route's poses through the real streamer.
//!
//! The whole route at the bias 1.5 that E5's GPU time gives the eye on the ground reproduces the
//! measured share exactly: 1,575 of 1,904 keys, 0.8272058823529411. At bias 1.0 the eye settles
//! from the roots, holds nothing by hysteresis alone and gets its cut back without help.
use super::super::super::{
    TelescopeDesc,
    camera::look,
    frame::{detail_target, eye_aside},
    worlds,
};
use super::*;
use crate::universe::Target;
use cp_core::math::DVec3;
use std::collections::BTreeSet;

type Key = (u8, [i32; 3]);

struct Route {
    epoch: Tick,
    ground: DVec3,
    moon: BodyId,
    planet: BodyId,
}

impl Route {
    /// The epoch rule and the ground point of `route.rs` for `RouteName::Telescope`.
    fn new(h: &Harness, engine: &Engine) -> Self {
        let s = &h.sys;
        let (src, _) = generators::render(s, h.home, engine).unwrap();
        let cube = s.body(h.home).cube().unwrap();
        let (face, a, b) = src.start_point();
        let ground = worlds::surface_point(cube, &src, face, a, b, 1.7);
        let moon = s.find("cubeplanet:kiesel").unwrap();
        let planet = s.find("cubeplanet:thalassa").unwrap();
        let epoch = (0..172_800_u64)
            .step_by(10)
            .map(|sec| Tick(sec * 60))
            .find(|&tick| {
                let f = s.frames_at(SimTime::at(tick));
                let home = f[h.home.index()];
                let eye = home.point_to_parent(ground);
                let up = home.direction_to_parent(s.gravity(h.home).up(ground));
                let elev = |id: BodyId| up.dot((f[id.index()].position - eye).normalize());
                elev(moon) >= 0.3421 && elev(planet) >= 0.259
            })
            .unwrap();
        Self {
            epoch,
            ground,
            moon,
            planet,
        }
    }

    /// Frame `i` of the route in E5, with the Primary set aside (`aside`) or without.
    fn step(&self, h: &mut Harness, i: u32, aside: bool, bias: f64) -> Step {
        let t = f64::from(i) / 60.;
        let time = instant(self.epoch, t);
        let f = h.sys.frames_at(time);
        let home = f[h.home.index()];
        let up = h.sys.gravity(h.home).up(self.ground);
        let eye = route::camera(
            RefFrame::Body(h.home),
            self.ground,
            home.point_to_body(f[self.moon.index()].position) - self.ground,
            up,
        );
        let (mut mode, mut display) = (ViewMode::Eye, eye);
        if (5.0..70.0).contains(&t) {
            let (target, fov) = match t {
                t if t < 20. => (self.moon, 3.5),
                t if t < 35. => (self.moon, 2.),
                t if t < 50. => (self.moon, 0.25),
                _ => (self.planet, 1.),
            };
            let body = f[target.index()];
            let desc = TelescopeDesc {
                target: Some(Target::Body(target)),
                eyepiece_fov_deg: fov,
                body_point: if fov == 0.25 {
                    TelescopeDesc::terminator(
                        body,
                        home.point_to_parent(self.ground),
                        f[h.sys.root().index()].position,
                        h.sys.body(target).reference_radius(),
                    )
                } else {
                    DVec3::ZERO
                },
                ..Default::default()
            };
            display = eye.in_frame(RefFrame::System, &h.sys, &f);
            display.fov_y = fov.to_radians();
            display.orientation = look(
                desc.point_direction(body, display.position),
                home.direction_to_parent(up),
            );
            mode = ViewMode::Telescope(desc);
        }
        h.streamer
            .set_primary_aside(aside && eye_aside(false, &mode));
        h.streamer.set_eyepiece_detail(detail_target(true, &mode));
        h.step_bias(time, eye, display, &mode, true, bias)
    }
}

/// The resident keys of one grid, as U20 reads them.
fn keys(h: &Harness, id: BodyId) -> BTreeSet<Key> {
    h.streamer
        .drawn(GridId::Body(id))
        .into_iter()
        .filter(|c| c.resident)
        .map(|c| (c.key.level, c.key.pos.to_array()))
        .collect()
}

fn share(before: &BTreeSet<Key>, now: &BTreeSet<Key>) -> f64 {
    before.intersection(now).count() as f64 / before.len() as f64
}

/// The route's frames that decide, without its long rests: the eye, the 2° and the 0.25°
/// eyepiece, whose demand raises the pressure levers, the 1° eyepiece and the closing.
/// Returns the share kept one second after it and the cut of every grid just before it.
fn run(engine: &Engine, aside: bool) -> (f64, Vec<BTreeSet<Key>>) {
    let config = StreamConfig {
        disk: None,
        ..stream_config(StreamMode::DETERMINISTIC)
    };
    let mut h = Harness::new(engine, config);
    let route = Route::new(&h, engine);
    while !h.streamer.is_settled() {
        route.step(&mut h, 0, aside, 1.);
        assert!(h.frame < 4000, "the harness did not settle");
    }
    let play = |h: &mut Harness, frames: std::ops::RangeInclusive<u32>| {
        for i in frames {
            let report = route.step(h, i, aside, 1.5).report;
            assert!(report.resident <= 5500 && report.in_frustum <= 1400, "{i}");
        }
    };
    play(&mut h, 200..=299);
    let before = keys(&h, h.home);
    play(&mut h, 1200..=1320);
    play(&mut h, 2100..=2220);
    let pressed = share(&before, &keys(&h, h.home));
    assert!(pressed < 0.9, "the eyepieces took no keys: {pressed}");
    play(&mut h, 3000..=3120);
    let open = h.grids.iter().map(|g| keys(&h, g.0)).collect();
    play(&mut h, 4200..=4260);
    let now = keys(&h, h.home);
    h.streamer.check_walk().unwrap();
    if aside {
        // The eye rests past the time the old thresholds are remembered: nothing moves.
        for _ in 0..1300 {
            route.step(&mut h, 4260, aside, 1.5);
        }
        assert!(now == keys(&h, h.home), "the cut did not stay");
    }
    assert_eq!(h.streamer.stats().invariant_failures, 0);
    (share(&before, &now), open)
}

#[test]
fn u20_the_eye_gets_its_cut_back_after_the_telescope() {
    let engine = Engine::new().unwrap();
    let (lost, ordinary) = run(&engine, false);
    let (kept, open) = run(&engine, true);
    writeln!(
        std::io::stdout().lock(),
        "U20 on the CPU: kept {lost:.4} without and {kept:.4} with the Primary set aside"
    )
    .unwrap();
    assert!(lost < 0.9, "the control no longer loses its keys: {lost}");
    assert!(kept >= 0.9, "{kept}");
    assert!(open == ordinary, "the telescope's own cut changed");
}
