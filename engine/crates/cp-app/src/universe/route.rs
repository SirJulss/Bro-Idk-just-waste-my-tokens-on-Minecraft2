//! Authored shots and paths evaluated from camera time; no wall clock or streaming state.
mod e5;
#[cfg(test)]
mod tests;

use super::{
    MapState, Target, TelescopeDesc, UniverseCamera, ViewMode, Worlds, camera::look,
    clock::instant, options::RouteName, transfer::Transfer,
};
use crate::Failure;
use cp_core::{
    ids::BodyId,
    math::{DQuat, DVec3},
    time::Tick,
};
use cp_universe::{RefFrame, Rotation, SimTime, SystemDef};
use std::sync::Arc;
#[derive(Clone, Debug, PartialEq)]
pub struct RouteSample {
    pub time: SimTime,
    pub camera: UniverseCamera,
    pub view: ViewMode,
    pub observer: Option<UniverseCamera>,
}
pub(super) fn camera(frame: RefFrame, pos: DVec3, dir: DVec3, up: DVec3) -> UniverseCamera {
    UniverseCamera {
        frame,
        position: pos,
        orientation: look(dir, up),
        velocity: DVec3::ZERO,
        fov_y: std::f64::consts::FRAC_PI_3,
    }
}
#[cfg(test)]
pub(super) fn forest_test_epoch(
    sys: &SystemDef,
    home: BodyId,
    start: DVec3,
    source: &crate::scene::generators::CubeSource,
    snapshot: &cp_voxel::VoxelSnapshot,
) -> Tick {
    forest_test_stand(sys, home, start, source, snapshot).0
}

/// Reuse the route's actual ground camera for the CPU-only meadow checks.
#[cfg(test)]
pub(super) fn forest_test_stand(
    sys: &SystemDef,
    home: BodyId,
    start: DVec3,
    source: &crate::scene::generators::CubeSource,
    snapshot: &cp_voxel::VoxelSnapshot,
) -> (Tick, DVec3) {
    let (tick, path) = e5::Forest::build(sys, home, start, source, snapshot).unwrap();
    (tick, path.camera(home, 30.).position)
}

