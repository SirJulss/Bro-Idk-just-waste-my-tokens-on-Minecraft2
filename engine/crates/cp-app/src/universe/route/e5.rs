//! LICHT §11.3. All terrain, stand and ephemeris searches finish before
//! playback. Each camera depends only on its profile and the route time.

use super::{BodyId, DVec3, Failure, RefFrame, SimTime, SystemDef, Tick, UniverseCamera, camera};
use crate::scene::generators::CubeSource;
use crate::universe::worlds::surface_point;
use cp_core::{det, time::TICK_HZ};
use cp_universe::CubeDef;
use cp_voxel::VoxelSnapshot;
use std::{cmp::Reverse, sync::Arc};

/// First tick after zero with the centre of the sun at least 60° above S.
/// Heimat starts in the morning. Bracket the first crossing in whole seconds
/// and then bisect that second in integer ticks.
fn high_sun(sys: &SystemDef, home: BodyId, s: DVec3) -> Result<Tick, Failure> {
    let up = sys.gravity(home).up(s);
    let high = |tick| {
        let time = SimTime::at(Tick(tick));
        let frame = sys.body_frame_at(home, time);
        let sun = sys.body_frame_at(sys.root(), time).position;
        up.dot((frame.point_to_body(sun) - s).normalize()) >= 0.5 * 3f64.sqrt()
    };
    if high(1) {
        return Ok(Tick(1));
    }
    let hz = u64::from(TICK_HZ);
    let mut hi = (1..=172800)
        .map(|sec| sec * hz)
        .find(|&tick| high(tick))
        .ok_or_else(|| Failure::new("the sun never reaches 60 degrees at S"))?;
    let mut lo = hi - hz;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if high(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Ok(Tick(hi))
}

const FLIGHT_METRES: usize = 1800;
const SPEED: f64 = 60.0;
// This scene change clears the ordinary 50 m cut threshold. No new cut rule.
const CUT_M: f64 = 64.0;

#[derive(Clone)]
pub(super) struct Forest {
    up: DVec3,
    along: DVec3,
    stand: DVec3,
    // At one-metre intervals from the start through the end of the flight.
    height: Arc<[f64]>,
}

impl Forest {
    pub(super) fn build(
        sys: &SystemDef,
        home: BodyId,
        s: DVec3,
        source: &CubeSource,
        snapshot: &VoxelSnapshot,
    ) -> Result<(Tick, Self), Failure> {
        let epoch = high_sun(sys, home, s)?;
        let cube = sys.body(home).cube().expect("Home is a cube");
        let (face, _, _) = source.start_point();
        let up = face.normal().as_dvec3();
        let (stand, along) = find_forest(cube, source, snapshot)?;
        let mut height = Vec::with_capacity(FLIGHT_METRES + 1);
        for i in 0..=FLIGHT_METRES {
            let p = stand - along * ((FLIGHT_METRES - i) as f64 + CUT_M);
            let a = p[face.u_axis()];
            let b = p[face.v_axis()];
            height.push(surface_point(cube, source, face, a, b, 30.0).dot(up));
        }
        // Cover each column at both ends of a linear interpolation interval.
        // Round the terrace steps with a slope cap (vertical speed <= 30 m/s)
        // and a three-sample tent. Expand by one extra cell for that tent.
        let raw = height.clone();
        for (i, h) in height.iter_mut().enumerate() {
            *h = raw[i.saturating_sub(2)..=(i + 2).min(FLIGHT_METRES)]
                .iter()
                .copied()
                .fold(*h, det::max);
        }
        for i in 1..=FLIGHT_METRES {
            height[i] = det::max(height[i], height[i - 1] - 0.5);
        }
        for i in (0..FLIGHT_METRES).rev() {
            height[i] = det::max(height[i], height[i + 1] - 0.5);
        }
        let mut smoothed = raw;
        for (i, h) in smoothed.iter_mut().enumerate() {
            *h = 0.25
                * (height[i.saturating_sub(1)]
                    + 2.0 * height[i]
                    + height[(i + 1).min(FLIGHT_METRES)]);
        }
        Ok((
            epoch,
            Self {
                up,
                along,
                stand,
                height: smoothed.into(),
            },
        ))
    }

    pub(super) fn camera(&self, home: BodyId, t: f64) -> UniverseCamera {
        let frame = RefFrame::Body(home);
        if t >= 30.0 {
            let yaw = (t - 30.0) * std::f64::consts::FRAC_PI_2 / 10.0;
            let (sin, cos) = det::sin_cos(yaw);
            let dir = self.along * cos + self.up.cross(self.along) * sin;
            return camera(frame, self.stand, dir, self.up);
        }
        let distance = SPEED * t;
        let i = (distance as usize).min(FLIGHT_METRES - 1);
        let slope = self.height[i + 1] - self.height[i];
        let height = self.height[i] + slope * (distance - i as f64);
        let p = self.stand
            + self.along * (distance - FLIGHT_METRES as f64 - CUT_M)
            + self.up * (height - self.stand.dot(self.up));
        let mut eye = camera(frame, p, self.along - self.up * 0.25, self.up);
        eye.velocity = (self.along + self.up * slope) * SPEED;
        eye
    }
}

fn find_forest(
    cube: &CubeDef,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
) -> Result<(DVec3, DVec3), Failure> {
    let CubeSource::Hills(hills) = source else {
        return Err(Failure::new("the forest route requires a forest on Home"));
    };
    let (face, a, b) = source.start_point();
    let palette = hills.palettes().faces[face.index()];
    let leaves = [
        palette.leaves,
        palette.leaves_birch,
        palette.leaves_spruce,
        palette.leaves_cherry,
    ];
    let u = face.u_dir().as_dvec3();
    let v = face.v_dir().as_dvec3();
    let up = face.normal().as_dvec3();
    let canopy = |x, y| u32::from(source.tint(face, x, y)[1]);
    // Use the same canopy thresholds as the cube showcase's forest edge.
    // Prefer a complete line near S. Search up to 4 km like the start-point
    // search and rank the three nearest 1 km rings before more distant stands.
    let mut candidates = Vec::new();
    let mut best_canopy = 0;
    let mut best_mean = 0;
    for i in -33_i32..=33 {
        for j in -33_i32..=33 {
            let distance2 = i * i + j * j;
            if distance2 > 33 * 33 {
                continue;
            }
            let (x, y) = (a + f64::from(i * 120), b + f64::from(j * 120));
            let stand = canopy(x, y);
            best_canopy = best_canopy.max(stand);
            if stand < 170 {
                continue;
            }
            for along in [u, -u, v, -v] {
                let score: u32 = (0..=15)
                    .map(|k| {
                        let d = CUT_M + f64::from(k * 120);
                        canopy(x - d * along[face.u_axis()], y - d * along[face.v_axis()])
                    })
                    .sum();
                best_mean = best_mean.max(score / 16);
                if score >= 16 * 120 {
                    let km = (f64::from(distance2).sqrt() * 0.12) as u32;
                    candidates.push(((km, Reverse(score)), x, y, along));
                }
            }
        }
    }
    candidates.sort_by_key(|c| c.0);
    let count = candidates.len();
    for (_, x, y, along) in candidates {
        // A canopy estimate alone does not establish a clear eye or a crown.
        // The first occupied level-zero voxel above the feet must be leaves.
        for ring in 0_i32..=16 {
            for i in -ring..=ring {
                for j in -ring..=ring {
                    if i.abs().max(j.abs()) != ring {
                        continue;
                    }
                    let a = x.floor() + 0.5 + f64::from(i);
                    let b = y.floor() + 0.5 + f64::from(j);
                    if source.surface_height(face, a, b) <= cube.sea_level {
                        continue;
                    }
                    let foot = surface_point(cube, source, face, a, b, 0.0);
                    let start = cube.body_to_lattice(foot + up * 0.05);
                    if let Some(hit) = snapshot.raycast(start, up, 20.0)
                        && hit.distance >= 2.5
                        && leaves.contains(&hit.state)
                    {
                        return Ok((foot + up * 1.7, along));
                    }
                }
            }
        }
    }
    Err(Failure::new(format!(
        "no covered forest stand near S ({count} flight lines, peak canopy {best_canopy}, best mean {best_mean})"
    )))
}

#[derive(Clone)]
pub(super) struct Orbit {
    axis: DVec3,
    tip: DVec3,
}

impl Orbit {
    pub(super) fn build(sys: &SystemDef, home: BodyId) -> Self {
        // At epoch zero Heimat's equatorial +Z face sees morning sunlight.
        // Look along the plane perpendicular to the sun. The same two faces
        // retain opposite illumination for the entire 40-second descent.
        let body = sys.body_frame_at(home, SimTime::ZERO);
        let sun = body.point_to_body(sys.body_frame_at(sys.root(), SimTime::ZERO).position);
        let axis = DVec3::Y.cross(sun).normalize();
        let tip =
            DVec3::new(axis.x.signum(), 1.0, axis.z.signum()) * sys.body(home).reference_radius();
        Self { axis, tip }
    }

    pub(super) fn camera(&self, sys: &SystemDef, home: BodyId, t: f64) -> UniverseCamera {
        let gravity = sys.gravity(home);
        let u = det::clamp((t - 20.0) / 20.0, 0.0, 1.0);
        // Smooth in log altitude. Peak |d(log a)/dt| = 0.2551/s, below
        // UNIVERSUM §2.3's speed cap even near the lower end of the descent.
        let log_ratio = det::ln(1.0 / 30.0);
        let altitude = 300000.0 * det::exp(log_ratio * u * u * (3.0 - 2.0 * u));
        let rate = altitude * log_ratio * 6.0 * u * (1.0 - u) / 20.0;
        let mut radius = gravity.reference_radius() + altitude;
        let mut speed = rate;
        if radius < gravity.kepler_radius() {
            // I11: over an edge the equipotential is between the cube and
            // sphere. Invert the actual field along this radius, to < 1e-5 m.
            let level = |r| gravity.altitude(self.axis * r);
            let mut hi = gravity.kepler_radius();
            for _ in 0..32 {
                let mid = 0.5 * (hi + radius);
                if level(mid) < altitude {
                    radius = mid;
                } else {
                    hi = mid;
                }
            }
            speed *= 0.2 / (level(radius + 0.1) - level(radius - 0.1));
        }
        let p = self.axis * radius;
        // Pan twelve degrees in twenty seconds, finishing on the northern
        // end of the terminator edge. That corner remains visible on approach.
        let phase = det::max(1.0 - t / 20.0, 0.0);
        let yaw = 12f64.to_radians() * phase * phase * (3.0 - 2.0 * phase);
        let (sin, cos) = det::sin_cos(yaw);
        let line = self.tip - p;
        let dir = DVec3::new(
            cos * line.x + sin * line.z,
            line.y,
            cos * line.z - sin * line.x,
        );
        let mut eye = camera(RefFrame::Body(home), p, dir, DVec3::Y);
        eye.velocity = self.axis * speed;
        eye
    }
}
