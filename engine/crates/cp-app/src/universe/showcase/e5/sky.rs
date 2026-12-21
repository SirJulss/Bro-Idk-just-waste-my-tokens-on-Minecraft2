//! Ephemeris searches for the named E5 views. Evaluate in the observer or
//! receiver frame throughout, including parallax from S and the observed face.
use super::*;
use cp_core::{face::Face, frames::GalaxyPos};

pub(super) struct Sky<'a> {
    sys: &'a SystemDef,
    home: BodyId,
    moon: BodyId,
    s: DVec3,
    up: DVec3,
}

fn body(sys: &SystemDef, key: &str) -> Result<BodyId, Failure> {
    sys.find(key)
        .ok_or_else(|| Failure::new(format!("missing showcase body {key}")))
}

fn sine(degrees: f64) -> f64 {
    det::sin(degrees.to_radians())
}

fn instant(seconds: u64) -> SimTime {
    SimTime::at(Tick(seconds * 60))
}

impl<'a> Sky<'a> {
    pub(super) fn new(sys: &'a SystemDef, home: BodyId, s: DVec3) -> Result<Self, Failure> {
        Ok(Self {
            sys,
            home,
            moon: body(sys, "cubeplanet:kiesel")?,
            s,
            up: sys.gravity(home).up(s),
        })
    }

    fn pose(&self, time: SimTime, direction: DVec3) -> RouteSample {
        eye(
            time,
            camera(RefFrame::Body(self.home), self.s, direction, self.up),
        )
    }

    pub(super) fn twilight(&self, planets: bool) -> Result<RouteSample, Failure> {
        let ocean = body(self.sys, "cubeplanet:thalassa")?;
        let fire = body(self.sys, "cubeplanet:ignis")?;
        let (low, high) = (sine(-12.0), sine(if planets { -8.0 } else { -10.0 }));
        let mut best = None;
        let mut best_score = f64::INFINITY;
        let mut previous = -1.0;
        let mut max_crescent = 0.0;
        for sec in (0..12 * 172800).step_by(10) {
            let time = instant(sec);
            let home = self.sys.body_frame_at(self.home, time);
            let here = home.point_to_parent(self.s);
            let star = self.sys.body_frame_at(self.sys.root(), time).position;
            let direction = |p: DVec3| home.direction_to_body((p - here).normalize());
            let elevation = self.up.dot(direction(star));
            let setting = previous > elevation;
            previous = elevation;
            if !setting || !(low..=high).contains(&elevation) {
                continue;
            }
            let (axis, cost) = if planets {
                let a = direction(self.sys.body_frame_at(ocean, time).position);
                let b = direction(self.sys.body_frame_at(fire, time).position);
                if self.up.dot(a) < sine(4.0)
                    || self.up.dot(b) < sine(4.0)
                    || !(sine(38.0)..sine(87.0)).contains(&a.dot(b))
                {
                    continue;
                }
                let axis = (a + b).normalize();
                (
                    axis,
                    (self.up.dot(axis) - sine(13.0)).abs() + (a.dot(b) - 0.88).abs(),
                )
            } else {
                let moon = self.sys.body_frame_at(self.moon, time);
                let axis = direction(moon.position);
                if self.up.dot(axis) < sine(6.0) {
                    continue;
                }
                // A crescent of a cube needs a visible sunlit side face.
                // The spherical phase alone can also select an entirely dark box.
                let eye = moon.point_to_body(here);
                let sun = moon.point_to_body(star);
                let radius = self.sys.body(self.moon).reference_radius();
                let mut lit = 0.0;
                let mut area = 0.0;
                let mut widest = 0.0;
                for face in Face::ALL {
                    let n = face.normal().as_dvec3();
                    let visible = det::max(n.dot(eye) - radius, 0.0);
                    area += visible;
                    // Kiesel's pole leans only 1.5° from the ecliptic
                    // normal. A 5° elevation cutoff would suppress every
                    // sunlit polar face. Use the actual face horizon.
                    if n.dot(sun) > radius {
                        lit += visible;
                        widest = det::max(widest, visible);
                    }
                }
                let share = lit / area;
                if share >= 0.35 || widest == 0.0 || sun.x <= 0.0 {
                    continue;
                }
                // Score the projected limb in the 60° reference viewport.
                // Keep the result renderable even if the image gate fails.
                let width = 1080.0 * 3f64.sqrt() * radius * widest / eye.length_squared();
                max_crescent = det::max(max_crescent, width);
                (axis, -width + 0.03 * (self.up.dot(axis) - sine(16.0)).abs())
            };
            let score = cost + (elevation - 0.5 * (low + high)).abs();
            if score < best_score {
                best_score = score;
                best = Some(self.pose(time, axis));
            }
        }
        let mut pose = best.ok_or_else(|| {
            if planets {
                Failure::new("no dusk window for Thalassa and Ignis")
            } else {
                Failure::new(format!(
                    "no evening crescent over S (best side {max_crescent:.1} px)"
                ))
            }
        })?;
        if !planets {
            // Pitch down only after choosing the epoch. Leave the entire G1 sky annulus
            // (three half edges, enclosing all eight corners) and a small border above it.
            let home = self.sys.body_frame_at(self.home, pose.time);
            let moon = self.sys.body_frame_at(self.moon, pose.time);
            let distance = moon.position.distance(home.point_to_parent(self.s));
            let radius = self.sys.body(self.moon).reference_radius();
            let margin = det::asin(det::min(1., 3. * radius / distance)) + 0.25f64.to_radians();
            let down = det::max(0., 0.5 * pose.camera.fov_y - margin);
            pose.camera.orientation *= det::dquat_from_axis_angle(DVec3::X, -down);
        }
        Ok(pose)
    }

