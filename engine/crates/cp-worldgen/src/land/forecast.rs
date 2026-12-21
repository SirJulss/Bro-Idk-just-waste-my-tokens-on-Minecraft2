//! Single-grid subset of cp-stream/src/diag.rs::forecast for stationary, unedited
//! Primary views. cp-stream already tests against this crate. Keep this trial local
//! until the live views can use the generator and run the multi-grid U24.

use std::collections::BTreeMap;
use std::f64::consts::FRAC_PI_3;

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DAabb, DMat3, DQuat, DVec3, Frustum, IAabb, IVec3, Mat3};
use cp_voxel::{BaseSource, NodeClass};

use super::{LandSource, Rim, trials};

/// Every visited node is present. Interior nodes have no final class.
type Cut = BTreeMap<LodKey, Option<NodeClass>>;

/// A wall faces a non-opaque leaf of a different level. Only visit children
/// touching the original face when descending into a finer neighbour.
fn needs_wall(cut: &Cut, key: LodKey, face: Face, root: u8) -> bool {
    let other = LodKey::new(key.level, key.pos + face.normal());
    for level in key.level..=root {
        let k = other.ancestor_at(level).unwrap();
        match cut.get(&k) {
            None => continue,
            Some(Some(class)) => return level != key.level && *class != NodeClass::Opaque,
            Some(None) => return touches_open_leaf(cut, k, face.opposite()),
        }
    }
    false
}

fn touches_open_leaf(cut: &Cut, key: LodKey, face: Face) -> bool {
    if let Some(class) = cut[&key] {
        return class != NodeClass::Opaque;
    }
    key.children().into_iter().any(|child| {
        child.pos[face.axis()] & 1 == i32::from(!face.is_negative())
            && touches_open_leaf(cut, child, face)
    })
}

/// STREAMING §7.4. The shadow of a convex occluder is convex, so eight slab
/// tests suffice. The caller has already inset the core by half a root cell.
fn occluded(eye: DVec3, bounds: DAabb, core: DAabb) -> bool {
    if core.size().cmple(DVec3::ZERO).any() || core.contains(eye) {
        return false;
    }
    (0..8).all(|i| {
        let delta = bounds.min + bounds.size() * LodKey::octant_offset(i).as_dvec3() - eye;
        let (mut near, mut far) = (0., 1.);
        for axis in 0..3 {
            let (lo, hi) = (core.min[axis] - eye[axis], core.max[axis] - eye[axis]);
            let d = delta[axis];
            if d == 0. {
                if lo > 0. || hi < 0. {
                    return false;
                }
            } else {
                near = det::max(near, (if d > 0. { lo } else { hi }) / d);
                far = det::min(far, (if d > 0. { hi } else { lo }) / d);
            }
        }
        near <= far
    })
}

/// Each silhouette edge joins an eye-side face to a non-eye-side face.
fn silhouette(eye: DVec3, centre: DVec3, r: f64) -> Vec<DAabb> {
    let outside = |f: Face| (eye - centre).dot(f.normal().as_dvec3()) > r;
    let mut edges = Vec::new();
    for a in Face::ALL {
        for b in Face::ALL {
            if a.axis() < b.axis() && outside(a) != outside(b) {
                let mid = centre + (a.normal() + b.normal()).as_dvec3() * r;
                let mut half = DVec3::ZERO;
                half[3 - a.axis() - b.axis()] = r;
                edges.push(DAabb::new(mid - half, mid + half));
            }
        }
    }
    edges
}

/// Requested drawn leaves and those in the Primary frustum (1920 × 1080,
/// 60 degrees, tau = 6 px). Change only the LOD bias, keeping the
/// silhouette band and the 240 m L0 floor in both configurations.
fn forecast(
    source: &LandSource,
    eye: DVec3,
    dir: DVec3,
    up: DVec3,
    pressure: bool,
) -> (usize, usize) {
    survey(
        source,
        source.cube(),
        Camera { eye, dir, up },
        Policy::normal(pressure),
    )
    .total
}

#[derive(Clone, Copy)]
struct Camera {
    eye: DVec3,
    dir: DVec3,
    up: DVec3,
}
#[derive(Clone, Copy)]
struct Policy {
    bias: f64,
    gain: f64,
    // Keep the silhouette gain on the distant and orbital levels.
    near_only: bool,
    core_offset: f64,
    census: bool,
}
impl Policy {
    fn normal(pressure: bool) -> Self {
        Self {
            bias: if pressure { 1.5 } else { 1. },
            gain: 1.5,
            near_only: false,
            core_offset: 0.,
            census: false,
        }
    }
}

