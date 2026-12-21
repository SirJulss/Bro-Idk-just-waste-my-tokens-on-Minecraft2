//! The flight routes of the cube scene (docs/STREAMING.md §8.3): deterministic functions of
//! time in Heimat's body frame, sampled at 60 Hz camera time by the tools.
//!
//! A route is built in three steps:
//!
//! 1. **Geometry.** Legs of a dense path (samples every few metres): standing points,
//!    terrain-following lines, arcs over an edge or a corner, a climbing turn, the circular orbit,
//!    a Bézier descent and a vertical approach. Terrain-following legs keep their height above
//!    the level-0 ground (or the water) smoothed over 2 s of travel at the leg's nominal speed:
//!    above the highest ground within two smoothing radii (an upper envelope, so the smoothed
//!    path never cuts into a slope), smoothed twice (so its bends are C¹); they rise to at least
//!    30 m above every landmark they pass over.
//! 2. **Timing.** The speed along each run of moving legs is planned with a forward and a
//!    backward pass over the path's arc length: the largest speed that keeps every sample's
//!    limit (321 m/s below 2 km altitude, 1,500 m/s above; the leg's own speed) and its
//!    acceleration limit, from the run's start speed to its end speed (0 next to a standing
//!    leg). Constant acceleration between samples gives each sample its time.
//! 3. **Keyframes.** Positions and view directions every [`KEY_STEP_S`] seconds;
//!    [`Route::camera`] evaluates uniform Catmull-Rom splines through them (with zero tangents
//!    where the camera stands, so a stop neither overshoots nor creeps), so positions and view
//!    directions are C¹ in time. The camera's up is `−gravity` at the eye, which rolls the view
//!    over at edges.
//!
//! | route | content |
//! |---|---|
//! | [`RouteName::Flight`] | 10 s standing at S → 20 s accelerating to 321 m/s and up to 50 m → low pass along `+u` → over the `+Z/+X` edge 300 m above its crest → a climbing turn to the 40 km orbit → 60 s on the orbit at 321 m/s, 25° below the horizon → descent to a point of land 2 km from S ([`landing_point`]; at most `10 · (1 + h/10)` m/s below 2 km) → 10 s standing |
//! | [`RouteName::Lowpass`] | 10 s accelerating to 321 m/s, then 60 s at 321 m/s, 50 m above the ground, straight along `+u` from S |
//! | [`RouteName::Descent`] | from 40 km over the `+Z` face centre down to S (`min(321, 10 + 0.028 h)` m/s, about 150 s) |
//! | [`RouteName::Edge`] | 200 m/s, 100 m above the crest of the `+Z/+X` edge for 60 s, then over the `+X/+Y/+Z` corner and down the `+Y` face's diagonal (90 s) |
//! | [`RouteName::Edits`] | standing at S for 30 s; from 5 s one 3 × 3 × 3 dig per second at chunk corners within 30 m (20 digs); at 25 s a 2 × 2 × 64 m tower and a 40 × 1 × 10 m wall of logs within 60 m |

use std::f64::consts::{FRAC_PI_2, FRAC_PI_3, PI};
use std::fmt;

use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_universe::GravityField;
use cp_voxel::CellEdit;

use super::{CubeCamera, gravity_up};
use crate::scene::generators::CubeSource;

/// Camera rate of the tools (Hz): routes are sampled at `t = n / 60` s.
pub const ROUTE_HZ: f64 = 60.0;
/// Time between two keyframes of the splines (s): two camera frames, so that the spline cuts
/// the arcs of the path by less than 0.1 % of their speed.
pub const KEY_STEP_S: f64 = 1.0 / 30.0;
/// Vertical field of view of the route cameras (rad): 60°, the reference of the LOD metric.
pub const ROUTE_FOV_Y: f64 = FRAC_PI_3;
/// Eye height of a standing camera above the level-0 ground (m).
pub const EYE_HEIGHT_M: f64 = 1.7;
/// Below this altitude (m above the reference surface, `‖q‖∞ − R`) routes keep to
/// [`LOW_SPEED_MS`].
pub const LOW_ALTITUDE_M: f64 = 2_000.0;
/// Highest speed below [`LOW_ALTITUDE_M`] (m/s): Heimat's circular speed at 40 km.
pub const LOW_SPEED_MS: f64 = 321.0;
/// Highest speed above [`LOW_ALTITUDE_M`] (m/s).
pub const HIGH_SPEED_MS: f64 = 1_500.0;
/// Least height of a route above every landmark it passes over (m).
pub const LANDMARK_CLEARANCE_M: f64 = 30.0;
/// Terrain-following legs smooth the ground over this much travel time (s).
pub const SMOOTHING_S: f64 = 2.0;

/// Cruise speed of the high legs (climb, descent) above [`LOW_ALTITUDE_M`] (m/s).
const HIGH_CRUISE_MS: f64 = 1_000.0;
/// Speed changes of the high legs and arcs (m/s²).
const MANOEUVRE_ACCEL: f64 = 50.0;
/// Spacing of the path samples (m).
const PATH_STEP_M: f64 = 4.0;
/// The low speed limit holds this far above [`LOW_ALTITUDE_M`] on the path (m).
const LIMIT_MARGIN_M: f64 = 50.0;
/// The spline through the keyframes is checked against the speed limits at this rate (Hz): four
/// samples per camera frame, the camera frames among them.
const SPEED_CHECK_HZ: f64 = 4.0 * ROUTE_HZ;
/// Timing plans a route may try before it keeps the last one (see [`Builder::finish`]).
const SPEED_PLANS: u32 = 4;
/// Spacing of the ground profile of a terrain-following leg (m).
const PROFILE_STEP_M: f64 = 2.0;
/// Extra padding of a terrain-following profile beyond its smoothing windows (m).
const PROFILE_PAD_M: f64 = 16.0;
/// Terrain-following legs rise by this share of the keyframe spacing (at most 2 m): the spline
/// between keyframes cuts the bends of the path.
const SPLINE_MARGIN_SHARE: f64 = 0.25;
/// Landmarks count for a route that passes within this distance (m) of their footprint.
const LANDMARK_MARGIN_M: f64 = 30.0;
/// Terrain-following legs keep this much more than [`LANDMARK_CLEARANCE_M`] over landmarks (m).
const LANDMARK_SPLINE_MARGIN_M: f64 = 1.0;
/// The flight crosses the edge this far from its crest (m).
const EDGE_CROSSING_M: f64 = 300.0;
/// The flight's low pass rises to [`EDGE_CROSSING_M`] over this distance before the crest (m).
const EDGE_APPROACH_M: f64 = 1_500.0;
/// Height of the low passes above the smoothed ground (m).
const LOW_PASS_HEIGHT_M: f64 = 50.0;
/// The orbit's distance from the centre (m) and its time (s).
const ORBIT_RADIUS_M: f64 = 40_000.0;
const ORBIT_S: f64 = 60.0;
/// Distance of the flight's landing point from S (m, [`landing_point`]).
pub const LANDING_DISTANCE_M: f64 = 2_000.0;
/// Height of the edge route above the crest (m) and its speed (m/s).
const EDGE_HEIGHT_M: f64 = 100.0;
const EDGE_SPEED_MS: f64 = 200.0;
/// Terrain-following legs blend into the exact height of an arc they join over this distance
/// (m).
const JOIN_RAMP_M: f64 = 400.0;
/// The descent route's speed law `min(321, 10 + k · h)` m/s.
const DESCENT_RATE: f64 = 0.028;
/// View pitches (rad, negative = down).
const LOW_PASS_PITCH: f64 = -8.0 * PI / 180.0;
const ORBIT_PITCH: f64 = -25.0 * PI / 180.0;
const EDGE_PITCH: f64 = -15.0 * PI / 180.0;
const STAND_PITCH: f64 = -8.0 * PI / 180.0;
const EDITS_PITCH: f64 = -20.0 * PI / 180.0;
const DESCENT_PITCH_HIGH: f64 = -60.0 * PI / 180.0;
const DESCENT_PITCH_LOW: f64 = -10.0 * PI / 180.0;
/// The descent's pitch reaches its high value at this height (m).
const DESCENT_PITCH_HEIGHT_M: f64 = 4_000.0;
/// No camera looks closer than this (rad) to straight up or down.
const MAX_PITCH: f64 = 80.0 * PI / 180.0;

/// The routes of the cube scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RouteName {
    /// Block → orbit → block in one flight (at most 400 s).
    Flight,
    /// 70 s low pass at 321 m/s and 50 m.
    Lowpass,
    /// From the orbit's height down to S (about 150 s).
    Descent,
    /// Along an edge and over a corner at 200 m/s (90 s).
    Edge,
    /// Standing at S while digs, a tower and a wall are built (30 s).
    Edits,
}

impl RouteName {
    /// Every route, in the order of the usage text.
    pub const ALL: [Self; 5] = [
        Self::Flight,
        Self::Lowpass,
        Self::Descent,
        Self::Edge,
        Self::Edits,
    ];

    /// The name on the command line.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Flight => "flight",
            Self::Lowpass => "lowpass",
            Self::Descent => "descent",
            Self::Edge => "edge",
            Self::Edits => "edits",
        }
    }

    /// The route called `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|route| route.id() == id)
    }

    /// One line about the route.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Flight => {
                "standing at S, low pass along +u, over the +Z/+X edge, climb to the 40 km \
                 orbit, 60 s on it, descent 2 km from S"
            }
            Self::Lowpass => "10 s to 321 m/s, 60 s at 321 m/s 50 m above the ground along +u",
            Self::Descent => "from 40 km over the +Z face centre down to S",
            Self::Edge => "200 m/s, 100 m above the +Z/+X edge, then over the +X/+Y/+Z corner",
            Self::Edits => "standing at S: digs, a tower and a wall",
        }
    }
}

