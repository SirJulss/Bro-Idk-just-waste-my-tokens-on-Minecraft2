//! The reference of U15's terrain↔cube↔point chain (UNIVERSUM §9 U15, L32 (9)): every lit face of
//! the reference cube that the eye sees, with its exact solid angle from the eye. It tends to
//! `lambert_cube_flux` as the body recedes and has no switch; at 128 px the far-field formula
//! alone is off by about 2 points, which would measure the reference, not the rendering.
use cp_core::math::{DQuat, DVec3};

/// How the chain rows of `probe handover` name their reference; the U15 evaluator requires it.
pub(in crate::universe::measure) const REFERENCE: &str = "exact face solid angles from the eye";

/// Solid angle of the triangle `a`, `b`, `c` (vertices relative to the eye), after Van Oosterom
/// and Strackee: tan(Ω/2) = |a·(b×c)| / (|a||b||c| + (a·b)|c| + (a·c)|b| + (b·c)|a|).
fn triangle(a: DVec3, b: DVec3, c: DVec3) -> f64 {
    let (la, lb, lc) = (a.length(), b.length(), c.length());
    let volume = a.dot(b.cross(c)).abs();
    let denominator = la * lb * lc + a.dot(b) * lc + a.dot(c) * lb + b.dot(c) * la;
    2. * cp_core::det::atan2(volume, denominator)
}

/// Solid angle of face `2·axis + negative` of a cube of half edge `r` about the origin, seen
/// from `eye` (body axes); 0 when the eye does not lie on the face's outer side.
fn face(r: f64, axis: usize, negative: bool, eye: DVec3) -> f64 {
    let sign = if negative { -1. } else { 1. };
    if eye[axis] * sign <= r {
        return 0.;
    }
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let corner = |a: f64, b: f64| {
        let mut p = DVec3::ZERO;
        p[axis] = sign * r;
        p[u] = a * r;
        p[v] = b * r;
        p - eye
    };
    let [c0, c1, c2, c3] = [
        corner(-1., -1.),
        corner(1., -1.),
        corner(1., 1.),
        corner(-1., 1.),
    ];
    triangle(c0, c1, c2) + triangle(c0, c2, c3)
}

