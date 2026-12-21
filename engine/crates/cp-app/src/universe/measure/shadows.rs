//! Offline shadow stability from the same raw visibility field as the lighting pass.
use super::{Json, RouteSample, SIZE, Session, Settings, UniverseFrameReport, failure};
use crate::{
    Failure,
    universe::{UniverseCamera, camera::look, light, options::E5Shot, showcase},
};
use cp_core::{
    det,
    math::{DVec3, Vec3},
};
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::collections::BTreeMap;

const FRAMES: u32 = 64;
/// G3's limit for the standard deviation of a cell outside the penumbra.
const LIMIT: f64 = 2. / 255.;
type Cell = [i64; 3];

// The readback contains the selected light's visibility but no caster ID.
// Verify the raster switch against the inputs to ShadowMaps, never against
// the brightness of a night image alone.
struct Caster {
    sun_sine: f32,
    reflector_sine: f32,
    live_reflector: bool,
    kiesel: bool,
}

impl Caster {
    fn moon(&self) -> bool {
        self.sun_sine < -0.034_899_496 && self.live_reflector && self.reflector_sine > 0.
    }

    fn from_frame(
        session: &Session,
        sample: &RouteSample,
        report: &UniverseFrameReport,
        camera: UniverseCamera,
    ) -> Result<Self, Failure> {
        let sys = session.scene.system();
        let home = session.scene.world.home;
        let frames = sys.frames_at(report.time);
        let gain = session
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing shadow frame layers"))?
            .3;
        let frame = light::calculate_e5(
            &session.scene.world,
            light::LightInput {
                frames: &frames,
                camera,
                env: report.environment,
                mode: &sample.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: gain.into(),
                dt: 0.,
                isolate: None,
                perception: true,
            },
            session.scene.layers.as_ref().map(|layers| &layers.haze),
            &mut 0.,
        );
        let [active, slots, _, map] = frame.data.header;
        let record = &frame.data.lights[0];
        let [x, y, z, _] = record.shine_dir;
        let reflector = Vec3::new(x, y, z);
        let sun_sine = frame.lighting.sun_direction.dot(frame.lighting.up);
        let reflector_sine = reflector.dot(frame.lighting.up);
        let flux = &record.shine_rgb[..3];
        if active != 1
            || slots & 1 == 0
            || map != 0
            || !sun_sine.is_finite()
            || !reflector_sine.is_finite()
            || flux.iter().any(|v| !v.is_finite())
        {
            return Err(failure("invalid shadow light record"));
        }
        // The planetshine slot is selected at the body centre, not at the eye.
        // Match the exact f32 upload direction, with no angular tolerance.
        let kiesel = sys.find("cubeplanet:kiesel").is_some_and(|id| {
            let body = frames[home.index()];
            sys.sky_objects(&frames, body.position, Some(home))
                .into_iter()
                .any(|o| o.body == id && body.direction_to_body(o.direction).as_vec3() == reflector)
        });
        Ok(Self {
            sun_sine,
            reflector_sine,
            kiesel,
            live_reflector: flux.iter().any(|&v| v > 0.),
        })
    }
}

// Full leaf occlusion is fractional even away from a penumbra. Mirror
// e5_foliage_visibility, the eight PCF taps and the R8 contact mask, then
// compare integer codes at the actual UNORM16 readback precision.
fn leaf_codes(sine: f32) -> [u16; 2] {
    let x = det::clamp((sine - 0.05) / (0.4 - 0.05), 0., 1.);
    let fraction = x * x * (3. - 2. * x);
    let leaf = 0.04 * (1. - fraction) + 0.2 * fraction;
    let mut pcf = 1.;
    for _ in 0..8 {
        pcf -= (1. - leaf) * 0.125;
    }
    [
        (pcf * 65535.).round() as u16,
        (leaf * 255.).round() as u16 * 257,
    ]
}

// Retain per-cell extrema for diagnostics, never the individual images.
// The measured mean and variance continue to use the original f64 values.
#[derive(Clone, Copy, Default)]
struct Span([f32; 2]);

impl Span {
    fn include(&mut self, value: f32, first: bool) {
        if first || value < self.0[0] {
            self.0[0] = value;
        }
        if first || value > self.0[1] {
            self.0[1] = value;
        }
    }

    fn report(self) -> Vec<Json> {
        self.0.map(Json::from).to_vec()
    }
}

#[derive(Clone, Copy, Default)]
struct Observation {
    sum: f64,
    count: u32,
    partial: bool,
    beyond_range: bool,
    visibility: Span,
    shadowed: u32,
    blocked: u32,
    lit: u32,
    leaf_codes: u32,
    partial_pixels: u32,
    screen: [Span; 2],
    depth: Span,
    distance_squared: Span,
    offset: [Span; 3],
}

impl Observation {
    fn mean(&self) -> f64 {
        self.sum / f64::from(self.count)
    }

