//! L11 through the real G-buffer and HDR target. The -Z mirror normal is exactly
//! representable in RGB10A2. Its plane is six metres in front of the camera.
use super::*;
use cp_core::math::DVec2;

const DEPTH: f64 = 6.;
const FLUX: f32 = 0.02;

fn project(point: DVec3, focal: f64) -> DVec2 {
    // Reflect the corner in z=DEPTH, then project through the +Z camera.
    DVec2::splat(32.) - point.truncate() * (focal / (2. * DEPTH - point.z))
}

fn read(image: &[[f32; 4]], at: DVec2) -> f64 {
    let p = at - DVec2::splat(0.5);
    let d = p - p.floor();
    let x = p.x.floor() as usize;
    let y = p.y.floor() as usize;
    let row = |j: usize| {
        f64::from(image[64 * j + x][0]) * (1. - d.x) + f64::from(image[64 * j + x + 1][0]) * d.x
    };
    row(y) * (1. - d.y) + row(y + 1) * d.y
}

/// The sunspots of `sky/solar_face.wgsl` (beauty round 1): three per face, (u, v, umbra radius,
/// penumbra radius) in face UV.
const SPOTS: [[f64; 4]; 18] = [
    [-0.21, 0.04, 0.045, 0.085],
    [0.45, 0.52, 0.06, 0.11],
    [-0.55, -0.47, 0.035, 0.07],
    [-0.09, -0.015, 0.045, 0.085],
    [0.31, -0.58, 0.06, 0.11],
    [-0.42, 0.55, 0.035, 0.07],
    [0.03, -0.07, 0.045, 0.085],
    [-0.62, 0.21, 0.06, 0.11],
    [0.48, 0.61, 0.035, 0.07],
    [0.15, -0.125, 0.045, 0.085],
    [-0.38, -0.55, 0.06, 0.11],
    [0.6, 0.33, 0.035, 0.07],
    [0.27, -0.18, 0.045, 0.085],
    [-0.4, 0.46, 0.06, 0.11],
    [-0.52, -0.35, 0.035, 0.07],
    [0.39, -0.235, 0.045, 0.085],
    [-0.25, 0.58, 0.06, 0.11],
    [0.58, 0.47, 0.035, 0.07],
];

// The face pattern a mirror ray sees (texture share 0): §6.4's profile with each face's first spot
// soft, without the spots' umbrae, the granulation and the edge darkening, which only the sky
// draws once the sun is large.
fn profile(mu: f64, uv: DVec2, face: usize) -> f64 {
    let [u, v, ..] = SPOTS[3 * face];
    let spot = 1. - 0.32 * det::exp(-180. * uv.distance_squared(DVec2::new(u, v)));
    (0.4 + 0.6 * mu) * (1. - 0.2 * det::powi(uv.abs().max_element(), 2)) * spot
}

// Independent first hit and midpoint quadrature on the visible face surfaces
// (dΩ = cos(theta) dA / distance²). The shader integrates spherical triangles.
fn reference(eye: DVec3, ray: DVec3, flux: f64) -> f64 {
    let mut integral = 0.;
    let mut weight = 0.;
    for axis in 0..3 {
        if eye[axis].abs() <= 1. {
            continue;
        }
        let side = eye[axis].signum();
        let face = 2 * axis + usize::from(side < 0.);
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let t = (side - eye[axis]) / ray[axis];
        let hit = eye + ray * t;
        if t > 0. && hit[u].abs() <= 1. && hit[v].abs() <= 1. {
            weight = profile(ray[axis].abs(), DVec2::new(hit[u], hit[v]), face);
        }
        let step = 2. / 64.;
        for i in 0..64 {
            for j in 0..64 {
                let uv = (DVec2::new(f64::from(i), f64::from(j)) + 0.5) * step - 1.;
                let mut p = DVec3::ZERO;
                p[axis] = side;
                p[u] = uv.x;
                p[v] = uv.y;
                let delta = p - eye;
                let mu = delta[axis].abs() / delta.length();
                integral += profile(mu, uv, face) * mu / delta.length_squared() * step * step;
            }
        }
    }
    flux * (1. - 1e-6) * weight / integral
}

