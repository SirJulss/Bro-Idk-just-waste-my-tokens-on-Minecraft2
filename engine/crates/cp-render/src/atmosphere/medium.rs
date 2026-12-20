//! Optical coefficients and an independent f64 ray integrator (LICHT §§6.1–6.4).
use bytemuck::{Pod, Zeroable};
use cp_core::det;
use std::f64::consts::PI;

mod irradiance;
pub use irradiance::SkyIrradiance;

/// AtmosphereDef at the render boundary. Lengths in metres, three-channel
/// quantities in linear RGB. A missing atmosphere is [Medium::default].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Profile {
    pub top: f64,
    pub scale_height: f64,
    pub taper: f64,
    pub extinction: [f64; 3],
    pub rayleigh: Option<[f64; 3]>,
    pub mie: Option<f64>,
    pub mie_g: Option<f64>,
    pub absorption: Option<[f64; 3]>,
    pub tint: Option<[f64; 3]>,
}

impl Profile {
    // At altitude top - taper, the residual integral in scale heights is
    // ∫₀¹ z exp(-zt) (1 - 3t² + 2t³) dt, z = taper / H. Evaluate its small-z
    // series separately so a very thin upper taper cannot lose the column.
    fn column(self) -> f64 {
        let start = (self.top - self.taper) / self.scale_height;
        let z = self.taper / self.scale_height;
        let tail = if z < 0.25 {
            let mut factor = z;
            let mut sum = 0.;
            for n in 0..10 {
                let i = f64::from(n);
                sum += factor * 6. / ((i + 1.) * (i + 3.) * (i + 4.));
                factor *= -z / (i + 1.);
            }
            sum
        } else {
            let q = 1. / z;
            1. - 6. * q * q * ((1. - 2. * q) + (1. + 2. * q) * det::exp(-z))
        };
        self.scale_height * (-det::exp_m1(-start) + det::exp(-start) * tail)
    }

    /// Convert a checked body profile to the 64-byte GPU uniform.
    ///
    /// # Errors
    /// Invalid profiles or zenith optical depths disagreeing with E4 by more than 1 %.
    pub fn medium(self) -> Result<Medium, &'static str> {
        if self.top == 0. {
            return Ok(Medium::default());
        }
        let finite = |v: f64| (v as f32).is_finite() && v >= 0.;
        let positive = |v: f64| finite(v) && (v as f32) > 0.;
        if !positive(self.top)
            || !positive(self.scale_height)
            || !positive(self.taper)
            || self.taper > self.top
            || !self.extinction.into_iter().all(finite)
        {
            return Err("invalid density profile or extinction");
        }
        let column = self.column();
        if !positive(column) {
            return Err("air column must be finite and positive");
        }
        let minimum = self.extinction.into_iter().fold(f64::INFINITY, det::min);
        let m = 0.3 * minimum;
        let mie = self.mie.unwrap_or(0.9 * m / column);
        let rayleigh = self
            .rayleigh
            .unwrap_or_else(|| self.extinction.map(|v| (v - m) / column));
        let absorption = self.absorption.unwrap_or([0.; 3]);
        let tint = self.tint.unwrap_or([1.; 3]);
        let g = self.mie_g.unwrap_or(0.8);
        if !finite(mie)
            || (g as f32).abs() >= 1.
            || !g.is_finite()
            || !tint.into_iter().all(|v| (0. ..=1.).contains(&v))
            || !rayleigh.into_iter().chain(absorption).all(finite)
        {
            return Err("invalid Rayleigh, Mie, absorption or tint");
        }
        let mut extinction = [0.; 3];
        for (c, beta) in extinction.iter_mut().enumerate() {
            *beta = rayleigh[c] + mie / 0.9 + absorption[c];
            let k = self.extinction[c];
            if !finite(*beta) || (*beta * column - k).abs() > 0.01 * k + f64::EPSILON * k {
                return Err("zenith optical depth and E4 extinction differ by more than 1 %");
            }
        }
        let row = |[r, g, b]: [f64; 3], w: f64| [r as f32, g as f32, b as f32, w as f32];
        Ok(Medium {
            profile: [
                self.top as f32,
                self.scale_height as f32,
                self.taper as f32,
                g as f32,
            ],
            rayleigh: row(rayleigh, 0.),
            mie: row(tint.map(|v| mie * v), mie),
            extinction: row(extinction, column),
        })
    }
}

/// Normalised transport coefficients. Zero is vacuum and requires no division.
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C, align(16))]
pub struct Medium {
    profile: [f32; 4],
    rayleigh: [f32; 4],
    mie: [f32; 4],
    extinction: [f32; 4],
}

