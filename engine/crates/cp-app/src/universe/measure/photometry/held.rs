//! Optional CPU trace of the L36 clock-held repeats, separate from the U16 report.
//! All three terms are signed contributions to the flux-normalised composite input.
//! The scene includes the resolved clouds. The sky residual includes the panorama,
//! other sources and blending roundoff, so it cannot identify the panorama alone.
//! The companion pixel trace replays only the panorama on the original bindings.
//! Its Rec. 709 values are in lighting units, before the P / field multiplier.
//! Both median rows are retained even for an odd, clipped ring with lo == hi.
use super::{Readout, Track, pan};
use crate::Failure;
use std::{
    fmt::Write,
    fs::File,
    io,
    path::{Path, PathBuf},
};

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
    panorama_path: PathBuf,
    pixels: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) struct Layers<'a> {
    pub scene_sky: &'a [[f64; 2]],
    pub panorama: Option<&'a [[f64; 2]]>,
    pub isolated: &'a [f64],
}

impl Trace {
    pub(super) fn new(tick: u64, count: usize) -> Option<Self> {
        let dir = std::env::var_os("CP_U16_LAYER_DIR")?;
        Some(Self::in_dir(Path::new(&dir), tick, count))
    }

    fn in_dir(dir: &Path, tick: u64, count: usize) -> Self {
        Self {
            path: dir.join(format!("u16-held-{tick}.csv")),
            count,
            rows: String::from(concat!(
                "frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,",
                "pre_exposure,field,scene,sky_residual,isolated_star,input,sum_minus_input\n"
            )),
            panorama_path: dir.join(format!("u16-panorama-{tick}.csv")),
            pixels: Some(String::from(concat!(
                "frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,",
                "pre_exposure,field,t_aperture_mean,sample,pixel_index,scene,isolated_star,",
                "panorama,sky,composite,t\n"
            ))),
        }
    }

    // Keep an unavailable optional replay out of the evidence. The original
    // trace and every judged sample remain independent of this diagnostic.
    pub(super) fn capture(
        &mut self,
        replay: impl FnOnce() -> Result<Vec<[f64; 2]>, Failure>,
    ) -> Option<Vec<[f64; 2]>> {
        self.pixels.as_ref()?;
        match replay() {
            Ok(values) => Some(values),
            Err(error) => {
                self.pixels = None;
                log::warn!("U16: dropping the panorama trace after a failed replay: {error}");
                None
            }
        }
    }

    pub(super) fn record(
        &mut self,
        frame: usize,
        rank: usize,
        star: u64,
        layers: Layers<'_>,
        r: &Readout,
        t: &Track,
    ) {
        if rank >= self.count {
            return;
        }
        let i = t.input.len() - 1;
        let (x, y) = (t.x[i], t.y[i]);
        let (width, p, field) = (r.width, r.exposure, t.field[i]);
        let (parts, [lo, hi]) = split(
            layers.scene_sky,
            width,
            x as usize,
            y as usize,
            t.isolated[i],
        );
        let [scene, residual, point] = parts.map(|v| v * p / field);
        let input = t.input[i] / field;
        let error = scene + residual + point - input;
        writeln!(
            self.rows,
            "{frame},{rank},{star},{x},{y},{width},{lo},{hi},{p},{field},\
             {scene},{residual},{point},{input},{error}"
        )
        .expect("formatting into a String cannot fail");

        let (Some(pixels), Some(panorama)) = (&mut self.pixels, layers.panorama) else {
            return;
        };
        let mean = t.t_mean[i];
        let mut sample = |role: &str, index: usize| {
            let [scene, sky] = layers.scene_sky[index];
            let isolated = layers.isolated[index];
            let background = panorama[index][1];
            let composite = r.hdr[index];
            let transmission = r.t[index];
            writeln!(
                pixels,
                "{frame},{rank},{star},{x},{y},{width},{lo},{hi},{p},{field},{mean},\
                 {role},{index},{scene},{isolated},{background},{sky},{composite},{transmission}"
            )
            .expect("formatting into a String cannot fail");
        };
        // Same complete aperture as Track::sample. These are the two
        // indices selected by split, never medians of separate planes.
        for row in y as usize - 2..=y as usize + 2 {
            for col in x as usize - 2..=x as usize + 2 {
                sample("aperture", row * width + col);
            }
        }
        sample("median_lo", lo);
        sample("median_hi", hi);
    }

