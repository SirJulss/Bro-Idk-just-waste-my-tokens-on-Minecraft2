//! U16's pan (L33 (2), (4), (5); L36 (2)–(4), (6)): the readbacks of one measured frame, a track's
//! 5 × 5 sums less their ring backgrounds with T and the depth mask over the aperture, L33 (2)'s
//! classes, L36 (2)'s crowding by the drawn sources of every pan frame, L36 (3)'s field factor, and
//! the reports of the classes, the planetary points and O-U16-T. CPU work on read-back frames and
//! on positions from the catalogue and the ephemeris only.
use super::super::metrics;
use crate::json::Json;
use cp_core::det;
use cp_render::headless::RgbaImage;
use std::{cmp::Ordering, collections::BTreeMap};

/// L33 (2): every 5 × 5 sum is taken less 25 times the median of its square ring at Chebyshev
/// distances 17 to 20 px from the aperture's centre pixel, outside every 16 px glare.
pub(super) const RING: (usize, usize) = (17, 20);
/// Round 2's background ring, the 9 × 9 square less the 5 × 5 aperture; its values stay reported.
pub(super) const RING_9: (usize, usize) = (3, 4);
/// L33 (2): class (b) needs a mean ring-subtracted 5 × 5 shot sum of at least 0.7 (linear light).
pub(super) const RESOLVED_SHOT: f64 = 0.7;
/// L33 (2): a track is occluded when (T_max − T_min)/T_max over its aperture pixels in the 64
/// frames exceeds 1 %.
pub(super) const OCCLUDED_T: f64 = 0.01;
/// The frames of one pan, 0.3 px per frame (L25 (3)).
pub(super) const PAN_FRAMES: usize = 64;
/// L33 (5), L36 (4): O-U16-T repeats the pan of the five worst class (a) tracks with the clock
/// held.
pub(super) const O_U16_T_TRACKS: usize = 5;
/// U16's pan limit (§9), per-track std/mean of the 5 × 5 sums. The probe counts the tracks above
/// it next to each class; the gate is the evaluator's.
pub(super) const PAN_LIMIT: f64 = 0.02;
/// L36 (2): another drawn source crowds a track when it lies less than this many pixels from the
/// tracked position in x and in y in any pan frame. The splat writes its core on the 5 × 5 pixels
/// around the pixel that holds its centre (§2.3), and the aperture is the same square around the
/// tracked position, so the two share pixels only then. Strict: a source 5.00 px away in either
/// axis does not crowd (round 3's probe counted 5 px or less).
pub(super) const CROWDING_PX: f64 = 5.;
/// L36 (2): a body other than the home body and the sun is a source by the bounding box of its
/// projected reference hull when the box spans this many pixels or more; below, it is a planetary
/// point at its projected centre.
pub(super) const BODY_SPAN_PX: f64 = 2.;

/// The full-sensor readbacks of one measured frame.
pub(super) struct Readout {
    pub(super) width: usize,
    pub(super) height: usize,
    /// The shot's 8-bit codes.
    pub(super) image: RgbaImage,
    /// Rec. 709 luminance of the shot, decoded to linear light (`metrics::luminance`).
    pub(super) shot: Vec<f64>,
    /// Rec. 709 luminance of the resolved HDR target plus the sky target, divided by the frame's
    /// pre-exposure (`LinearReadback::submitted`).
    pub(super) hdr: Vec<f64>,
    /// The frame's pre-exposure P. `hdr · P` is the composite input, `hdr.rgb·exposure + sky`
    /// (linear, before AgX); the E4 light frame sets the composite's exposure to 1.
    pub(super) exposure: f64,
    /// The resolved transmission T that the splat pass read (`star_detection::Transmission`).
    pub(super) t: Vec<f64>,
    /// Pixels with geometry in the depth buffer.
    pub(super) depth: Vec<bool>,
    /// The focal length in pixels, computed from the camera's vertical field; it equals the sky
    /// pass's `viewport.z` (an f32) to f32 rounding. The splat writes
    /// `irradiance · focal² / cos³` of the angle to the image axis (`inverse_pixel_sr` in
    /// `sky/wgsl/common.wgsl`), so a star's 5 × 5 sum carries the field factor of its position
    /// (`Track::field`).
    pub(super) focal: f64,
}

/// L36 (3)'s field factor Φ at pixel position (u, v) of a `w` × `h` sensor with focal length
/// `focal` (pixels): `1 / cos³` of the angle to the image axis, `(1 + r²/f²)^(3/2)` for r pixels
/// from the image centre (w/2, h/2), 1 there. A star of constant irradiance writes a 5 × 5 sum
/// proportional to it.
pub(super) fn field_factor((w, h): (usize, usize), focal: f64, (u, v): (f64, f64)) -> f64 {
    let (dx, dy) = (u - w as f64 * 0.5, v - h as f64 * 0.5);
    let q = 1. + (dx * dx + dy * dy) / (focal * focal);
    q * q.sqrt()
}

/// The median of `values`: the mean of the two middle values for an even count, NaN without values.
pub(super) fn median(values: &mut [f64]) -> f64 {
    let n = values.len();
    if n == 0 {
        return f64::NAN;
    }
    let (lower, middle, _) = values.select_nth_unstable_by(n / 2, f64::total_cmp);
    let upper = *middle;
    if n % 2 == 1 {
        upper
    } else {
        (lower.iter().copied().fold(f64::NEG_INFINITY, f64::max) + upper) * 0.5
    }
}

/// The 5 × 5 sum around pixel (x, y) and the medians of its two background rings, round 2's 9 × 9
/// ring and L33 (2)'s 17–20 px ring, each over its pixels on a `w` × `h` sensor (row-major sums).
pub(super) fn sums(
    x: usize,
    y: usize,
    (w, h): (usize, usize),
    sample: impl Fn(usize, usize) -> f64,
) -> (f64, f64, f64) {
    let mut sum = 0.;
    let mut near = Vec::with_capacity(56);
    let mut far = Vec::with_capacity(592);
    for row in y.saturating_sub(RING.1)..=(y + RING.1).min(h - 1) {
        for col in x.saturating_sub(RING.1)..=(x + RING.1).min(w - 1) {
            let d = x.abs_diff(col).max(y.abs_diff(row));
            if d <= 2 {
                sum += sample(col, row);
            } else if (RING_9.0..=RING_9.1).contains(&d) {
                near.push(sample(col, row));
            } else if (RING.0..=RING.1).contains(&d) {
                far.push(sample(col, row));
            }
        }
    }
    (sum, median(&mut near), median(&mut far))
}

/// The 5 × 5 sum around pixel (x, y) of a field `w` pixels wide, row by row (round 2's order).
pub(super) fn aperture(pixels: &[f64], w: usize, x: usize, y: usize) -> f64 {
    (y - 2..=y + 2)
        .map(|row| {
            pixels[row * w + x - 2..=row * w + x + 2]
                .iter()
                .sum::<f64>()
        })
        .sum()
}

/// A per-pixel field at sub-pixel position (u, v), interpolated bilinearly between pixel centres
/// (at half-integer positions) and clamped to the outermost centres.
pub(super) fn bilinear(field: &[f64], (w, h): (usize, usize), (u, v): (f64, f64)) -> f64 {
    let gx = (u - 0.5).clamp(0., (w - 1) as f64);
    let gy = (v - 0.5).clamp(0., (h - 1) as f64);
    let (i, j) = ((gx as usize).min(w - 2), (gy as usize).min(h - 2));
    let (fx, fy) = (gx - i as f64, gy - j as f64);
    let at = |c: usize, r: usize| field[r * w + c];
    (1. - fy) * ((1. - fx) * at(i, j) + fx * at(i + 1, j))
        + fy * ((1. - fx) * at(i, j + 1) + fx * at(i + 1, j + 1))
}

/// std/mean of a series; `None` without samples or with a mean at or below zero.
pub(super) fn relative(values: &[f64]) -> Option<f64> {
    metrics::shimmer(values).and_then(|s| s.1)
}

/// Orders scatter values worst last: a larger value is worse, an undefined one worst of all.
fn worse(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => a.total_cmp(&b),
    }
}

/// L33 (2)'s class of a complete track, decided from its T, its codes and its mean signal, never
/// from its scatter. The values that decide it stay undivided (L36 (3)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    /// (a): (T_max − T_min)/T_max over its aperture pixels in the 64 frames exceeds 1 % (geometry
    /// has T = 0). Reported, not gated in E4, until O-U16-T decides (L33 (5), L36 (4)).
    Occluded,
    /// (b): not occluded, no channel at code 255 in any frame, and a mean ring-subtracted 5 × 5
    /// shot sum of at least 0.7: gated on the shot decoded to linear light.
    Resolved,
    /// (c): every other track, gated on the composite input of the same frames.
    Faint,
}

impl Class {
    pub(super) const ALL: [Self; 3] = [Self::Occluded, Self::Resolved, Self::Faint];

    /// The class of a track whose aperture pixels kept T within [t_min, t_max], whose aperture
    /// reached `peak` as its largest code, and whose ring-subtracted shot sum averaged `mean_shot`.
    pub(super) fn of(t_min: f64, t_max: f64, peak: u8, mean_shot: f64) -> Self {
        if t_max.is_nan() || t_max <= 0. || (t_max - t_min) / t_max > OCCLUDED_T {
            Self::Occluded
        } else if peak < 255 && mean_shot >= RESOLVED_SHOT {
            Self::Resolved
        } else {
            Self::Faint
        }
    }

    /// The report key: "a", "b" or "c".
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Occluded => "a",
            Self::Resolved => "b",
            Self::Faint => "c",
        }
    }

    fn gated_on(self) -> &'static str {
        match self {
            Self::Occluded => {
                "composite input, flux-normalised, uncrowded tracks; reported until O-U16-T \
                 decides (L33 (5), L36 (2)-(4))"
            }
            Self::Resolved => {
                "shot decoded to linear light, flux-normalised, uncrowded tracks (L36 (2), (3))"
            }
            Self::Faint => "composite input, flux-normalised, uncrowded tracks (L36 (2), (3))",
        }
    }
}

/// The kind of a drawn source (L36 (2)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    /// A catalogue star of V ≤ 6.5.
    Star,
    /// A planetary point: a body whose projected reference hull spans less than `BODY_SPAN_PX`,
    /// at its projected centre.
    Point,
    /// A body other than the home body and the sun whose projected reference hull spans
    /// `BODY_SPAN_PX` or more, by the hull's bounding box.
    Body,
}

impl Kind {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Star => "star",
            Self::Point => "point",
            Self::Body => "body",
        }
    }

    /// Stars and bodies have separate ids; a body is the same source as a point and as a box.
    fn body(self) -> bool {
        self != Self::Star
    }
}

