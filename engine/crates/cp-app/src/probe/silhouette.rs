//! `cpe probe silhouette` (docs/STREAMING.md §8.7, gate A10 "bias probe"): how far the skyline
//! moves when the LOD bias changes across the hysteresis band.
//!
//! Twelve fixed cameras ([`cameras`]): four at eye level at S towards the horizons along `±u`
//! and `±v` (1–20 km away), four above S at 500 m, 2 km, 8 km and 15 km, two across cube edges
//! and two at the orbit limb. Each is settled at bias 1.15 and then at bias 1.00, both from a
//! cut of the roots alone (the camera first settles 1,000 km away and stays there for
//! [`RELAX_UPDATES`]), so that exactly the nodes whose `e` lies in `(1, 1.15]` at bias 1
//! switch: with the merge hysteresis a cut settled at 1.15 and refined at 1.00 equals one
//! settled at 1.00 directly. Both are rendered without temporal anti-aliasing and their depth
//! read back; per image column the distance between the two skylines as curves in the image
//! ([`skyline_distances`]; the row difference of one column counts a sideways step of a steep
//! silhouette, such as the limb of the cube, as its whole height and is reported as
//! `max_rows_px`); p50, p95 and max px per camera.
//!
//! **Bias 1.00 against 1.15 at every camera.** The probe's streamer runs with the hard caps
//! lifted to [`LIFTED_CAP`] (resident and in-frustum). With the binding caps of 5,500 and
//! 1,400, cp-stream's pressure levers raised the effective bias where the caps bound: the
//! cameras at 500 m and 2 km compared 1.158 with 1.158, and four others 1.15 with 1.05 or
//! 1.103 (acceptance of 29.11.); the levers also switch the skyline and silhouette gains off,
//! which the effective bias does not show. The caps are gate A2's subject, not the bias
//! probe's. A camera passes only when the effective bias at the end of its settles is exactly
//! 1.15 and 1.00 and the levers cannot have acted: no update from the far settle to the second
//! settle refused a split, and the most resident chunks stayed below [`LEVER_EARLY_FILL`] of
//! the admission limits (the levers step only on a refusal or above that fill).
//!
//! Every settle runs in Inline mode ([`Driver::settle_inline`]): it keeps the view's bias and
//! is a function of the frame index, so two runs of the probe measure the same cuts. A camera
//! whose cut does not settle within [`MAX_SETTLE_UPDATES`] does not pass.

use cp_core::face::Face;
use cp_core::math::DVec3;
use cp_render::debug_view::DebugView;
use cp_render::voxel::DepthImage;
use cp_stream::StreamConfig;

use crate::Failure;
use crate::bench::stream::{CubeSession, DiskCache, SessionOptions, header};
use crate::cli::ProbeArgs;
use crate::json::Json;
use crate::metrics::{sky_changes, skyline, skyline_distances, skyline_shifts};
use crate::probe::{Driver, InlineSettle, ProbeInfo};
use crate::scene::cube::{CubeCamera, CubeWorld, ROUTE_FOV_Y, SunAt};
use crate::stats::{Summary, nearest_rank};

/// The two biases of the probe: settled at the first, then refined at the second.
pub const BIASES: [f64; 2] = [1.15, 1.0];
/// Where the cut falls back to the roots (m from the centre).
pub const RESET_DISTANCE_M: f64 = 1.0e6;
/// The gate's limits per camera (px): p95 and max of the skyline distance.
pub const P95_LIMIT_PX: f64 = 6.0;
/// See [`P95_LIMIT_PX`].
pub const MAX_LIMIT_PX: f64 = 12.0;
/// Most stream updates of one settle (60 s of the frame clock).
pub const MAX_SETTLE_UPDATES: u32 = crate::probe::MAX_SETTLE_UPDATES;
/// Updates at the far camera after its cut has settled (8 s of the frame clock), so that every
/// camera starts from the same state.
pub const RELAX_UPDATES: u32 = 480;
/// The probe's hard caps of resident and in-frustum chunks (four times cp-stream's 5,500):
/// the uncapped cut at bias 1.00 holds at most about 4,400 drawn leaves (gate A17), far below
/// [`LEVER_EARLY_FILL`] of the admission limit.
pub const LIFTED_CAP: u32 = 22_000;
/// The fill of the admission limits from which cp-stream's pressure levers step without a
/// refusal (`select.rs`, `LEVER_EARLY_FILL`; a recorded deviation of §7.5 there).
pub const LEVER_EARLY_FILL: f64 = 0.95;
/// How exactly an effective bias must equal the asked one.
pub const BIAS_TOLERANCE: f64 = 1.0e-9;

