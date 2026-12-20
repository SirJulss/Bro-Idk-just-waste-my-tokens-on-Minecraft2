use super::{BodyId, DVec3, Masks, View};
use cp_core::face::Face;
use cp_universe::GravityField;

/// Both positions are in the receiver's body frame. At equinox the
/// direction from the centre is tangent to the polar face, but at the
/// surface the centre of the star is already below the horizon.
fn sunlit(point: DVec3, star: DVec3) -> bool {
    let up = Face::from_dominant_axis(point).normal().as_dvec3();
    up.dot(star - point) > 0.
}

pub(super) fn dusk(
    view: &View<'_>,
    moon: BodyId,
    centre: DVec3,
    sun: DVec3,
    radius: f64,
    in_moon: impl Fn(DVec3) -> DVec3,
    masks: &mut Masks,
) {
    let Some(depth) = view.frame.depth_m else {
        return;
    };
    let axis = (centre - view.eye).normalize();
    let half = radius / (centre - view.eye).length();
    for (i, &z) in depth.iter().enumerate() {
        let ray = view.ray(i);
        let angular = ray.normalize().dot(axis);
        if angular < 1. - 5. * half * half {
            continue;
        }
        let r2 = 2. * (1. - angular) / (half * half);
        if z == 0. {
            if (4.0..=9.0).contains(&r2) {
                masks.mark(i, 2);
            }
            continue;
        }
        if !view.accepts(i, moon) {
            continue;
        }
        let p = in_moon(view.eye + ray * f64::from(z));
        if (p.abs().max_element() - radius).abs() > 0.15 * radius {
            continue;
        }
        masks.mark(i, usize::from(!sunlit(p, sun)));
    }
}

/// A ray grazing a cube touches the smallest concentric cube that intersects
/// that ray. Its L-infinity distance has a minimum where two signed coordinate
/// lines meet. The remaining coordinate runs along the corresponding edge.
pub(in super::super) fn limb_region(
    eye: DVec3,
    ray: DVec3,
    radius: f64,
    height: f64,
) -> Option<bool> {
    let d = -eye.dot(ray);
    if d <= 0. || (eye + d * ray).length_squared() > 3. * (radius + height) * (radius + height) {
        return None;
    }
    let mut best = f64::INFINITY;
    let mut edge = 0.;
    for a in 0..3 {
        let b = (a + 1) % 3;
        for sign in [-1., 1.] {
            let den = ray[a] - sign * ray[b];
            if den.abs() < 1e-14 {
                continue;
            }
            let t = (sign * eye[b] - eye[a]) / den;
            if t <= 0. {
                continue;
            }
            let contact = (eye + ray * t).abs();
            let dist = contact.max_element();
            if dist < best {
                best = dist;
                edge = contact.min_element();
            }
        }
    }
    if best <= radius || best > radius + height {
        return None;
    }
    if edge >= 0.85 * best {
        Some(true)
    } else if edge <= 0.15 * best {
        Some(false)
    } else {
        None
    }
}

/// The projected corner or edge supplies the sector only. Require a point
/// inside the actual rounded air shell on the same sky ray. The level at
/// the cube contact alone can miss a short chord a little farther away.
fn crosses_air(eye: DVec3, ray: DVec3, gravity: &GravityField, height: f64) -> bool {
    fn segment(
        centre: DVec3,
        half: DVec3,
        gravity: &GravityField,
        height: f64,
        remaining: u32,
    ) -> bool {
        // limb_region already excludes any intersection with the solid cube.
        if gravity.altitude(centre) < height {
            return true;
        }
        // Outside the cube the rounded level increases in each absolute
        // coordinate. The point nearest to zero in this segment's bounding
        // box gives a lower bound even if it is not itself on the ray.
        let nearest = (centre.abs() - half.abs()).max(DVec3::ZERO);
        if remaining == 0 || gravity.altitude(nearest) >= height {
            return false;
        }
        let next = 0.5 * half;
        segment(centre - next, next, gravity, height, remaining - 1)
            || segment(centre + next, next, gravity, height, remaining - 1)
    }

    // Clip to the sphere enclosing the outer cube. 28 bisections leave
    // less than 0.4 mm along a full diameter at Heimat's air top.
    let centre = eye - ray * eye.dot(ray);
    let outer = gravity.reference_radius() + height;
    let chord2 = 3. * outer * outer - centre.length_squared();
    chord2 > 0. && segment(centre, ray * chord2.sqrt(), gravity, height, 28)
}

pub(super) fn orbit(
    view: &View<'_>,
    home: BodyId,
    gravity: &GravityField,
    height: f64,
    sun: DVec3,
    masks: &mut Masks,
) {
    let Some(depth) = view.frame.depth_m else {
        return;
    };
    let radius = gravity.reference_radius();
    let centre = (-view.eye).normalize();
    let outer = 1.8 * (radius + height) / view.eye.length();
    for (i, &z) in depth.iter().enumerate() {
        let ray = view.ray(i);
        if z == 0. {
            let axis = ray.normalize();
            let distance = 2. * (1. - axis.dot(centre));
            if distance > outer * outer && distance < 2. * outer * outer {
                masks.mark(i, 1);
            }
            if let Some(corner) = limb_region(view.eye, axis, radius, height)
                && crosses_air(view.eye, axis, gravity, height)
            {
                masks.mark(i, if corner { 2 } else { 3 });
            }
            continue;
        }
        if !view.accepts(i, home) {
            continue;
        }
        let p = view.eye + ray * f64::from(z);
        if (p.abs().max_element() - radius).abs() > 0.15 * radius {
            continue;
        }
        masks.mark(i, 4);
        if !sunlit(p, sun) {
            masks.mark(i, 0);
        }
    }
}
