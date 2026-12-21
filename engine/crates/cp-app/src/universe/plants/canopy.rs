//! Two reusable closed meshes. Both the depth shape and the loose leaves use
//! the same surface coordinates, including in the software study.
use super::grove::{Detail, Leaf, Tree, leaves, ramp};
use cp_core::math::Vec3;
use cp_worldgen::growth::Lump;
use std::f32::consts::TAU;

// The fixed 16:9 meadow camera sees a 52 degree vertical field. Only
// individual leaves can be culled here. Cores are also shadow casters.
pub(crate) fn visible(p: Vec3, l: &Lump) -> bool {
    let radius = l.radii.as_vec3().max_element() * 1.65 + 2.;
    let front = Vec3::new(0., 0.12, -1.).normalize();
    let z = p.dot(front);
    let tangent = 26_f32.to_radians().tan();
    let side =
        |axis, slope: f32| p.dot(axis).abs() <= z * slope + radius * (1. + slope * slope).sqrt();
    z + radius > 0. && side(Vec3::X, tangent * 16. / 9.) && side(Vec3::X.cross(front), tangent)
}

// Spend the same 144 vertices between the poles on vertical curvature
// for broad leaves and on the outline of each needle tier for conifers.
fn rings(spruce: bool) -> (usize, usize) {
    if spruce { (48, 4) } else { (24, 7) }
}

#[derive(Clone, Copy)]
pub(crate) struct Point {
    pub(crate) p: Vec3,
    pub(crate) normal: Vec3,
    pub(crate) tone: f32,
}

pub(crate) struct Skin {
    pub(crate) points: Vec<Point>,
    pub(crate) indices: Vec<u32>,
}

fn radial(a: f32) -> Vec3 {
    Vec3::new(a.cos(), 0., a.sin())
}

// A spray has a long spine, paired uneven curtains of needles and a deep
// notch between neighbouring branches. Height in units of the tier depth.
fn section(i: usize, ring: usize, spruce: bool) -> Point {
    let (rays, end) = rings(spruce);
    let a = TAU * i as f32 / rays as f32;
    let noise = |k: usize| {
        let v = (i as u32 + 73 * k as u32).wrapping_mul(0x9e3779b9);
        let h = (v ^ (v >> 16)).wrapping_mul(0x85ebca6b);
        (h >> 16) as f32 / 32768. - 1.
    };
    let dir = radial(a);
    if spruce {
        let tooth = i % 6;
        let length = [1., 0.72, 0.96, 0.55, 1.02, 0.69, 0.82, 0.95][i / 6];
        let r = length * [1., 0.87, 0.62, 0.39, 0.65, 0.82][tooth];
        let drop = [0.26, 0.88, 0.37, 0.09, 0.91, 0.47][tooth];
        let (radius, y) = match ring {
            0 => (0., 1.54),
            1 => (0.28 * r + 0.23, 0.92 - 0.29 * r - 0.15 * drop),
            2 => (r, -1.21 * r - 1.57 * drop + 0.54 * noise(4)),
            3 => (0.75 * r, -0.71 - 0.87 * r - 1.24 * drop),
            _ => (0., -0.82),
        };
        // The narrow upper fan exposes this wind-bent point. On the lower
        // courses it disappears into the next whorl or the trunk.
        let bend = if ring == 0 { 0.26 } else { 0. };
        let n = (dir * radius + Vec3::Y * [1., 0.92, 0.21, -0.67, -1.][ring]).normalize();
        Point {
            p: dir * radius + Vec3::Y * y + Vec3::X * bend,
            normal: n,
            tone: 0.54 + 0.57 * radius,
        }
    } else {
        // Broad folds survive on the reduced rings too. Small radial spikes
        // used to read as strips of loose foliage, even on a bare core.
        let lobe = 0.056 * (3. * a + 0.6).sin() + 0.047 * (5. * a - 1.).cos();
        let (arc, base) = (0.5 * TAU * ring as f32 / end as f32).sin_cos();
        let radius = arc * (1. + lobe + 0.061 * noise(ring));
        let y = base
            + arc * (0.08 * (3. * a).sin() + 0.066 * noise(ring + 1) + 0.07 * dir.x - 0.05 * dir.z);
        let n = (dir * radius + Vec3::Y * (0.62 * base + 0.38 * y)).normalize();
        Point {
            p: dir * radius + Vec3::Y * y,
            normal: n,
            tone: 1. + 0.10 * lobe,
        }
    }
}