/// The probe's streamer settings: cp-stream's defaults with the caps at [`LIFTED_CAP`].
pub fn lift_caps(config: &mut StreamConfig) {
    config.max_resident = LIFTED_CAP;
    config.max_in_frustum = LIFTED_CAP;
}

/// A camera at `eye` looking towards `heading`, `pitch_deg` below the horizon of the local up.
fn look(world: &CubeWorld, eye: DVec3, heading: DVec3, pitch_deg: f64) -> CubeCamera {
    let up = world.up_at(eye);
    let horizontal = (heading - up * heading.dot(up))
        .try_normalize()
        .unwrap_or_else(|| up.any_orthonormal_vector());
    let (sin, cos) = (-pitch_deg).to_radians().sin_cos();
    CubeCamera::look(
        eye,
        horizontal * cos + up * sin,
        up,
        DVec3::ZERO,
        ROUTE_FOV_Y,
    )
}

/// The body point `height` m above the ground (or water) of the column at `(a, b)` of `face`.
fn above(world: &CubeWorld, face: Face, a: f64, b: f64, height: f64) -> DVec3 {
    let terrain = world.terrain();
    let (a, b) = (terrain.column_centre(a), terrain.column_centre(b));
    terrain.chart_point(face, a, b, terrain.ground_top(face, a, b) + height)
}

/// The twelve cameras of the probe, named.
#[must_use]
pub fn cameras(world: &CubeWorld) -> Vec<(&'static str, CubeCamera)> {
    let terrain = world.terrain();
    let s = terrain.start;
    let r = terrain.half_edge;
    let (u, v, n) = (
        s.face.u_dir().as_dvec3(),
        s.face.v_dir().as_dvec3(),
        s.face.normal().as_dvec3(),
    );
    let eye = terrain.eye(&s);
    let mut out = vec![
        ("eye +u", look(world, eye, u, 0.0)),
        ("eye -u", look(world, eye, -u, 0.0)),
        ("eye +v", look(world, eye, v, 0.0)),
        ("eye -v", look(world, eye, -v, 0.0)),
    ];
    for (name, height, pitch) in [
        ("500 m", 500.0, 3.0),
        ("2 km", 2_000.0, 8.0),
        ("8 km", 8_000.0, 20.0),
        ("15 km", 15_000.0, 30.0),
    ] {
        out.push((
            name,
            look(world, above(world, s.face, s.a, s.b, height), u, pitch),
        ));
    }
    out.push((
        "across +u edge",
        look(world, above(world, s.face, r - 1_000.0, s.b, 100.0), u, 5.0),
    ));
    out.push((
        "across +v edge",
        look(
            world,
            above(world, s.face, s.a, r - 2_000.0, 300.0),
            v,
            10.0,
        ),
    ));
    out.push(("limb +u", look(world, n * 40_000.0, u, 35.0)));
    out.push(("limb +v", look(world, n * 40_000.0, v, 35.0)));
    out
}

/// What one camera showed.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraMeasure {
    /// The camera's name.
    pub name: &'static str,
    /// Skyline distance per column with geometry in both images (px): the distance between
    /// the two skylines as curves ([`skyline_distances`]).
    pub shifts: Vec<f64>,
    /// The largest row difference of one column (px), reported beside the distance.
    pub max_rows: f64,
    /// Pixels that change between sky and geometry.
    pub sky_changes: usize,
    /// Chunks resident at each bias.
    pub resident: [u32; 2],
    /// Whether the cut settled at each bias.
    pub settled: [bool; 2],
    /// Stream updates of the settle at each bias.
    pub updates: [u32; 2],
    /// The Primary view's effective bias at the end of each settle: the view's, or cp-stream's
    /// pressure bias where it is higher.
    pub effective_bias: [f64; 2],
    /// Updates from the far settle to the end of the second settle in which a split was
    /// refused (a lever condition).
    pub budget_limited: u32,
    /// The most resident chunks over those updates over the smaller admission limit
    /// (`select_fill` times the smaller cap): an upper bound of every fill the levers read,
    /// since neither the in-frustum count nor a turn probe exceeds the resident chunks.
    pub fill_bound: f64,
}

