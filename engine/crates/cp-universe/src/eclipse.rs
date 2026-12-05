//! Perspective coverage of a rotating stellar box. All poses are in system metres.
use cp_core::{
    det,
    math::{DQuat, DVec2, DVec3},
};

/// Oriented box with local-to-system rotation and half extents in metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obb {
    pub centre: DVec3,
    pub rotation: DQuat,
    pub half_extent: DVec3,
}

impl Obb {
    /// Eight observer-relative vertices, ordered by positive X, Y, Z sign bits.
    pub fn corners(&self, observer: DVec3) -> [DVec3; 8] {
        let c = self.centre - observer;
        self.offsets().map(|p| c + p)
    }

    fn offsets(&self) -> [DVec3; 8] {
        core::array::from_fn(|i| {
            let sign = |mask| if i & mask == 0usize { -1.0 } else { 1.0 };
            self.rotation * (DVec3::new(sign(1), sign(2), sign(4)) * self.half_extent)
        })
    }

    /// CCW gnomonic outline in the centre-facing plane (most separated slab
    /// normal if a corner is behind the eye). X is z.any_orthonormal_vector(),
    /// Y is z cross X. Interior and collinear corners are omitted.
    pub fn projected_silhouette(&self, observer: DVec3) -> Vec<DVec2> {
        let corners = self.offsets();
        let Some(projection) = self.projection(observer, &corners) else {
            return Vec::new();
        };
        convex_hull(corners.map(projection))
    }

    fn projection(&self, observer: DVec3, corners: &[DVec3; 8]) -> Option<impl Fn(DVec3) -> DVec2> {
        let eye = self.local_eye(observer);
        let separation = eye.abs() - self.half_extent;
        let mut axis = 0;
        for i in 1..3 {
            if separation[i] > separation[axis] {
                axis = i;
            }
        }
        if separation[axis] <= 0.0 {
            return None;
        }
        let delta = self.centre - observer;
        let mut z = delta.normalize();
        let slab = corners.iter().any(|v| delta.length() + v.dot(z) <= 0.);
        if slab {
            let mut inward = DVec3::ZERO;
            inward[axis] = -eye[axis].signum();
            z = self.rotation * inward;
        }
        let x = z.any_orthonormal_vector();
        let y = z.cross(x);
        // Keep corner offsets separate: at galactic map distances adding a
        // half edge to the centre can collapse all eight vertices to one f64.
        let centre = if slab {
            DVec2::new(delta.dot(x), delta.dot(y))
        } else {
            DVec2::ZERO
        };
        let depth = delta.dot(z);
        Some(move |p: DVec3| (centre + DVec2::new(p.dot(x), p.dot(y))) / (depth + p.dot(z)))
    }

    fn local_eye(&self, observer: DVec3) -> DVec3 {
        self.rotation.conjugate() * (observer - self.centre)
    }
}