#[test]
#[allow(clippy::print_stderr)] // Archive measured contour displacements with the gate.
fn cube_sun_on_an_ideal_mirror_and_zero_core_in_the_active_background() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::with_material(
        &gpu,
        false,
        GpuMaterial {
            metallic: 1.,
            roughness: 0.,
            average_color: [1.; 3],
            ..Default::default()
        },
    );
    cube.renderer.set_space(1., 0.);
    let camera = DVec3::new(16., 16., 2.);
    cube.camera = Camera::look_at(camera, camera + DVec3::Z, DVec3::Y, 1.);
    cube.lighting = Lighting {
        up: -Vec3::Z,
        sun_direction: -Vec3::Z,
        sun_color: Vec3::ZERO,
        ambient: 0.,
        ..Lighting::default()
    };
    let mut u = table();
    u.exposure_fill[0] = 1.;
    u.lights[0].centre_radius = [0., 0., 14., 8.];
    u.lights[0].solar_rgb = [FLUX, FLUX, FLUX, 0.];
    u.lights[0].sun_angle = [0., 0., -1., 0.01];
    for (distance, fov) in [(40., 60_f32), (40., 2.), (40_000., 60.), (40_000., 2.)] {
        let centre = DVec3::new(0., 0., -distance);
        cube.camera.fov_y = fov.to_radians();
        let focal = 32. / det::tan(f64::from(cube.camera.fov_y) * 0.5);
        let radius = (2. * DEPTH - centre.z) * 13.25 / (focal + 13.25);
        let mut worst = 0.0_f64;
        let mut checked = 0;
        for q in [
            DQuat::IDENTITY,
            DQuat::from_rotation_y(0.74),
            DQuat::from_rotation_x(0.52) * DQuat::from_rotation_y(0.74),
        ] {
            u.star = centre.as_vec3().extend(radius as f32).to_array();
            u.star_rotation = q.as_quat().to_array();
            cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
            cube.render(&gpu);
            let hdr = cube.hdr(&gpu);
            assert!(hdr.iter().all(|px| px[3] == 0.));
            let radiance = |at: DVec2| {
                let slopes = (DVec2::splat(32.) - at) / focal;
                let origin = slopes.extend(1.) * DEPTH;
                let eye = q.conjugate() * (origin - centre) / radius;
                let ray = q.conjugate() * slopes.extend(-1.).normalize();
                let body_centre = DVec3::new(0., 0., 14.);
                let flux = f64::from(FLUX) * body_centre.distance_squared(centre)
                    / origin.distance_squared(centre);
                reference(eye, ray, flux)
            };
            let corners: [DVec2; 8] = std::array::from_fn(|i| {
                let s = |axis: usize| if i & (1usize << axis) == 0 { -1. } else { 1. };
                project(centre + q * DVec3::new(s(0), s(1), s(2)) * radius, focal)
            });
            let screen_centre = project(centre, focal);
            for (i, &a) in corners.iter().enumerate() {
                for axis in 0..3 {
                    if i & (1 << axis) != 0 {
                        continue;
                    }
                    let edge = corners[i | (1 << axis)] - a;
                    if edge.length() < 1. {
                        continue;
                    }
                    let mut n = edge.normalize().perp();
                    if n.dot(screen_centre - a) > 0. {
                        n = -n;
                    }
                    // A convex hull edge supports every projected corner.
                    if corners.iter().any(|&p| n.dot(p - a) > 1e-8) {
                        continue;
                    }
                    for j in 2..edge.length() as usize - 1 {
                        let at = a + edge.normalize() * j as f64;
                        // Approach the edge from its visible face. This compares
                        // against the local full radiance, including its face pattern.
                        let half = 0.5 * radiance(at - 1e-5 * n);
                        assert!(half > 0.);
                        let (mut lo, mut hi) = (-0.5, 0.5);
                        assert!(
                            read(&hdr, at + lo * n) >= half && read(&hdr, at + hi * n) <= half,
                            "mirror contour outside ±0.5 px at {at:?}, FOV {fov}"
                        );
                        for _ in 0..10 {
                            let mid = 0.5 * (lo + hi);
                            if read(&hdr, at + mid * n) >= half {
                                lo = mid;
                            } else {
                                hi = mid;
                            }
                        }
                        worst = det::max(worst, det::max(lo.abs(), hi.abs()));
                        checked += 1;
                    }
                }
            }
            for x in [32, 42] {
                let expected = radiance(DVec2::new(x as f64 + 0.5, 32.5));
                let actual = f64::from(hdr[32 * 64 + x][0]);
                assert!(
                    expected > 0. && (actual / expected - 1.).abs() <= 0.02,
                    "mirror radiance {actual}, reference {expected}, FOV {fov}"
                );
            }
        }
        assert!(checked > 200);
        eprintln!("mirror at {distance} m, {fov}°: {checked} contour samples, max {worst:.3} px");
    }

    // Aim the empty view directly at an emitting star, with nonzero legacy
    // sun colour as a positive control for the same pixels.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    cube.camera = Camera::look_at(camera, camera - DVec3::Z, DVec3::Y, 0.04);
    cube.lighting.sun_color = Vec3::ONE;
    cube.render(&gpu);
    assert!(cube.hdr(&gpu).iter().all(|&px| px == [0., 0., 0., 1.]));
    cube.renderer.set_universe(&gpu, None).unwrap();
    cube.render(&gpu);
    assert!(cube.hdr(&gpu)[32 * 64 + 32][0] > 1.);
}