impl fmt::Display for RouteName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// A place to stand: the column centre `(a, b)` (chart m) of `face` and the top of its ground
/// or water (m above the face's reference plane).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StandPoint {
    /// The face.
    pub face: Face,
    /// Chart coordinate along the face's `u` axis (m, body frame).
    pub a: f64,
    /// Chart coordinate along the face's `v` axis (m, body frame).
    pub b: f64,
    /// Top of the ground or water under the column (m above the reference plane).
    pub ground: f64,
}

/// What the routes need to know of the body: its generator, frame, gravity, the places to
/// stand and the state the edits build with.
#[derive(Clone, Debug)]
pub struct RouteTerrain {
    /// The generator (level-0 surface, landmarks).
    pub source: CubeSource,
    /// Half edge `R` (m).
    pub half_edge: f64,
    /// Grid offset `o` (voxels): lattice = body + o.
    pub grid_offset: i32,
    /// Sea level (m above the reference surface).
    pub sea_level: f64,
    /// The body's gravity.
    pub gravity: GravityField,
    /// S, clear of trees.
    pub start: StandPoint,
    /// The flight's landing point, 2 km from S along `+u` of S's face, clear of trees.
    pub landing: StandPoint,
    /// The `STRUCTURAL` state of the tower and the wall of the edits route (S's face's oak log).
    pub log: BlockStateId,
}

impl RouteTerrain {
    /// The body point `t` m above the reference plane of `face` at the chart coordinates
    /// `(a, b)`: `s · (R + t) · e_n + a · e_u + b · e_v`.
    #[must_use]
    pub fn chart_point(&self, face: Face, a: f64, b: f64, t: f64) -> DVec3 {
        let mut p = DVec3::ZERO;
        let s = if face.is_negative() { -1.0 } else { 1.0 };
        p[face.axis()] = s * (self.half_edge + t);
        p[face.u_axis()] = a;
        p[face.v_axis()] = b;
        p
    }

    /// The chart of `point` (body m) on its owner face: `(face, a, b, t)` with `t = ‖q‖∞ − R`.
    #[must_use]
    pub fn chart_of(&self, point: DVec3) -> (Face, f64, f64, f64) {
        let face = Face::from_dominant_axis(point);
        let s = if face.is_negative() { -1.0 } else { 1.0 };
        (
            face,
            point[face.u_axis()],
            point[face.v_axis()],
            s * point[face.axis()] - self.half_edge,
        )
    }

    /// The centre of the level-0 column of chart coordinate `x` (m): columns are the lattice's
    /// cells, `[k − o, k + 1 − o)` m.
    #[must_use]
    pub fn column_centre(&self, x: f64) -> f64 {
        let o = f64::from(self.grid_offset);
        (x + o).floor() + 0.5 - o
    }

    /// Top of the level-0 ground under the chart point `(a, b)` of `face` (m above its reference
    /// plane), or of the water where that lies higher: the top of the highest cell whose centre
    /// lies below `H'` (`ceil(H' − ½)`, the point rule), or below the sea level.
    #[must_use]
    pub fn ground_top(&self, face: Face, a: f64, b: f64) -> f64 {
        if let CubeSource::Land(land) = &self.source {
            return land.column_top(face, a, b);
        }
        let ground = (self.source.surface_height(face, a, b) - 0.5).ceil();
        det::max(ground, self.water_top())
    }

    /// [`Self::ground_top`] at the centre of the column that contains `(a, b)`: exactly the
    /// level-0 cells.
    #[must_use]
    pub fn column_ground(&self, face: Face, a: f64, b: f64) -> f64 {
        self.ground_top(face, self.column_centre(a), self.column_centre(b))
    }

    /// Top of the water (m above the reference plane): the top of the highest cell whose centre
    /// lies below the sea level.
    #[must_use]
    pub fn water_top(&self) -> f64 {
        (self.sea_level - 0.5).ceil()
    }

    /// Top of the level-0 ground alone (no water) of the column whose centre is the chart point
    /// `(a, b)` of `face` (m above its reference plane).
    #[must_use]
    pub fn ground_only(&self, face: Face, a: f64, b: f64) -> f64 {
        (self.source.surface_height(face, a, b) - 0.5).ceil()
    }

    /// Height of `point` (body m) above the level-0 ground (or water) of its owner face's column:
    /// `‖q‖∞ − R − column_ground`. Beyond an edge the column is the edge's (clamped charts), so
    /// this is the distance to the ground's 90° crest in the cube metric.
    #[must_use]
    pub fn height_above_ground(&self, point: DVec3) -> f64 {
        let (face, a, b, t) = self.chart_of(point);
        t - self.column_ground(face, a, b)
    }

    /// Altitude of `point` above the reference surface, `‖q‖∞ − R` (m).
    #[must_use]
    pub fn altitude(&self, point: DVec3) -> f64 {
        self.chart_of(point).3
    }

    /// The landmark requirement at `(a, b)` of `face`: the highest top (m above the reference
    /// plane) plus [`LANDMARK_CLEARANCE_M`] of the landmarks on `face` whose footprint, widened
    /// by [`LANDMARK_MARGIN_M`], contains the point; `None` where none does.
    #[must_use]
    pub fn landmark_floor(&self, face: Face, a: f64, b: f64) -> Option<f64> {
        let o = f64::from(self.grid_offset);
        let s = if face.is_negative() { -1.0 } else { 1.0 };
        let mut floor: Option<f64> = None;
        for landmark in self.source.landmarks() {
            if landmark.face != face {
                continue;
            }
            let bounds = landmark.bounds;
            let (u, v, n) = (face.u_axis(), face.v_axis(), face.axis());
            let inside = |x: f64, lo: i32, hi: i32| {
                x + o >= f64::from(lo) - LANDMARK_MARGIN_M
                    && x + o <= f64::from(hi) + LANDMARK_MARGIN_M
            };
            if !(inside(a, bounds.min[u], bounds.max[u]) && inside(b, bounds.min[v], bounds.max[v]))
            {
                continue;
            }
            // The outer side of the box along the face normal, as a height above the plane.
            let top = if face.is_negative() {
                s * (f64::from(bounds.min[n]) - o) - self.half_edge
            } else {
                f64::from(bounds.max[n]) - o - self.half_edge
            };
            let need = top + LANDMARK_CLEARANCE_M;
            floor = Some(floor.map_or(need, |f| det::max(f, need)));
        }
        floor
    }

    /// The eye of a standing camera at `stand` ([`EYE_HEIGHT_M`] above its ground).
    #[must_use]
    pub fn eye(&self, stand: &StandPoint) -> DVec3 {
        self.chart_point(stand.face, stand.a, stand.b, stand.ground + EYE_HEIGHT_M)
    }

    /// Unit `−gravity` at `point`.
    #[must_use]
    pub fn up(&self, point: DVec3) -> DVec3 {
        gravity_up(&self.gravity, point)
    }
}

/// A named part of a route with its time range (s), for per-segment summaries.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteSegment {
    /// Short name (`"low pass"`, `"orbit"`, …).
    pub name: &'static str,
    /// Start time (s).
    pub start: f64,
    /// End time (s).
    pub end: f64,
}

/// Cell edits a route makes at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptedEdit {
    /// Route time of the edit (s).
    pub time_ms: u32,
    /// What it is (`"dig 3"`, `"tower and wall"`).
    pub label: String,
    /// The edits, lattice cells of the body's grid.
    pub edits: Vec<CellEdit>,
}

impl ScriptedEdit {
    /// Route time of the edit (s).
    #[must_use]
    pub fn time(&self) -> f64 {
        f64::from(self.time_ms) / 1000.0
    }
}

/// A route: keyframes of the camera every [`KEY_STEP_S`] seconds, its segments and its
/// scripted edits. Pure data: built once from the terrain, then a function of time.
#[derive(Clone, Debug)]
pub struct Route {
    name: RouteName,
    positions: Vec<DVec3>,
    forwards: Vec<DVec3>,
    duration: f64,
    gravity: GravityField,
    segments: Vec<RouteSegment>,
    edits: Vec<ScriptedEdit>,
    /// Highest speed of the timing plan below and above [`LOW_ALTITUDE_M`] (m/s).
    planned_max: (f64, f64),
}

impl Route {
    /// Builds the route `name` over `terrain`.
    #[must_use]
    pub fn build(name: RouteName, terrain: &RouteTerrain) -> Self {
        let mut builder = Builder::new(terrain);
        match name {
            RouteName::Flight => builder.flight(),
            RouteName::Lowpass => builder.lowpass(),
            RouteName::Descent => builder.descent(),
            RouteName::Edge => builder.edge(),
            RouteName::Edits => builder.edits_route(),
        }
        builder.finish(name)
    }

    /// The route's name.
    #[must_use]
    pub fn name(&self) -> RouteName {
        self.name
    }

    /// Length of the route (s).
    #[must_use]
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Frames of the route at [`ROUTE_HZ`]: `t = n / 60` s for `n` in `0..frames()`.
    #[must_use]
    pub fn frames(&self) -> u32 {
        (self.duration * ROUTE_HZ).floor() as u32 + 1
    }

    /// The camera at route time `t` (s, clamped to the route): Catmull-Rom splines through the
    /// keyframes for the position (body m) and the view direction; up is `−gravity` at the eye,
    /// the velocity the spline's derivative (m/s).
    #[must_use]
    pub fn camera(&self, t: f64) -> CubeCamera {
        let (position, velocity) = catmull_rom(&self.positions, t);
        let (forward, _) = catmull_rom(&self.forwards, t);
        let up = gravity_up(&self.gravity, position);
        CubeCamera::look(
            position,
            limit_pitch(forward, up),
            up,
            velocity,
            ROUTE_FOV_Y,
        )
    }

    /// The named parts of the route in time order.
    #[must_use]
    pub fn segments(&self) -> &[RouteSegment] {
        &self.segments
    }

