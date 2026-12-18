//! Optional CPU trace of the L36 clock-held repeats, separate from the U16 report.
//! All three terms are signed contributions to the flux-normalised composite input.
//! The scene includes the resolved clouds. The sky residual includes the panorama,
//! other sources and blending roundoff, so it cannot identify the panorama alone.
use super::{Readout, Track, pan};
use std::{fmt::Write, fs::File, io, path::PathBuf};

/// Split the aperture using the middle pixel(s) of the *combined* ring, as in
/// `Track::sample`. Equal totals use row-major order for a reproducible attribution.
/// Only the 5 × 5 part of the isolated splat enters. Its glare ends before the ring.
fn split(
    pixels: &[[f64; 2]],
    width: usize,
    x: usize,
    y: usize,
    isolated: f64,
) -> ([f64; 3], [usize; 2]) {
    let height = pixels.len() / width;
    let (inner, outer) = pan::RING;
    let mut ring = Vec::new();
    let mut sum = [0.; 2];
    for row in y.saturating_sub(outer)..=(y + outer).min(height - 1) {
        for col in x.saturating_sub(outer)..=(x + outer).min(width - 1) {
            let i = row * width + col;
            let d = x.abs_diff(col).max(y.abs_diff(row));
            if d <= 2 {
                sum[0] += pixels[i][0];
                sum[1] += pixels[i][1];
            } else if d >= inner {
                ring.push(i);
            }
        }
    }
    let total = |i: usize| pixels[i][0] + pixels[i][1];
    ring.sort_unstable_by(|&a, &b| total(a).total_cmp(&total(b)).then(a.cmp(&b)));
    let lo = ring[(ring.len() - 1) / 2];
    let hi = ring[ring.len() / 2];
    for (i, value) in sum.iter_mut().enumerate() {
        *value -= 12.5 * (pixels[lo][i] + pixels[hi][i]);
    }
    ([sum[0], sum[1] - isolated, isolated], [lo, hi])
}

pub(super) struct Trace {
    path: PathBuf,
    count: usize,
    rows: String,
}

impl Trace {
    pub(super) fn new(tick: u64, count: usize) -> Option<Self> {
        let dir = std::env::var_os("CP_U16_LAYER_DIR")?;
        Some(Self {
            path: PathBuf::from(dir).join(format!("u16-held-{tick}.csv")),
            count,
            rows: String::from(concat!(
                "frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,",
                "pre_exposure,field,scene,sky_residual,isolated_star,input,sum_minus_input\n"
            )),
        })
    }

    pub(super) fn record(
        &mut self,
        frame: usize,
        rank: usize,
        star: u64,
        layers: &[[f64; 2]],
        r: &Readout,
        t: &Track,
    ) {
        if rank >= self.count {
            return;
        }
        let i = t.input.len() - 1;
        let (x, y) = (t.x[i], t.y[i]);
        let (width, p, field) = (r.width, r.exposure, t.field[i]);
        let (parts, [lo, hi]) = split(layers, width, x as usize, y as usize, t.isolated[i]);
        let [scene, residual, point] = parts.map(|v| v * p / field);
        let input = t.input[i] / field;
        let error = scene + residual + point - input;
        writeln!(
            self.rows,
            "{frame},{rank},{star},{x},{y},{width},{lo},{hi},{p},{field},\
             {scene},{residual},{point},{input},{error}"
        )
        .expect("formatting into a String cannot fail");
    }

    pub(super) fn save(self) {
        if let Err(error) = File::create_new(&self.path)
            .and_then(|mut file| io::Write::write_all(&mut file, self.rows.as_bytes()))
        {
            log::warn!("U16: cannot write the clock-held layer trace: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u16_held_layers_use_the_composite_median_even_at_sensor_edges() {
        let pixels: Vec<_> = (0..41 * 41)
            .map(|i| [[0., 8.], [7., 0.], [2., 1.]][i % 3])
            .collect();
        // Independent channel medians would give 2 + 1, but the composite median is 7.
        // The clipped ring at (18, 19) has an odd number of pixels.
        for (x, y) in [(20, 20), (18, 19), (2, 2)] {
            let (raw, _, median) = pan::sums(x, y, (41, 41), |c, r| {
                let [a, b] = pixels[r * 41 + c];
                a + b
            });
            let (layers, indices) = split(&pixels, 41, x, y, 0.25);
            assert_eq!(median, 7.);
            assert_eq!(layers.iter().sum::<f64>(), raw - 25. * median);
            assert_eq!(layers[2], 0.25);
            assert_eq!(indices[0] == indices[1], (x, y) == (18, 19));
        }
    }

    #[test]
    fn u16_held_layers_break_equal_total_ties_in_row_major_order() {
        let pixels: Vec<_> = (0..41 * 41)
            .map(|i| [f64::from(i), f64::from(2000 - i)])
            .collect();
        let (layers, indices) = split(&pixels, 41, 20, 20, 1.);
        assert_eq!(indices, [20 * 41 + 3, 20 * 41 + 37]);
        assert_eq!(layers, [0., -1., 1.]);
    }
}
