//! The curve follows rotating surface anchors. Integrate its parameter against metres per
//! second once at route construction. Hermite interpolation retains the endpoint tangents.
use super::{UniverseCamera, Worlds, camera::look, clock::instant, smooth};
use crate::Failure;
use cp_core::{
    frames::BodyFrame,
    ids::BodyId,
    math::{DQuat, DVec3},
    time::Tick,
};
use cp_universe::RefFrame;

const STEP: f64 = 1.0 / 60.0;
#[derive(Clone, Copy)]
struct Anchor {
    body: BodyId,
    point: DVec3,
    up: DVec3,
}
#[derive(Clone, Copy)]
struct Node {
    u: f64,
    rate: f64,
}
#[derive(Clone)]
pub(super) struct Flight {
    a: Anchor,
    b: Anchor,
    lift: f64,
    view_up: DVec3,
    nodes: Vec<Node>,
}
struct Pose {
    p: DVec3,
    tangent: DVec3,
    drift: DVec3,
    orientation: DQuat,
}
impl Flight {
    pub fn build(
        w: &Worlds,
        epoch: Tick,
        departure: (BodyId, DVec3),
        arrival: (BodyId, DVec3),
    ) -> Result<Self, Failure> {
        let s = &w.sys;
        let anchor = |(body, point)| Anchor {
            body,
            point,
            up: s.gravity(body).up(point),
        };
        let (a, b) = (anchor(departure), anchor(arrival));
        let f = s.frames_at(instant(epoch, 5.0));
        let length = f[a.body.index()]
            .point_to_parent(a.point)
            .distance(f[b.body.index()].point_to_parent(b.point));
        let mut path = Self {
            a,
            b,
            lift: length * 0.6,
            // A vertical sightline has no horizon roll. Fix a tangent in the departure body.
            view_up: if a
                .up
                .dot(
                    f[a.body.index()].direction_to_body(
                        (f[b.body.index()].position - f[a.body.index()].point_to_parent(a.point))
                            .normalize(),
                    ),
                )
                .abs()
                > 0.98
            {
                a.up.any_orthonormal_vector()
            } else {
                a.up
            },
            nodes: vec![Node { u: 0.0, rate: 0.0 }],
        };
        let rate = |path: &Self, t: f64, u: f64| {
            let f = s.frames_at(instant(epoch, 5.0 + t));
            let pose = path.pose(&f, u);
            let altitude = [a, b]
                .into_iter()
                .map(|anchor| {
                    let q = f[anchor.body.index()].point_to_body(pose.p);
                    let world = w.world(anchor.body).expect("route terrain");
                    let field = s.gravity(anchor.body).altitude(q);
                    if field < 4000.0 {
                        world.clearance(q).1
                    } else {
                        field
                    }
                })
                .fold(f64::INFINITY, f64::min)
                .max(0.0);
            let cruise = 0.5 * (10.0 + altitude);
            // The low-altitude cap is continuous at the change to logarithmic flight.
            let v =
                cruise.min(321.0) + (cruise - 321.0).max(0.0) * smooth(2000.0, 2200.0, altitude);
            let slope = pose.tangent.length().max(1.0);
            let remaining = (1.0 - u) * slope;
            v * smooth(0.0, 1.0, t) * (remaining / 4.0).clamp(0.0, 1.0).sqrt() / slope
        };
        for i in 0..36000 {
            let time = f64::from(i) * STEP;
            let last = *path.nodes.last().expect("initial knot");
            let mid = last.u + 0.5 * STEP * last.rate;
            if mid >= 1.0 {
                path.nodes.push(Node { u: 1.0, rate: 0.0 });
                return Ok(path);
            }
            let u = (last.u + STEP * rate(&path, time + 0.5 * STEP, mid)).min(1.0);
            // The final few centimetres are finished by the zero-tangent Hermite interval.
            if (1.0 - u) * path.lift < 0.001 {
                path.nodes.push(Node { u: 1.0, rate: 0.0 });
                return Ok(path);
            }
            path.nodes.push(Node {
                u,
                rate: rate(&path, time + STEP, u),
            });
        }
        Err(Failure::new(
            "authored flight failed to reach the destination within 600 s",
        ))
    }
    pub fn duration(&self) -> f64 {
        (self.nodes.len() - 1) as f64 * STEP
    }
    fn pose(&self, f: &[BodyFrame], u: f64) -> Pose {
        let (a, b) = (f[self.a.body.index()], f[self.b.body.index()]);
        let (p, q) = (
            a.point_to_parent(self.a.point),
            b.point_to_parent(self.b.point),
        );
        let (n, m) = (
            a.direction_to_parent(self.a.up),
            b.direction_to_parent(self.b.up),
        );
        let v = 1.0 - u;
        let blend = u.powi(3) * (10.0 + u * (6.0 * u - 15.0));
        let d_blend = 30.0 * u * u * v * v;
        let takeoff = self.lift * u * v.powi(4);
        let approach = self.lift * v * u.powi(4);
        let dp = (q - p) * d_blend
            + n * (self.lift * v.powi(3) * (1.0 - 5.0 * u))
            + m * (self.lift * u.powi(3) * (4.0 - 5.0 * u));
        let local_drift = |body: BodyFrame, normal: DVec3| {
            body.velocity_to_parent(normal, DVec3::ZERO) - body.velocity
        };
        Pose {
            p: p.lerp(q, blend) + n * takeoff + m * approach,
            tangent: dp,
            drift: a
                .velocity_to_parent(self.a.point, DVec3::ZERO)
                .lerp(b.velocity_to_parent(self.b.point, DVec3::ZERO), blend)
                + local_drift(a, self.a.up) * takeoff
                + local_drift(b, self.b.up) * approach,
            orientation: look(b.position - p, a.direction_to_parent(self.view_up))
                .slerp(look(a.position - q, m), blend),
        }
    }
    pub fn camera(&self, frames: &[BodyFrame], t: f64) -> UniverseCamera {
        let time = t.clamp(0.0, self.duration()) / STEP;
        let i = (time as usize).min(self.nodes.len() - 2);
        let x = (time - i as f64).clamp(0.0, 1.0);
        let (a, b) = (self.nodes[i], self.nodes[i + 1]);
        let du = b.u - a.u;
        let u = a.u
            + du * x * x * (3.0 - 2.0 * x)
            + STEP * x * (1.0 - x) * (a.rate * (1.0 - x) - b.rate * x);
        let rate = 6.0 * x * (1.0 - x) * du / STEP
            + a.rate * (1.0 - x) * (1.0 - 3.0 * x)
            + b.rate * x * (3.0 * x - 2.0);
        let pose = self.pose(frames, u);
        UniverseCamera {
            frame: RefFrame::System,
            position: pose.p,
            velocity: pose.drift + pose.tangent * rate,
            orientation: pose.orientation,
            fov_y: std::f64::consts::FRAC_PI_3,
        }
    }
}
