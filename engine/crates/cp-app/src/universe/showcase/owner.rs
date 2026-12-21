//! The owner set of the beauty review (owner, 2026-12-07), after the fixed 32 of §8.5: Heimat
//! rising over Kiesel's limb (Apollo 8's "Earthrise"), the cube sun, one portrait of each body,
//! a provisional surface view of each body without one in the fixed set (each body gets its own
//! theme in E6, so these show today's state only) and Heimat's signature image of
//! `docs/PLANETEN.md`. Every camera follows from the ephemeris and the body data at an authored
//! game time; nothing reads pixels.
use super::super::{
    RouteSample, UniverseCamera, ViewMode,
    camera::look,
    route::camera,
    tour::{orbit, orbit_view},
};
use cp_core::{
    det,
    face::Face,
    ids::BodyId,
    math::DVec3,
    time::{TICK_HZ, Tick},
};
use cp_universe::{RefFrame, Rotation, SimTime, SystemDef};
use std::f64::consts::{FRAC_PI_3, PI};

/// The body-frame point 1.7 m above the ground at `(a, b)` of `face`, as
/// `UniverseScene::surface_eye` places it; `None` for a body without terrain.
pub(in crate::universe) type SurfaceEye<'a> = dyn Fn(BodyId, Face, f64, f64) -> Option<DVec3> + 'a;

/// Height of a standing eye above the ground (m), as `surface_eye` places it.
const EYE_HEIGHT_M: f64 = 1.7;

/// The portraits, in the order of the set.
const PORTRAITS: [&str; 8] = [
    "cubeplanet:heimat",
    "cubeplanet:kiesel",
    "cubeplanet:cinder",
    "cubeplanet:ignis",
    "cubeplanet:thalassa",
    "cubeplanet:glacia",
    "cubeplanet:zephyr",
    "cubeplanet:relikt",
];
/// Game seconds of the sun's portrait: the start of a game.
const SUN_S: u64 = 0;
/// The sun height over two faces (sine, 30°) from which a body's portrait may be taken when the
/// sun never stands over three of its faces.
const PORTRAIT_TWO_FACES: f64 = 0.5;
/// The sun height over three faces (sine, 15°) that a portrait's own time seeks first (R9, lead,
/// 2026-12-07); where the sun never reaches it, PORTRAIT_LIT over three faces will do.
const PORTRAIT_THREE_FACES: f64 = 0.26;
/// How far (game minutes, in ten-minute steps) a portrait's own time is sought: two of Heimat's
/// years, over which a tilted body's seasons bring the sun over three faces.
const PORTRAIT_SEARCH_MIN: u64 = 2 * 365 * 24 * 60;
/// Smallest share of the visible area for each of the three faces of a portrait's corner view.
const PORTRAIT_MIN_FACE: f64 = 0.15;
/// Sun height over a face (sine) from which a portrait counts the face as lit (10°).
const PORTRAIT_LIT: f64 = 0.17;
/// Sun height over a face (sine) from which a portrait counts the face as well lit; lower, its
/// lit area counts in proportion.
const PORTRAIT_WELL_LIT: f64 = 0.3;
/// Edge-on size (px of the 1080-line frame) from which another body counts as a disc that a
/// portrait keeps out of its frame (R9: 2° of bounding sphere let a 10 px body into shot 36); a
/// smaller one shows as a point among the stars, as the sky draws it below 4 px.
const PORTRAIT_DISC_PX: f64 = 4.0;
/// Width over height of the showcase's frames (1920 × 1080).
const ASPECT: f64 = 16.0 / 9.0;
/// The sun's exposure, as through a solar filter of optical density 4: the automatic exposure
/// never falls below 1, at which the faces (radiance about 1e4) clip to white. This one maps
/// the brightest face to about 1, three stops below the top of the tone curve, where the
/// darkening towards the edges and the spots show.
const SUN_EXPOSURE: f64 = 1e-4;
/// The solar filter's colour (beauty round 1, action 5): amber glass, as visual solar filters
/// are, normalised to unit luminance so the faces keep their brightness. Through it the sun reads
/// as a star rather than a white lamp; the sunlight on everything else keeps its colour.
const SUN_FILTER: [f32; 3] = [1.25433, 0.96583, 0.58954];

/// Game seconds of the Heimat rise: the sun stands 22° over Kiesel's +Z face from the far side,
/// straight behind the camera, and lights Heimat to 96 %; Kiesel's shadow passes 46 km beside
/// Heimat's centre.
const RISE_S: u64 = 72_075;
/// The same for a moon with a corner towards Heimat: the sun stands 23° over the face -Z, which
/// never sees Heimat, and lights Heimat to 98 %.
const RISE_CORNER_S: u64 = 71_975;
/// Horizontal distance of the camera from Kiesel's limb (m). The limb, 5.5 km long, then spans
/// the frame's width, as the Moon's horizon did in Apollo 8's photograph. Stable orbits start
/// 6.5 km from Kiesel's centre (`home.toml`); from there the whole face would sit in the frame
/// like a table top, so the camera makes a low pass instead.
const RISE_LIMB_DISTANCE_M: f64 = 3_000.0;
/// The same for a moon with a corner towards Heimat, whose limb runs obliquely across the view
/// and spans the frame only from a little closer.
const RISE_CORNER_DISTANCE_M: f64 = 1_300.0;
/// Sun height (degrees) wanted over the face below that camera.
const RISE_SUN_DEG: f64 = 22.0;
/// Angle by which Heimat's lowest corner clears Kiesel's limb.
const RISE_CLEARANCE_DEG: f64 = 0.5;
/// Height of the limb in the frame, from the bottom edge (0) to the top edge (1).
const RISE_LIMB_IN_FRAME: f64 = 0.25;
/// Vertical field of view of the rise: Heimat, about 30° tall, fills two thirds of it.
const RISE_FOV_DEG: f64 = 45.0;

