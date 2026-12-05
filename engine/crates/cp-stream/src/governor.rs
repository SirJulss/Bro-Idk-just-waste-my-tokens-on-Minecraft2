//! The LOD-bias governor (STREAMING.md §3.7; prototype rule `src/render/lod.rs:581-587`).
//!
//! cp-app feeds the GPU frame time of the latest timed frame and writes the returned bias into
//! the displayed view's `lod_bias`. In Deterministic mode cp-app supplies fixed view biases:
//! 1.0 for E3, and 1.5 for the background Primary while the E4 telescope or map is displayed.

use cp_core::det;

/// Smallest bias.
pub const MIN_BIAS: f64 = 1.0;
/// Largest bias.
pub const MAX_BIAS: f64 = 1.5;
/// Growth per observation while the GPU is slow.
const RAISE: f64 = 1.018;
/// Decay per observation while the GPU has room.
const LOWER: f64 = 0.997;
/// Above this share of the target the bias grows.
const SLOW_SHARE: f64 = 0.88;
/// Below this share of the target the bias decays.
const FAST_SHARE: f64 = 0.70;

/// Raises the bias while the GPU frame time exceeds 0.88 · target, lowers it while it stays
/// below 0.70 · target, clamped to `[1.0, 1.5]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Governor {
    target_ms: f64,
    bias: f64,
}

impl Governor {
    /// A governor for a frame-time target in ms (16.6 for 60 Hz), starting at bias 1.0.
    #[must_use]
    pub fn new(target_ms: f64) -> Self {
        Self {
            target_ms,
            bias: MIN_BIAS,
        }
    }

    /// Takes one GPU frame time in ms and returns the new bias. Non-finite times are ignored.
    pub fn observe(&mut self, gpu_frame_ms: f64) -> f64 {
        if gpu_frame_ms.is_finite() {
            if gpu_frame_ms > SLOW_SHARE * self.target_ms {
                self.bias *= RAISE;
            } else if gpu_frame_ms < FAST_SHARE * self.target_ms {
                self.bias *= LOWER;
            }
            self.bias = det::clamp(self.bias, MIN_BIAS, MAX_BIAS);
        }
        self.bias
    }

    /// The current bias.
    #[must_use]
    pub fn bias(&self) -> f64 {
        self.bias
    }

    /// The target frame time in ms.
    #[must_use]
    pub fn target_ms(&self) -> f64 {
        self.target_ms
    }
}