    pub(super) fn telescope(&self, relief: bool) -> Result<RouteSample, Failure> {
        // Kiesel keeps its -X face towards Heimat. Track the physical middle
        // of that face so the near and far sides cannot exchange at the limb.
        let point = DVec3::NEG_X * self.sys.body(self.moon).reference_radius();
        let mut best = None;
        let mut best_score = f64::INFINITY;
        for sec in (0..172800).step_by(30) {
            let time = instant(sec);
            let moon = self.sys.body_frame_at(self.moon, time);
            let star = self.sys.body_frame_at(self.sys.root(), time).position;
            let sun = (moon.point_to_body(star) - point).normalize();
            let elevation = DVec3::NEG_X.dot(sun);
            if (relief && !(sine(3.0)..=sine(10.0)).contains(&elevation))
                || (!relief && elevation <= sine(25.0))
            {
                continue;
            }
            let home = self.sys.body_frame_at(self.home, time);
            let dir = (home.point_to_body(moon.point_to_parent(point)) - self.s).normalize();
            let altitude = self.up.dot(dir);
            let daylight = self.up.dot((home.point_to_body(star) - self.s).normalize());
            if altitude < sine(20.0) || daylight > sine(-8.0) {
                continue;
            }
            let ideal = sine(if relief { 6.5 } else { 45.0 });
            let score = (elevation - ideal).abs() + 0.1 * (altitude - sine(45.0)).abs();
            if score >= best_score {
                continue;
            }
            let frames = self.sys.frames_at(time);
            if self
                .sys
                .sun_visibility(&frames, moon.point_to_parent(point), Some(self.moon))
                < 0.999
            {
                continue;
            }
            let mut sample = self.pose(time, dir);
            sample.view = ViewMode::Telescope(TelescopeDesc {
                target: Some(Target::Body(self.moon)),
                body_point: point,
                eyepiece_fov_deg: if relief { 0.25 } else { 2.0 },
                ..Default::default()
            });
            best_score = score;
            best = Some(sample);
        }
        best.ok_or_else(|| Failure::new("no lit telescope window for Pebble"))
    }