    /// The segment that contains route time `t`.
    #[must_use]
    pub fn segment_at(&self, t: f64) -> Option<&RouteSegment> {
        self.segments
            .iter()
            .find(|segment| t >= segment.start && t <= segment.end)
    }

    /// Every scripted edit, in time order.
    #[must_use]
    pub fn edits(&self) -> &[ScriptedEdit] {
        &self.edits
    }

    /// The scripted edits whose time lies in `(after, until]` (s), in time order: what a frame
    /// that advances the route from `after` to `until` applies.
    pub fn edits_between(&self, after: f64, until: f64) -> impl Iterator<Item = &ScriptedEdit> {
        self.edits
            .iter()
            .filter(move |edit| edit.time() > after && edit.time() <= until)
    }

    /// The highest speeds of the timing plan (m/s) below and above [`LOW_ALTITUDE_M`].
    #[must_use]
    pub fn planned_max_speed(&self) -> (f64, f64) {
        self.planned_max
    }
}

/// `smoothstep(edge0, edge1, x)`.
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = det::clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The tangent (per keyframe step) of the Catmull-Rom spline through `keys` at keyframe `j`:
/// the central difference, one-sided at the ends, and zero where the camera stands (a
/// neighbouring keyframe is the same point), so that a stop neither overshoots nor creeps.
fn tangent(keys: &[DVec3], j: usize) -> DVec3 {
    let last = keys.len() - 1;
    let before = keys[j.saturating_sub(1)];
    let after = keys[(j + 1).min(last)];
    if (j > 0 && before == keys[j]) || (j < last && after == keys[j]) {
        DVec3::ZERO
    } else if j == 0 || j == last {
        after - before
    } else {
        (after - before) * 0.5
    }
}

/// The uniform Catmull-Rom spline through `keys` (one per [`KEY_STEP_S`]) at time `t`:
/// position and derivative per second (tangents of [`tangent`]).
fn catmull_rom(keys: &[DVec3], t: f64) -> (DVec3, DVec3) {
    match keys.len() {
        0 => return (DVec3::ZERO, DVec3::ZERO),
        1 => return (keys[0], DVec3::ZERO),
        _ => {}
    }
    let last = keys.len() - 1;
    let s = det::clamp(t / KEY_STEP_S, 0.0, last as f64);
    let i = (s.floor() as usize).min(last - 1);
    let u = s - i as f64;
    let (p1, p2) = (keys[i], keys[i + 1]);
    let m1 = tangent(keys, i);
    let m2 = tangent(keys, i + 1);
    let (u2, u3) = (u * u, u * u * u);
    let position = p1 * (2.0 * u3 - 3.0 * u2 + 1.0)
        + m1 * (u3 - 2.0 * u2 + u)
        + p2 * (-2.0 * u3 + 3.0 * u2)
        + m2 * (u3 - u2);
    let derivative = p1 * (6.0 * u2 - 6.0 * u)
        + m1 * (3.0 * u2 - 4.0 * u + 1.0)
        + p2 * (-6.0 * u2 + 6.0 * u)
        + m2 * (3.0 * u2 - 2.0 * u);
    (position, derivative / KEY_STEP_S)
}

/// `forward` normalised and kept at most [`MAX_PITCH`] from the horizon of `up`.
fn limit_pitch(forward: DVec3, up: DVec3) -> DVec3 {
    let forward = forward.try_normalize().unwrap_or(DVec3::X);
    let vertical = forward.dot(up);
    let horizontal = forward - up * vertical;
    let Some(heading) = horizontal.try_normalize() else {
        return any_horizontal(up);
    };
    let pitch = det::asin(det::clamp(vertical, -1.0, 1.0));
    let pitch = det::clamp(pitch, -MAX_PITCH, MAX_PITCH);
    let (sin, cos) = det::sin_cos(pitch);
    heading * cos + up * sin
}

/// A horizontal unit vector for `up` (a camera that has nothing else to look at).
fn any_horizontal(up: DVec3) -> DVec3 {
    let seed = if up.x.abs() < 0.9 { DVec3::X } else { DVec3::Z };
    (seed - up * seed.dot(up)).normalize()
}

/// The view `pitch` (rad) above the horizon of `up` towards the horizontal part of `heading`.
fn pitched(heading: DVec3, up: DVec3, pitch: f64) -> DVec3 {
    let horizontal = (heading - up * heading.dot(up))
        .try_normalize()
        .unwrap_or_else(|| any_horizontal(up));
    let (sin, cos) = det::sin_cos(pitch);
    horizontal * cos + up * sin
}

/// How a leg turns its camera.
#[derive(Clone, Copy, Debug)]
enum Look {
    /// Towards the horizontal direction of motion (`heading` while standing), `pitch` above the
    /// horizon.
    Motion { heading: DVec3, pitch: f64 },
    /// Towards `heading`, `pitch` above the horizon.
    Heading { heading: DVec3, pitch: f64 },
    /// Towards `heading`, at a pitch from `low` at the ground to `high` at `height` m above it.
    ByHeight {
        heading: DVec3,
        low: f64,
        high: f64,
        height: f64,
    },
    /// From the direction `from` to `to` over the leg (smoothstep in time).
    Turn { from: DVec3, to: DVec3 },
}

/// One sample of a moving leg: position (body m), speed limit (m/s) and acceleration limit
/// (m/s²).
#[derive(Clone, Copy, Debug)]
struct Sample {
    p: DVec3,
    limit: f64,
    accel: f64,
}

/// A leg of a route.
#[derive(Clone, Debug)]
enum Leg {
    /// Standing at a point.
    Hold {
        name: &'static str,
        at: DVec3,
        duration: f64,
        look: Look,
    },
    /// Moving through samples (the first one continues the previous leg).
    Move {
        name: &'static str,
        samples: Vec<Sample>,
        look: Look,
    },
}

/// A timed point of the route.
#[derive(Clone, Copy, Debug)]
struct Timed {
    t: f64,
    p: DVec3,
    leg: usize,
}

/// Builds the legs of one route, then times and samples them.
struct Builder<'a> {
    terrain: &'a RouteTerrain,
    legs: Vec<Leg>,
    /// Speed at the start of the first leg (m/s).
    start_speed: f64,
    /// Speed at the end of the last leg (m/s); free when `None`.
    end_speed: Option<f64>,
    /// The route ends here (s), even if its path goes on.
    max_duration: Option<f64>,
    edits: Vec<ScriptedEdit>,
}

impl<'a> Builder<'a> {
    fn new(terrain: &'a RouteTerrain) -> Self {
        Self {
            terrain,
            legs: Vec::new(),
            start_speed: 0.0,
            end_speed: None,
            max_duration: None,
            edits: Vec::new(),
        }
    }

    /// The speed limit of a path point: [`LOW_SPEED_MS`] below [`LOW_ALTITUDE_M`] (and a path
    /// step's worth of climb above it, so that no point between two samples below the line is
    /// faster), else `high` (at most [`HIGH_SPEED_MS`]).
    fn altitude_limit(&self, p: DVec3, high: f64) -> f64 {
        if self.terrain.altitude(p) < LOW_ALTITUDE_M + LIMIT_MARGIN_M {
            LOW_SPEED_MS
        } else {
            det::min(high, HIGH_SPEED_MS)
        }
    }

    fn hold(&mut self, name: &'static str, at: DVec3, duration: f64, look: Look) {
        self.legs.push(Leg::Hold {
            name,
            at,
            duration,
            look,
        });
    }

    fn moving(
        &mut self,
        name: &'static str,
        points: Vec<DVec3>,
        speed: f64,
        accel: f64,
        look: Look,
    ) {
        let samples = points
            .into_iter()
            .map(|p| Sample {
                p,
                limit: det::min(speed, self.altitude_limit(p, speed)),
                accel,
            })
            .collect();
        self.legs.push(Leg::Move {
            name,
            samples,
            look,
        });
    }