fn convex_hull(mut points: [DVec2; 8]) -> Vec<DVec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut hull = Vec::<DVec2>::with_capacity(9);
    for _ in 0..2 {
        let start = hull.len();
        for p in points {
            while hull.len() >= start + 2 {
                let b = hull[hull.len() - 1];
                let a = hull[hull.len() - 2];
                if (b - a).perp_dot(p - b) > 0. {
                    break;
                }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
        points.reverse();
    }
    hull
}

/// A conservative cone and depth interval enclosing every observer-to-corner segment.
pub(crate) fn candidate(observer: DVec3, star: &Obb, b: &Obb) -> bool {
    let delta = star.centre - observer;
    let radius = star.half_extent.length();
    let centre = b.centre - observer;
    let bound = b.half_extent.length();
    let d = delta.length();
    if d <= radius {
        return true;
    }
    let z = delta / d;
    let depth = centre.dot(z);
    let relative = b.centre - star.centre;
    let offset = if relative.length_squared() < centre.length_squared() {
        relative
    } else {
        centre
    };
    depth + bound >= 0.0
        && relative.dot(z) <= radius + bound
        && offset.cross(z).length()
            <= bound + (depth + bound) * radius / ((d - radius) * (d + radius)).sqrt()
}

// Intersection of a receiver face with a box's shadow. A point P is in shadow iff
// its ray is in the box silhouette cone AND P is beyond every front entry plane.
// These linear inequalities clip the ray segment before perspective division,
// including boxes crossing the eye plane or straddling a tilted emitting face.
struct Plane {
    n: DVec3,
    offset: f64,
}

fn shadow_planes(b: &Obb, observer: DVec3, star: DVec3) -> Vec<Plane> {
    let eye = b.local_eye(observer);
    let source = b.rotation.conjugate() * (star - b.centre);
    let h = b.half_extent;
    let mut planes = Vec::with_capacity(9);
    for a in 0..3 {
        if eye[a].abs() >= h[a] {
            let mut n = DVec3::ZERO;
            n[a] = -eye[a].signum();
            planes.push(Plane {
                n: b.rotation * n,
                offset: h[a] + n.dot(source),
            });
        }
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        for su in [-1.0, 1.0] {
            for sv in [-1.0, 1.0] {
                if (su * eye[u] > h[u]) == (sv * eye[v] > h[v]) {
                    continue;
                }
                let mut n = DVec3::ZERO;
                n[u] = sv * h[v] - eye[v];
                n[v] = eye[u] - su * h[u];
                if n[u] * su * h[u] + n[v] * sv * h[v] > 0.0 {
                    n = -n;
                }
                planes.push(Plane {
                    n: b.rotation * n,
                    offset: n[u] * (source[u] - su * h[u]) + n[v] * (source[v] - sv * h[v]),
                });
            }
        }
    }
    planes
}

fn split(poly: &[DVec3], plane: &Plane) -> (Vec<DVec3>, Vec<DVec3>) {
    let mut inside = Vec::new();
    let mut outside = Vec::new();
    let mut a = poly[poly.len() - 1];
    let mut da = a.dot(plane.n) + plane.offset;
    for &b in poly {
        let db = b.dot(plane.n) + plane.offset;
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            let hit = a + (b - a) * (da / (da - db));
            inside.push(hit);
            outside.push(hit);
        }
        if db >= 0.0 {
            inside.push(b);
        }
        if db <= 0.0 {
            outside.push(b);
        }
        a = b;
        da = db;
    }
    // Coincident entry plane: there is no hit strictly before this face.
    if inside == outside {
        inside.clear();
    }
    (inside, outside)
}

/// Visible fraction of the eight-corner silhouette from an exterior observer.
/// Integrates in the common gnomonic plane, with each obscured region counted once.
pub fn sun_silhouette_visibility(observer: DVec3, star: &Obb, occluders: &[Obb]) -> f64 {
    let mut boxes = occluders
        .iter()
        .filter(|b| candidate(observer, star, b))
        .peekable();
    if boxes.peek().is_none() {
        return 1.0;
    }
    let eye = star.local_eye(observer);
    let separation = eye.abs() - star.half_extent;
    let corners = star.offsets();
    let Some(project) = star.projection(observer, &corners) else {
        return 1.0;
    };
    let hull = convex_hull(corners.map(&project));
    let total = hull[1..]
        .windows(2)
        .map(|w| (w[0] - hull[0]).perp_dot(w[1] - hull[0]))
        .sum::<f64>();
    let area = |poly: &[DVec3]| {
        let p = project(poly[0]);
        poly[1..]
            .windows(2)
            .map(|w| (project(w[0]) - p).perp_dot(project(w[1]) - p))
            .sum::<f64>()
            .abs()
    };
    let mut shadows = Vec::new();
    for b in boxes {
        if b.local_eye(observer).abs().cmplt(b.half_extent).all() {
            return 0.0;
        }
        shadows.push(shadow_planes(b, observer, star.centre));
    }
    let mut visible = 0.0;
    let mut any_cover = false;
    for a in 0..3 {
        if separation[a] <= 0.0 {
            continue;
        }
        let base = usize::from(eye[a] > 0.0) << a;
        let u = 1 << ((a + 1) % 3);
        let v = 1 << ((a + 2) % 3);
        let face = vec![
            corners[base],
            corners[base | u],
            corners[base | u | v],
            corners[base | v],
        ];
        let mut pieces = vec![face];
        for shadow in &shadows {
            let mut remaining = Vec::new();
            for piece in pieces {
                let start = remaining.len();
                let mut inside = piece.clone();
                for plane in shadow {
                    let (keep, cut) = split(&inside, plane);
                    if cut.len() >= 3 {
                        remaining.push(cut);
                    }
                    inside = keep;
                    if inside.len() < 3 {
                        break;
                    }
                }
                if inside.len() >= 3 && area(&inside) > 0.0 {
                    any_cover = true;
                } else {
                    remaining.truncate(start);
                    remaining.push(piece);
                }
            }
            pieces = remaining;
        }
        visible += pieces.iter().map(|p| area(p)).sum::<f64>();
    }
    if !any_cover {
        1.0
    } else {
        det::clamp(visible / total, 0.0, 1.0_f64.next_down())
    }
}

#[cfg(test)]
mod tests;
