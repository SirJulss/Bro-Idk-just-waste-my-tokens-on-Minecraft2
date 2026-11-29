//! The E3 showcase of the beauty review (docs/STREAMING.md §8.6): twenty fixed shots of Heimat,
//! the same cameras and suns every round.
//!
//! [`SHOWCASE`] fixes what each shot shows; [`resolve`] places its camera in the generated world
//! by deterministic searches (a coast, a forest edge, a mountain range) and fixed positions
//! (edges, corners, orbits), all relative to the start point S on its face (`+Z`) and that
//! face's `+u` direction (`+X`), along which the routes fly. Route shots name a route and a time;
//! their sun is the ephemeris at the route time, the fixed shots have a sun relative to their
//! view.

use std::f64::consts::FRAC_1_SQRT_2;

use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_voxel::{region_index, region_volume};

use super::CubeCamera;
use super::light::SunAt;
use super::route::{EYE_HEIGHT_M, ROUTE_FOV_Y, Route, RouteName, RouteTerrain};

/// What a showcase shot looks at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShowView {
    /// 1.7 m at S, towards the plaza (`−u`) and the hills.
    EyeAtStart,
    /// 30 m over the first coast along `+u` from S (or another axis direction), towards the
    /// sea.
    Coast,
    /// 120 m over the open side of the nearest forest edge with forest 1–5 km deep behind it.
    ForestEdge,
    /// 400 m above the ground 3.5 km from the highest peak within 12 km of S, towards it.
    Mountains,
    /// 10 m above the ground, 25 m before the edge ahead of S (`+u`), looking over it.
    EdgeWalk,
    /// 300 m above the crest of that edge, looking along it.
    EdgeAir,
    /// 1 km above the corner of S's face, its `+u` neighbour and its `+v` neighbour, along the
    /// edge of the first two.
    CornerAir,
    /// `height_m` above the ground at S, towards `+u`, `pitch_deg` below the horizon.
    AboveStart {
        /// Height above the ground (m).
        height_m: f64,
        /// Degrees below the horizon.
        pitch_deg: f64,
    },
    /// `height_m` above the crest of the edge ahead of S, along the edge, two faces in view.
    AboveEdge {
        /// Height above the crest (m).
        height_m: f64,
    },
    /// 40 km from the centre over S's face centre, 60° down.
    OrbitFace,
    /// 40 km from the centre over S's face centre, towards the limb of the `+u` neighbour.
    OrbitLimb,
    /// 60 km from the centre along the diagonal of the corner of [`ShowView::CornerAir`].
    OrbitCorner,
    /// Eye level on the land nearest the centre of `face`.
    FarFaceEye {
        /// The face.
        face: Face,
    },
    /// `height_m` above the ground at the centre of `face`.
    FarFaceAbove {
        /// The face.
        face: Face,
        /// Height above the ground (m).
        height_m: f64,
    },
    /// 300 m above the ground 1.6 km behind S, towards the landmark towers 2–14 km ahead.
    Towers,
    /// The route camera at `time_s`.
    Route {
        /// The route.
        route: RouteName,
        /// Route time (s).
        time_s: f64,
    },
}

/// The sun of a showcase shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShowSun {
    /// Relative to the view: [`SunAt::Local`].
    Local {
        /// Degrees above the horizon.
        elevation_deg: f64,
        /// Degrees clockwise from the view direction.
        azimuth_deg: f64,
    },
    /// The ephemeris at the shot's route time.
    RouteClock,
    /// A fixed direction in the frame of the start face: [`SunAt::Direction`] towards
    /// `along · u + side · v + normal · n` (any length), with `u` the direction of the
    /// landmark line, `n` the face's normal and `v` the third axis. A view straight along a
    /// body diagonal has no azimuth to hang a [`ShowSun::Local`] sun on.
    Body {
        /// Weight of the landmark line's direction.
        along: f64,
        /// Weight of the third axis.
        side: f64,
        /// Weight of the start face's normal.
        normal: f64,
    },
}

/// One shot of the showcase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShowcaseShot {
    /// File name part (`eye-noon`, …).
    pub name: &'static str,
    /// What it shows.
    pub view: ShowView,
    /// Its sun.
    pub sun: ShowSun,
}

/// The default sun of a fixed shot: 45° high, from the right and a little behind the camera.
/// From 135° it was plain front light: mountains were pale flats without a lit and a shaded
/// flank (beauty review E3, round 4).
const SUN_45: ShowSun = ShowSun::Local {
    elevation_deg: 45.0,
    azimuth_deg: 100.0,
};