    fn locate(&mut self, pixel: [u32; 2], z: f32, ray: DVec3, point: DVec3, key: Cell) {
        let first = self.count == 1;
        for (span, coord) in self.screen.iter_mut().zip(pixel) {
            span.include(coord as f32, first);
        }
        self.depth.include(z, first);
        self.distance_squared
            .include(ray.length_squared() as f32, first);
        for (axis, span) in self.offset.iter_mut().enumerate() {
            span.include((point[axis] - key[axis] as f64 * 0.25) as f32, first);
        }
    }

    fn report(&self, series: &Series) -> Json {
        let pixels = f64::from(self.count);
        let frame_weight = 1. / f64::from(series.count);
        let delta = self.mean() - series.mean;
        let share = if series.m2 > 0. {
            delta * delta / series.m2
        } else {
            0.
        };
        Json::object()
            .with("pixels", self.count)
            .with("mean_visibility", self.mean())
            .with("visibility", self.visibility.report())
            .with("shadow_fraction", f64::from(self.shadowed) / pixels)
            .with("zero_visibility_pixels", self.blocked)
            .with("full_visibility_pixels", self.lit)
            .with("leaf_code_pixels", self.leaf_codes)
            .with("partial_pixels", self.partial_pixels)
            .with("beyond_range", self.beyond_range)
            .with("output_x_px", self.screen[0].report())
            .with("output_y_px", self.screen[1].report())
            .with("axial_m", self.depth.report())
            .with(
                "distance_m",
                Span(self.distance_squared.0.map(f32::sqrt)).report(),
            )
            .with("offset_x_m", self.offset[0].report())
            .with("offset_y_m", self.offset[1].report())
            .with("offset_z_m", self.offset[2].report())
            .with("frame_weight", frame_weight)
            .with("pixel_weight", frame_weight / pixels)
            .with("variance_share", share)
    }
}

/// Edges in metres of the squares around a cell's centre that the sampling diagnosis compares.
const EDGES: [f64; 3] = [0.25, 0.0625, 0.015_625];

// One frame's visibility sum and pixel count per edge. The squares share their centre.
#[derive(Clone, Copy, Default)]
struct Nested([(f64, u32); EDGES.len()]);

