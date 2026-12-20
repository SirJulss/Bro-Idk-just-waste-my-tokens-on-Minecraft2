//! Per-view projected emitting faces. Edge planes are homogeneous in screen
//! coordinates, so even faces crossing the eye plane need no near-depth clamp.
// The sky is a render-only quadrature, outside the deterministic simulation.
#![allow(clippy::disallowed_methods)]
use super::{CORONA_REACH, CORONA_SHARE, CORONA_WIDTH, MAX_POINTS, SkyFrame, SkyPoint, Uniforms};
use bytemuck::{Pod, Zeroable};
use cp_core::math::{DMat4, DQuat, DVec2, DVec3};

#[cfg(test)]
mod gpu;
#[cfg(test)]
mod tests;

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
    // Directed unit endpoints of the four or six silhouette arcs. In E5 the spare
    // components hold their distances from the eye in half edges.
    arcs: [[f32; 4]; 12],
    pub(super) params: [f32; 4], // number of faces, outline edges, core scale, corona scale
    sampling: [f32; 4], // inverse half edge, projected area, unresolved flag, glare or hidden share
    source: [f32; 4],   // centre direction and bounding chord length
    flux_width: [f32; 4], // full incident RGB and angular e-fold width
    bounds: [f32; 4],   // pixel bounds of the core, expanded for filtering
    texture: [f32; 4], // pattern share, E5 visual detail, surface view's share or minus the halo, edge codes
}

fn solid_angle(a: DVec3, b: DVec3, c: DVec3) -> f64 {
    2.0 * a
        .dot((b - a).cross(c - a))
        .abs()
        .atan2(1.0 + a.dot(b) + b.dot(c) + c.dot(a))
}

/// The sunspots of `shader/wgsl/sky/solar_face.wgsl`: three per face, (u, v, umbra radius,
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
/// Granule cells across a face: 40, 20 per unit of face UV (`solar_face.wgsl`).
const GRANULES_PER_FACE: f64 = 40.0;