/// The twenty shots of the E3 showcase (STREAMING.md §8.6), in their fixed order.
pub const SHOWCASE: [ShowcaseShot; 20] = [
    ShowcaseShot {
        name: "eye-noon",
        view: ShowView::EyeAtStart,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "eye-evening",
        view: ShowView::EyeAtStart,
        sun: ShowSun::Local {
            elevation_deg: 6.0,
            azimuth_deg: 60.0,
        },
    },
    ShowcaseShot {
        name: "coast",
        view: ShowView::Coast,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "forest",
        view: ShowView::ForestEdge,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "mountains",
        view: ShowView::Mountains,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "edge-walk",
        view: ShowView::EdgeWalk,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "edge-air",
        view: ShowView::EdgeAir,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "corner-air",
        view: ShowView::CornerAir,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "alt-2km",
        view: ShowView::AboveStart {
            height_m: 2_000.0,
            pitch_deg: 30.0,
        },
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "alt-8km",
        view: ShowView::AboveEdge { height_m: 8_000.0 },
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "orbit-face",
        view: ShowView::OrbitFace,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "orbit-limb",
        view: ShowView::OrbitLimb,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "orbit-corner",
        view: ShowView::OrbitCorner,
        // The three faces in view get the cosines 0.80, 0.55 and 0.22 of the sun: three
        // tones. The view-relative sun hung on a view straight along the local up, so its
        // azimuth was a rounding remainder and two of the faces were lit alike (beauty
        // review E3, round 5).
        sun: ShowSun::Body {
            along: 0.55,
            side: 0.22,
            normal: 0.80,
        },
    },
    ShowcaseShot {
        name: "far-face-y",
        view: ShowView::FarFaceEye { face: Face::NegY },
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "far-face-x",
        view: ShowView::FarFaceAbove {
            face: Face::PosX,
            height_m: 30.0,
        },
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "towers",
        view: ShowView::Towers,
        sun: SUN_45,
    },
    ShowcaseShot {
        name: "lowpass-a0",
        view: ShowView::Route {
            route: RouteName::Lowpass,
            time_s: 30.0,
        },
        sun: ShowSun::RouteClock,
    },
    ShowcaseShot {
        name: "lowpass-a1",
        view: ShowView::Route {
            route: RouteName::Lowpass,
            time_s: 30.0 + 1.0 / 30.0,
        },
        sun: ShowSun::RouteClock,
    },
    ShowcaseShot {
        name: "descent-b0",
        view: ShowView::Route {
            route: RouteName::Descent,
            time_s: 120.0,
        },
        sun: ShowSun::RouteClock,
    },
    ShowcaseShot {
        name: "descent-b1",
        view: ShowView::Route {
            route: RouteName::Descent,
            time_s: 120.0 + 1.0 / 30.0,
        },
        sun: ShowSun::RouteClock,
    },
];

/// A resolved showcase shot: the camera and the sun.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShowcaseCamera {
    /// The camera (body frame).
    pub camera: CubeCamera,
    /// The sun.
    pub sun: SunAt,
}

/// A view `pitch_deg` below the horizon of the local up towards `heading`.
fn view(terrain: &RouteTerrain, eye: DVec3, heading: DVec3, pitch_deg: f64) -> CubeCamera {
    let up = terrain.up(eye);
    let horizontal = (heading - up * heading.dot(up))
        .try_normalize()
        .unwrap_or_else(|| up.any_orthonormal_vector());
    let (sin, cos) = det::sin_cos((-pitch_deg).to_radians());
    let forward = horizontal * cos + up * sin;
    CubeCamera::look(eye, forward, up, DVec3::ZERO, ROUTE_FOV_Y)
}

/// The body point `height` m above the ground (or water) of the column at `(a, b)` of `face`.
fn above(terrain: &RouteTerrain, face: Face, a: f64, b: f64, height: f64) -> DVec3 {
    let (a, b) = (terrain.column_centre(a), terrain.column_centre(b));
    terrain.chart_point(face, a, b, terrain.ground_top(face, a, b) + height)
}

/// The mountains shot stands this far from the highest peak (m).
const MOUNTAIN_DISTANCE_M: f64 = 3_500.0;

/// The four axis directions of a chart, `+u` first.
const CHART_DIRECTIONS: [(f64, f64); 4] = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];