    /// The smoothed target heights of a terrain-following line of `length` m (see the module
    /// documentation), one per [`PROFILE_STEP_M`]: `ground(d)` is the ground (m) at distance
    /// `d` along the line (it is asked for beyond both ends), `landmark(d)` the landmark
    /// requirement there, `height(d)` the wanted height above the smoothed ground and
    /// `nominal(d)` the nominal speed (m/s) that turns the smoothing time into a distance.
    ///
    /// The raw target is the highest ground within two smoothing radii (an upper envelope, so
    /// that the smoothed height never cuts into a slope) plus the height and a margin for the
    /// spline, or the landmark plateau where that is higher; it is smoothed twice. With
    /// `hard_floor`, the result never comes closer than its height (up to [`EYE_HEIGHT_M`]) to
    /// the highest ground within a path step and a column; over landmarks it never drops below
    /// their requirement.
    fn profile(
        length: f64,
        ground: &dyn Fn(f64) -> f64,
        landmark: &dyn Fn(f64) -> Option<f64>,
        height: &dyn Fn(f64) -> f64,
        nominal: &dyn Fn(f64) -> f64,
        hard_floor: bool,
    ) -> Vec<f64> {
        let step = PROFILE_STEP_M;
        let count = (length / step).ceil() as i64;
        let reach_of = |d: f64| 0.5 * SMOOTHING_S * det::max(nominal(d), 0.0);
        let mut reach_max = 0.0_f64;
        for i in 0..=count {
            reach_max = det::max(reach_max, reach_of(i as f64 * step));
        }
        // The target is smoothed twice (two box filters of 2 s, a triangle of 4 s, so that the
        // ramps onto a landmark's plateau are C¹ and the spline follows them); the plateau
        // reaches two smoothing radii (and a sample) beyond the landmark, so that the smoothed
        // height over it is the plateau itself.
        let pad = ((4.0 * reach_max + PROFILE_PAD_M) / step).ceil() as i64 + 4;
        let first = -pad;
        let total = (count + 2 * pad + 1) as usize;
        let at = |j: i64| (j - first) as usize;
        let grounds: Vec<f64> = (0..total)
            .map(|k| ground((k as i64 + first) as f64 * step))
            .collect();
        // Only the landmarks the line passes over count, not those beyond its ends.
        let marks: Vec<f64> = (0..total)
            .map(|k| {
                let d = (k as i64 + first) as f64 * step;
                if (0.0..=length).contains(&d) {
                    landmark(d).unwrap_or(f64::NEG_INFINITY)
                } else {
                    f64::NEG_INFINITY
                }
            })
            .collect();
        let last = total as i64 - 1;
        let window = |d: f64, radius: f64| {
            let j = (d / step).round() as i64;
            let r = (radius / step).round() as i64;
            (
                (j - r - first).clamp(0, last) as usize,
                (j + r - first).clamp(0, last) as usize,
            )
        };
        let prefix = |values: &[f64]| {
            let mut sums = Vec::with_capacity(values.len() + 1);
            let mut sum = 0.0;
            sums.push(0.0);
            for &value in values {
                sum += value;
                sums.push(sum);
            }
            sums
        };
        let mean = |sums: &[f64], (lo, hi): (usize, usize)| {
            (sums[hi + 1] - sums[lo]) / (hi + 1 - lo) as f64
        };
        let max_of = |values: &[f64], (lo, hi): (usize, usize)| {
            values[lo..=hi]
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, det::max)
        };
        // Raw targets on the padded range: the upper envelope of the ground plus the height and
        // the spline's margin, or the landmark plateau where that is higher.
        let raw: Vec<f64> = (0..total)
            .map(|k| {
                let d = (k as i64 + first) as f64 * step;
                let clamped = det::clamp(d, 0.0, length);
                let reach = reach_of(clamped);
                // The envelope covers the columns between two path samples too.
                let envelope = max_of(&grounds, window(d, 2.0 * reach + PATH_STEP_M + 1.0));
                // What the spline between keyframes may cut off a bend grows with their spacing.
                let speed = det::max(nominal(clamped), 0.0);
                let spline_margin = det::min(SPLINE_MARGIN_SHARE * KEY_STEP_S * speed, 2.0);
                let plateau = max_of(&marks, window(d, 2.0 * reach_max + step));
                det::max(envelope + height(clamped) + spline_margin, plateau)
            })
            .collect();
        let raw_sums = prefix(&raw);
        let once: Vec<f64> = (0..total)
            .map(|k| {
                let d = (k as i64 + first) as f64 * step;
                mean(&raw_sums, window(d, reach_of(det::clamp(d, 0.0, length))))
            })
            .collect();
        let once_sums = prefix(&once);
        (0..=count)
            .map(|i| {
                let d = i as f64 * step;
                let smooth = mean(&once_sums, window(d, reach_of(d)));
                let bound = if hard_floor {
                    max_of(&grounds, window(d, PATH_STEP_M + 1.0))
                        + det::min(height(d), EYE_HEIGHT_M)
                } else {
                    f64::NEG_INFINITY
                };
                det::max(det::max(smooth, bound), marks[at(i)])
            })
            .collect()
    }

    /// A terrain-following line on `face` from the chart point `from` along the unit chart
    /// direction `dir` for `length` m: the points (every [`PATH_STEP_M`]) and their distances.
    /// `height` and `nominal` as in [`Self::profile`]; `end`, when given, lifts the line to the
    /// height `end.0` (m above the reference plane) over its last `end.1` m, level at the end.
    #[allow(clippy::too_many_arguments)]
    fn follow(
        &self,
        face: Face,
        from: (f64, f64),
        dir: (f64, f64),
        length: f64,
        height: &dyn Fn(f64) -> f64,
        nominal: &dyn Fn(f64) -> f64,
        end: Option<(f64, f64)>,
    ) -> Vec<(f64, DVec3)> {
        let terrain = self.terrain;
        let chart = |d: f64| (from.0 + d * dir.0, from.1 + d * dir.1);
        let ground = |d: f64| {
            let (a, b) = chart(d);
            terrain.ground_top(face, a, b)
        };
        // A metre more than the clearance, which the spline between keyframes may cut at the
        // ends of a plateau.
        let landmark = |d: f64| {
            let (a, b) = chart(d);
            terrain
                .landmark_floor(face, a, b)
                .map(|floor| floor + LANDMARK_SPLINE_MARGIN_M)
        };
        let targets = Self::profile(length, &ground, &landmark, height, nominal, true);
        let every = (PATH_STEP_M / PROFILE_STEP_M).round().max(1.0) as usize;
        let last = targets.len() - 1;
        (0..=last)
            .filter(|&i| i % every == 0 || i == last)
            .map(|i| {
                let d = det::min(i as f64 * PROFILE_STEP_M, length);
                let mut t = targets[i];
                if let Some((top, ramp)) = end {
                    t += (top - t) * smoothstep(length - ramp, length, d);
                }
                let (a, b) = chart(d);
                (d, terrain.chart_point(face, a, b, t))
            })
            .collect()
    }

    /// The points of an arc around `centre` from `centre + r · (cos φ0 · x + sin φ0 · y)` to
    /// angle `φ1` (rad) in the plane of the unit vectors `x` and `y`.
    fn arc(centre: DVec3, x: DVec3, y: DVec3, r: f64, from: f64, to: f64) -> Vec<DVec3> {
        let length = r * (to - from).abs();
        let steps = (length / PATH_STEP_M).ceil().max(1.0) as usize;
        (0..=steps)
            .map(|k| {
                let phi = from + (to - from) * k as f64 / steps as f64;
                let (sin, cos) = det::sin_cos(phi);
                centre + (x * cos + y * sin) * r
            })
            .collect()
    }

    /// The points of the cubic Bézier curve `b0 b1 b2 b3`, every [`PATH_STEP_M`] or so.
    fn bezier(b0: DVec3, b1: DVec3, b2: DVec3, b3: DVec3) -> Vec<DVec3> {
        let rough = b0.distance(b1) + b1.distance(b2) + b2.distance(b3);
        let steps = (rough / PATH_STEP_M).ceil().max(1.0) as usize;
        (0..=steps)
            .map(|k| {
                let s = k as f64 / steps as f64;
                let r = 1.0 - s;
                b0 * (r * r * r)
                    + b1 * (3.0 * r * r * s)
                    + b2 * (3.0 * r * s * s)
                    + b3 * (s * s * s)
            })
            .collect()
    }

    /// The straight points from `a` to `b`.
    fn line(a: DVec3, b: DVec3) -> Vec<DVec3> {
        let steps = (a.distance(b) / PATH_STEP_M).ceil().max(1.0) as usize;
        (0..=steps)
            .map(|k| a.lerp(b, k as f64 / steps as f64))
            .collect()
    }

    /// The unit chart vector `+u` of a face, as a body direction.
    fn u_dir(face: Face) -> DVec3 {
        face.u_dir().as_dvec3()
    }

    /// `flight` (STREAMING.md §8.3).
    fn flight(&mut self) {
        let terrain = self.terrain;
        let s = terrain.start;
        let r = terrain.half_edge;
        let face = s.face;
        let eye = terrain.eye(&s);
        let along = Self::u_dir(face);
        self.hold(
            "stand",
            eye,
            10.0,
            Look::Heading {
                heading: along,
                pitch: STAND_PITCH,
            },
        );
        // Accelerating over 20 s to 321 m/s along +u, rising to 50 m, then the low pass, then up
        // to 300 m above the crest of the edge ahead.
        let accel = LOW_SPEED_MS / 20.0;
        let crest = terrain.ground_top(face, r, s.b);
        let length = r + crest - s.a;
        let nominal = move |d: f64| det::min(LOW_SPEED_MS, (2.0 * accel * d).sqrt());
        let rise = LOW_PASS_HEIGHT_M - EYE_HEIGHT_M;
        let height = move |d: f64| EYE_HEIGHT_M + rise * smoothstep(0.0, 300.0, d);
        let line = self.follow(
            face,
            (s.a, s.b),
            (1.0, 0.0),
            length,
            &height,
            &nominal,
            Some((crest + EDGE_CROSSING_M, EDGE_APPROACH_M)),
        );
        let accelerated = 0.5 * accel * 20.0 * 20.0;
        let approach = length - EDGE_APPROACH_M;
        let look = Look::Motion {
            heading: along,
            pitch: LOW_PASS_PITCH,
        };
        let part = |lo: f64, hi: f64| -> Vec<DVec3> {
            line.iter()
                .filter(|(d, _)| *d >= lo && *d <= hi)
                .map(|(_, p)| *p)
                .collect()
        };
        self.moving(
            "accelerate",
            part(0.0, accelerated),
            LOW_SPEED_MS,
            accel,
            look,
        );
        self.moving(
            "low pass",
            part(accelerated, approach),
            LOW_SPEED_MS,
            accel,
            look,
        );
        self.moving(
            "edge approach",
            part(approach, length),
            LOW_SPEED_MS,
            accel,
            look,
        );
        // Over the edge: a quarter circle 300 m around the crest, from above the +Z face to
        // beside the +X face, in the plane of S.
        let n = face.normal().as_dvec3();
        let corner = terrain.chart_point(face, r + crest, s.b, crest);
        let arc = Self::arc(corner, along, n, EDGE_CROSSING_M, FRAC_PI_2, 0.0);
        let edge_end = *arc.last().expect("an arc has points");
        self.moving("edge", arc, LOW_SPEED_MS, MANOEUVRE_ACCEL, look);
        // The climbing turn: from heading −n beside the +X face, turning outwards and round
        // until it meets the orbit tangentially (STREAMING.md §8.3 "climb to r = 40 km").
        let y = n.cross(along);
        let plane_offset = edge_end.dot(y);
        let orbit_r = (ORBIT_RADIUS_M * ORBIT_RADIUS_M - plane_offset * plane_offset).sqrt();
        let (x0, z0) = (edge_end.dot(along), edge_end.dot(n));
        let reach = x0 + orbit_r;
        let d = (z0 * z0 + reach * reach) / (2.0 * reach);
        let turn_r = orbit_r - d;
        let join = det::atan2(z0, x0 + turn_r);
        let centre = edge_end + along * turn_r;
        let turn: Vec<DVec3> = Self::arc(centre, -along, -n, turn_r, 0.0, join + PI);
        let join_point = *turn.last().expect("an arc has points");
        let join_up = terrain.up(join_point);
        let (sin_j, cos_j) = det::sin_cos(join);
        let tangent = -along * sin_j + n * cos_j;
        let edge_up = terrain.up(edge_end);
        let edge_forward = pitched(-n, edge_up, LOW_PASS_PITCH);
        let orbit_forward = pitched(tangent, join_up, ORBIT_PITCH);
        self.moving(
            "climb",
            turn,
            HIGH_CRUISE_MS,
            MANOEUVRE_ACCEL,
            Look::Turn {
                from: edge_forward,
                to: orbit_forward,
            },
        );
        // 60 s on the orbit at 321 m/s.
        let orbit_centre = y * plane_offset;
        let sweep = ORBIT_S * LOW_SPEED_MS / orbit_r;
        let orbit = Self::arc(orbit_centre, along, n, orbit_r, join, join + sweep);
        let orbit_end = *orbit.last().expect("an arc has points");
        let orbit_samples: Vec<Sample> = orbit
            .into_iter()
            .map(|p| Sample {
                p,
                limit: LOW_SPEED_MS,
                accel: MANOEUVRE_ACCEL,
            })
            .collect();
        self.legs.push(Leg::Move {
            name: "orbit",
            samples: orbit_samples,
            look: Look::Motion {
                heading: tangent,
                pitch: ORBIT_PITCH,
            },
        });
        // Down to 2 km above the landing point, then straight down onto it.
        let landing = terrain.landing;
        let landing_eye = terrain.eye(&landing);
        let above = terrain.chart_point(
            landing.face,
            landing.a,
            landing.b,
            landing.ground + LOW_ALTITUDE_M,
        );
        let (sin_e, cos_e) = det::sin_cos(join + sweep);
        let exit = -along * sin_e + n * cos_e;
        let reach = orbit_end.distance(above) / 3.0;
        let landing_n = landing.face.normal().as_dvec3();
        let glide = Self::bezier(
            orbit_end,
            orbit_end + exit * reach,
            above + landing_n * reach,
            above,
        );
        let exit_forward = pitched(exit, terrain.up(orbit_end), ORBIT_PITCH);
        let approach_look = Look::ByHeight {
            heading: Self::u_dir(landing.face),
            low: DESCENT_PITCH_LOW,
            high: DESCENT_PITCH_HIGH,
            height: LOW_ALTITUDE_M,
        };
        let above_forward = pitched(
            Self::u_dir(landing.face),
            terrain.up(above),
            DESCENT_PITCH_HIGH,
        );
        self.moving(
            "descent",
            glide,
            HIGH_CRUISE_MS,
            MANOEUVRE_ACCEL,
            Look::Turn {
                from: exit_forward,
                to: above_forward,
            },
        );
        // Below 2 km at min(321, 10 · (1 + h/10)) m/s, braking to a stop at the eye.
        let drop: Vec<Sample> = Self::line(above, landing_eye)
            .into_iter()
            .map(|p| {
                let h = terrain.height_above_ground(p).max(0.0);
                let law = det::min(LOW_SPEED_MS, 10.0 * (1.0 + h / 10.0));
                Sample {
                    p,
                    limit: law,
                    // Enough to follow the law (it slows by its own speed per second), gentle
                    // at the ground.
                    accel: det::clamp(law + 10.0, 16.0, 400.0),
                }
            })
            .collect();
        self.legs.push(Leg::Move {
            name: "landing",
            samples: drop,
            look: approach_look,
        });
        self.hold(
            "stand",
            landing_eye,
            10.0,
            Look::Heading {
                heading: Self::u_dir(landing.face),
                pitch: DESCENT_PITCH_LOW,
            },
        );
    }

    /// `lowpass` (STREAMING.md §8.3).
    fn lowpass(&mut self) {
        let terrain = self.terrain;
        let s = terrain.start;
        let accel = LOW_SPEED_MS / 10.0;
        // 10 s of acceleration and 60 s of cruise; the path reaches a little further, the
        // route ends at 70 s.
        let length = 0.5 * accel * 100.0 + 60.0 * LOW_SPEED_MS;
        let nominal = move |d: f64| det::min(LOW_SPEED_MS, (2.0 * accel * d).sqrt());
        let height = |_: f64| LOW_PASS_HEIGHT_M;
        let line = self.follow(
            s.face,
            (s.a, s.b),
            (1.0, 0.0),
            length + 2_000.0,
            &height,
            &nominal,
            None,
        );
        let points: Vec<DVec3> = line.into_iter().map(|(_, p)| p).collect();
        self.moving(
            "low pass",
            points,
            LOW_SPEED_MS,
            accel,
            Look::Motion {
                heading: Self::u_dir(s.face),
                pitch: LOW_PASS_PITCH,
            },
        );
        self.max_duration = Some(70.0);
    }

    /// `descent` (STREAMING.md §8.3).
    fn descent(&mut self) {
        let terrain = self.terrain;
        let s = terrain.start;
        let top = terrain.chart_point(s.face, 0.0, 0.0, ORBIT_RADIUS_M - terrain.half_edge);
        let eye = terrain.eye(&s);
        let samples: Vec<Sample> = Self::line(top, eye)
            .into_iter()
            .map(|p| {
                let h = terrain.height_above_ground(p).max(0.0);
                Sample {
                    p,
                    limit: det::min(LOW_SPEED_MS, 10.0 + DESCENT_RATE * h),
                    accel: 16.0,
                }
            })
            .collect();
        self.legs.push(Leg::Move {
            name: "descent",
            samples,
            look: Look::ByHeight {
                heading: Self::u_dir(s.face),
                low: DESCENT_PITCH_LOW,
                high: DESCENT_PITCH_HIGH,
                height: DESCENT_PITCH_HEIGHT_M,
            },
        });
        // It ends standing at S.
        self.end_speed = Some(0.0);
    }

    /// `edge` (STREAMING.md §8.3): along the edge of S's face towards its `+u` neighbour, in
    /// that face's `+v` direction, then over the corner and down the third face's diagonal.
    fn edge(&mut self) {
        let terrain = self.terrain;
        let r = terrain.half_edge;
        let face = terrain.start.face;
        let along = Self::u_dir(face);
        let n = face.normal().as_dvec3();
        let y = n.cross(along);
        // The third face of the corner: +Y for the +Z/+X edge.
        let third = Face::from_normal(y.as_ivec3()).unwrap_or(Face::PosY);
        // Crest heights: along the edge (the chart of `face` at a = R), and at the corner.
        let crest_at = |b: f64| terrain.ground_top(face, r, b);
        let corner_crest = terrain.ground_top(face, r, r);
        let diagonal = (along + n).normalize();
        let edge_length = EDGE_SPEED_MS * 60.0;
        let start_b = r + corner_crest - edge_length;
        let nominal = |_: f64| EDGE_SPEED_MS;
        let zero = |_: f64| 0.0;
        let no_landmark = |_: f64| None;
        // No hard floor: the route keeps 100 m along the diagonal from the smoothed crest.
        let crests = Self::profile(
            edge_length,
            &|d| crest_at(start_b + d),
            &no_landmark,
            &zero,
            &nominal,
            false,
        );
        let every = (PATH_STEP_M / PROFILE_STEP_M).round().max(1.0) as usize;
        let last = crests.len() - 1;
        // The crest's 90° corner (smoothed along the edge, ending exactly at the corner's crest,
        // where the arc starts) plus 100 m along the diagonal, which is where −gravity points
        // above an edge.
        let edge_points: Vec<DVec3> = (0..=last)
            .filter(|&i| i % every == 0 || i == last)
            .map(|i| {
                let d = det::min(i as f64 * PROFILE_STEP_M, edge_length);
                let blend = smoothstep(edge_length - JOIN_RAMP_M, edge_length, d);
                let crest = crests[i] + (corner_crest - crests[i]) * blend;
                (along + n) * (r + crest) + y * (start_b + d) + diagonal * EDGE_HEIGHT_M
            })
            .collect();
        self.start_speed = EDGE_SPEED_MS;
        let look = Look::Motion {
            heading: y,
            pitch: EDGE_PITCH,
        };
        self.moving("edge", edge_points, EDGE_SPEED_MS, MANOEUVRE_ACCEL, look);
        // Over the corner: a quarter circle 100 m around the crest corner in the diagonal plane.
        let corner = (along + n + y) * (r + corner_crest);
        let arc = Self::arc(corner, diagonal, y, EDGE_HEIGHT_M, 0.0, FRAC_PI_2);
        let arc_length = EDGE_HEIGHT_M * FRAC_PI_2;
        self.moving("corner", arc, EDGE_SPEED_MS, MANOEUVRE_ACCEL, look);
        // Down the third face's diagonal, 100 m above its ground, until 90 s (the path reaches
        // a little further, the route ends at 90 s).
        let rest = EDGE_SPEED_MS * 90.0 - edge_length - arc_length;
        let start = r + corner_crest;
        // The diagonal of the third face towards its centre: both chart coordinates fall.
        let dir_chart = (
            -std::f64::consts::FRAC_1_SQRT_2,
            -std::f64::consts::FRAC_1_SQRT_2,
        );
        let height = |_: f64| EDGE_HEIGHT_M;
        let down = self.follow(
            third,
            (start, start),
            dir_chart,
            rest + 1_000.0,
            &height,
            &nominal,
            None,
        );
        // Starting exactly where the arc ends.
        let first = corner_crest + EDGE_HEIGHT_M;
        let points: Vec<DVec3> = down
            .into_iter()
            .map(|(d, p)| {
                let (_, a, b, t) = terrain.chart_of(p);
                let t = first + (t - first) * smoothstep(0.0, JOIN_RAMP_M, d);
                terrain.chart_point(third, a, b, t)
            })
            .collect();
        self.moving("third face", points, EDGE_SPEED_MS, MANOEUVRE_ACCEL, look);
        self.max_duration = Some(90.0);
    }

    /// `edits` (STREAMING.md §8.3).
    fn edits_route(&mut self) {
        let terrain = self.terrain;
        let s = terrain.start;
        // Towards the tower and the wall.
        let ahead = s.face.v_dir().as_dvec3();
        self.hold(
            "stand",
            terrain.eye(&s),
            30.0,
            Look::Heading {
                heading: ahead,
                pitch: EDITS_PITCH,
            },
        );
        self.edits = scripted_edits(terrain);
    }

    /// Times the legs, samples the keyframes and names the segments.
    ///
    /// The camera moves along the Catmull-Rom spline through the keyframes, whose derivative
    /// overshoots the planned speed a little where the speed or the direction changes (about
    /// 0.1 % on the flight). So the plan is checked on the spline: while the spline is faster
    /// than [`LOW_SPEED_MS`] below [`LOW_ALTITUDE_M`], the low limit of the plan is lowered by
    /// one and a half times the excess and the legs are timed again (at most [`SPEED_PLANS`]
    /// plans; the route test checks the result).
    fn finish(self, name: RouteName) -> Route {
        let terrain = self.terrain;
        let mut low_cap = LOW_SPEED_MS;
        let mut plans = 0;
        let (leg_times, planned_max, duration, positions, legs) = loop {
            let (timed, leg_times, planned_max) = plan(
                &self.legs,
                self.start_speed,
                self.end_speed,
                terrain,
                low_cap,
            );
            let mut duration = timed.last().map_or(0.0, |point| point.t);
            if let Some(max) = self.max_duration {
                duration = det::min(duration, max);
            }
            let (positions, legs) = keyframes(&timed, duration);
            let fastest = fastest_low(&positions, duration, terrain);
            plans += 1;
            if fastest <= LOW_SPEED_MS || plans == SPEED_PLANS {
                break (leg_times, planned_max, duration, positions, legs);
            }
            low_cap -= 1.5 * (fastest - LOW_SPEED_MS);
        };
        let mut forwards = Vec::with_capacity(positions.len());
        for (k, &p) in positions.iter().enumerate() {
            let before = positions[k.saturating_sub(1)];
            let after = positions[(k + 1).min(positions.len() - 1)];
            let velocity = after - before;
            let up = terrain.up(p);
            let leg = legs[k];
            let (start, end) = leg_times[leg];
            let progress = if end > start {
                det::clamp((k as f64 * KEY_STEP_S - start) / (end - start), 0.0, 1.0)
            } else {
                1.0
            };
            let look = match &self.legs[leg] {
                Leg::Hold { look, .. } | Leg::Move { look, .. } => *look,
            };
            let forward = match look {
                Look::Motion { heading, pitch } => {
                    let horizontal = velocity - up * velocity.dot(up);
                    let direction = if horizontal.length() > 1e-6 {
                        horizontal
                    } else {
                        heading
                    };
                    pitched(direction, up, pitch)
                }
                Look::Heading { heading, pitch } => pitched(heading, up, pitch),
                Look::ByHeight {
                    heading,
                    low,
                    high,
                    height,
                } => {
                    let h = terrain.height_above_ground(p);
                    let pitch = low + (high - low) * smoothstep(0.0, height, h);
                    pitched(heading, up, pitch)
                }
                Look::Turn { from, to } => {
                    let blend = smoothstep(0.0, 1.0, progress);
                    let direction = from.lerp(to, blend);
                    let direction = direction.try_normalize().unwrap_or(to);
                    limit_pitch(direction, up)
                }
            };
            forwards.push(limit_pitch(forward, up));
        }
        let segments = self
            .legs
            .iter()
            .zip(&leg_times)
            .filter_map(|(leg, &(start, end))| {
                let name = match leg {
                    Leg::Hold { name, .. } | Leg::Move { name, .. } => *name,
                };
                (start <= duration).then(|| RouteSegment {
                    name,
                    start,
                    end: det::min(end, duration),
                })
            })
            .collect();
        Route {
            name,
            positions,
            forwards,
            duration,
            gravity: terrain.gravity,
            segments,
            edits: self.edits,
            planned_max,
        }
    }
}