fn smooth(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Same positive face-local profile as sky/solar_face.wgsl, without the granulation, which is
// mean-free there. Equal-area weighting is essential near a face: equal steps in UV can subtend
// very different angles. `texture` is the share of the pattern (`solar_face.wgsl`).
fn profile(eye: DVec3, axis: usize, face: usize, dir: DVec3, texture: f64) -> f64 {
    let sign = eye[axis].signum();
    let local = eye + dir * ((sign - eye[axis]) / dir[axis]);
    let uv = DVec2::new(local[(axis + 1) % 3], local[(axis + 2) % 3]);
    let edge = uv.x.abs().max(uv.y.abs());
    let shade = |k: usize| {
        let [u, v, umbra, penumbra] = SPOTS[face * 3 + k];
        let d = uv.distance(DVec2::new(u, v));
        (0.30 + 0.70 * smooth(0.55 * umbra, umbra, d)) * (0.78 + 0.22 * smooth(umbra, penumbra, d))
    };
    // A small sun shows the first spot soft, the pattern all three with umbra and penumbra.
    let [u, v, ..] = SPOTS[face * 3];
    let soft = 1.0 - 0.32 * (-180.0 * uv.distance_squared(DVec2::new(u, v))).exp();
    let spots = soft + texture * (shade(0) * shade(1) * shade(2) - soft);
    (0.4 + 0.6 * dir[axis].abs())
        * (1.0 - 0.2 * edge * edge)
        * spots
        * (1.0 - 0.35 * texture * edge * edge)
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

/// The physical cube edge (0..12) between two faces, independent of which of them is visible,
/// plus 16 where the arc runs against the edge's own direction. It seeds the prominences.
fn edge_code(axis: usize, sign: f64, other: usize, side: f64, forward: bool) -> u32 {
    let free = 3 - axis - other;
    let mut positive = [0; 3];
    positive[axis] = u32::from(sign > 0.);
    positive[other] = u32::from(side > 0.);
    let index = 4 * free as u32 + 2 * positive[(free + 1) % 3] + positive[(free + 2) % 3];
    index | u32::from(!forward) << 4
}

/// Angular edge lengths (degrees) between which a live frame turns from the blinding sun to
/// its surface. From about half a degree the cube shows its warm faces, brighter than anything
/// around it: the sun in the sky of a planet is the star that one can fly to.
const SURFACE_VIEW: [f64; 2] = [0.2, 6.];
/// Angle (radians) around the sun within which the air of a live sky glows (background.wgsl).
const AUREOLE: f64 = 0.157;

/// Deepen the filter's amber while preserving its incident luminance.
/// The physical sky, unresolved sun and eclipse photometer keep their spectra.
pub(super) fn appearance(s: &mut Solar, visual: bool, filtered: bool) {
    if filtered {
        // The eyepiece's filter already shows the surface at its own light.
        s.texture[2] = 0.;
    }
    let fraction = s.texture[0];
    if !visual || (fraction <= 0. && s.texture[2] <= 0.) {
        return;
    }
    s.texture[1] = 1.;
    if filtered {
        let [r, g, b, width] = s.flux_width;
        let before = DVec3::new(r.into(), g.into(), b.into());
        let y = DVec3::new(0.2126, 0.7152, 0.0722);
        let after = before * DVec3::new(1.18, 0.88, 0.54);
        if y.dot(after) > 0. {
            let tint = after * (y.dot(before) / y.dot(after));
            s.flux_width = before
                .lerp(tint, fraction.into())
                .as_vec3()
                .extend(width)
                .to_array();
        }
    }
}

pub(super) fn prepare(f: &SkyFrame, clip: DMat4, u: &mut Uniforms, visual: bool) -> bool {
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
    let aureole = if visual && f.air.up_column[3] > 0. {
        AUREOLE
    } else {
        0.
    };
    // The full projected cube, its truncated corona and the widest splat must all
    // miss the frustum before we can omit both quadrature and the solar shader.
    let distance = c.length();
    let radius = 3.0f64.sqrt() * r;
    if distance > radius {
        let angle = (radius / distance).asin();
        // The bounding cap of the cube bounds its solid angle: Ω ≤ 4π sin²(angle / 2).
        let corona_width = CORONA_WIDTH * 2.0 * std::f64::consts::PI.sqrt() * (0.5 * angle).sin();
        let reach =
            (angle + CORONA_REACH * corona_width + 18.0 / f64::from(u.viewport[2])).max(aureole);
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
    // The visible faces' spherical triangles (axis, face, corners): the normalising integral needs
    // the pattern's share, which follows from the projected area of all faces.
    let mut triangles = Vec::with_capacity(6);
    let mut perimeter = 0.;
    let mut area = 0.;
    let mut lo = DVec2::splat(f64::INFINITY);
    let mut hi = -lo;
    let mut near = false;
    let mut n_faces = 0;
    let mut n_edges = 0;
    let mut edges = 0;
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
                if visual {
                    let free = 3 - axis - adjacent;
                    let forward = local[j][free] > local[i][free];
                    // Five bits for each of at most six arcs. The shader undoes the
                    // perspective along the edge with the distances of its two ends.
                    edges |= edge_code(axis, sign, adjacent, side, forward) << (5 * n_edges);
                    u.solar.arcs[n_edges * 2][3] = local[i].length() as f32;
                    u.solar.arcs[n_edges * 2 + 1][3] = local[j].length() as f32;
                }
                perimeter += dirs[i].cross(dirs[j]).length().atan2(dirs[i].dot(dirs[j]));
                n_edges += 1;
            }
            if let Some(pixels) = pixels {
                lo = lo.min(pixels[i]);
                hi = hi.max(pixels[i]);
            }
        }
        let mut face_angle = 0.;
        for [i, j, k] in [[0, 1, 2], [0, 2, 3]] {
            let tri = [dirs[i], dirs[j], dirs[k]];
            face_angle += solid_angle(tri[0], tri[1], tri[2]);
            triangles.push((axis, face, tri));
            if let Some(pixels) = pixels {
                area += (pixels[j] - pixels[i])
                    .perp_dot(pixels[k] - pixels[i])
                    .abs()
                    * 0.5;
            }
        }
        omega += face_angle;
        n_faces += 1;
    }
    // The granulation and the edge darkening fade in as the granules grow from 3 to 6 pixels
    // (beauty round 1, action 5): smaller, they would alias, and U8 reads the face profile with
    // the unit pattern.
    let texture = if near {
        1.
    } else if n_faces > 0 {
        smooth(3., 6., (area / n_faces as f64).sqrt() / GRANULES_PER_FACE)
    } else {
        0.
    };
    let integral: f64 = triangles
        .iter()
        .map(|&(axis, face, tri)| integrate(tri, 3, &|dir| profile(eye, axis, face, dir, texture)))
        .sum();
    let dir = c.normalize();
    let forward = (clip * dir.extend(0.0)).w;
    let unresolved = !near && area < 1.5 * 1.5 && forward > 0.;
    // The splat of the last point slot: the whole unresolved sun, or the glare share of a small
    // resolved one.
    let splat = SkyPoint {
        direction: dir.as_vec3().to_array(),
        depth: (0.1 / c.length()) as f32,
        flux_rgb: f.sun_flux_rgb.map(|v| v * f.exposure * f.sun_visible),
        weight: 1.0,
    };
    if unresolved {
        u.points[MAX_POINTS] = splat;
        if visual {
            // The splat's live law (splat.wgsl), however far away the sun is.
            u.solar.sampling[2] = 1.;
            u.solar.texture[3] = f32::from_bits(1);
        }
        if area < 1e-10 {
            return true;
        }
    }
    // A live sun has its halo instead (solar_e5.wgsl).
    let glare = if visual || unresolved || near || forward <= 0. {
        0.
    } else {
        resolved_glare(f, dir, forward, f64::from(u.viewport[2]), area)
    };
    if glare > 0. {
        u.points[MAX_POINTS] = splat;
    }
    if near {
        lo = DVec2::ZERO;
        hi = size;
    }
    let width = CORONA_WIDTH * omega.sqrt();
    // Spherical parallel-curve perimeter at distance t is
    // perimeter*cos(t) + (2π-Ω)*sin(t). Integrate against exp(-t/width).
    let corona = (perimeter * width + (std::f64::consts::TAU - omega) * width * width)
        / (1. + width * width);
    let max_angle = (3.0_f64.sqrt() * r / c.length()).min(1.).asin();
    let reach = if c.length() <= 3.0_f64.sqrt() * r {
        std::f64::consts::PI
    } else {
        (max_angle + CORONA_REACH * width + 2. / f64::from(u.viewport[2])).max(aureole)
    };
    u.solar.source = dir
        .as_vec3()
        .extend((2.0 * (0.5 * reach.min(std::f64::consts::PI)).sin()) as f32)
        .to_array();
    u.solar.params = [
        n_faces as f32,
        n_edges as f32,
        ((1. - CORONA_SHARE) / integral) as f32,
        (CORONA_SHARE / corona) as f32,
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
        glare as f32,
    ];
    let surface = if visual {
        let angle = (2. * r / c.length()).to_degrees();
        let share = smooth(SURFACE_VIEW[0], SURFACE_VIEW[1], angle);
        // Below zero: the strength of the blaze's halo.
        if share > 0. {
            // The surface view has no glare share. It takes the hidden share of the sun instead.
            u.solar.sampling[3] = 1. - f.sun_visible;
            share
        } else {
            -f64::from(f.sun_visible)
        }
    } else {
        0.
    };
    u.solar.texture = [texture as f32, 0., surface as f32, f32::from_bits(edges)];
    unresolved || glare > 0.
}