/// Game seconds of Heimat's signature: at dusk, the sun 13° high behind the eye lights both
/// faces at a grazing angle (11° and 6°); Kiesel, 93 % lit, stands 15° over the ridge ahead,
/// 10° beside its line.
const SIGNATURE_S: u64 = 78_560;
/// Height of Kiesel in the frame, from the bottom edge (0) to the top edge (1).
const SIGNATURE_KIESEL_IN_FRAME: f64 = 0.825;

/// A standing eye on a body that has no surface view among the fixed 32.
struct GroundView {
    body: &'static str,
    /// Game seconds: the first morning on which the sun stands 25° over the centre of one of
    /// the body's equatorial faces, with the sun in full view.
    seconds: u64,
    face: Face,
    /// Chart coordinates (m) of the spot on `face`, from a survey of the generator's ground
    /// heights within 0.3 half edges of the centre: a lookout over which the ground stays below
    /// the eye for 300 m across the whole view (±40° about the heading), with 40 m of free air
    /// ahead (no tree in front) and the most visible relief and the most varied skyline. It
    /// stands on land, except on Glacia's frozen sea.
    a: f64,
    b: f64,
    /// The spot on `face` to stand on where the sea covers (`a`, `b`). One view serves two lands:
    /// the frozen pack has mountains where Thalassa's live land is a shallow sea.
    shore: Option<(f64, f64)>,
    /// Azimuth of the view from the sun's, counterclockwise about the local vertical, 60° to
    /// 120° to either side: the sun stays out of the frame and lights the ground from the side.
    heading_deg: f64,
}

const GROUND: [GroundView; 6] = [
    GroundView {
        body: "cubeplanet:cinder",
        seconds: 20_280,
        face: Face::PosX,
        a: -1_540.0,
        b: 1_210.0,
        shore: None,
        heading_deg: 75.0,
    },
    GroundView {
        body: "cubeplanet:ignis",
        seconds: 4_020,
        face: Face::PosX,
        a: -660.0,
        b: 2_860.0,
        shore: None,
        heading_deg: 105.0,
    },
    GroundView {
        body: "cubeplanet:thalassa",
        seconds: 1_110,
        face: Face::PosX,
        a: -1_900.0,
        b: -2_280.0,
        shore: Some((3_960.5, 120.5)),
        heading_deg: 90.0,
    },
    GroundView {
        body: "cubeplanet:glacia",
        seconds: 6_330,
        face: Face::NegX,
        a: 690.0,
        b: -1_610.0,
        shore: None,
        heading_deg: 90.0,
    },
    GroundView {
        body: "cubeplanet:zephyr",
        seconds: 2_580,
        face: Face::NegZ,
        a: 1_900.0,
        b: -1_710.0,
        shore: None,
        heading_deg: 120.0,
    },
    GroundView {
        body: "cubeplanet:relikt",
        seconds: 1_530,
        face: Face::NegZ,
        a: -1_080.0,
        b: 1_980.0,
        shore: None,
        heading_deg: 60.0,
    },
];

/// Kiesel's noon view, on the face +Z: a crater with its steps, half maria, half dust. Its sun and
/// its planet move too much for a heading by the sun's azimuth. The noon sun stands on the side
/// of the corner between -X and +Y, so the eye looks the other way along the diagonal of the
/// face, at lit walls.
const KIESEL_NOON: (f64, f64) = (-359.5, 1_400.5);
/// Length (s) of the search for a noon: longer than Cinder's solar day of 32 h.
const NOON_SEARCH_S: u64 = 40 * 3600;

/// The ground view of `body` at noon: place and heading of its view above, and the first moment
/// from that view's time on at which the sun culminates there, uneclipsed. `None` for Heimat, whose noon
/// is the named shot `noon`.
pub(in crate::universe) fn noon_ground(
    sys: &SystemDef,
    eye: &SurfaceEye<'_>,
    body: &str,
) -> Option<RouteSample> {
    let id = sys.find(body)?;
    let (start, mut sample) = if body == "cubeplanet:kiesel" {
        let p = eye(id, Face::PosZ, KIESEL_NOON.0, KIESEL_NOON.1)?;
        let up = sys.gravity(id).up(p);
        let diagonal = DVec3::new(1.0, -1.0, 0.0);
        let ahead = (diagonal - up * up.dot(diagonal)).normalize();
        (0, still(at(0), camera(RefFrame::Body(id), p, ahead, up)))
    } else {
        let view = GROUND.iter().find(|v| v.body == body)?;
        (view.seconds, ground(sys, eye, view)?)
    };
    let p = sample.camera.position;
    let up = sys.gravity(id).up(p);
    let height = |seconds: u64| {
        let sun = sys
            .body_frame_at(id, at(seconds))
            .point_to_body(sys.sun_pose(at(seconds)).centre);
        up.dot((sun - p).normalize())
    };
    const STEP_S: u64 = 10;
    let noon = (start..start + NOON_SEARCH_S)
        .step_by(STEP_S as usize)
        .skip(1)
        .find(|&s| {
            let h = height(s);
            h > 0.5
                && h >= height(s - STEP_S)
                && h > height(s + STEP_S)
                && sys.insolation(&sys.frames_at(at(s)), id, p).visible >= 1.0 - 1e-8
        })?;
    sample.time = at(noon);
    Some(sample)
}