impl CameraMeasure {
    /// p50, p95 and max of the skyline distance (px); 0 without columns.
    #[must_use]
    pub fn percentiles(&self) -> (f64, f64, f64) {
        let mut sorted = self.shifts.clone();
        sorted.sort_by(f64::total_cmp);
        (
            nearest_rank(&sorted, 50.0),
            nearest_rank(&sorted, 95.0),
            sorted.last().copied().unwrap_or(0.0),
        )
    }

    /// Whether the settles compared bias 1.15 with 1.00 with the gains on: the effective
    /// biases are the asked ones and the levers cannot have acted.
    #[must_use]
    pub fn compares_the_biases(&self) -> bool {
        let exact = self
            .effective_bias
            .iter()
            .zip(BIASES)
            .all(|(&effective, asked)| (effective - asked).abs() <= BIAS_TOLERANCE);
        exact && self.budget_limited == 0 && self.fill_bound < LEVER_EARLY_FILL
    }

    /// Whether the camera keeps the gate's limits, both cuts settled at the asked biases.
    #[must_use]
    pub fn passes(&self) -> bool {
        let (_, p95, max) = self.percentiles();
        self.settled == [true, true]
            && self.compares_the_biases()
            && p95 <= P95_LIMIT_PX
            && max <= MAX_LIMIT_PX
    }
}

/// Compares the depth images of the two biases.
#[must_use]
pub fn compare(name: &'static str, first: &DepthImage, second: &DepthImage) -> CameraMeasure {
    let a = skyline(&first.depth, first.width, first.height);
    let b = skyline(&second.depth, second.width, second.height);
    CameraMeasure {
        name,
        shifts: skyline_distances(&a, &b, first.height)
            .into_iter()
            .flatten()
            .collect(),
        max_rows: skyline_shifts(&a, &b)
            .into_iter()
            .max()
            .map_or(0.0, f64::from),
        sky_changes: sky_changes(&first.depth, &second.depth),
        resident: [0, 0],
        settled: [true, true],
        updates: [0, 0],
        effective_bias: BIASES,
        budget_limited: 0,
        fill_bound: 0.0,
    }
}