fn index(i: usize, ring: usize, rays: usize, end: usize) -> usize {
    if ring == 0 {
        return 0;
    }
    1 + (ring - 1) * rays + if ring == end { 0 } else { i % rays }
}

impl Skin {
    pub(crate) fn new(spruce: bool) -> Self {
        let (rays, end) = rings(spruce);
        let mut points = vec![section(0, 0, spruce)];
        for ring in 1..=end {
            for i in 0..if ring == end { 1 } else { rays } {
                points.push(section(i, ring, spruce));
            }
        }
        Self {
            points,
            indices: Self::topology(1, spruce),
        }
    }

    /// The reduced index buffer keeps both poles, all the rings and every
    /// spruce tooth. No second vertex stream or shader is needed.
    pub(crate) fn topology(stride: usize, spruce: bool) -> Vec<u32> {
        let (rays, end) = rings(spruce);
        debug_assert!(rays.is_multiple_of(stride));
        let mut indices = Vec::new();
        for ring in 1..=end {
            for i in (0..rays).step_by(stride) {
                let at = |j, r| index(j, r, rays, end) as u32;
                let (a, b, c, d) = (
                    at(i, ring - 1),
                    at(i + stride, ring - 1),
                    at(i + stride, ring),
                    at(i, ring),
                );
                if a != b {
                    indices.extend([a, b, c]);
                }
                if c != d {
                    indices.extend([a, c, d]);
                }
            }
        }
        indices
    }

    fn sample(&self, u: f32, v: f32, rays: usize, end: usize) -> Point {
        let index = |i, ring| index(i, ring, rays, end);
        let i = u.floor() as usize;
        let j = (v as usize).min(end - 1);
        let (x, y) = (u.fract(), v - j as f32);
        let (a, b, c) = if x >= y {
            (index(i, j), index(i + 1, j), index(i + 1, j + 1))
        } else {
            (index(i, j), index(i, j + 1), index(i + 1, j + 1))
        };
        let [a, b, c] = [a, b, c].map(|idx| self.points[idx]);
        let (s, t, r) = (1. - x.max(y), (x - y).abs(), x.min(y));
        Point {
            p: a.p * s + b.p * t + c.p * r,
            normal: (a.normal * s + b.normal * t + c.normal * r).normalize_or_zero(),
            tone: a.tone * s + b.tone * t + c.tone * r,
        }
    }
}

pub(crate) fn spin(p: Vec3, yaw: f32) -> Vec3 {
    let (s, c) = yaw.sin_cos();
    Vec3::new(c * p.x + s * p.z, p.y, c * p.z - s * p.x)
}

pub(crate) struct Core {
    pub(crate) centre: Vec3,
    pub(crate) radii: Vec3,
    pub(crate) yaw: f32,
    pub(crate) crown: Vec3,
    pub(crate) spruce: bool,
    pub(crate) lod: Detail,
}

