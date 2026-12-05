//! Analytic massless two-body trajectories in centre-relative inertial axes.
use crate::{KeplerOrbit, OrbitState, seconds_between, solve_kepler};
use core::f64::consts::{PI, TAU};
use cp_core::{
    det,
    math::DVec3,
    time::{TICK_HZ, Tick},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConicKind {
    Ellipse,
    Parabola,
    Hyperbola,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crossing {
    Outward,
    Inward,
}
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConicError {
    #[error("non-finite state")]
    NonFinite,
    #[error("non-positive mu")]
    NonPositiveMu,
    #[error("at centre")]
    AtCentre,
    #[error("invalid encoding")]
    Decode,
}

/// Only mu, epoch and state are persisted. The cached invariants are rebuilt on load.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conic {
    mu: f64,
    epoch: Tick,
    state: OrbitState,
    r0: f64,
    sqrt_mu: f64,
    alpha: f64,
    sigma: f64,
    h: DVec3,
    evec: DVec3,
    e: f64,
    peri: DVec3,
    ahead: DVec3,
    q: f64,
    mean_motion: f64,
    mean_epoch: f64,
    peri_time: f64,
}

#[cfg(test)]
thread_local! { static ITERATIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }

// Fifth-order Laguerre-Conway denominator, scaled by F' before squaring.
#[inline]
fn laguerre(step: f64, curvature: f64) -> f64 {
    #[cfg(test)]
    ITERATIONS.with(|n| n.set(n.get() + 1));
    5.0 * step / (1.0 + (16.0 - 20.0 * step * curvature).abs().sqrt())
}

fn asinh(x: f64) -> f64 {
    let a = x.abs();
    if a > 1e150 {
        return x.signum() * (det::ln(a) + core::f64::consts::LN_2);
    }
    x.signum() * det::ln_1p(a + a * a / (1.0 + (1.0 + a * a).sqrt()))
}

// Universal functions U_i = chi^i c_i(alpha chi²). The half-angle identities
// avoid subtracting two nearly equal cosines. The series end below one ulp.
fn universal(alpha: f64, x: f64) -> [f64; 4] {
    let xx = x * x;
    let z = alpha * xx;
    if z.abs() < 0.1 {
        let c = 0.5
            - z * (1.0 / 24.0
                - z * (1.0 / 720.0
                    - z * (1.0 / 40320.0
                        - z * (1.0 / 3628800.0 - z * (1.0 / 479001600.0 - z / 87178291200.0)))));
        let s = 1.0 / 6.0
            - z * (1.0 / 120.0
                - z * (1.0 / 5040.0
                    - z * (1.0 / 362880.0
                        - z * (1.0 / 39916800.0
                            - z * (1.0 / 6227020800.0 - z / 1307674368000.0)))));
        return [1.0 - z * c, x * (1.0 - z * s), xx * c, x * xx * s];
    }
    let root = alpha.abs().sqrt();
    let half = 0.5 * root * x;
    let (s, c) = if alpha > 0.0 {
        det::sin_cos(half)
    } else {
        (det::sinh(half), det::cosh(half))
    };
    let u1 = 2.0 * s * c / root;
    let u2 = 2.0 * (s / root) * (s / root);
    [1.0 - alpha * u2, u1, u2, (x - u1) / alpha]
}

impl Conic {
    pub const ENCODED_BYTES: usize = 64;
    pub const UNIVERSAL_STEPS: u32 = 12;
    /// Define an orbit by metres, metres per second and the centre's mu in m³/s².
    pub fn from_state(
        mu: f64,
        epoch: Tick,
        position: DVec3,
        velocity: DVec3,
    ) -> Result<Self, ConicError> {
        if !mu.is_finite() || !position.is_finite() || !velocity.is_finite() {
            return Err(ConicError::NonFinite);
        }
        if mu <= 0.0 {
            return Err(ConicError::NonPositiveMu);
        }
        let r0 = position.length();
        if position == DVec3::ZERO {
            return Err(ConicError::AtCentre);
        }
        let sqrt_mu = mu.sqrt();
        let radial = position / r0;
        let h = position.cross(velocity);
        let evec = velocity.cross(h) / mu - radial;
        let e = evec.length();
        let q = (h.length_squared() / mu) / (1.0 + e);
        let sigma = position.dot(velocity) / sqrt_mu;
        let binding = 2.0 - r0 * (velocity.length_squared() / mu);
        // An escape-speed state rounded to f64 has no resolvable binding energy.
        let alpha = if binding.abs() <= 4.0 * f64::EPSILON {
            0.0
        } else if e <= 4.0 * f64::EPSILON {
            1.0 / r0
        } else {
            2.0 / r0 - velocity.length_squared() / mu
        };
        let mut a = 1.0 / alpha.abs();
        // Cartesian rounding can scatter an authored whole-metre axis across
        // neighbouring floats. Resolve that ambiguity only for well-conditioned
        // ellipses, identically in from_state and decode.
        if alpha > 0.0
            && e <= 0.95
            && (a - a.round()).abs() <= 8.0 * f64::EPSILON * a
            && a.round() > 0.0
        {
            a = a.round();
        }
        let mut mean_motion = (mu / (a * a * a)).sqrt();
        if alpha != 0.0 && (!mean_motion.is_finite() || mean_motion == 0.0) {
            mean_motion = sqrt_mu * alpha.abs().sqrt() * alpha.abs();
        }
        // Below the resolution of the eccentricity vector its direction can even
        // have a spurious normal component. Use the epoch radius as phase origin.
        let peri = if e <= 4.0 * f64::EPSILON {
            radial
        } else {
            evec / e
        };
        // Construct an orthonormal pair even when the small difference in evec
        // has picked up a component perpendicular to the orbit plane.
        let normal = h.normalize_or_zero();
        let ahead = normal.cross(peri).normalize_or_zero();
        let peri = if normal == DVec3::ZERO {
            peri
        } else {
            ahead.cross(normal)
        };
        let mut orbit = Self {
            mu,
            epoch,
            state: OrbitState { position, velocity },
            r0,
            sqrt_mu,
            alpha,
            sigma,
            h,
            evec,
            e,
            peri,
            ahead,
            q,
            mean_motion,
            mean_epoch: 0.0,
            peri_time: 0.0,
        };
        if !r0.is_finite()
            || r0 == 0.0
            || !e.is_finite()
            || !q.is_finite()
            || !alpha.is_finite()
            || !sigma.is_finite()
            || !mean_motion.is_finite()
            || (alpha != 0.0 && mean_motion == 0.0)
        {
            return Err(ConicError::NonFinite);
        }
        if orbit.fast() {
            let angle = det::atan2(
                position.dot(ahead) / (1.0 - e * e).sqrt(),
                position.dot(peri) + e / alpha,
            );
            orbit.mean_epoch = angle - e * det::sin(angle);
            orbit.peri_time = -orbit.mean_epoch / mean_motion;
        } else {
            // sigma = e U1. Using radial velocity here retains the sign and
            // precision right at an apsis where r - q loses significant digits.
            let k = alpha.abs().sqrt();
            let x = if alpha > 0.0 {
                det::atan2(k * sigma, 1.0 - alpha * r0) / k
            } else if alpha < 0.0 {
                asinh(k * sigma / e) / k
            } else {
                sigma / e
            };
            orbit.peri_time = -(q * x + e * universal(alpha, x)[3]) / sqrt_mu;
        }
        if let Some(p) = orbit.period()
            && orbit.peri_time <= -0.5 * p
        {
            orbit.peri_time += p;
        }
        if !orbit.peri_time.is_finite() {
            return Err(ConicError::NonFinite);
        }
        Ok(orbit)
    }
    /// Use a celestial orbit’s epoch-zero state and its two-body gravitational parameter.
    pub fn from_orbit(orbit: &KeplerOrbit) -> Self {
        let state = orbit.state(0.0);
        Self::from_state(orbit.mu(), Tick::ZERO, state.position, state.velocity)
            .expect("validated celestial orbit")
    }
    /// Gravitational parameter in m³/s².
    pub fn mu(&self) -> f64 {
        self.mu
    }
    /// Tick of the verbatim defining state.
    pub fn epoch(&self) -> Tick {
        self.epoch
    }
    /// Epoch position in metres and velocity in metres per second, in inertial centre axes.
    pub fn defining_state(&self) -> OrbitState {
        self.state
    }
    /// Energy class, including degenerate rectilinear trajectories.
    pub fn kind(&self) -> ConicKind {
        if self.alpha > 0.0 {
            ConicKind::Ellipse
        } else if self.alpha < 0.0 {
            ConicKind::Hyperbola
        } else {
            ConicKind::Parabola
        }
    }
    /// Zero speed or angular momentum below 10⁻¹² of the radius–speed product.
    pub fn is_radial(&self) -> bool {
        self.state.velocity == DVec3::ZERO
            || self.h.length() < 1e-12 * self.r0 * self.state.velocity.length()
    }
    /// Dimensionless magnitude of the eccentricity vector.
    pub fn eccentricity(&self) -> f64 {
        self.e
    }
    /// Points towards periapsis in the inertial axes.
    pub fn eccentricity_vector(&self) -> DVec3 {
        self.evec
    }
    /// Specific angular momentum in m²/s.
    pub fn angular_momentum(&self) -> DVec3 {
        self.h
    }
    /// Specific orbital energy in m²/s², zero on a parabola.
    pub fn specific_energy(&self) -> f64 {
        -0.5 * self.mu * self.alpha
    }
    /// Signed metres, negative on hyperbolas and absent on parabolas.
    pub fn semi_major_axis(&self) -> Option<f64> {
        (self.alpha != 0.0).then(|| 1.0 / self.alpha)
    }
    /// Orbital parameter h²/μ in metres.
    pub fn semi_latus_rectum(&self) -> f64 {
        self.h.length_squared() / self.mu
    }
    /// Minimum continuous centre distance in metres.
    pub fn periapsis_distance(&self) -> f64 {
        self.q
    }
    /// Maximum continuous centre distance in metres, for bound orbits.
    pub fn apoapsis_distance(&self) -> Option<f64> {
        (self.alpha > 0.0).then(|| (1.0 + self.e) / self.alpha)
    }
    /// Time in seconds between periapsis passages on a bound orbit.
    pub fn period(&self) -> Option<f64> {
        (self.alpha > 0.0).then(|| TAU / self.mean_motion)
    }
    /// Seconds from the epoch to the closest periapsis, choosing the future one at a tie.
    pub fn periapsis_offset(&self) -> f64 {
        if self.sigma == 0.0 && self.alpha * self.r0 > 1.0 {
            // At apoapsis both passages are equally close. Select the future
            // one before floating-point time-of-flight rounding breaks the tie.
            return PI / self.mean_motion;
        }
        self.peri_time
    }
    fn fast(&self) -> bool {
        self.alpha > 0.0 && self.e <= 0.95 && !self.is_radial()
    }
    /// Time of flight from periapsis to a radius on the outgoing leg. Inverting
    /// r = q + e U2 in half angles also gives Barker's equation when alpha = 0.
    fn flight_to_radius(&self, r: f64) -> f64 {
        let w = (det::max(0.0, r - self.q) / (2.0 * self.e)).sqrt();
        let root = self.alpha.abs().sqrt();
        let x = if self.alpha > 0.0 {
            2.0 * det::asin(det::min(1.0, root * w)) / root
        } else if self.alpha < 0.0 {
            2.0 * asinh(root * w) / root
        } else {
            2.0 * w
        };
        (self.q * x + self.e * universal(self.alpha, x)[3]) / self.sqrt_mu
    }
    /// Evaluate at a whole simulation tick; no prior propagation is needed.
    pub fn state_at(&self, tick: Tick) -> OrbitState {
        self.state_after(seconds_between(self.epoch, tick))
    }
    /// Render position and velocity at a signed offset from the defining epoch, in seconds.
    pub fn state_after(&self, seconds: f64) -> OrbitState {
        if seconds == 0.0 {
            return self.state;
        }
        if self.fast() {
            let a = 1.0 / self.alpha;
            let mut travel = self.mean_motion * seconds;
            if !travel.is_finite() {
                travel = self.mean_motion * (seconds % (TAU / self.mean_motion));
            }
            let phase = (self.mean_epoch.rem_euclid(TAU) + travel + PI).rem_euclid(TAU) - PI;
            let (s, c) = det::sin_cos(solve_kepler(phase, self.e));
            let b = a * (1.0 - self.e * self.e).sqrt();
            let rate = self.mean_motion / (1.0 - self.e * c);
            return OrbitState {
                position: self.peri * (a * (c - self.e)) + self.ahead * (b * s),
                velocity: self.peri * (-a * s * rate) + self.ahead * (b * c * rate),
            };
        }
        let dt = if let Some(period) = self.period() {
            let t = seconds % period;
            if t.abs() > 0.5 * period {
                t - t.signum() * period
            } else {
                t
            }
        } else {
            seconds
        };
        if dt == 0.0 {
            return self.state;
        }
        let time = dt - self.peri_time;
        if self.alpha < 0.0
            && det::ln(time.abs()) + det::ln(self.mean_motion) - det::ln(self.e) > 32.0
        {
            return self.distant_hyperbola(time);
        }
        // Past a close periapsis, solve in anomaly measured from periapsis:
        // the time equation then has only terms of the same sign.
        if self.h == DVec3::ZERO
            || (dt * self.peri_time > 0.0 && dt.abs() >= 0.5 * self.peri_time.abs())
            || self.alpha == 0.0 && time.abs() > 1e90
        {
            return self.periapsis_state(time);
        }
        self.universal_state(dt)
    }
    // At a radial collision the defining-state equation has a triple root.
    // Translate the universal anomaly to the collision first: r = U2 and
    // sqrt(mu) t = U3 on both branches. This also fixes the continuation
    // (outgoing along the same ray) without subtracting nearly equal vectors.
    fn periapsis_state(&self, mut time: f64) -> OrbitState {
        if let Some(p) = self.period() {
            time %= p;
            if time.abs() > 0.5 * p {
                time -= time.signum() * p;
            }
        }
        if time == 0.0 {
            return OrbitState {
                position: self.peri * self.q,
                velocity: if self.q == 0.0 {
                    DVec3::ZERO
                } else {
                    self.ahead * (self.h.length() / self.q)
                },
            };
        }
        // Divide the time equation by t before forming U3 on very long parabolas.
        if self.alpha == 0.0 && time.abs() > 1e90 {
            let scale = det::cbrt(time.abs()) * det::cbrt(self.sqrt_mu) * det::cbrt(6.0 / self.e);
            let linear = (self.q / self.sqrt_mu) * (scale / time.abs());
            let mut y = 1.0;
            for _ in 0..Self::UNIVERSAL_STEPS {
                let d = (y * y * y + linear * y - 1.0) / (3.0 * y * y + linear);
                y -= laguerre(d, 6.0 * y / (3.0 * y * y + linear));
            }
            let x = time.signum() * y * scale;
            return self.perifocal_universal(1.0, x, 0.5 * x * x);
        }
        let target = time.abs() * self.sqrt_mu;
        let mut x = det::cbrt(time.abs()) * det::cbrt(self.sqrt_mu) * det::cbrt(6.0 / self.e);
        if self.q > 0.0 {
            x = det::min(x, target / self.q);
        }
        if self.alpha < 0.0 {
            let log_m = det::ln(time.abs()) + det::ln(self.mean_motion);
            if log_m - det::ln(self.e) > 1.0 {
                let h = log_m + core::f64::consts::LN_2 - det::ln(self.e);
                x = h / (-self.alpha).sqrt();
            }
        }
        for _ in 0..Self::UNIVERSAL_STEPS {
            let [_, u1, u2, u3] = universal(self.alpha, x);
            let r = self.q + self.e * u2;
            let d = (self.q * x + self.e * u3 - target) / r;
            x -= laguerre(d, self.e * u1 / r);
        }
        let [u0, u1, u2, _] = universal(self.alpha, x * time.signum());
        self.perifocal_universal(u0, u1, u2)
    }
    fn perifocal_universal(&self, u0: f64, u1: f64, u2: f64) -> OrbitState {
        let r = self.q + self.e * u2;
        let h = self.h.length();
        OrbitState {
            position: self.peri * (self.q - u2) + self.ahead * ((h / self.sqrt_mu) * u1),
            velocity: self.peri * (-self.sqrt_mu * (u1 / r)) + self.ahead * (h * (u0 / r)),
        }
    }
    fn universal_state(&self, dt: f64) -> OrbitState {
        let target = self.sqrt_mu * dt;
        let beta = 1.0 - self.alpha * self.r0;
        let mut x = if self.alpha > 0.0 {
            self.alpha * target
        } else {
            dt.signum()
                * det::min(
                    target.abs() / self.r0,
                    det::cbrt(target.abs()) * det::cbrt(6.0),
                )
        };
        if self.alpha < 0.0 {
            let root = (-self.alpha).sqrt();
            let denominator = self.r0 * (-self.alpha) + 1.0 + dt.signum() * self.sigma * root;
            let log_time = det::ln(dt.abs()) + det::ln(self.mean_motion);
            if log_time > 1.0 && dt.signum() * self.sigma >= 0.0 {
                let anomaly = log_time + core::f64::consts::LN_2 - det::ln(denominator);
                if anomaly > 700.0 || !target.is_finite() {
                    return self.distant_hyperbola(dt - self.peri_time);
                }
                if anomaly > 0.0 {
                    x = dt.signum() * anomaly / root;
                }
            }
        }
        for _ in 0..Self::UNIVERSAL_STEPS {
            let [u0, u1, u2, u3] = universal(self.alpha, x);
            let f = self.r0 * x + self.sigma * u2 + beta * u3 - target;
            let r = self.r0 + self.sigma * u1 + beta * u2;
            let dr = self.sigma * u0 + beta * u1;
            // Scale by r before squaring to avoid overflow on long hyperbolic arcs.
            let step = f / r;
            x -= laguerre(step, dr / r);
        }
        let [_, u1, u2, _] = universal(self.alpha, x);
        let f = 1.0 - u2 / self.r0;
        // Substitute the time equation in g; dt - U3/sqrt(mu) loses all
        // significant digits on very eccentric bound orbits near apoapsis.
        let g = (self.r0 * u1 + self.sigma * u2) / self.sqrt_mu;
        let position = f * self.state.position + g * self.state.velocity;
        let r = position.length();
        if r == 0.0 {
            // Point-mass collision: the radial orbit has no defined velocity at this instant.
            return OrbitState {
                position,
                velocity: DVec3::ZERO,
            };
        }
        let velocity = (-self.sqrt_mu * u1 / self.r0 / r) * self.state.position
            + (1.0 - u2 / r) * self.state.velocity;
        OrbitState { position, velocity }
    }
    fn distant_hyperbola(&self, time: f64) -> OrbitState {
        // Work in H with the residual divided by mean anomaly. This is the
        // universal time equation shifted to periapsis and scaled by |a|^(-3/2).
        let log_m = det::ln(time.abs()) + det::ln(self.mean_motion);
        let base = log_m + core::f64::consts::LN_2 - det::ln(self.e);
        let inv_m = det::exp(-log_m);
        let mut h = base;
        for _ in 0..Self::UNIVERSAL_STEPS {
            let exp = det::exp(h - base);
            let small = det::exp(-2.0 * h);
            let sh = exp * (1.0 - small);
            let ch = exp * (1.0 + small);
            let d = (sh - h * inv_m - 1.0) / (ch - inv_m);
            h -= laguerre(d, sh / (ch - inv_m));
        }
        let h = det::min(h, 700.0); // continue the tangent beyond the analytic domain
        let a = -1.0 / self.alpha;
        let v = self.sqrt_mu * (-self.alpha).sqrt();
        let b = (1.0 - 1.0 / (self.e * self.e)).sqrt();
        let dir = (-self.peri * (time.signum() / self.e)) + self.ahead * b;
        let tail = det::exp(-h);
        let inverse_cosh = 2.0 * tail / (1.0 + tail * tail);
        let velocity = (-self.peri * (time.signum() * det::tanh(h)) + self.ahead * (self.e * b))
            * (v / (self.e - inverse_cosh));
        // sinh(H) = (M + H)/e: separate the linear term before multiplying
        // by |a| so neither the exponential nor the displacement overflows first.
        let offset = self.peri * (a * (self.e - tail - h / self.e))
            + self.ahead * (time.signum() * a * b * h);
        let p = dir * v * time + offset;
        OrbitState {
            position: DVec3::new(
                det::clamp(p.x, -f64::MAX, f64::MAX),
                det::clamp(p.y, -f64::MAX, f64::MAX),
                det::clamp(p.z, -f64::MAX, f64::MAX),
            ),
            velocity,
        }
    }
    /// Centre distance in metres at a simulation tick.
    pub fn radius_at(&self, tick: Tick) -> f64 {
        self.state_at(tick).position.length()
    }
    /// First tick satisfying the inclusive radius predicate in the closed interval.
    pub fn next_radius_crossing(
        &self,
        r: f64,
        crossing: Crossing,
        from: Tick,
        until: Tick,
    ) -> Option<Tick> {
        if from > until || r.is_nan() {
            return None;
        }
        let qualifies = |t| match crossing {
            Crossing::Outward => self.radius_at(t) >= r,
            Crossing::Inward => self.radius_at(t) <= r,
        };
        if qualifies(from) {
            return Some(from);
        }
        if from == until || r < 0.0 || !r.is_finite() {
            return None;
        }
        let slack = 32.0 * f64::EPSILON * det::max(self.r0, r);
        if r < self.q - slack || self.apoapsis_distance().is_some_and(|a| r > a + slack) {
            return None;
        }
        if self.e <= 32.0 * f64::EPSILON {
            // At a circular boundary only roundoff distinguishes adjacent ticks.
            return (from.0 + 1..=until.0).map(Tick).find(|&t| qualifies(t));
        }
        let flight = self.flight_to_radius(r);
        let mut delay = self.peri_time
            + match crossing {
                Crossing::Outward => flight,
                Crossing::Inward => -flight,
            }
            - seconds_between(self.epoch, from);
        let period = self.period();
        // Near a tangent, a few ulps of radial error can correspond to many
        // ticks. Bound the confirmation interval by the radial speed or by the
        // curvature at an apsis (whichever resolves the uncertainty first).
        let radial_error = if r == 0.0 {
            0.0
        } else {
            let tolerance = 64.0 * f64::EPSILON * det::max(r, self.r0);
            let latus = self.semi_latus_rectum();
            let speed2 = self.mu / r * (2.0 - self.alpha * r - latus / r);
            let acceleration = self.mu / r / r * (latus / r - 1.0).abs();
            let linear = tolerance / det::max(0.0, speed2).sqrt();
            let curved = (4.0 * tolerance / acceleration).sqrt();
            det::min(linear, curved)
        };
        let anomaly_error = 16.0
            * f64::EPSILON
            * (self.peri_time.abs() + flight.abs() + seconds_between(self.epoch, from).abs());
        let uncertainty = radial_error + anomaly_error;
        if let Some(p) = period {
            delay = delay.rem_euclid(p);
            if delay > p - uncertainty {
                delay -= p;
            }
        }
        let span = seconds_between(from, until);
        loop {
            let hz = f64::from(TICK_HZ);
            let pad = uncertainty + 2.0 / hz + 16.0 * f64::EPSILON * delay.abs();
            if delay < -pad || delay > span + pad {
                return None;
            }
            let mut t = from + (((delay - pad) * hz).floor() as u64).max(1);
            let last = (from + (((delay + pad) * hz).ceil() as u64)).min(until);
            while t <= last {
                if qualifies(t) {
                    while t > from && qualifies(Tick(t.0 - 1)) {
                        t.0 -= 1;
                    }
                    return Some(t);
                }
                if t == last {
                    break;
                }
                t += 1;
            }
            let p = period?;
            if p * f64::from(TICK_HZ) < 1.0 || delay + p == delay {
                return (from.0 + 1..=until.0).map(Tick).find(|&t| qualifies(t));
            }
            delay += p;
        }
    }
    /// Append the map polyline including both ends (only the start for zero segments).
    pub fn sample(&self, from_s: f64, to_s: f64, segments: u32, out: &mut Vec<DVec3>) {
        out.push(self.state_after(from_s).position);
        for i in 1..=segments {
            let t = if i == segments {
                to_s
            } else {
                from_s + (to_s - from_s) * (f64::from(i) / f64::from(segments))
            };
            out.push(self.state_after(t).position);
        }
    }
    /// Append the 64-byte little-endian defining state.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend(self.mu.to_le_bytes());
        out.extend(self.epoch.0.to_le_bytes());
        for v in [self.state.position, self.state.velocity] {
            for x in v.to_array() {
                out.extend(x.to_le_bytes());
            }
        }
    }
    /// Validate exactly one encoded state and reconstruct its invariants.
    pub fn decode(bytes: &[u8]) -> Result<Self, ConicError> {
        let words: &[u8; 64] = bytes.try_into().map_err(|_| ConicError::Decode)?;
        let w = words.as_chunks::<8>().0;
        let f = |i: usize| f64::from_le_bytes(w[i]);
        Self::from_state(
            f(0),
            Tick(u64::from_le_bytes(w[1])),
            DVec3::new(f(2), f(3), f(4)),
            DVec3::new(f(5), f(6), f(7)),
        )
    }
}
#[cfg(test)]
mod tests;