/// The keyframes of a timed path up to `duration` (s), one per [`KEY_STEP_S`] (one beyond the
/// end): positions linear between the timed points, and the leg of each.
fn keyframes(timed: &[Timed], duration: f64) -> (Vec<DVec3>, Vec<usize>) {
    let keys = (duration / KEY_STEP_S).floor() as usize + 1;
    let mut positions = Vec::with_capacity(keys + 1);
    let mut legs = Vec::with_capacity(keys + 1);
    let mut cursor = 0;
    for k in 0..=keys {
        let t = det::min(k as f64 * KEY_STEP_S, timed.last().map_or(0.0, |p| p.t));
        while cursor + 1 < timed.len() && timed[cursor + 1].t < t {
            cursor += 1;
        }
        let a = timed[cursor];
        let (p, leg) = match timed.get(cursor + 1) {
            Some(b) if b.t > a.t => {
                let s = det::clamp((t - a.t) / (b.t - a.t), 0.0, 1.0);
                // Exactly `a` while standing (a.p == b.p).
                (a.p + (b.p - a.p) * s, if s < 0.5 { a.leg } else { b.leg })
            }
            _ => (a.p, a.leg),
        };
        positions.push(p);
        legs.push(leg);
    }
    (positions, legs)
}

/// The highest speed (m/s) of the spline through `positions` below [`LOW_ALTITUDE_M`] over
/// `duration` s, sampled at [`SPEED_CHECK_HZ`].
fn fastest_low(positions: &[DVec3], duration: f64, terrain: &RouteTerrain) -> f64 {
    let samples = (duration * SPEED_CHECK_HZ).floor() as u32;
    (0..=samples)
        .map(|n| catmull_rom(positions, f64::from(n) / SPEED_CHECK_HZ))
        .filter(|(p, _)| terrain.altitude(*p) < LOW_ALTITUDE_M)
        .map(|(_, velocity)| velocity.length())
        .fold(0.0, det::max)
}