/// The owner-set camera `i` (an index of the whole showcase). `home` is Heimat, `start` the
/// eye at Heimat's start point (body frame) and `eye` the scene's surface eye.
pub(super) fn resolve(
    sys: &SystemDef,
    home: BodyId,
    start: DVec3,
    eye: &SurfaceEye<'_>,
    i: usize,
) -> Option<RouteSample> {
    match i.checked_sub(super::FIXED_SHOTS)? {
        0 => rise(sys, home),
        1 => Some(portrait(sys, sys.root())),
        k @ 2..=9 => Some(portrait(sys, sys.find(PORTRAITS[k - 2])?)),
        k @ 10..=15 => ground(sys, eye, &GROUND[k - 10]),
        16 => signature(sys, home, start, eye),
        _ => None,
    }
}

/// The exposure a showcase camera fixes instead of the automatic one: the sun's (`i` is an
/// index of the whole showcase).
pub(super) fn fixed_exposure(i: usize) -> Option<f64> {
    (i == super::FIXED_SHOTS + 1).then_some(SUN_EXPOSURE)
}

/// The colour of the solar filter through which a showcase camera looks at the sun (`i` is an
/// index of the whole showcase).
pub(super) fn solar_filter(i: usize) -> Option<[f32; 3]> {
    (i == super::FIXED_SHOTS + 1).then_some(SUN_FILTER)
}

fn at(seconds: u64) -> SimTime {
    SimTime::at(Tick(seconds * u64::from(TICK_HZ)))
}

fn still(time: SimTime, camera: UniverseCamera) -> RouteSample {
    RouteSample {
        time,
        camera,
        view: ViewMode::Eye,
        observer: None,
    }
}

/// The pitch that puts a point at `elevation` (rad) at height `in_frame` of a frame of vertical
/// field `fov_y`, with the point straight ahead.
fn pitch_for(elevation: f64, in_frame: f64, fov_y: f64) -> f64 {
    elevation - det::atan((2.0 * in_frame - 1.0) * det::tan(0.5 * fov_y))
}

/// The body-frame corners of `id`'s cube in the axes of `to`, at the frames `f`.
fn corners(
    sys: &SystemDef,
    f: &[cp_core::frames::BodyFrame],
    id: BodyId,
    to: BodyId,
) -> [DVec3; 8] {
    let half = sys.body(id).reference_radius();
    std::array::from_fn(|c| {
        let s = |bit: usize| if c & bit == 0 { -half } else { half };
        f[to.index()].point_to_body(f[id.index()].point_to_parent(DVec3::new(s(1), s(2), s(4))))
    })
}