/// A drawn source in one frame (L36 (2)): a catalogue star or a planetary point at its centre,
/// or a body by the bounding box of its projected reference hull, in pixels; with the Rec. 709
/// luminance of its flux at the eye before extinction, in the runtime's units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Source {
    pub(super) kind: Kind,
    /// The star's catalogue id or the body's id.
    pub(super) id: u64,
    /// The star's magnitude; `None` for a body.
    pub(super) magnitude: Option<f64>,
    /// The least and the largest x and y of the box; a star or a point has its centre in both.
    pub(super) min: [f64; 2],
    pub(super) max: [f64; 2],
    pub(super) luminance: f64,
}

impl Source {
    /// A star or a planetary point at `at`.
    pub(super) fn point(
        kind: Kind,
        id: u64,
        magnitude: Option<f64>,
        at: [f64; 2],
        luminance: f64,
    ) -> Self {
        Self {
            kind,
            id,
            magnitude,
            min: at,
            max: at,
            luminance,
        }
    }

    /// A body other than the home body and the sun by the bounding box `(min, max)` of its
    /// projected reference hull: that box when it spans `BODY_SPAN_PX` or more in x or in y,
    /// otherwise a planetary point at `centre`, its projected centre.
    pub(super) fn body(
        id: u64,
        (min, max): ([f64; 2], [f64; 2]),
        centre: [f64; 2],
        luminance: f64,
    ) -> Self {
        if (max[0] - min[0]).max(max[1] - min[1]) >= BODY_SPAN_PX {
            Self {
                kind: Kind::Body,
                id,
                magnitude: None,
                min,
                max,
                luminance,
            }
        } else {
            Self::point(Kind::Point, id, None, centre, luminance)
        }
    }

    /// The offset from `p` to the source's nearest point, per axis; 0 in an axis in which `p`
    /// lies within the box's extent.
    pub(super) fn offset(&self, p: [f64; 2]) -> [f64; 2] {
        core::array::from_fn(|k| {
            if p[k] < self.min[k] {
                self.min[k] - p[k]
            } else if p[k] > self.max[k] {
                self.max[k] - p[k]
            } else {
                0.
            }
        })
    }

    /// The Chebyshev distance from `p` to the source's nearest point.
    pub(super) fn distance(&self, p: [f64; 2]) -> f64 {
        let [x, y] = self.offset(p);
        x.abs().max(y.abs())
    }

    /// L36 (2): whether the source crowds a track at `p`, less than `CROWDING_PX` away in x and
    /// in y.
    pub(super) fn crowds(&self, p: [f64; 2]) -> bool {
        self.distance(p) < CROWDING_PX
    }

    /// Whether this is the source `(kind, id)`: the same star, or the same body.
    fn is(&self, (kind, id): (Kind, u64)) -> bool {
        self.kind.body() == kind.body() && self.id == id
    }
}

/// The side of the cells in which `Field` files the stars and points; larger than the reach, so
/// a source within reach lies in the cell of the position or in a neighbouring one.
const CELL_PX: f64 = 8.;

fn cell(p: [f64; 2]) -> (i64, i64) {
    (
        (p[0] / CELL_PX).floor() as i64,
        (p[1] / CELL_PX).floor() as i64,
    )
}

/// The drawn sources of one frame (L36 (2)), the stars and points filed by cell for the crowding
/// test; the few body boxes are tested one by one.
#[derive(Clone, Debug, Default)]
pub(super) struct Field {
    sources: Vec<Source>,
    cells: BTreeMap<(i64, i64), Vec<usize>>,
    boxes: Vec<usize>,
}

impl Field {
    pub(super) fn new(sources: Vec<Source>) -> Self {
        let mut field = Self {
            sources,
            ..Self::default()
        };
        for (i, s) in field.sources.iter().enumerate() {
            if s.kind == Kind::Body {
                field.boxes.push(i);
            } else {
                field.cells.entry(cell(s.min)).or_default().push(i);
            }
        }
        field
    }

    pub(super) fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// The sources that crowd a track at `p`.
    fn crowding(&self, p: [f64; 2]) -> impl Iterator<Item = &Source> + '_ {
        let (cx, cy) = cell(p);
        (cx - 1..=cx + 1)
            .flat_map(move |x| (cy - 1..=cy + 1).map(move |y| (x, y)))
            .filter_map(|k| self.cells.get(&k))
            .flatten()
            .chain(&self.boxes)
            .map(|&i| &self.sources[i])
            .filter(move |s| s.crowds(p))
    }
}

/// A drawn source that comes within reach of a track in some pan frame (L36 (2)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Within {
    /// Its kind in the first frame within reach, its id and, for a star, its magnitude.
    pub(super) kind: Kind,
    pub(super) id: u64,
    pub(super) magnitude: Option<f64>,
    /// Its offset from the tracked position at the still pose (the first frame); `None` if it is
    /// not drawn there.
    pub(super) still_offset: Option<[f64; 2]>,
    /// The least Chebyshev distance over the frames, and the frames within reach.
    pub(super) least: f64,
    pub(super) frames: usize,
    /// Its luminance relative to the track's source; `None` for a track without light.
    pub(super) flux_ratio: Option<f64>,
}

impl Within {
    fn json(&self) -> Json {
        Json::object()
            .with("kind", self.kind.key())
            .with("id", self.id)
            .with("magnitude", self.magnitude)
            .with("still_dx_px", self.still_offset.map(|o| o[0]))
            .with("still_dy_px", self.still_offset.map(|o| o[1]))
            .with("least_chebyshev_px", self.least)
            .with("frames", self.frames)
            .with("flux_ratio", self.flux_ratio)
    }
}

/// L36 (2): every drawn source other than `own` that lies less than `CROWDING_PX` from the tracked
/// position `at[k]` in x and in y in some frame k, where `fields[k]` holds frame k's drawn sources,
/// stars first, each kind by id. `own_luminance` is the track's own source's.
pub(super) fn crowding(
    at: &[[f64; 2]],
    fields: &[Field],
    own: (Kind, u64),
    own_luminance: f64,
) -> Vec<Within> {
    let mut found: BTreeMap<(bool, u64), Within> = BTreeMap::new();
    for (p, field) in at.iter().zip(fields) {
        for s in field.crowding(*p).filter(|s| !s.is(own)) {
            let d = s.distance(*p);
            found
                .entry((s.kind.body(), s.id))
                .and_modify(|w| {
                    w.least = w.least.min(d);
                    w.frames += 1;
                })
                .or_insert(Within {
                    kind: s.kind,
                    id: s.id,
                    magnitude: s.magnitude,
                    still_offset: None,
                    least: d,
                    frames: 1,
                    flux_ratio: (own_luminance > 0.).then(|| s.luminance / own_luminance),
                });
        }
    }
    if let (Some(p), Some(field)) = (at.first(), fields.first()) {
        for w in found.values_mut() {
            w.still_offset = field
                .sources
                .iter()
                .find(|s| s.is((w.kind, w.id)))
                .map(|s| s.offset(*p));
        }
    }
    found.into_values().collect()
}

/// The drawn source nearest to a track at the still pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Nearest {
    pub(super) source: Source,
    /// Its offset from the tracked position and its Chebyshev distance.
    pub(super) offset: [f64; 2],
    pub(super) distance: f64,
    /// Its luminance relative to the track's source.
    pub(super) flux_ratio: Option<f64>,
}