type Count = (usize, usize);
#[derive(Default)]
struct Report {
    total: Count,
    levels: [Count; 11],
    sides: [Count; 6],
    outside: Count,
    walls: Count,
    air: Count,
    rock: Count,
}

fn survey(
    source: &dyn BaseSource,
    cube: crate::CubeShape,
    camera: Camera,
    policy: Policy,
) -> Report {
    let Camera { eye, dir, up } = camera;
    let root = cube.root_level();
    let centre = DVec3::splat(f64::from(cube.grid_offset));
    let edges = silhouette(eye, centre, f64::from(cube.edge / 2));
    let shape = source.shape().unwrap();
    let core = shape.core.as_daabb();
    let occluder = core.expand(-0.5 * f64::from(1u32 << root) + policy.core_offset);
    let focal = 540. / det::tan(0.5 * FRAC_PI_3);
    let class_of = |k| shape.class_of(k).unwrap_or_else(|| source.classify(k));
    let wants_split = |k: LodKey, class| {
        let b = k.aabb_voxels().as_daabb();
        if k.level == 0 || (core.contains(b.min) && core.contains(b.max)) {
            return false;
        }
        let s = f64::from(1u32 << k.level);
        let in_band = edges
            .iter()
            .any(|edge| edge.expand(det::max(256., 4. * s)).intersects(&b));
        let sigma = if !in_band {
            1.
        } else if policy.near_only && k.level > 5 {
            1.5
        } else {
            policy.gain
        };
        let bias = policy.bias;
        let bias = if k.level == 1 {
            det::min(bias, 2. * focal / (240. * 6.))
        } else {
            bias
        };
        let axis = |a: usize| det::max(0., det::max(b.min[a] - eye[a], eye[a] - b.max[a]));
        let d = det::max(0.5, DVec3::new(axis(0), axis(1), axis(2)).length());
        if s * focal * sigma / (6. * bias) / d <= 1. || (k.level >= 2 && occluded(eye, b, occluder))
        {
            return false;
        }
        let buried = class == NodeClass::Opaque
            && !b.expand(32. * s).contains(eye)
            && Face::ALL.iter().all(|face| {
                let near = LodKey::new(k.level, k.pos + face.normal());
                let pos = near.ancestor_at(root).unwrap().pos;
                pos.cmpge(IVec3::NEG_ONE).all()
                    && pos.cmple(IVec3::ZERO).all()
                    && class_of(near) == NodeClass::Opaque
            });
        !buried
    };
    let mut cut = Cut::new();
    let mut stack: Vec<_> = (0..8)
        .map(|i| LodKey::new(root, LodKey::octant_offset(i) - IVec3::ONE))
        .collect();
    while let Some(k) = stack.pop() {
        let empty = shape.subtree_empty(k) || source.subtree_empty(k);
        let class = if empty { NodeClass::Empty } else { class_of(k) };
        let split = !empty && wants_split(k, class);
        cut.insert(k, (!split).then_some(class));
        if split {
            stack.extend(k.children());
        }
    }
    // Narrow to rendering precision only for cp-core's camera-relative frustum.
    let forward = dir.normalize();
    let right = forward.cross(up).normalize();
    let rotation = DQuat::from_mat3(&DMat3::from_cols(right, right.cross(forward), -forward));
    let view = Mat3::from_quat(rotation.normalize().as_quat()).transpose();
    let frustum = Frustum::from_rotation_fov(view, FRAC_PI_3 as f32, 16. / 9.);
    let mut report = Report::default();
    let mut voxels = vec![BlockStateId::AIR; 32768];
    let palette = crate::palette::numbered_palette();
    for (&k, &class) in &cut {
        let draws = match class {
            Some(NodeClass::Mixed) => true,
            Some(NodeClass::Opaque) => Face::ALL.into_iter().any(|f| needs_wall(&cut, k, f, root)),
            _ => false,
        };
        if draws {
            let b = k.aabb_voxels().as_daabb();
            let visible =
                frustum.intersects_aabb((b.center() - eye).as_vec3(), b.half_extent().as_vec3());
            let count = |v: &mut Count| {
                v.0 += 1;
                v.1 += usize::from(visible);
            };
            count(&mut report.total);
            count(&mut report.levels[k.level as usize]);
            let p = b.center() - centre;
            let axis = (0..3)
                .max_by(|&i, &j| p[i].abs().total_cmp(&p[j].abs()))
                .unwrap();
            count(&mut report.sides[Face::from_axis(axis, p[axis] < 0.).index()]);
            if (0..3)
                .filter(|&i| p[i].abs() - b.half_extent()[i] > f64::from(cube.edge / 2))
                .count()
                >= 2
            {
                count(&mut report.outside);
            }
            if class == Some(NodeClass::Opaque) {
                count(&mut report.walls);
            } else if policy.census {
                source
                    .fill(k.level, cp_voxel::chunk_cells(k), &mut voxels, &|| false)
                    .unwrap();
                if voxels.iter().all(|v| v.is_air()) {
                    count(&mut report.air);
                }
                if voxels.iter().all(|v| {
                    !v.is_air()
                        && ![
                            palette.water,
                            palette.leaves,
                            palette.leaves_birch,
                            palette.leaves_cherry,
                            palette.leaves_spruce,
                        ]
                        .contains(v)
                }) {
                    count(&mut report.rock);
                }
            }
        }
    }
    report
}

