//! Masked photometry. Never substitute a displayed code for raw radiance.
use super::{E5Shot, Frame, Json, Masks};
use cp_core::{det, math::DVec3};
use std::sync::LazyLock;

mod night;

const Y: DVec3 = DVec3::new(0.2126, 0.7152, 0.0722);
static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            det::powf((v + 0.055) / 1.055, 2.4)
        }
    })
});

#[derive(Default, Clone)]
pub(super) struct Stats {
    pub count: usize,
    pub black: usize,
    pub clipped: usize,
    code: f64,
    min: Option<f64>,
    max: Option<f64>,
    linear: DVec3,
    hdr: DVec3,
    hdr_count: usize,
    night_distribution: Option<Json>,
}

pub(super) fn ratio(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    let denominator = b?;
    (denominator > 0.)
        .then_some(a? / denominator)
        .filter(|v| v.is_finite())
}

fn code_y(rgb: [u8; 3]) -> f64 {
    // Integer weights preserve exact neutral thresholds such as 20
    // codes, which a binary 0.2126 + 0.7152 + 0.0722 can undershoot.
    let [r, g, b] = rgb.map(u32::from);
    f64::from(2126 * r + 7152 * g + 722 * b) / 10000.
}

impl Stats {
    pub fn record(&mut self, rgb: [u8; 3], hdr: Option<[f32; 3]>) {
        let y = code_y(rgb);
        self.count += 1;
        self.black += usize::from(y <= 1.);
        self.clipped += usize::from(rgb.contains(&255));
        self.code += y;
        self.min = Some(det::min(y, self.min.unwrap_or(y)));
        self.max = Some(det::max(y, self.max.unwrap_or(y)));
        self.linear += DVec3::from_array(rgb.map(|v| LINEAR[usize::from(v)]));
        if let Some(h) = hdr {
            self.hdr += DVec3::from_array(h.map(f64::from));
            self.hdr_count += 1;
        }
    }

    pub fn mean_code(&self) -> Option<f64> {
        self.fraction(self.code)
    }
    pub fn mean_linear(&self) -> Option<f64> {
        self.fraction(Y.dot(self.linear))
    }
    pub fn mean_hdr(&self) -> Option<f64> {
        (self.hdr_count == self.count)
            .then(|| self.fraction(Y.dot(self.hdr)))
            .flatten()
    }
    fn blue(&self) -> Option<f64> {
        ratio(Some(self.hdr.z), Some(self.hdr.element_sum()))
    }
    fn fraction(&self, x: f64) -> Option<f64> {
        ratio(Some(x), Some(self.count as f64))
    }
    pub fn summary(&self, name: &str, bit: usize) -> Json {
        let vector = |color: DVec3, n: usize| {
            if n == 0 {
                return Json::Null;
            }
            Json::from(
                (color / n as f64)
                    .to_array()
                    .into_iter()
                    .map(Json::from)
                    .collect::<Vec<_>>(),
            )
        };
        let row = Json::object()
            .with("mask", name)
            .with("bit", bit)
            .with("samples", self.count)
            .with("linear_rgb", vector(self.linear, self.count))
            .with("radiance_rgb", vector(self.hdr, self.hdr_count))
            .with("radiance_samples", self.hdr_count)
            .with("mean_code", value(self.mean_code()))
            .with("min_code", value(self.min))
            .with("max_code", value(self.max))
            .with(
                "codes_span",
                value(self.max.zip(self.min).map(|(a, b)| a - b)),
            )
            .with("clipped_pixels", self.clipped)
            .with("pixels_at_most_one_code", self.black);
        match &self.night_distribution {
            Some(values) => row.with("night_distribution", values.clone()),
            None => row,
        }
    }
}

fn value(v: Option<f64>) -> Json {
    v.map_or(Json::Null, Json::from)
}