/// `extinction` of `sky/wgsl/common.wgsl`: the camera's air along `dir`.
fn extinction(f: &SkyFrame, dir: DVec3) -> DVec3 {
    let [x, y, z, column] = f.air.up_column.map(f64::from);
    if column <= 0. {
        return DVec3::ONE;
    }
    let sine = dir.dot(DVec3::new(x, y, z)).clamp(-0.034899497, 1.);
    let mass = 1. / (sine + 0.50572 * (sine.asin().to_degrees() + 6.07995).powf(-1.6364)).max(0.02);
    let k = DVec3::new(
        f64::from(f.air.extinction_day[0]),
        f64::from(f.air.extinction_day[1]),
        f64::from(f.air.extinction_day[2]),
    );
    (-k * (column * mass)).exp()
}

/// The glare share of a resolved sun of projected `area` (px²): the share its splat gives the
/// glare at 1.5 px (8 % of a bright source, `splat.wgsl`), so the displayed sun does not jump
/// where the cube takes over from the splat (§6.4), fading out as the cube grows to 16 px, the
/// glare's radius, beyond which a glare round the centre would sit inside the disc. Energy is
/// conserved: the cube's core and corona give up the same share (`background.wgsl`).
fn resolved_glare(f: &SkyFrame, dir: DVec3, forward: f64, focal: f64, area: f64) -> f64 {
    let flux = DVec3::from_array(f.sun_flux_rgb.map(f64::from))
        * f64::from(f.exposure * f.sun_visible)
        * extinction(f, dir)
        * (focal * focal / (forward * forward * forward));
    0.08 * smooth(4., 32., flux.max_element()) * (1. - smooth(1.5, 16., area.sqrt()))
}
