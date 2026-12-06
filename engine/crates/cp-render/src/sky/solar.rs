//! Per-view projected emitting faces. Edge planes are homogeneous in screen
//! coordinates, so even faces crossing the eye plane need no near-depth clamp.
// The sky is a render-only quadrature, outside the deterministic simulation.
#![allow(clippy::disallowed_methods)]
use super::{MAX_POINTS, SkyFrame, SkyPoint, Uniforms};
use bytemuck::{Pod, Zeroable};
use cp_core::math::{DMat4, DQuat, DVec2, DVec3};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct SolarFace {
    edges: [[f32; 4]; 4],
    // Screen (x,y,1) dotted with these rows gives perspective-correct UV and 1/depth.
    rows: [[f32; 4]; 3],
    normal: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub(super) struct Solar {
    faces: [SolarFace; 3],
    // Directed unit endpoints of the four or six silhouette arcs.
    arcs: [[f32; 4]; 12],
    pub(super) params: [f32; 4], // number of faces, outline edges, core scale, corona scale
    sampling: [f32; 4],          // inverse half edge, projected area, unresolved flag, reserved
    source: [f32; 4],            // centre direction and bounding chord length
    flux_width: [f32; 4],        // full incident RGB and angular e-fold width
    bounds: [f32; 4],            // pixel bounds of the core, expanded for filtering
}

fn solid_angle(a: DVec3, b: DVec3, c: DVec3) -> f64 {
    2.0 * a
        .dot((b - a).cross(c - a))
        .abs()
        .atan2(1.0 + a.dot(b) + b.dot(c) + c.dot(a))
}

// Same positive face-local profile as sky/solar.wgsl. Equal-area weighting is
// essential near a face: equal steps in UV can subtend very different angles.
fn profile(eye: DVec3, axis: usize, face: usize, dir: DVec3) -> f64 {
    let sign = eye[axis].signum();
    let local = eye + dir * ((sign - eye[axis]) / dir[axis]);
    let u = local[(axis + 1) % 3];
    let v = local[(axis + 2) % 3];
    let seed = face as f64;
    let grain = 0.009
        * ((u * 97.0 + seed).sin() * (v * 107.0 - seed).cos()
            + (u * 153.0 + v * 87.0 + seed).sin());
    let spot_u = 0.27 + 0.12 * (seed - 4.0);
    let spot_v = -0.18 - 0.055 * (seed - 4.0);
    let spot = 0.32 * (-((u - spot_u).powi(2) + (v - spot_v).powi(2)) * 180.0).exp();
    (0.4 + 0.6 * dir[axis].abs())
        * (1.0 - 0.2 * u.abs().max(v.abs()).powi(2))
        * (1.0 + grain - spot)
}

fn integrate(tri: [DVec3; 3], level: u32, weight: &impl Fn(DVec3) -> f64) -> f64 {
    let [a, b, c] = tri;
    if level == 0 {
        return solid_angle(a, b, c) * weight((a + b + c).normalize());
    }
    let (ab, bc, ca) = (
        (a + b).normalize(),
        (b + c).normalize(),
        (c + a).normalize(),
    );
    [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]
        .into_iter()
        .map(|t| integrate(t, level - 1, weight))
        .sum()
}

pub(super) fn prepare(f: &SkyFrame, clip: DMat4, u: &mut Uniforms) -> bool {
    let r = f64::from(f.sun_half_edge_m);
    if r <= 0.0 {
        return false;
    }
    let c = DVec3::from_array(f.sun_centre_m.map(f64::from));
    let q = DQuat::from_array(f.sun_rotation.map(f64::from)).normalize();
    let eye = q.conjugate() * (-c / r);
    if eye.abs().max_element() <= 1.0 {
        return false;
    }
    let size = DVec2::new(f64::from(u.viewport[0]), f64::from(u.viewport[1]));
    let inv = clip.inverse();
    // The full projected cube, its truncated corona and the widest splat must all
    // miss the frustum before we can omit both quadrature and the solar shader.
    let distance = c.length();
    let radius = 3.0f64.sqrt() * r;
    if distance > radius {
        let angle = (radius / distance).asin();
        let corona_width = 0.2 * std::f64::consts::PI.sqrt() * (0.5 * angle).sin();
        let reach = angle + 16.0 * corona_width + 18.0 / f64::from(u.viewport[2]);
        if reach < std::f64::consts::FRAC_PI_2 {
            // Each clip-space side bounds a hemisphere. Reject only if the
            // entire padded angular disc is outside one of those hemispheres.
            let w = clip.row(3).truncate();
            let margin = -distance * reach.sin();
            for axis in [clip.row(0).truncate(), clip.row(1).truncate()] {
                for plane in [w + axis, w - axis] {
                    if plane.dot(c) < margin * plane.length() {
                        return false;
                    }
                }
            }
        }
    }
    let dx = inv.x_axis.truncate() * (2.0 / size.x);
    let dy = inv.y_axis.truncate() * (-2.0 / size.y);
    let base = (inv.w_axis - inv.x_axis + inv.y_axis).truncate();
    let screen_plane = |n: DVec3| DVec3::new(n.dot(dx), n.dot(dy), n.dot(base));
    let wire = |p: DVec3| p.as_vec3().extend(0.0).to_array();
    let mut omega = 0.;
    let mut integral = 0.;
    let mut perimeter = 0.;
    let mut area = 0.;
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = -lo;
    let mut near = false;
    let mut n_faces = 0;
    let mut n_edges = 0;
    for axis in 0..3 {
        if eye[axis].abs() <= 1.0 {
            continue;
        }
        let sign = eye[axis].signum();
        let face = 2 * axis + usize::from(sign < 0.0);
        let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
        let axes = [DVec3::X, DVec3::Y, DVec3::Z];
        let normal = axes[axis] * sign;
        let local = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
            .map(|(x, y)| normal + x * axes[a] + y * axes[b] - eye);
        let dirs = local.map(DVec3::normalize);
        let points = local.map(|v| clip * ((q * v) * r).extend(0.0));
        let front = points.iter().all(|p| p.w > 0.);
        near |= !front && points.iter().any(|p| p.w > 0.);
        let pixels =
            front.then(|| points.map(|v| DVec2::new(v.x, -v.y) / v.w * size * 0.5 + size * 0.5));
        let data = &mut u.solar.faces[n_faces];
        let denominator = screen_plane(q * axes[axis]) / (sign - eye[axis]);
        data.rows = [
            wire(screen_plane(q * axes[a]) + eye[a] * denominator),
            wire(screen_plane(q * axes[b]) + eye[b] * denominator),
            wire(denominator),
        ];
        data.normal = (q * normal).as_vec3().extend(face as f32).to_array();
        for i in 0..4 {
            let j = (i + 1) % 4;
            let mut n = local[i].cross(local[j] - local[i]);
            if n.dot(normal - eye) < 0.0 {
                n = -n;
            }
            let edge = screen_plane(q * n);
            data.edges[i] = wire(edge / edge.truncate().length().max(edge.z.abs() * 1e-12));
            let (adjacent, side) = [(b, -1.), (a, 1.), (b, 1.), (a, -1.)][i];
            if eye[adjacent] * side <= 1.0 {
                u.solar.arcs[n_edges * 2] = wire(q * dirs[i]);
                u.solar.arcs[n_edges * 2 + 1] = wire(q * dirs[j]);
                perimeter += dirs[i].cross(dirs[j]).length().atan2(dirs[i].dot(dirs[j]));
                n_edges += 1;
            }
            if let Some(pixels) = pixels {
                lo = lo.min(pixels[i]);
                hi = hi.max(pixels[i]);
            }
        }
        let mut face_integral = 0.;
        let mut face_angle = 0.;
        for [i, j, k] in [[0, 1, 2], [0, 2, 3]] {
            let tri = [dirs[i], dirs[j], dirs[k]];
            face_angle += solid_angle(tri[0], tri[1], tri[2]);
            face_integral += integrate(tri, 3, &|dir| profile(eye, axis, face, dir));
            if let Some(pixels) = pixels {
                area += (pixels[j] - pixels[i])
                    .perp_dot(pixels[k] - pixels[i])
                    .abs()
                    * 0.5;
            }
        }
        omega += face_angle;
        integral += face_integral;
        n_faces += 1;
    }
    let dir = c.normalize();
    let forward = (clip * dir.extend(0.0)).w;
    let unresolved = !near && area < 1.5 * 1.5 && forward > 0.;
    if unresolved {
        u.points[MAX_POINTS] = SkyPoint {
            direction: dir.as_vec3().to_array(),
            depth: (0.1 / c.length()) as f32,
            flux_rgb: f.sun_flux_rgb.map(|v| v * f.exposure * f.sun_visible),
            weight: 1.0,
        };
        if area < 1e-10 {
            return true;
        }
    }
    if near {
        lo = DVec2::ZERO;
        hi = size;
    }
    let width = 0.1 * omega.sqrt();
    // Spherical parallel-curve perimeter at distance t is
    // perimeter*cos(t) + (2π-Ω)*sin(t). Integrate against exp(-t/width).
    let corona = (perimeter * width + (std::f64::consts::TAU - omega) * width * width)
        / (1. + width * width);
    let max_angle = (3.0_f64.sqrt() * r / c.length()).min(1.).asin();
    let reach = if c.length() <= 3.0_f64.sqrt() * r {
        std::f64::consts::PI
    } else {
        max_angle + 16.0 * width + 2. / f64::from(u.viewport[2])
    };
    u.solar.source = dir
        .as_vec3()
        .extend((2.0 * (0.5 * reach.min(std::f64::consts::PI)).sin()) as f32)
        .to_array();
    u.solar.params = [
        n_faces as f32,
        n_edges as f32,
        ((1. - 1e-6) / integral) as f32,
        (1e-6 / corona) as f32,
    ];
    u.solar.flux_width = [
        f.sun_flux_rgb[0],
        f.sun_flux_rgb[1],
        f.sun_flux_rgb[2],
        width as f32,
    ];
    u.solar.bounds = [
        (lo.x - 1.) as f32,
        (lo.y - 1.) as f32,
        (hi.x + 1.) as f32,
        (hi.y + 1.) as f32,
    ];
    u.solar.sampling = [
        (1. / r) as f32,
        if near { f32::MAX } else { area as f32 },
        f32::from(unresolved),
        0.,
    ];
    unresolved
}
