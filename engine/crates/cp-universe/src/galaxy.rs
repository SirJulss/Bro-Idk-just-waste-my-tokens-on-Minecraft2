//! Diffuse stellar emission and extinction on the catalogue's galactic disc and bulge.
pub use crate::catalogue::star_density_parts;
use crate::{
    ColorLut, HOME_SYSTEM_ID, MAX_QUERY_RADIUS, PARSEC, SOLAR_LUMINOSITY, StarEntry,
    catalogue::{
        BULGE_DENSITY, BULGE_SCALE, GALAXY_HALF_THICKNESS, NAKED_EYE_LIMIT, OBSERVED_RADIUS,
        sample_star,
    },
    star_magnitude_v,
};
use core::{f64::consts::PI, ops::Range};
use cp_core::{
    det,
    frames::GalaxyPos,
    hash::{Rng, hash_ivec3},
    math::{DVec3, IVec3},
};
use std::sync::OnceLock;

/// Format and population version of the panorama and the map volume: 3 since the colour law of
/// beauty round 1 (warm-white band, clumpy dust, luminous thin disc, tapered volume).
pub const GALAXY_BAKE_VERSION: u32 = 3;

/// The colour law of the diffuse starlight (bake version 3): luminance-normalised linear Rec. 709
/// colours of the disc population (white with a trace of blue: young stars lie in the disc and
/// its arms) and of the bulge (warm: an old population). The panorama colours its starlight with
/// them before the dust reddens it, so the band reads as gathered starlight, warm white (about
/// 1 : 0.95 : 0.88 in linear light seen through the disc, which the toe of the display curve
/// shows warmer still); the map volume tints the disc and the bulge with them. The luminance of
/// the starlight stays that of the catalogue's population.
pub const DISC_COLOR: [f64; 3] = [0.96612, 1.00637, 1.03656];
/// See [`DISC_COLOR`].
pub const BULGE_COLOR: [f64; 3] = [1.16727, 0.98051, 0.70036];
/// Extinction per channel relative to the V band (bake version 3), milder than the interstellar
/// law: starlight seen through the disc reads warm white, and the dust lanes darken it and redden
/// it a little more. Version 2 used [0.65, 1.0, 1.55], under which every band of light turned
/// rust red.
const DUST_REDDENING: [f64; 3] = [0.92, 1.0, 1.10];
/// The luminous disc's extra scale height (pc): bright young stars keep closer to the plane than
/// the number density of the catalogue's disc (300 pc), so the diffuse light gathers in the band
/// and the sky far from it stays dark and neutral.
const LUMINOUS_SCALE_HEIGHT: f64 = 1000.0;
/// Clumpy dust (bake version 3): the dust density times `DUST_BASE + DUST_CLUMPS·ridge`, a ridged
/// noise of three octaves from [`DUST_CELL`] pc, so the dust lanes branch and break the band into
/// star clouds instead of running straight and parallel along the spiral arms.
const DUST_BASE: f64 = 0.1;
/// See [`DUST_BASE`].
const DUST_CLUMPS: f64 = 3.0;
/// Size (pc) of the largest dust clumps.
const DUST_CELL: f64 = 260.0;
/// Half extents (pc) of the map volume (bake version 3): ±20 kpc in the plane and ±5 kpc across
/// it. The catalogue's galaxy ends at ±2.5 kpc, where its bulge still shows bright from outside;
/// the volume continues the bulge's own exponential beyond, so the bulge fades into the dark
/// instead of ending in flat caps (version 2 ended at ±2.5 kpc).
pub const VOLUME_HALF_EXTENT_PC: [f64; 3] = [20_000.0, 5_000.0, 20_000.0];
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
/// The V-band optical depth per metre of bake version 3's clumpy dust at `p` (metres from the
/// galactic centre): the dust lanes of the panorama, behind which the telescope's faint stars
/// dim and redden by [`dust_reddening`].
pub(crate) fn clumpy_dust(p: DVec3) -> f64 {
    let n = star_density_parts(p);
    let tau = dust(p, n.disc);
    if tau > 0.0 {
        tau * (DUST_BASE + DUST_CLUMPS * dust_clumps(p))
    } else {
        0.0
    }
}
/// The extinction per channel relative to the V band of bake version 3.
pub(crate) const fn dust_reddening() -> [f64; 3] {
    DUST_REDDENING
}
fn shared_lut() -> &'static ColorLut {
    static LUT: OnceLock<ColorLut> = OnceLock::new();
    LUT.get_or_init(ColorLut::new)
}
fn luminance(c: DVec3) -> f64 {
    c.dot(DVec3::new(0.2126, 0.7152, 0.0722))
}
fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = det::clamp((x - a) / (b - a), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
/// Value noise in [0, 1) on the unit lattice, smoothly interpolated, seeded per octave.
fn lattice_noise(p: DVec3, seed: u64) -> f64 {
    let cell = p.floor();
    let f = p - cell;
    let u = f * f * (DVec3::splat(3.0) - 2.0 * f);
    let base = IVec3::new(cell.x as i32, cell.y as i32, cell.z as i32);
    let corner = |dx: i32, dy: i32, dz: i32| {
        (hash_ivec3(seed, base + IVec3::new(dx, dy, dz)) >> 11) as f64 / (1u64 << 53) as f64
    };
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let x = |dy, dz| lerp(corner(0, dy, dz), corner(1, dy, dz), u.x);
    let y = |dz| lerp(x(0, dz), x(1, dz), u.y);
    lerp(y(0), y(1), u.z)
}
/// Ridged noise in [0, 1] at `p` (metres from the galactic centre): thin, branching sheets where
/// the value noise crosses its middle, over three octaves from [`DUST_CELL`] pc down. Seen along a
/// line of sight the sheets become irregular dust lanes.
fn dust_clumps(p: DVec3) -> f64 {
    let mut sum = 0.0;
    let mut weight = 0.5;
    let mut scale = 1.0 / (DUST_CELL * PARSEC);
    for octave in 0..3 {
        let n = lattice_noise(p * scale, 0x6475_7374 + octave);
        let ridge = 1.0 - (2.0 * n - 1.0).abs();
        sum += weight * det::powi(ridge, 4);
        weight *= 0.5;
        scale *= 2.0;
    }
    sum / 0.875
}
/// Front-to-back accumulation of emission through dust, per linear colour channel.
struct Channels {
    light: DVec3,
    transmission: DVec3,
}
impl Channels {
    fn new() -> Self {
        Self {
            light: DVec3::ZERO,
            transmission: DVec3::ONE,
        }
    }
    /// One step of `emission` (radiance it would add unattenuated) and V-band optical depth
    /// `tau`, reddened per channel by `k`.
    fn add(&mut self, emission: DVec3, tau: f64, k: [f64; 3]) {
        for (c, k) in k.into_iter().enumerate() {
            let depth = tau * k;
            let gain = if depth > 0.0 {
                -det::exp_m1(-depth) / depth
            } else {
                1.0
            };
            self.light[c] += self.transmission[c] * emission[c] * gain;
            self.transmission[c] *= det::exp(-depth);
        }
    }
}
/// Integrated linear radiance (W/m²/sr). exclude_radius is measured from the observer.
pub fn milky_way_radiance(observer: &GalaxyPos, direction: DVec3, exclude_radius: f64) -> [f64; 3] {
    integrate_radiance(observer, direction, exclude_radius, &[])
}

/// Bake version 3: the starlight of the disc and the bulge in the colours of the colour law
/// ([`DISC_COLOR`], [`BULGE_COLOR`]) at the luminance of the catalogue's population, the disc's
/// light gathered towards the plane ([`LUMINOUS_SCALE_HEIGHT`]), through clumpy dust that reddens
/// by [`DUST_REDDENING`]. Version 2's light (the population's own colour, smooth dust, its
/// reddening) is integrated alongside and bounds the result's luminance in every direction: the
/// colour law redistributes the light among the channels and the dust takes some away, but no
/// direction of the panorama gets brighter (U16's zenith and the stars' backgrounds).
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
    let (disc_color, bulge_color) = (
        DVec3::from_array(DISC_COLOR),
        DVec3::from_array(BULGE_COLOR),
    );
    let mut bound = Channels::new();
    let mut light = Channels::new();
    let mut integrate = |mid: f64, step: f64, mean: DVec3| {
        let p = origin + direction * mid;
        let n = star_density_parts(p);
        let tau = dust(p, n.disc) * step;
        bound.add(
            mean * ((n.disc + n.bulge) * step / (4.0 * PI)),
            tau,
            [0.65, 1.0, 1.55],
        );
        let luminous = n.disc * det::exp(-p.y.abs() / PARSEC / LUMINOUS_SCALE_HEIGHT);
        let clumpy = if tau > 0.0 {
            tau * (DUST_BASE + DUST_CLUMPS * dust_clumps(p))
        } else {
            0.0
        };
        light.add(
            (disc_color * luminous + bulge_color * n.bulge) * (luminance(mean) * step / (4.0 * PI)),
            clumpy,
            DUST_REDDENING,
        );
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
    let (old, new) = (luminance(bound.light), luminance(light.light));
    let scale = if new > old { old / new } else { 1.0 };
    (light.light * scale).to_array()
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
/// X-fast volume spanning [`VOLUME_HALF_EXTENT_PC`] (±20 kpc in X/Z, ±5 kpc in Y). Channels are
/// mean-channel radiance emitted over one parsec and optical depth per parsec.
pub fn bake_volume(size: [u32; 3], out: &mut [[f32; 2]]) {
    let [nx, ny, nz] = size.map(|n| n as usize);
    assert_eq!(out.len(), nx * ny * nz);
    let mean = mean_luminosity(shared_lut()).element_sum() / 3.0;
    for (i, pixel) in out.iter_mut().enumerate() {
        let cell = [i % nx, (i / nx) % ny, i / (nx * ny)];
        let p = DVec3::from_array(core::array::from_fn(|axis| {
            ((cell[axis] as f64 + 0.5) / f64::from(size[axis]) * 2.0 - 1.0)
                * VOLUME_HALF_EXTENT_PC[axis]
                * PARSEC
        }));
        let height = p.y.abs() / PARSEC;
        let n = if height <= GALAXY_HALF_THICKNESS {
            star_density_parts(p)
        } else {
            // Beyond the catalogue's galaxy only the bulge's exponential continues; the disc
            // is e^-8 of its mid-plane density there.
            DensityParts {
                disc: 0.0,
                bulge: BULGE_DENSITY * det::exp(-p.length() / PARSEC / BULGE_SCALE)
                    / (PARSEC * PARSEC * PARSEC),
            }
        };
        // At the volume's edge the bulge is some twelve stops below its centre; the last 150 pc
        // close it to zero.
        let edge = VOLUME_HALF_EXTENT_PC[1];
        let taper = 1.0 - smoothstep(edge - 150.0, edge - 10.0, height);
        *pixel = [
            ((n.disc + n.bulge) * mean * taper * (PARSEC / (4.0 * PI))) as f32,
            (dust(p, n.disc) * taper * PARSEC) as f32,
        ]
    }
}