/// The drawn source of `field` other than `own` nearest to `p` by Chebyshev distance, the first of
/// equals.
pub(super) fn nearest(
    p: [f64; 2],
    field: &Field,
    own: (Kind, u64),
    own_luminance: f64,
) -> Option<Nearest> {
    field
        .sources
        .iter()
        .filter(|s| !s.is(own))
        .map(|s| (s, s.distance(p)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(s, distance)| Nearest {
            source: *s,
            offset: s.offset(p),
            distance,
            flux_ratio: (own_luminance > 0.).then(|| s.luminance / own_luminance),
        })
}

/// One confirmed star's or planetary point's measured frames (L33 (2), (5); L36 (2), (3)).
#[derive(Clone, Debug, Default)]
pub(super) struct Track {
    /// The tracked sub-pixel position per frame.
    pub(super) x: Vec<f64>,
    pub(super) y: Vec<f64>,
    /// Shot 5 × 5 sums: raw, less 25 × the 9 × 9 ring's median (round 2), and less 25 × the 17–20
    /// px ring's median (L33 (2)).
    pub(super) raw: Vec<f64>,
    pub(super) ring9: Vec<f64>,
    pub(super) shot: Vec<f64>,
    /// The composite input's 5 × 5 sum less its 17–20 px ring, and round 2's HDR value: the same
    /// sum less the 9 × 9 ring, in lighting units.
    pub(super) input: Vec<f64>,
    pub(super) hdr9: Vec<f64>,
    /// The isolated splats' 5 × 5 sum (stars only, lighting units), and the same with T undone
    /// while every aperture pixel has T > 0.
    pub(super) isolated: Vec<f64>,
    pub(super) t_undone: Vec<Option<f64>>,
    /// T per frame: bilinear at the tracked position, and the least, mean and largest over the
    /// aperture's 25 pixels.
    pub(super) t_centre: Vec<f64>,
    pub(super) t_min: Vec<f64>,
    pub(super) t_mean: Vec<f64>,
    pub(super) t_max: Vec<f64>,
    /// Frames in which the aperture touches the depth mask.
    pub(super) depth_frames: usize,
    /// The largest 8-bit code of any channel in the aperture over all frames.
    pub(super) peak: u8,
    /// L36 (3)'s field factor (`field_factor`) at the tracked position per frame; every sum is
    /// divided by it frame by frame ("flux-normalised").
    pub(super) field: Vec<f64>,
    /// L36 (2): the drawn sources within reach in some pan frame; `None` until tested.
    pub(super) crowding: Option<Vec<Within>>,
    /// The nearest drawn source at the still pose; `None` untested or alone.
    pub(super) nearest: Option<Nearest>,
}

impl Track {
    /// Measures one frame with the aperture on the 5 × 5 square around the pixel that holds the
    /// sub-pixel position (u, v), at least 2 px inside the sensor. `isolated` is the star's
    /// isolated splat field of the same frame.
    pub(super) fn sample(&mut self, r: &Readout, (u, v): (f64, f64), isolated: Option<&[f64]>) {
        let dims = (r.width, r.height);
        let (x, y) = (u.floor() as usize, v.floor() as usize);
        let (raw, near, far) = sums(x, y, dims, |c, row| r.shot[row * r.width + c]);
        self.raw.push(raw);
        self.ring9.push(raw - 25. * near);
        self.shot.push(raw - 25. * far);
        let (raw, near, far) = sums(x, y, dims, |c, row| r.hdr[row * r.width + c]);
        self.input.push((raw - 25. * far) * r.exposure);
        self.hdr9.push(raw - 25. * near);
        let (mut low, mut high, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.);
        let mut touch = false;
        let mut clear = Some(0.);
        for row in y - 2..=y + 2 {
            for col in x - 2..=x + 2 {
                let i = row * r.width + col;
                let t = r.t[i];
                (low, high, sum) = (low.min(t), high.max(t), sum + t);
                touch |= r.depth[i];
                let [red, green, blue, _] = r.image.pixel(col as u32, row as u32);
                self.peak = self.peak.max(red).max(green).max(blue);
                if let Some(field) = isolated {
                    // Undo exactly the fragment's multiplication where it is invertible; opaque
                    // samples give no unattenuated measurement.
                    clear = clear.and_then(|s| (t > 0.).then(|| s + field[i] / t));
                }
            }
        }
        if let Some(field) = isolated {
            self.isolated.push(aperture(field, r.width, x, y));
            self.t_undone.push(clear);
        }
        self.x.push(u);
        self.y.push(v);
        self.field.push(field_factor(dims, r.focal, (u, v)));
        self.t_centre.push(bilinear(&r.t, dims, (u, v)));
        self.t_min.push(low);
        self.t_mean.push(sum / 25.);
        self.t_max.push(high);
        self.depth_frames += usize::from(touch);
    }

    /// Whether the aperture stayed on the sensor for every frame of the pan.
    pub(super) fn complete(&self) -> bool {
        self.shot.len() == PAN_FRAMES
    }

    /// The tracked positions, one per measured frame.
    pub(super) fn positions(&self) -> Vec<[f64; 2]> {
        self.x.iter().zip(&self.y).map(|(&x, &y)| [x, y]).collect()
    }

    /// L36 (2): tests the track against `fields`, the drawn sources of each of its frames, with
    /// `own` its own source and `own_luminance` that source's luminance, and notes its nearest
    /// drawn source at the still pose. A track without one position per field stays untested.
    pub(super) fn test_crowding(&mut self, fields: &[Field], own: (Kind, u64), own_luminance: f64) {
        let at = self.positions();
        if at.len() != fields.len() {
            return;
        }
        self.crowding = Some(crowding(&at, fields, own, own_luminance));
        self.nearest = at
            .first()
            .zip(fields.first())
            .and_then(|(p, f)| nearest(*p, f, own, own_luminance));
    }

    /// L36 (2): whether another drawn source came within reach; `None` untested.
    pub(super) fn crowded(&self) -> Option<bool> {
        self.crowding.as_ref().map(|c| !c.is_empty())
    }

    /// The least and the largest T of the aperture pixels over all frames.
    pub(super) fn t_range(&self) -> Option<(f64, f64)> {
        (!self.t_min.is_empty()).then(|| {
            (
                self.t_min.iter().copied().fold(f64::INFINITY, f64::min),
                self.t_max.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            )
        })
    }

    /// The mean over the frames of the ring-subtracted 5 × 5 shot sum.
    pub(super) fn mean_shot(&self) -> Option<f64> {
        (!self.shot.is_empty()).then(|| self.shot.iter().sum::<f64>() / self.shot.len() as f64)
    }

    /// L33 (2)'s class; `None` for a track that left the sensor.
    pub(super) fn class(&self) -> Option<Class> {
        let (low, high) = self.t_range()?;
        let mean = self.mean_shot()?;
        self.complete()
            .then(|| Class::of(low, high, self.peak, mean))
    }

    /// The T-undone sums of all frames, if every aperture pixel kept T > 0 in every frame.
    pub(super) fn t_undone_sums(&self) -> Option<Vec<f64>> {
        if self.t_undone.is_empty() || self.t_undone.len() != self.shot.len() {
            return None;
        }
        self.t_undone.iter().copied().collect()
    }

    pub(super) fn shot_scatter(&self) -> Option<f64> {
        relative(&self.shot)
    }

    pub(super) fn input_scatter(&self) -> Option<f64> {
        relative(&self.input)
    }

    pub(super) fn isolated_scatter(&self) -> Option<f64> {
        relative(&self.isolated)
    }

    pub(super) fn t_undone_scatter(&self) -> Option<f64> {
        relative(&self.t_undone_sums()?)
    }

    /// The value L33 (2) gates for `class`, undivided: the shot for (b), the composite input for
    /// (c), and the composite input for (a) should O-U16-T put it into the gate (L33 (5)).
    pub(super) fn gated(&self, class: Class) -> Option<f64> {
        relative(self.gated_series(class))
    }

    fn gated_series(&self, class: Class) -> &[f64] {
        match class {
            Class::Resolved => &self.shot,
            Class::Occluded | Class::Faint => &self.input,
        }
    }

    /// std/mean of the field factor alone over the frames: the deterministic share of the 5 × 5
    /// sums' scatter that the star's path across the field writes (L36 (3)).
    pub(super) fn field_scatter(&self) -> Option<f64> {
        relative(&self.field)
    }

    /// L36 (3): std/mean of `series` divided frame by frame by the field factor
    /// ("flux-normalised"); `None` unless the series has one value per frame.
    fn flux_normalised(&self, series: &[f64]) -> Option<f64> {
        if series.is_empty() || series.len() != self.field.len() {
            return None;
        }
        relative(
            &series
                .iter()
                .zip(&self.field)
                .map(|(v, f)| v / f)
                .collect::<Vec<_>>(),
        )
    }

    /// L36 (3): the value the pan gates for `class`, flux-normalised: exact for the composite
    /// input, which is linear; approximate for the shot, where AgX's local slope k leaves
    /// Φ^(k − 1) in the value.
    pub(super) fn gated_flux_normalised(&self, class: Class) -> Option<f64> {
        self.flux_normalised(self.gated_series(class))
    }

    pub(super) fn shot_flux_normalised(&self) -> Option<f64> {
        self.flux_normalised(&self.shot)
    }

    pub(super) fn input_flux_normalised(&self) -> Option<f64> {
        self.flux_normalised(&self.input)
    }

    pub(super) fn isolated_flux_normalised(&self) -> Option<f64> {
        self.flux_normalised(&self.isolated)
    }

    pub(super) fn t_undone_flux_normalised(&self) -> Option<f64> {
        self.flux_normalised(&self.t_undone_sums()?)
    }
}

/// A track's report after its identity: L33 (2)'s worst-track entries (magnitude and position are
/// part of the identity) and its scatters undivided (L33), L36 (3)'s field factor and its
/// flux-normalised scatters, and L36 (2)'s crowding with its nearest drawn source at the still
/// pose.
pub(super) fn track_fields(id: Json, t: &Track) -> Json {
    let (low, high) = t.t_range().unzip();
    let nearest = t.nearest;
    id.with("mean_shot", t.mean_shot())
        .with("peak_code", t.peak)
        .with("clipped", t.peak == 255)
        .with("t_min", low)
        .with("t_max", high)
        .with("shot_relative_std", t.shot_scatter())
        .with("input_relative_std", t.input_scatter())
        .with("isolated_relative_std", t.isolated_scatter())
        .with("t_undone_relative_std", t.t_undone_scatter())
        .with("depth_touch_frames", t.depth_frames)
        .with("depth_touched", t.depth_frames > 0)
        .with("field_relative_std", t.field_scatter())
        .with(
            "shot_flux_normalised_relative_std",
            t.shot_flux_normalised(),
        )
        .with(
            "input_flux_normalised_relative_std",
            t.input_flux_normalised(),
        )
        .with(
            "isolated_flux_normalised_relative_std",
            t.isolated_flux_normalised(),
        )
        .with(
            "t_undone_flux_normalised_relative_std",
            t.t_undone_flux_normalised(),
        )
        .with("crowded", t.crowded())
        .with(
            "sources_within_reach",
            t.crowding
                .as_ref()
                .map(|c| Json::Array(c.iter().map(Within::json).collect())),
        )
        .with("nearest_drawn_kind", nearest.map(|n| n.source.kind.key()))
        .with("nearest_drawn_id", nearest.map(|n| n.source.id))
        .with(
            "nearest_drawn_magnitude",
            nearest.and_then(|n| n.source.magnitude),
        )
        .with("nearest_drawn_dx_px", nearest.map(|n| n.offset[0]))
        .with("nearest_drawn_dy_px", nearest.map(|n| n.offset[1]))
        .with("nearest_drawn_chebyshev_px", nearest.map(|n| n.distance))
        .with(
            "nearest_drawn_flux_ratio",
            nearest.and_then(|n| n.flux_ratio),
        )
}

/// The complete tracks of one class, with their indices.
pub(super) fn members(tracks: &[Track], class: Class) -> Vec<(usize, &Track)> {
    tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.class() == Some(class))
        .collect()
}

/// The largest of `values`; `None` without values or if one of them is undefined.
fn largest_defined(mut values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    values.try_fold(None, |m: Option<f64>, v| {
        v.map(|v| Some(m.map_or(v, |m| m.max(v))))
    })?
}

/// One track of a class's list: its report (`track_fields`) and the value its class gates,
/// undivided (L33) and flux-normalised (L36).
fn list_entry(id: Json, t: &Track, class: Class) -> Json {
    track_fields(id, t)
        .with("gated_relative_std", t.gated(class))
        .with(
            "gated_flux_normalised_relative_std",
            t.gated_flux_normalised(class),
        )
}