impl Nested {
    fn add(&mut self, point: DVec3, key: Cell, up: DVec3, v: f64) {
        let centre = DVec3::from_array(key.map(|c| (c as f64 + 0.5) * 0.25));
        let offset = point - centre;
        let reach = (offset - up * offset.dot(up)).abs().max_element();
        for ((sum, count), edge) in self.0.iter_mut().zip(EDGES) {
            if reach <= edge / 2. {
                *sum += v;
                *count += 1;
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Track {
    count: u32,
    mean: f64,
    m2: f64,
}

impl Track {
    fn push(&mut self, value: f64) {
        self.count += 1;
        let delta = value - self.mean;
        self.mean += delta / f64::from(self.count);
        self.m2 += delta * (value - self.mean);
    }
}

/// Report-only split of the scatter. Frames sample a cell at different points. Shrinking the
/// sampled square around one fixed centre removes the scatter caused by that and leaves what
/// the renderer itself changes at an unchanged point. No verdict uses these numbers.
#[derive(Default)]
struct Sampling(BTreeMap<Cell, [Track; EDGES.len()]>);

impl Sampling {
    const MIN_OBSERVATIONS: u32 = 8;

    fn push(&mut self, frame: &BTreeMap<Cell, Nested>) {
        for (&key, nested) in frame {
            let tracks = self.0.entry(key).or_default();
            for (track, (sum, count)) in tracks.iter_mut().zip(nested.0) {
                if count > 0 {
                    track.push(sum / f64::from(count));
                }
            }
        }
    }

    /// Standard deviations per edge, ascending, over the same cells for every edge.
    fn scatter(&self) -> [Vec<f64>; EDGES.len()] {
        std::array::from_fn(|i| {
            let mut sd: Vec<_> = self
                .0
                .values()
                .filter(|t| t.iter().all(|t| t.count >= Self::MIN_OBSERVATIONS))
                .map(|t| (t[i].m2 / f64::from(t[i].count)).sqrt())
                .collect();
            sd.sort_by(f64::total_cmp);
            sd
        })
    }

    fn report(&self) -> Json {
        let edges = self.scatter().into_iter().zip(EDGES).map(|(sd, edge)| {
            let n = sd.len() as f64;
            let over = sd.iter().filter(|&&v| v > LIMIT).count();
            let number = |v: f64| if sd.is_empty() { Json::Null } else { v.into() };
            let quantile = |f: f64| sd.get(((n - 1.) * f) as usize).copied().unwrap_or(0.);
            Json::object()
                .with("edge_m", edge)
                .with("cells", sd.len())
                .with(
                    "rms_std",
                    number((sd.iter().map(|v| v * v).sum::<f64>() / n).sqrt()),
                )
                .with("median_std", number(quantile(0.5)))
                .with("p99_std", number(quantile(0.99)))
                .with("maximum_std", number(quantile(1.)))
                .with("share_over_limit", number(over as f64 / n))
        });
        Json::object()
            .with("scope", "Diagnosis only. Squares around the cell centre, the same cells for every edge, penumbrae included.")
            .with("min_observations", Self::MIN_OBSERVATIONS)
            .with("edges", edges.collect::<Vec<_>>())
    }
}

#[derive(Default)]
struct Grid(BTreeMap<Cell, Observation>, BTreeMap<Cell, Nested>);

impl Grid {
    fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, key: Cell, v: f64, in_range: bool, leaf: [u16; 2]) -> &mut Observation {
        let o = self.0.entry(key).or_default();
        o.count += 1;
        if !(0. ..=1.).contains(&v) {
            // Invalid pixels cannot be repaired by averaging with valid ones.
            o.sum = f64::NAN;
            return o;
        }
        o.sum += v;
        o.beyond_range |= !in_range;
        let fractional = v > 0. && v < 1.;
        let is_leaf_code = fractional && leaf.contains(&((v * 65535.).round() as u16));
        let partial = in_range && fractional && !is_leaf_code;
        o.partial |= partial;
        o.visibility.include(v as f32, o.count == 1);
        o.shadowed += u32::from(v < 0.5);
        o.blocked += u32::from(v == 0.);
        o.lit += u32::from(v == 1.);
        o.leaf_codes += u32::from(is_leaf_code);
        o.partial_pixels += u32::from(partial);
        o
    }

    fn valid(&self) -> bool {
        !self.0.is_empty() && self.0.values().all(|o| (0. ..=1.).contains(&o.mean()))
    }
}

fn ndc(index: u32, input: u32, output: u32, delta: i8) -> f64 {
    let centre = (u64::from(index) * 2 + 1) * u64::from(input) / (u64::from(output) * 2);
    (centre as f64 + f64::from(delta) + 0.5) * 2. / f64::from(input) - 1.
}

// The renderer selects cascades by the distance from the eye, not by the
// depth along the camera axis (e5_shadow_layer). `ray` runs from the eye to
// the receiver.
fn in_shadow_range(ray: DVec3, range: f32) -> bool {
    ray.length() <= f64::from(range)
}

// Project the actual jittered G-buffer samples. A native output pixel may
// correspond to a source pixel in a smaller or larger render target.
fn capture(session: &mut Session, sample: &RouteSample) -> Result<(Grid, Caster), Failure> {
    session
        .renderer
        .request_light_readback(&session.gpu)
        .map_err(failure)?;
    let report = session.frame(sample.clone())?;
    session.wait()?;
    let data = session
        .renderer
        .take_light_readback(&session.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing shadow visibility and depth"))?;
    let home = session.scene.world.home;
    if report.frame != RefFrame::Body(home) || report.environment != Some(home) {
        return Err(failure("shadow probe needs the home body's fixed frame"));
    }
    let camera = super::lighting::displayed(session, sample, &report)?;
    let caster = Caster::from_frame(session, sample, &report, camera)?;
    let leaf = leaf_codes(if caster.moon() {
        caster.reflector_sine
    } else {
        caster.sun_sine
    });
    let range = session.renderer.render_settings().shadow_range_m;
    let up = session.scene.system().gravity(home).up(camera.position);
    let camera = camera.render();
    let projection = camera.projection(SIZE.0 as f32 / SIZE.1 as f32);
    let (width, height) = data.render_size;
    let pixels = (SIZE.0 * SIZE.1) as usize;
    if width == 0
        || height == 0
        || !data.jitter.iter().all(|v| v.is_finite())
        || [
            data.depth_m.len(),
            data.normal.len(),
            data.ground.len(),
            data.slot.len(),
            data.shadow.len(),
            data.render_delta.len(),
        ]
        .into_iter()
        .any(|n| n != pixels)
    {
        return Err(failure("incomplete shadow inspection"));
    }
    let mut cells = Grid::new();
    let step_x = camera.orientation * DVec3::X / f64::from(projection.x_axis.x);
    let step_y = camera.orientation * DVec3::Y / f64::from(projection.y_axis.y);
    let forward = camera.orientation * DVec3::NEG_Z;
    for (i, &z) in data.depth_m.iter().enumerate() {
        if z <= 0. || !data.ground[i] || data.slot[i] != 0 {
            continue;
        }
        let n = DVec3::from_array(data.normal[i].map(f64::from));
        if !n.is_finite() {
            return Err(failure("invalid shadow ground normal"));
        }
        if n.dot(up) < 0.5 {
            continue;
        }
        let [dx, dy] = data.render_delta[i];
        let x = ndc(i as u32 % SIZE.0, width, SIZE.0, dx) - f64::from(data.jitter[0]);
        let y = -ndc(i as u32 / SIZE.0, height, SIZE.1, dy) - f64::from(data.jitter[1]);
        let ray = (forward + x * step_x + y * step_y) * f64::from(z);
        let position = camera.position + ray;
        if !position.is_finite() {
            return Err(failure("invalid shadow receiver position"));
        }
        // A 1 mm inward offset disambiguates sample centres exactly on a
        // horizontal voxel boundary. The 25 cm grid stays fixed in body space.
        let point = position - 0.001 * up;
        let key = cell(point);
        let pixel = [i as u32 % SIZE.0, i as u32 / SIZE.0];
        let visibility = f64::from(data.shadow[i]);
        cells
            .add(key, visibility, in_shadow_range(ray, range), leaf)
            .locate(pixel, z, ray, point, key);
        cells
            .1
            .entry(key)
            .or_default()
            .add(point, key, up, visibility);
    }
    if !cells.valid() {
        return Err(failure("missing or invalid shadow ground cells"));
    }
    Ok((cells, caster))
}

// Both endpoints must be part of the 64 measured images. The warm-up is
// not an observation of the starting pose.
fn motion_fraction(i: u32) -> f64 {
    f64::from(i) / f64::from(FRAMES - 1)
}

fn measure_motion(
    session: &mut Session,
    start: &RouteSample,
    up: DVec3,
    yaw: bool,
) -> Result<Score, Failure> {
    session.settle(start)?;
    session.warm(start, 32)?;
    let mut series = Motion::default();
    let dir = start.camera.orientation * DVec3::NEG_Z;
    let right = start.camera.orientation * DVec3::X;
    for i in 0..FRAMES {
        let f = motion_fraction(i);
        let mut sample = start.clone();
        if yaw && i != 0 {
            let (sin, cos) = det::sin_cos(f * 40f64.to_radians());
            sample.camera.orientation = look(
                dir * cos + up.cross(dir) * sin + up * up.dot(dir) * (1. - cos),
                up,
            );
        } else if !yaw {
            sample.camera.position += right * (2. * f);
        }
        series.push(&capture(session, &sample)?.0);
    }
    series
        .score()
        .ok_or_else(|| failure("incomplete motion or no repeated ground cell outside the penumbra"))
}

pub(super) fn probe(settings: Settings, pack: super::Pack) -> Result<Json, Failure> {
    let setup = super::Setup::e5(settings, pack);
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    let near = showcase::resolve_e5(&mut session.scene, &session.engine, E5Shot::ShadowNear)?.first;
    let over = showcase::resolve_e5(&mut session.scene, &session.engine, E5Shot::ShadowOver)?.first;
    let night = showcase::resolve_e5(&mut session.scene, &session.engine, E5Shot::Night)?.first;
    let up = session
        .scene
        .system()
        .gravity(session.scene.world.home)
        .up(near.camera.position);
    let mut fixed = |pose: &RouteSample| {
        session.settle(pose)?;
        session.warm(pose, 31)?;
        capture(&mut session, pose)
    };
    let (a, _) = fixed(&near)?;
    let (b, _) = fixed(&over)?;
    let (same, paired) =
        agreement(&a, &b).ok_or_else(|| failure("no matching quarter-metre cells"))?;
    let (moon, source) = fixed(&night)?;
    let shadowed = moon.0.values().filter(|v| v.mean() < 0.5).count();
    let in_range = moon
        .0
        .values()
        .filter(|v| !v.beyond_range && v.mean() < 0.5)
        .count();
    let raster = !settings.ray_tracing.enabled && session.renderer.render_settings().cascades > 0;
    let yaw = measure_motion(&mut session, &near, up, true)?;
    let slide = measure_motion(&mut session, &near, up, false)?;
    // Keep the eye fixed while the same jitter, rotation and cascade
    // schedules continue. Run this control last so it cannot change the
    // history or frame indices of either acceptance sequence.
    session.settle(&near)?;
    session.warm(&near, 32)?;
    let mut stationary = Motion::default();
    for _ in 0..FRAMES {
        stationary.push(&capture(&mut session, &near)?.0);
    }
    let held = stationary
        .score()
        .ok_or_else(|| failure("missing fixed shadow control"))?;
    let ratio = same as f64 / paired as f64;
    let moon_measured =
        raster && source.moon() && source.kiesel && in_range > 0 && shadowed < moon.0.len();
    Ok(Json::object()
        .with("probe", "shadows")
        .with("schema", super::REPORT_SCHEMA)
        .with("cell_m", 0.25)
        .with("visibility_threshold", 0.5)
        .with("near_cells", a.0.len())
        .with("overhead_cells", b.0.len())
        .with("shared_cells", paired)
        .with("matching", same)
        .with("agreement", ratio)
        .with("night_cells", moon.0.len())
        .with("night_shadowed", shadowed)
        .with("night_shadowed_in_range", in_range)
        .with("night_sun_sine", source.sun_sine)
        .with("night_reflector_sine", source.reflector_sine)
        .with("night_kiesel_slot", source.kiesel)
        .with("night_moon_caster_from_inputs", raster && source.moon())
        .with("moon_measured", moon_measured)
        .with(
            "penumbra",
            "each observation contains an in-range fractional pixel other than full leaf transmission",
        )
        .with("yaw_40_deg", yaw.report())
        .with("move_2_m", slide.report())
        .with("stationary_control", held.report())
        .with("stationary_stable", held.stable())
        .with(
            "passed",
            moon_measured && ratio >= 0.98 && yaw.stable() && slide.stable(),
        ))
}

fn cell(position: DVec3) -> Cell {
    (position * 4.).floor().to_array().map(|x| x as i64)
}

fn agreement(a: &Grid, b: &Grid) -> Option<(usize, usize)> {
    if !a.valid() || !b.valid() {
        return None;
    }
    let mut same = 0;
    let mut paired = 0;
    for (key, left) in &a.0 {
        if let Some(right) = b.0.get(key) {
            paired += 1;
            same += usize::from((left.mean() < 0.5) == (right.mean() < 0.5));
        }
    }
    (paired > 0).then_some((same, paired))
}

#[derive(Default)]
struct Motion {
    series: BTreeMap<Cell, Series>,
    sampling: Sampling,
    frames: u32,
    invalid: bool,
}

#[derive(Default)]
struct Series {
    count: u32,
    seen: u64,
    mean: f64,
    m2: f64,
    penumbra: bool,
    observations: Vec<Observation>,
}

impl Series {
    fn trace(&self, cell: Cell) -> Json {
        let mut observations = self.observations.iter();
        let frames: Vec<_> = (0..FRAMES)
            .map(|index| {
                if self.seen & (1u64 << index) == 0 {
                    Json::Null
                } else {
                    observations
                        .next()
                        .expect("recorded shadow observation")
                        .report(self)
                }
            })
            .collect();
        Json::object()
            .with("body_min_m", cell.map(|c| Json::from(c as f64 * 0.25)).to_vec())
            .with("mean_visibility", self.mean)
            .with("spans", "Inclusive min/max. Output pixels start at the top left. Cell offsets include the 1 mm inward displacement.")
            .with("weights", "Each observed frame has equal weight, divided evenly among its pixels. The variance share is the fraction of total squared deviations, zero for a constant track.")
            .with("sampling", "Frames 0 to 63 use null for missing observations. Only combined visibility is available. A leaf code does not identify a caster.")
            .with("frames", frames)
    }
}

struct Score {
    max_std: f64,
    sampled: usize,
    rejected: usize,
    singles: usize,
    repeated_penumbra: usize,
    covered_frames: u32,
    eligible_by_observations: [usize; FRAMES as usize],
    max_by_observations: [Option<f64>; FRAMES as usize],
    worst_cell: Cell,
    worst_observations: u32,
    worst_trace: Json,
    sampling: Json,
}

impl Score {
    fn stable(&self) -> bool {
        self.covered_frames == FRAMES && self.max_std <= LIMIT
    }

    fn report(&self) -> Json {
        Json::object()
            .with("frames", FRAMES)
            .with("covered_frames", self.covered_frames)
            .with("sampled", self.sampled)
            .with("penumbra_or_single_observation", self.rejected)
            .with("single_observation", self.singles)
            .with("repeated_penumbra", self.repeated_penumbra)
            .with(
                "sampled_by_observations_1_to_64",
                self.eligible_by_observations.map(Json::from).to_vec(),
            )
            .with("maximum_std", self.max_std)
            .with("worst_cell", self.worst_cell.map(Json::from).to_vec())
            .with("worst_observations", self.worst_observations)
            .with("worst_trace", self.worst_trace.clone())
            .with(
                "max_std_by_observations_1_to_64",
                self.max_by_observations
                    .map(|v| v.map_or(Json::Null, Json::from))
                    .to_vec(),
            )
            .with("sampling_diagnosis", self.sampling.clone())
            .with("passed", self.stable())
    }
}

impl Motion {
    fn push(&mut self, frame: &Grid) {
        if self.frames >= FRAMES || !frame.valid() {
            self.invalid = true;
            return;
        }
        self.frames += 1;
        self.sampling.push(&frame.1);
        for (&key, observation) in &frame.0 {
            let sample = observation.mean();
            let s = self.series.entry(key).or_default();
            s.count += 1;
            s.seen |= 1u64 << (self.frames - 1);
            s.observations.push(*observation);
            let delta = sample - s.mean;
            s.mean += delta / f64::from(s.count);
            s.m2 += delta * (sample - s.mean);
            // A hard shadow edge can have a fractional cell mean. Only a
            // partial pixel in every sighting supports a persistent penumbra.
            s.penumbra = (s.count == 1 || s.penumbra) && observation.partial;
        }
    }

    fn score(&self) -> Option<Score> {
        if self.invalid || self.frames != FRAMES {
            return None;
        }
        let mut result = Score {
            max_std: 0.,
            sampled: 0,
            rejected: 0,
            singles: 0,
            repeated_penumbra: 0,
            covered_frames: 0,
            eligible_by_observations: [0; FRAMES as usize],
            max_by_observations: [None; FRAMES as usize],
            worst_cell: [0; 3],
            worst_observations: 0,
            worst_trace: Json::Null,
            sampling: self.sampling.report(),
        };
        let mut covered = 0u64;
        for (&key, s) in &self.series {
            if s.count < 2 {
                result.singles += 1;
            } else if s.penumbra {
                result.repeated_penumbra += 1;
            } else {
                let sd = (s.m2 / f64::from(s.count)).sqrt();
                if !sd.is_finite() {
                    return None;
                }
                if result.sampled == 0 || sd > result.max_std {
                    result.max_std = sd;
                    result.worst_cell = key;
                    result.worst_observations = s.count;
                }
                result.sampled += 1;
                covered |= s.seen;
                result.eligible_by_observations[s.count as usize - 1] += 1;
                let maximum = &mut result.max_by_observations[s.count as usize - 1];
                if maximum.is_none_or(|old| sd > old) {
                    *maximum = Some(sd);
                }
            }
        }
        result.rejected = result.singles + result.repeated_penumbra;
        // A short track is still evidence. A frame whose cells are all
        // singletons or penumbra cells contributes no stability measurement.
        result.covered_frames = covered.count_ones();
        if result.sampled > 0 {
            result.worst_trace = self.series[&result.worst_cell].trace(result.worst_cell);
        }
        (result.sampled > 0).then_some(result)
    }
}

#[cfg(test)]
impl FromIterator<(Cell, f64)> for Grid {
    fn from_iter<I: IntoIterator<Item = (Cell, f64)>>(values: I) -> Self {
        let mut frame = Self::new();
        for (key, v) in values {
            frame.add(key, v, true, leaf_codes(1.));
        }
        frame
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g3_worst_trace_preserves_missing_frames_and_equal_observation_weights() {
        let key = [-1, 0, 0];
        let mut motion = Motion::default();
        for i in 0..FRAMES {
            let mut frame: Grid = [([9; 3], 1.)].into_iter().collect();
            if i == 2 || i == 63 {
                let values: &[f64] = if i == 2 { &[0., 0.2, 0.4, 1.] } else { &[1.] };
                for (j, &v) in values.iter().enumerate() {
                    let x = 20 + j as u32;
                    let sample = frame.add(key, v, true, leaf_codes(1.));
                    sample.locate(
                        [x, 30],
                        3. + j as f32,
                        DVec3::new(0., 4., 3. + j as f64),
                        DVec3::new(-0.25 + j as f64 / 16., 0.125, 0.),
                        key,
                    );
                }
            }
            motion.push(&frame);
        }
        let score = motion.score().unwrap();
        assert_eq!((score.worst_cell, score.worst_observations), (key, 2));
        assert!((score.max_std - 0.3).abs() < 1e-12);
        let report = score.report();
        let trace = report.at("worst_trace.frames").unwrap().as_array().unwrap();
        assert_eq!(trace.len(), 64);
        assert_eq!(trace.iter().filter(|v| **v != Json::Null).count(), 2);
        assert_eq!(trace[0], Json::Null);
        let value = |i: usize, k| trace[i].at(k).unwrap().as_f64().unwrap();
        for (k, expected) in [
            ("pixels", 4.),
            ("visibility.0", 0.),
            ("visibility.1", 1.),
            ("mean_visibility", 0.4),
            ("output_x_px.0", 20.),
            ("output_x_px.1", 23.),
            ("output_y_px.1", 30.),
            ("axial_m.1", 6.),
            ("distance_m.0", 5.),
            ("offset_x_m.0", 0.),
            ("offset_x_m.1", 0.1875),
            ("shadow_fraction", 0.75),
            ("zero_visibility_pixels", 1.),
            ("full_visibility_pixels", 1.),
            ("leaf_code_pixels", 1.),
            ("partial_pixels", 1.),
            ("frame_weight", 0.5),
            ("pixel_weight", 0.125),
            ("variance_share", 0.5),
        ] {
            assert!((value(2, k) - expected).abs() < 1e-12, "{k}");
        }
        assert_eq!(value(63, "pixel_weight"), 0.5);
        assert_eq!(value(63, "mean_visibility"), 1.);
        assert_eq!(
            report.at("max_std_by_observations_1_to_64.0"),
            Some(&Json::Null)
        );
        assert_eq!(
            report
                .at("max_std_by_observations_1_to_64.63")
                .unwrap()
                .as_f64(),
            Some(0.)
        );
    }

    // A renderer without any error still fails G3 where a leaf's shadow is smaller than a cell.
    // The field below is a fixed function of the ground point without any partial value. Each
    // frame only sees the cell at other points, as under the TAA jitter or a moving camera.
    #[test]
    fn g3_rejects_a_static_shadow_edge_that_only_its_sampling_diagnosis_explains() {
        let key = [4, 8, 0];
        let up = DVec3::Z;
        let halton = |mut i: u32, base: u32| {
            let (mut f, mut r) = (1., 0.);
            while i > 0 {
                f /= f64::from(base);
                r += f * f64::from(i % base);
                i /= base;
            }
            r
        };
        let run = |visibility: &dyn Fn(DVec3, u32) -> f64| {
            let mut motion = Motion::default();
            for i in 0..FRAMES {
                let mut frame = Grid::new();
                let wide = DVec3::new(halton(i + 1, 2), halton(i + 1, 3), 0.) * 0.25;
                let narrow = DVec3::splat(0.12) + wide * 0.04;
                // The second pixel of every frame lies in the smallest square.
                for offset in [wide, narrow] {
                    let point = DVec3::new(1., 2., 0.249) + offset.with_z(0.);
                    assert_eq!(cell(point), key);
                    let v = visibility(point, i);
                    frame.add(key, v, true, leaf_codes(1.));
                    frame.1.entry(key).or_default().add(point, key, up, v);
                }
                motion.push(&frame);
            }
            let scatter = motion.sampling.scatter().map(|sd| sd[0]);
            (motion.score().unwrap(), scatter)
        };
        let (score, [cell, _, point]) = run(&|p, _| if p.x < 1.09 { 0.2 } else { 1. });
        assert!(!score.stable() && cell > 10. * LIMIT, "{cell}");
        assert!(point < 1e-12, "{point}");
        // Flicker at the point itself survives in the smallest square.
        let (score, [_, _, point]) = run(&|_, i| f64::from(i & 1));
        assert!(!score.stable() && (point - 0.5).abs() < 1e-12);
    }

    #[test]
    fn g3_constant_trace_has_zero_variance_share() {
        let frame: Grid = [([0; 3], 0.), ([0; 3], 1.)].into_iter().collect();
        let mut motion = Motion::default();
        for _ in 0..FRAMES {
            motion.push(&frame);
        }
        let score = motion.score().unwrap();
        assert!(score.stable());
        let report = score.report();
        assert_eq!(
            report
                .at("worst_trace.frames.0.variance_share")
                .unwrap()
                .as_f64(),
            Some(0.)
        );
        assert_eq!(
            report
                .at("worst_trace.frames.63.pixel_weight")
                .unwrap()
                .as_f64(),
            Some(1. / 128.)
        );
    }

    #[test]
    fn g3_fixed_control_keeps_all_frames_and_reports_real_flicker() {
        let mut motion = Motion::default();
        for i in 0..FRAMES {
            let value = f64::from(i & 1);
            motion.push(&[([0; 3], value), ([1; 3], 1.)].into_iter().collect());
        }
        let score = motion.score().unwrap();
        assert_eq!(score.eligible_by_observations[63], 2);
        assert!(!score.stable());
        assert_eq!(
            score.report().at("maximum_std").unwrap().as_f64(),
            Some(0.5)
        );
    }

    #[test]
    fn g3_motion_covers_the_exact_endpoints_and_requires_all_frames() {
        assert_eq!(motion_fraction(0), 0.);
        assert_eq!(motion_fraction(63), 1.);
        let frame = [([0; 3], 1.)].into_iter().collect();
        let mut motion = Motion::default();
        for _ in 0..63 {
            motion.push(&frame);
        }
        assert!(motion.score().is_none());
        motion.push(&frame);
        let score = motion.score().unwrap();
        assert_eq!(score.eligible_by_observations[63], 1);
        motion.push(&frame);
        assert!(motion.score().is_none());
    }

    #[test]
    fn g3_motion_needs_evidence_for_each_frame_without_discarding_short_tracks() {
        let mut sparse = Motion::default();
        let mut covered = Motion::default();
        for i in 0..64 {
            let mut rare: Grid = [([i, 0, 0], 1.)].into_iter().collect();
            if i < 2 {
                rare.add([0, 1, 0], 1., true, leaf_codes(1.));
            }
            sparse.push(&rare);
            covered.push(&[([i / 2, 0, 0], 1.)].into_iter().collect());
        }
        let score = sparse.score().unwrap();
        assert_eq!((score.sampled, score.covered_frames), (1, 2));
        assert!(!score.stable());
        let score = covered.score().unwrap();
        assert_eq!((score.sampled, score.covered_frames), (32, FRAMES));
        assert!(score.stable());
    }

    #[test]
    fn g3_visibilities_are_checked_before_averaging_or_comparing() {
        let valid = [([0; 3], 1.)].into_iter().collect();
        for bad in [f64::NAN, f64::INFINITY, -0.5, 1.5] {
            let broken = [([0; 3], 1.), ([1; 3], bad), ([1; 3], 0.5)]
                .into_iter()
                .collect();
            assert_eq!(agreement(&valid, &broken), None);
            assert_eq!(agreement(&broken, &valid), None);
            let mut motion = Motion::default();
            for _ in 0..63 {
                motion.push(&valid);
            }
            motion.push(&broken);
            assert!(motion.score().is_none());
        }
    }

    #[test]
    fn g3_penumbra_requires_partial_pixels_on_every_observation() {
        let mut motion = Motion::default();
        for i in 0..64 {
            let mut frame: Grid = [
                ([0; 3], 0.),
                ([0; 3], 1.),  // a hard edge averaging to 0.5
                ([1; 3], 0.2), // all eight taps behind leaves
                ([2; 3], 0.5), // genuine partial visibility
                ([3; 3], if i == 0 { 0.5 } else { 1. }),
            ]
            .into_iter()
            .collect();
            if i < 2 {
                frame.add([4; 3], f64::from(i), true, leaf_codes(1.));
            }
            if i == 0 {
                frame.add([5; 3], 1., true, leaf_codes(1.));
            }
            motion.push(&frame);
        }
        let s = motion.score().unwrap();
        assert_eq!((s.sampled, s.rejected), (4, 2));
        assert_eq!(s.eligible_by_observations[63], 3);
        assert_eq!(s.eligible_by_observations[1], 1);
        assert_eq!((s.singles, s.repeated_penumbra), (1, 1));
        assert_eq!(
            (s.worst_cell, s.worst_observations, s.max_std),
            ([4; 3], 2, 0.5)
        );
    }

    #[test]
    fn g3_low_sun_foliage_keeps_both_contact_and_pcf_codes() {
        let low = leaf_codes(0.05);
        assert_eq!(low, [2621, 2570]);
        assert_eq!(leaf_codes(0.4), [13107; 2]);
        let mut frame = Grid::new();
        for code in low {
            frame.add([0; 3], f64::from(code) / 65535., true, low);
        }
        frame.add([1; 3], 0.5, false, low);
        assert!(frame.0.values().all(|v| !v.partial));
    }

    #[test]
    fn g3_shadow_range_is_the_distance_from_the_eye_like_the_cascades() {
        let range = 384.;
        let near = DVec3::new(0., -2., -380.);
        // A pixel near the image edge: 300 m deep but 424 m away.
        let edge = DVec3::new(300., -2., -300.);
        assert!(-edge.z < f64::from(range) && edge.length() > f64::from(range));
        let mut frame = Grid::new();
        for (key, ray) in [([0; 3], near), ([1; 3], edge)] {
            frame.add(key, 0.5, in_shadow_range(ray, range), leaf_codes(1.));
        }
        let class = |key: Cell| (frame.0[&key].beyond_range, frame.0[&key].partial);
        assert_eq!(class([0; 3]), (false, true));
        // Beyond the cascades a fractional value is the ground map, not a penumbra.
        assert_eq!(class([1; 3]), (true, false));
    }

    #[test]
    fn g3_night_shadow_requires_the_actual_planetshine_switch() {
        let mut source = Caster {
            sun_sine: -0.1,
            reflector_sine: 0.1,
            live_reflector: true,
            kiesel: true,
        };
        assert!(source.moon());
        source.sun_sine = -0.034_899_496;
        assert!(!source.moon());
        source.sun_sine = -0.2;
        source.reflector_sine = 0.;
        assert!(!source.moon());
        source.reflector_sine = 0.1;
        source.live_reflector = false;
        assert!(!source.moon());
    }

    #[test]
    fn shadow_cells_follow_the_foreground_at_both_sides_of_the_centred_footprint() {
        assert_eq!(ndc(3, 8, 8, 0), -0.125);
        assert_eq!(ndc(2, 8, 4, -2), -0.125);
        assert_eq!(ndc(2, 8, 4, 2), 0.875);
    }
    #[test]
    fn g3_cells_retain_the_quarter_metre_grid_across_the_origin() {
        assert_eq!(cell(DVec3::new(-0.02, 0.249, 1.)), [-1, 0, 4]);
        assert_eq!(cell(DVec3::new(0.0, 0.25, 1.25)), [0, 1, 5]);
    }
    #[test]
    fn g3_stability_excludes_penumbrae_but_does_not_hide_binary_flicker() {
        let mut flicker = Motion::default();
        for n in 0..64 {
            let frame = [
                ([1, 0, 0], f64::from(n % 2)),
                ([0, 0, 0], 0.5),
                ([0, 1, 0], 1.),
            ]
            .into_iter()
            .collect();
            flicker.push(&frame);
        }
        let m = flicker.score().unwrap();
        assert_eq!((m.sampled, m.rejected), (2, 1));
        assert_eq!(m.max_std, 0.5);
        assert!(Motion::default().score().is_none());
    }
    #[test]
    fn g3_comparison_is_paired_by_cell_and_uses_strict_shadow_threshold() {
        let a = [([1, 0, 0], 0.49), ([0, 1, 0], 0.50), ([0, 0, 0], 0.1)]
            .into_iter()
            .collect();
        let b = [([1, 0, 0], 0.50), ([0, 1, 0], 1.), ([0, 0, 1], 0.5)]
            .into_iter()
            .collect();
        assert_eq!(agreement(&a, &b), Some((1, 2)));
        assert_eq!(agreement(&a, &Grid::new()), None);
    }
}
