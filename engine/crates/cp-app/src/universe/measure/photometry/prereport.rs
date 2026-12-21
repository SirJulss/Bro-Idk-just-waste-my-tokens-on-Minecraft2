//! L36 (5)'s CPU pre-report of U16 on the integrated tree, written before the judged GPU run
//! (MESSLAUF.md, "Himmel Runde 4 nach L36"); round 3 ran L33 (2)'s ("Himmel Runde 3 nach L33").
//!
//! The chosen tick is the probe's own search. The runtime's exposure is `light::calculate`
//! itself, on the GPU-free world of L37 (1) (`Worlds::without_scene`): every body's eight root
//! meshes built from its snapshot as at load and read by grid, so the exposure meters the D19
//! faces as the runtime does (L32 (10)). The search's reflector light is the system file's
//! photometry (`sky_objects`). The stars are the catalogue's (V ≤ 6.5) with the extinction,
//! splatted as `sky/wgsl/splat.wgsl` does, over the sky of `lighting.wgsl` and the Milky Way
//! panorama; the display follows `voxel/composite.wgsl`: AgX of `common/agx.wgsl`, the fixed
//! output dither and 8-bit sRGB. Detection and the 64 pan frames follow `stars`,
//! `catalogue_matches`, `star_detection::confirmed`, `tracked_at` and the route's pose; crowding
//! and the field factor are the probe's (`Drawing`, `pan::crowding`, `pan::field_factor`, L36
//! (2), (3)), and so are the planetary points and their aimed pans (`point_tracks`). The model
//! has no masks (no terrain, no clouds: T = 1, so no class (a)), so its counts bound the GPU
//! probe's from above, and it holds the sky behind a track constant; `layers` adds the panorama's
//! structure and the clouds for O-U16-T. Print the report with
//! `cargo test -p cp-app --lib u16_cpu_pre_report -- --nocapture`.
use super::{
    DARK_MARGIN, Drawing, NIGHT_STEP, SIZE, Site, aimed, dark_instant, linear,
    pan::{self, Kind, RESOLVED_SHOT},
    search_exposure, star_source, tracked_at,
};
use crate::universe::{
    UniverseCamera, ViewMode, Worlds,
    camera::look,
    clock::instant,
    light::{self, LightInput},
    sky_data::star_vertex,
};
use cp_core::{
    det,
    ids::BodyId,
    math::{DQuat, DVec3},
    time::Tick,
};
use cp_render::sky::MAG_ZERO_FLUX;
use cp_universe::{
    HOME_POSITION, MAX_QUERY_RADIUS, PARSEC, RefFrame, SOLAR_CONSTANT, SimTime, SkyStar, SystemDef,
};
use std::{collections::BTreeMap, fmt::Write};

mod layers;

const W: usize = SIZE.0 as usize;
const H: usize = SIZE.1 as usize;
/// The `night` route's start (§8.3), L33's night start.
const NIGHT_START: u64 = 214_800;
/// The outer radius of `observed_sky` (`cp_universe::catalogue::OBSERVED_RADIUS`, 150 pc): the
/// panorama carries the full diffuse light from there on (§3.8, bake version 2).
const OBSERVED_RADIUS: f64 = 150. * PARSEC;

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn max3(v: [f64; 3]) -> f64 {
    v[0].max(v[1]).max(v[2])
}
fn min3(v: [f64; 3]) -> f64 {
    v[0].min(v[1]).min(v[2])
}
fn luma(v: [f64; 3]) -> f64 {
    0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}
fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    a.map(|v| v * s)
}
fn mix(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}
fn vec3(v: cp_core::math::Vec3) -> [f64; 3] {
    v.as_dvec3().to_array()
}