/// A body seen 45° off the sun direction (a gibbous phase) at a corner of its cube: of the views
/// on that cone that show three faces, each at least 15 % of the visible area, and keep every
/// other body's disc out of the frame, the one with the most lit faces (a dark face vanishes
/// against the black sky of an airless body), then the most well-lit area, then the most even
/// corner. The tour's orbit fit spans the cube over 60 % of the frame height; the star field
/// lies behind it. The time is the first minute of the game at which the sun stands 30° or more
/// above two faces, as long as its view shows three lit faces (Thalassa, Relikt). Otherwise the
/// body takes its own time (R9, lead, 2026-12-07), in ten-minute steps from the start of the game
/// over two years: the first at which the sun stands 15° or more above three faces and a clear
/// corner view shows all three lit (Heimat, Glacia), else 10° or more; a body whose axis never
/// lets the sun over three faces (Kiesel, Cinder, Ignis, Zephyr) takes the first at which the sun
/// stands 30° or more above two faces and a clear corner view exists. The sun keeps the tour's
/// view of it at the start of the game.
fn portrait(sys: &SystemDef, id: BodyId) -> RouteSample {
    if id == sys.root() {
        let time = at(SUN_S);
        return still(time, orbit_view(sys, id, time));
    }
    let sun_at = |time: SimTime| {
        sys.body_frame_at(id, time)
            .point_to_body(sys.sun_pose(time).centre)
            .normalize()
    };
    let heights = |time: SimTime| {
        let mut height = Face::ALL.map(|face| face.normal().as_dvec3().dot(sun_at(time)));
        height.sort_by(f64::total_cmp);
        height
    };
    let r = sys.body(id).reference_radius();
    // The best corner view at `time` (lit faces, well-lit percent, evenness, camera).
    let view = |time: SimTime| {
        let sun = sun_at(time);
        let f = sys.frames_at(time);
        let clear = |cam: &UniverseCamera| {
            let axis = cam.orientation * DVec3::NEG_Z;
            let corner = det::atan(det::tan(0.5 * cam.fov_y) * (1.0 + ASPECT * ASPECT).sqrt());
            sys.ids()
                .filter(|&other| other != id && other != sys.root())
                .all(|other| {
                    let to = f[id.index()].point_to_body(f[other.index()].position) - cam.position;
                    let half = sys.body(other).reference_radius();
                    let reach = det::asin((3f64.sqrt() * half / to.length()).min(1.0));
                    let edge_px = half / to.length() / det::tan(0.5 * cam.fov_y) * 1080.0;
                    edge_px < PORTRAIT_DISC_PX
                        || det::acos(axis.dot(to.normalize()).clamp(-1.0, 1.0)) > corner + reach
                })
        };
        let u = sun.any_orthonormal_vector();
        let v = sun.cross(u);
        (0..360u32)
            .map(|k| {
                let (s, c) = det::sin_cos(f64::from(k).to_radians());
                orbit(id, r, (sun + u * c + v * s).normalize())
            })
            .filter(clear)
            .filter_map(|cam| {
                let area = face_areas(&cam, r);
                let total: f64 = area.iter().sum();
                let shares = area.map(|a| a / total);
                if shares.iter().filter(|&&a| a >= PORTRAIT_MIN_FACE).count() != 3 {
                    return None;
                }
                let height = Face::ALL.map(|face| face.normal().as_dvec3().dot(sun));
                let lit = shares
                    .iter()
                    .zip(height)
                    .filter(|&(&a, h)| a > 0.0 && h > PORTRAIT_LIT)
                    .count();
                let well_lit: f64 = shares
                    .iter()
                    .zip(height)
                    .map(|(a, h)| a * (h / PORTRAIT_WELL_LIT).clamp(0.0, 1.0))
                    .sum();
                let even = shares
                    .into_iter()
                    .filter(|&a| a > 0.0)
                    .fold(f64::INFINITY, f64::min);
                // Whole percent of well-lit area, so that the evenness decides between equals.
                Some((lit, (100.0 * well_lit).round(), even, cam))
            })
            .max_by(|a, b| {
                (a.0.cmp(&b.0))
                    .then(a.1.total_cmp(&b.1))
                    .then(a.2.total_cmp(&b.2))
            })
    };
    // The first time at which the sun stands `least` over three faces and a clear corner view
    // shows all three lit.
    let three_faces = |least: f64| {
        (0..PORTRAIT_SEARCH_MIN)
            .step_by(10)
            .map(|minute| at(minute * 60))
            .filter(|&time| heights(time)[3] >= least)
            .find_map(|time| view(time).filter(|v| v.0 == 3).map(|v| (time, v.3)))
    };
    // The first minute of the game at which the sun stands 30° or more above two faces; within a
    // day the sun crosses every face of a turning body. Its view stays where it shows three lit
    // faces.
    let first = (0..=24 * 60)
        .map(|minute| at(minute * 60))
        .find(|&time| heights(time)[4] >= PORTRAIT_TWO_FACES)
        .unwrap_or(at(0));
    let (time, camera) = view(first)
        .filter(|v| v.0 == 3)
        .map(|v| (first, v.3))
        .or_else(|| three_faces(PORTRAIT_THREE_FACES))
        .or_else(|| three_faces(PORTRAIT_LIT))
        .or_else(|| {
            // The first time at which the sun stands 30° over two faces and a clear corner view
            // exists.
            (0..PORTRAIT_SEARCH_MIN)
                .step_by(10)
                .map(|minute| at(minute * 60))
                .filter(|&time| heights(time)[4] >= PORTRAIT_TWO_FACES)
                .find_map(|time| view(time).map(|v| (time, v.3)))
        })
        .unwrap_or_else(|| (at(0), orbit_view(sys, id, at(0))));
    still(time, camera)
}

/// The projected areas of the faces of a cube of half edge `r` that face the camera, in the
/// camera's image plane (body frame, as the tour measures its views).
fn face_areas(c: &UniverseCamera, r: f64) -> [f64; 6] {
    Face::ALL.map(|face| {
        let n = face.normal().as_dvec3();
        if n.dot(c.position) <= r {
            return 0.0;
        }
        let project = |u: f64, v: f64| {
            let p = r * (n + u * face.u_dir().as_dvec3() + v * face.v_dir().as_dvec3());
            let p = c.orientation.conjugate() * (p - c.position);
            p.truncate() / -p.z
        };
        let [a, b, c, d] = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(u, v)| project(u, v));
        (c - a).perp_dot(d - b).abs() * 0.5
    })
}

/// Heimat rising over Kiesel's limb (Apollo 8's "Earthrise"). Kiesel keeps its near face to
/// Heimat, so Heimat rises only for a flying eye. The camera passes over the neighbouring face
/// that the sun lights at a low angle from the far side, in the plane of that face's normal and
/// the far side's axis, at the height where Heimat's lowest corner has just cleared the limb,
/// the edge of that face towards Heimat. The sun stands behind the camera.
fn rise(sys: &SystemDef, home: BodyId) -> Option<RouteSample> {
    let moon = sys.find("cubeplanet:kiesel")?;
    let cornered = matches!(sys.body(moon).rotation, Rotation::SynchronousToward(_));
    let time = at(if cornered { RISE_CORNER_S } else { RISE_S });
    let f = sys.frames_at(time);
    let kiesel = f[moon.index()];
    let r = sys.body(moon).reference_radius();
    let heimat = kiesel.point_to_body(f[home.index()].position);
    let sun = kiesel.point_to_body(f[sys.root().index()].position);
    if cornered {
        return rise_behind_a_corner(heimat, sun, &corners(sys, &f, home, moon), r)
            .map(|camera| still(time, camera(moon)));
    }
    let near = Face::from_dominant_axis(heimat).normal().as_dvec3();
    let up = Face::ALL
        .map(|face| face.normal().as_dvec3())
        .into_iter()
        .filter(|n| n.dot(near) == 0.0)
        .max_by(|a, b| a.dot(sun).total_cmp(&b.dot(sun)))?;
    let planet = corners(sys, &f, home, moon);
    let elevation = |c: DVec3, p: DVec3| det::asin(up.dot((p - c).normalize()));
    let limb = (near + up) * r;
    let pass = |height: f64| limb - near * RISE_LIMB_DISTANCE_M + up * height;
    let clearance = |height: f64| {
        let c = pass(height);
        planet
            .iter()
            .map(|&p| elevation(c, p))
            .fold(f64::INFINITY, f64::min)
            - elevation(c, limb)
    };
    // Level with the face Kiesel hides Heimat; higher up Heimat clears the limb.
    let (mut lo, mut hi) = (0.0, RISE_LIMB_DISTANCE_M);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if clearance(mid) < RISE_CLEARANCE_DEG.to_radians() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let c = pass(hi);
    let ahead = (heimat - c - up * up.dot(heimat - c)).normalize();
    let fov_y = RISE_FOV_DEG.to_radians();
    let (sin, cos) = det::sin_cos(pitch_for(elevation(c, limb), RISE_LIMB_IN_FRAME, fov_y));
    Some(still(
        time,
        UniverseCamera {
            fov_y,
            ..camera(RefFrame::Body(moon), c, ahead * cos + up * sin, up)
        },
    ))
}

