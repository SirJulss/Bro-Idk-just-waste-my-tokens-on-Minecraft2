//! All directions and distances below are body-fixed. The ephemeris rotates
//! the resulting camera along with its subject at the common tour epoch.
use super::super::{UniverseCamera, route::camera};
use cp_core::{
    face::Face,
    ids::BodyId,
    math::DVec3,
    time::{TICK_HZ, Tick},
};
use cp_universe::{RefFrame, SimTime, SystemDef};

pub(super) fn daylight_face(sun: DVec3) -> (Face, f64) {
    let elevation = |face: Face| face.normal().as_dvec3().dot(sun).asin().to_degrees();
    let face = Face::ALL
        .into_iter()
        .min_by(|&a, &b| {
            (elevation(a) - 32.5)
                .abs()
                .total_cmp(&(elevation(b) - 32.5).abs())
        })
        .expect("six faces");
    (face, elevation(face))
}

/// Pick a single reproducible instant for the entire system, independent of
/// the filter. Cube face normals permit only six solar elevations per instant.
pub(super) fn epoch(
    sys: &SystemDef,
    engine: &crate::stage::Engine,
) -> Result<(SimTime, Option<&'static str>), crate::Failure> {
    let mut best = (f64::INFINITY, SimTime::at(Tick::ZERO));
    let mut surveys = std::collections::BTreeMap::new();
    let mut landscape = None;
    let mut first_window = None;
    // A sunny face can be almost entirely level. Try later common daylight
    // windows until even the least varied ground view has useful depth.
    // The survey cache bounds terrain work to at most six faces per body.
    for minute in 0..28 * 24 * 60 {
        let time = SimTime::at(Tick(minute * 60 * u64::from(TICK_HZ)));
        let frames = sys.frames_at(time);
        let mut worst = 0.0_f64;
        let mut faces = Vec::new();
        for id in sys.ids().filter(|&id| id != sys.root()) {
            let frame = frames[id.index()];
            let sun = frame
                .point_to_body(frames[sys.root().index()].position)
                .normalize();
            let (face, elevation) = daylight_face(sun);
            faces.push((id, face));
            worst = worst.max((elevation - 32.5).abs());
        }
        if (worst < best.0 || worst < 6.5)
            && sys
                .ids()
                .filter(|&id| id != sys.root())
                .all(|id| sys.sun_visibility(&frames, frames[id.index()].position, Some(id)) > 0.99)
        {
            if worst < best.0 {
                best = (worst, time);
            }
            // Leave a margin for the change in direction across the face.
            if worst < 6.5 {
                first_window.get_or_insert(time);
                let mut weakest = f64::INFINITY;
                for (id, face) in faces {
                    use std::collections::btree_map::Entry;
                    let relief = match surveys.entry((id, face)) {
                        Entry::Occupied(e) => *e.get(),
                        Entry::Vacant(e) => {
                            let g = super::ground::choose(sys, id, time, engine).map_err(|e| {
                                super::failure(format!("{}-ground: {e}", sys.body(id).key))
                            })?;
                            *e.insert(
                                g.relief
                                    / super::ground::relief_target(sys.body(id).reference_radius()),
                            )
                        }
                    };
                    weakest = weakest.min(relief);
                }
                if landscape.is_none_or(|(score, _)| weakest > score) {
                    landscape = Some((weakest, time));
                }
                if weakest >= 1.0 {
                    break;
                }
            }
        }
    }
    if let Some((score, time)) = landscape {
        let warning = if score < 1. {
            Some("limited ground relief even in the best shared daylight window")
        } else {
            (Some(time) != first_window)
                .then_some("selected a later daylight window for relief on the least varied face")
        };
        return Ok((time, warning));
    }
    Ok((
        best.1,
        Some("no common uneclipsed daylight window in four sampled weeks"),
    ))
}

fn tangent(v: DVec3, normal: DVec3) -> DVec3 {
    (v - normal * normal.dot(v))
        .try_normalize()
        .unwrap_or_else(|| normal.any_orthonormal_vector())
}