/// `agx_tonemap` of `common/agx.wgsl` with warmth 0: the composite's golden-hour grade is zero
/// with the sun more than six degrees below the horizon.
fn agx(c: [f64; 3]) -> [f64; 3] {
    const MIN_EV: f64 = -11.47393;
    const MAX_EV: f64 = 3.026069;
    // Rows of the shader's column-major inset and outset matrices.
    const INSET: [[f64; 3]; 3] = [
        [0.842479062253094, 0.0784335999999992, 0.0792237451477643],
        [0.0423282422610123, 0.878468636469772, 0.0791661274605434],
        [0.0423756549057051, 0.0784336, 0.879142973793104],
    ];
    const OUTSET: [[f64; 3]; 3] = [
        [1.19687900512017, -0.0980208811401368, -0.0990297440797205],
        [-0.0528968517574562, 1.15190312990417, -0.0989611768448433],
        [-0.0529716355144438, -0.0980434501171241, 1.15107367264116],
    ];
    let mul = |m: &[[f64; 3]; 3], v: [f64; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    let v = mul(&INSET, c.map(|x| x.max(1e-10)))
        .map(|x| (det::log2(x).clamp(MIN_EV, MAX_EV) - MIN_EV) / (MAX_EV - MIN_EV))
        .map(|x| {
            let x2 = x * x;
            let x4 = x2 * x2;
            15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x
                - 0.00232
        });
    // agx_look: power, vibrance and the shadow desaturation; no warm shift.
    let graded = v.map(|x| det::powf(x.max(0.), 1.1));
    let l = luma(graded);
    let gain = (1. + 0.3 * (1. - smoothstep(0.15, 0.45, max3(graded) - min3(graded))))
        * (1. - 0.5 * (1. - smoothstep(0., 0.55, l)));
    let looked = graded.map(|g| l + gain * (g - l));
    mul(&OUTSET, looked).map(|x| det::powf(x.max(0.), 2.2))
}
/// The display encoding of `common/color.wgsl` after the composite's clamp.
fn encode(x: f64) -> f64 {
    let x = x.clamp(0., 1.);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * det::powf(x, 1. / 2.4) - 0.055
    }
}
/// `output_dither` of `composite.wgsl`: fixed per pixel, up to one 8-bit step either way.
fn dither(x: usize, y: usize) -> f64 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841);
    h = (h ^ (h >> 16)).wrapping_mul(0x7feb_352d);
    h = (h ^ (h >> 15)).wrapping_mul(0x846c_a68b);
    h ^= h >> 16;
    let a = f64::from(h & 0xffff) / 65535.;
    let b = f64::from(h >> 16) / 65535.;
    (a + b - 1.) / 255.
}
/// The display value of a composite input (`hdr.rgb·exposure + sky`, linear) before the dither.
fn shown(c: [f64; 3]) -> [f64; 3] {
    agx(c).map(encode)
}
/// The 8-bit codes of pixel (x, y).
fn codes(shown: [f64; 3], x: usize, y: usize) -> [u8; 3] {
    let d = dither(x, y);
    shown.map(|v| (255. * (v + d).clamp(0., 1.)).round() as u8)
}
/// Rec. 709 luminance of the codes decoded to linear light (`metrics::luminance`).
fn decoded(c: [u8; 3]) -> f64 {
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

/// The standard normal CDF of `splat.wgsl` (Abramowitz-Stegun 26.2.17) for σ = 0.6 px.
fn cdf(x: f64) -> f64 {
    let z = x / 0.6;
    let t = 1. / (1. + 0.2316419 * z.abs());
    let p = 0.39894228
        * det::exp(-0.5 * z * z)
        * t
        * (0.31938153
            + t * (-0.356563782 + t * (1.781477937 + t * (-1.821255978 + t * 1.330274429))));
    if z >= 0. { 1. - p } else { p }
}

/// One star splat of `splat.wgsl`: `project` and `splat_fragment` with T = 1.
#[derive(Clone, Copy)]
struct Splat {
    x: f64,
    y: f64,
    /// Pre-exposed radiance times output pixels, after extinction.
    flux: [f64; 3],
    glare: f64,
    /// The core weights of the 5 columns and 5 rows around the centre pixel, scaled.
    columns: [f64; 5],
    rows: [f64; 5],
}

impl Splat {
    /// `project` of `splat.wgsl`; its peak test culls faint stars only, never a point.
    fn new(x: f64, y: f64, flux: [f64; 3], star: bool) -> Option<Self> {
        if x < -17. || y < -17. || x > W as f64 + 17. || y > H as f64 + 17. {
            return None;
        }
        let peak_flux = max3(flux);
        let glare = 0.08 * smoothstep(4., 32., peak_flux);
        let (dx, dy) = (x.floor() - x, y.floor() - y);
        let peak = (cdf(dx + 1.) - cdf(dx)) * (cdf(dy + 1.) - cdf(dy));
        if star && peak_flux * peak < 0.000244140625 {
            return None;
        }
        let norm = (cdf(dx + 3.) - cdf(dx - 2.)) * (cdf(dy + 3.) - cdf(dy - 2.));
        let axis = |d: f64| {
            core::array::from_fn(|i| {
                let offset = d + i as f64 - 2.;
                cdf(offset + 1.) - cdf(offset)
            })
        };
        let mut columns: [f64; 5] = axis(dx);
        for c in &mut columns {
            *c *= (1. - glare) / norm;
        }
        Some(Self {
            x,
            y,
            flux,
            glare,
            columns,
            rows: axis(dy),
        })
    }
    fn radius(&self) -> i64 {
        if self.glare > 0. { 16 } else { 2 }
    }
    fn weight(&self, px: i64, py: i64) -> f64 {
        let (cx, cy) = (self.x.floor() as i64, self.y.floor() as i64);
        let mut w = 0.;
        if px.abs_diff(cx) <= 2 && py.abs_diff(cy) <= 2 {
            w = self.columns[(px - cx + 2) as usize] * self.rows[(py - cy + 2) as usize];
        }
        if self.glare > 0. {
            let (dx, dy) = (px as f64 + 0.5 - self.x, py as f64 + 0.5 - self.y);
            let r2 = dx * dx + dy * dy;
            if r2 <= 256. {
                w += self.glare * 0.11959442 * det::powf(1. + r2 * 0.25, -2.5);
            }
        }
        w
    }
}

/// The sky target's star layer: the sum of every star splat (additive blend).
struct Layer {
    rgb: Vec<[f64; 3]>,
    touched: Vec<usize>,
}

impl Layer {
    fn new() -> Self {
        Self {
            rgb: vec![[0.; 3]; W * H],
            touched: Vec::new(),
        }
    }
    fn add(&mut self, s: &Splat) {
        let r = s.radius();
        let (cx, cy) = (s.x.floor() as i64, s.y.floor() as i64);
        for py in (cy - r).max(0)..=(cy + r).min(H as i64 - 1) {
            for px in (cx - r).max(0)..=(cx + r).min(W as i64 - 1) {
                let w = s.weight(px, py);
                if w > 0. {
                    let i = py as usize * W + px as usize;
                    if self.rgb[i] == [0.; 3] {
                        self.touched.push(i);
                    }
                    self.rgb[i] = add(self.rgb[i], s.flux.map(|f| (f * w).min(60000.)));
                }
            }
        }
    }
    fn clear(&mut self) {
        for i in self.touched.drain(..) {
            self.rgb[i] = [0.; 3];
        }
    }
    fn at(&self, x: usize, y: usize) -> [f64; 3] {
        self.rgb[y * W + x]
    }
}

/// What the runtime's light frame sets for the sky at one pose.
struct Exposed {
    p: f64,
    column: f64,
    extinction: [f64; 3],
    zenith: [f64; 3],
    horizon: [f64; 3],
    sunset: [f64; 3],
    sun_color: [f64; 3],
    sky_gain: f64,
    /// The panorama's gain: the dark adaptation of the diffuse night sky (beauty round 1,
    /// action 6), 1 by day.
    diffuse_gain: f64,
    /// The panorama's contrast exponent below `light::DIFFUSE_REFERENCE` (beauty round 2, O5), 0
    /// by day.
    diffuse_contrast: f64,
}

/// The `night` route's pose `t` seconds after `epoch` (`Route::sample` for `RouteName::Night`,
/// before its time warp at 30 s).
fn pose(site: &Site, epoch: u64, t: f64) -> (SimTime, UniverseCamera) {
    let up = site.sys.gravity(site.home).up(site.ground);
    let fov_y = std::f64::consts::FRAC_PI_3;
    let focal_px = 540. / (0.5 * fov_y).tan();
    (
        instant(Tick(epoch), t),
        UniverseCamera {
            frame: RefFrame::Body(site.home),
            position: site.ground,
            orientation: look(up * 0.85 + DVec3::X, up)
                * DQuat::from_rotation_y(-0.3 * 60. * t / focal_px),
            velocity: DVec3::ZERO,
            fov_y,
        },
    )
}

/// The runtime's light frame for the eye on Heimat; `old` 0 starts the exposure at its target.
/// `perception` as the live frame has it; without it, the night as round 2's GPU run drew it,
/// before the dark adaptation of the diffuse sky (beauty round 1, action 6).
fn exposed(
    world: &Worlds,
    home: BodyId,
    time: SimTime,
    camera: UniverseCamera,
    old: f64,
    perception: bool,
) -> Exposed {
    let f = world.sys.frames_at(time);
    let l = light::calculate(
        world,
        LightInput {
            frames: &f,
            camera,
            env: Some(home),
            mode: &ViewMode::Eye,
            width: SIZE.0,
            height: SIZE.1,
            old_exposure: old,
            dt: if old > 0. { 1. / 60. } else { 0. },
            isolate: None,
            perception,
        },
    );
    Exposed {
        p: f64::from(l.sky.exposure),
        column: f64::from(l.sky.air.up_column[3]),
        extinction: core::array::from_fn(|i| f64::from(l.sky.air.extinction_day[i])),
        zenith: vec3(l.lighting.sky_zenith),
        horizon: vec3(l.lighting.sky_horizon),
        sunset: vec3(l.lighting.sky_sunset),
        sun_color: vec3(l.lighting.sun_color),
        sky_gain: f64::from(l.lighting.sky_gain),
        diffuse_gain: f64::from(l.diffuse_gain),
        diffuse_contrast: f64::from(l.diffuse_contrast),
    }
}

/// `extinction_at_sine` of `sky/wgsl/common.wgsl`.
fn extinction(e: &Exposed, sine: f64) -> [f64; 3] {
    if e.column <= 0. {
        return [1.; 3];
    }
    let s = sine.clamp(-0.034899497, 1.);
    let mass =
        1. / (s + 0.50572 * det::powf(det::asin(s).to_degrees() + 6.07995, -1.6364)).max(0.02);
    e.extinction.map(|k| det::exp(-k * (e.column * mass)))
}

/// Keep the original dark-instant control reproducible beside the current shader model.
#[derive(Clone, Copy)]
enum PanoramaContrast {
    BeforeExtinction,
    ThroughAir,
}

/// The composite input of the clear sky in `dir`: `sky(direction, false) * sky_gain()` of
/// `lighting.wgsl` on the ground of a cube body above the horizon (no clouds, no limb glow on
/// the ground), plus the Milky Way panorama (`background.wgsl`, with its contrast below the
/// reference luminance, `panorama_radiance`), with cloud transmission T = 1.
fn sky_input(
    e: &Exposed,
    dir: DVec3,
    up: DVec3,
    sun: DVec3,
    glow: [f64; 3],
    model: PanoramaContrast,
) -> [f64; 3] {
    let height = dir.dot(up);
    let above = 1. - det::exp(-height.max(0.) / 0.16);
    let mu = dir.dot(sun);
    let rayleigh = 0.85 + 0.3 * mu * mu;
    let flat_view = dir - up * height;
    let flat_sun = sun - up * sun.dot(up);
    let lengths = flat_view.length() * flat_sun.length();
    let toward = if lengths > 1e-6 {
        flat_view.dot(flat_sun) / lengths
    } else {
        0.
    };
    let horizon = mix(e.horizon, e.sunset, det::powf(0.5 + 0.5 * toward, 3.));
    let sky = add(
        mix(horizon, scale(e.zenith, rayleigh), above),
        scale(
            e.sun_color,
            0.06 * det::powf(mu.max(0.), 8.) * (1. - 0.7 * above),
        ),
    );
    let ext = extinction(e, height);
    let contrast = if e.diffuse_contrast > 0. {
        let reference = f64::from(light::DIFFUSE_REFERENCE);
        let visible = match model {
            PanoramaContrast::BeforeExtinction => glow,
            PanoramaContrast::ThroughAir => [0, 1, 2].map(|i| glow[i] * ext[i]),
        };
        det::powf(
            (luma(visible) * (4. / SOLAR_CONSTANT) / reference).clamp(0., 1.),
            e.diffuse_contrast,
        )
    } else {
        1.
    };
    add(
        scale(sky, e.sky_gain),
        [0, 1, 2]
            .map(|i| glow[i] * (4. / SOLAR_CONSTANT) * e.p * e.diffuse_gain * contrast * ext[i]),
    )
}

/// One catalogue star at one pose.
#[derive(Clone, Copy)]
struct Placed {
    x: f64,
    y: f64,
    /// Whether `catalogue_matches` projects it inside the matching frame.
    framed: bool,
    sine: f64,
    dir: DVec3,
    splat: Option<Splat>,
}

/// Every catalogue star at a pose: `catalogue_matches`' projection and the splat of
/// `star_vertex` (`max_rgb(flux) < stars.x` and the frustum and peak tests of `project`).
fn place(
    sys: &SystemDef,
    home: BodyId,
    ground: DVec3,
    (time, camera): (SimTime, UniverseCamera),
    e: &Exposed,
    catalogue: &[SkyStar],
) -> (UniverseCamera, Vec<Option<Placed>>) {
    let f = sys.frames_at(time);
    let c = camera.in_frame(RefFrame::System, sys, &f);
    let up = f[home.index()].direction_to_parent(sys.gravity(home).up(ground));
    let placement = sys.placement().expect("home placement");
    let focal = 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan();
    let min_flux = MAG_ZERO_FLUX * det::powf(10.0, -0.4 * 6.5) as f32;
    let stars = catalogue
        .iter()
        .map(|star| {
            let pos = placement.direction_from_galaxy(star.direction) * star.distance;
            let v = c.orientation.conjugate() * (pos - c.position);
            if v.z >= 0. {
                return None;
            }
            let x = f64::from(SIZE.0) * 0.5 - focal * v.x / v.z;
            let y = f64::from(SIZE.1) * 0.5 + focal * v.y / v.z;
            let dir = (pos - c.position).normalize();
            let sine = dir.dot(up);
            let vertex = star_vertex(star);
            let splat = (vertex.flux_rgb.into_iter().fold(0., f32::max) >= min_flux)
                .then(|| {
                    let cos = -v.z / v.length();
                    let ext = extinction(e, sine);
                    let gain = e.p * focal * focal / (cos * cos * cos);
                    Splat::new(
                        x,
                        y,
                        [0, 1, 2].map(|i| f64::from(vertex.flux_rgb[i]) * ext[i] * gain),
                        true,
                    )
                })
                .flatten();
            Some(Placed {
                x,
                y,
                framed: (2.0..f64::from(SIZE.0) - 2.).contains(&x)
                    && (2.0..f64::from(SIZE.1) - 2.).contains(&y),
                sine,
                dir,
                splat,
            })
        })
        .collect();
    (c, stars)
}

/// One confirmed star's 64 pan frames.
#[derive(Default)]
struct Track {
    /// Sine of the star's altitude at the still pose.
    sine: f64,
    /// The tracked sub-pixel position per frame (`tracked_at`) and L36 (3)'s field factor there.
    at: Vec<[f64; 2]>,
    field: Vec<f64>,
    /// Ring-subtracted 5 × 5 shot sums with the 17–20 px ring (L33 (2)) and the 9 × 9 ring of
    /// round 2, and the composite input's 5 × 5 luminance with the 17–20 px ring.
    shot: Vec<f64>,
    shot_9: Vec<f64>,
    input: Vec<f64>,
    peak: u8,
    /// L36 (2): the drawn sources within reach in some pan frame (complete tracks only).
    crowding: Vec<pan::Within>,
    /// L36 (5): the glare-drawing stars brighter than this one whose 16 px glare reached a pixel
    /// centre of the aperture in some frame (within the 18.5 px of L36), by catalogue index: flux
    /// ratio and the least distance from the star's centre to an aperture pixel centre.
    glare: BTreeMap<usize, (f64, f64)>,
}

impl Track {
    fn complete(&self) -> bool {
        self.shot.len() == 64
    }
    fn crowded(&self) -> bool {
        !self.crowding.is_empty()
    }
    fn mean(&self) -> f64 {
        self.shot.iter().sum::<f64>() / self.shot.len() as f64
    }
    /// L33 (2)'s class (b) without masks, decided on undivided values: no channel at 255 in any
    /// frame and a mean shot sum of at least 0.7; every other complete track is class (c).
    fn resolved(&self) -> bool {
        self.peak < 255 && self.mean() >= RESOLVED_SHOT
    }
    /// The series its class is gated on: the shot for (b), the composite input for (c).
    fn series(&self) -> &[f64] {
        if self.resolved() {
            &self.shot
        } else {
            &self.input
        }
    }
    /// L36 (3): std/mean of `series` divided frame by frame by the field factor.
    fn flux_normalised(&self, series: &[f64]) -> Option<f64> {
        relative_std(
            &series
                .iter()
                .zip(&self.field)
                .map(|(v, f)| v / f)
                .collect::<Vec<_>>(),
        )
    }
    /// The gated value, flux-normalised (L36 (3)); an undefined one counts as infinite.
    fn gated(&self) -> f64 {
        self.flux_normalised(self.series()).unwrap_or(f64::INFINITY)
    }
    /// L33's value, undivided.
    fn undivided(&self) -> f64 {
        relative_std(self.series()).unwrap_or(f64::INFINITY)
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) * 0.5
}

/// The shot and input sums of the aperture centred on (x, y) over a sky of composite input
/// `sky`: the 5 × 5 sums, less 25 × the median of the on-sensor square ring at Chebyshev
/// distances 17–20 px and of round 2's 9 × 9 ring (distances 3–4).
fn aperture(layer: &Layer, sky: [f64; 3], x: usize, y: usize) -> (f64, f64, f64, u8) {
    let sky_shown = shown(sky);
    let pixel = |px: usize, py: usize| {
        let star = layer.at(px, py);
        let input = add(sky, star);
        let c = codes(
            if star == [0.; 3] {
                sky_shown
            } else {
                shown(input)
            },
            px,
            py,
        );
        (decoded(c), luma(input), c)
    };
    let (mut shot, mut input, mut peak) = (0., 0., 0u8);
    let (mut ring, mut ring_input, mut ring_9) = (Vec::new(), Vec::new(), Vec::new());
    for py in y.saturating_sub(20)..=(y + 20).min(H - 1) {
        for px in x.saturating_sub(20)..=(x + 20).min(W - 1) {
            let d = px.abs_diff(x).max(py.abs_diff(y));
            if d > 4 && d < 17 {
                continue;
            }
            let (l, i, c) = pixel(px, py);
            if d <= 2 {
                shot += l;
                input += i;
                peak = peak.max(c[0]).max(c[1]).max(c[2]);
            } else if d <= 4 {
                ring_9.push(l);
            } else {
                ring.push(l);
                ring_input.push(i);
            }
        }
    }
    (
        shot - 25. * median(&mut ring),
        shot - 25. * median(&mut ring_9),
        input - 25. * median(&mut ring_input),
        peak,
    )
}

fn relative_std(v: &[f64]) -> Option<f64> {
    super::metrics::shimmer(v).and_then(|s| s.1)
}

/// `splat.wgsl`'s glare radius: a glare-drawing star lights every pixel whose centre lies within
/// 16 px of its own (`r2 <= 256`). L36 (5)'s 18.5 px adds the aperture's 2.5 px to it.
const GLARE_RADIUS_PX: f64 = 16.;

/// The distance from a star's centre `(gx, gy)` to the nearest pixel centre of the 5 × 5 aperture
/// around the pixel `(x, y)` (centres at half-integer positions).
fn to_aperture((gx, gy): (f64, f64), (x, y): (usize, usize)) -> f64 {
    let nearest = |g: f64, c: usize| {
        let c = c as f64;
        ((g - 0.5).round() + 0.5).clamp(c - 1.5, c + 2.5)
    };
    (gx - nearest(gx, x)).hypot(gy - nearest(gy, y))
}

/// The prediction at one instant (one `star_tracks` run of the probe), without masks.
struct Prediction {
    /// Runtime exposure at the still pose and at the first and last pan frame, and the target at
    /// the last pan frame (the exposure without its adaptation).
    p: f64,
    p_first: f64,
    p_last: f64,
    p_last_target: f64,
    drawn: usize,
    candidates: usize,
    /// The magnitudes of the framed catalogue stars and whether each is detected.
    framed: Vec<(f64, bool)>,
    tracks: Vec<(usize, Track)>,
}

/// The largest value over a set of tracks, with its track.
struct Largest<'a> {
    value: f64,
    j: usize,
    track: &'a Track,
}

