//! Air on the same equipotential shells used by gravity.
use crate::GravityField;
#[cfg(test)]
mod tests;
use cp_core::{det, math::DVec3};

/// Air top, scale height and taper in metres, surface density in kg/m³. Extinction is
/// zenith optical depth per linear RGB channel. The last five fields preserve E5 optics.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct AtmosphereDef {
    pub top: f64,
    pub surface_density: f64,
    pub scale_height: f64,
    pub taper: f64,
    pub extinction: [f64; 3],
    pub rayleigh: Option<[f64; 3]>,
    pub mie: Option<f64>,
    pub mie_g: Option<f64>,
    pub absorption: Option<[f64; 3]>,
    pub tint: Option<[f64; 3]>,
}
impl AtmosphereDef {
    /// Default terrestrial profile for an atmosphere of this height (m).
    pub fn for_top(top: f64) -> Self {
        let scale_height = top / 3.2;
        Self {
            top,
            surface_density: 1.225,
            scale_height,
            taper: det::min(top / 4.0, 2.0 * scale_height),
            extinction: [0.075, 0.14, 0.30],
            rayleigh: None,
            mie: None,
            mie_g: None,
            absorption: None,
            tint: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Atmosphere {
    def: AtmosphereDef,
    reach: f64,
    column: f64,
}

impl Atmosphere {
    pub(crate) fn new(def: AtmosphereDef, field: &GravityField) -> Self {
        let mut lo = 0.0;
        let mut hi = field.kepler_radius();
        let diagonal = DVec3::ONE.normalize();
        for _ in 0..64 {
            let mid = (lo + hi) * 0.5;
            if field.altitude(mid * diagonal) < def.top {
                lo = mid
            } else {
                hi = mid
            }
        }
        let mut air = Self {
            def,
            reach: hi,
            column: 0.0,
        };
        air.column = air.integral(0.0);
        air
    }
    pub fn def(&self) -> &AtmosphereDef {
        &self.def
    }
    /// Largest radius of the outer shell in metres (corner diagonal).
    pub fn reach(&self) -> f64 {
        self.reach
    }
    /// Mass density (kg/m³) at equipotential altitude a (m).
    pub fn density_at_altitude(&self, a: f64) -> f64 {
        self.def.surface_density * self.relative_density(a)
    }

    fn relative_density(&self, a: f64) -> f64 {
        let d = &self.def;
        if a >= d.top {
            return 0.0;
        }
        // Reverse smoothstep avoids subtractive cancellation just below the top.
        let t = det::clamp((d.top - a) / d.taper, 0.0, 1.0);
        det::exp(-det::max(a / d.scale_height, -2.0)) * (t * t * (3.0 - 2.0 * t))
    }
    pub fn density(&self, field: &GravityField, p_body: DVec3) -> f64 {
        self.density_at_altitude(field.altitude(p_body))
    }
    pub fn contains(&self, field: &GravityField, p_body: DVec3) -> bool {
        field.altitude(p_body) < self.def.top
    }
    /// Remaining vertical column, relative to the column above altitude zero.
    pub fn column_fraction(&self, a: f64) -> f64 {
        self.integral(a) / self.column
    }

    fn integral(&self, a: f64) -> f64 {
        // Split where the profile changes formula. Integrate the constant core exactly.
        let floor = -2.0 * self.def.scale_height;
        let start = det::max(a, floor);
        let taper = self.def.top - self.def.taper;
        det::max(floor - a, 0.0) / self.column_unit() * self.relative_density(floor)
            + self.quadrature(start, taper)
            + self.quadrature(det::max(start, taper), self.def.top)
    }
    // Using a common length unit cancels rho0 and keeps a thin atmosphere's
    // normalisation representable. Split long intervals at eight scale heights.
    fn column_unit(&self) -> f64 {
        det::min(self.def.scale_height, self.def.top)
    }
    fn quadrature(&self, lo: f64, hi: f64) -> f64 {
        let span = 8.0 * self.def.scale_height;
        if hi - lo <= span {
            return self.gauss16(lo, hi);
        }
        // The unintegrated exponential tail above 64 scale heights is < 2e-28.
        let mut sum = 0.0;
        for i in 0..8 {
            let start = lo + f64::from(i) * span;
            if start >= hi {
                break;
            }
            sum += self.gauss16(start, det::min(hi, start + span));
        }
        sum
    }

    fn gauss16(&self, lo: f64, hi: f64) -> f64 {
        if hi <= lo {
            return 0.0;
        }
        const NODES: [(f64, f64); 8] = [
            (0.09501250983763744, 0.1894506104550685),
            (0.2816035507792589, 0.1826034150449236),
            (0.4580167776572274, 0.16915651939500254),
            (0.6178762444026438, 0.14959598881657673),
            (0.755404408355003, 0.12462897125553387),
            (0.8656312023878318, 0.09515851168249278),
            (0.9445750230732326, 0.06225352393864789),
            (0.9894009349916499, 0.027152459411754095),
        ];
        let half = (hi - lo) * 0.5;
        let mid = lo + half;
        (half / self.column_unit())
            * NODES
                .iter()
                .map(|(x, w)| {
                    w * (self.relative_density(mid - half * x)
                        + self.relative_density(mid + half * x))
                })
                .sum::<f64>()
    }
}
