//! A single soft envelope over the shoots, in trunk-local metres.

use cp_core::math::Vec3;

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];

// Approximate signed distances in metres. Only the band near the outer
// surface matters. A soft minimum rounds the valleys between adjacent tips.
fn field(lobes: &[(Vec3, Vec3)], p: Vec3) -> f32 {
    let mut d = f32::INFINITY;
    for &(centre, radii) in lobes {
        let q = (p - centre) / radii;
        let slope = (q.normalize_or_zero() / radii).length();
        let next = (q.length() - 1.) / slope.max(1. / radii.max_element());
        let blend = (0.50 - (d - next).abs()).max(0.);
        d = d.min(next) - 0.5 * blend * blend;
    }
    // Break the contour in broad strokes without introducing a second shell.
    d + 0.065 * (2.1 * p.x - 0.43 * p.y).sin() * (1.7 * p.z + 1.1 * p.y).cos()
        + 0.045 * (1.5 * p.x + 2.2 * p.z).sin() * (2.6 * p.y + p.x).cos()
}

// An alternating sign pattern on a grid face would put four quads on
// the same dual edge. Fill the shallower gap. Each change adds one inside
// sample, so even neighbouring ambiguous faces settle after a finite sweep.
fn join_saddles(values: &mut [f32], cells: &[usize], stride: [usize; 3]) {
    loop {
        let mut changed = false;
        for &i in cells {
            for axis in 0..3 {
                let u = stride[(axis + 1) % 3];
                let v = stride[(axis + 2) % 3];
                let inside = values[i] < 0.;
                if (values[i + u] < 0.) == inside
                    || (values[i + v] < 0.) == inside
                    || (values[i + u + v] < 0.) != inside
                {
                    continue;
                }
                let (a, b) = if inside {
                    (i + u, i + v)
                } else {
                    (i, i + u + v)
                };
                let fill = if values[a] < values[b] { a } else { b };
                values[fill] = -0.01;
                changed = true;
            }
        }
        if !changed {
            return;
        }
    }
}

// Overlapping elbows can enclose a tiny air pocket. Retain the outside
// and all open windows, but emit no inward shell around trapped air.
fn fill_pockets(values: &mut [f32], stride: [usize; 3]) {
    let mut outside = vec![false; values.len()];
    let mut stack = vec![0usize];
    outside[0] = true;
    while let Some(i) = stack.pop() {
        for step in stride {
            // The one-cell border is all exterior, so crossing directly
            // between opposite border samples cannot enter a pocket.
            for j in [i.wrapping_sub(step), i + step] {
                if j < values.len() && !outside[j] && values[j] >= 0. {
                    outside[j] = true;
                    stack.push(j);
                }
            }
        }
    }
    for (sample, open) in values.iter_mut().zip(outside) {
        if !open && *sample >= 0. {
            *sample = -0.01;
        }
    }
}

/// Surface nets over (centre, positive radii) pairs in metres. The grid
/// spacing controls triangle count. Each vertex carries an outward unit normal.
pub(super) fn mesh(lobes: &[(Vec3, Vec3)], step: f32) -> Vec<[(Vec3, Vec3); 3]> {
    if lobes.is_empty() {
        return Vec::new();
    }
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = -lo;
    for &(c, r) in lobes {
        lo = lo.min(c - r);
        hi = hi.max(c + r);
    }
    let pad = Vec3::splat(1. + step);
    let origin = lo - pad;
    let [nx, ny, nz] = ((hi + pad - origin) / step)
        .ceil()
        .as_uvec3()
        .to_array()
        .map(|n| n as usize + 1);
    let stride = [1, nx, nx * ny];
    let position = |i: usize| {
        origin
            + step
                * Vec3::new(
                    (i % nx) as f32,
                    (i / nx % ny) as f32,
                    (i / (nx * ny)) as f32,
                )
    };
    let cells: Vec<_> = (0..nx * ny * nz)
        .filter(|&i| i % nx < nx - 1 && i / nx % ny < ny - 1 && i / (nx * ny) < nz - 1)
        .collect();
    // Keep an explicit outside layer. Even very thin, broad whorls must
    // have all four incident cells around every crossing grid edge.
    let mut values = vec![step; nx * ny * nz];
    for &i in &cells {
        if !i.is_multiple_of(nx) && !(i / nx).is_multiple_of(ny) && i >= nx * ny {
            values[i] = field(lobes, position(i));
        }
    }
    join_saddles(&mut values, &cells, stride);
    fill_pockets(&mut values, stride);

    // Traversal in increasing grid order makes all four vertices of every
    // dual quad available when its final cell is visited.
    let mut vertices = vec![(Vec3::ZERO, Vec3::ZERO); values.len()];
    let mut triangles = Vec::new();
    let crosses = |a: usize, b: usize| (values[a] < 0.) != (values[b] < 0.);
    for i in cells {
        let mut sum = Vec3::ZERO;
        let mut count = 0;
        for axis in 0..3 {
            let u = stride[(axis + 1) % 3];
            let v = stride[(axis + 2) % 3];
            for a in [i, i + u, i + v, i + u + v] {
                let b = a + stride[axis];
                if crosses(a, b) {
                    let t = values[a] / (values[a] - values[b]);
                    sum += position(a) + AXES[axis] * (t * step);
                    count += 1;
                }
            }
        }
        if count == 0 {
            continue;
        }
        let p = sum / count as f32;
        let gradient = Vec3::from_array(AXES.map(|axis| {
            let h = axis * (0.18 * step);
            field(lobes, p + h) - field(lobes, p - h)
        }));
        vertices[i] = (p, gradient.try_normalize().unwrap_or(Vec3::Y));
        for axis in 0..3 {
            if !crosses(i, i + stride[axis]) {
                continue;
            }
            let mut u = stride[(axis + 1) % 3];
            let mut v = stride[(axis + 2) % 3];
            if values[i] >= 0. {
                std::mem::swap(&mut u, &mut v);
            }
            let [a, b, c, d] = [i, i - u, i - u - v, i - v].map(|j| vertices[j]);
            triangles.extend([[a, b, c], [a, c, d]]);
        }
    }
    triangles
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn diagonal_neighbours_share_a_closed_seam() {
        let pair = [
            (Vec3::ZERO, Vec3::ONE),
            (Vec3::new(1.4, 1.4, 0.), Vec3::ONE),
        ];
        let faces = mesh(&pair, 0.5);
        assert!(!faces.is_empty());
        let mut edges = BTreeSet::new();
        for face in faces {
            let [a, b, c] = face.map(|(p, _)| p.to_array().map(f32::to_bits));
            for edge in [(a, b), (b, c), (c, a)] {
                assert!(edges.insert(edge), "multiply covered edge");
            }
        }
        assert!(edges.iter().all(|&(a, b)| edges.contains(&(b, a))));
    }

    #[test]
    fn sphere_has_outward_faces_and_smooth_unit_normals() {
        let centre = Vec3::new(-1., 8., 2.);
        let faces = mesh(&[(centre, Vec3::splat(1.5))], 0.36);
        assert!(!faces.is_empty());
        for face in faces {
            let [a, b, c] = face.map(|v| v.0);
            assert!((b - a).cross(c - a).dot(a - centre) > 0.);
            for (p, n) in face {
                assert!(n.is_normalized());
                assert!(n.dot((p - centre).normalize()) > 0.8);
            }
        }
        assert!(mesh(&[], 0.36).is_empty());
    }
}