impl Prediction {
    fn detections(&self) -> usize {
        self.tracks.len()
    }
    fn complete(&self) -> impl Iterator<Item = &(usize, Track)> {
        self.tracks.iter().filter(|(_, t)| t.complete())
    }
    /// The complete tracks of class (b) (`resolved`) or of class (c).
    fn class(&self, resolved: bool) -> impl Iterator<Item = &(usize, Track)> {
        self.complete()
            .filter(move |(_, t)| t.resolved() == resolved)
    }
    fn uncrowded(&self, resolved: bool) -> impl Iterator<Item = &(usize, Track)> {
        self.class(resolved).filter(|(_, t)| !t.crowded())
    }
    /// L36 (2): the uncrowded (b) and (c) tracks against the complete star tracks.
    fn share(&self) -> f64 {
        (self.uncrowded(true).count() + self.uncrowded(false).count()) as f64
            / self.complete().count() as f64
    }
    fn largest<'a>(
        tracks: impl Iterator<Item = &'a (usize, Track)>,
        value: impl Fn(&Track) -> f64,
    ) -> Option<Largest<'a>> {
        tracks
            .map(|(j, t)| Largest {
                value: value(t),
                j: *j,
                track: t,
            })
            .max_by(|a, b| a.value.total_cmp(&b.value))
    }
    /// L36 (2), (3): the gated value, the largest flux-normalised one over the uncrowded tracks
    /// of (b) and (c).
    fn gated(&self) -> f64 {
        [true, false]
            .into_iter()
            .filter_map(|resolved| Self::largest(self.uncrowded(resolved), Track::gated))
            .map(|l| l.value)
            .fold(0., f64::max)
    }
    /// L36 (5): the uncrowded gated tracks with a glare-drawing star brighter than themselves
    /// whose glare reaches their aperture.
    fn glare_pairs(&self) -> impl Iterator<Item = &(usize, Track)> {
        self.complete()
            .filter(|(_, t)| !t.crowded() && !t.glare.is_empty())
    }
    /// The summary of one instant.
    fn summary(&self, catalogue: &[SkyStar]) -> String {
        let detected = self.framed.iter().filter(|v| v.1);
        let faintest = detected.map(|v| v.0).fold(f64::MIN, f64::max);
        let missed = self.framed.iter().filter(|v| !v.1).map(|v| v.0);
        let track = |l: &Largest| {
            let star = &catalogue[l.j];
            let [x, y] = l.track.at[0];
            format!(
                "{:.3} % (V {:.3} at ({x:.1} / {y:.1}) px, altitude {:.1} deg, mean shot {:.4}, \
                 undivided {:.3} %, field factor {:.3} %)",
                l.value * 100.,
                star.magnitude,
                det::asin(l.track.sine).to_degrees(),
                l.track.mean(),
                l.track.undivided() * 100.,
                relative_std(&l.track.field).unwrap_or(f64::NAN) * 100.
            )
        };
        let class = |resolved: bool| {
            let crowded = || self.class(resolved).filter(|(_, t)| t.crowded());
            format!(
                "{} {} ({} clipped): uncrowded {}, crowded {}; largest flux-normalised {} \
                 std/mean of the uncrowded {}; crowded: largest flux-normalised {:.3} %, \
                 undivided {:.3} %",
                if resolved { "class (b)" } else { "class (c)" },
                self.class(resolved).count(),
                self.class(resolved).filter(|(_, t)| t.peak == 255).count(),
                self.uncrowded(resolved).count(),
                crowded().count(),
                if resolved { "shot" } else { "input" },
                Self::largest(self.uncrowded(resolved), Track::gated)
                    .map_or_else(|| "(none)".to_owned(), |l| track(&l)),
                Self::largest(crowded(), Track::gated).map_or(0., |l| l.value) * 100.,
                Self::largest(crowded(), Track::undivided).map_or(0., |l| l.value) * 100.,
            )
        };
        let round_2 = self
            .complete()
            .filter_map(|(_, t)| relative_std(&t.shot_9))
            .fold(0., f64::max);
        let l33 = Self::largest(self.complete(), Track::undivided).map_or(0., |l| l.value);
        format!(
            "P {:.4} (pan frames {:.4}..{:.4}; the target at the last frame {:.4}), framed V<=6.5 \
             {}, drawn {}, candidates {}, detections {} (faintest V {faintest:.3}, brightest \
             missed V {:.3}), complete {}\n    {}\n    {}\n    uncrowded (b) and (c): {} of {} \
             complete tracks, share {:.4} (an upper bound: no class (a) without masks)\n    gated \
             value (L36): {:.3} %; L33's value (undivided, all tracks of (b) and (c)): {:.3} %; \
             round 2's (largest 9x9-ring shot std/mean): {:.3} %",
            self.p,
            self.p_first,
            self.p_last,
            self.p_last_target,
            self.framed.len(),
            self.drawn,
            self.candidates,
            self.detections(),
            missed.fold(f64::MAX, f64::min),
            self.complete().count(),
            class(true),
            class(false),
            self.uncrowded(true).count() + self.uncrowded(false).count(),
            self.complete().count(),
            self.share(),
            self.gated() * 100.,
            l33 * 100.,
            round_2 * 100.,
        )
    }
    /// Framed and detected stars per magnitude bin of 0.5.
    fn histogram(&self) -> String {
        let mut bins = BTreeMap::new();
        for &(v, detected) in &self.framed {
            let bin = bins.entry((v * 2.).floor() as i64).or_insert((0, 0));
            bin.0 += 1;
            bin.1 += usize::from(detected);
        }
        bins.iter()
            .map(|(bin, (n, d))| format!("{:.1}: {d}/{n}", *bin as f64 / 2.))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// A planetary point of one instant in its own aimed pan (L33 (4), L36 (2), (6)).
struct Point {
    body: BodyId,
    /// Edge-on size in pixels at the still pose.
    size: f64,
    /// The modelled on/off steps over the 2 × 2 centre pixels: Rec. 709-weighted and the largest
    /// single channel.
    weighted: f64,
    channel: u8,
    crowding: Vec<pan::Within>,
}

impl Point {
    /// L36 (6): the 8-code measure, the larger of both steps.
    fn codes(&self) -> f64 {
        self.weighted.max(f64::from(self.channel))
    }
}

struct Model<'a> {
    site: Site<'a>,
    world: &'a Worlds,
    catalogue: &'a [SkyStar],
    /// The Milky Way radiance (W/m²/sr) at each star, the panorama's background there.
    glow: Vec<[f64; 3]>,
    /// The panorama's inner radius, for the sky behind a planetary point.
    radius: f64,
    /// The live frame's perception ([`exposed`]).
    perception: bool,
}

