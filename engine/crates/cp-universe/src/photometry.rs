//! Bolometric irradiance (W/m²), reflected flux and apparent magnitudes.
use crate::{
    Obb, SOLAR_LUMINOSITY, SOLAR_TEMPERATURE, SimTime, StarEntry, SystemDef,
    sun_silhouette_visibility,
};
use core::f64::consts::PI;
use cp_core::{
    det,
    frames::BodyFrame,
    ids::BodyId,
    math::{DQuat, DVec3},
    time::Tick,
};

/// Astronomical unit in physical metres.
pub const AU: f64 = 149_597_870_700.0;
pub const SOLAR_CONSTANT: f64 = SOLAR_LUMINOSITY / (4.0 * PI * AU * AU);
#[derive(Clone, Copy, Debug, PartialEq)]
/// Lambertian albedo and linear RGB tint (largest channel equals one).
pub struct Photometry {
    pub albedo: f64,
    pub tint: [f64; 3],
}
#[derive(Clone, Copy, Debug, PartialEq)]
/// Effective temperature (K) and bolometric luminosity in solar units.
pub struct StarLight {
    pub temperature: f64,
    pub luminosity_solar: f64,
}
impl Default for StarLight {
    fn default() -> Self {
        Self {
            temperature: SOLAR_TEMPERATURE,
            luminosity_solar: 1.0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
/// Body-frame sun direction, unoccluded W/m² and visible fraction of the stellar silhouette.
pub struct Insolation {
    pub direction: DVec3,
    pub irradiance: f64,
    pub visible: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SunEventKind {
    Rise,
    Set,
    EclipseBegin,
    EclipseEnd,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SunEvent {
    pub tick: Tick,
    pub kind: SunEventKind,
}
#[derive(Clone, Copy, Debug, PartialEq)]
/// Apparent direction in system axes, distance in metres and angles in radians.
/// The angular radius encloses the reference shape. Flux is unoccluded W/m².
pub struct BodyLight {
    pub body: BodyId,
    pub direction: DVec3,
    pub distance: f64,
    pub angular_radius: f64,
    pub phase_angle: f64,
    pub flux: f64,
    pub sun_visible: f64,
}

/// Apparent magnitude on the scale of the Sun at 1 AU.
pub fn apparent_magnitude(solar_constants: f64) -> f64 {
    -26.74 - 2.5 * det::log10(solar_constants)
}
/// V-band approximation: Planck spectral radiance at 550 nm per bolometric watt,
/// normalised to the Sun. The distance here is in physical metres.
pub fn star_magnitude_v(entry: &StarEntry, distance_m: f64) -> f64 {
    let ratio = SOLAR_TEMPERATURE / entry.temperature;
    let v_fraction = det::powi(ratio, 4) * det::exp_m1(26159.5945 / SOLAR_TEMPERATURE)
        / det::exp_m1(26159.5945 / entry.temperature);
    apparent_magnitude(entry.solar_luminosities() * det::powi(AU / distance_m, 2) * v_fraction)
}
/// Integrated flux of the six faces in +X,-X,+Y,-Y,+Z,-Z order.
pub fn lambert_cube_flux(
    face_albedo: [f64; 6],
    half_edge: f64,
    orientation: DQuat,
    to_sun: DVec3,
    to_observer: DVec3,
    irradiance: f64,
    distance: f64,
) -> f64 {
    let sun = orientation.conjugate() * to_sun.normalize_or_zero();
    let eye = orientation.conjugate() * to_observer.normalize_or_zero();
    let mut sum = 0.0;
    for axis in 0..3 {
        if sun[axis] * eye[axis] > 0.0 {
            sum += face_albedo[2 * axis + usize::from(sun[axis] < 0.0)] * sun[axis] * eye[axis];
        }
    }
    sum * irradiance / PI * det::powi(2.0 * half_edge / distance, 2)
}
impl SystemDef {
    /// Emitting box in system metres at this simulation or interpolated render instant.
    pub fn sun_pose(&self, time: SimTime) -> Obb {
        self.reference_box(self.root(), &self.body_frame_at(self.root(), time))
    }

    fn reference_box(&self, id: BodyId, f: &BodyFrame) -> Obb {
        Obb {
            centre: f.position,
            rotation: f.orientation,
            half_extent: DVec3::splat(self.body(id).reference_radius()),
        }
    }

    pub fn irradiance(&self, frames: &[BodyFrame], point: DVec3) -> f64 {
        let distance =
            (frames[self.root().index()].position - point).length() * self.distance_scale();
        SOLAR_CONSTANT * self.star_light().luminosity_solar * det::powi(AU / distance, 2)
    }
    /// Visible solar fraction at a system-frame point, excluding the receiver's own box.
    pub fn sun_visibility(
        &self,
        frames: &[BodyFrame],
        point: DVec3,
        exclude: Option<BodyId>,
    ) -> f64 {
        let root = self.root();
        let star = self.reference_box(root, &frames[root.index()]);
        let boxes: Vec<_> = self
            .ids()
            .filter(|&id| id != root && Some(id) != exclude)
            .map(|id| self.reference_box(id, &frames[id.index()]))
            .filter(|b| crate::eclipse::candidate(point, &star, b))
            .collect();
        sun_silhouette_visibility(point, &star, &boxes)
    }
    pub fn insolation(&self, frames: &[BodyFrame], body: BodyId, p_body: DVec3) -> Insolation {
        let f = &frames[body.index()];
        let point = f.point_to_parent(p_body);
        let delta = frames[self.root().index()].position - point;
        Insolation {
            direction: f.direction_to_body(delta.normalize_or_zero()),
            irradiance: self.irradiance(frames, point),
            visible: self.sun_visibility(frames, point, Some(body)),
        }
    }
    /// Append events in (from, until], ordered by tick, horizon before eclipse on ties.
    pub fn sun_events(
        &self,
        body: BodyId,
        p_body: DVec3,
        normal: DVec3,
        from: Tick,
        until: Tick,
        out: &mut Vec<SunEvent>,
    ) {
        if from >= until {
            return;
        }
        // Periapsis speeds bound translations for the entire search, including parents.
        let mut speed = vec![0.0; self.body_count()];
        for id in self.ids() {
            if let (Some(parent), Some(orbit)) = (self.body(id).parent, self.orbit(id)) {
                speed[id.index()] = speed[parent.index()]
                    + (orbit.mu() * (1.0 + orbit.elements().eccentricity)
                        / orbit.periapsis_distance())
                    .sqrt();
            }
        }
        let root = self.root();
        let body_spin = self.spin(body).angular_velocity().length();
        let eye_speed = speed[body.index()] + body_spin * p_body.length();
        let star_speed = self.spin(root).angular_velocity().length()
            * self.body(root).reference_radius()
            * 3.0_f64.sqrt();
        let ray_speed = det::max(eye_speed, star_speed);
        let mut previous = None;
        let mut tick = from;
        loop {
            let frames = self.frames_at(SimTime::at(tick));
            let receiver = &frames[body.index()];
            let p = receiver.point_to_parent(p_body);
            let n = receiver.direction_to_parent(normal);
            let star = self.reference_box(root, &frames[root.index()]);
            let delta = star.centre - p;
            let radius = star.half_extent.length();
            let height = star
                .corners(p)
                .into_iter()
                .map(|v| n.dot(v))
                .fold(f64::NEG_INFINITY, det::max);
            let day = height > 0.0;
            let eclipsed = self.sun_visibility(&frames, p, Some(body)) < 1.0;
            if let Some((old_day, old_eclipse)) = previous {
                if day != old_day {
                    out.push(SunEvent {
                        tick,
                        kind: if day {
                            SunEventKind::Rise
                        } else {
                            SunEventKind::Set
                        },
                    });
                }
                if eclipsed != old_eclipse {
                    out.push(SunEvent {
                        tick,
                        kind: if eclipsed {
                            SunEventKind::EclipseBegin
                        } else {
                            SunEventKind::EclipseEnd
                        },
                    });
                }
            }
            previous = Some((day, eclipsed));
            if tick == until {
                break;
            }
            let mut step = (until.0 - tick.0).min(3600);
            // Certify a bracket using a swept bound. Any point of a ray segment
            // moves by at most the larger of the two endpoint displacements.
            // Expanding/eroding each box by that and its own motion bounds
            // every shadow throughout the bracket, even with two crossings.
            while step > 1 {
                let dt = Tick(step).seconds();
                let displacement = (eye_speed + star_speed) * dt;
                let height_bound =
                    n.length() * (displacement + body_spin * dt * (delta.length() + radius));
                if height.abs() > height_bound || normal == DVec3::ZERO {
                    let crosses = self.ids().filter(|&id| id != body && id != root).any(|id| {
                        let mut b = self.reference_box(id, &frames[id.index()]);
                        let pad = dt
                            * (ray_speed
                                + speed[id.index()]
                                + self.spin(id).angular_velocity().length()
                                    * b.half_extent.length());
                        if eclipsed && b.half_extent.x <= pad {
                            return false;
                        }
                        b.half_extent += DVec3::splat(if eclipsed { -pad } else { pad });
                        sun_silhouette_visibility(p, &star, &[b]) < 1.0
                    });
                    if crosses == eclipsed {
                        break;
                    }
                }
                step /= 2;
            }
            tick.0 += step;
        }
    }
    /// Unoccluded flux at the observer. Apply sun_visible once when shading (§6.4).
    pub fn sky_objects(
        &self,
        frames: &[BodyFrame],
        observer: DVec3,
        exclude: Option<BodyId>,
    ) -> Vec<BodyLight> {
        let root = self.root();
        let star = frames[root.index()].position;
        self.ids()
            .filter(|id| Some(*id) != exclude)
            .filter_map(|body| {
                let frame = &frames[body.index()];
                let delta = frame.position - observer;
                let distance = delta.length();
                if distance == 0.0 {
                    return None;
                }
                let direction = delta / distance;
                let def = self.body(body);
                let (phase_angle, sun_visible, flux) = if body == root {
                    let vis = self.sun_visibility(frames, observer, exclude);
                    (0.0, vis, self.irradiance(frames, observer))
                } else {
                    let to_sun = (star - frame.position).normalize();
                    let vis = self.sun_visibility(frames, frame.position, Some(body));
                    let flux = lambert_cube_flux(
                        [self.photometry(body).albedo; 6],
                        def.reference_radius(),
                        frame.orientation,
                        to_sun,
                        -direction,
                        self.irradiance(frames, frame.position),
                        distance,
                    );
                    (
                        det::acos(det::clamp(to_sun.dot(-direction), -1.0, 1.0)),
                        vis,
                        flux,
                    )
                };
                Some(BodyLight {
                    body,
                    direction,
                    distance,
                    angular_radius: if body == root {
                        let bound = 3.0_f64.sqrt() * def.reference_radius();
                        if distance <= bound {
                            PI
                        } else {
                            det::asin(bound / distance)
                        }
                    } else {
                        det::asin(det::min(1.0, def.bounding_radius() / distance))
                    },
                    phase_angle,
                    sun_visible,
                    flux,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
