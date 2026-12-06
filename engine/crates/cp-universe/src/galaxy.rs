//! Diffuse stellar emission and extinction on the catalogue's galactic disc and bulge.
pub use crate::catalogue::star_density_parts;
use crate::{
    ColorLut, HOME_SYSTEM_ID, MAX_QUERY_RADIUS, PARSEC, SOLAR_LUMINOSITY, StarEntry,
    catalogue::{NAKED_EYE_LIMIT, OBSERVED_RADIUS, sample_star},
    star_magnitude_v,
};
use core::{f64::consts::PI, ops::Range};
use cp_core::{det, frames::GalaxyPos, hash::Rng, math::DVec3};
use std::sync::OnceLock;

/// Format and population version of the panorama and the map volume.
pub const GALAXY_BAKE_VERSION: u32 = 2;
#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Debug, PartialEq)]
/// Disc (including arms) and bulge in stars per cubic metre.
pub struct DensityParts {
    pub disc: f64,
    pub bulge: f64,
}

// Reproducible luminosity-weighted RGB of the same population as the point catalogue.
const SHELL_BINS: usize = 4;
const SHELL_STEP: f64 = (OBSERVED_RADIUS - MAX_QUERY_RADIUS) / SHELL_BINS as f64;
struct Population {
    all: DVec3,
    faint: [DVec3; SHELL_BINS],
}
fn population(lut: &ColorLut) -> &'static Population {
    static MEAN: OnceLock<Population> = OnceLock::new();
    MEAN.get_or_init(|| {
        let mut rng = Rng::new(1, 0);
        let mut sum = DVec3::ZERO;
        let mut faint = [DVec3::ZERO; SHELL_BINS];
        for _ in 0..65536 {
            let (t, l) = sample_star(&mut rng);
            let star = StarEntry {
                id: HOME_SYSTEM_ID,
                position: GalaxyPos::ORIGIN,
                temperature: t,
                luminosity: l * SOLAR_LUMINOSITY,
                system_seed: 0,
            };
            let rgb = lut.color(t) * star.luminosity;
            sum += rgb;
            // Inverse square dimming gives m(d) = m(1 pc) + 5 log10(d/pc).
            let limit = PARSEC
                * det::powf(
                    10.,
                    (NAKED_EYE_LIMIT - star_magnitude_v(&star, PARSEC)) / 5.,
                );
            for (i, bin) in faint.iter_mut().enumerate() {
                let end = MAX_QUERY_RADIUS + (i + 1) as f64 * SHELL_STEP;
                *bin += rgb * det::clamp((end - limit) / SHELL_STEP, 0., 1.);
            }
        }
        Population {
            all: sum / 65536.,
            faint: faint.map(|s| s / 65536.),
        }
    })
}
fn mean_luminosity(lut: &ColorLut) -> DVec3 {
    population(lut).all
}
/// Population-averaged emission in W/m³ per linear colour channel.
pub fn luminosity_density(offset: DVec3, lut: &ColorLut) -> [f64; 3] {
    let p = star_density_parts(offset);
    (mean_luminosity(lut) * (p.disc + p.bulge)).to_array()
}
// Dust follows the arm-modulated disc with a 100 pc scale height (stellar scale: 300 pc).
// Optical depth of 1 per kpc at the solar circle's mean mid-plane density.
fn dust(offset: DVec3, disc: f64) -> f64 {
    disc * (PARSEC * PARSEC / 100.0) * det::exp(-offset.y.abs() / PARSEC / 150.0)
}
fn shared_lut() -> &'static ColorLut {
    static LUT: OnceLock<ColorLut> = OnceLock::new();
    LUT.get_or_init(ColorLut::new)
}
/// Integrated linear radiance (W/m²/sr). exclude_radius is measured from the observer.
pub fn milky_way_radiance(observer: &GalaxyPos, direction: DVec3, exclude_radius: f64) -> [f64; 3] {
    integrate_radiance(observer, direction, exclude_radius, &[])
}