/// One view of the model: its pose, the runtime's light frame, the camera in system axes and every
/// catalogue star placed.
type View = (
    (SimTime, UniverseCamera),
    Exposed,
    UniverseCamera,
    Vec<Option<Placed>>,
);

impl Model<'_> {
    fn view(&self, epoch: u64, t: f64, old: f64) -> View {
        let pose = pose(&self.site, epoch, t);
        let e = exposed(
            self.world,
            self.site.home,
            pose.0,
            pose.1,
            old,
            self.perception,
        );
        let (c, stars) = place(
            self.site.sys,
            self.site.home,
            self.site.ground,
            pose,
            &e,
            self.catalogue,
        );
        (pose, e, c, stars)
    }

    fn predict(&self, epoch: u64, contrast: PanoramaContrast) -> Prediction {
        let sys = self.site.sys;
        let f = sys.frames_at(SimTime::at(Tick(epoch)));
        let up = f[self.site.home.index()]
            .direction_to_parent(sys.gravity(self.site.home).up(self.site.ground));
        let (still, e, original, stars) = self.view(epoch, 0., 0.);
        let eye = original.position;
        let sun = (f[sys.root().index()].position - eye).normalize();
        let mut layer = Layer::new();
        for s in stars.iter().flatten().filter_map(|s| s.splat.as_ref()) {
            layer.add(s);
        }
        let sky: Vec<[f64; 3]> = stars
            .iter()
            .zip(&self.glow)
            .map(|(s, glow)| s.map_or([0.; 3], |s| sky_input(&e, s.dir, up, sun, *glow, contrast)))
            .collect();
        // `stars`: a local maximum of decoded luminance of at least 8 codes over its 5 × 5
        // border mean, in the scan window; `catalogue_matches`: the nearest such peak within
        // 0.75 px, claimed by the brightest star first.
        let lum = |px: usize, py: usize, sky: [f64; 3]| {
            let star = layer.at(px, py);
            decoded(codes(shown(add(sky, star)), px, py))
        };
        let peak = |px: usize, py: usize, sky: [f64; 3]| {
            if !(4..W - 4).contains(&px) || !(4..H - 4).contains(&py) {
                return false;
            }
            let centre = lum(px, py, sky);
            if centre < linear(8) {
                return false;
            }
            let mut border = 0.;
            for qy in py - 2..=py + 2 {
                for qx in px - 2..=px + 2 {
                    let l = lum(qx, qy, sky);
                    let later = (qy, qx) > (py, px);
                    if (qx, qy) != (px, py) && !(l < centre || (l == centre && later)) {
                        return false;
                    }
                    if qy.abs_diff(py) == 2 || qx.abs_diff(px) == 2 {
                        border += l;
                    }
                }
            }
            centre - border / 16. > linear(8)
        };
        let mut matched = BTreeMap::new();
        for (j, s) in stars.iter().enumerate() {
            let Some(s) = s.filter(|s| s.framed) else {
                continue;
            };
            let (ix, iy) = (s.x.floor() as usize, s.y.floor() as usize);
            let mut nearest: Option<(f64, (usize, usize))> = None;
            for py in iy - 1..=iy + 1 {
                for px in ix - 1..=ix + 1 {
                    let d = (px as f64 + 0.5 - s.x).hypot(py as f64 + 0.5 - s.y);
                    if d <= 0.75 && nearest.is_none_or(|(best, _)| d < best) && peak(px, py, sky[j])
                    {
                        nearest = Some((d, (px, py)));
                    }
                }
            }
            if let Some((_, p)) = nearest {
                matched.entry(p).or_insert(j);
            }
        }
        // `star_detection::confirmed`: on/off contrast of at least 8 luminance-weighted codes.
        let confirmed: Vec<usize> = matched
            .iter()
            .filter(|&(&(px, py), &j)| {
                let on = codes(shown(add(sky[j], layer.at(px, py))), px, py);
                let off = codes(shown(sky[j]), px, py);
                let delta: [f64; 3] = [0, 1, 2].map(|i| f64::from(on[i]) - f64::from(off[i]));
                luma(delta) >= 8.
            })
            .map(|(_, &j)| j)
            .collect();
        let detected: std::collections::BTreeSet<usize> = confirmed.iter().copied().collect();
        let framed = stars
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_some_and(|s| s.framed))
            .map(|(j, _)| (self.catalogue[j].magnitude, detected.contains(&j)))
            .collect();
        // The pan: 64 frames one tick apart, turning 0.3 px per frame at the image centre (about
        // 0.6 px at the left and right edges); apertures follow `tracked_at` from the still pose's
        // projected position, and the exposure adapts from frame to frame. Every frame's drawn
        // sources come from the catalogue and the ephemeris with its pose (L36 (2)).
        layer.clear();
        let luminance: Vec<f64> = self
            .catalogue
            .iter()
            .map(|s| star_source(s).luminance)
            .collect();
        let drawing = Drawing::new(
            self.world,
            self.site.home,
            self.site.ground,
            still.0,
            self.catalogue,
        );
        let focal = 0.5 * H as f64 / (original.fov_y * 0.5).tan();
        let mut tracks: Vec<(usize, Track)> = confirmed
            .iter()
            .map(|&j| {
                let s = stars[j].expect("a confirmed star is placed");
                (
                    j,
                    Track {
                        sine: s.sine,
                        ..Track::default()
                    },
                )
            })
            .collect();
        let mut fields = Vec::with_capacity(64);
        let (mut p, mut p_first, mut target) = (e.p, e.p, e.p);
        for k in 0..64 {
            let t = f64::from(k) / 60.;
            let (frame, ek, c, now) = self.view(epoch, t, p);
            p = ek.p;
            if k == 0 {
                p_first = p;
            }
            if k == 63 {
                target = self.view(epoch, t, 0.).1.p;
            }
            fields.push(drawing.field(frame.0, frame.1));
            for s in now.iter().flatten().filter_map(|s| s.splat.as_ref()) {
                layer.add(s);
            }
            let glare: Vec<(usize, f64, f64)> = now
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let splat = s.as_ref()?.splat?;
                    (splat.glare > 0.).then_some((i, splat.x, splat.y))
                })
                .collect();
            for (j, track) in &mut tracks {
                let s = stars[*j].expect("a confirmed star is placed");
                let Some((u, v)) = tracked_at(original, c, s.x, s.y) else {
                    continue;
                };
                let (x, y) = (u.floor() as usize, v.floor() as usize);
                let (shot, shot_9, input, peak) = aperture(&layer, scale(sky[*j], p / e.p), x, y);
                track.shot.push(shot);
                track.shot_9.push(shot_9);
                track.input.push(input);
                track.peak = track.peak.max(peak);
                track.at.push([u, v]);
                track.field.push(pan::field_factor((W, H), focal, (u, v)));
                // The exact test of L36 (5)'s 18.5 px: the glare reaches a pixel centre of the
                // aperture (review of round 4, A3: a Euclidean 18.5 px between the centres missed
                // diagonal pairs).
                for &(i, gx, gy) in &glare {
                    let ratio = luminance[i] / luminance[*j];
                    let d = to_aperture((gx, gy), (x, y));
                    if i != *j && ratio > 1. && d <= GLARE_RADIUS_PX {
                        let entry = track.glare.entry(i).or_insert((ratio, d));
                        entry.1 = entry.1.min(d);
                    }
                }
            }
            layer.clear();
        }
        for (j, track) in &mut tracks {
            if track.complete() {
                let own = star_source(&self.catalogue[*j]);
                track.crowding =
                    pan::crowding(&track.at, &fields, (Kind::Star, own.id), own.luminance);
            }
        }
        Prediction {
            p: e.p,
            p_first,
            p_last: p,
            p_last_target: target,
            drawn: stars.iter().flatten().filter(|s| s.splat.is_some()).count(),
            candidates: matched.len(),
            framed,
            tracks,
        }
    }

    /// The planetary points of the instant `epoch` as `point_tracks` takes them (L33 (4)): every
    /// body with a cube under 2 px above the horizon and not behind the sun, each in its aimed pan
    /// with the clock held and tested for crowding (L36 (2)); and its on/off steps over the 2 × 2
    /// centre pixels, its splat over the clear sky at its direction (L36 (6)).
    fn points(&self, epoch: u64) -> Vec<Point> {
        let sys = self.site.sys;
        let time = SimTime::at(Tick(epoch));
        let f = sys.frames_at(time);
        let (eye, up) = self.site.eye(&f);
        let sun = (f[sys.root().index()].position - eye).normalize();
        let place = sys.placement().expect("home placement");
        let drawing = Drawing::new(
            self.world,
            self.site.home,
            self.site.ground,
            time,
            self.catalogue,
        );
        let fluxes = light::reflected_fluxes(self.world, &f, eye);
        let size = |b: BodyId| {
            crate::universe::represent::pixels(
                sys.body(b).reference_radius() * 2.,
                (f[b.index()].position - eye).length(),
                60f64.to_radians(),
                SIZE.1,
            )
        };
        sys.ids()
            .filter(|&b| {
                sys.body(b).cube().is_some()
                    && b != self.site.home
                    && (f[b.index()].position - eye).dot(up) > 0.
                    && size(b) < 2.
                    && !crate::universe::represent::behind_sun(sys, &f, eye, b)
            })
            .map(|b| {
                let target = f[b.index()].position;
                let start = aimed(eye, target, 60., time);
                let focal = 0.5 * H as f64 / (start.camera.fov_y * 0.5).tan();
                let mut fields = Vec::with_capacity(64);
                let mut at = Vec::with_capacity(64);
                for k in 0..64 {
                    let offset = f64::from(k) * 0.3;
                    let mut camera = start.camera;
                    camera.orientation *= DQuat::from_rotation_y((offset / focal).atan());
                    fields.push(drawing.field(time, camera));
                    at.push([W as f64 / 2. + offset, H as f64 / 2.]);
                }
                let crowding = pan::crowding(
                    &at,
                    &fields,
                    (Kind::Point, u64::from(b.0)),
                    drawing.body_luminance(b),
                );
                // The sky pass's point: the reflected flux with the extinction, P and the pixel
                // solid angle at the image centre.
                let e = exposed(
                    self.world,
                    self.site.home,
                    time,
                    start.camera,
                    0.,
                    self.perception,
                );
                let toward = (target - eye).normalize();
                let rgb = fluxes
                    .iter()
                    .find(|(id, _)| *id == b)
                    .map_or([0.; 3], |(_, rgb)| rgb.to_array());
                let ext = extinction(&e, toward.dot(up));
                let flux = [0, 1, 2].map(|i| rgb[i] * ext[i] * e.p * focal * focal);
                let glow = cp_universe::galaxy::milky_way_radiance(
                    &HOME_POSITION,
                    place.direction_to_galaxy(toward),
                    self.radius,
                );
                let sky = sky_input(&e, toward, up, sun, glow, PanoramaContrast::ThroughAir);
                let mut layer = Layer::new();
                if let Some(s) = Splat::new(W as f64 / 2., H as f64 / 2., flux, false) {
                    layer.add(&s);
                }
                let (mut weighted, mut channel) = (f64::NEG_INFINITY, 0u8);
                for py in H / 2 - 1..=H / 2 {
                    for px in W / 2 - 1..=W / 2 {
                        let on = codes(shown(add(sky, layer.at(px, py))), px, py);
                        let off = codes(shown(sky), px, py);
                        for k in 0..3 {
                            channel = channel.max(on[k].saturating_sub(off[k]));
                        }
                        weighted = weighted.max(luma(
                            [0, 1, 2].map(|i| f64::from(on[i]) - f64::from(off[i])),
                        ));
                    }
                }
                Point {
                    body: b,
                    size: size(b),
                    weighted,
                    channel,
                    crowding,
                }
            })
            .collect()
    }
}