/// One class's report. L33 (2), kept with its meaning as diagnostics: its size; its largest
/// undivided scatter in the shot, in the composite input, isolated and with T undone; the
/// undivided gated value over all its tracks (`null` if one of them has none); its worst track by
/// that value, an undefined value counting as the worst; the tracks above 2 %. L36 (2), (3): the
/// crowding-tested, crowded and uncrowded tracks; the largest flux-normalised gated value over the
/// uncrowded tracks (`null` if one of them has none or a track is untested), its worst track; the
/// crowded tracks' largest values; the largest field-factor scatter; and every track of the class,
/// worst flux-normalised value first.
pub(super) fn class_report(
    class: Class,
    members: &[(usize, &Track)],
    id: &dyn Fn(usize) -> Json,
) -> Json {
    let largest = |set: &[&(usize, &Track)], value: &dyn Fn(&Track) -> Option<f64>| {
        set.iter()
            .filter_map(|(_, t)| value(t))
            .max_by(f64::total_cmp)
    };
    let all: Vec<&(usize, &Track)> = members.iter().collect();
    let undefined = members
        .iter()
        .filter(|(_, t)| t.gated(class).is_none())
        .count();
    let worst = members
        .iter()
        .max_by(|a, b| worse(a.1.gated(class), b.1.gated(class)));
    let above = |t: &Track| t.gated(class).is_some_and(|v| v > PAN_LIMIT);
    let tested = members
        .iter()
        .filter(|(_, t)| t.crowded().is_some())
        .count();
    let uncrowded: Vec<&(usize, &Track)> = members
        .iter()
        .filter(|(_, t)| t.crowded() == Some(false))
        .collect();
    let crowded: Vec<&(usize, &Track)> = members
        .iter()
        .filter(|(_, t)| t.crowded() == Some(true))
        .collect();
    let flux = |t: &Track| t.gated_flux_normalised(class);
    let flux_undefined = uncrowded.iter().filter(|(_, t)| flux(t).is_none()).count();
    let flux_worst = uncrowded.iter().max_by(|a, b| worse(flux(a.1), flux(b.1)));
    let mut ranked: Vec<&(usize, &Track)> = members.iter().collect();
    ranked.sort_by(|a, b| worse(flux(b.1), flux(a.1)).then(a.0.cmp(&b.0)));
    Json::object()
        .with("size", members.len())
        .with("gated_on", class.gated_on())
        .with(
            "gated_relative_std_max",
            if undefined == 0 {
                largest(&all, &|t| t.gated(class))
            } else {
                None
            },
        )
        .with("gated_undefined_tracks", undefined)
        .with("shot_relative_std_max", largest(&all, &Track::shot_scatter))
        .with(
            "input_relative_std_max",
            largest(&all, &Track::input_scatter),
        )
        .with(
            "isolated_relative_std_max",
            largest(&all, &Track::isolated_scatter),
        )
        .with(
            "t_undone_relative_std_max",
            largest(&all, &Track::t_undone_scatter),
        )
        .with(
            "depth_touched_tracks",
            members.iter().filter(|(_, t)| t.depth_frames > 0).count(),
        )
        .with(
            "gated_above_2_percent_tracks",
            members.iter().filter(|(_, t)| above(t)).count(),
        )
        .with("worst_track", worst.map(|(j, t)| track_fields(id(*j), t)))
        .with("crowding_tested_tracks", tested)
        .with("crowded_tracks", crowded.len())
        .with("uncrowded_tracks", uncrowded.len())
        .with(
            "flux_normalised_relative_std_max",
            if tested == members.len() && flux_undefined == 0 {
                largest(&uncrowded, &flux)
            } else {
                None
            },
        )
        .with("flux_normalised_undefined_tracks", flux_undefined)
        .with(
            "flux_normalised_worst_track",
            flux_worst.map(|(j, t)| list_entry(id(*j), t, class)),
        )
        .with(
            "uncrowded_relative_std_max",
            largest_defined(uncrowded.iter().map(|(_, t)| t.gated(class))),
        )
        .with(
            "crowded_relative_std_max",
            largest(&crowded, &|t| t.gated(class)),
        )
        .with(
            "crowded_flux_normalised_relative_std_max",
            largest(&crowded, &flux),
        )
        .with(
            "crowded_isolated_relative_std_max",
            largest(&crowded, &Track::isolated_scatter),
        )
        .with(
            "crowded_above_2_percent_tracks",
            crowded.iter().filter(|(_, t)| above(t)).count(),
        )
        .with(
            "field_relative_std_max",
            largest(&all, &Track::field_scatter),
        )
        .with(
            "tracks",
            ranked
                .into_iter()
                .map(|(j, t)| list_entry(id(*j), t, class))
                .collect::<Vec<_>>(),
        )
}

/// The classes of one instant: every complete track falls in exactly one. With L36 (2)'s
/// population next to them: the uncrowded class (b) tracks and the uncrowded (b) and (c) tracks
/// with their share of the complete star tracks (`null` while a track of (b) or (c) is untested).
pub(super) fn classes_report(tracks: &[Track], id: &dyn Fn(usize) -> Json) -> Json {
    let complete = tracks.iter().filter(|t| t.complete()).count();
    let uncrowded = |class| {
        let members = members(tracks, class);
        members.iter().all(|(_, t)| t.crowded().is_some()).then(|| {
            members
                .iter()
                .filter(|(_, t)| t.crowded() == Some(false))
                .count()
        })
    };
    let resolved = uncrowded(Class::Resolved);
    let gated = resolved.zip(uncrowded(Class::Faint)).map(|(b, c)| b + c);
    Class::ALL.into_iter().fold(
        Json::object()
            .with("complete_tracks", complete)
            .with("uncrowded_resolved_tracks", resolved)
            .with("uncrowded_gated_tracks", gated)
            .with(
                "uncrowded_gated_share",
                gated.and_then(|n| (complete > 0).then(|| n as f64 / complete as f64)),
            ),
        |j, class| {
            j.with(
                class.key(),
                class_report(class, &members(tracks, class), id),
            )
        },
    )
}

/// L33 (5)'s O-U16-T tracks: up to five class (a) tracks with the largest undivided scatter of
/// the composite input in the pan, an undefined one first; worst first, equals by index.
pub(super) fn worst_occluded(class_a: &[(usize, &Track)]) -> Vec<usize> {
    ranked_five(class_a.iter(), Track::input_scatter)
}

/// L36 (4)'s O-U16-T tracks: up to five uncrowded class (a) tracks with the largest
/// flux-normalised composite input in the pan, an undefined one first; worst first, equals by
/// index. An untested track is not uncrowded.
pub(super) fn worst_uncrowded_occluded(class_a: &[(usize, &Track)]) -> Vec<usize> {
    ranked_five(
        class_a.iter().filter(|(_, t)| t.crowded() == Some(false)),
        Track::input_flux_normalised,
    )
}