/// The body direction of the chart direction `(du, dv)` of `face`.
fn chart_direction(face: Face, (du, dv): (f64, f64)) -> DVec3 {
    face.u_dir().as_dvec3() * du + face.v_dir().as_dvec3() * dv
}

/// The first coast from S: walking 8 m steps along each chart direction (`+u` first) up to
/// 6 km, the last land column before water. Returns the face, the chart point and the
/// direction towards the sea.
fn find_coast(terrain: &RouteTerrain) -> Option<(f64, f64, (f64, f64))> {
    let s = terrain.start;
    let sea = terrain.water_top();
    for dir in CHART_DIRECTIONS {
        let mut last_land = None;
        for step in 0..750 {
            let d = f64::from(step) * 8.0;
            let (a, b) = (s.a + d * dir.0, s.b + d * dir.1);
            if terrain.ground_only(s.face, a, b) >= sea {
                last_land = Some((a, b));
            } else if let Some((a, b)) = last_land {
                return Some((a, b, dir));
            }
        }
    }
    None
}

/// The nearest forest edge to S on its face: a point of open land (canopy channel at most 40)
/// on a 256 m grid within 8 km whose neighbour 128 m away along an axis direction lies under
/// forest (at least 170) with forest 1–5 km deep behind it (mean canopy at least 120).
fn find_forest_edge(terrain: &RouteTerrain) -> Option<(f64, f64, (f64, f64))> {
    let s = terrain.start;
    let canopy = |a: f64, b: f64| f64::from(terrain.source.tint(s.face, a, b)[1]);
    let mut best: Option<(f64, f64, f64, (f64, f64))> = None;
    for i in -31..=31 {
        for j in -31..=31 {
            let (a, b) = (s.a + f64::from(i) * 256.0, s.b + f64::from(j) * 256.0);
            let distance = (f64::from(i * i + j * j)).sqrt() * 256.0;
            if distance > 8_000.0 || best.is_some_and(|(d, ..)| d <= distance) {
                continue;
            }
            if a.abs() > terrain.half_edge - 600.0 || b.abs() > terrain.half_edge - 600.0 {
                continue;
            }
            if canopy(a, b) > 40.0 || terrain.ground_only(s.face, a, b) < terrain.water_top() {
                continue;
            }
            for dir in CHART_DIRECTIONS {
                if canopy(a + 128.0 * dir.0, b + 128.0 * dir.1) < 170.0 {
                    continue;
                }
                let deep: f64 = (0..=16)
                    .map(|k| {
                        let d = 1_000.0 + 250.0 * f64::from(k);
                        canopy(a + d * dir.0, b + d * dir.1)
                    })
                    .sum::<f64>()
                    / 17.0;
                if deep >= 120.0 {
                    best = Some((distance, a, b, dir));
                    break;
                }
            }
        }
    }
    best.map(|(_, a, b, dir)| (a, b, dir))
}

/// The highest level-0 ground on S's face within 12 km of S, on a 512 m grid.
fn find_peak(terrain: &RouteTerrain) -> (f64, f64) {
    let s = terrain.start;
    let mut best = (f64::NEG_INFINITY, s.a, s.b);
    for i in -24..=24 {
        for j in -24..=24 {
            let (a, b) = (s.a + f64::from(i) * 512.0, s.b + f64::from(j) * 512.0);
            if f64::from(i * i + j * j).sqrt() * 512.0 > 12_000.0
                || a.abs() > terrain.half_edge
                || b.abs() > terrain.half_edge
            {
                continue;
            }
            let height = terrain.ground_only(s.face, a, b);
            if height > best.0 {
                best = (height, a, b);
            }
        }
    }
    (best.1, best.2)
}

/// The land column nearest the centre of `face` on a spiral of 16 m rings (the centre itself
/// when none lies within 2 km).
fn land_near_centre(terrain: &RouteTerrain, face: Face) -> (f64, f64) {
    let sea = terrain.water_top();
    for ring in 0..=125 {
        let r = f64::from(ring) * 16.0;
        let steps = (ring * 8).max(1);
        for k in 0..steps {
            let angle = std::f64::consts::TAU * f64::from(k) / f64::from(steps);
            let (sin, cos) = det::sin_cos(angle);
            let (a, b) = (r * cos, r * sin);
            if terrain.ground_only(face, a, b) > sea {
                return (a, b);
            }
        }
    }
    (0.0, 0.0)
}