#[derive(Clone, Copy)]
struct Descent {
    body: BodyId,
    over_sea: DVec3,
    above_coast: DVec3,
    ground: DVec3,
    pass: f64,
    descent: f64,
}
#[derive(Clone)]
pub struct Route {
    pub(super) name: RouteName,
    pub(super) sys: Arc<SystemDef>,
    pub(super) home: BodyId,
    pub(super) moon: BodyId,
    pub(super) planet: BodyId,
    pub(super) ground: DVec3,
    pub(super) landing: DVec3,
    flight: Option<super::flight::Flight>,
    descent: Option<Descent>,
    pub(super) epoch: Tick,
    pub(super) transfer: Option<Transfer>,
    forest: Option<e5::Forest>,
    orbit: Option<e5::Orbit>,
}
/// Where the routes land on Kiesel, in chart coordinates of its face -X: the middle of the face
/// while that face looks at Heimat (the frozen pack), else a level spot near the corner that
/// does, over which Heimat stands about 35° high.
pub(super) fn landing_spot(sys: &SystemDef, moon: BodyId) -> (f64, f64) {
    match sys.body(moon).rotation {
        Rotation::SynchronousToward(_) => (760.5, 1_280.5),
        _ => (0.5, 0.5),
    }
}
impl Route {
    pub(super) fn build(w: &Worlds, name: RouteName) -> Result<Self, Failure> {
        let s = &w.sys;
        let h = w.home;
        let home = w.world(h).expect("home terrain");
        let (face, a, b) = home.source.start_point();
        let ground = home.surface(face, a, b, 1.7);
        let moon = s
            .find("cubeplanet:kiesel")
            .ok_or_else(|| Failure::new("route requires Pebble"))?;
        let planet = s
            .find("cubeplanet:thalassa")
            .ok_or_else(|| Failure::new("route requires Thalassa"))?;
        let m = w.world(moon).expect("moon terrain");
        let (a, b) = landing_spot(s, moon);
        let landing = m.surface(cp_core::face::Face::NegX, a, b, 1.7);

        let mut r = Self {
            name,
            sys: s.clone(),
            home: h,
            moon,
            planet,
            ground,
            flight: None,
            descent: None,
            landing,
            epoch: Tick::ZERO,
            transfer: None,
            forest: None,
            orbit: None,
        };
        match name {
            RouteName::Night | RouteName::Telescope | RouteName::Eclipse => {
                let mut found = false;
                for sec in (0..172800u64).step_by(if name == RouteName::Eclipse { 2 } else { 10 }) {
                    let tick = Tick(sec * 60);
                    let f = s.frames_at(SimTime::at(tick));
                    let frame = f[h.index()];
                    let eye = frame.point_to_parent(ground);
                    let up = frame.direction_to_parent(s.gravity(h).up(ground));
                    let elev = |id: BodyId| up.dot((f[id.index()].position - eye).normalize());
                    let matches = match name {
                        // §8.3: the sun below -20° and Kiesel down. Planets may be up.
                        RouteName::Night => elev(s.root()) < -0.3421 && elev(moon) < 0.0,
                        RouteName::Telescope => elev(moon) >= 0.3421 && elev(planet) >= 0.259,
                        _ => {
                            let sub = frame.point_to_body(f[moon.index()].position).normalize();
                            let site = sub * (home.cube.half_edge() / sub.abs().max_element());
                            s.sun_visibility(&f, frame.point_to_parent(site), Some(h)) < 0.05
                        }
                    };
                    if matches {
                        r.epoch = tick;
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Err(Failure::new(format!("no visibility window for {name:?}")));
                }
            }
            RouteName::Thalassa => {
                let dist = |t: f64| {
                    s.body_frame(planet, t)
                        .position
                        .distance_squared(s.body_frame(h, t).position)
                };
                let mut last = dist(0.0);
                for t in (60..500000).step_by(60) {
                    let next = dist(f64::from(t));
                    if t >= 120 && next > last && last < dist(f64::from(t - 120)) {
                        let best = (t - 120..=t)
                            .min_by(|a, b| dist(f64::from(*a)).total_cmp(&dist(f64::from(*b))))
                            .expect("nonempty interval");
                        r.epoch = Tick(best as u64 * 60);
                        break;
                    }
                    last = next
                }
            }
            RouteName::Transfer => {
                r.transfer = Some(Transfer::find(s, h, moon, landing + DVec3::NEG_X * 48.3)?)
            }
            RouteName::Forest => {
                let (epoch, forest) =
                    e5::Forest::build(s, h, ground, &home.source, &home.snapshot)?;
                r.epoch = epoch;
                r.forest = Some(forest);
            }
            RouteName::Orbit => r.orbit = Some(e5::Orbit::build(s, h)),
            _ => (),
        }
        if matches!(name, RouteName::Kiesel | RouteName::Thalassa) {
            let start;
            let leg = if name == RouteName::Kiesel {
                start = ground;
                Descent {
                    body: moon,
                    over_sea: landing + DVec3::NEG_X * 48.3,
                    above_coast: landing + DVec3::NEG_X * 48.3,
                    ground: landing,
                    pass: 0.0,
                    descent: 26.0,
                }
            } else {
                let f = s.frames_at(SimTime::at(r.epoch));
                start = f[h.index()]
                    .point_to_body(f[planet.index()].position)
                    .normalize()
                    * 60000.0;
                let at = s.frames_at(instant(r.epoch, 50.0));
                let facing = at[planet.index()].point_to_body(at[h.index()].position);
                let face = cp_core::face::Face::from_dominant_axis(facing);
                let p = w.world(planet).expect("planet terrain");
                let half = p.cube.half_edge();
                let mut coast = None;
                // Visit the near face from its central meridian outwards. Find consecutive
                // sea columns long enough to film a low approach without crossing a headland.
                for row in 0..31 {
                    let y =
                        (if row % 2 == 0 { 1.0 } else { -1.0 }) * f64::from((row + 1) / 2) * half
                            / 16.0
                            + 0.5;
                    let mut sea = None;
                    let mut x = -half + 8.5;
                    while x < half - 8.0 {
                        if p.source.surface_height(face, x, y) < p.cube.sea_level {
                            sea.get_or_insert(x);
                        } else if let Some(first) = sea.take()
                            && x - first >= 400.0
                        {
                            coast = Some((x, y, (x - first).min(5500.0) - 8.0));
                            break;
                        }
                        x += 8.0;
                    }
                    if coast.is_some() {
                        break;
                    }
                }
                let (x, y, run) =
                    coast.ok_or_else(|| Failure::new("no coast on Thalassa's near face"))?;
                Descent {
                    body: planet,
                    over_sea: p.surface(face, x - run, y, 200.0),
                    above_coast: p.surface(face, x, y, 200.0),
                    ground: p.surface(face, x, y, 1.7),
                    pass: 55.0,
                    descent: 21.0,
                }
            };
            let (id, end) = (leg.body, leg.over_sea);
            r.descent = Some(leg);
            r.flight = Some(super::flight::Flight::build(
                w,
                r.epoch,
                (h, start),
                (id, end),
            )?);
        }
        Ok(r)
    }
    pub fn duration_s(&self) -> f64 {
        match self.name {
            RouteName::Kiesel | RouteName::Thalassa => {
                let leg = self.descent.expect("landing leg");
                self.flight.as_ref().expect("flight").duration()
                    + leg.pass
                    + leg.descent
                    + if self.name == RouteName::Kiesel {
                        25.0
                    } else {
                        15.0
                    }
            }
            RouteName::Transfer => self.transfer.as_ref().expect("transfer").duration(),
            RouteName::Telescope => 75.0,
            RouteName::Zoom => 65.0,
            RouteName::Night => 60.0,
            RouteName::Eclipse => 40.0,
            RouteName::Observer => 30.0,
            RouteName::Forest | RouteName::Orbit => 40.0,
        }
    }
    pub fn sample(&self, t_s: f64) -> RouteSample {
        let t = t_s.clamp(0.0, self.duration_s());
        let mut time = instant(
            self.epoch,
            match self.name {
                RouteName::Night if t > 30.0 => 30.0 + (t - 30.0) * 100.0,
                RouteName::Eclipse => t * 10.0,
                _ => t,
            },
        );
        if let Some(a) = &self.transfer {
            time = a.time(t)
        }
        // The extra profiles are authored entirely in Heimat's body frame.
        // Sampling one needs neither a live stream nor a fresh ephemeris.
        if let Some(eye) = self
            .forest
            .as_ref()
            .map(|path| path.camera(self.home, t))
            .or_else(|| {
                self.orbit
                    .as_ref()
                    .map(|path| path.camera(&self.sys, self.home, t))
            })
        {
            return RouteSample {
                time,
                camera: eye,
                view: ViewMode::Eye,
                observer: None,
            };
        }
        let f = self.sys.frames_at(time);
        let home = f[self.home.index()];
        let moon = f[self.moon.index()];
        let local = RefFrame::Body(self.home);
        let up = self.sys.gravity(self.home).up(self.ground);
        let mut eye = camera(
            local,
            self.ground,
            home.point_to_body(moon.position) - self.ground,
            up,
        );
        let mut view = ViewMode::Eye;
        let mut observer = None;
        match self.name {
            RouteName::Observer => {
                observer = Some(camera(
                    RefFrame::Body(self.moon),
                    self.landing,
                    moon.point_to_body(home.position) - self.landing,
                    DVec3::NEG_X,
                ))
            }
            RouteName::Telescope if (5.0..70.0).contains(&t) => {
                let (target, fov) = if t < 20.0 {
                    (self.moon, 3.5)
                } else if t < 35.0 {
                    (self.moon, 2.0)
                } else if t < 50.0 {
                    (self.moon, 0.25)
                } else {
                    (self.planet, 1.0)
                };
                view = ViewMode::Telescope(TelescopeDesc {
                    target: Some(Target::Body(target)),
                    eyepiece_fov_deg: fov,
                    body_point: if (35.0..50.0).contains(&t) {
                        TelescopeDesc::terminator(
                            moon,
                            home.point_to_parent(self.ground),
                            f[self.sys.root().index()].position,
                            self.sys.body(self.moon).reference_radius(),
                        )
                    } else {
                        DVec3::ZERO
                    },
                    ..Default::default()
                })
            }
            RouteName::Zoom => {
                let mut map = MapState::open(eye);
                let u = if t < 30.0 {
                    t / 30.0
                } else if t < 35.0 {
                    1.0
                } else {
                    (65.0 - t) / 30.0
                };
                map.distance_m = 2.0 * cp_core::det::exp(cp_core::det::ln(1e21) * u);
                view = ViewMode::Map(map)
            }
            RouteName::Transfer => {
                eye = self
                    .transfer
                    .as_ref()
                    .expect("transfer")
                    .camera(&self.sys, t)
            }
            RouteName::Night => {
                let start = look(up * 0.85 + DVec3::X, up);
                let focal_px = 540. / (0.5 * eye.fov_y).tan();
                eye.orientation = start * DQuat::from_rotation_y(-0.3 * 60.0 * t / focal_px);
            }
            RouteName::Eclipse => {
                let sub = home.point_to_body(moon.position).normalize();
                let loc =
                    sub * (self.sys.body(self.home).reference_radius() / sub.abs().max_element());
                let q = ((t - 10.0) / 15.0).clamp(0.0, 1.0);
                let descent = q * q * (3.0 - 2.0 * q);
                eye.position = loc + sub * (60000.0 * (1.0 - descent) + 1.7);
                eye.orientation = if t < 17.5 || t > 33.0 {
                    look(-sub, DVec3::Y)
                } else {
                    look(
                        home.point_to_body(f[self.sys.root().index()].position) - eye.position,
                        sub,
                    )
                };
            }
            RouteName::Kiesel | RouteName::Thalassa => {
                let flight = self.flight.as_ref().expect("authored flight");
                eye = flight.camera(&f, t - 5.0);
                let arrival = t - 5.0 - flight.duration();
                if arrival > 0.0 {
                    let leg = self.descent.expect("landing leg");
                    let (p, q, dt, span) = if arrival < leg.pass {
                        (leg.over_sea, leg.above_coast, arrival, leg.pass)
                    } else {
                        (leg.above_coast, leg.ground, arrival - leg.pass, leg.descent)
                    };
                    let u = (dt / span).clamp(0.0, 1.0);
                    let pos = p.lerp(q, u * u * u * (10.0 + u * (6.0 * u - 15.0)));
                    let mut local = eye.in_frame(RefFrame::Body(leg.body), &self.sys, &f);
                    local.position = pos;
                    local.velocity = (q - p) * (30.0 * u * u * (1.0 - u).powi(2) / span);
                    eye = local.in_frame(RefFrame::System, &self.sys, &f);
                }
            }
            _ => (),
        }
        RouteSample {
            time,
            camera: eye,
            view,
            observer,
        }
    }
}