mod budget;

#[test]
fn walls_only_count_different_levels_on_the_shared_face() {
    let left = LodKey::new(1, IVec3::NEG_X);
    let right = LodKey::new(1, IVec3::ZERO);
    let mut cut = Cut::from([
        (left, Some(NodeClass::Opaque)),
        (right, Some(NodeClass::Empty)),
    ]);
    assert!(!needs_wall(&cut, left, Face::PosX, 1));
    cut.insert(right, None);
    for k in right.children() {
        cut.insert(
            k,
            Some(if k.pos.x == 0 {
                NodeClass::Opaque
            } else {
                NodeClass::Mixed
            }),
        );
    }
    assert!(!needs_wall(&cut, left, Face::PosX, 1));
    cut.insert(right.children()[0], Some(NodeClass::Empty));
    assert!(needs_wall(&cut, left, Face::PosX, 1));
    cut.insert(left, Some(NodeClass::Mixed));
    assert!(needs_wall(&cut, right.children()[2], Face::NegX, 1));
}

#[test]
fn the_core_has_to_hide_the_whole_box() {
    let core = DAabb::new(-DVec3::ONE, DVec3::ONE);
    let eye = DVec3::Z * 2.0;
    let hidden = DAabb::new(DVec3::splat(-2.0), DVec3::new(2.0, 2.0, -1.0));
    assert!(occluded(eye, hidden, core));
    assert!(!occluded(DVec3::ZERO, hidden, core));
    assert!(!occluded(eye, hidden.expand(1.0), core));
}

#[test]
fn largest_jump_and_largest_shore_crossing_can_differ() {
    let mut peaks = Peaks::default();
    let row = [0, 40, 4, -10, 12, 16, -1, 18];
    for (i, pair) in row.windows(2).enumerate() {
        peaks.check(
            Column {
                x: i as i64,
                y: 1,
                h: pair[0],
            },
            Column {
                x: i as i64 + 1,
                y: 1,
                h: pair[1],
            },
        );
    }
    let cliff = peaks.highest;
    assert_eq!((cliff.foot.x, cliff.lip.x, cliff.rise()), (0, 1, 40));
    let shore = peaks.shore;
    assert_eq!((shore.foot.x, shore.lip.x, shore.rise()), (3, 4, 22));
    assert_eq!((peaks.exposed.lip.h, peaks.exposed.rise()), (18, 19));
}

#[test]
fn cliff_on_a_stripe_boundary_counts() {
    let shape = crate::CubeShape {
        edge: 160,
        grid_offset: 1,
        sea_level: 0.,
    };
    let def = super::LandDef {
        macro_form: super::MacroForm {
            datum: -4.,
            shelf: Some(super::Shelf {
                from: 0.,
                to: 80.,
                rise: 24.,
            }),
            ..Default::default()
        },
        ..Default::default()
    };
    let source = trials::build(1, shape, def);
    let peaks = highest_cliffs(&source, &source, Face::PosZ);
    assert_eq!(peaks.highest.rise(), 24);
    assert_eq!((peaks.shore.foot.y, peaks.shore.lip.y), (0, 1));
}

