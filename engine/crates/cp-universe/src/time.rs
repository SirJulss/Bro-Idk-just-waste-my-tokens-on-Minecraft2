//! Tick-based simulation time and fractional ephemeris for the renderer.
use crate::SystemDef;
use cp_core::{
    det,
    frames::BodyFrame,
    ids::BodyId,
    time::{TICK_DT, TICK_HZ, Tick},
};

/// A whole tick plus a render fraction in [0, 1).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct SimTime {
    pub tick: Tick,
    pub frac: f64,
}
impl SimTime {
    pub const ZERO: Self = Self::at(Tick::ZERO);
    /// A whole simulation tick.
    pub const fn at(tick: Tick) -> Self {
        Self { tick, frac: 0.0 }
    }
    /// Clamp the render fraction to [0, 1), mapping NaN to zero.
    pub fn new(tick: Tick, frac: f64) -> Self {
        Self {
            tick,
            frac: if frac.is_nan() {
                0.0
            } else {
                det::clamp(frac, 0.0, 1.0_f64.next_down())
            },
        }
    }
    /// Seconds since tick zero.
    pub fn seconds(self) -> f64 {
        self.tick.seconds() + self.frac * TICK_DT
    }
}
/// Signed elapsed seconds, retaining single-tick differences even near u64::MAX.
pub fn seconds_between(from: Tick, to: Tick) -> f64 {
    (i128::from(to.0) - i128::from(from.0)) as f64 / f64::from(TICK_HZ)
}
impl SystemDef {
    /// Composed system-space frames at one instant, in body-id order.
    pub fn frames_at(&self, time: SimTime) -> Vec<BodyFrame> {
        self.frames(time.seconds())
    }
    /// One body's composed frame at the requested instant.
    pub fn body_frame_at(&self, id: BodyId, time: SimTime) -> BodyFrame {
        self.body_frame(id, time.seconds())
    }
}