/// One source within reach of a track, for the report.
fn within(w: &pan::Within, sys: &SystemDef, catalogue: &[SkyStar]) -> String {
    let name = match w.kind {
        Kind::Star => catalogue.iter().find(|s| s.id.0 == w.id).map_or_else(
            || format!("star {}", w.id),
            |s| format!("V {:.3}", s.magnitude),
        ),
        _ => sys
            .ids()
            .find(|b| u64::from(b.0) == w.id)
            .map_or_else(|| format!("body {}", w.id), |b| sys.body(b).key.clone()),
    };
    let [dx, dy] = w.still_offset.unwrap_or([f64::NAN; 2]);
    let ratio = w.flux_ratio.unwrap_or(f64::NAN);
    format!(
        "{} {name} at ({dx:.2} / {dy:.2}) px, least {:.2} px in {} frames, flux ratio {}",
        w.kind.key(),
        w.least,
        w.frames,
        if ratio < 0.01 {
            format!("{ratio:.2e}")
        } else {
            format!("{ratio:.3}")
        }
    )
}

/// L36 (5)'s pins, set from the D19 faces (round 4): the runtime's P at the dark instant and at
/// the night start, the round-2 worst track's 9 × 9-ring shot range at the night start, and the
/// detections, class (b) and uncrowded class (b) at the dark instant with the Milky Way from
/// 150 pc and from 50 pc. The range and the counts were set anew for the Milky Way of bake
/// version 3 (beauty round 1, action 3), which changes the sky behind the stars but not P; with
/// version 2 they were 0.003891..0.006730 and ((716, 97, 91), (721, 97, 91)). The counts were set
/// anew again for the dark adaptation of the diffuse night sky (action 6), which lifts the
/// Milky Way and the background colours to the dark floor behind the stars but not P; before it
/// they were ((709, 96, 90), (715, 96, 90)), and the gated values at the dark instant fell from
/// 1.04 % to 0.95 % (150 pc) and 0.97 % (50 pc). They were set anew a third time for beauty round
/// 2 (O5), which lowers the dark floor from twice to 1.5 times §6.5's floor and gives the
/// dark-adapted panorama its contrast below the band's light: the sky behind the stars darkens
/// beside the band, P stays; with round 1's adaptation they were ((922, 116, 109),
/// (908, 116, 109)), and the gated values at the dark instant are now 0.96 % (150 pc) and 0.95 %
/// (50 pc). They were set anew a fourth time when the panorama's dark adaptation fell from 1e6 to
/// 5e5 (`light::DIFFUSE_EXPOSURE`), because the light of the Milky Way behind a V 6.46 star
/// scattered the clock-held pan by 5.91 % on the GPU (17 December 2026, `layers`): half of it
/// leaves the sky behind the stars darker in the band, and P stays. Before it they were
/// ((964, 111, 104), (964, 112, 105)); the gated values at the dark instant are now 1.01 %
/// (150 pc) and 0.98 % (50 pc). The range is round 2's comparison, without the adaptation.
const PINNED_P: (f32, f32) = (80_899.375, 13_929.127);
const PINNED_RANGE: (f64, f64) = (0.003_827, 0.006_605);
const PINNED_COUNTS: ((usize, usize, usize), (usize, usize, usize)) =
    ((957, 109, 102), (963, 111, 104));
// Same catalogue, poses, exposure and cuts, with contrast taken after atmospheric extinction;
// ((959, 111, 104), (963, 112, 105)) with the panorama adapted to 1e6.
const THROUGH_AIR_COUNTS: ((usize, usize, usize), (usize, usize, usize)) =
    ((960, 108, 101), (962, 108, 101));

