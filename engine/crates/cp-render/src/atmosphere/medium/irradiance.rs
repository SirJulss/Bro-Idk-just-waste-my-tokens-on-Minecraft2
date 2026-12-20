//! The E5 field meter needs the same sky irradiance as the terrain shader.
//! Tabulate once per body at load time, with no synchronous GPU readback.
use super::{Medium, phases};
use cp_core::det;
use std::f64::consts::PI;

const WIDTH: usize = 64;
const HEIGHT: usize = 16;

/// Irradiance from a unit beam on a surface facing its own up. Coordinates
/// match the lower 16 rows of the GPU table in atmosphere/sky.wgsl.
#[derive(Default)]
pub struct SkyIrradiance {
    top: f64,
    radius: f64,
    values: Box<[[f32; 3]]>,
}

/// Mean shadow height at which the visible sunlit sky starts to fade, as a
/// share of the air's top (A). On Heimat -12 degrees, the end of `dusk`
/// (LICHT §11.1). The fade ends at -19.4 degrees.
const TWILIGHT_START: f64 = 0.6;

/// Highest such start for an eye high in the air, as a share of the air's top
/// (A). Closer to the top the fade would pass within a moment of sunset.
const TWILIGHT_LAST_START: f64 = 0.9;

// Mean height of the planet's shadow above the centre of a face. The table
// has no azimuth or position axis. Use the azimuthal mean path to a square
// edge, 4/pi * integral(sec(phi), phi=0..pi/4) times the half edge. At the
// shadow boundary the beam just grazes E4's shrunken slab (UNIVERSUM §6.2).
fn shadow_height(radius: f64, sun: f64) -> f64 {
    let slab = 0.00254 * radius;
    let edge = 1.1221997046783603 * (radius - slab);
    edge * (-sun) / (1. - sun * sun).sqrt() - slab
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn column_at(columns: &[f64; 16], relative_height: f64) -> f64 {
    let t = 15. * det::clamp(relative_height, 0., 1.);
    let k = t as usize;
    lerp(columns[k], columns[(k + 1).min(15)], t.fract())
}

fn integral(tau: f64, length: f64) -> f64 {
    if tau == 0. {
        length
    } else {
        -det::exp_m1(-tau * length) / tau
    }
}

impl SkyIrradiance {
    /// Table dimensions in altitude and sine of elevation.
    pub const SIZE: [usize; 2] = [WIDTH, HEIGHT];

    /// Use the same sixteen altitude samples of the remaining air column as
    /// the camera's UniverseData. Airless bodies need no allocation.
    #[must_use]
    pub fn new(medium: Medium, columns: [f64; 16]) -> Self {
        let top = f64::from(medium.profile[0]);
        if top <= 0. {
            return Self::default();
        }
        let mut values = vec![[0.; 3]; WIDTH * HEIGHT];
        for (row, data) in values.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            let sun = 2. * row as f64 / (HEIGHT - 1) as f64 - 1.;
            let lit = medium.lit_column(&columns, sun);
            if lit <= 0. {
                continue;
            }
            // E4 air mass saturates at -2 degrees. Only beam extinction
            // uses this clamp. The shadow height and phase use the true angle.
            let beam_sine = det::max(sun, det::sin_cos((-2.0_f64).to_radians()).0);
            let elevation = det::asin(beam_sine).to_degrees();
            let mass = 1.
                / det::max(
                    beam_sine + 0.50572 * det::powf(elevation + 6.07995, -1.6364),
                    0.02,
                );
            for (i, pixel) in data.iter_mut().enumerate() {
                let fraction = column_at(&columns, i as f64 / (WIDTH - 1) as f64);
                *pixel = medium.sky_flux(fraction, sun, mass, lit);
            }
        }
        Self {
            top,
            radius: f64::from(medium.rayleigh[3]),
            values: values.into_boxed_slice(),
        }
    }

    /// Share of the sunlit sky that an observer inside the air still sees
    /// (LICHT §6.5, §6.6), from the altitude in metres and the sine of the
    /// sun's elevation. It is zero from the sine where the mean shadow of the
    /// face reaches the air's top, at every altitude. There this table and the
    /// multiple scattering are zero as well and the eye adapts to the night. On
    /// a cube the sun still lights the air over the nearest edge long after that.
    ///
    /// The fade starts where the shadow passes [`TWILIGHT_START`] of the top, or
    /// the eye itself if that is higher: an eye above the shadow stands in the
    /// sunlight. Climbing below both changes nothing, as it leaves the lit air
    /// above the shadow overhead.
    #[must_use]
    pub fn twilight(&self, altitude: f64, sine: f64) -> f64 {
        if sine >= 0. {
            return 1.;
        }
        if self.top <= 0. || self.radius <= 0. || sine <= -1. {
            return 0.;
        }
        let start = det::clamp(altitude / self.top, TWILIGHT_START, TWILIGHT_LAST_START);
        let height = shadow_height(self.radius, sine) / self.top;
        let t = det::clamp((1. - height) / (1. - start), 0., 1.);
        t * t * (3. - 2. * t)
    }

    /// Bilinear sampling in linear RGB, independent of the camera's up.
    #[must_use]
    pub fn sample(&self, altitude: f64, sine: f64) -> [f64; 3] {
        if self.top <= 0. {
            return [0.; 3];
        }
        let u = (WIDTH - 1) as f64 * det::clamp(altitude / self.top, 0., 1.);
        let v = (HEIGHT - 1) as f64 * det::clamp(0.5 + 0.5 * sine, 0., 1.);
        let x = u as usize;
        let y = v as usize;
        std::array::from_fn(|c| {
            let row = |r: usize| {
                let p = &self.values[r * WIDTH..][..WIDTH];
                lerp(
                    f64::from(p[x][c]),
                    f64::from(p[(x + 1).min(WIDTH - 1)][c]),
                    u.fract(),
                )
            };
            lerp(row(y), row((y + 1).min(HEIGHT - 1)), v.fract())
        })
    }
}