pub(in crate::universe) fn orbit(id: BodyId, radius: f64, outward: DVec3) -> UniverseCamera {
    let mut cam = camera(RefFrame::Body(id), DVec3::ZERO, -outward, DVec3::Y);
    let up = cam.orientation * DVec3::Y;
    let mut lo = radius * 3.0_f64.sqrt();
    let mut hi = radius * 12.0;
    // Fit the projected eight corners, including perspective on the near face.
    for _ in 0..40 {
        let distance = (lo + hi) * 0.5;
        let mut ymin = f64::INFINITY;
        let mut ymax = f64::NEG_INFINITY;
        for x in [-radius, radius] {
            for y in [-radius, radius] {
                for z in [-radius, radius] {
                    let p = DVec3::new(x, y, z);
                    let projected = up.dot(p) / (distance - outward.dot(p));
                    ymin = ymin.min(projected);
                    ymax = ymax.max(projected);
                }
            }
        }
        if ymax - ymin > 1.2 * (0.5 * cam.fov_y).tan() {
            lo = distance;
        } else {
            hi = distance;
        }
    }
    cam.position = outward * hi;
    cam
}

/// Perspective area of each front-facing quad. Ties in lit coverage favour
/// views with two or three well-lit facets so the cube's depth stays legible.
pub(super) fn illumination(cam: UniverseCamera, r: f64, sun: DVec3) -> (f64, f64) {
    let mut total = 0.;
    let mut lit = 0.;
    let mut shaded = 0.;
    let mut largest = 0_f64;
    for face in Face::ALL {
        let n = face.normal().as_dvec3();
        if n.dot(cam.position) <= r {
            continue;
        }
        let project = |u: f64, v: f64| {
            let p = r * (n + u * face.u_dir().as_dvec3() + v * face.v_dir().as_dvec3());
            let p = cam.orientation.conjugate() * (p - cam.position);
            p.truncate() / -p.z
        };
        let [a, b, c, d] = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(u, v)| project(u, v));
        let area = (c - a).perp_dot(d - b).abs() * 0.5;
        total += area;
        largest = largest.max(area);
        if n.dot(sun) > 0. {
            lit += area;
            // A grazing face formally counts as lit, but reads as a dark lid.
            // Prefer substantial incidence over its visible area in tied views.
            shaded += area * (n.dot(sun) / 0.3).min(1.0);
        }
    }
    (lit / total, shaded / total - 0.2 * largest / total)
}

pub(in crate::universe) fn orbit_view(
    sys: &SystemDef,
    id: BodyId,
    time: SimTime,
) -> UniverseCamera {
    let radius = sys.body(id).reference_radius();
    if id == sys.root() {
        return orbit(id, radius, DVec3::new(1.0, 0.45, 0.7).normalize());
    }
    let sun = sys
        .body_frame_at(id, time)
        .point_to_body(sys.sun_pose(time).centre)
        .normalize();
    let u = sun.any_orthonormal_vector();
    let v = sun.cross(u);
    (0..32)
        .map(|i| {
            let (s, c) = (std::f64::consts::TAU * f64::from(i) / 32.).sin_cos();
            let cam = orbit(id, radius, (sun + u * c + v * s).normalize());
            (cam, illumination(cam, radius, sun))
        })
        .max_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .expect("32 camera directions")
        .0
}

pub(super) fn approach(sys: &SystemDef, id: BodyId, time: SimTime) -> UniverseCamera {
    let radius = sys.body(id).reference_radius();
    let sun = sys
        .body_frame_at(id, time)
        .point_to_body(sys.sun_pose(time).centre)
        .normalize();
    let normal = Face::from_dominant_axis(sun).normal().as_dvec3();
    let angle = 30_f64.to_radians();
    let horizontal = tangent(sun, normal);
    let (s, c) = 75_f64.to_radians().sin_cos();
    let outward =
        normal * angle.sin() + (horizontal * c + normal.cross(horizontal) * s) * angle.cos();
    let target = normal * radius;
    let (mut lo, mut hi) = (0., 5. * radius);
    for _ in 0..36 {
        let d = (lo + hi) * 0.5;
        let p = target + outward * d;
        // Distance to the nearest point of the cube (face, edge or corner).
        if (p - p.clamp(DVec3::splat(-radius), DVec3::splat(radius))).length() < 2. * radius {
            lo = d;
        } else {
            hi = d;
        }
    }
    let mut cam = camera(RefFrame::Body(id), target + outward * hi, -outward, normal);
    cam.fov_y = 32_f64.to_radians();
    cam
}