/// Settles `camera` at `bias` (Inline mode) and returns its depth.
fn settled_depth(
    driver: &mut Driver,
    session: &mut CubeSession,
    camera: &CubeCamera,
    bias: f64,
) -> Result<(DepthImage, InlineSettle), Failure> {
    let size = session.size();
    driver.lod_bias = bias;
    let settled = driver.settle_inline(
        &mut session.world,
        &mut session.renderer,
        &session.gpu,
        camera,
        size,
        MAX_SETTLE_UPDATES,
    );
    session.renderer.request_depth_readback();
    session.render(camera, SunAt::Clock(0.0))?;
    let depth = session
        .renderer
        .take_depth(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the depth back: {error}")))?
        .ok_or_else(|| Failure::new("the renderer read no depth back"))?;
    Ok((depth, settled))
}

/// Measures one camera: back to the roots, then settled at both biases.
///
/// # Errors
/// A [`Failure`] when a frame cannot be rendered or its depth read back.
pub fn measure_camera(
    driver: &mut Driver,
    session: &mut CubeSession,
    far: &CubeCamera,
    name: &'static str,
    camera: &CubeCamera,
) -> Result<CameraMeasure, Failure> {
    let size = session.size();
    driver.lod_bias = 1.0;
    let at_far = driver.settle_inline(
        &mut session.world,
        &mut session.renderer,
        &session.gpu,
        far,
        size,
        MAX_SETTLE_UPDATES,
    );
    let (mut resident_max, mut budget_limited) = (at_far.resident_max, at_far.budget_limited);
    for _ in 0..RELAX_UPDATES {
        let report = driver.frame(&mut session.world, &mut session.renderer, far, size);
        resident_max = resident_max.max(report.resident);
        budget_limited += u32::from(report.budget_limited);
        session.renderer.scene_mut().flush_all_uploads(&session.gpu);
    }
    let (first, at_first) = settled_depth(driver, session, camera, BIASES[0])?;
    let (second, at_second) = settled_depth(driver, session, camera, BIASES[1])?;
    let config = session.world.streamer().config();
    let limit = config.select_fill * f64::from(config.max_resident.min(config.max_in_frustum));
    let mut measure = compare(name, &first, &second);
    measure.resident = [at_first.last.resident, at_second.last.resident];
    measure.settled = [at_first.settled, at_second.settled];
    measure.updates = [at_first.updates, at_second.updates];
    measure.effective_bias = [at_first.last.bias, at_second.last.bias];
    measure.budget_limited = budget_limited + at_first.budget_limited + at_second.budget_limited;
    measure.fill_bound = f64::from(
        resident_max
            .max(at_first.resident_max)
            .max(at_second.resident_max),
    ) / limit.max(1.0);
    Ok(measure)
}

/// The camera every measurement starts from: 1,000 km from the centre, where the cut falls
/// back to the roots.
#[must_use]
pub fn far_camera() -> CubeCamera {
    let eye = DVec3::new(0.0, 0.0, RESET_DISTANCE_M);
    CubeCamera::look(eye, -eye, DVec3::Y, DVec3::ZERO, ROUTE_FOV_Y)
}

/// Measures every camera of [`cameras`] in `session`.
///
/// # Errors
/// A [`Failure`] when a camera does not settle or a frame cannot be rendered.
pub fn measure(session: &mut CubeSession) -> Result<Vec<CameraMeasure>, Failure> {
    let mut driver = Driver::new(&session.world);
    let far = far_camera();
    let mut out = Vec::new();
    let mut outcome = Ok(());
    for (name, camera) in cameras(&session.world) {
        let measured = measure_camera(&mut driver, session, &far, name, &camera);
        match measured {
            Ok(measure) => out.push(measure),
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    driver.shutdown(&mut session.world, &mut session.renderer);
    outcome.map(|()| out)
}

/// The report section of `measures`.
#[must_use]
pub fn cameras_json(measures: &[CameraMeasure]) -> Json {
    Json::Array(
        measures
            .iter()
            .map(|m| {
                let (p50, p95, max) = m.percentiles();
                Json::object()
                    .with("name", m.name)
                    .with("columns", m.shifts.len())
                    .with("p50_px", p50)
                    .with("p95_px", p95)
                    .with("max_px", max)
                    .with("max_rows_px", m.max_rows)
                    .with("sky_changes", m.sky_changes)
                    .with(
                        "resident",
                        vec![Json::from(m.resident[0]), Json::from(m.resident[1])],
                    )
                    .with(
                        "settled",
                        vec![Json::from(m.settled[0]), Json::from(m.settled[1])],
                    )
                    .with(
                        "updates",
                        vec![Json::from(m.updates[0]), Json::from(m.updates[1])],
                    )
                    .with(
                        "effective_bias",
                        vec![
                            Json::from(m.effective_bias[0]),
                            Json::from(m.effective_bias[1]),
                        ],
                    )
                    .with("budget_limited_updates", m.budget_limited)
                    .with("fill_bound", m.fill_bound)
                    .with("compares_the_biases", m.compares_the_biases())
                    .with("passes", m.passes())
            })
            .collect(),
    )
}

/// The session of the probe: no temporal anti-aliasing, Hi-Z off, no disk cache, the caps
/// lifted ([`lift_caps`]).
///
/// # Errors
/// Those of [`CubeSession::open_configured`].
pub fn open_session(
    width: u32,
    height: u32,
    generator: Option<crate::scene::generators::CubeGenerator>,
) -> Result<CubeSession, Failure> {
    CubeSession::open_configured(
        &SessionOptions {
            width,
            height,
            path: None,
            hiz: Some(false),
            temporal_aa: false,
            generator,
            disk: DiskCache::Off,
            view: DebugView::Off,
        },
        true,
        lift_caps,
    )
}

/// Runs the silhouette probe of `args`.
///
/// # Errors
/// A [`Failure`] for GPU or world problems.
pub fn run(args: &ProbeArgs) -> Result<ProbeInfo, Failure> {
    let mut session = open_session(args.width, args.height, args.generator)?;
    let started = std::time::Instant::now();
    let measured = measure(&mut session);
    let method = "12 fixed cameras, each settled in Inline mode (reproducible, the view's bias \
                  kept) from a cut of the roots at LOD bias 1.15 and then at 1.00 (the nodes of \
                  the hysteresis band switch), rendered without temporal anti-aliasing; the \
                  probe's streamer has the hard caps lifted to 22,000 resident and in-frustum \
                  chunks, so that neither admission nor the pressure levers act; per image \
                  column the distance between the skylines of the two depth images as curves \
                  in the image (columns with geometry in both; max_rows_px is the largest row \
                  difference of one column, which counts a sideways step of a steep silhouette \
                  as its whole height); a camera passes only with both cuts settled at the \
                  effective biases 1.15 and 1.00, no refused split and every fill below 0.95 \
                  (compares_the_biases)";
    let report = header(&session, "probe-silhouette", None, method).with("probe", "silhouette");
    session.close()?;
    let measures = measured?;
    let all: Vec<f64> = measures
        .iter()
        .flat_map(|m| m.shifts.iter().copied())
        .collect();
    let summary = Summary::of(&all);
    let comparing = measures.iter().filter(|m| m.compares_the_biases()).count();
    let report = report
        .with("biases", vec![Json::from(BIASES[0]), Json::from(BIASES[1])])
        .with("caps", LIFTED_CAP)
        .with("cameras", cameras_json(&measures))
        .with(
            "summary",
            Json::object()
                .with("cameras", measures.len())
                .with("cameras_comparing_the_biases", comparing)
                .with(
                    "cameras_passing",
                    measures.iter().filter(|m| m.passes()).count(),
                )
                .with("p95_px", summary.p95)
                .with("max_px", summary.max)
                .with("p95_limit_px", P95_LIMIT_PX)
                .with("max_limit_px", MAX_LIMIT_PX),
        )
        .with("wall_seconds", started.elapsed().as_secs_f64());
    let mut lines: Vec<String> = measures
        .iter()
        .map(|m| {
            let (p50, p95, max) = m.percentiles();
            format!(
                "silhouette `{}`: {} columns, p50 {p50:.0} px, p95 {p95:.0} px, max {max:.0} px, \
                 {} sky-change pixels, resident {} / {}, {} / {} updates, effective bias {:.3} / \
                 {:.3}, {} refusing updates, fill bound {:.2}{}{}{}",
                m.name,
                m.shifts.len(),
                m.sky_changes,
                m.resident[0],
                m.resident[1],
                m.updates[0],
                m.updates[1],
                m.effective_bias[0],
                m.effective_bias[1],
                m.budget_limited,
                m.fill_bound,
                if m.settled == [true, true] {
                    ""
                } else {
                    " (NOT settled)"
                },
                if m.compares_the_biases() {
                    ""
                } else {
                    " (NOT 1.15 against 1.00)"
                },
                if m.passes() { "" } else { "  FAILS" }
            )
        })
        .collect();
    lines.push(format!(
        "silhouette: {comparing} of {} cameras compare bias 1.15 with 1.00; {} of them within \
         p95 <= {P95_LIMIT_PX} px and max <= {MAX_LIMIT_PX} px",
        measures.len(),
        measures.iter().filter(|m| m.passes()).count(),
    ));
    Ok(ProbeInfo {
        report,
        lines,
        path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a GPU adapter: two sessions measure the probe's first camera (`eye +u`) alike: the
    /// same cuts after the same number of updates and the same skyline distances, at the
    /// asked biases. In Settle mode its resident chunks and its distances changed from run to
    /// run.
    #[test]
    // The test prints what it measured.
    #[allow(clippy::print_stdout)]
    fn the_bias_probe_measures_reproducibly() {
        use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
        match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(_) => {}
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("the_bias_probe_measures_reproducibly: skipped: {error}");
                return;
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        }
        let measure_once = || {
            let mut session = open_session(1920, 1080, None).expect("a session");
            let mut driver = Driver::new(&session.world);
            let (name, camera) = cameras(&session.world)
                .into_iter()
                .next()
                .expect("a camera");
            let measured = measure_camera(&mut driver, &mut session, &far_camera(), name, &camera);
            driver.shutdown(&mut session.world, &mut session.renderer);
            session.close().expect("the session closes");
            measured.expect("the camera is measured")
        };
        let first = measure_once();
        let second = measure_once();
        let (p50, p95, max) = first.percentiles();
        println!(
            "silhouette `{}` twice: resident {:?}, updates {:?}, settled {:?}, effective bias \
             {:?}, refusing updates {}, fill bound {:.3}, p50 {p50} / p95 {p95} / max {max} px",
            first.name,
            first.resident,
            first.updates,
            first.settled,
            first.effective_bias,
            first.budget_limited,
            first.fill_bound
        );
        assert_eq!(first, second);
        assert!(!first.shifts.is_empty());
        assert!(first.compares_the_biases(), "{first:?}");
    }

    fn depth(width: u32, height: u32, top: impl Fn(u32) -> u32) -> DepthImage {
        DepthImage {
            width,
            height,
            depth: (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| if y >= top(x) { 0.01 } else { 0.0 })
                .collect(),
        }
    }

    #[test]
    fn the_bias_probe_measures_the_skyline_distance_per_column() {
        let first = depth(100, 50, |x| 20 + x / 25);
        // One column jumps by 14 rows, five by 7, the rest by 1.
        let second = depth(100, 50, |x| {
            let shift = match x {
                0 => 14,
                1..=5 => 7,
                _ => 1,
            };
            20 + x / 25 + shift
        });
        let measure = compare("test", &first, &second);
        assert_eq!(measure.shifts.len(), 100);
        let (p50, p95, max) = measure.percentiles();
        assert_eq!((p50, p95, max), (1.0, 7.0, 14.0));
        assert!(
            !measure.passes(),
            "p95 7 px and max 14 px exceed 6 px and 12 px"
        );
        let calm = compare("calm", &first, &depth(100, 50, |x| 22 + x / 25));
        assert_eq!(calm.percentiles(), (2.0, 2.0, 2.0));
        assert!(calm.passes());
        let json = cameras_json(std::slice::from_ref(&calm));
        assert_eq!(json.at("0.max_px").and_then(Json::as_f64), Some(2.0));
        assert_eq!(json.at("0.passes").and_then(Json::as_bool), Some(true));
        // A camera whose levers raised the bias compares nothing, however calm its skyline:
        // the acceptance of 29.11. had 1.158 against 1.158 at 500 m.
        let pressed = CameraMeasure {
            effective_bias: [1.158, 1.158],
            ..calm.clone()
        };
        assert!(!pressed.compares_the_biases() && !pressed.passes());
        let relaxing = CameraMeasure {
            effective_bias: [1.15, 1.05],
            ..calm.clone()
        };
        assert!(!relaxing.passes());
        // Refused splits or a fill at which the levers step early fail it as well.
        let refused = CameraMeasure {
            budget_limited: 1,
            ..calm.clone()
        };
        assert!(!refused.passes());
        let full = CameraMeasure {
            fill_bound: 0.96,
            ..calm.clone()
        };
        assert!(!full.passes());
        assert!(
            CameraMeasure {
                fill_bound: 0.3,
                ..calm
            }
            .passes()
        );
    }

    #[test]
    fn the_probe_lifts_both_caps() {
        let mut config = StreamConfig::default();
        lift_caps(&mut config);
        assert_eq!(
            (config.max_resident, config.max_in_frustum),
            (LIFTED_CAP, LIFTED_CAP)
        );
        assert!(config.validate().is_ok());
        // The uncapped cut at bias 1.00 (A17: at most 4,400 drawn leaves) stays far below the
        // fill at which the levers step early.
        let limit = config.select_fill * f64::from(LIFTED_CAP);
        assert!(4_400.0 / limit < 0.5 * LEVER_EARLY_FILL);
    }
}