/// The planned route: timed points, the time range of every leg and the highest planned
/// speeds below and above [`LOW_ALTITUDE_M`].
type Planned = (Vec<Timed>, Vec<(f64, f64)>, (f64, f64));

/// Times the legs: holds take their duration; each run of moving legs gets the largest speed
/// profile that keeps every sample's limits, starting at `start_speed` (0 after a hold) and
/// ending at 0 before a hold, at `end_speed` at the route's end (free when `None`). Samples
/// that keep to [`LOW_SPEED_MS`] keep to `low_cap` (m/s, at most that) instead.
fn plan(
    legs: &[Leg],
    start_speed: f64,
    end_speed: Option<f64>,
    terrain: &RouteTerrain,
    low_cap: f64,
) -> Planned {
    let limit_of = |sample: &Sample| {
        if terrain.altitude(sample.p) < LOW_ALTITUDE_M + LIMIT_MARGIN_M {
            det::min(sample.limit, low_cap)
        } else {
            sample.limit
        }
    };
    let mut timed: Vec<Timed> = Vec::new();
    let mut ranges = vec![(0.0, 0.0); legs.len()];
    let mut t = 0.0;
    let mut max_low = 0.0_f64;
    let mut max_high = 0.0_f64;
    let mut index = 0;
    let mut speed_in = start_speed;
    while index < legs.len() {
        match &legs[index] {
            Leg::Hold { at, duration, .. } => {
                timed.push(Timed {
                    t,
                    p: *at,
                    leg: index,
                });
                ranges[index].0 = t;
                t += duration;
                timed.push(Timed {
                    t,
                    p: *at,
                    leg: index,
                });
                ranges[index].1 = t;
                speed_in = 0.0;
                index += 1;
            }
            Leg::Move { .. } => {
                // The run of moving legs from here.
                let mut run: Vec<(Sample, usize)> = Vec::new();
                let mut end = index;
                while let Some(Leg::Move { samples, .. }) = legs.get(end) {
                    for (k, sample) in samples.iter().enumerate() {
                        let duplicate = k == 0
                            && run
                                .last()
                                .is_some_and(|(last, _)| last.p.distance(sample.p) < 1e-9);
                        if !duplicate {
                            run.push((*sample, end));
                        }
                    }
                    end += 1;
                }
                // Joining the point before the run (a hold's position).
                if let Some(previous) = timed.last()
                    && let Some((first, _)) = run.first()
                    && previous.p.distance(first.p) > 1e-9
                {
                    let leg = run[0].1;
                    run.insert(
                        0,
                        (
                            Sample {
                                p: previous.p,
                                ..*first
                            },
                            leg,
                        ),
                    );
                }
                let speed_out = match legs.get(end) {
                    Some(Leg::Hold { .. }) => 0.0,
                    Some(Leg::Move { .. }) => f64::INFINITY,
                    None => end_speed.unwrap_or(f64::INFINITY),
                };
                let count = run.len();
                let mut v = vec![0.0; count];
                let gaps: Vec<f64> = (1..count)
                    .map(|k| run[k].0.p.distance(run[k - 1].0.p))
                    .collect();
                v[0] = det::min(speed_in, limit_of(&run[0].0));
                for k in 1..count {
                    let reach = (v[k - 1] * v[k - 1] + 2.0 * run[k].0.accel * gaps[k - 1]).sqrt();
                    v[k] = det::min(limit_of(&run[k].0), reach);
                }
                v[count - 1] = det::min(v[count - 1], speed_out);
                for k in (0..count - 1).rev() {
                    let reach = (v[k + 1] * v[k + 1] + 2.0 * run[k].0.accel * gaps[k]).sqrt();
                    v[k] = det::min(v[k], reach);
                }
                let continues = timed
                    .last()
                    .is_some_and(|point| point.p.distance(run[0].0.p) < 1e-9);
                if !continues {
                    timed.push(Timed {
                        t,
                        p: run[0].0.p,
                        leg: run[0].1,
                    });
                }
                // Legs without samples of their own take no time.
                for range in &mut ranges[index..end] {
                    *range = (t, t);
                }
                let mut current = run[0].1;
                ranges[current].0 = t;
                for k in 1..count {
                    let before = t;
                    let mean = 0.5 * (v[k - 1] + v[k]);
                    t += if mean > 0.0 { gaps[k - 1] / mean } else { 0.0 };
                    let (sample, leg) = run[k];
                    if leg != current {
                        ranges[current].1 = before;
                        ranges[leg].0 = before;
                        current = leg;
                    }
                    ranges[leg].1 = t;
                    timed.push(Timed {
                        t,
                        p: sample.p,
                        leg,
                    });
                    if terrain.altitude(sample.p) < LOW_ALTITUDE_M {
                        max_low = det::max(max_low, v[k]);
                    } else {
                        max_high = det::max(max_high, v[k]);
                    }
                }
                speed_in = v[count - 1];
                index = end;
            }
        }
    }
    (timed, ranges, (max_low, max_high))
}