fn integrate_radiance(
    observer: &GalaxyPos,
    direction: DVec3,
    exclude_radius: f64,
    faint: &[DVec3],
) -> [f64; 3] {
    let origin = GalaxyPos::delta(&GalaxyPos::ORIGIN, observer);
    let direction = direction.normalize_or_zero();
    let start = det::clamp(exclude_radius, 0.0, 25000.0 * PARSEC);
    let step = (25000.0 * PARSEC - start) / 128.0;
    let mean = mean_luminosity(shared_lut());
    let mut transmission = DVec3::ONE;
    let mut light = DVec3::ZERO;
    let mut integrate = |mid: f64, step: f64, mean: DVec3| {
        let p = origin + direction * mid;
        let n = star_density_parts(p);
        let tau = dust(p, n.disc) * step;
        let emission = mean * ((n.disc + n.bulge) * step / (4.0 * PI));
        for (c, k) in [0.65, 1.0, 1.55].into_iter().enumerate() {
            let depth = tau * k;
            let gain = if depth > 0.0 {
                -det::exp_m1(-depth) / depth
            } else {
                1.0
            };
            light[c] += transmission[c] * emission[c] * gain;
            transmission[c] *= det::exp(-depth);
        }
    };
    for (i, &emission) in faint.iter().enumerate() {
        integrate(
            MAX_QUERY_RADIUS + (i as f64 + 0.5) * SHELL_STEP,
            SHELL_STEP,
            emission,
        );
    }
    for i in 0..128 {
        integrate(start + (f64::from(i) + 0.5) * step, step, mean);
    }
    light.to_array()
}
/// Fill a row-local output slice of a square octahedral map (+Y pole at centre).
pub fn bake_sky_rows(observer: &GalaxyPos, size: u32, rows: Range<u32>, out: &mut [[f32; 4]]) {
    assert!(rows.start <= rows.end && rows.end <= size);
    assert_eq!(out.len(), rows.len() * size as usize);
    for (row, y) in rows.enumerate() {
        for x in 0..size {
            let uv = |v: u32| 2.0 * (f64::from(v) + 0.5) / f64::from(size) - 1.0;
            let (u, v) = (uv(x), uv(y));
            let h = 1.0 - u.abs() - v.abs();
            let dir = if h >= 0.0 {
                DVec3::new(u, h, v)
            } else {
                DVec3::new(
                    (1.0 - v.abs()) * u.signum(),
                    h,
                    (1.0 - u.abs()) * v.signum(),
                )
            };
            let [r, g, b] = integrate_radiance(
                observer,
                dir,
                OBSERVED_RADIUS,
                &population(shared_lut()).faint,
            );
            out[row * size as usize + x as usize] = [r as f32, g as f32, b as f32, 1.0];
        }
    }
}
/// X-fast volume spanning ±20 kpc in X/Z and ±2.5 kpc in Y. Channels are
/// mean-channel radiance emitted over one parsec and optical depth per parsec.
pub fn bake_volume(size: [u32; 3], out: &mut [[f32; 2]]) {
    let [nx, ny, nz] = size.map(|n| n as usize);
    assert_eq!(out.len(), nx * ny * nz);
    let mean = mean_luminosity(shared_lut()).element_sum() / 3.0;
    for (i, pixel) in out.iter_mut().enumerate() {
        let cell = [i % nx, (i / nx) % ny, i / (nx * ny)];
        let p = DVec3::from_array(core::array::from_fn(|axis| {
            ((cell[axis] as f64 + 0.5) / f64::from(size[axis]) * 2.0 - 1.0)
                * [20000.0, 2500.0, 20000.0][axis]
                * PARSEC
        }));
        let n = star_density_parts(p);
        *pixel = [
            ((n.disc + n.bulge) * mean * (PARSEC / (4.0 * PI))) as f32,
            (dust(p, n.disc) * PARSEC) as f32,
        ]
    }
}