#[derive(Default)]
pub(super) struct Checks {
    failed: bool,
    missing: bool,
    pub rows: Vec<Json>,
}
impl Checks {
    pub fn status(&self) -> &'static str {
        if self.failed {
            "failed"
        } else if self.missing || self.rows.is_empty() {
            "unmeasured"
        } else {
            "passed"
        }
    }
    pub fn check(&mut self, name: &str, result: Option<f64>, passes: impl FnOnce(f64) -> bool) {
        let result = result.filter(|v| v.is_finite());
        let status = match result.map(passes) {
            None => {
                self.missing = true;
                "unmeasured"
            }
            Some(false) => {
                self.failed = true;
                "failed"
            }
            Some(true) => "passed",
        };
        self.rows.push(
            Json::object()
                .with("check", name)
                .with("value", value(result))
                .with("status", status),
        );
    }
}

pub(super) fn assess(name: E5Shot, stats: &[Stats], masks: &Masks, frame: Frame<'_>) -> Checks {
    let mut c = Checks::default();
    let delta = |a: Option<f64>, b: Option<f64>| Some(a? - b?);
    match name {
        E5Shot::Noon => {
            let [shade, sun, horizon, zenith] = stats else {
                return c;
            };
            c.check(
                "shade/sun linear Y in [0.15,0.45]",
                ratio(shade.mean_linear(), sun.mean_linear()),
                |x| (0.15..=0.45).contains(&x),
            );
            c.check(
                "zenith linear B/R >= 2",
                ratio(Some(zenith.linear.z), Some(zenith.linear.x)),
                |x| x >= 2.,
            );
            c.check(
                "horizon/zenith linear Y >= 1.2",
                ratio(horizon.mean_linear(), zenith.mean_linear()),
                |x| x >= 1.2,
            );
        }
        E5Shot::Dusk => {
            let [lit, dark, sky] = stats else {
                return c;
            };
            c.check("crescent width >= 3 px", masks.thickness(0), |x| x >= 3.);
            c.check("crescent mean >= 40 codes", lit.mean_code(), |x| x >= 40.);
            c.check(
                "dark side minus sky >= 5 codes",
                delta(dark.mean_code(), sky.mean_code()),
                |x| x >= 5.,
            );
        }
        E5Shot::Night => {
            let [shade, lit, risers, ground] = stats else {
                return c;
            };
            for (label, part) in [("shadow", shade), ("riser", risers)] {
                c.check(
                    &format!("{label}/moonlit radiance in [0.15,0.25]"),
                    ratio(part.mean_hdr(), lit.mean_hdr()),
                    |x| (0.15..=0.25).contains(&x),
                );
                c.check(
                    &format!("{label} blue fraction above moonlit"),
                    delta(part.blue(), lit.blue()),
                    |x| x > 0.,
                );
                c.check(
                    &format!("{label} minimum >= 3 codes (goal 5)"),
                    part.min,
                    |x| x >= 3.,
                );
            }
            c.check(
                "ground fraction at most one code < 0.001",
                ground.fraction(ground.black as f64),
                |x| x < 0.001,
            );
        }
        E5Shot::Cave => {
            let [walls, mouth] = stats else {
                return c;
            };
            c.check(
                "eye visibility <= 0.05",
                frame.eye_visibility.map(f64::from),
                |x| x <= f64::from(0.05_f32),
            );
            c.check("near walls mean >= 20 codes", walls.mean_code(), |x| {
                x >= 20.
            });
            c.check(
                "mouth clipped fraction <= 0.30",
                mouth.fraction(mouth.clipped as f64),
                |x| x <= 0.3,
            );
        }
        E5Shot::Orbit => {
            let [night, space, corner, face, planet] = stats else {
                return c;
            };
            c.check(
                "night faces minus space >= 6 codes",
                delta(night.mean_code(), space.mean_code()),
                |x| x >= 6.,
            );
            c.check(
                "corner/face limb radiance in [0.75,1.25]",
                ratio(corner.mean_hdr(), face.mean_hdr()),
                |x| (0.75..=1.25).contains(&x),
            );
            c.check(
                "Heimat clipped fraction <= 0.02",
                planet.fraction(planet.clipped as f64),
                |x| x <= 0.02,
            );
        }
        _ => {}
    }
    c
}