/// [`rise`] for a moon that turns a corner to Heimat (GELAENDE.md §6). Three of its faces never
/// see Heimat, three always do, and between them runs a limb of six edges. The camera flies over
/// a far face at the limb's back and looks along the line to Heimat across one of these edges,
/// the one whose far face has the sun nearest to [`RISE_SUN_DEG`]: high enough that Heimat's
/// lowest corner has just cleared the edge, which lies level in the frame. `heimat`, `sun` and
/// Heimat's `planet` corners are in the moon's axes, `r` is its half edge.
fn rise_behind_a_corner(
    heimat: DVec3,
    sun: DVec3,
    planet: &[DVec3; 8],
    r: f64,
) -> Option<impl Fn(BodyId) -> UniverseCamera> {
    let normals = Face::ALL.map(|face| face.normal().as_dvec3());
    let wanted = det::sin(RISE_SUN_DEG.to_radians());
    let (far, near) = normals
        .into_iter()
        .filter(|n| n.dot(heimat) < 0.0)
        .flat_map(|far| normals.map(|near| (far, near)))
        .filter(|(far, near)| near.dot(heimat) > 0.0 && near.dot(*far) == 0.0)
        .min_by(|a, b| {
            let off = |far: DVec3| (far.dot(sun.normalize()) - wanted).abs();
            off(a.0).total_cmp(&off(b.0))
        })?;
    let limb = (far + near) * r;
    let sight = (heimat - limb).normalize();
    let edge = far.cross(near);
    let across = (edge - sight * edge.dot(sight)).normalize();
    let up = across.cross(sight) * across.cross(sight).dot(far).signum();
    let fov_y = RISE_FOV_DEG.to_radians();
    // The eye `height` above the line of sight, its forward and its top direction, and the angle
    // by which Heimat's lowest corner clears the edge in the frame.
    let pass = |height: f64| {
        let c = limb - sight * RISE_CORNER_DISTANCE_M + up * height;
        let level = heimat - c;
        let ahead = (level - up * up.dot(level)).normalize();
        let elevation = det::asin(up.dot((limb - c).normalize()));
        let (sin, cos) = det::sin_cos(pitch_for(elevation, RISE_LIMB_IN_FRAME, fov_y));
        let forward = ahead * cos + up * sin;
        // The edge recedes to one side and would lean in the frame: roll until it lies level.
        let mut top = up;
        for _ in 0..8 {
            let view = look(forward, top).conjugate();
            let (p, e) = (view * (limb - c), view * edge);
            let lean = det::atan2(p.y * e.z - e.y * p.z, p.x * e.z - e.x * p.z);
            top = det::dquat_from_axis_angle(forward, (lean / PI).round() * PI - lean) * top;
        }
        let view = look(forward, top).conjugate();
        let height_in_frame = |p: DVec3| {
            let p = view * (p - c);
            det::atan(p.y / -p.z)
        };
        let lowest = planet
            .iter()
            .map(|&p| height_in_frame(p))
            .fold(f64::INFINITY, det::min);
        (c, forward, top, lowest - height_in_frame(limb))
    };
    let (mut lo, mut hi) = (0.0, RISE_CORNER_DISTANCE_M);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if pass(mid).3 < RISE_CLEARANCE_DEG.to_radians() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let (c, forward, top, _) = pass(hi);
    Some(move |moon| UniverseCamera {
        fov_y,
        ..camera(RefFrame::Body(moon), c, forward, top)
    })
}

/// The eye of `view`: over its spot, or over its `shore` where the spot lies under the sea.
fn stand(sys: &SystemDef, eye: &SurfaceEye<'_>, view: &GroundView) -> Option<DVec3> {
    let id = sys.find(view.body)?;
    let p = eye(id, view.face, view.a, view.b)?;
    let body = sys.body(id);
    let height = p.dot(view.face.normal().as_dvec3()) - body.reference_radius();
    let afloat = height <= body.cube()?.sea_level + EYE_HEIGHT_M + 1e-6;
    match view.shore {
        Some((a, b)) if afloat => eye(id, view.face, a, b),
        _ => Some(p),
    }
}

