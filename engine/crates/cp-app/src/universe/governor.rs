//! Universe quality controls (LICHT §§4.3, 7.2).
//!
//! The budget gates use their own reports. This controller only sees completed
//! GPU readbacks and never waits for a timestamp or invents a time for a gap.

use crate::scene::stream_glue::BiasGovernor;
use cp_core::det;
use cp_render::{frame_graph::FrameTimings, settings::RenderSettings};

#[cfg(test)]
mod tests;

/// Whether adaptive rendering and E3's independent LOD rule are allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Interactive realtime frames. The scale control also needs dynamic resolution.
    Live,
    /// Realtime benchmark. Fix both E5 controls at the requested shadow range
    /// and native scale, while retaining E3's realtime bias (STREAMING §3.7).
    Measurement,
    /// Fixed shots, probes and deterministic streaming. Bias stays at 1.
    Deterministic,
}

/// The values for the next frame, without changing the saved player settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Effective {
    /// Render scale is per axis. The shadow range is in metres.
    pub settings: RenderSettings,
    /// Bias of the displayed view in [1, 1.5]. Background views retain their own rule.
    pub lod_bias: f64,
}

const WINDOW: u32 = 120;
const P95_RANK: u32 = (95 * WINDOW).div_ceil(100);

/// Comparing the nearest-rank P95 against two thresholds needs only counts.
/// One step per fresh window gives a change time to take effect without
/// repeatedly reacting to the same expensive frames (live policy, A).
#[derive(Clone, Copy, Debug, Default)]
struct Window {
    count: u32,
    above: u32,
    below: u32,
}

enum Step {
    Hold,
    Reduce,
    Restore,
}

impl Window {
    fn push(&mut self, ms: f64, low_ms: f64, high_ms: f64) -> Step {
        self.count += 1;
        self.above += u32::from(ms > high_ms);
        self.below += u32::from(ms < low_ms);
        if self.count < WINDOW {
            return Step::Hold;
        }
        let complete = std::mem::take(self);
        if complete.above > WINDOW - P95_RANK {
            Step::Reduce
        } else if complete.below >= P95_RANK {
            Step::Restore
        } else {
            Step::Hold
        }
    }
}

/// What the controller has settled on for one view, and the evidence it has gathered for
/// the next step. The same in every image of that view, whatever was shown in between.
#[derive(Clone, Copy, Debug)]
struct Governed {
    effective: Effective,
    bias: BiasGovernor,
    shadows: Window,
    gpu: Window,
}

/// A controller belongs to a single viewer or measurement session. Start a
/// new one when the requested settings change, not on a governor step.
#[derive(Debug)]
pub struct Governor {
    requested: RenderSettings,
    mode: Mode,
    /// The state of the displayed view.
    now: Governed,
    /// The eye's own state from the opening of a telescope until the eye is displayed again.
    eye: Option<Governed>,
    last_frame: Option<u64>,
    observations: u64,
}

impl Governor {
    /// Begin with validated settings. Manual live scales are preserved, including
    /// supersampling. I6 measurements start at native scale, see
    /// [`Self::at_requested_scale`] for the exception.
    #[must_use]
    pub fn new(requested: RenderSettings, mode: Mode) -> Self {
        let mut settings = requested;
        if mode != Mode::Live {
            settings.render_scale = 1.0;
            settings.dynamic_resolution = false;
        } else {
            settings.render_scale = crate::settings::live_start_scale(settings);
        }
        Self {
            requested,
            mode,
            now: Governed {
                effective: Effective {
                    settings,
                    lod_bias: 1.0,
                },
                bias: BiasGovernor::default(),
                shadows: Window::default(),
                gpu: Window::default(),
            },
            eye: None,
            last_frame: None,
            observations: 0,
        }
    }

    /// A measurement with `--scale own`: render at the requested scale instead of 100 %.
    /// Both controls stay fixed.
    #[must_use]
    pub fn at_requested_scale(mut self) -> Self {
        self.now.effective.settings.render_scale = self.requested.render_scale;
        self
    }

    /// Read the effective settings without advancing the controller.
    #[must_use]
    pub fn current(&self) -> Effective {
        self.now.effective
    }

    /// Call once after replacing the frame graph. Its frame ids restart at zero.
    /// A resize on the same graph keeps its ids and needs no reset. A delayed
    /// older timestamp by itself is never evidence of a new graph.
    pub fn graph_recreated(&mut self) {
        self.last_frame = None;
        self.now.shadows = Window::default();
        self.now.gpu = Window::default();
    }

