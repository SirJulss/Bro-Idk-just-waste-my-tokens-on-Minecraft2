//! Patched-conic flight. The epoch and burn are selected once against the loaded ephemeris.
use super::{UniverseCamera, camera::look, clock::instant, failure};
use crate::Failure;
use cp_core::ids::BodyId;
use cp_core::{math::DVec3, time::Tick};
use cp_universe::{Conic, RefFrame, Scene, SimTime, SoiEventKind, SoiSearch, SoiTable, SystemDef};
#[derive(Clone)]
pub(super) struct Transfer {
    home: BodyId,
    moon: BodyId,
    orbit: Conic,
    outbound: Conic,
    inbound: Conic,
    capture: Conic,
    pub event: Tick,
    pub jumps: (f64, f64),
    landing: DVec3,
}
impl Transfer {
    pub fn find(s: &SystemDef, h: BodyId, m: BodyId, landing: DVec3) -> Result<Self, Failure> {
        let moon = s
            .orbit(m)
            .ok_or_else(|| Failure::new("Kiesel needs an orbit"))?;
        let table = SoiTable::new(s);
        let mu = table.entry(h).mu;
        let start = moon.state(0.0);
        let radial = -start.position.normalize();
        let normal = start.position.cross(start.velocity).normalize();
        let r = radial * 60000.0;
        let tangent = normal.cross(radial);
        let v = (mu / 60000.0).sqrt();
        for i in 0..=80 {
            let dv = 37.0 + 0.05 * f64::from(i);
            let trial =
                Conic::from_state(mu, Tick::ZERO, r, tangent * (v + dv)).map_err(failure)?;
            let half = trial.period().expect("transfer ellipse") * 0.5;
            for sec in 20..(moon.period().ceil() as u64 + 20) {
                if (moon.state(sec as f64 + half).position
                    + radial * trial.apoapsis_distance().expect("ellipse"))
                .length()
                    > 25000.0
                {
                    continue;
                }
                let burn = Tick(sec * 60);
                let c = Conic::from_state(mu, burn, r, tangent * (v + dv)).map_err(failure)?;
                let until = burn + (half * 1.6 * 60.0) as u64;
                let mut from = burn;
                let event = loop {
                    match table.next_event(s, Scene::Body(h), &c, from, until) {
                        SoiSearch::Undecided { reached } if reached > from => from = reached,
                        SoiSearch::Event {
                            tick,
                            kind: SoiEventKind::EnterSoi { child },
                        } if child == m => break Some(tick),
                        _ => break None,
                    }
                };
                let Some(event) = event else { continue };
                let child = table
                    .hand_over(s, Scene::Body(h), Scene::Body(m), event, &c)
                    .map_err(failure)?;
                if !(7500.0..=10000.0).contains(&child.periapsis_distance())
                    || child.periapsis_offset() <= 0.0
                {
                    continue;
                }
                let per = event + (child.periapsis_offset() * 60.0).round() as u64;
                let Some(capture_tick) =
                    child.next_radius_crossing(8500.0, cp_universe::Crossing::Inward, event, per)
                else {
                    continue;
                };
                let at = child.state_at(capture_tick);
                let tangent = child
                    .angular_momentum()
                    .normalize()
                    .cross(at.position.normalize());
                let capture = Conic::from_state(
                    table.entry(m).mu,
                    capture_tick,
                    at.position,
                    tangent * (table.entry(m).mu / at.position.length()).sqrt(),
                )
                .map_err(failure)?;
                let orbit =
                    Conic::from_state(mu, burn, r, normal.cross(radial) * v).map_err(failure)?;
                let before = c.state_at(event);
                let after = child.state_at(event);
                let parent = moon.state(event.seconds());
                return Ok(Self {
                    home: h,
                    moon: m,
                    orbit,
                    outbound: c,
                    inbound: child,
                    capture,
                    event,
                    jumps: (
                        (before.position - parent.position - after.position).length(),
                        (before.velocity - parent.velocity - after.velocity).length(),
                    ),
                    landing,
                });
            }
        }
        Err(Failure::new(
            "no transfer into the 7.5–10 km periapsis band",
        ))
    }
    pub fn time(&self, t: f64) -> SimTime {
        if t < 20.0 {
            instant(Tick(self.outbound.epoch().0 - 1200), t)
        } else {
            instant(self.outbound.epoch(), (t - 20.0) * 20.0)
        }
    }
    pub fn duration(&self) -> f64 {
        self.land_start() + 30.0
    }
    fn land_start(&self) -> f64 {
        20.0 + ((self.capture.epoch().0 - self.outbound.epoch().0) as f64 / 60.0
            + self.capture.period().expect("circular orbit"))
            / 20.0
    }
    pub fn camera(&self, s: &SystemDef, t: f64) -> UniverseCamera {
        let time = self.time(t);
        let (id, arc) = if time.tick < self.outbound.epoch() {
            (self.home, &self.orbit)
        } else if time.tick < self.event {
            (self.home, &self.outbound)
        } else if time.tick < self.capture.epoch() {
            (self.moon, &self.inbound)
        } else {
            (self.moon, &self.capture)
        };
        let eval = |arc: &Conic, time: SimTime| {
            arc.state_after(cp_universe::seconds_between(arc.epoch(), time.tick) + time.frac / 60.0)
        };
        let st = eval(arc, time);
        let normal = self.orbit.angular_momentum().normalize();
        let moon = s.body_frame_at(self.moon, time).position;
        let origin = s.body_frame_at(id, time).position;
        let mut c = UniverseCamera {
            frame: RefFrame::Inertial(id),
            position: st.position,
            velocity: st.velocity,
            orientation: look((moon - origin) - st.position, normal),
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let start = self.land_start();
        if t >= start {
            let at = self.time(start);
            let f = s.frames_at(at);
            let state = eval(&self.capture, at);
            let (a, v) = s.convert_state(
                RefFrame::Inertial(id),
                RefFrame::Body(id),
                &f,
                state.position,
                state.velocity,
            );
            let u = ((t - start) / 30.0).clamp(0.0, 1.0);
            let span = 30.0 * 20.0;
            c.frame = RefFrame::Body(id);
            // Bring the vehicle above the landing face before descending along its normal.
            // Both Hermite segments share the waypoint tangent (in body metres per game second).
            let up = s.gravity(id).up(self.landing);
            let above = self.landing + up * (2.0 * s.body(id).reference_radius());
            let approach = -up * ((above - self.landing).length() / (span * 0.5));
            let (p0, p1, v0, v1, x) = if u < 0.5 {
                (a, above, v, approach, 2.0 * u)
            } else {
                (above, self.landing, approach, DVec3::ZERO, 2.0 * u - 1.0)
            };
            let h = span * 0.5;
            let y = 1.0 - x;
            c.position = p0.lerp(p1, x * x * (3.0 - 2.0 * x)) + h * x * y * (y * v0 - x * v1);
            c.velocity =
                (p1 - p0) * (6.0 * x * y / h) + y * (1.0 - 3.0 * x) * v0 + x * (3.0 * x - 2.0) * v1;
            let body = s.body_frame_at(id, time);
            let end = look(
                body.point_to_body(s.body_frame_at(self.home, time).position) - c.position,
                s.gravity(id).up(c.position),
            );
            let begin = f[id.index()].orientation.conjugate() * look(-state.position, normal);
            c.orientation = begin.slerp(end, u * u * (3.0 - 2.0 * u));
        }
        c
    }
}