    pub(super) fn points(&self) -> Result<RouteSample, Failure> {
        let place = self
            .sys
            .placement()
            .ok_or_else(|| Failure::new("missing galaxy placement"))?;
        let pole = place.direction_from_galaxy(DVec3::Y);
        let core = place.from_galaxy(&GalaxyPos::default()).normalize();
        let mut best = None;
        let mut best_score = f64::NEG_INFINITY;
        for sec in (0..172800).step_by(300) {
            let time = instant(sec);
            let frames = self.sys.frames_at(time);
            let home = frames[self.home.index()];
            let here = home.point_to_parent(self.s);
            let zenith = home.direction_to_parent(self.up);
            let sun = (frames[self.sys.root().index()].position - here).normalize();
            if zenith.dot(sun) > sine(-20.0) {
                continue;
            }
            let Some(axis) = (zenith - pole * pole.dot(zenith)).try_normalize() else {
                continue;
            };
            if zenith.dot(axis) < 0.5
                || frames
                    .iter()
                    .any(|b| (b.position - here).normalize().dot(axis) > 0.99)
            {
                continue;
            }
            let score = axis.dot(core) + zenith.dot(axis);
            if score <= best_score {
                continue;
            }
            best_score = score;
            let mut sample = self.pose(time, home.direction_to_body(axis));
            sample.view = ViewMode::Telescope(TelescopeDesc {
                eyepiece_fov_deg: 1.0,
                tracking: false,
                ..Default::default()
            });
            best = Some(sample);
        }
        best.ok_or_else(|| Failure::new("no dark field in the galactic plane"))
    }

    pub(super) fn map(&self, shot: E5Shot) -> Result<RouteSample, Failure> {
        let home = self.sys.body_frame_at(self.home, SimTime::ZERO);
        // Back away along the system's orbital normal to fit the entire track.
        let mut sample = self.pose(SimTime::ZERO, home.direction_to_body(DVec3::NEG_Y));
        let mut map = MapState::open(sample.camera);
        match shot {
            E5Shot::MapOrbit => {
                map.focus = MapFocus::Body(self.home);
                map.distance_m = 300000.0;
            }
            E5Shot::MapNeighbours => {
                map.focus = MapFocus::System;
                map.distance_m = 10.0 * PARSEC;
            }
            E5Shot::MapGalaxy => {
                map.focus = MapFocus::Galaxy;
                map.distance_m = 30000.0 * PARSEC;
                let place = self
                    .sys
                    .placement()
                    .ok_or_else(|| Failure::new("missing galaxy placement"))?;
                let pole = place.direction_from_galaxy(DVec3::Y);
                let tangent = (DVec3::Y - pole * pole.y).normalize();
                let dir = (tangent - pole).normalize();
                // Undo MapState's -60 degree base pitch. Keep the 40 kpc
                // disk's long axis horizontal and view it at 45 degrees.
                map.yaw = det::atan2(-dir.x, -dir.z);
                map.pitch = det::asin(dir.y) + std::f64::consts::FRAC_PI_3;
            }
            _ => return Err(Failure::new("expected a map camera")),
        }
        sample.view = ViewMode::Map(map);
        Ok(sample)
    }
}

pub(super) fn terminator(sys: &SystemDef, mut pose: RouteSample) -> Result<RouteSample, Failure> {
    let id = body(sys, "cubeplanet:thalassa")?;
    let frame = sys.body_frame_at(id, pose.time);
    let sun = frame.point_to_body(sys.body_frame_at(sys.root(), pose.time).position);
    let axis = DVec3::Y.cross(sun).normalize();
    let p = axis * (sys.gravity(id).reference_radius() + 100000.0);
    pose.camera = camera(RefFrame::Body(id), p, -p, DVec3::Y);
    Ok(pose)
}

pub(super) fn galactic_band(
    sys: &SystemDef,
    mut pose: RouteSample,
) -> Result<RouteSample, Failure> {
    let place = sys
        .placement()
        .ok_or_else(|| Failure::new("missing galaxy placement"))?;
    let frames = sys.frames_at(pose.time);
    let c = pose.camera.in_frame(RefFrame::System, sys, &frames);
    let core = (place.from_galaxy(&GalaxyPos::default()) - c.position).normalize();
    let pole = place.direction_from_galaxy(DVec3::Y);
    let tangent = pole.cross(core).normalize();
    let up = core.cross(tangent) * 3f64.sqrt() + tangent;
    pose.camera = UniverseCamera {
        orientation: look(core, up),
        ..c
    };
    Ok(pose)
}