fn ranked_five<'a>(
    tracks: impl Iterator<Item = &'a (usize, &'a Track)>,
    value: fn(&Track) -> Option<f64>,
) -> Vec<usize> {
    let mut ranked: Vec<(usize, Option<f64>)> = tracks.map(|(j, t)| (*j, value(t))).collect();
    ranked.sort_by(|a, b| worse(b.1, a.1).then(a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(O_U16_T_TRACKS)
        .map(|(j, _)| j)
        .collect()
}

/// The share of a series' variance that a straight line over the frame index explains (R²), and
/// the period in frames of the largest Fourier component of what the line leaves (`None` for a
/// series the line explains to rounding). O-U16-T (L33 (5)): a monotone trend points to the stars'
/// drift against the ground-fixed clouds (about 0.014 px per frame), a period of about 3.3 frames
/// to pixel-phase sampling at 0.3 px per frame.
pub(super) fn trend_and_period(v: &[f64]) -> (Option<f64>, Option<f64>) {
    let n = v.len();
    if n < 4 {
        return (None, None);
    }
    let count = n as f64;
    let centre = (count - 1.) / 2.;
    let mean = v.iter().sum::<f64>() / count;
    let sxx: f64 = (0..n)
        .map(|k| (k as f64 - centre) * (k as f64 - centre))
        .sum();
    let sxy: f64 = v
        .iter()
        .enumerate()
        .map(|(k, y)| (k as f64 - centre) * (y - mean))
        .sum();
    let slope = sxy / sxx;
    let residual: Vec<f64> = v
        .iter()
        .enumerate()
        .map(|(k, y)| y - mean - slope * (k as f64 - centre))
        .collect();
    let total: f64 = v.iter().map(|y| (y - mean) * (y - mean)).sum();
    let left: f64 = residual.iter().map(|r| r * r).sum();
    let r2 = (total > 0.).then(|| 1. - left / total);
    if left <= 1e-12 * total {
        return (r2, None);
    }
    let mut best: Option<(usize, f64)> = None;
    for f in 1..=n / 2 {
        let (mut re, mut im) = (0., 0.);
        for (k, r) in residual.iter().enumerate() {
            let (s, c) = det::sin_cos(std::f64::consts::TAU * ((f * k) % n) as f64 / count);
            re += r * c;
            im += r * s;
        }
        let power = re * re + im * im;
        if best.is_none_or(|(_, b)| power > b) {
            best = Some((f, power));
        }
    }
    (r2, best.map(|(f, _)| count / f as f64))
}

/// One pan of an O-U16-T track: its scatters undivided and flux-normalised, the trend and period
/// of T at its position and of its composite input, and the per-frame series with the field
/// factor.
fn series_report(t: &Track) -> Json {
    let list = |v: &[f64]| Json::Array(v.iter().map(|&x| x.into()).collect());
    let (t_r2, t_period) = trend_and_period(&t.t_centre);
    let (input_r2, input_period) = trend_and_period(&t.input);
    Json::object()
        .with("frames", t.shot.len())
        .with("input_relative_std", t.input_scatter())
        .with("shot_relative_std", t.shot_scatter())
        .with("isolated_relative_std", t.isolated_scatter())
        .with("t_undone_relative_std", t.t_undone_scatter())
        .with("field_relative_std", t.field_scatter())
        .with(
            "input_flux_normalised_relative_std",
            t.input_flux_normalised(),
        )
        .with(
            "t_undone_flux_normalised_relative_std",
            t.t_undone_flux_normalised(),
        )
        .with("depth_touch_frames", t.depth_frames)
        .with("t_centre_trend_r2", t_r2)
        .with("t_centre_period_frames", t_period)
        .with("input_trend_r2", input_r2)
        .with("input_period_frames", input_period)
        .with("x_px", list(&t.x))
        .with("y_px", list(&t.y))
        .with("field", list(&t.field))
        .with("t_centre", list(&t.t_centre))
        .with("t_aperture_min", list(&t.t_min))
        .with("t_aperture_mean", list(&t.t_mean))
        .with("t_aperture_max", list(&t.t_max))
        .with(
            "t_undone",
            Json::Array(t.t_undone.iter().map(|&v| v.into()).collect()),
        )
        .with("input", list(&t.input))
}

/// The clock-held repeats' values of the tracks `ranked`, by `value` on a complete repeat: the
/// largest defined one, and the tracks without one (no complete repeat, or an undefined value).
fn repeats(
    ranked: &[usize],
    held: &[(usize, Track)],
    value: fn(&Track) -> Option<f64>,
) -> (Option<f64>, usize) {
    let values: Vec<Option<f64>> = ranked
        .iter()
        .map(|j| {
            held.iter()
                .find(|(k, _)| k == j)
                .filter(|(_, t)| t.complete())
                .and_then(|(_, t)| value(t))
        })
        .collect();
    (
        values.iter().flatten().copied().max_by(f64::total_cmp),
        values.iter().filter(|v| v.is_none()).count(),
    )
}

/// O-U16-T at one instant. L33 (5), kept as diagnostics with their meaning: the class (a) tracks
/// whose aperture keeps T > 0 in all 64 frames and their largest undivided T-undone scatter; L33's
/// five worst tracks, ranked by undivided composite input over all class (a) tracks, and their
/// clock-held repeat's largest undivided composite input. L36 (4): the uncrowded class (a) tracks
/// (`null` while one is untested), those with T > 0 in all frames and their largest flux-normalised
/// T-undone value (`null` if one is undefined), and L36's five, ranked by flux-normalised composite
/// input over the uncrowded tracks, with their repeat's largest flux-normalised composite input
/// (and its undivided value). `held` holds the repeats of both selections; a track without a
/// complete repeat counts as undefined. Every repeated track is listed with its ranks, its pan and
/// its repeat.
pub(super) fn o_u16_t_report(
    class_a: &[(usize, &Track)],
    held: &[(usize, Track)],
    id: &dyn Fn(usize) -> Json,
) -> Json {
    let l33 = worst_occluded(class_a);
    let l36 = worst_uncrowded_occluded(class_a);
    let invertible: Vec<&(usize, &Track)> = class_a
        .iter()
        .filter(|(_, t)| t.t_undone_sums().is_some())
        .collect();
    let untested = class_a
        .iter()
        .filter(|(_, t)| t.crowded().is_none())
        .count();
    let uncrowded: Vec<&(usize, &Track)> = class_a
        .iter()
        .filter(|(_, t)| t.crowded() == Some(false))
        .collect();
    let uncrowded_invertible: Vec<&&(usize, &Track)> = uncrowded
        .iter()
        .filter(|(_, t)| t.t_undone_sums().is_some())
        .collect();
    let (l33_max, l33_undefined) = repeats(&l33, held, Track::input_scatter);
    let (l36_max, l36_undefined) = repeats(&l36, held, Track::input_flux_normalised);
    let (l36_undivided, _) = repeats(&l36, held, Track::input_scatter);
    let mut listed = l36.clone();
    listed.extend(l33.iter().filter(|j| !l36.contains(j)));
    Json::object()
        .with("class_a_tracks", class_a.len())
        .with("t_undone_tracks", invertible.len())
        .with(
            "t_undone_relative_std_max",
            largest_defined(invertible.iter().map(|(_, t)| t.t_undone_scatter())),
        )
        .with("clock_held_tracks", l33.len())
        .with("clock_held_input_relative_std_max", l33_max)
        .with("clock_held_undefined_tracks", l33_undefined)
        .with("crowding_untested_tracks", untested)
        .with(
            "uncrowded_class_a_tracks",
            (untested == 0).then_some(uncrowded.len()),
        )
        .with(
            "flux_normalised_t_undone_tracks",
            uncrowded_invertible.len(),
        )
        .with(
            "flux_normalised_t_undone_relative_std_max",
            largest_defined(
                uncrowded_invertible
                    .iter()
                    .map(|(_, t)| t.t_undone_flux_normalised()),
            ),
        )
        .with("flux_normalised_clock_held_tracks", l36.len())
        .with("flux_normalised_clock_held_input_relative_std_max", l36_max)
        .with("flux_normalised_clock_held_undefined_tracks", l36_undefined)
        .with(
            "flux_normalised_clock_held_undivided_input_relative_std_max",
            l36_undivided,
        )
        .with(
            "tracks",
            listed
                .iter()
                .map(|j| {
                    let pan = class_a.iter().find(|(k, _)| k == j).map(|(_, t)| *t);
                    let repeat = held.iter().find(|(k, _)| k == j).map(|(_, t)| t);
                    let rank = |list: &[usize]| list.iter().position(|k| k == j);
                    track_fields(id(*j), pan.or(repeat).unwrap_or(&Track::default()))
                        .with("rank_l36", rank(&l36))
                        .with("rank_l33", rank(&l33))
                        .with("pan", pan.map(series_report))
                        .with("clock_held", repeat.map(series_report))
                })
                .collect::<Vec<_>>(),
        )
}

/// L33 (4)'s still pixel of an aperture: its centre (index `centre`) unless a channel reached code
/// 255 there in a still frame; then the unclipped pixel with the largest mean code luminance, the
/// first of equals; `None` if every pixel clipped.
pub(super) fn still_pixel(samples: &[Vec<f64>], clipped: &[bool], centre: usize) -> Option<usize> {
    if !clipped[centre] {
        return Some(centre);
    }
    let mut best: Option<(usize, f64)> = None;
    for (k, v) in samples.iter().enumerate() {
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        if !clipped[k] && best.is_none_or(|(_, b)| mean > b) {
            best = Some((k, mean));
        }
    }
    best.map(|(k, _)| k)
}

/// A planetary point's report: L33 (4)'s on/off contrast (round 2's largest channel step and the
/// stars' Rec. 709-weighted step) and L36 (6)'s 8-code measure, the larger of the two; the still at
/// the centre and under the clipped-centre rule over the `side` × `side` aperture; the pan with its
/// class, undivided and flux-normalised (L36 (3)), and its isolated value, the point's own splat
/// alone (L36 (2), reported for a crowded point); and its crowding in its own aimed pan (L36 (2)).
pub(super) fn point_report(
    id: Json,
    (channel_codes, weighted_codes): (u8, f64),
    (samples, clipped, side): (&[Vec<f64>], &[bool], usize),
    t: &Track,
) -> Json {
    let centre = side * side / 2;
    let std = |k: usize| metrics::shimmer(&samples[k]).map(|s| s.0);
    let read = still_pixel(samples, clipped, centre);
    let offset = |k: usize| {
        let half = (side / 2) as i64;
        Json::Array(vec![
            ((k % side) as i64 - half).into(),
            ((k / side) as i64 - half).into(),
        ])
    };
    let raw = relative(&t.raw);
    track_fields(id, t)
        .with("source_contrast_codes", channel_codes)
        .with("on_off_codes", weighted_codes)
        .with(
            "on_off_codes_max",
            f64::from(channel_codes).max(weighted_codes),
        )
        .with("still_std", std(centre))
        .with("still_centre_clipped", clipped[centre])
        .with("still_read_offset_px", read.map(offset))
        .with("still_read_std", read.and_then(std))
        .with("pan_raw_relative_std", raw)
        .with("pan_ring_relative_std", relative(&t.ring9))
        .with("pan_relative_std", raw)
        .with("pan_class", t.class().map(Class::key))
        .with("pan_shot_relative_std", t.shot_scatter())
        .with("pan_input_relative_std", t.input_scatter())
        .with(
            "pan_shot_flux_normalised_relative_std",
            t.shot_flux_normalised(),
        )
        .with(
            "pan_input_flux_normalised_relative_std",
            t.input_flux_normalised(),
        )
        .with("pan_isolated_relative_std", t.isolated_scatter())
        .with(
            "pan_isolated_flux_normalised_relative_std",
            t.isolated_flux_normalised(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `w` × `h` frame: sky 0.125 in the shot and 0.25 in the composite input (P = 2), clear
    /// (T = 1), no geometry, codes 10, a focal length of `w` pixels.
    fn frame(w: usize, h: usize) -> Readout {
        Readout {
            width: w,
            height: h,
            image: RgbaImage {
                width: w as u32,
                height: h as u32,
                srgb: true,
                pixels: [10, 10, 10, 255].repeat(w * h),
            },
            shot: vec![0.125; w * h],
            hdr: vec![0.125; w * h],
            exposure: 2.,
            t: vec![1.; w * h],
            depth: vec![false; w * h],
            focal: w as f64,
        }
    }

    #[test]
    fn u16_median_of_odd_even_and_empty_rings() {
        assert_eq!(median(&mut [3., 1., 2.]), 2.);
        assert_eq!(median(&mut [4., 1., 3., 2.]), 2.5);
        assert!(median(&mut []).is_nan());
    }

    #[test]
    fn u16_the_17_to_20_px_ring_stays_outside_the_glare() {
        // Round 2's annulus at the sensor edge: `u16_shot_annulus_preserves_flux_at_the_sensor_edge`.
        // A glare reaching 16 px (0.01 / d over the sky) lifts round 2's ring and takes 0.0625 off
        // the star; the 17–20 px ring stays on the sky, and a neighbouring star in it does not move
        // its median. The aperture keeps the star's own glare: 8 · 0.01 + 16 · 0.005.
        let (x, y) = (40usize, 40usize);
        let (raw, near, far) = sums(x, y, (80, 80), |col, row| {
            let d = x.abs_diff(col).max(y.abs_diff(row));
            if (col, row) == (x, y) {
                0.625
            } else if d <= 16 {
                0.125 + 0.01 / d as f64
            } else if col.abs_diff(x + 18) <= 1 && row.abs_diff(y) <= 1 {
                5.
            } else {
                0.125
            }
        });
        assert!(
            (raw - 25. * far - 0.66).abs() < 1e-12,
            "{}",
            raw - 25. * far
        );
        assert!(
            (raw - 25. * near - 0.5975).abs() < 1e-12,
            "{}",
            raw - 25. * near
        );
        assert_eq!(aperture(&[1.; 100], 10, 4, 4), 25.);
    }

    #[test]
    fn u16_bilinear_t_between_pixel_centres() {
        // Two columns, T 0 and 1: centres at x 0.5 and 1.5.
        let field = [0., 1., 0., 1.];
        assert_eq!(bilinear(&field, (2, 2), (0.5, 0.5)), 0.);
        assert_eq!(bilinear(&field, (2, 2), (1.0, 1.0)), 0.5);
        assert_eq!(bilinear(&field, (2, 2), (1.25, 0.75)), 0.75);
        assert_eq!(bilinear(&field, (2, 2), (9., -3.)), 1.);
    }

    #[test]
    fn u16_classes_from_t_codes_and_mean_signal() {
        use Class::*;
        // (a): T varies by more than 1 % of its largest value, or the aperture is opaque.
        assert_eq!(Class::of(0.25, 0.75, 10, 5.), Occluded);
        assert_eq!(Class::of(0., 0., 10, 5.), Occluded);
        assert_eq!(Class::of(f64::NAN, f64::NAN, 10, 5.), Occluded);
        assert_eq!(Class::of(0.989, 1., 10, 5.), Occluded);
        // Exactly 1 % is not occluded (1 / 100 rounds to the constant 0.01); just above it is.
        assert_eq!(Class::of(99., 100., 10, 5.), Resolved);
        assert_eq!(Class::of(98.99, 100., 10, 5.), Occluded);
        assert_eq!(Class::of(0.995, 1., 10, 0.7), Resolved);
        // (b) needs no clipped code and a mean shot sum of at least 0.7.
        assert_eq!(Class::of(1., 1., 254, 0.7), Resolved);
        assert_eq!(Class::of(1., 1., 255, 9.), Faint);
        assert_eq!(Class::of(1., 1., 200, 0.699), Faint);
        assert_eq!(Class::of(1., 1., 200, f64::NAN), Faint);
        assert_eq!(
            Class::ALL.map(Class::key),
            ["a", "b", "c"],
            "every complete track falls in exactly one class"
        );
    }

    #[test]
    fn u16_track_samples_the_shot_input_t_depth_and_codes() {
        let (w, h) = (48usize, 48usize);
        let mut r = frame(w, h);
        let (x, y) = (24usize, 24usize);
        // A star of 1.0 (shot) at the centre; T 0.5 on the aperture's left column, geometry in its
        // top-right corner; one channel at 255 there.
        r.shot[y * w + x] += 1.;
        r.hdr[y * w + x] += 1.;
        for row in y - 2..=y + 2 {
            r.t[row * w + x - 2] = 0.5;
        }
        r.depth[(y - 2) * w + x + 2] = true;
        r.image.pixels[4 * ((y - 2) * w + x + 2)] = 255;
        let isolated = {
            let mut f = vec![0.; w * h];
            f[y * w + x] = 0.75;
            f[y * w + x - 2] = 0.25;
            f
        };
        let mut t = Track::default();
        t.sample(&r, (24.5, 24.25), Some(isolated.as_slice()));
        assert_eq!(t.raw, [25. * 0.125 + 1.]);
        assert_eq!((t.ring9[0], t.shot[0]), (1., 1.));
        assert_eq!(t.input, [2.]);
        assert_eq!(t.hdr9, [1.]);
        assert_eq!(t.isolated, [1.]);
        assert_eq!(t.t_undone, [Some(0.75 + 0.25 / 0.5)]);
        assert_eq!((t.t_min[0], t.t_max[0], t.t_mean[0]), (0.5, 1., 0.9));
        assert_eq!((t.t_centre[0], t.x[0], t.y[0]), (1., 24.5, 24.25));
        assert_eq!((t.depth_frames, t.peak), (1, 255));
        assert_eq!(t.field, [field_factor((w, h), 48., (24.5, 24.25))]);
        assert_eq!(t.positions(), [[24.5, 24.25]]);
        // An opaque aperture pixel leaves no T-undone sum.
        r.t[y * w + x + 1] = 0.;
        t.sample(&r, (24.5, 24.5), Some(isolated.as_slice()));
        assert_eq!(t.t_undone[1], None);
        assert_eq!(t.t_undone_sums(), None);
        assert_eq!(t.t_range(), Some((0., 1.)));
        // 64 frames make the track complete; the class follows its T. Crowding is untested until
        // the probe tests it.
        let mut clear = Track::default();
        let r = frame(w, h);
        let dark = vec![0.; w * h];
        for k in 0..PAN_FRAMES {
            clear.sample(&r, (20. + 0.3 * k as f64, 24.5), Some(dark.as_slice()));
        }
        assert!(clear.complete() && t.class().is_none());
        assert_eq!(clear.class(), Some(Class::Faint));
        assert_eq!(clear.t_undone_sums(), Some(vec![0.; PAN_FRAMES]));
        assert_eq!(clear.x[63], 20. + 0.3 * 63.);
        assert_eq!(clear.crowded(), None);
        // A track with fewer positions than drawn fields stays untested.
        t.test_crowding(&[Field::default()], (Kind::Star, 1), 1.);
        assert_eq!(t.crowded(), None);
        clear.test_crowding(&vec![Field::default(); PAN_FRAMES], (Kind::Star, 1), 1.);
        assert_eq!((clear.crowded(), clear.nearest), (Some(false), None));
    }

    /// A complete synthetic track: shot, input and T-undone sums `level · (1 + wobble·(−1)^k)`,
    /// T within [t_min, 1], `peak` as its largest code, the field factor 1, uncrowded.
    fn track(level: f64, wobble: f64, t_min: f64, peak: u8) -> Track {
        let series: Vec<f64> = (0..PAN_FRAMES)
            .map(|k| level * (1. + if k % 2 == 0 { wobble } else { -wobble }))
            .collect();
        Track {
            x: vec![0.; PAN_FRAMES],
            y: vec![0.; PAN_FRAMES],
            raw: series.clone(),
            ring9: series.clone(),
            shot: series.clone(),
            input: series.clone(),
            hdr9: series.clone(),
            isolated: series.clone(),
            t_undone: series.iter().map(|&v| Some(v)).collect(),
            t_centre: vec![1.; PAN_FRAMES],
            t_min: vec![t_min; PAN_FRAMES],
            t_mean: vec![1.; PAN_FRAMES],
            t_max: vec![1.; PAN_FRAMES],
            depth_frames: 0,
            peak,
            field: vec![1.; PAN_FRAMES],
            crowding: Some(Vec::new()),
            nearest: None,
        }
    }

    /// A star `dx`, `dy` px from the tracked position of `track`'s first frame, within reach.
    fn neighbour(id: u64, dx: f64, dy: f64, ratio: f64) -> Within {
        Within {
            kind: Kind::Star,
            id,
            magnitude: Some(3.),
            still_offset: Some([dx, dy]),
            least: dx.abs().max(dy.abs()),
            frames: PAN_FRAMES,
            flux_ratio: Some(ratio),
        }
    }

    /// The field factor that makes `level · (1 ± wobble)` a constant once divided out.
    fn wobbling_field(wobble: f64) -> Vec<f64> {
        (0..PAN_FRAMES)
            .map(|k| 1. + if k % 2 == 0 { wobble } else { -wobble })
            .collect()
    }

    #[test]
    fn u16_class_reports_and_the_worst_track() {
        let mut tracks = vec![
            track(1., 0.01, 1., 200),  // (b), 1 %
            track(1., 0.015, 1., 200), // (b), 1.5 %
            track(0.5, 0.03, 1., 200), // (c) faint, 3 %, crowded
            track(2., 0.005, 1., 255), // (c) clipped, 0.5 %
            track(1., 0.05, 0.5, 200), // (a), 5 %
            Track::default(),          // left the sensor: no class
            track(1., 0.025, 1., 200), // (b), 2.5 % undivided, the field factor alone
        ];
        tracks[2].crowding = Some(vec![neighbour(9, 3.38, -2.75, 3.58)]);
        tracks[6].field = wobbling_field(0.025);
        let id = |j: usize| Json::object().with("index", j);
        let j = classes_report(&tracks, &id);
        let at = |p: &str| j.at(p).cloned().unwrap_or(Json::Null);
        assert_eq!(at("complete_tracks"), 6.into());
        for (class, size) in [("a", 1), ("b", 3), ("c", 2)] {
            assert_eq!(at(&format!("{class}.size")), size.into(), "{class}");
        }
        let close = |p: &str, v: f64| {
            let got = j.at(p).and_then(Json::as_f64).unwrap();
            assert!((got - v).abs() < 1e-12, "{p}: {got}");
        };
        // L33's undivided values stay: every track of the class, crowded or not.
        close("b.gated_relative_std_max", 0.025);
        close("c.gated_relative_std_max", 0.03);
        close("a.gated_relative_std_max", 0.05);
        assert_eq!(at("b.worst_track.index"), 6.into());
        assert_eq!(at("c.worst_track.index"), 2.into());
        assert_eq!(at("c.worst_track.clipped"), false.into());
        assert_eq!(at("a.worst_track.t_min"), 0.5.into());
        // L36: the uncrowded tracks, flux-normalised. Track 6's 2.5 % is its field factor alone, and
        // the crowded track 2 is reported, not in the class's value.
        close("b.flux_normalised_relative_std_max", 0.015);
        close("c.flux_normalised_relative_std_max", 0.005);
        close("a.flux_normalised_relative_std_max", 0.05);
        assert_eq!(at("b.flux_normalised_worst_track.index"), 1.into());
        assert_eq!(at("c.flux_normalised_worst_track.index"), 3.into());
        for (class, tested, crowded, uncrowded, above) in
            [("a", 1, 0, 1, 1), ("b", 3, 0, 3, 1), ("c", 2, 1, 1, 1)]
        {
            for (key, value) in [
                ("crowding_tested_tracks", tested),
                ("crowded_tracks", crowded),
                ("uncrowded_tracks", uncrowded),
                ("gated_above_2_percent_tracks", above),
            ] {
                assert_eq!(at(&format!("{class}.{key}")), value.into(), "{class}.{key}");
            }
        }
        close("c.crowded_relative_std_max", 0.03);
        close("c.crowded_flux_normalised_relative_std_max", 0.03);
        close("c.crowded_isolated_relative_std_max", 0.03);
        assert_eq!(at("c.crowded_above_2_percent_tracks"), 1.into());
        assert_eq!(at("b.crowded_relative_std_max"), Json::Null);
        close("c.uncrowded_relative_std_max", 0.005);
        close("b.field_relative_std_max", 0.025);
        // The population of L36 (2): uncrowded (b) and (b) with (c) against the complete tracks.
        assert_eq!(at("uncrowded_resolved_tracks"), 3.into());
        assert_eq!(at("uncrowded_gated_tracks"), 4.into());
        close("uncrowded_gated_share", 4. / 6.);
        // Every track, worst flux-normalised value first, with its values and its crowding.
        assert_eq!(at("c.tracks.0.index"), 2.into());
        assert_eq!(at("c.tracks.1.index"), 3.into());
        assert_eq!(at("b.tracks.0.index"), 1.into());
        assert_eq!(at("b.tracks.2.index"), 6.into());
        close("b.tracks.2.gated_relative_std", 0.025);
        close("b.tracks.2.field_relative_std", 0.025);
        close("b.tracks.2.gated_flux_normalised_relative_std", 0.);
        close("b.tracks.2.input_flux_normalised_relative_std", 0.);
        assert_eq!(at("c.tracks.0.crowded"), true.into());
        assert_eq!(at("c.tracks.1.crowded"), false.into());
        assert_eq!(at("c.tracks.0.sources_within_reach.0.kind"), "star".into());
        close("c.tracks.0.sources_within_reach.0.still_dx_px", 3.38);
        close("c.tracks.0.sources_within_reach.0.least_chebyshev_px", 3.38);
        close("c.tracks.0.sources_within_reach.0.flux_ratio", 3.58);
        assert_eq!(at("c.tracks.1.peak_code"), 255.into());
        assert_eq!(at("a.tracks.0.t_min"), 0.5.into());
        // An undefined value leaves the class without a value and is its worst track. A crowded
        // track's undefined value does not; an untested track leaves the class without a value.
        let mut dark = tracks.clone();
        dark[3].input = vec![0.; PAN_FRAMES];
        let j = classes_report(&dark, &id);
        assert_eq!(j.at("c.gated_relative_std_max"), Some(&Json::Null));
        assert_eq!(j.at("c.gated_undefined_tracks"), Some(&1.into()));
        assert_eq!(
            j.at("c.flux_normalised_relative_std_max"),
            Some(&Json::Null)
        );
        assert_eq!(j.at("c.flux_normalised_undefined_tracks"), Some(&1.into()));
        assert_eq!(j.at("c.flux_normalised_worst_track.index"), Some(&3.into()));
        let mut dark = tracks.clone();
        dark[2].input = vec![0.; PAN_FRAMES];
        let j = classes_report(&dark, &id);
        assert_eq!(j.at("c.gated_relative_std_max"), Some(&Json::Null));
        let got = j
            .at("c.flux_normalised_relative_std_max")
            .and_then(Json::as_f64);
        assert!(got.is_some_and(|v| (v - 0.005).abs() < 1e-12), "{got:?}");
        let mut untested = tracks;
        untested[0].crowding = None;
        let j = classes_report(&untested, &id);
        assert_eq!(
            j.at("b.flux_normalised_relative_std_max"),
            Some(&Json::Null)
        );
        assert_eq!(j.at("b.crowding_tested_tracks"), Some(&2.into()));
        assert_eq!(j.at("uncrowded_resolved_tracks"), Some(&Json::Null));
        assert_eq!(j.at("uncrowded_gated_share"), Some(&Json::Null));
    }

    #[test]
    fn u16_field_factor_at_the_centre_and_a_corner() {
        // 1 / cos³ of the angle to the image axis: 1 at the centre (w/2, h/2), 2^1.5 at r = f.
        let f = 540. / std::f64::consts::FRAC_PI_6.tan();
        assert_eq!(field_factor((1920, 1080), f, (960., 540.)), 1.);
        assert!((field_factor((100, 100), 10., (60., 50.)) - 2f64.powf(1.5)).abs() < 1e-12);
        // The night view's corner, 1,101.5 px from the centre with f = 935.3 px: the ray to it
        // leaves the axis at cos = f / sqrt(f² + r²), so Φ = 1 / cos³, about 3.69.
        let r2 = 960f64 * 960. + 540. * 540.;
        let cos = f / (f * f + r2).sqrt();
        let corner = field_factor((1920, 1080), f, (0., 0.));
        assert!((corner * cos.powi(3) - 1.).abs() < 1e-12, "{corner}");
        assert!((3.68..3.70).contains(&corner), "{corner}");
        assert_eq!(field_factor((1920, 1080), f, (1920., 1080.)), corner);
        // A constant star at the left edge moves about 0.6 px per frame; its sums carry the field
        // factor alone, about 1.8 % std/mean, and dividing it out leaves nothing (the splat's own
        // test: `u16_flux_normalised_sum_of_a_constant_star_panned_along_the_edge`).
        let mut t = track(1., 0., 1., 200);
        t.field = (0..PAN_FRAMES)
            .map(|k| field_factor((1920, 1080), f, (40. + 0.6 * k as f64, 540.)))
            .collect();
        t.shot = t.field.iter().map(|v| 0.9 * v).collect();
        t.input = t.field.iter().map(|v| 0.5 * v).collect();
        t.isolated = t.field.iter().map(|v| 0.25 * v).collect();
        let field = t.field_scatter().unwrap();
        assert!((0.017..0.019).contains(&field), "{field}");
        assert!((t.gated(Class::Resolved).unwrap() - field).abs() < 1e-12);
        for class in Class::ALL {
            assert!(t.gated_flux_normalised(class).unwrap() < 1e-12, "{class:?}");
        }
        assert!(t.input_flux_normalised().unwrap() < 1e-12);
        assert!(t.isolated_flux_normalised().unwrap() < 1e-12);
        // A series without one value per frame has no flux-normalised value.
        t.field.pop();
        assert_eq!(t.gated_flux_normalised(Class::Faint), None);
    }

    fn star(id: u64, x: f64, y: f64, luminance: f64) -> Source {
        Source::point(Kind::Star, id, Some(4.), [x, y], luminance)
    }

    #[test]
    fn u16_crowding_reach_is_strictly_less_than_5_px() {
        // L36 (2): another drawn source less than 5 px from the tracked position in x and in y.
        let at = [[100., 100.]];
        let crowds =
            |s: Source| !crowding(&at, &[Field::new(vec![s])], (Kind::Star, 1), 1.).is_empty();
        for (dx, dy) in [
            (4.99, 4.99),
            (-4.99, 4.99),
            (4.99, -4.99),
            (-4.99, -4.99),
            (0., 0.),
        ] {
            assert!(
                crowds(star(2, 100. + dx, 100. + dy, 1.)),
                "({dx}, {dy}) crowds"
            );
        }
        // 5.00 px in either axis does not crowd: round 3's probe counted it, L36 reverses that.
        for (dx, dy) in [
            (5., 0.),
            (-5., 0.),
            (0., 5.),
            (0., -5.),
            (5., 4.99),
            (4.99, -5.),
            (5., 5.),
        ] {
            assert!(
                !crowds(star(2, 100. + dx, 100. + dy, 1.)),
                "({dx}, {dy}) does not"
            );
        }
        // The track's own star is never its own neighbour.
        assert!(!crowds(star(1, 100.5, 100.5, 1.)));
        // A pair that comes within reach in one frame only crowds: the neighbour stands 6, 4.9 and
        // 5.5 px away in x in three frames, 1 px in y.
        let fields: Vec<Field> = [6., 4.9, 5.5]
            .iter()
            .map(|dx| Field::new(vec![star(2, 100. + dx, 101., 0.5)]))
            .collect();
        let w = crowding(&[[100., 100.]; 3], &fields, (Kind::Star, 1), 2.);
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].kind, w[0].id, w[0].frames), (Kind::Star, 2, 1));
        assert_eq!(w[0].still_offset, Some([6., 1.]));
        assert!((w[0].least - 4.9).abs() < 1e-12);
        assert_eq!(w[0].flux_ratio, Some(0.25));
        // The same pair never within reach does not crowd.
        let far: Vec<Field> = [6., 5., 5.5]
            .iter()
            .map(|dx| Field::new(vec![star(2, 100. + dx, 101., 0.5)]))
            .collect();
        assert!(crowding(&[[100., 100.]; 3], &far, (Kind::Star, 1), 2.).is_empty());
    }

    #[test]
    fn u16_crowding_by_planetary_points_and_body_boxes() {
        let body = |min: [f64; 2], max: [f64; 2]| Source {
            kind: Kind::Body,
            id: 7,
            magnitude: None,
            min,
            max,
            luminance: 4.,
        };
        let at = [[50., 50.]];
        let crowd = |s: Source| crowding(&at, &[Field::new(vec![s])], (Kind::Star, 7), 1.);
        // A body crowds when a point of its box lies less than 5 px away in x and in y: here its
        // nearest point lies 4.99 px below the position, inside its x extent.
        let w = crowd(body([40., 54.99], [80., 70.]));
        assert_eq!((w.len(), w[0].kind, w[0].id), (1, Kind::Body, 7));
        assert!((w[0].least - 4.99).abs() < 1e-12);
        assert_eq!(w[0].still_offset.map(|o| o[0]), Some(0.));
        assert!(crowd(body([40., 55.], [80., 70.])).is_empty());
        // Diagonally: 4.99 px in both axes crowds, 5 px in one does not.
        assert_eq!(crowd(body([54.99, 54.99], [60., 60.])).len(), 1);
        assert!(crowd(body([54.99, 55.], [60., 60.])).is_empty());
        // A box around the position: distance 0.
        let w = crowd(body([45., 45.], [60., 60.]));
        assert_eq!((w[0].least, w[0].still_offset), (0., Some([0., 0.])));
        assert_eq!(w[0].flux_ratio, Some(4.));
        // A planetary point crowds like a star. A body is never its own source, as a point or as a
        // box; a star with the same id is another source.
        let point = Source::point(Kind::Point, 7, None, [52., 47.], 0.5);
        let sources = vec![point, body([49., 49.], [51., 51.]), star(7, 53., 50., 2.)];
        let own_body = crowding(&at, &[Field::new(sources.clone())], (Kind::Point, 7), 1.);
        assert_eq!(own_body.len(), 1);
        assert_eq!((own_body[0].kind, own_body[0].id), (Kind::Star, 7));
        let own_star = crowding(&at, &[Field::new(sources.clone())], (Kind::Star, 7), 1.);
        assert_eq!(own_star.len(), 1);
        assert_eq!(own_star[0].kind, Kind::Point);
        // A body that is a point in one frame and a box in the next is one source.
        let fields = [
            Field::new(vec![Source::point(Kind::Point, 8, None, [53., 50.], 1.)]),
            Field::new(vec![Source {
                id: 8,
                ..body([51., 49.], [53., 51.])
            }]),
        ];
        let w = crowding(&[[50., 50.]; 2], &fields, (Kind::Star, 1), 1.);
        assert_eq!((w.len(), w[0].kind, w[0].frames), (1, Kind::Point, 2));
        assert_eq!(w[0].least, 1.);
        // The nearest drawn source at the still pose, by Chebyshev distance, whatever its reach.
        let field = Field::new(vec![
            star(3, 70., 52., 1.),
            star(4, 58., 64., 1.),
            body([30., 20.], [44., 30.]),
        ]);
        let n = nearest([50., 50.], &field, (Kind::Star, 1), 2.).unwrap();
        assert_eq!((n.source.id, n.offset, n.distance), (4, [8., 14.], 14.));
        assert_eq!(n.flux_ratio, Some(0.5));
        let mut t = track(1., 0.01, 1., 200);
        t.x = vec![50.; PAN_FRAMES];
        t.y = vec![50.; PAN_FRAMES];
        t.test_crowding(&vec![field; PAN_FRAMES], (Kind::Star, 1), 2.);
        assert_eq!(t.crowded(), Some(false));
        let j = track_fields(Json::object(), &t);
        assert_eq!(j.get("nearest_drawn_kind"), Some(&"star".into()));
        assert_eq!(j.get("nearest_drawn_chebyshev_px"), Some(&14.0.into()));
        assert_eq!(
            j.get("sources_within_reach"),
            Some(&Json::Array(Vec::new()))
        );
    }

    #[test]
    fn u16_o_u16_t_reports_t_undone_and_the_clock_held_repeat() {
        let mut tracks = vec![
            track(1., 0.05, 0.5, 200),
            track(1., 0.02, 0.5, 200),
            track(1., 0.04, 0.0, 200),
            track(1., 0.03, 0.5, 200),
            track(1., 0.01, 0.5, 200),
        ];
        // Track 0 scatters 5 % undivided, its field factor alone: flux-normalised 0. Track 2 is
        // opaque somewhere: no T-undone sum. Track 3 is crowded; its T-undone sums scatter 2.5 %.
        tracks[0].field = wobbling_field(0.05);
        tracks[2].t_undone[7] = None;
        tracks[3].t_undone = track(1., 0.025, 0.5, 200).t_undone;
        tracks[3].crowding = Some(vec![neighbour(9, 1., 2., 0.4)]);
        let class_a = members(&tracks, Class::Occluded);
        assert_eq!(class_a.len(), 5);
        // L33's five by undivided input over all class (a) tracks; L36's by flux-normalised input
        // over the uncrowded ones.
        assert_eq!(worst_occluded(&class_a), [0, 2, 3, 1, 4]);
        assert_eq!(worst_uncrowded_occluded(&class_a), [2, 1, 4, 0]);
        // The repeats of both selections; track 4's left the sensor.
        let held = vec![
            (2, track(1., 0.01, 0.5, 200)),
            (1, track(1., 0.015, 0.5, 200)),
            (4, Track::default()),
            (0, track(1., 0.005, 0.5, 200)),
            (3, track(1., 0.03, 0.5, 200)),
        ];
        let id = |j: usize| Json::object().with("index", j);
        let j = o_u16_t_report(&class_a, &held, &id);
        let close = |p: &str, v: f64| {
            let got = j.at(p).and_then(Json::as_f64).unwrap();
            assert!((got - v).abs() < 1e-12, "{p}: {got}");
        };
        let count = |p: &str| j.at(p).and_then(Json::as_i64);
        // L33's values, with their meaning.
        assert_eq!(count("class_a_tracks"), Some(5));
        assert_eq!(count("t_undone_tracks"), Some(4));
        close("t_undone_relative_std_max", 0.05);
        assert_eq!(count("clock_held_tracks"), Some(5));
        close("clock_held_input_relative_std_max", 0.03);
        assert_eq!(count("clock_held_undefined_tracks"), Some(1));
        // L36 (4): uncrowded tracks, flux-normalised.
        assert_eq!(count("uncrowded_class_a_tracks"), Some(4));
        assert_eq!(count("crowding_untested_tracks"), Some(0));
        assert_eq!(count("flux_normalised_t_undone_tracks"), Some(3));
        close("flux_normalised_t_undone_relative_std_max", 0.02);
        assert_eq!(count("flux_normalised_clock_held_tracks"), Some(4));
        close("flux_normalised_clock_held_input_relative_std_max", 0.015);
        close(
            "flux_normalised_clock_held_undivided_input_relative_std_max",
            0.015,
        );
        assert_eq!(
            count("flux_normalised_clock_held_undefined_tracks"),
            Some(1)
        );
        // Every repeated track once: L36's five first, then L33's others, with both ranks.
        let listed: Vec<_> = (0..5)
            .map(|k| count(&format!("tracks.{k}.index")).unwrap())
            .collect();
        assert_eq!(listed, [2, 1, 4, 0, 3]);
        assert_eq!(count("tracks.3.rank_l36"), Some(3));
        assert_eq!(count("tracks.3.rank_l33"), Some(0));
        assert_eq!(j.at("tracks.4.rank_l36"), Some(&Json::Null));
        assert_eq!(j.at("tracks.4.crowded"), Some(&true.into()));
        assert_eq!(
            j.at("tracks.0.pan.t_centre")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(PAN_FRAMES)
        );
        close("tracks.0.clock_held.input_relative_std", 0.01);
        close("tracks.3.pan.input_flux_normalised_relative_std", 0.);
        assert_eq!(j.at("tracks.2.clock_held.frames"), Some(&0.into()));
        // An untested track is not uncrowded, and the uncrowded count is unknown.
        let mut untested = tracks.clone();
        untested[1].crowding = None;
        let class_a = members(&untested, Class::Occluded);
        assert_eq!(worst_uncrowded_occluded(&class_a), [2, 4, 0]);
        let j = o_u16_t_report(&class_a, &held, &id);
        assert_eq!(j.at("uncrowded_class_a_tracks"), Some(&Json::Null));
        // No class (a) track: nothing to repeat.
        let j = o_u16_t_report(&[], &[], &id);
        assert_eq!(j.at("class_a_tracks"), Some(&0.into()));
        assert_eq!(j.at("uncrowded_class_a_tracks"), Some(&0.into()));
        assert_eq!(j.at("t_undone_relative_std_max"), Some(&Json::Null));
        assert_eq!(
            j.at("flux_normalised_t_undone_relative_std_max"),
            Some(&Json::Null)
        );
        assert_eq!(j.at("clock_held_input_relative_std_max"), Some(&Json::Null));
        assert_eq!(j.at("flux_normalised_clock_held_tracks"), Some(&0.into()));
    }

    /// L36 (2): a body is a source by its hull's bounding box from 2 px of span on, in x or in y;
    /// below, it is a planetary point at its projected centre.
    #[test]
    fn u16_a_body_is_a_box_from_2_px_of_span() {
        let centre = [100.5, 50.5];
        let span = |dx: f64, dy: f64| ([100., 50.], [100. + dx, 50. + dy]);
        let point = Source::body(7, span(1.99, 1.99), centre, 3.);
        assert_eq!(
            (point.kind, point.min, point.max),
            (Kind::Point, centre, centre)
        );
        assert_eq!((point.id, point.magnitude, point.luminance), (7, None, 3.));
        for (dx, dy) in [(2., 0.5), (0.5, 2.), (2., 2.), (40., 30.)] {
            let body = Source::body(7, span(dx, dy), centre, 3.);
            assert_eq!(body.kind, Kind::Body, "{dx} {dy}");
            assert_eq!((body.min, body.max), span(dx, dy));
        }
    }

    /// L36 (2): a crowded point's pan is reported with its isolated value, undivided and
    /// flux-normalised (L39 (3) puts Zephyr's before the owner). `point_tracks` samples each frame
    /// with the point's own isolated field (`LinearReadback::point_field`); without it, as in round 4
    /// before the review, the value stays undefined.
    #[test]
    fn u16_a_crowded_point_reports_its_isolated_value() {
        let (w, h) = (96usize, 64usize);
        let point = |with_field: bool| {
            let mut t = Track::default();
            let mut fields = Vec::new();
            for k in 0..PAN_FRAMES {
                let (u, v): (f64, f64) = (30. + 0.3 * k as f64, 32.);
                let (x, y) = (u.floor() as usize, v.floor() as usize);
                let mut r = frame(w, h);
                r.shot[y * w + x] += 1.;
                r.hdr[y * w + x] += 1.;
                // The point alone: its light in the pixel that holds its centre.
                let mut alone = vec![0.; w * h];
                alone[y * w + x] = 2.;
                t.sample(&r, (u, v), with_field.then_some(alone.as_slice()));
                // A faint catalogue star 3 px to the right and 1 px down in every frame.
                fields.push(Field::new(vec![star(5, u + 3., v + 1., 1e-6)]));
            }
            t.test_crowding(&fields, (Kind::Point, 7), 10.);
            t
        };
        let still = vec![vec![0.5; 32]; 9];
        let report =
            |t: &Track| point_report(Json::object(), (255, 200.), (&still, &[false; 9], 3), t);
        let j = report(&point(true));
        assert_eq!(j.at("crowded"), Some(&true.into()));
        assert_eq!(j.at("sources_within_reach.0.kind"), Some(&"star".into()));
        assert_eq!(j.at("pan_isolated_relative_std"), Some(&0.0.into()));
        let normalised = j
            .at("pan_isolated_flux_normalised_relative_std")
            .and_then(Json::as_f64)
            .unwrap();
        // Divided by the field factor, a constant isolated sum carries the factor's trend alone.
        let expected = relative(
            &(0..PAN_FRAMES)
                .map(|k| 2. / field_factor((w, h), w as f64, (30. + 0.3 * k as f64, 32.)))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(
            expected > 0. && (normalised - expected).abs() < 1e-12,
            "{normalised}"
        );
        let j = report(&point(false));
        assert_eq!(j.at("crowded"), Some(&true.into()));
        assert_eq!(j.at("pan_isolated_relative_std"), Some(&Json::Null));
        assert_eq!(
            j.at("pan_isolated_flux_normalised_relative_std"),
            Some(&Json::Null)
        );
    }

    #[test]
    fn u16_trend_and_period_tell_drift_from_pixel_phase() {
        // Drift: a monotone ramp of T.
        let ramp: Vec<f64> = (0..64).map(|k| 0.8 + 0.001 * k as f64).collect();
        let (r2, period) = trend_and_period(&ramp);
        assert!((r2.unwrap() - 1.).abs() < 1e-9, "{r2:?}");
        assert_eq!(period, None);
        // Pixel phase: 20 cycles over 64 frames (3.2 frames per cycle) on a constant level.
        let phase: Vec<f64> = (0..64)
            .map(|k| 0.8 + 0.05 * det::sin(std::f64::consts::TAU * 20. * k as f64 / 64.))
            .collect();
        let (r2, period) = trend_and_period(&phase);
        assert!(r2.unwrap() < 0.05, "{r2:?}");
        assert_eq!(period, Some(3.2));
        assert_eq!(trend_and_period(&[1.; 64]), (None, None));
        assert_eq!(trend_and_period(&[1., 2.]), (None, None));
    }

    #[test]
    fn u16_clipped_centre_still_is_read_at_the_brightest_unclipped_pixel() {
        let samples = vec![vec![0.2; 4], vec![0.5; 4], vec![1.; 4], vec![0.5; 4]];
        assert_eq!(
            still_pixel(&samples, &[false, false, false, false], 2),
            Some(2)
        );
        assert_eq!(
            still_pixel(&samples, &[false, false, true, false], 2),
            Some(1)
        );
        assert_eq!(still_pixel(&samples, &[true; 4], 2), None);
        // The report keeps the centre value and reads the still at the chosen pixel.
        let mut t = track(1., 0.01, 1., 255);
        t.raw = vec![2.; PAN_FRAMES];
        let still: Vec<Vec<f64>> = (0..9)
            .map(|k| {
                if k == 4 {
                    vec![1.; 32]
                } else {
                    (0..32)
                        .map(|i| 0.1 * k as f64 + 0.001 * (i % 2) as f64)
                        .collect()
                }
            })
            .collect();
        let mut clipped = [false; 9];
        clipped[4] = true;
        clipped[8] = true;
        let j = point_report(Json::object(), (255, 120.5), (&still, &clipped, 3), &t);
        assert_eq!(j.at("still_std"), Some(&0.0.into()));
        assert_eq!(j.at("still_centre_clipped"), Some(&true.into()));
        assert_eq!(
            j.at("still_read_offset_px"),
            Some(&Json::Array(vec![0.into(), 1.into()]))
        );
        assert!((j.at("still_read_std").and_then(Json::as_f64).unwrap() - 0.0005).abs() < 1e-12);
        assert_eq!(j.at("pan_class"), Some(&"c".into()));
        assert_eq!(j.at("pan_raw_relative_std"), Some(&0.0.into()));
        assert_eq!(j.at("on_off_codes"), Some(&120.5.into()));
        // L36 (6): the 8 codes are the larger of the Rec. 709 step and the largest channel step.
        assert_eq!(j.at("on_off_codes_max"), Some(&255.0.into()));
        let j = point_report(Json::object(), (6, 7.5), (&still, &clipped, 3), &t);
        assert_eq!(j.at("on_off_codes_max"), Some(&7.5.into()));
        let j = point_report(Json::object(), (9, -1.), (&still, &clipped, 3), &t);
        assert_eq!(j.at("on_off_codes_max"), Some(&9.0.into()));
        // The pan's flux-normalised values and the crowding stand beside the undivided ones.
        assert!(
            (j.at("pan_input_flux_normalised_relative_std")
                .and_then(Json::as_f64)
                .unwrap()
                - 0.01)
                .abs()
                < 1e-12
        );
        assert_eq!(j.at("crowded"), Some(&false.into()));
    }
}