#[test]
#[allow(clippy::print_stdout)]
fn u16_cpu_pre_report_at_the_dark_instant() {
    // Pins of measured runs: they belong to the colours and the moon of the frozen pack.
    let engine = crate::stage::Engine::load(crate::content_check::Pack::Frozen).unwrap();
    // L37 (1): the runtime's light on the measured D19 faces, without a GPU.
    let world = Worlds::without_scene(&engine).unwrap();
    let sys: &SystemDef = &world.sys;
    let home = world.home;
    let (source, _) = crate::universe::generators::build(sys, home, &engine).unwrap();
    let (face, a, b) = source.start_point();
    let cube = sys.body(home).cube().unwrap();
    let site = Site {
        sys,
        home,
        moon: sys.find("cubeplanet:kiesel").unwrap(),
        ground: crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7),
    };
    let night = dark_instant(
        NIGHT_START,
        DARK_MARGIN,
        NIGHT_STEP,
        |t| site.solar_sine(t),
        |t| site.kiesel_sine(t) < 0.,
        |t| site.reflector(t),
    )
    .unwrap();
    let mut report = String::new();
    let deg = |sine: f64| det::asin(sine).to_degrees();
    writeln!(
        report,
        "night {}..={}, eligible ..={}, chosen tick {} (sun {:.3} deg, Kiesel {:.3} deg), \
         reflector {:.6e}",
        night.first,
        night.last,
        night.last_eligible,
        night.tick,
        deg(site.solar_sine(night.tick)),
        deg(site.kiesel_sine(night.tick)),
        night.value
    )
    .unwrap();
    // Each reflecting body at the chosen tick and at the night start: the search's photometry
    // next to the runtime's reflected light from the D19 faces (horizontal luminance, the same
    // units).
    for tick in [night.tick, NIGHT_START] {
        let f = sys.frames_at(SimTime::at(Tick(tick)));
        let (eye, up) = site.eye(&f);
        let bodies = site.reflectors(tick);
        let total: f64 = bodies.iter().map(|(_, e)| e).sum();
        writeln!(report, "tick {tick}: reflector {total:.6e}").unwrap();
        let measured = light::reflected_fluxes(&world, &f, eye);
        for (body, e) in bodies {
            let direction = (f[body.index()].position - eye).normalize();
            let altitude = deg(up.dot(direction));
            if altitude > 0. {
                let d19 = measured
                    .iter()
                    .find(|(id, _)| *id == body)
                    .map_or(0., |(_, rgb)| luma(rgb.to_array()) * up.dot(direction));
                writeln!(
                    report,
                    "  {:<20} altitude {altitude:8.3} deg  E {e:.6e}  share {:.4}  D19 runtime \
                     {d19:.6e} ({:.4} of the search's)",
                    sys.body(body).key,
                    e / total,
                    d19 / e
                )
                .unwrap();
            }
        }
        if tick == night.tick {
            assert_eq!(total, night.value);
        }
    }
    // The runtime's exposure at the still pose of both instants, beside the search model's P.
    let mut exposures = Vec::new();
    for tick in [night.tick, NIGHT_START] {
        let (time, camera) = pose(&site, tick, 0.);
        let runtime = exposed(&world, home, time, camera, 0., true).p;
        let search = search_exposure(site.reflector(tick));
        // E_eff from the runtime's P: P = 4.5 · (3 / E_eff)^0.7.
        let e_eff = 3. / det::powf(runtime / 4.5, 1. / 0.7);
        writeln!(
            report,
            "tick {tick}: runtime P {runtime} (E_eff {e_eff:.6e}), search model P {search:.6}, \
             ratio {:.7}",
            runtime / search
        )
        .unwrap();
        exposures.push(runtime);
    }
    writeln!(
        report,
        "dark instant / night start exposure: {:.4}",
        exposures[0] / exposures[1]
    )
    .unwrap();
    // L36 (12): round 3's runtime P (the search's photometry then) during the pan. The exposure
    // adapts towards its target with 0.25 s (falling) or 1.5 s (rising), so at the last pan frame
    // it lags the target there.
    for tick in [night.tick, NIGHT_START] {
        let mut p = 0.;
        for k in 0..64 {
            let time = pose(&site, tick, f64::from(k) / 60.).0;
            let target = search_exposure(site.reflector(time.tick.0));
            p = light::exposure(p, target, if p > 0. { 1. / 60. } else { 0. });
            if k == 63 {
                writeln!(
                    report,
                    "round 3's pan at {tick} (search photometry): P {p:.3} at the last frame, \
                     its target {target:.3} ({:+.4} %)",
                    (p / target - 1.) * 100.
                )
                .unwrap();
            }
        }
    }
    // The reflector light over the night every 600 ticks, as the search samples it.
    let mut ticks: Vec<u64> = (night.first..=night.last).step_by(600).collect();
    if ticks.last() != Some(&night.last) {
        ticks.push(night.last);
    }
    let profile: Vec<(u64, f64)> = ticks.iter().map(|&t| (t, site.reflector(t))).collect();
    let (low, high) = profile
        .iter()
        .fold(((0, f64::MAX), (0, f64::MIN)), |(lo, hi), &(t, e)| {
            (
                if e < lo.1 { (t, e) } else { lo },
                if e > hi.1 { (t, e) } else { hi },
            )
        });
    writeln!(
        report,
        "night profile: samples {}, least {:.6e} at {} (P {:.0}), most {:.6e} at {} (P {:.0})",
        profile.len(),
        low.1,
        low.0,
        search_exposure(low.1),
        high.1,
        high.0,
        search_exposure(high.1)
    )
    .unwrap();
    // The stars, without masks. The pose and the projection reproduce round 2's catalogue
    // positions at the night start (probe-shimmer.json, `night_start.pan_worst_track` and
    // `night_start.isolated_worst_track`).
    let catalogue = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
        &HOME_POSITION,
        6.5,
        &cp_universe::ColorLut::new(),
    );
    let start_pose = pose(&site, NIGHT_START, 0.);
    let start_light = exposed(&world, home, start_pose.0, start_pose.1, 0., true);
    let (_, placed) = place(sys, home, site.ground, start_pose, &start_light, &catalogue);
    for (id, x, y) in [
        (
            991_354_760_603_959_299,
            635.825_391_308_502_4,
            721.596_744_844_690_2,
        ),
        (
            996_702_798_044_332_035,
            1_242.623_947_685_493,
            1_040.160_774_785_176,
        ),
    ] {
        let s = catalogue
            .iter()
            .position(|s| s.id.0 == id)
            .and_then(|j| placed[j])
            .unwrap();
        assert!(
            (s.x - x).abs() < 1e-6 && (s.y - y).abs() < 1e-6,
            "{id}: {} {}",
            s.x,
            s.y
        );
    }
    let mut predictions = Vec::new();
    let mut controls = Vec::new();
    let mut points = Vec::new();
    for (label, radius) in [("150 pc", OBSERVED_RADIUS), ("50 pc", MAX_QUERY_RADIUS)] {
        let glow = catalogue
            .iter()
            .map(|s| cp_universe::galaxy::milky_way_radiance(&HOME_POSITION, s.direction, radius))
            .collect();
        let model = Model {
            site,
            world: &world,
            catalogue: &catalogue,
            glow,
            radius,
            perception: true,
        };
        controls.push(model.predict(night.tick, PanoramaContrast::BeforeExtinction));
        for tick in [night.tick, NIGHT_START] {
            let p = model.predict(tick, PanoramaContrast::ThroughAir);
            writeln!(
                report,
                "stars at {tick}, Milky Way from {label}: {}",
                p.summary(&catalogue)
            )
            .unwrap();
            predictions.push((label, tick, p));
            if label == "150 pc" {
                points.push((tick, model.points(tick)));
            }
        }
    }
    // L36 (5): every uncrowded gated track with a glare-drawing star brighter than itself whose
    // glare reaches the aperture (within 18.5 px), at both instants (150 pc).
    for (label, tick, p) in &predictions[..2] {
        writeln!(
            report,
            "uncrowded gated tracks at {tick} ({label}) with a brighter glare-drawing star whose \
             glare reaches the aperture (distance to its nearest pixel centre):"
        )
        .unwrap();
        for (j, t) in p.glare_pairs() {
            let neighbours: Vec<String> = t
                .glare
                .iter()
                .map(|(&i, &(ratio, d))| {
                    format!(
                        "V {:.3} ({ratio:.1} times, {d:.2} px)",
                        catalogue[i].magnitude
                    )
                })
                .collect();
            writeln!(
                report,
                "  {} V {:.3} at ({:.1} / {:.1}) px: {:.3} % {} (undivided {:.3} %); {}",
                if t.resolved() { "(b)" } else { "(c)" },
                catalogue[*j].magnitude,
                t.at[0][0],
                t.at[0][1],
                t.gated() * 100.,
                if t.resolved() { "shot" } else { "input" },
                t.undivided() * 100.,
                neighbours.join(", ")
            )
            .unwrap();
        }
        // The crowded tracks with their sources (reported, not gated).
        writeln!(report, "crowded tracks at {tick} ({label}):").unwrap();
        for (j, t) in p.complete().filter(|(_, t)| t.crowded()) {
            writeln!(
                report,
                "  {} V {:.3}: {:.3} % flux-normalised, {:.3} % undivided; {}",
                if t.resolved() { "(b)" } else { "(c)" },
                catalogue[*j].magnitude,
                t.gated() * 100.,
                t.undivided() * 100.,
                t.crowding
                    .iter()
                    .map(|w| within(w, sys, &catalogue))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
            .unwrap();
        }
    }
    // L36 (5): every planetary point of both instants, and whether a drawn source comes within
    // reach in its aimed pan.
    for (tick, list) in &points {
        writeln!(report, "planetary points at {tick}:").unwrap();
        for p in list {
            writeln!(
                report,
                "  {} ({:.3} px): on/off {:.1} codes (Rec. 709 {:.1}, channel {}), {}",
                sys.body(p.body).key,
                p.size,
                p.codes(),
                p.weighted,
                p.channel,
                if p.crowding.is_empty() {
                    "uncrowded".to_owned()
                } else {
                    format!(
                        "crowded: {}",
                        p.crowding
                            .iter()
                            .map(|w| within(w, sys, &catalogue))
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                }
            )
            .unwrap();
        }
    }
    // Detection per magnitude bin.
    for (label, tick, p) in &predictions[..2] {
        writeln!(
            report,
            "detected/framed per V bin at {tick} ({label}): {}",
            p.histogram()
        )
        .unwrap();
    }
    // The round-2 worst shot track at the night start (V 3.110, star 991354760603959299): on the
    // GPU its 9 × 9-ring shot ran 0.004769..0.008207 with 12.354 % scatter, and its composite
    // input scattered 0.632 % (the splat's 1/cos³ pixel solid angle over the pan). Round 2 drew
    // the night without the dark adaptation of the diffuse sky (beauty round 1, action 6), which
    // raises the sky behind the track, so the model is compared with it without it.
    let round_2 = Model {
        site,
        world: &world,
        catalogue: &catalogue,
        glow: catalogue
            .iter()
            .map(|s| {
                cp_universe::galaxy::milky_way_radiance(
                    &HOME_POSITION,
                    s.direction,
                    OBSERVED_RADIUS,
                )
            })
            .collect(),
        radius: OBSERVED_RADIUS,
        perception: false,
    }
    .predict(NIGHT_START, PanoramaContrast::BeforeExtinction);
    let worst = round_2
        .tracks
        .iter()
        .find(|(j, _)| catalogue[*j].id.0 == 991_354_760_603_959_299)
        .map(|(_, t)| t)
        .unwrap();
    let shot_9 = |f: fn(f64, f64) -> f64, init: f64| worst.shot_9.iter().copied().fold(init, f);
    let (low_9, high_9) = (shot_9(f64::min, f64::MAX), shot_9(f64::max, f64::MIN));
    let (scatter_9, input) = (
        relative_std(&worst.shot_9).unwrap(),
        relative_std(&worst.input).unwrap(),
    );
    writeln!(
        report,
        "round-2 worst track modelled: 9x9 shot {low_9:.6}..{high_9:.6}, std/mean {:.3} %, input \
         {:.3} %, input flux-normalised {:.4} %",
        scatter_9 * 100.,
        input * 100.,
        worst.flux_normalised(&worst.input).unwrap() * 100.
    )
    .unwrap();
    // L36 (5)'s conditions: the lead decides before the GPU run if the pre-report predicts fewer
    // than 300 detections, fewer than 10 uncrowded class (b) tracks, a share below half, a gated
    // value above 2 % or no uncrowded point at the night start.
    let conditions = |p: &Prediction| {
        [
            ("detections >= 300", p.detections() >= 300),
            ("uncrowded class (b) >= 10", p.uncrowded(true).count() >= 10),
            ("uncrowded (b) and (c) >= half", p.share() >= 0.5),
            ("gated value <= 2 %", p.gated() <= 0.02),
        ]
    };
    let uncrowded_point = points[1]
        .1
        .iter()
        .any(|p| p.codes() >= 8. && p.crowding.is_empty());
    for (label, tick, p) in &predictions {
        if *tick == night.tick {
            writeln!(report, "L36 (5) at {tick} ({label}): {:?}", conditions(p)).unwrap();
        }
    }
    writeln!(
        report,
        "L36 (5) at {NIGHT_START}: an uncrowded point with at least 8 codes: {uncrowded_point}"
    )
    .unwrap();
    println!("{report}");
    // Pins. A change of the exposure (the D19 faces), the catalogue, the splat or the display
    // moves them; the pre-report in MESSLAUF is then repeated before the GPU run (L36 (5)).
    assert_eq!(night.tick, 349_425);
    // The runtime's exposure on the D19 faces (round 4, L37 (1)). The lead's fallback values at
    // the merge, with `albedo · tint` faces, were P 102,222.008 and 15,814.993; round 3, on the
    // search's photometry, had 61,330.543 and 14,607.097.
    assert_eq!(
        (exposures[0] as f32, exposures[1] as f32),
        PINNED_P,
        "{exposures:?}"
    );
    // The shot's absolute range follows the exposure and the sky behind the track: round 2's GPU
    // range (0.004769..0.008207) held at P 14,607.097, the lead's fallback with `albedo · tint`
    // faces was 0.005549..0.008472; set anew with the D19 faces and checked against the judged
    // probe (L36 (1)), and again for bake version 3's Milky Way (see the pins).
    assert!(
        (low_9 - PINNED_RANGE.0).abs() < 1e-6 && (high_9 - PINNED_RANGE.1).abs() < 1e-6,
        "{low_9} {high_9}"
    );
    // The relative values do not follow a uniform exposure change and still match round 2's GPU.
    assert!((0.08..0.13).contains(&scatter_9) && (input - 0.006318).abs() < 2e-4);
    // Without masks the counts bound round 2's GPU counts at the night start from above (249
    // candidates, 245 confirmed, 238 complete tracks).
    for (_, tick, p) in &predictions {
        if *tick == NIGHT_START {
            assert!(p.candidates >= 249 && p.detections() >= 245 && p.complete().count() >= 238);
        }
    }
    // Detections, class (b) and uncrowded class (b) at the dark instant with the Milky Way from
    // 150 pc and from 50 pc (the lead's fallback values with `albedo · tint` faces: detections
    // and class (b) (790, 118) and (793, 118); round 3: (638, 72) and (641, 73); bake version 2
    // with the D19 faces: (716, 97) and (721, 97); bake version 3 before the dark adaptation:
    // (709, 96) and (715, 96); with beauty round 1's adaptation: (922, 116) and (908, 116)).
    let count = |p: &Prediction| {
        (
            p.detections(),
            p.class(true).count(),
            p.uncrowded(true).count(),
        )
    };
    assert_eq!((count(&controls[0]), count(&controls[1])), PINNED_COUNTS);
    assert_eq!(
        (count(&predictions[0].2), count(&predictions[2].2)),
        THROUGH_AIR_COUNTS
    );
    // L36 (5) at the dark instant: at least 300 detections and 10 uncrowded class (b) tracks,
    // uncrowded (b) and (c) at least half of the complete tracks, a gated value of at most 2 %.
    for (_, tick, p) in &predictions {
        if *tick == night.tick {
            for (condition, holds) in conditions(p) {
                assert!(holds, "{condition}");
            }
        }
    }
    // L36 (5) trips at the night start (round 4, before any GPU run): its only planetary point,
    // Zephyr, at 255 codes, has a drawn catalogue star (V 5.834) 4.58 px away in its aimed pan,
    // in every frame, so its pan is crowded and no uncrowded point is left to gate there (L33 (4),
    // L36 (2)). L39 decided: the judged probe runs as planned and no rule changes; if it
    // confirms the finding, the lead asks the owner to accept U16 with conditions (L38 (4)), with
    // Zephyr's undivided, flux-normalised and isolated values and the neighbour's flux ratio. This
    // assertion holds the finding.
    let start_points = &points[1].1;
    assert_eq!(start_points.len(), 1);
    let zephyr = &start_points[0];
    assert_eq!(sys.body(zephyr.body).key, "cubeplanet:zephyr");
    assert!(zephyr.codes() >= 8.);
    assert_eq!(zephyr.crowding.len(), 1);
    let neighbour = zephyr.crowding[0];
    assert_eq!((neighbour.kind, neighbour.frames), (Kind::Star, 64));
    assert!(
        (neighbour.least - 4.58).abs() < 0.005,
        "{}",
        neighbour.least
    );
    assert!(
        !uncrowded_point,
        "L36 (5): an uncrowded point at the night start again"
    );
}

/// The shader applies the dark-adapted contrast to light reaching the eye through clear air.
/// A gain or exposure change scales the result without moving the contrast threshold.
#[test]
fn u16_panorama_contrast_uses_transmitted_luminance() {
    let mut e = Exposed {
        p: 2.,
        column: 1.,
        extinction: [0.2, 0.6, 0.8],
        zenith: [0.; 3],
        horizon: [0.; 3],
        sunset: [0.; 3],
        sun_color: [0.; 3],
        sky_gain: 1.,
        diffuse_gain: 3.,
        diffuse_contrast: 1.,
    };
    let reference = f64::from(light::DIFFUSE_REFERENCE);
    let glow = [reference * SOLAR_CONSTANT / 4.; 3];
    let ext = extinction(&e, 1.);
    for exponent in [0., 1.] {
        e.diffuse_contrast = exponent;
        let actual = sky_input(
            &e,
            DVec3::Z,
            DVec3::Z,
            DVec3::X,
            glow,
            PanoramaContrast::ThroughAir,
        );
        let contrast = if exponent > 0. { luma(ext) } else { 1. };
        for i in 0..3 {
            let expected = reference * e.p * e.diffuse_gain * ext[i] * contrast;
            assert!((actual[i] / expected - 1.).abs() < 1e-10, "{actual:?}");
        }
    }
}

/// L36 (5): a glare-drawing star reaches an aperture when its 16 px glare covers a pixel centre of
/// the aperture (`splat.wgsl`, `r2 <= 256`), not by the distance between the two centres.
#[test]
fn u16_glare_reaches_the_aperture_by_its_nearest_pixel_centre() {
    // The aperture around pixel (100, 100): pixel centres from 98.5 to 102.5 in x and in y.
    let aperture = (100, 100);
    let tracked: (f64, f64) = (100.5, 100.5);
    // Straight to the right, 16 px from the aperture's last column of centres: reached.
    assert!((to_aperture((118.5, 100.5), aperture) - 16.).abs() < 1e-12);
    assert!(to_aperture((118.6, 100.5), aperture) > GLARE_RADIUS_PX);
    // Diagonally, 18.67 px from the tracked position, beyond a Euclidean 18.5 px between the
    // centres, the glare still covers the aperture's corner pixel centre (15.84 px away).
    let diagonal: (f64, f64) = (100.5 + 13.2, 100.5 + 13.2);
    assert!((diagonal.0 - tracked.0).hypot(diagonal.1 - tracked.1) > 18.5);
    let d = to_aperture(diagonal, aperture);
    assert!(
        (d - 11.2f64.hypot(11.2)).abs() < 1e-9 && d <= GLARE_RADIUS_PX,
        "{d}"
    );
    // A centre inside the aperture lies at most half a pixel diagonal from a pixel centre.
    assert!(to_aperture((100.7, 99.2), aperture) < 0.5);
}

/// L36 (3): the field factor divides out of a star's 5 × 5 sum. A star of constant irradiance
/// below the glare threshold, panned along the right edge of the night view as the route turns
/// (0.3 px per frame at the image centre, about 0.6 px at the edge), is splatted as `splat.wgsl`
/// does it, `irradiance · f² / cos³`; its sum over the 5 × 5 aperture around the pixel that holds
/// its centre carries Φ = (1 + r²/f²)^1.5 at its position and is constant once divided by it.
#[test]
fn u16_flux_normalised_sum_of_a_constant_star_panned_along_the_edge() {
    let focal = 540. / (0.5 * std::f64::consts::FRAC_PI_3).tan();
    // The star's direction in the still camera's axes, 40 px inside the right edge; its
    // irradiance keeps the splat's flux under the glare threshold of 4.
    let direction = DVec3::new((1880. - 960.) / focal, (540. - 300.) / focal, -1.);
    let irradiance = 1e-6;
    let (mut sums, mut normalised) = (Vec::new(), Vec::new());
    for k in 0..64 {
        // `Route::sample`: the camera turns by −0.3·k/f about its vertical axis.
        let v = DQuat::from_rotation_y(-0.3 * f64::from(k) / focal).conjugate() * direction;
        let (x, y) = (960. - focal * v.x / v.z, 540. + focal * v.y / v.z);
        let cos = -v.z / v.length();
        let flux = irradiance * focal * focal / (cos * cos * cos);
        let splat = Splat::new(x, y, [flux; 3], true).unwrap();
        assert_eq!(splat.glare, 0., "frame {k}: flux {flux}");
        let mut layer = Layer::new();
        layer.add(&splat);
        let (px, py) = (x.floor() as usize, y.floor() as usize);
        let sum: f64 = (py - 2..=py + 2)
            .flat_map(|row| (px - 2..=px + 2).map(move |col| (col, row)))
            .map(|(col, row)| luma(layer.at(col, row)))
            .sum();
        sums.push(sum);
        normalised.push(sum / pan::field_factor((W, H), focal, (x, y)));
    }
    // Undivided, the sum follows Φ along the edge; divided, it is the irradiance times f².
    let undivided = relative_std(&sums).unwrap();
    assert!((0.005..0.03).contains(&undivided), "{undivided}");
    assert!(relative_std(&normalised).unwrap() < 1e-12);
    let expected = irradiance * focal * focal;
    assert!(normalised.iter().all(|v| (v / expected - 1.).abs() < 1e-12));
}

/// One pan of the display-floor model: per frame the AgX output's luminance and the shot's
/// decoded luminance, each summed over the 5 × 5 aperture; the largest code of the aperture in
/// its dimmest frame; and whether a frame reached code 255.
struct FloorTrack {
    agx: Vec<f64>,
    shot: Vec<f64>,
    peak_min: u8,
    clipped: bool,
}

/// The display-floor model (round 2's review, N1; the 0.7 floor of L33 (2)): one grey star of
/// composite input `s` (the pre-exposed 5 × 5 sum) through the display chain alone. Its splat is
/// the 5 × 5 core of `splat.wgsl` without glare, exactly flux-conserving, so its input sums to `s`
/// in every frame and every scatter of the model arises after the star renderer: AgX, the fixed
/// output dither and 8-bit sRGB of `composite.wgsl` (`agx`, `codes`), decoded to linear light,
/// over the 5 × 5 aperture at floor(centre) on a black sky. The centre starts at (`x0`, `y0`) and
/// moves by (`dx`, `dy`) per frame for 64 frames.
fn floor_track(s: f64, (x0, y0): (f64, f64), (dx, dy): (f64, f64)) -> FloorTrack {
    let mut track = FloorTrack {
        agx: Vec::with_capacity(64),
        shot: Vec::with_capacity(64),
        peak_min: 255,
        clipped: false,
    };
    let axis = |floor: f64, centre: f64| -> [f64; 5] {
        core::array::from_fn(|i| {
            let p = floor + i as f64 - 2.;
            cdf(p + 1. - centre) - cdf(p - centre)
        })
    };
    for k in 0..64 {
        let (x, y) = (x0 + dx * f64::from(k), y0 + dy * f64::from(k));
        let (fx, fy) = (x.floor(), y.floor());
        let (columns, rows) = (axis(fx, x), axis(fy, y));
        let norm = columns.iter().sum::<f64>() * rows.iter().sum::<f64>();
        let (mut agx_sum, mut shot, mut peak) = (0., 0., 0u8);
        for (j, row) in rows.iter().enumerate() {
            for (i, column) in columns.iter().enumerate() {
                let display = agx([s * column * row / norm; 3]);
                agx_sum += luma(display);
                // The dither's pixel; the AgX control near the sensor's corner uses no shot.
                let pixel = |f: f64, i: usize| (f as i64 + i as i64 - 2).max(0) as usize;
                let c = codes(display.map(encode), pixel(fx, i), pixel(fy, j));
                shot += decoded(c);
                peak = peak.max(max3(c.map(f64::from)) as u8);
            }
        }
        track.agx.push(agx_sum);
        track.shot.push(shot);
        track.peak_min = track.peak_min.min(peak);
        track.clipped |= peak == 255;
    }
    track
}

/// The display-floor model over a pan of the whole sensor: round 2's AgX control reproduced, then
/// the shot's scatter against the mean shot sum. Print the table with
/// `cargo test -p cp-app --lib u16_display_floor -- --nocapture`.
#[test]
#[allow(clippy::print_stdout)]
fn u16_display_floor_model() {
    // Round 2's AgX control (MESSLAUF.md, "Himmel nach L26"): S = 0.030 from (0.1, 0.5), 64 steps
    // of 0.3 px, AgX only (no dither, no rounding): 0.003301..0.003534, std/mean 2.445 %.
    let control = floor_track(0.030, (0.1, 0.5), (0.3, 0.));
    let low = control.agx.iter().copied().fold(f64::MAX, f64::min);
    let high = control.agx.iter().copied().fold(f64::MIN, f64::max);
    let scatter = relative_std(&control.agx).unwrap();
    println!(
        "AgX control: {low:.7}..{high:.7}, std/mean {:.4} %",
        scatter * 100.
    );
    assert!((low - 0.003_300_5).abs() < 1e-7 && (high - 0.003_534_1).abs() < 1e-7);
    assert!((scatter - 0.024_45).abs() < 5e-6);
    // 256 pans spread over the sensor (an R2 sequence), each about the camera's vertical axis at
    // 0.3 px per frame at the image centre (`Route::sample`, 60° vertical field): a star at
    // (u, v) = ((x − 960)/f, (540 − y)/f) moves by 0.3·(1 + u²) px across and −0.3·u·v px down.
    let focal = 540. / std::f64::consts::FRAC_PI_6.tan();
    let starts: Vec<(f64, f64)> = (1..=256)
        .map(|n| {
            let n = f64::from(n);
            (
                40. + 1840. * (n * 0.754_877_666_246_692_7).fract(),
                40. + 1000. * (n * 0.569_840_290_998_053_2).fract(),
            )
        })
        .collect();
    let mut rows = Vec::new();
    println!(
        "S | mean shot sum | median dimmest-frame peak code | AgX-only median/max % | shot \
         median/p95/max % | tracks over 1 % / 2 % | clipped"
    );
    for s in [
        0.03, 0.035, 0.04, 0.05, 0.075, 0.1, 0.15, 0.2, 0.3, 0.4, 0.5, 0.6, 0.65, 0.7, 0.75, 0.8,
        0.9, 1.0, 1.25, 1.5, 2.0, 3.0,
    ] {
        let tracks: Vec<FloorTrack> = starts
            .iter()
            .map(|&(x, y)| {
                let (u, v) = ((x - 960.) / focal, (540. - y) / focal);
                floor_track(s, (x, y), (0.3 * (1. + u * u), -0.3 * u * v))
            })
            .collect();
        let sorted = |f: &dyn Fn(&FloorTrack) -> f64| {
            let mut v: Vec<f64> = tracks.iter().map(f).collect();
            v.sort_unstable_by(f64::total_cmp);
            v
        };
        let shot = sorted(&|t| relative_std(&t.shot).unwrap());
        let agx_only = sorted(&|t| relative_std(&t.agx).unwrap());
        let peaks = sorted(&|t| f64::from(t.peak_min));
        let n = tracks.len();
        let mean_shot = tracks
            .iter()
            .map(|t| t.shot.iter().sum::<f64>() / 64.)
            .sum::<f64>()
            / n as f64;
        let clipped = tracks.iter().filter(|t| t.clipped).count();
        let over = |limit: f64| shot.iter().filter(|&&v| v > limit).count();
        println!(
            "{s:5.3} | {mean_shot:8.5} | {:3} | {:5.2}/{:5.2} | {:6.2}/{:6.2}/{:6.2} | {:3}/{:3} | \
             {clipped}",
            peaks[n / 2],
            agx_only[n / 2] * 100.,
            agx_only[n - 1] * 100.,
            shot[n / 2] * 100.,
            shot[n * 95 / 100] * 100.,
            shot[n - 1] * 100.,
            over(0.01),
            over(0.02),
        );
        // Every track's own scatter and whether it reached code 255, in track order.
        let each: Vec<(f64, bool)> = tracks
            .iter()
            .map(|t| (relative_std(&t.shot).unwrap(), t.clipped))
            .collect();
        rows.push((s, mean_shot, shot[n / 2], shot[n - 1], each));
    }
    // At the 8-code detection floor the display chain alone scatters far above the 2 % limit.
    let (_, _, median, largest, _) = rows[0];
    assert!(median > 0.1 && largest > 0.2, "{median} {largest}");
    // Below about 0.7 of mean shot sum some unclipped modelled track scatters more than 1 %; from
    // there on every unclipped track stays at or under 1 %: half of the 2 % for the measuring chain
    // (L33 (2)). Asserted track by track (L36, "Open") against the fixed S at which round 3 found
    // the floor (review of round 4, A6): from S 0.65 on every unclipped track of every row, and
    // at the step below one unclipped track over 1 %. A clipped track no longer hides the
    // unclipped tracks of its row.
    const FLOOR: f64 = 0.65;
    let unclipped_over = |each: &[(f64, bool)]| each.iter().any(|&(v, clip)| !clip && v > 0.01);
    for (s, _, _, _, each) in rows.iter().filter(|r| r.0 >= FLOOR) {
        for (k, &(scatter, clip)) in each.iter().enumerate() {
            assert!(clip || scatter <= 0.01, "S {s}, track {k}: {scatter}");
        }
    }
    let below = rows.iter().rev().find(|r| r.0 < FLOOR).unwrap();
    assert!(unclipped_over(&below.4), "S {}", below.0);
    let floor = rows.iter().find(|r| r.0 == FLOOR).unwrap();
    println!(
        "every unclipped track at or under 1 % from S {} (mean shot sum {:.3})",
        floor.0, floor.1
    );
    assert!((0.6..=0.8).contains(&floor.1), "{}", floor.1);
}