    pub(super) fn save(self) {
        if let Err(error) = File::create_new(&self.path)
            .and_then(|mut file| io::Write::write_all(&mut file, self.rows.as_bytes()))
        {
            log::warn!("U16: cannot write the clock-held layer trace: {error}");
            return;
        }
        if let Some(pixels) = self.pixels
            && let Err(error) = File::create_new(&self.panorama_path)
                .and_then(|mut file| io::Write::write_all(&mut file, pixels.as_bytes()))
        {
            log::warn!("U16: cannot write the panorama trace: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u16_panorama_preserves_the_original_csv_and_exact_median_samples() {
        let w = 41;
        let size = w * w;
        let mut scene_sky = vec![[2., 4.]; size];
        let mut isolated = vec![0.; size];
        let mut panorama = vec![[999., 4.]; size];
        let centre = 20 * w + 20;
        scene_sky[centre][1] += 3.;
        isolated[centre] = 3.;
        // All ring totals tie. The *combined* median picks these two
        // row-major indices, even after changing their contributions.
        let (_, [lo, hi]) = split(&scene_sky, w, 20, 20, 3.);
        scene_sky[lo] = [5., 1.];
        scene_sky[hi] = [1., 5.];
        panorama[lo][1] = 0.75;
        panorama[hi][1] = 4.25;
        let mut r = Readout {
            width: w,
            height: w,
            image: cp_render::headless::RgbaImage {
                width: w as u32,
                height: w as u32,
                srgb: true,
                pixels: vec![0; 4 * size],
            },
            shot: vec![0.; size],
            hdr: scene_sky.iter().map(|[scene, sky]| scene + sky).collect(),
            exposure: 2.,
            t: vec![0.5; size],
            depth: vec![false; size],
            focal: 41.,
        };
        r.t[lo] = 0.25;
        r.t[hi] = 0.875;
        let mut track = Track::default();
        track.sample(&r, (20.5, 20.5), Some(&isolated));
        let mut trace = Trace::in_dir(Path::new(""), 42, 1);
        let fields = Layers {
            scene_sky: &scene_sky,
            panorama: Some(&panorama),
            isolated: &isolated,
        };
        trace.record(7, 0, 123, fields, &r, &track);
        trace.record(7, 1, 456, fields, &r, &track);
        assert_eq!(trace.path, PathBuf::from("u16-held-42.csv"));
        assert_eq!(trace.panorama_path, PathBuf::from("u16-panorama-42.csv"));
        assert_eq!(
            trace.rows,
            format!(
                "frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,\
                 pre_exposure,field,scene,sky_residual,isolated_star,input,sum_minus_input\n\
                 7,0,123,20.5,20.5,41,{lo},{hi},2,1,-50,50,6,6,0\n"
            )
        );
        let pixels = trace.pixels.as_ref().unwrap();
        let rows: Vec<_> = pixels.lines().skip(1).collect();
        assert_eq!(rows.len(), 27);
        let prefix = format!("7,0,123,20.5,20.5,41,{lo},{hi},2,1,0.5,");
        for (i, row) in rows[..25].iter().enumerate() {
            let index = (18 + i / 5) * w + (18 + i % 5);
            assert!(row.starts_with(&format!("{prefix}aperture,{index},")));
        }
        assert_eq!(rows[12], format!("{prefix}aperture,{centre},2,3,4,7,9,0.5"));
        assert_eq!(
            rows[25],
            format!("{prefix}median_lo,{lo},5,0,0.75,1,6,0.25")
        );
        assert_eq!(
            rows[26],
            format!("{prefix}median_hi,{hi},1,0,4.25,5,6,0.875")
        );
    }

    #[test]
    fn u16_panorama_failed_replay_drops_only_the_new_sidecar() {
        let mut trace = Trace::in_dir(Path::new(""), 42, 1);
        let original = trace.rows.clone();
        assert!(
            trace
                .capture(|| Err(super::super::failure("no matching sky")))
                .is_none()
        );
        assert!(trace.pixels.is_none());
        assert!(
            trace
                .capture(|| panic!("must not retry a partial trace"))
                .is_none()
        );
        assert_eq!(trace.rows, original);
    }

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
