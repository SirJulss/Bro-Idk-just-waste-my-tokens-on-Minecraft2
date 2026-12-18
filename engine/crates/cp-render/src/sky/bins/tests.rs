use super::*;
use crate::{extension::FrameExtras, shader::ShaderTarget};
use cp_core::det;

const Q26: f32 = 67_108_864.;
fn add(words: &mut [u32; 4], rgb: [f32; 3]) {
    deposit(words, rgb, [0.; 3]);
}

fn deposit(words: &mut [u32; 4], rgb: [f32; 3], mut residual: [f32; 3]) -> [f32; 3] {
    for (channel, v) in rgb.into_iter().enumerate() {
        let shift = 10 * channel;
        let precise = det::clamp(v, 0., 60_000.) * Q26 + residual[channel];
        let q = precise.round_ties_even() as u64;
        residual[channel] = precise - q as f32;
        let (lo, carry) = words[channel].overflowing_add(q as u32);
        words[channel] = lo;
        let hi = ((words[3] >> shift) & 1023) + (q >> 32) as u32 + u32::from(carry);
        words[3] = (words[3] & !(1023 << shift)) | (hi.min(938) << shift);
    }
    residual
}

fn read(words: [u32; 4]) -> [f32; 3] {
    std::array::from_fn(|i| {
        let high = (words[3] >> (i * 10)) & 1023;
        det::min(60_000., high as f32 * 64. + words[i] as f32 / Q26)
    })
}

#[test]
fn e5_sky_bins_validate_the_map_only_programs_on_baseline() {
    for name in ["sky/bins.wgsl", "sky/map.wgsl"] {
        LIBRARY.validate(name, &ShaderTarget::baseline()).unwrap();
    }
    let _: fn(&mut SkyRenderer, bool) = SkyRenderer::set_map_bins;
    let _: fn(&SkyRenderer) -> u64 = SkyRenderer::map_bin_bytes;
    let _: fn(&SkyRenderer) -> usize = SkyRenderer::map_bin_pipeline_count;
    let _: fn(&SkyRenderer) -> bool = SkyRenderer::uses_sky_bins;
    assert_eq!(STORAGE_BYTES, 16);
    assert_eq!(PIPELINES, 2);
    assert_eq!(
        bin_bytes((1920, 1080), 75334).unwrap(),
        1920 * 1080 * 16 + 75334 * 32 + RANK_BYTES + 64
    );
    assert!(bin_bytes((u32::MAX, u32::MAX), 1).is_none());
    assert!(bin_bytes((0, 10), 200).is_none());
}

/// Twin of the three atomic additions and the packed carry loop.
/// Interleaving carries may change their order, never their final sum.
#[test]
fn e5_sky_bins_overlap_saturates_each_channel_without_carrying_into_its_neighbour() {
    let bright = [55_999.5, 0.25, 63.9];
    let cool = [8_663.0, 12.875, 0.375];
    let mut a = [0u32; 4];
    let mut b = [0u32; 4];
    add(&mut a, bright);
    add(&mut a, cool);
    add(&mut b, cool);
    add(&mut b, bright);
    assert_eq!(a, b);
    let [red, green, blue] = read(a);
    assert_eq!(red, 60_000.);
    assert_eq!(green, 13.125);
    assert!((blue - 64.275).abs() < 2e-5);
    for _ in 0..75_334 {
        add(&mut a, [60_000., 0., 1.]);
    }
    assert_eq!(read(a), [60_000., 13.125, 60_000.]);
    assert!(a[3] >> 30 == 0);
}

#[test]
fn e5_sky_bins_preserve_faint_and_bright_flux_over_a_thousand_subpixel_positions() {
    for sample in 0..1000 {
        let centre = [
            f64::from(sample) / 1000.,
            f64::from((sample * 377) % 1000) / 1000.,
        ];
        let normal = |c| cdf(3. - c) - cdf(-2. - c);
        let norm = normal(centre[0]) * normal(centre[1]);
        let mut sum = [0.; 3];
        let flux = [0.0007, 0.05, 172.];
        let glare = 0.08;
        for dy in -16..=16 {
            let mut residual = [0.; 3];
            for dx in -16..=16 {
                let x = f64::from(dx) - centre[0];
                let y = f64::from(dy) - centre[1];
                let mut words = [0; 4];
                if (-2..=2).contains(&dx) && (-2..=2).contains(&dy) {
                    let weight =
                        (cdf(x + 1.) - cdf(x)) * (cdf(y + 1.) - cdf(y)) * (1. - glare) / norm;
                    add(&mut words, flux.map(|v| (v * weight) as f32));
                }
                let d = (x + 0.5) * (x + 0.5) + (y + 0.5) * (y + 0.5);
                if d <= 256. {
                    let weight = glare * 0.11959442 * det::powf(1. + d * 0.25, -2.5);
                    residual = deposit(&mut words, flux.map(|v| (v * weight) as f32), residual);
                }
                for (dst, v) in sum.iter_mut().zip(read(words)) {
                    *dst += f64::from(v);
                }
            }
        }
        for (total, f) in sum.into_iter().zip(flux) {
            assert!((total / f - 1.).abs() <= 1e-3, "{sample} {f} {total}");
        }
    }
}

fn cdf(x: f64) -> f64 {
    let z = x / 0.6;
    let t = 1. / (1. + 0.2316419 * z.abs());
    let p = 0.39894228
        * det::exp(-0.5 * z * z)
        * t
        * (0.31938153
            + t * (-0.356563782 + t * (1.781477937 + t * (-1.821255978 + t * 1.330274429))));
    if z < 0. { p } else { 1. - p }
}