impl Core {
    pub(crate) fn new(t: &Tree<'_>, l: &Lump, centre: Vec3, eye: Vec3) -> Self {
        let mut c = t.at(l.centre);
        let tip = c;
        let spruce = matches!(t.species.leaf, Leaf::Needle);
        let mut yaw = (l.seed >> 40) as f32 * (TAU / 16777216.);
        let mut radii = l.radii.as_vec3();
        if spruce {
            // The metre-wide leader needs a skirt even where its side
            // shoots have dwindled to nothing. The last fan rises to a point.
            let span = radii.x;
            let fan = 1.12 + span * 0.89;
            let depth = 0.39 + 0.042 * span + 0.12 * (yaw * 3.1).sin();
            radii = Vec3::new(fan, depth, fan * (0.9 + 0.16 * yaw.cos()));
            if l.leader {
                // Place the spray over the upper face even on templates
                // whose last log starts just below the tier's attachment.
                c.y = c.y.floor() + 0.94;
                radii = Vec3::new(1.42, 0.95, 1.36);
            }
        } else {
            radii *= match t.species.leaf {
                Leaf::Lobed => Vec3::new(1.15, 0.94, 1.09),
                Leaf::Diamond => Vec3::new(1.01, 1.13, 1.02),
                _ => Vec3::new(1.07, 0.93, 0.96),
            };
            if matches!(t.species.leaf, Leaf::Diamond) {
                radii = radii.max(Vec3::new(1.45, 1.72, 1.45));
            }
            if matches!(t.species.leaf, Leaf::Lobed | Leaf::Petal) {
                // Grow back along the bough. Keep its tip inside the outer
                // shoulder and overlap the neighbouring shoots at the fork.
                let arm = (c - t.root) * Vec3::new(1., 0., 1.);
                let reach = arm.length();
                if reach > 0. {
                    yaw = (-arm.z).atan2(arm.x);
                }
                c -= 0.315 * arm;
                let oak = matches!(t.species.leaf, Leaf::Lobed);
                let high = if oak {
                    ramp(7.5, 11., l.centre.y as f32 - t.burial() as f32)
                } else {
                    0.
                };
                let drop = reach * if oak { 0.30 * high } else { 0.07 };
                c.y += 0.40 * (1. - high) - drop;
                radii = Vec3::new(
                    radii.x.max(2.15 + high * 0.51) + 0.315 * reach,
                    radii.y.max(if oak { 2.25 } else { 1.54 }) + drop,
                    radii.z.max(if oak { 2.03 } else { 1.73 }),
                );
            }
            if matches!(t.species.leaf, Leaf::Oval) {
                // A low bush still encloses full logs across the ground.
                radii = radii.max(Vec3::new(1.39, 1.14, 1.34));
            }
        }
        let distance = eye.distance(c);
        let lod = Detail::at(distance);
        radii *= 1. + 0.115 * lod.volume;
        let crown = if spruce {
            ((c - centre) * Vec3::new(1., 1.4, 1.)).normalize_or_zero()
        } else {
            ((tip - centre) * Vec3::new(0.17, 0.25, 0.17)).clamp_length_max(1.)
        };
        Self {
            centre: c,
            radii,
            yaw,
            crown,
            spruce,
            lod,
        }
    }

    pub(crate) fn position(&self, p: Vec3) -> Vec3 {
        self.centre + spin(p * self.radii, self.yaw)
    }

    pub(crate) fn shell(
        &self,
        t: &Tree<'_>,
        l: &Lump,
        skin: &Skin,
        mut card: impl FnMut(Point, f32, f32, f32),
    ) {
        let (rays, end) = rings(self.spruce);
        leaves(l, t.species, self.lod, |p, turn, length, width| {
            let d = p.length();
            let u = (p.z.atan2(p.x) / TAU + 1.).fract() * rays as f32;
            let v = if self.spruce {
                // Concentrate needles on the ragged edge, with sparse
                // sprays climbing the leader between the upper whorls.
                let y = p.y / d;
                if l.leader {
                    1.5 - 1.48 * y
                } else {
                    1.86 - 1.76 * y * y.abs()
                }
            } else {
                end as f32 * (0.5 - 0.48 * p.y / d)
            };
            let mut point = if self.spruce || d > 1.42 {
                skin.sample(u, v, rays, end)
            } else {
                // Place most anchors on the exposed ridges of the skin.
                // Stable anchors keep the silhouette still on worker updates.
                let band = (v.round() as usize).clamp(1, end - 1);
                let ray = u as usize;
                let p = skin.points[index(ray, band, rays, end)];
                let q = skin.points[index(ray + 1, band, rays, end)];
                let peak = if p.p.length_squared() > q.p.length_squared() {
                    0.
                } else {
                    1.
                };
                let t = 0.55 * u.fract() + 0.45 * peak;
                Point {
                    p: p.p.lerp(q.p, t),
                    normal: p.normal.lerp(q.normal, t).normalize(),
                    tone: p.tone + t * (q.tone - p.tone),
                }
            };
            let n = spin(point.normal, self.yaw);
            // The billboard pivots on the actual triangle and shares its
            // wind displacement. A fading leaf never loses its attachment.
            point.p = self.position(point.p);
            point.normal = n;
            point.tone *= 1.14;
            card(point, turn, length, width)
        });
    }
}