/// How far [`clear_spot`] looks (m), and the clearance it asks for around the eye (m).
const CLEAR_SEARCH_M: i32 = 16;
const CLEAR_RADIUS_M: f64 = 3.0;

/// A place to stand near the chart point `(a, b)` of `face`: the nearest land column (rings of
/// 1 m up to [`CLEAR_SEARCH_M`]) around which the generator leaves the air free of features
/// (trees, bushes, boulders) within [`CLEAR_RADIUS_M`] from the ground to 3 m above it;
/// `(a, b)` itself when none is. Reads level-0 cells of the generator (one fill).
fn clear_spot(terrain: &RouteTerrain, face: Face, a: f64, b: f64) -> (f64, f64) {
    let o = DVec3::splat(f64::from(terrain.grid_offset));
    let reach = f64::from(CLEAR_SEARCH_M) + CLEAR_RADIUS_M + 1.0;
    let centre = terrain.ground_top(face, terrain.column_centre(a), terrain.column_centre(b));
    // The lattice box of chart coordinates `[a0, a1] × [b0, b1]` and heights `[t0, t1]`.
    let lattice_box = |a: [f64; 2], b: [f64; 2], t: [f64; 2]| {
        let p = terrain.chart_point(face, a[0], b[0], t[0]) + o;
        let q = terrain.chart_point(face, a[1], b[1], t[1]) + o;
        IAabb::new(p.min(q).floor().as_ivec3(), p.max(q).ceil().as_ivec3())
    };
    let region = lattice_box(
        [a - reach, a + reach],
        [b - reach, b + reach],
        [centre - 24.0, centre + 28.0],
    );
    let mut cells = vec![BlockStateId::AIR; region_volume(region)];
    if terrain
        .source
        .base()
        .fill(0, region, &mut cells, &|| false)
        .is_err()
    {
        return (a, b);
    }
    let free = |a: f64, b: f64| {
        let (a, b) = (terrain.column_centre(a), terrain.column_centre(b));
        if terrain.ground_only(face, a, b) < terrain.water_top() + 1.0 {
            return false;
        }
        let ground = terrain.ground_top(face, a, b);
        if (ground - centre).abs() > 20.0 {
            return false;
        }
        // Above the highest ground of the surroundings: only features are left there.
        let mut top = ground;
        for da in [-CLEAR_RADIUS_M, 0.0, CLEAR_RADIUS_M] {
            for db in [-CLEAR_RADIUS_M, 0.0, CLEAR_RADIUS_M] {
                top = det::max(top, terrain.ground_top(face, a + da, b + db));
            }
        }
        if top > ground + 1.0 {
            return false;
        }
        let space = lattice_box(
            [a - CLEAR_RADIUS_M, a + CLEAR_RADIUS_M],
            [b - CLEAR_RADIUS_M, b + CLEAR_RADIUS_M],
            [top + 0.05, ground + 3.0],
        );
        let Some(space) = space.intersection(&region) else {
            return false;
        };
        for y in space.min.y..space.max.y {
            for z in space.min.z..space.max.z {
                for x in space.min.x..space.max.x {
                    if !cells[region_index(region, IVec3::new(x, y, z))].is_air() {
                        return false;
                    }
                }
            }
        }
        true
    };
    for ring in 0..=CLEAR_SEARCH_M {
        for step in 0..(8 * ring).max(1) {
            let (da, db) = ring_offset(ring, step);
            if free(a + da, b + db) {
                return (a + da, b + db);
            }
        }
    }
    (a, b)
}

/// The `step`-th of the `8 · ring` columns on the square ring `ring` around a column (m).
fn ring_offset(ring: i32, step: i32) -> (f64, f64) {
    if ring == 0 {
        return (0.0, 0.0);
    }
    let side = 2 * ring;
    let (edge, k) = (step / side, step % side);
    let (x, y) = match edge {
        0 => (-ring + k, -ring),
        1 => (ring, -ring + k),
        2 => (ring - k, ring),
        _ => (-ring, ring - k),
    };
    (f64::from(x), f64::from(y))
}

