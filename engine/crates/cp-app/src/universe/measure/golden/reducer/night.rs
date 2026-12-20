//! Additional readback diagnostics on the same samples as the G1 night checks.
use super::super::RgbaImage;
use super::{DVec3, Frame, Json, LINEAR, Stats, Y, code_y};

impl Stats {
    pub(in super::super) fn diagnose_night(
        &mut self,
        indices: impl Iterator<Item = usize> + Clone,
        halves: Option<&[Vec<usize>; 2]>,
        image: &RgbaImage,
        frame: Frame<'_>,
    ) {
        let mut data = luminance(indices, image, frame);
        if let Some([upper, lower]) = halves {
            // Never silently compare incomplete partitions to a whole riser.
            let half = |pixels: &[usize]| {
                if upper.len() + lower.len() == self.count {
                    luminance(pixels.iter().copied(), image, frame)
                } else {
                    Json::Null
                }
            };
            data = data
                .with(
                    "split",
                    "upper when column top minus sample z <= 0.5 m, lower otherwise",
                )
                .with("upper", half(upper))
                .with("lower", half(lower));
        }
        self.night_distribution = Some(data);
    }
}

fn luminance(
    indices: impl Iterator<Item = usize> + Clone,
    image: &RgbaImage,
    frame: Frame<'_>,
) -> Json {
    // Release each scratch vector before building the next, even on a full ground mask.
    let hdr = frame.hdr.map_or(Json::Null, |samples| {
        distribution(
            indices
                .clone()
                .map(|i| Y.dot(DVec3::from_array(samples[i].map(f64::from)))),
        )
    });
    let rgb = indices.map(|i| {
        let k = 4 * i;
        [image.pixels[k], image.pixels[k + 1], image.pixels[k + 2]]
    });
    let linear = distribution(
        rgb.clone()
            .map(|c| Y.dot(DVec3::from_array(c.map(|v| LINEAR[usize::from(v)])))),
    );
    let code = distribution(rgb.map(code_y));
    Json::object()
        .with("hdr_y", hdr)
        .with("linear_y", linear)
        .with("code_y", code)
}

fn distribution(samples: impl Iterator<Item = f64>) -> Json {
    let mut values: Vec<_> = samples.collect();
    let n = values.len();
    let sum = values.iter().sum::<f64>();
    // A non-finite value also makes the sum non-finite. Do not drop samples.
    if n == 0 || !sum.is_finite() {
        return Json::Null;
    }
    let zeros = values.iter().filter(|&&y| y == 0.).count();
    values.sort_unstable_by(f64::total_cmp);
    // Interpolate between adjacent order statistics at rank p * (n - 1).
    let quantile = |p: f64| {
        let rank = p * (n - 1) as f64;
        let lo = values[rank.floor() as usize];
        let hi = values[rank.ceil() as usize];
        lo + rank.fract() * (hi - lo)
    };
    Json::object()
        .with("samples", n)
        .with("zero_count", zeros)
        .with("min", values[0])
        .with("q1", quantile(0.25))
        .with("median", quantile(0.5))
        .with("q3", quantile(0.75))
        .with("p95", quantile(0.95))
        .with("max", values[n - 1])
        .with("mean", sum / n as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g1_night_missing_or_nonfinite_samples_never_stand_for_black() {
        assert_eq!(distribution(std::iter::empty()), Json::Null);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(distribution([0., bad].into_iter()), Json::Null);
        }
    }
}