impl Medium {
    /// Equip the irradiance table with the body's half edge in metres.
    /// The fourth lane of Rayleigh is unused by optical coefficients.
    /// Keeping it here also keys the persistent GPU tables by geometry.
    /// A zero radius retains the horizontally infinite reference profile.
    #[must_use]
    pub fn with_reference_radius(mut self, radius_m: f64) -> Self {
        let r = radius_m as f32;
        self.rayleigh[3] = if self.profile[0] > 0. && r.is_finite() && r > 0. {
            r
        } else {
            0.
        };
        self
    }

    // Column above the mean shadow. Match air_lit_column.
    fn lit_column(self, columns: &[f64; 16], sun: f64) -> f64 {
        if sun >= 0. {
            return 1.;
        }
        let radius = f64::from(self.rayleigh[3]);
        if radius <= 0. || sun <= -1. {
            return 0.;
        }
        column_at(
            columns,
            shadow_height(radius, sun) / f64::from(self.profile[0]),
        )
    }

    // 32 equal-solid-angle rays. Integrate their single scattering and the
    // isotropic response function with the same quadrature as air_tabulate.
    fn sky_flux(self, fraction: f64, sun: f64, air_mass: f64, lit: f64) -> [f32; 3] {
        let mut mean = [0.; 3];
        let mut response = [0.; 3];
        let mut sky = [0.; 3];
        let mut diffuse = [0.; 3];
        let scale = self.column_m();
        let extinction = self.extinction_per_m().map(|k| k * scale);
        let start = det::min(fraction, lit);
        for i in 0..32 {
            let y = (f64::from(i) + 0.5) / 16. - 1.;
            // The sky-view LUT's multiple scattering is zero below the
            // horizon. Add only the visible upper sky's single scattering.
            if sun < 0. && y < 0. {
                continue;
            }
            let mu = y * sun
                + det::cos(2.39996323 * f64::from(i))
                    * det::max(0., (1. - y * y) * (1. - sun * sun)).sqrt();
            let [r, m] = phases(mu, f64::from(self.profile[3]));
            let target = if y > 0. { 0. } else { 1. };
            let distance = (target - start).abs() / y.abs();
            let shadow = (fraction - start) / y.abs();
            let ds = distance / 8.;
            for (c, tau) in extinction.into_iter().enumerate() {
                let rayleigh = f64::from(self.rayleigh[c]) * scale;
                let mie = f64::from(self.mie[c]) * scale;
                let weight = (rayleigh * r + mie * m) * integral(tau, ds);
                let mut radiance = 0.;
                for j in 0..8 {
                    let step = f64::from(j);
                    let column = lerp(start, target, (step + 0.5) / 8.);
                    radiance += det::exp(-tau * (column * air_mass + shadow + step * ds)) * weight;
                }
                sky[c] += radiance * det::max(y, 0.);
                if sun >= 0. {
                    let transfer = (rayleigh + mie) * integral(tau, distance);
                    mean[c] += radiance;
                    response[c] += transfer;
                    diffuse[c] += transfer * det::max(y, 0.);
                }
            }
        }
        std::array::from_fn(|c| {
            let multiple = mean[c] / det::max(32. - response[c], 1e-4);
            det::min((sky[c] + multiple * diffuse[c]) * (4. * PI / 32.), 60000.) as f32
        })
    }

    /// Integrated emission of the upper night layer before extinction on
    /// its way to the observer. The caller applies halfway transmission.
    /// The triangular profile has unit area along a normal ray. Integrating
    /// it analytically avoids losing a narrow layer between marching steps.
    #[must_use]
    pub fn airglow(self, altitude: f64, length: f64, ray_up: f64, sun_up: f64) -> [f64; 3] {
        let top = f64::from(self.profile[0]);
        if top <= 0. || length <= 0. || sun_up >= -0.10452846 {
            return [0.; 3];
        }
        let width = 0.04 * top;
        let x = (altitude - 0.85 * top) / width;
        let half = 0.5 * length * ray_up.abs() / width;
        if x.abs() >= 1. + half {
            return [0.; 3];
        }
        let primitive = |s: f64| {
            let t = det::clamp(s, -1., 1.);
            0.5 + t * (1. - 0.5 * t.abs())
        };
        let density = if half < 0.001 {
            det::max(0., 1. - x.abs())
        } else {
            (primitive(x + half) - primitive(x - half)) / (2. * half)
        };
        let t = det::clamp((-0.10452846 - sun_up) / (0.34202014 - 0.10452846), 0., 1.);
        let night = t * t * (3. - 2. * t);
        let emission = 6e-9 * night * density * length / width;
        // Correct for the sea-to-layer optical path. The upper taper
        // leaves at most a small residual column above this layer.
        self.extinction_per_m()
            .map(|k| emission * det::exp(det::min(16., k * self.column_m())))
    }
}