/// Radiance arriving from the medium, and the share of background radiance left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transport {
    pub scatter: [f64; 3],
    pub transmission: [f64; 3],
}

impl Default for Transport {
    fn default() -> Self {
        Self {
            scatter: [0.; 3],
            transmission: [1.; 3],
        }
    }
}

impl Transport {
    /// Compose adjacent segments from the observer outwards.
    #[must_use]
    pub fn then(self, far: Self) -> Self {
        Self {
            scatter: std::array::from_fn(|c| {
                self.scatter[c] + self.transmission[c] * far.scatter[c]
            }),
            transmission: std::array::from_fn(|c| self.transmission[c] * far.transmission[c]),
        }
    }
}

pub(super) fn phases(mu: f64, g: f64) -> [f64; 2] {
    let mu = det::clamp(mu, -1., 1.);
    let rayleigh = (3. / (16. * PI)) * (1. + mu * mu);
    let denom = det::max(1. + g * g - 2. * g * mu, 1e-12);
    let mie = (2. * rayleigh) * (1. - g * g) / ((2. + g * g) * denom * denom.sqrt());
    [rayleigh, mie]
}

impl Medium {
    /// Vertical integral of air density divided by density at sea level, in m.
    #[must_use]
    pub fn column_m(self) -> f64 {
        f64::from(self.extinction[3])
    }

    /// Losses from scattering and absorption per metre at sea level.
    #[must_use]
    pub fn extinction_per_m(self) -> [f64; 3] {
        std::array::from_fn(|c| f64::from(self.extinction[c]))
    }

    /// Rayleigh scattering coefficient per metre at sea level.
    #[must_use]
    pub fn rayleigh_per_m(self) -> [f64; 3] {
        std::array::from_fn(|c| f64::from(self.rayleigh[c]))
    }

    /// Constant-coefficient Beer–Lambert integral at one ray midpoint. The
    /// caller supplies incident (already shadowed and attenuated) irradiance.
    #[must_use]
    pub fn segment(
        self,
        altitude: f64,
        length: f64,
        mu: f64,
        irradiance: [f64; 3],
        fog: bool,
    ) -> Transport {
        let [top, height, taper, g] = self.profile.map(f64::from);
        if top <= 0. || altitude >= top || length <= 0. {
            return Transport::default();
        }
        let x = det::clamp((top - altitude) / taper, 0., 1.);
        let density = det::exp(-det::max(altitude / height, -2.)) * x * x * (3. - 2. * x);
        let haze = if fog {
            2.5e-4 * det::exp(-det::max(altitude, 0.) / 300.)
        } else {
            0.
        };
        let [rayleigh, mie] = phases(mu, g);
        let mut out = Transport::default();
        for (c, sun) in irradiance.into_iter().enumerate() {
            let beta = f64::from(self.extinction[c]) * density + haze;
            if beta > 0. {
                let scattering = density
                    * (f64::from(self.rayleigh[c]) * rayleigh + f64::from(self.mie[c]) * mie)
                    + 0.9 * haze * mie;
                let optical_depth = beta * length;
                out.transmission[c] = det::exp(-optical_depth);
                out.scatter[c] = sun * scattering * -det::exp_m1(-optical_depth) / beta;
            }
        }
        out
    }

    /// Sixteen unit-irradiance, zenith-view haze samples for the far-body
    /// palette in order of increasing sun elevation, from -90° to +90°.
    #[must_use]
    pub fn far_haze(self) -> [[f32; 3]; 16] {
        let [top, height, taper, _] = self.profile.map(f64::from);
        if top <= 0. {
            return [[0.; 3]; 16];
        }
        std::array::from_fn(|i| {
            let elevation = -90. + 12. * i as f64;
            if elevation <= 0. {
                return [0.; 3];
            }
            let mu = det::sin(elevation.to_radians());
            let mass = 1. / det::max(mu + 0.50572 * det::powf(elevation + 6.07995, -1.6364), 0.02);
            let ds = top / 64.;
            let mut column = self.column_m();
            let mut result = Transport::default();
            for j in 0..64 {
                let altitude = (f64::from(j) + 0.5) * ds;
                let t = det::clamp((top - altitude) / taper, 0., 1.);
                let rho = det::exp(-altitude / height) * t * t * (3. - 2. * t);
                let above = det::max(column - 0.5 * ds * rho, 0.);
                let sun = self.extinction_per_m().map(|k| det::exp(-k * mass * above));
                result = result.then(self.segment(altitude, ds, mu, sun, false));
                column -= ds * rho;
            }
            result.scatter.map(|v| v as f32)
        })
    }
}