/// The flight's landing point (chart coordinates of S's face, m): the first place 2 km from S
/// in the directions 0°, +5°, −5°, +10°, … ±180° from `+u` that is land at least 1 m above the
/// water and at least 60 m from every landmark footprint (STREAMING.md §8.3 "a point 2 km
/// from S on +Z"; straight along `+u` it may be sea, and on Heimat a landmark tower stands
/// there). 2 km along `+u` when none is.
#[must_use]
pub fn landing_point(terrain: &RouteTerrain) -> (f64, f64) {
    let s = terrain.start;
    let o = f64::from(terrain.grid_offset);
    let clear_of_landmarks = |a: f64, b: f64| {
        terrain.source.landmarks().iter().all(|landmark| {
            let bounds = landmark.bounds;
            let (u, v) = (s.face.u_axis(), s.face.v_axis());
            let gap = |x: f64, lo: i32, hi: i32| {
                det::max(f64::from(lo) - (x + o), (x + o) - f64::from(hi))
            };
            landmark.face != s.face
                || det::max(
                    gap(a, bounds.min[u], bounds.max[u]),
                    gap(b, bounds.min[v], bounds.max[v]),
                ) >= 60.0
        })
    };
    for k in 0..=72 {
        let step = f64::from((k + 1) / 2) * 5.0;
        let degrees = if k % 2 == 1 { step } else { -step };
        let (sin, cos) = det::sin_cos(degrees.to_radians());
        let (a, b) = (
            s.a + LANDING_DISTANCE_M * cos,
            s.b + LANDING_DISTANCE_M * sin,
        );
        let land = terrain.ground_only(s.face, a, b) >= terrain.water_top() + 1.0;
        if land && clear_of_landmarks(a, b) {
            return (a, b);
        }
    }
    (s.a + LANDING_DISTANCE_M, s.b)
}

/// The scripted edits of the `edits` route (STREAMING.md §8.3), on S's face:
/// - from 5 s, one 3 × 3 × 3 dig per second (20 digs) at the level-0 chunk corners whose
///   column lies within 30 m of S, nearest first and round again, each visit 3 m deeper: the
///   dig straddles the corner, so it touches four chunks (eight where it crosses a chunk
///   boundary in height);
/// - at 25 s a 2 × 2 × 64 m tower 40 m ahead of S (along `+v`, where Heimat's S has land; the
///   camera looks that way) and a one-block wall 40 m long (along `u`), 1 m thick and 10 m high
///   50 m ahead, both of the face's oak log, standing on the ground of their columns.
#[must_use]
pub fn scripted_edits(terrain: &RouteTerrain) -> Vec<ScriptedEdit> {
    let s = terrain.start;
    let face = s.face;
    let o = terrain.grid_offset;
    let r = terrain.half_edge as i32;
    let sign = if face.is_negative() { -1 } else { 1 };
    let (u, v, n) = (face.u_axis(), face.v_axis(), face.axis());
    // Lattice index of the reference plane's outer cell layer: cells above it have
    // `s · k_n ≥ s · plane`.
    let lattice = |a: i32, b: i32, height: i32| {
        // `height` counts cells above the reference plane: 0 is the first cell above it.
        let mut cell = IVec3::ZERO;
        cell[u] = a;
        cell[v] = b;
        cell[n] = if sign > 0 {
            r + o + height
        } else {
            -(r - o) - 1 - height
        };
        cell
    };
    // The top ground cell (as a height in cells above the plane, from 0) of the column with
    // lattice tangent coordinates (x, y); under water too.
    let top_cell = |x: i32, y: i32| {
        let a = f64::from(x) + 0.5 - f64::from(o);
        let b = f64::from(y) + 0.5 - f64::from(o);
        terrain.ground_only(face, a, b) as i32 - 1
    };
    let sx = (s.a + f64::from(o)).floor() as i32;
    let sy = (s.b + f64::from(o)).floor() as i32;
    let mut corners = Vec::new();
    for cx in (sx - 64).div_euclid(32)..=(sx + 64).div_euclid(32) {
        for cy in (sy - 64).div_euclid(32)..=(sy + 64).div_euclid(32) {
            let (x, y) = (cx * 32, cy * 32);
            let dx = f64::from(x) - (s.a + f64::from(o));
            let dy = f64::from(y) - (s.b + f64::from(o));
            let distance = (dx * dx + dy * dy).sqrt();
            if distance <= 30.0 {
                corners.push((distance, x, y));
            }
        }
    }
    corners.sort_by(|p, q| p.0.total_cmp(&q.0).then((p.1, p.2).cmp(&(q.1, q.2))));
    let mut edits = Vec::new();
    for dig in 0..20 {
        let Some(&(_, x, y)) = corners.get(dig % corners.len().max(1)) else {
            break;
        };
        let depth = (dig / corners.len()) as i32 * 3;
        let top = top_cell(x, y) - depth;
        let mut cells = Vec::with_capacity(27);
        for h in top - 2..=top {
            for b in y - 1..=y + 1 {
                for a in x - 1..=x + 1 {
                    cells.push(CellEdit {
                        cell: lattice(a, b, h),
                        state: BlockStateId::AIR,
                    });
                }
            }
        }
        edits.push(ScriptedEdit {
            time_ms: 5_000 + 1_000 * dig as u32,
            label: format!("dig {}", dig + 1),
            edits: cells,
        });
    }
    let mut build = Vec::new();
    let (tx, ty) = (sx, sy + 40);
    let base = (0..2)
        .flat_map(|i| (0..2).map(move |j| (i, j)))
        .map(|(i, j)| top_cell(tx + i, ty + j))
        .min()
        .unwrap_or(0)
        + 1;
    for h in base..base + 64 {
        for j in 0..2 {
            for i in 0..2 {
                build.push(CellEdit {
                    cell: lattice(tx + i, ty + j, h),
                    state: terrain.log,
                });
            }
        }
    }
    let wy = sy + 50;
    for x in sx - 20..sx + 20 {
        let ground = top_cell(x, wy) + 1;
        for h in ground..ground + 10 {
            build.push(CellEdit {
                cell: lattice(x, wy, h),
                state: terrain.log,
            });
        }
    }
    edits.push(ScriptedEdit {
        time_ms: 25_000,
        label: "tower and wall".to_owned(),
        edits: build,
    });
    edits
}

/// Test support shared with the showcase tests.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;
    use cp_universe::{SystemDef, load_systems};

    use crate::assets::Assets;
    use crate::content_check::{Pack, pack_dir};
    use crate::scene::generators::{LANDMARK_BODY, cube_source};

    /// Heimat's terrain with stand points straight from the surface (no tree check).
    pub(crate) fn heimat_terrain() -> RouteTerrain {
        let assets = Assets::load(&[pack_dir(Pack::Frozen).expect("the frozen pack")])
            .expect("the frozen pack loads");
        let mut systems =
            load_systems(&assets.packs()[0].join("systems")).expect("the home system loads");
        let system: SystemDef = systems.remove(0);
        let id = system.find(LANDMARK_BODY).expect("Heimat");
        let body = system.body(id);
        let cube = body.cube().expect("a cube").clone();
        let source = cube_source(body, assets.registry(), &assets.tables().flags, None)
            .expect("Heimat's source");
        let unset = StandPoint {
            face: Face::PosZ,
            a: 0.0,
            b: 0.0,
            ground: 0.0,
        };
        let mut terrain = RouteTerrain {
            source,
            half_edge: cube.half_edge(),
            grid_offset: cube.grid_offset,
            sea_level: cube.sea_level,
            gravity: *system.gravity(id),
            start: unset,
            landing: unset,
            log: BlockStateId(1),
        };
        let (face, a, b) = terrain.source.start_point();
        let stand = |terrain: &RouteTerrain, a: f64, b: f64| {
            let (a, b) = (terrain.column_centre(a), terrain.column_centre(b));
            StandPoint {
                face,
                a,
                b,
                ground: terrain.ground_top(face, a, b),
            }
        };
        terrain.start = stand(&terrain, a, b);
        let (la, lb) = landing_point(&terrain);
        terrain.landing = stand(&terrain, la, lb);
        terrain
    }
}

