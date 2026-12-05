//! Image measurements. Flux and phase measurements take linear-light samples.
use cp_render::headless::RgbaImage;

/// Rec. 709 luminance after decoding the capture's transfer function.
pub fn luminance(im: &RgbaImage) -> Vec<f64> {
    let table: [f64; 256] = std::array::from_fn(|i| {
        let v = i as f64 / 255.0;
        if !im.srgb {
            v
        } else if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    im.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            0.2126 * table[p[0] as usize]
                + 0.7152 * table[p[1] as usize]
                + 0.0722 * table[p[2] as usize]
        })
        .collect()
}
/// Binary silhouette centroid in pixels, at pixel centres, and its area in pixels.
pub fn centroid(mask: &[bool], width: usize) -> Option<([f64; 2], usize)> {
    if width == 0 || !mask.len().is_multiple_of(width) {
        return None;
    }
    let mut sum = [0.0; 2];
    let mut area = 0;
    for (i, &covered) in mask.iter().enumerate() {
        if covered {
            area += 1;
            sum[0] += (i % width) as f64 + 0.5;
            sum[1] += (i / width) as f64 + 0.5;
        }
    }
    (area > 0).then(|| (sum.map(|x| x / area as f64), area))
}
/// Visible target pixels above the supplied linear-light threshold, divided by target area.
pub fn lit_fraction(values: &[f64], mask: &[bool], threshold: f64) -> Option<f64> {
    if values.len() != mask.len() {
        return None;
    }
    let area = mask.iter().filter(|v| **v).count();
    (area > 0).then(|| {
        values
            .iter()
            .zip(mask)
            .filter(|(l, m)| **m && **l > threshold)
            .count() as f64
            / area as f64
    })
}
/// Integrated linear signal over an aperture after subtracting the per-pixel background.
pub fn flux(values: &[f64], background: f64) -> f64 {
    values.iter().map(|v| v - background).sum()
}
/// Population standard deviation and relative deviation of one tracked light source.
pub fn shimmer(values: &[f64]) -> Option<(f64, Option<f64>)> {
    if values.is_empty() {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64).sqrt();
    Some((sd, (mean > 0.0).then(|| sd / mean)))
}
/// Largest absolute frame-to-frame luminance step in the sample's units.
pub fn luminance_step(values: &[f64]) -> Option<f64> {
    values
        .windows(2)
        .map(|p| (p[1] - p[0]).abs())
        .max_by(f64::total_cmp)
}
