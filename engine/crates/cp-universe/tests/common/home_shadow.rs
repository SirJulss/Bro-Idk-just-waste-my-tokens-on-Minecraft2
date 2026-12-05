//! Independent positive-area overlap for the shipped system. The detached
//! bodies in these eclipse fixtures are wholly before or behind the star.
use cp_core::{
    det,
    frames::BodyFrame,
    ids::BodyId,
    math::{DVec2, DVec3},
};
use cp_universe::{Obb, SystemDef};

pub fn intersects(p: DVec3, star: &Obb, b: &Obb) -> bool {
    let c = star.centre - p;
    let d = c.length();
    let z = c / d;
    let q = b.centre - p;
    let depth = q.dot(z);
    let r = star.half_extent.length();
    let h = b.half_extent.length();
    if depth <= 0. || depth >= d || q.cross(z).length() > h + (depth + h) * r / (d - r) {
        return false;
    }
    let x = z.any_orthonormal_vector();
    let y = z.cross(x);
    let project = |b: &Obb| {
        b.corners(p)
            .map(|v| DVec2::new(v.dot(x), v.dot(y)) / v.dot(z))
    };
    let a = project(star);
    let b = project(b);
    // Separating-axis test. The hull edges belong to the twelve actual box
    // edges; testing the remaining projected edge normals too is harmless.
    for poly in [&a, &b] {
        for i in 0..8 {
            for bit in [1, 2, 4] {
                if i & bit != 0 {
                    continue;
                }
                let edge = poly[i | bit] - poly[i];
                if edge.length_squared() == 0. {
                    continue;
                }
                let interval = |pts: &[DVec2; 8]| {
                    pts.iter()
                        .map(|p| edge.perp_dot(*p))
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                            (det::min(lo, v), det::max(hi, v))
                        })
                };
                let (lo, hi) = interval(&a);
                let (bl, bh) = interval(&b);
                if hi <= bl || bh <= lo {
                    return false;
                }
            }
        }
    }
    true
}

pub fn eclipsed(sys: &SystemDef, fs: &[BodyFrame], p: DVec3, receiver: BodyId) -> bool {
    let body = |id: BodyId| Obb {
        centre: fs[id.index()].position,
        rotation: fs[id.index()].orientation,
        half_extent: DVec3::splat(sys.body(id).reference_radius()),
    };
    let star = body(sys.root());
    sys.ids()
        .filter(|&id| id != receiver && id != sys.root())
        .any(|id| intersects(p, &star, &body(id)))
}