#[cfg(test)]
// The tests print what they measure.
#[allow(clippy::print_stdout)]
mod tests {
    use super::*;
    use tests_support::heimat_terrain as heimat;

    /// Samples of `route` at 60 Hz.
    fn samples(route: &Route) -> Vec<(f64, CubeCamera)> {
        (0..route.frames())
            .map(|n| {
                let t = f64::from(n) / ROUTE_HZ;
                (t, route.camera(t))
            })
            .collect()
    }

    #[test]
    fn route_names_round_trip() {
        for route in RouteName::ALL {
            assert_eq!(RouteName::from_id(route.id()), Some(route));
            assert_eq!(route.to_string(), route.id());
            assert!(!route.description().is_empty());
        }
        assert_eq!(RouteName::from_id("orbit"), None);
    }

    #[test]
    fn routes_are_deterministic_c1_and_keep_their_limits() {
        let terrain = heimat();
        for name in RouteName::ALL {
            let route = Route::build(name, &terrain);
            let again = Route::build(name, &terrain);
            assert_eq!(route.positions, again.positions, "{name}: positions");
            assert_eq!(route.forwards, again.forwards, "{name}: views");
            let cameras = samples(&route);
            for (t, camera) in &cameras {
                assert_eq!(*camera, again.camera(*t), "{name} at {t} s");
                assert!(camera.position.is_finite() && camera.orientation.is_finite());
            }
            let duration = route.duration();
            match name {
                RouteName::Flight => assert!(duration <= 400.0, "{duration}"),
                RouteName::Lowpass => assert!((duration - 70.0).abs() < 1e-9, "{duration}"),
                RouteName::Descent => assert!((100.0..=200.0).contains(&duration), "{duration}"),
                RouteName::Edge => assert!((duration - 90.0).abs() < 1e-9, "{duration}"),
                RouteName::Edits => assert!((duration - 30.0).abs() < 1e-9, "{duration}"),
            }
            // C¹: the velocity is continuous at every keyframe (the joints of the spline).
            let mut worst_jump = 0.0_f64;
            let keys = (duration / KEY_STEP_S).floor() as usize;
            for k in 1..keys {
                let t = k as f64 * KEY_STEP_S;
                let before = route.camera(t - 1e-7).velocity;
                let after = route.camera(t + 1e-7).velocity;
                worst_jump = worst_jump.max((after - before).length());
            }
            assert!(
                worst_jump < 0.01,
                "{name}: velocity jumps by {worst_jump} m/s"
            );
            // Speed limits, eye height, landmark clearance.
            let mut fastest_low = 0.0_f64;
            let mut fastest_high = 0.0_f64;
            let mut lowest = f64::INFINITY;
            let mut lowest_at = 0.0;
            for (t, camera) in &cameras {
                let speed = camera.velocity.length();
                let p = camera.position;
                if terrain.altitude(p) < LOW_ALTITUDE_M {
                    fastest_low = fastest_low.max(speed);
                } else {
                    fastest_high = fastest_high.max(speed);
                }
                let height = terrain.height_above_ground(p);
                if height < lowest {
                    lowest = height;
                    lowest_at = *t;
                }
                let (face, a, b, above) = terrain.chart_of(p);
                for landmark in terrain.source.landmarks() {
                    let o = f64::from(terrain.grid_offset);
                    let (u, v) = (face.u_axis(), face.v_axis());
                    let over = landmark.face == face
                        && a + o >= f64::from(landmark.bounds.min[u])
                        && a + o <= f64::from(landmark.bounds.max[u])
                        && b + o >= f64::from(landmark.bounds.min[v])
                        && b + o <= f64::from(landmark.bounds.max[v]);
                    if over {
                        let top =
                            f64::from(landmark.bounds.max[face.axis()]) - o - terrain.half_edge;
                        assert!(
                            above >= top + LANDMARK_CLEARANCE_M - 0.01,
                            "{name} at {t} s: {above:.1} m over a landmark topped at {top} m"
                        );
                    }
                }
            }
            assert!(
                lowest >= EYE_HEIGHT_M - 1e-6,
                "{name}: the eye comes within {lowest} m of the ground at {lowest_at} s ({:?})",
                route.camera(lowest_at).position
            );
            // The camera keeps the contract's limit itself, not only the plan (§8.3).
            assert!(
                fastest_low <= LOW_SPEED_MS,
                "{name}: {fastest_low} m/s below 2 km"
            );
            assert!(
                fastest_high <= HIGH_SPEED_MS,
                "{name}: {fastest_high} m/s above 2 km"
            );
            let (planned_low, planned_high) = route.planned_max_speed();
            assert!(planned_low <= LOW_SPEED_MS && planned_high <= HIGH_SPEED_MS);
            // The camera keeps to the plan's speeds: no joint between legs jumps.
            assert!(
                fastest_low <= planned_low * 1.005 + 0.01,
                "{name}: {fastest_low} m/s below 2 km against {planned_low} planned"
            );
            assert!(
                fastest_high <= planned_high * 1.005 + 0.01,
                "{name}: {fastest_high} m/s above 2 km against {planned_high} planned"
            );
            println!(
                "route {name}: {duration:.1} s, {} keyframes, fastest {fastest_low:.2} m/s below \
                 2 km (planned {planned_low:.2}), {fastest_high:.1} m/s above (planned \
                 {planned_high:.1}), lowest eye {lowest:.2} m, largest velocity jump at a \
                 keyframe {worst_jump:.2e} m/s; segments {:?}",
                route.positions.len(),
                route
                    .segments()
                    .iter()
                    .map(|s| format!("{} {:.1}-{:.1}", s.name, s.start, s.end))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn the_flight_crosses_the_edge_rolls_over_and_reaches_the_orbit() {
        let terrain = heimat();
        let route = Route::build(RouteName::Flight, &terrain);
        let cameras = samples(&route);
        // Up is −gravity at the eye, and it rolls over from +Z to +X at the edge.
        let mut seen_x = false;
        let mut last_up = DVec3::Z;
        for (t, camera) in &cameras {
            let up = gravity_up(&terrain.gravity, camera.position);
            let camera_up = camera.orientation * DVec3::Y;
            // The camera's screen up lies in the plane of −gravity and the view.
            let forward = camera.orientation * DVec3::NEG_Z;
            let normal = forward.cross(up).normalize();
            assert!(camera_up.dot(normal).abs() < 1e-9, "at {t} s");
            assert!(camera_up.dot(up) > 0.0, "at {t} s the view is upside down");
            let segment = route.segment_at(*t).map(|s| s.name);
            if segment == Some("edge") {
                assert!(up.angle_between(last_up) < 0.2, "at {t} s up jumps");
                seen_x |= up.x > 0.99;
            }
            last_up = up;
        }
        assert!(seen_x, "up must roll over to +X beyond the edge");
        let orbit = route
            .segments()
            .iter()
            .find(|s| s.name == "orbit")
            .expect("an orbit segment");
        assert!(
            (orbit.end - orbit.start - ORBIT_S).abs() < 0.05,
            "{orbit:?}"
        );
        let middle = route.camera(0.5 * (orbit.start + orbit.end));
        assert!((middle.position.length() - ORBIT_RADIUS_M).abs() < 1.0);
        assert!((middle.velocity.length() - LOW_SPEED_MS).abs() < 0.5);
        // 25° below the horizon of the local up.
        let up = gravity_up(&terrain.gravity, middle.position);
        let pitch = det::asin(middle.forward().dot(up)).to_degrees();
        assert!((pitch + 25.0).abs() < 0.5, "{pitch}");
        // Standing at the start and at the end.
        assert_eq!(route.camera(0.0).velocity, DVec3::ZERO);
        assert!(route.camera(route.duration()).velocity.length() < 1e-9);
        let landing = terrain.eye(&terrain.landing);
        assert!(route.camera(route.duration()).position.distance(landing) < 1e-6);
    }

    #[test]
    fn the_edits_route_digs_at_chunk_corners_and_builds_a_tower_and_a_wall() {
        let terrain = heimat();
        let route = Route::build(RouteName::Edits, &terrain);
        let edits = route.edits();
        assert_eq!(edits.len(), 21);
        for (k, dig) in edits[..20].iter().enumerate() {
            assert_eq!(dig.time_ms, 5_000 + 1_000 * k as u32);
            assert_eq!(dig.edits.len(), 27);
            assert!(dig.edits.iter().all(|edit| edit.state == BlockStateId::AIR));
            // It straddles a level-0 chunk corner in both tangent axes.
            let face = terrain.start.face;
            for axis in [face.u_axis(), face.v_axis()] {
                let chunks: std::collections::BTreeSet<i32> =
                    dig.edits.iter().map(|edit| edit.cell[axis] >> 5).collect();
                assert_eq!(chunks.len(), 2, "dig {k} on axis {axis}");
            }
            // Within 30 m of S.
            let o = f64::from(terrain.grid_offset);
            let centre = dig.edits[13].cell;
            let (du, dv) = (
                f64::from(centre[face.u_axis()]) + 0.5 - o - terrain.start.a,
                f64::from(centre[face.v_axis()]) + 0.5 - o - terrain.start.b,
            );
            assert!((du * du + dv * dv).sqrt() <= 31.5, "dig {k}");
        }
        let build = &edits[20];
        assert_eq!(build.time_ms, 25_000);
        assert_eq!(build.edits.len(), 2 * 2 * 64 + 40 * 10);
        assert!(build.edits.iter().all(|edit| edit.state == terrain.log));
        assert_eq!(route.edits_between(4.9, 6.0).count(), 2);
        assert_eq!(route.edits_between(23.5, 25.0).count(), 2);
        assert_eq!(route.edits_between(24.0, 25.0).count(), 1);
        assert_eq!(route.edits_between(25.0, 30.0).count(), 0);
        // Standing still all the time.
        let first = route.camera(0.0).position;
        assert!(route.camera(17.3).position.distance(first) < 1e-9);
    }
}