/// A standing eye looking level along the horizon, the sun to one side.
fn ground(sys: &SystemDef, eye: &SurfaceEye<'_>, view: &GroundView) -> Option<RouteSample> {
    let id = sys.find(view.body)?;
    let time = at(view.seconds);
    let p = stand(sys, eye, view)?;
    let up = sys.gravity(id).up(p);
    let sun = sys
        .body_frame_at(id, time)
        .point_to_body(sys.sun_pose(time).centre)
        - p;
    let toward_sun = (sun - up * up.dot(sun)).normalize();
    let ahead = det::dquat_from_axis_angle(up, view.heading_deg.to_radians()) * toward_sun;
    Some(still(time, camera(RefFrame::Body(id), p, ahead, up)))
}

/// Heimat's signature image uses the +Z/+Y ridge (UNIVERSUM §8.5). The time of dusk and
/// Kiesel's passage belong to this edge even when a new meadow lies nearer another one.
/// Follow the start's meridian to the ridge and look along it towards Kiesel.
fn signature(
    sys: &SystemDef,
    home: BodyId,
    start: DVec3,
    eye: &SurfaceEye<'_>,
) -> Option<RouteSample> {
    let moon = sys.find("cubeplanet:kiesel")?;
    let r = sys.body(home).reference_radius();
    // The ground of each face in the column beside the edge.
    let inner = r - 0.5;
    let z = eye(home, Face::PosZ, start.x, inner)?.z - EYE_HEIGHT_M;
    let y = eye(home, Face::PosY, inner, start.x)?.y - EYE_HEIGHT_M;
    let ridge = DVec3::new(start.x, y, z);
    let up = sys.gravity(home).up(ridge);
    let p = ridge + up * EYE_HEIGHT_M;
    let time = at(SIGNATURE_S);
    let f = sys.frames_at(time);
    let kiesel = f[home.index()].point_to_body(f[moon.index()].position) - p;
    let ahead = DVec3::new(kiesel.x.signum(), 0., 0.);
    let ahead = (ahead - up * up.dot(ahead)).normalize();
    let (sin, cos) = det::sin_cos(pitch_for(
        det::asin(up.dot(kiesel.normalize())),
        SIGNATURE_KIESEL_IN_FRAME,
        FRAC_PI_3,
    ));
    Some(still(
        time,
        camera(RefFrame::Body(home), p, ahead * cos + up * sin, up),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        scene::generators::CubeSource,
        stage::Engine,
        universe::{FIXED_SHOTS, SHOWCASE, generators, tests::home, worlds::surface_point},
    };
    use cp_core::frames::BodyFrame;
    use cp_universe::CubeDef;

    /// What the scene hands the owner set, loaded without a GPU: the system, Heimat's start eye
    /// and each body's ground.
    struct Inputs {
        sys: SystemDef,
        home: BodyId,
        start: DVec3,
        cubes: Vec<Option<(CubeDef, CubeSource)>>,
    }
    impl Inputs {
        fn load() -> Self {
            let (sys, home) = home();
            let engine = Engine::new().unwrap();
            let cubes: Vec<_> = sys
                .ids()
                .map(|id| {
                    let cube = sys.body(id).cube()?.clone();
                    Some((cube, generators::build(&sys, id, &engine).unwrap().0))
                })
                .collect();
            let (cube, source) = cubes[home.index()].as_ref().unwrap();
            let (face, a, b) = source.start_point();
            let start = surface_point(cube, source, face, a, b, EYE_HEIGHT_M);
            Self {
                sys,
                home,
                start,
                cubes,
            }
        }
        fn eye(&self, id: BodyId, face: Face, a: f64, b: f64) -> Option<DVec3> {
            let (cube, source) = self.cubes[id.index()].as_ref()?;
            Some(surface_point(cube, source, face, a, b, EYE_HEIGHT_M))
        }
        fn resolve(&self, i: usize) -> Option<RouteSample> {
            resolve(
                &self.sys,
                self.home,
                self.start,
                &|id, face, a, b| self.eye(id, face, a, b),
                i,
            )
        }
        fn id(&self, key: &str) -> BodyId {
            self.sys.find(key).unwrap()
        }
    }

    /// Image coordinates of a system point, in [-1, 1] inside the 16:9 frame; `None` behind the
    /// eye.
    fn project(sys: &SystemDef, f: &[BodyFrame], c: &UniverseCamera, p: DVec3) -> Option<[f64; 2]> {
        let v =
            c.orientation.conjugate() * (sys.ref_frame(c.frame, f).point_to_body(p) - c.position);
        let t = (0.5 * c.fov_y).tan();
        (v.z < 0.0).then(|| [v.x / -v.z / (t * 16.0 / 9.0), v.y / -v.z / t])
    }

    fn system_corners(sys: &SystemDef, f: &[BodyFrame], id: BodyId) -> [DVec3; 8] {
        let half = sys.body(id).reference_radius();
        std::array::from_fn(|c| {
            let s = |bit: usize| if c & bit == 0 { -half } else { half };
            f[id.index()].point_to_parent(DVec3::new(s(1), s(2), s(4)))
        })
    }

    /// The share of the frame height that a body's cube spans.
    fn height_share(sys: &SystemDef, f: &[BodyFrame], c: &UniverseCamera, id: BodyId) -> f64 {
        let ys = system_corners(sys, f, id).map(|p| project(sys, f, c, p).unwrap()[1]);
        let lo = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        0.5 * (hi - lo)
    }

    /// Lit share of `id`'s disc seen from `eye` (system points), from the phase angle.
    fn lit(sys: &SystemDef, f: &[BodyFrame], id: BodyId, eye: DVec3) -> f64 {
        let body = f[id.index()].position;
        let sun = f[sys.root().index()].position;
        0.5 * (1.0 + (sun - body).normalize().dot((eye - body).normalize()))
    }

    #[test]
    fn every_owner_camera_resolves_and_stays_deterministic() {
        assert_eq!(FIXED_SHOTS, 32, "the fixed showcase of §8.5");
        assert_eq!(SHOWCASE.len(), FIXED_SHOTS + 17);
        for (i, shot) in SHOWCASE.iter().enumerate() {
            assert_eq!(shot.index, i);
        }
        let a = Inputs::load();
        let b = Inputs::load();
        assert!(
            a.resolve(FIXED_SHOTS - 1).is_none(),
            "fixed shots resolve by route"
        );
        assert!(a.resolve(SHOWCASE.len()).is_none());
        for (i, shot) in SHOWCASE.iter().enumerate().skip(FIXED_SHOTS) {
            let s = a
                .resolve(i)
                .unwrap_or_else(|| panic!("{} does not resolve", shot.name));
            assert_eq!(Some(&s), a.resolve(i).as_ref(), "{}", shot.name);
            assert_eq!(Some(&s), b.resolve(i).as_ref(), "{}", shot.name);
            assert!(s.camera.position.is_finite() && s.camera.orientation.is_normalized());
            assert_eq!((s.view, s.observer), (ViewMode::Eye, None), "{}", shot.name);
        }
    }

    #[test]
    fn owner_cameras_frame_their_subjects() {
        let g = Inputs::load();
        let sys = &g.sys;
        let kiesel = g.id("cubeplanet:kiesel");
        // Heimat rises: whole in the frame, lit, just clear of Kiesel's limb; the sun low over
        // the face below and behind the camera; a level limb across the whole frame.
        let s = g.resolve(32).unwrap();
        let f = sys.frames_at(s.time);
        assert_eq!(s.camera.frame, RefFrame::Body(kiesel));
        let heimat =
            system_corners(sys, &f, g.home).map(|p| project(sys, &f, &s.camera, p).unwrap());
        assert!(heimat.iter().all(|p| p[0].abs() < 1.0 && p[1].abs() < 1.0));
        let k = f[kiesel.index()];
        let eye = k.point_to_parent(s.camera.position);
        let sun = k.point_to_body(f[sys.root().index()].position).normalize();
        // The limb is the edge between a face that sees Heimat and the one below the eye, which
        // does not; it crosses the whole frame, level, below every corner of Heimat.
        let toward = k.point_to_body(f[g.home.index()].position);
        let rk = sys.body(kiesel).reference_radius();
        let p = s.camera.position;
        let normals = Face::ALL.map(|face| face.normal().as_dvec3());
        let below = normals
            .into_iter()
            .filter(|n| n.dot(toward) < 0.0)
            .max_by(|a, b| a.dot(p).total_cmp(&b.dot(p)))
            .unwrap();
        assert!(p.dot(below) > rk);
        let tan = (0.5 * s.camera.fov_y).tan();
        let lowest = heimat.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
        // Where the edge towards `near` runs `along` m from its middle, on the screen.
        let edge = |near: DVec3, along: f64| {
            let p = (near + below) * rk + below.cross(near) * along;
            project(sys, &f, &s.camera, k.point_to_parent(p))
        };
        let near = normals
            .into_iter()
            .filter(|n| n.dot(toward) > 0.0 && n.dot(below) == 0.0)
            .filter(|&near| edge(near, 0.0).is_some_and(|p| p[0].abs() < 0.05))
            .min_by(|&a, &b| {
                let off = |near| (edge(near, 0.0).unwrap()[1] + 0.5).abs();
                off(a).total_cmp(&off(b))
            })
            .expect("a limb in the middle of the frame");
        let middle = edge(near, 0.0).unwrap()[1];
        let [left, right] = [-100.0, 100.0].map(|along| edge(near, along).unwrap());
        let slope = (right[1] - left[1]) / (right[0] - left[0]) * 9.0 / 16.0;
        assert!(slope.abs() < 0.02, "a level limb: {slope}");
        // Both ends lie outside the frame, or the edge runs past the eye.
        for side in [-rk, rk] {
            let end = edge(near, side);
            assert!(end.is_none_or(|p| p[0].abs() > 1.0), "{end:?}");
        }
        let gap = (lowest * tan).atan() - (middle * tan).atan();
        assert!(
            (0.0..=2f64.to_radians()).contains(&gap),
            "{}",
            gap.to_degrees()
        );
        assert!(lit(sys, &f, g.home, eye) > 0.9);
        let height = below.dot(sun).asin().to_degrees();
        assert!((15.0..=30.0).contains(&height), "{height}");
        assert!((s.camera.orientation * DVec3::NEG_Z).dot(sun) < 0.0);
        assert!(sys.sun_visibility(&f, eye, None) > 0.99);
        // The sun and the portraits: the cube spans 60 % of the frame height; the bodies are
        // seen 45° off the sun direction at a corner, at least two faces lit, and stand in full
        // sunlight.
        for (i, key) in std::iter::once("cubeplanet:sonne")
            .chain(PORTRAITS)
            .enumerate()
        {
            let s = g.resolve(33 + i).unwrap();
            let f = sys.frames_at(s.time);
            let id = g.id(key);
            assert_eq!(s.camera.frame, RefFrame::Body(id));
            assert!(
                (height_share(sys, &f, &s.camera, id) - 0.6).abs() < 1e-6,
                "{key}"
            );
            if id != sys.root() {
                let sun = f[id.index()]
                    .point_to_body(f[sys.root().index()].position)
                    .normalize();
                let phase = sun.angle_between(s.camera.position).to_degrees();
                assert!((phase - 45.0).abs() < 1e-6, "{key}: {phase}");
                assert!(sys.sun_visibility(&f, f[id.index()].position, Some(id)) > 0.99);
                let r = sys.body(id).reference_radius();
                let visible: Vec<_> = Face::ALL
                    .map(|face| face.normal().as_dvec3())
                    .into_iter()
                    .filter(|n| n.dot(s.camera.position) > r)
                    .collect();
                assert_eq!(visible.len(), 3, "{key}: a corner view");
                let lit = visible.iter().filter(|n| n.dot(sun) > PORTRAIT_LIT).count();
                // R9: three lit faces wherever the sun ever stands over three faces; Kiesel,
                // Cinder, Ignis and Zephyr turn about axes that never let it (over two years the
                // third face's sun stays below 1.6°, 4.2°, 2.2° and 7.5°).
                let three = !["kiesel", "cinder", "ignis", "zephyr"]
                    .iter()
                    .any(|name| key.ends_with(name));
                assert!(lit >= if three { 3 } else { 2 }, "{key}: {lit} lit faces");
                for other in sys.ids().filter(|&o| o != id && o != sys.root()) {
                    let inside = system_corners(sys, &f, other)
                        .iter()
                        .filter_map(|&p| project(sys, &f, &s.camera, p))
                        .any(|p| p[0].abs() <= 1.0 && p[1].abs() <= 1.0);
                    let eye = f[id.index()].point_to_parent(s.camera.position);
                    let distance = f[other.index()].position.distance(eye);
                    let edge_px = sys.body(other).reference_radius()
                        / distance
                        / (0.5 * s.camera.fov_y).tan()
                        * 1080.0;
                    assert!(
                        !inside || edge_px < PORTRAIT_DISC_PX,
                        "{key}: {} in the frame",
                        sys.body(other).key
                    );
                }
            }
        }
        // Surface views: a standing eye looks level along the horizon; the sun stands 20–30°
        // high, in full view and outside the frame.
        for (i, view) in GROUND.iter().enumerate() {
            let s = g.resolve(42 + i).unwrap();
            let f = sys.frames_at(s.time);
            let id = g.id(view.body);
            assert_eq!(s.camera.frame, RefFrame::Body(id));
            assert_eq!(
                Some(s.camera.position),
                stand(sys, &|id, face, a, b| g.eye(id, face, a, b), view)
            );
            let up = sys.gravity(id).up(s.camera.position);
            assert!((s.camera.orientation * DVec3::NEG_Z).dot(up).abs() < 1e-9);
            let light = sys.insolation(&f, id, s.camera.position);
            let elevation = up.dot(light.direction).asin().to_degrees();
            assert!(
                (20.0..=30.0).contains(&elevation),
                "{}: {elevation}",
                view.body
            );
            assert!(light.visible > 0.99, "{}", view.body);
            let in_frame = project(sys, &f, &s.camera, f[sys.root().index()].position)
                .is_some_and(|p| p[0].abs() < 1.1 && p[1].abs() < 1.1);
            assert!(!in_frame, "{}", view.body);
        }
        // Heimat's signature: on the ridge, looking along the edge; Kiesel, nearly full, high
        // above the ridge's vanishing point; both faces in low sunlight.
        let s = g.resolve(48).unwrap();
        let f = sys.frames_at(s.time);
        assert_eq!(s.camera.frame, RefFrame::Body(g.home));
        let p = s.camera.position;
        let r = sys.body(g.home).reference_radius();
        let ridge: Vec<_> = (0..3).filter(|&axis| p[axis].abs() > r).collect();
        assert_eq!(ridge.len(), 2, "the eye stands over an edge");
        assert!(p.y > r && p.z > r, "the +Y/+Z ridge at dusk, eye {p:?}");
        let forward = s.camera.orientation * DVec3::NEG_Z;
        let along = 3 - ridge[0] - ridge[1];
        let up = sys.gravity(g.home).up(p);
        let level = (forward - up * up.dot(forward)).normalize();
        assert!(level[along].abs() > 1.0 - 1e-9, "looks along the edge");
        let h = f[g.home.index()];
        let k = project(sys, &f, &s.camera, f[kiesel.index()].position).unwrap();
        let mut ahead = DVec3::ZERO;
        ahead[along] = level[along].signum();
        let apex = project(sys, &f, &s.camera, h.point_to_parent(p + ahead * 1e9)).unwrap();
        assert!(k[0].abs() < 1.0 && (apex[1]..1.0).contains(&k[1]));
        assert!(lit(sys, &f, kiesel, h.point_to_parent(p)) > 0.8);
        let sun = (h.point_to_body(f[sys.root().index()].position) - p).normalize();
        for axis in ridge {
            let mut n = DVec3::ZERO;
            n[axis] = p[axis].signum();
            assert!(sun.dot(n).asin().to_degrees() > 3.0);
        }
        assert!(sys.sun_visibility(&f, h.point_to_parent(p), Some(g.home)) > 0.99);
    }
}