/// Integrated flux of the six Lambert faces (+X, −X, +Y, −Y, +Z, −Z albedos) of a cube of half
/// edge `half_edge`, in `lambert_cube_flux`'s units: each lit face's radiance ρ·E·cos/π times its
/// exact solid angle from the eye. `eye` is the eye relative to the cube's centre and `to_sun`
/// the direction to the sun, both in the frame of `orientation`.
pub(in crate::universe::measure) fn exact_cube_flux(
    face_albedo: [f64; 6],
    half_edge: f64,
    orientation: DQuat,
    to_sun: DVec3,
    eye: DVec3,
    irradiance: f64,
) -> f64 {
    let sun = orientation.conjugate() * to_sun.normalize_or_zero();
    let eye = orientation.conjugate() * eye;
    let mut sum = 0.;
    for axis in 0..3 {
        for negative in [false, true] {
            let cosine = if negative { -sun[axis] } else { sun[axis] };
            if cosine > 0. {
                sum += face_albedo[2 * axis + usize::from(negative)]
                    * cosine
                    * face(half_edge, axis, negative, eye);
            }
        }
    }
    sum * irradiance / std::f64::consts::PI
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_universe::lambert_cube_flux;
    use std::f64::consts::PI;

    /// A square of side `s` seen head-on from distance `h` of its plane on its axis:
    /// Ω = 4·asin(s² / (s² + 4h²)). The +Z face of the unit cube lies at z = 1.
    #[test]
    fn a_face_seen_head_on_has_the_closed_form_solid_angle() {
        for z in [1.5, 2., 5., 40., 1e4] {
            let eye = DVec3::new(0., 0., z);
            let h = z - 1.;
            let expected = 4. * (4. / (4. + 4. * h * h)).asin();
            let omega = face(1., 2, false, eye);
            assert!(
                (omega / expected - 1.).abs() < 1e-12,
                "{z}: {omega} {expected}"
            );
            // The opposite face and the four side faces are not seen.
            assert_eq!(face(1., 2, true, eye), 0.);
            for axis in 0..2 {
                assert_eq!(face(1., axis, false, eye) + face(1., axis, true, eye), 0.);
            }
        }
        // From the plane of a face it subtends nothing; just outside it, almost nothing.
        assert_eq!(face(1., 0, false, DVec3::new(1., 0.3, 5.)), 0.);
        assert!(face(1., 0, false, DVec3::new(1. + 1e-9, 0.3, 5.)) < 1e-8);
    }

    const ALBEDO: [f64; 6] = [0.11, 0.13, 0.17, 0.19, 0.23, 0.29];

    fn geometry(phase_deg: f64) -> (DQuat, DVec3, DVec3) {
        let orientation = DQuat::from_rotation_x(0.4) * DQuat::from_rotation_z(-1.1);
        let to_sun = DVec3::new(0.3, -0.5, 0.8).normalize();
        let side = to_sun.any_orthonormal_vector();
        let (sin, cos) = phase_deg.to_radians().sin_cos();
        (orientation, to_sun, to_sun * cos + side * sin)
    }

    /// The same flux by midpoint quadrature over each face: dΩ = |n·v| dA / |v|³.
    fn quadrature(orientation: DQuat, to_sun: DVec3, eye: DVec3, steps: usize) -> f64 {
        let sun = orientation.conjugate() * to_sun;
        let eye = orientation.conjugate() * eye;
        let mut sum = 0.;
        for axis in 0..3 {
            for negative in [false, true] {
                let sign = if negative { -1. } else { 1. };
                if sun[axis] * sign <= 0. || eye[axis] * sign <= 1. {
                    continue;
                }
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let h = 2. / steps as f64;
                let mut omega = 0.;
                for i in 0..steps {
                    for j in 0..steps {
                        let mut p = DVec3::ZERO;
                        p[axis] = sign;
                        p[u] = -1. + (i as f64 + 0.5) * h;
                        p[v] = -1. + (j as f64 + 0.5) * h;
                        let to_point = p - eye;
                        omega += to_point[axis].abs() * h * h / to_point.length().powi(3);
                    }
                }
                sum += ALBEDO[2 * axis + usize::from(negative)] * sun[axis] * sign * omega;
            }
        }
        sum * 3. / PI
    }

    /// Near the cube the exact form is the solid-angle integral; the triangles do not
    /// approximate it.
    #[test]
    fn the_exact_reference_is_the_integral_over_the_faces() {
        for phase in [45., 60., 120.] {
            let (orientation, to_sun, direction) = geometry(phase);
            // 128 px of edge-on size is about 14.6 half edges in a 60° view of 1080 rows.
            for d in [4., 8., 14.6] {
                let eye = direction * d;
                let exact = exact_cube_flux(ALBEDO, 1., orientation, to_sun, eye, 3.);
                let integral = quadrature(orientation, to_sun, eye, 400);
                assert!(integral > 0., "{phase}° at {d}");
                assert!(
                    (exact / integral - 1.).abs() < 1e-5,
                    "{phase}° at {d}: {exact} against {integral}"
                );
            }
        }
    }

    /// Far from the cube the exact form approaches the far-field `lambert_cube_flux` as r/d.
    #[test]
    fn the_exact_reference_tends_to_the_far_field_formula() {
        for phase in [45., 60., 120.] {
            let (orientation, to_sun, direction) = geometry(phase);
            for d in [30., 1e2, 1e3, 1e5] {
                let exact = exact_cube_flux(ALBEDO, 1., orientation, to_sun, direction * d, 3.);
                let far = lambert_cube_flux(ALBEDO, 1., orientation, to_sun, direction, 3., d);
                assert!(exact > 0. && far > 0.);
                assert!(
                    (exact / far - 1.).abs() < 4. / d,
                    "{phase}° at {d}: {exact} against {far}"
                );
            }
        }
    }

    /// One face lit head-on and seen head-on from far away: ρ·E/π · (2r)²/d².
    #[test]
    fn a_single_face_matches_its_lambert_flux() {
        let albedo = [0.5, 0., 0., 0., 0., 0.];
        let flux = exact_cube_flux(albedo, 1., DQuat::IDENTITY, DVec3::X, DVec3::X * 1e6, 2.);
        let expected = 0.5 * 2. / PI * 4. / (1e6 - 1.) / (1e6 - 1.);
        assert!((flux / expected - 1.).abs() < 1e-9, "{flux} {expected}");
        // The unlit faces add nothing, whatever the eye sees.
        let dark = exact_cube_flux(
            albedo,
            1.,
            DQuat::IDENTITY,
            DVec3::NEG_X,
            DVec3::X * 50.,
            2.,
        );
        assert_eq!(dark, 0.);
    }
}