    /// Say whether the eye is set aside for a telescope (`frame::eye_aside`), before
    /// [`Self::observe`]. The GPU cost of the eyepiece says nothing about the eye's own image,
    /// so the eye's bias, render scale, shadow range and cadence are kept when it opens and
    /// taken up again when the eye is displayed. Carried over from a cheap eyepiece, bias 1.0
    /// splits the ground around the eye until the eye's own frames have raised it again, and
    /// that burst replaces the cut U20 wants kept. Full scale and shadow range would cost the
    /// eye seconds over its budget, as each step down takes a window of frames. An expensive
    /// eyepiece must not leave the eye blurred either. The eyepiece itself, and a map opened
    /// from it, go on from the current state as before.
    pub fn set_aside(&mut self, aside: bool) {
        if aside {
            self.eye.get_or_insert(self.now);
        } else if let Some(eye) = self.eye.take() {
            self.now = eye;
        }
    }

    /// Offer the renderer's latest GPU timings, in milliseconds. One observation
    /// per new frame, even when streaming polls the same result repeatedly.
    pub fn observe(&mut self, latest: Option<&FrameTimings>) -> Effective {
        let Some(t) = latest else {
            return self.current();
        };
        if self.mode == Mode::Deterministic
            || self.last_frame.is_some_and(|last| t.frame <= last)
            || t.passes
                .iter()
                .any(|p| !p.gpu_ms.is_finite() || p.gpu_ms < 0.0)
        {
            return self.current();
        }
        let total_ms = t.gpu_total_ms();
        if !total_ms.is_finite() || total_ms <= 0.0 {
            return self.current();
        }
        self.last_frame = Some(t.frame);

        let live = self.mode == Mode::Live && self.requested.tier.is_some();

        // Keep E3's per-frame response. A monotone receipt number lets the same
        // BiasGovernor survive even a replacement with an identical first frame id.
        self.observations = self.observations.wrapping_add(1);
        self.now.effective.lod_bias = self
            .now
            .bias
            .observe_frame(Some((self.observations, total_ms)));
        if live {
            self.adjust_cadence();
            let range = self.adjust_shadows(t);
            if self.requested.dynamic_resolution
                && let Some(changed_range) = range
            {
                let step = self.now.gpu.push(total_ms, 13.0, 15.5);
                // Give a range change one full window before also changing resolution.
                if !changed_range {
                    let scale = &mut self.now.effective.settings.render_scale;
                    *scale = match step {
                        Step::Reduce => det::max(*scale - 0.05, 0.7),
                        Step::Restore => det::min(*scale + 0.05, 1.0),
                        Step::Hold => *scale,
                    };
                }
            }
        }
        self.current()
    }

    // Both P95 windows consume the same completed rows. A missing required
    // timestamp (None) must not let resolution respond ahead of shadow range.
    fn adjust_shadows(&mut self, t: &FrameTimings) -> Option<bool> {
        let ceiling = self.requested.shadow_range_m;
        if self.requested.cascades == 0 || ceiling <= 192.0 {
            return Some(false);
        }
        // LICHT §3.2 charges shadow_cull to visibility. A missing required
        // timestamp cannot lower the P95 of the shadow row.
        let maps = t.pass("shadow_maps")?;
        let contact_ms = if self.requested.contact_steps > 0 {
            t.pass("contact")?.gpu_ms
        } else {
            0.0
        };
        let range = &mut self.now.effective.settings.shadow_range_m;
        let old = *range;
        *range = match self.now.shadows.push(maps.gpu_ms + contact_ms, 1.6, 2.0) {
            Step::Reduce => det::max(old * 0.9, 192.0),
            Step::Restore => det::min(old * 1.1, ceiling),
            Step::Hold => return Some(false),
        };
        Some(*range != old)
    }

    // ARCHITEKTUR §7 lowers cascade rates with bias. Live policy (A): round
    // the configured far period times bias; restore only 0.05 bias units below
    // the boundary. For High this is 2 -> 3 at 1.25, back to 2 below 1.20.
    fn adjust_cadence(&mut self) {
        if self.requested.cascades < 3 {
            return;
        }
        let base = f64::from(self.requested.far_cascade_period);
        let bias = self.now.effective.lod_bias;
        let desired = (base * bias).round() as u32;
        let period = &mut self.now.effective.settings.far_cascade_period;
        if desired > *period || bias == 1.0 || (base * (bias + 0.05)).round() < f64::from(*period) {
            *period = desired;
        }
    }
}