/// Places the camera and the sun of `shot` in `terrain`'s world. Route shots build their route.
#[must_use]
pub fn resolve(shot: &ShowcaseShot, terrain: &RouteTerrain) -> ShowcaseCamera {
    let s = terrain.start;
    let face = s.face;
    let r = terrain.half_edge;
    let along = face.u_dir().as_dvec3();
    let side = face.v_dir().as_dvec3();
    let n = face.normal().as_dvec3();
    let mut time = None;
    let camera = match shot.view {
        ShowView::EyeAtStart => view(terrain, terrain.eye(&s), -along, 2.0),
        ShowView::Coast => match find_coast(terrain) {
            Some((a, b, dir)) => {
                // 20 m back onto the land, 30 m up, along the shore and a little out to sea,
                // so that the beach runs through the image (looking straight out, the image
                // was open water; beauty review E3, round 3).
                let (a, b) = (a - 20.0 * dir.0, b - 20.0 * dir.1);
                let shore = (-dir.1, dir.0);
                view(
                    terrain,
                    above(terrain, face, a, b, 30.0),
                    chart_direction(face, (shore.0 + 0.45 * dir.0, shore.1 + 0.45 * dir.1)),
                    8.0,
                )
            }
            None => view(terrain, above(terrain, face, s.a, s.b, 30.0), along, 4.0),
        },
        ShowView::ForestEdge => match find_forest_edge(terrain) {
            Some((a, b, dir)) => view(
                terrain,
                above(terrain, face, a, b, 120.0),
                chart_direction(face, dir),
                12.0,
            ),
            None => view(terrain, above(terrain, face, s.a, s.b, 120.0), along, 12.0),
        },
        ShowView::Mountains => {
            let (pa, pb) = find_peak(terrain);
            let (da, db) = (s.a - pa, s.b - pb);
            let length = (da * da + db * db).sqrt();
            let (ua, ub) = if length > 1.0 {
                (da / length, db / length)
            } else {
                (-1.0, 0.0)
            };
            // 3.5 km before the peak (from 7 km the range was a flat cut-out in the haze that
            // filled a strip between sky and sea; beauty review E3, round 4).
            let (a, b) = (
                det::clamp(pa + MOUNTAIN_DISTANCE_M * ua, -r + 600.0, r - 600.0),
                det::clamp(pb + MOUNTAIN_DISTANCE_M * ub, -r + 600.0, r - 600.0),
            );
            view(
                terrain,
                above(terrain, face, a, b, 400.0),
                chart_direction(face, (-ua, -ub)),
                3.0,
            )
        }
        ShowView::EdgeWalk => {
            // On the crest of the edge at eye height, looking along it: the ridge runs into
            // the distance and a face falls away on either side. (From 25 m before the edge
            // the view went up a 45-degree meadow, the gravity of the edge tilting "up", and
            // 95 % of the image was grass; beauty review E3, round 3.)
            let crest = terrain.ground_top(face, r, s.b);
            let diagonal = (along + n) * FRAC_1_SQRT_2;
            let eye = (along + n) * (r + crest) + side * s.b + diagonal * 3.0;
            view(terrain, eye, side + along * 0.35, 9.0)
        }
        ShowView::EdgeAir => {
            let crest = terrain.ground_top(face, r, s.b);
            let diagonal = (along + n) * FRAC_1_SQRT_2;
            let eye = (along + n) * (r + crest) + side * s.b + diagonal * 300.0;
            view(terrain, eye, side, 20.0)
        }
        ShowView::CornerAir => {
            let crest = terrain.ground_top(face, r, r);
            let corner = (along + n + side) * (r + crest);
            let eye = corner + (along + n + side).normalize() * 1_000.0;
            // Along the edge of S's face and its +u neighbour, away from the corner, and far
            // enough down that the corner and its three faces fill the image (at 30 degrees
            // two thirds of it were empty air; beauty review E3, round 3).
            view(terrain, eye, -side, 52.0)
        }
        ShowView::AboveStart {
            height_m,
            pitch_deg,
        } => view(
            terrain,
            above(terrain, face, s.a, s.b, height_m),
            along,
            pitch_deg,
        ),
        ShowView::AboveEdge { height_m } => {
            let crest = terrain.ground_top(face, r, s.b);
            let diagonal = (along + n) * FRAC_1_SQRT_2;
            let eye = (along + n) * (r + crest) + side * s.b + diagonal * height_m;
            view(terrain, eye, side, 45.0)
        }
        ShowView::OrbitFace => {
            let eye = n * 40_000.0;
            view(terrain, eye, along, 60.0)
        }
        ShowView::OrbitLimb => {
            // On the bisector of the edge between S's face and its +u neighbour, 30 km out,
            // looking along the edge: two faces meet at the limb against space (from above
            // the face centre the image was the map of shot 10 again; beauty review E3,
            // round 3).
            let diagonal = (along + n) * FRAC_1_SQRT_2;
            let eye = (along + n) * r + diagonal * 30_000.0 - side * (0.9 * r);
            let target = (along + n) * r + side * (0.15 * r);
            CubeCamera::look(eye, target - eye, diagonal, DVec3::ZERO, ROUTE_FOV_Y)
        }
        ShowView::OrbitCorner => {
            let diagonal = (along + n + side).normalize();
            // Far enough out for the whole hexagon of the three faces, looking at the centre
            // with the normal of S's face up on screen (from 60 km and 80 degrees down the
            // lower face was cut off; beauty review E3, round 3).
            let eye = diagonal * 68_000.0;
            CubeCamera::look(eye, -diagonal, n, DVec3::ZERO, ROUTE_FOV_Y)
        }
        ShowView::FarFaceEye { face: far } => {
            let (a, b) = land_near_centre(terrain, far);
            let (a, b) = clear_spot(terrain, far, a, b);
            view(
                terrain,
                above(terrain, far, a, b, EYE_HEIGHT_M),
                far.u_dir().as_dvec3(),
                3.0,
            )
        }
        ShowView::FarFaceAbove {
            face: far,
            height_m,
        } => view(
            terrain,
            above(terrain, far, 0.0, 0.0, height_m),
            far.u_dir().as_dvec3(),
            10.0,
        ),
        ShowView::Towers => view(
            terrain,
            above(terrain, face, s.a - 1_600.0, s.b, 300.0),
            along,
            5.0,
        ),
        ShowView::Route { route, time_s } => {
            time = Some(time_s);
            Route::build(route, terrain).camera(time_s)
        }
    };
    let sun = match (shot.sun, time) {
        (ShowSun::RouteClock, Some(t)) => SunAt::Clock(t),
        (ShowSun::RouteClock, None) => SunAt::Clock(0.0),
        (
            ShowSun::Local {
                elevation_deg,
                azimuth_deg,
            },
            _,
        ) => SunAt::Local {
            elevation_deg,
            azimuth_deg,
        },
        (
            ShowSun::Body {
                along: a,
                side: b,
                normal: c,
            },
            _,
        ) => SunAt::Direction(along * a + side * b + n * c),
    };
    ShowcaseCamera { camera, sun }
}