#[test]
fn cameras_follow_each_signed_normal_and_positive_tangents() {
    let source = trials::heimat();
    for face in Face::ALL {
        let basis = chart(face);
        let p = basis * DVec3::new(1.5, 6.5, source.frame.half_edge());
        assert_eq!(p, source.frame.column_point(face, 1.5, 6.5).0);
        assert_eq!(basis * DVec3::Z, face.normal().as_dvec3());
    }
}

type Pose = (&'static str, [f64; 3], [f64; 3]);

/// The two tangent axes stay positive even on negative faces. Only the
/// altitude axis changes sign. Rebuild the right-handed camera in forecast.
fn chart(face: Face) -> DMat3 {
    DMat3::from_cols(
        face.u_dir().as_dvec3(),
        face.v_dir().as_dvec3(),
        face.normal().as_dvec3(),
    )
}

#[allow(clippy::print_stdout)]
fn visit(source: &LandSource, face: Face, name: &str, poses: [Pose; 3]) -> (usize, usize) {
    let cube = source.cube();
    let mut worst = (0, 0);
    let basis = chart(face);
    let up = face.normal().as_dvec3();
    for (pose, at, direction) in poses {
        let eye = basis * DVec3::from_array(at)
            + f64::from(cube.grid_offset)
            + up * f64::from(cube.edge / 2);
        let region = IAabb::from_min_size(eye.floor().as_ivec3(), IVec3::ONE);
        let mut cell = [BlockStateId::AIR];
        source.fill(0, region, &mut cell, &|| false).unwrap();
        assert!(cell[0].is_air(), "eye inside {name} at {pose}");
        let direction = basis * DVec3::from_array(direction);
        let (resident, visible) = forecast(source, eye, direction, up, false);
        worst = (worst.0.max(resident), worst.1.max(visible));
        println!("{name} {pose}: {resident} desired, {visible} Primary");
        let (r, v) = forecast(source, eye, direction, up, true);
        println!("  bias 1.5: {r} desired, {v} Primary");
    }
    println!("{name} maxima: {worst:?}");
    worst
}

#[test]
#[ignore = "CPU selection forecast, run in release with --nocapture"]
fn chunk_forecast() {
    // Positions are in metres above the +Z chart. Look across the wedge, under and
    // between the islands, through the arch and along the blades.
    let shoreline = [
        ("foot", [20_448., -120., 2.], [0., 1., 0.3]),
        ("lip", [20_432., 0., 1_020.], [0., -1., -0.5]),
        ("offshore", [20_000., -512., 300.], [0.2, 1., -0.3]),
    ];
    let bridges = [
        ("under", [0., 0., 1.7], [1., 0., 0.25]),
        ("between", [0., 0., 412.], [0., 1., 0.2]),
        ("arch", [800., -96., 48.], [0., 1., 0.]),
    ];
    let ice = [
        ("low", [0., -96., 26.], [0., 1., -0.1]),
        ("high", [0., 0., 92.], [1., 0., -0.3]),
        ("above", [-160., 0., 300.], [1., 0., -1.]),
    ];
    let mut failures = Vec::new();
    for (name, source, poses) in [
        ("cliff", trials::cliff(), shoreline),
        ("dry", trials::cliff_dry(), shoreline),
        ("islands", trials::islands(), bridges),
        ("blades", trials::blades(), ice),
    ] {
        let (r, v) = visit(&source.render_cover(), Face::PosZ, name, poses);
        if r > 4400 || v > 1120 {
            failures.push((name, r, v));
        }
    }
    assert!(failures.is_empty(), "over 4400 / 1120: {failures:?}");
}

/// Representative L0 voxel per lattice column block and its top in metres.
#[derive(Default, Copy, Clone, PartialEq)]
struct Column {
    x: i64,
    y: i64,
    h: i32,
}

#[derive(Default, Copy, Clone, PartialEq)]
struct Cliff {
    foot: Column,
    lip: Column,
}

impl Cliff {
    fn rise(self) -> i32 {
        self.lip.h - self.foot.h
    }

    fn step_contribution(self, smooth: &LandSource, face: Face) -> i32 {
        let h = |c: Column| smooth.drawn_top(0, face, c.x, c.y) as i32;
        self.rise() - (h(self.lip) - h(self.foot))
    }

    fn poses(self, source: &LandSource, face: Face) -> [Pose; 3] {
        let o = source.frame.offset();
        let r = source.frame.half_edge_i();
        let point = |x: i64, y: i64| {
            let x = x.clamp(o - r, o + r - 1);
            let y = y.clamp(o - r, o + r - 1);
            DVec3::new(
                (x - o) as f64 + 0.5,
                (y - o) as f64 + 0.5,
                source.drawn_top(0, face, x, y),
            )
        };
        let (a, b) = (self.foot, self.lip);
        let foot = point(a.x, a.y);
        let lip = point(b.x, b.y);
        let toward = ((lip - foot) * DVec3::new(1., 1., 0.)).normalize();
        let wide = point(
            a.x - (b.x - a.x).signum() * 128,
            a.y - (b.y - a.y).signum() * 128,
        );
        let high = wide + DVec3::Z * 60.;
        let target = (foot + lip) * 0.5;
        [
            (
                "foot",
                (foot + DVec3::Z * 1.7).to_array(),
                (toward + DVec3::Z * 0.3).to_array(),
            ),
            (
                "lip",
                (lip + DVec3::Z * 1.7).to_array(),
                (-toward - DVec3::Z * 0.5).to_array(),
            ),
            ("above", high.to_array(), (target - high).to_array()),
        ]
    }
}

#[derive(Default)]
struct Peaks {
    highest: Cliff,
    shore: Cliff,
    exposed: Cliff,
    stepped: Cliff,
}

impl Peaks {
    fn check(&mut self, a: Column, b: Column) -> Cliff {
        let (foot, lip) = if a.h < b.h { (a, b) } else { (b, a) };
        let c = Cliff { foot, lip };
        if c.rise() > self.highest.rise() {
            self.highest = c;
        }
        if foot.h < 0 && lip.h > 0 {
            if c.rise() > self.shore.rise() {
                self.shore = c;
            }
            if lip.h > self.exposed.lip.h {
                self.exposed = c;
            }
        }
        c
    }

    fn scan(&mut self, a: Column, b: Column, smooth: &LandSource, face: Face) {
        let c = self.check(a, b);
        // A steep mountain slope can win without any contribution from
        // steps. Keep the highest wall with at least 20 m from steps too.
        if c.rise() > self.stepped.rise().max(19) && c.step_contribution(smooth, face) >= 20 {
            self.stepped = c;
        }
    }
}

/// Exhaust one chart on the native column grid. Dry K2 can raise the
/// bottom in an edge block, so read the actual L0 top at each block centre.
/// Each stripe includes the preceding row to catch walls at stripe borders.
fn highest_cliffs(source: &LandSource, smooth: &LandSource, face: Face) -> Peaks {
    assert_eq!(source.def.rim, Rim::Dry);
    let r = source.frame.half_edge_i();
    let o = source.frame.offset();
    let w = i64::from(source.def.grid.width);
    let axis: Vec<_> = ((o - r).div_euclid(w)..=(o + r - 1).div_euclid(w))
        .map(|k| (k * w + w / 2).clamp(o - r, o + r - 1))
        .collect();
    let run = |first: usize| {
        let mut above = vec![Column::default(); axis.len()];
        let mut peaks = Peaks::default();
        let begin = first * axis.len() / 8;
        let end = (first + 1) * axis.len() / 8;
        for (j, &y) in axis[..end].iter().enumerate().skip(begin.saturating_sub(1)) {
            let mut left = Column::default();
            for (i, &x) in axis.iter().enumerate() {
                let h = source.drawn_top(0, face, x, y) as i32;
                let here = Column { x, y, h };
                if j >= begin {
                    if i != 0 {
                        peaks.scan(left, here, smooth, face);
                    }
                    if j != 0 {
                        peaks.scan(above[i], here, smooth, face);
                    }
                }
                above[i] = here;
                left = here;
            }
        }
        peaks
    };
    std::thread::scope(|s| {
        let workers = (0..8).map(|i| s.spawn(move || run(i))).collect::<Vec<_>>();
        let mut peaks = Peaks::default();
        for worker in workers {
            let p = worker.join().unwrap();
            if p.highest.rise() > peaks.highest.rise() {
                peaks.highest = p.highest;
            }
            if p.shore.rise() > peaks.shore.rise() {
                peaks.shore = p.shore;
            }
            if p.exposed.lip.h > peaks.exposed.lip.h {
                peaks.exposed = p.exposed;
            }
            if p.stepped.rise() > peaks.stepped.rise() {
                peaks.stepped = p.stepped;
            }
        }
        peaks
    })
}

#[allow(clippy::print_stdout)]
fn cliffs(src: LandSource) {
    let make = |rim| {
        let mut def = src.def.clone();
        def.rim = rim;
        trials::build(src.seed, src.cube(), def).render_cover()
    };
    let (dry, wet) = (make(Rim::Dry), make(Rim::Sea));
    let o = dry.frame.offset();
    let mut def = dry.def.clone();
    def.steps = None;
    let smooth = trials::build(src.seed, src.cube(), def);
    let peaks = Face::ALL.map(|face| {
        let p = highest_cliffs(&dry, &smooth, face);
        println!(
            "{face:?} highest {}, stepped {}, shore {}, exposed {} m",
            p.highest.rise(),
            p.stepped.rise(),
            p.shore.rise(),
            p.exposed.lip.h
        );
        p
    });
    // Keep the first equal maximum in canonical face, row and column order.
    let winner = |pick: fn(&Peaks) -> Cliff, score: fn(Cliff) -> i32| {
        let mut top = (Face::PosX, Cliff::default());
        for (face, p) in Face::ALL.into_iter().zip(&peaks) {
            let next = pick(p);
            if score(next) > score(top.1) {
                top = (face, next);
            }
        }
        top
    };
    let highest = winner(|p| p.highest, Cliff::rise);
    assert!(highest.1.rise() >= 20);
    let mut failures = Vec::new();
    let mut measured = Vec::new();
    for (name, (face, c)) in [
        ("highest", highest),
        ("stepped", winner(|p| p.stepped, Cliff::rise)),
        ("shore", winner(|p| p.shore, Cliff::rise)),
        ("exposed", winner(|p| p.exposed, |c| c.lip.h)),
    ] {
        if c.rise() == 0 {
            println!("No wall for {name}");
            continue;
        }
        if let Some((other, _)) = measured.iter().find(|(_, site)| *site == (face, c)) {
            println!("{name}: same as {other}");
            continue;
        }
        measured.push((name, (face, c)));
        let position = |p: Column| (p.x - o, p.y - o, p.h);
        println!(
            "{name} {face:?} {} m ({} m from steps): {:?} to {:?}",
            c.rise(),
            c.step_contribution(&smooth, face),
            position(c.foot),
            position(c.lip)
        );
        for (label, source) in [("dry", &dry), ("wet", &wet)] {
            let poses = c.poses(source, face);
            println!(
                "{label} visible rise {:.0} m",
                poses[1].1[2] - poses[0].1[2]
            );
            let (r, v) = visit(source, face, label, poses);
            if r > 4400 || v > 1120 {
                failures.push((name, label, r, v));
            }
        }
    }
    assert!(failures.is_empty(), "over 4400 / 1120: {failures:?}");
}

#[test]
#[ignore = "CPU forecast, all six faces, run in release with --nocapture"]
fn heimat_cliffs() {
    cliffs(trials::heimat())
}

#[test]
#[ignore = "CPU forecast, all six faces, run in release with --nocapture"]
fn cinder_cliffs() {
    cliffs(trials::cinder())
}

/// Search each face separately. A sparse metre survey catches sharp drops
/// missed by a low-resolution height map. The two boundary searches retain
/// their own maxima even when the middle of the face is much taller.
fn pressure_sites(src: &LandSource, face: Face) -> [(&'static str, Column, DVec3); 5] {
    use cp_core::hash::Rng;
    let mut rng = Rng::new(src.seed, face.index() as u64);
    let r = src.frame.half_edge_i();
    let o = src.frame.offset();
    let at = |x: i64, y: i64| Column {
        x,
        y,
        h: src.drawn_top(0, face, o + x, o + y) as i32,
    };
    let mut best = [(i32::MIN, Column::default(), DVec3::ZERO); 5];
    let mut keep = |k: usize, score: i32, c, dir| {
        if score > best[k].0 {
            best[k] = (score, c, dir)
        }
    };
    for i in 0..24_000 {
        let mut pick = || i64::from(rng.range_u32(0, (2 * r - 512) as u32)) + 256 - r;
        let (x, y) = (pick(), pick());
        let c = at(x, y);
        for (u, v) in [(1, 0), (0, 1)] {
            let d = DVec3::new(u as f64, v as f64, 0.);
            let b = at(x + u, y + v);
            let (lo, hi, dir) = if c.h <= b.h { (c, b, d) } else { (b, c, -d) };
            keep(0, hi.h - lo.h, lo, dir + DVec3::Z * 0.25);
            let b = at(x + u * 192, y + v * 192);
            let (lo, hi, dir) = if c.h <= b.h { (c, b, d) } else { (b, c, -d) };
            keep(1, hi.h - lo.h, hi, -dir - DVec3::Z * 0.45);
            keep(2, hi.h, hi, -dir - DVec3::Z * 0.4);
        }
        let sx = if i & 1 == 0 { 1 } else { -1 };
        let sy = if i & 2 == 0 { 1 } else { -1 };
        let (a, b, dir) = if i & 4 == 0 {
            (sx * (r - 8), y, DVec3::X * sx as f64)
        } else {
            (x, sy * (r - 8), DVec3::Y * sy as f64)
        };
        let e = at(a, b);
        keep(3, e.h, e, -dir - DVec3::Z * 0.35);
        let corner = at(
            sx * (r - 1 - i64::from(rng.range_u32(0, 128))),
            sy * (r - 1 - i64::from(rng.range_u32(0, 128))),
        );
        keep(
            4,
            corner.h,
            corner,
            DVec3::new(-sx as f64, -sy as f64, -0.5),
        );
    }
    let names = ["wall", "relief", "summit", "edge", "corner"];
    std::array::from_fn(|i| (names[i], best[i].1, best[i].2))
}

#[test]
#[ignore = "release forecast of sampled Heimat stress sites, run with --nocapture"]
#[allow(clippy::print_stdout)]
fn heimat_pressure() {
    let src = trials::heimat().render_cover();
    let mut results = Vec::new();
    for face in Face::ALL {
        let basis = chart(face);
        let up = face.normal().as_dvec3();
        for (name, c, dir) in pressure_sites(&src, face) {
            let at = DVec3::new(c.x as f64 + 0.5, c.y as f64 + 0.5, f64::from(c.h) + 1.7);
            let mut eye = basis * at + src.frame.offset() as f64 + up * src.frame.half_edge();
            // A forest trunk or crown can occupy the stress camera. Rise
            // to the first free cell on that same column, recording the lift.
            let lift = (0..=32)
                .find(|&n| {
                    let point = (eye + up * f64::from(n)).floor().as_ivec3();
                    let mut cell = [BlockStateId::AIR];
                    src.fill(
                        0,
                        IAabb::from_min_size(point, IVec3::ONE),
                        &mut cell,
                        &|| false,
                    )
                    .unwrap();
                    cell[0].is_air()
                })
                .expect("camera above terrain and trees");
            eye += up * f64::from(lift);
            let nominal = forecast(&src, eye, basis * dir, up, false);
            let biased = forecast(&src, eye, basis * dir, up, true);
            let proposal = survey(
                &src,
                src.cube(),
                Camera {
                    eye,
                    dir: basis * dir,
                    up,
                },
                Policy {
                    gain: 1.,
                    near_only: true,
                    ..Policy::normal(true)
                },
            )
            .total;
            // Rank by the larger fraction of the two nominal budgets.
            let score = (nominal.0 * 1120).max(nominal.1 * 4400);
            let body = eye - DVec3::splat(src.frame.offset() as f64);
            let line = format!(
                "{face:?} {name} eye={body:.1} direction={} nominal={nominal:?} bias1.5={biased:?} proposal={proposal:?}",
                basis * dir
            );
            println!("{line}");
            results.push((score, body, line));
        }
    }
    results.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut selected = Vec::<DVec3>::new();
    for (_, eye, line) in results {
        if selected.iter().all(|p| p.distance(eye) >= 256.) {
            selected.push(eye);
            println!("rank {} {line}", selected.len());
            if selected.len() == 3 {
                break;
            }
        }
    }
    assert_eq!(selected.len(), 3);
}