#[cfg(test)]
// The tests print what they measure.
#[allow(clippy::print_stdout)]
mod tests {
    use super::*;
    use crate::scene::cube::route::tests_support::heimat_terrain;

    #[test]
    fn the_showcase_has_twenty_named_shots_with_motion_pairs() {
        assert_eq!(SHOWCASE.len(), 20);
        let mut names: Vec<&str> = SHOWCASE.iter().map(|shot| shot.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 20, "names are unique");
        // The motion pairs are 1/30 s apart on their route.
        for (a, b) in [(16, 17), (18, 19)] {
            match (SHOWCASE[a].view, SHOWCASE[b].view) {
                (
                    ShowView::Route {
                        route: ra,
                        time_s: ta,
                    },
                    ShowView::Route {
                        route: rb,
                        time_s: tb,
                    },
                ) => {
                    assert_eq!(ra, rb);
                    assert!((tb - ta - 1.0 / 30.0).abs() < 1e-12);
                }
                other => panic!("shots {a} and {b} are not a motion pair: {other:?}"),
            }
        }
    }

    #[test]
    fn every_shot_resolves_to_a_camera_above_the_ground() {
        let terrain = heimat_terrain();
        for (index, shot) in SHOWCASE.iter().enumerate() {
            let resolved = resolve(shot, &terrain);
            let again = resolve(shot, &terrain);
            assert_eq!(resolved, again, "shot {index} is deterministic");
            let camera = resolved.camera;
            assert!(camera.position.is_finite(), "shot {index}");
            let height = terrain.height_above_ground(camera.position);
            assert!(
                height >= EYE_HEIGHT_M - 1e-6,
                "shot {index} `{}`: {height} m",
                shot.name
            );
            let up = terrain.up(camera.position);
            assert!(
                (camera.orientation * DVec3::Y).dot(up) > 0.0,
                "shot {index}"
            );
            println!(
                "showcase {index:>2} {:<12} eye ({:>9.1}, {:>9.1}, {:>9.1}) {:>8.1} m above the \
                 ground, sun {:?}",
                shot.name,
                camera.position.x,
                camera.position.y,
                camera.position.z,
                height,
                resolved.sun
            );
        }
    }
}
