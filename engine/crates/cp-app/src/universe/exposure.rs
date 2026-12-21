//! Eye adaptation for the E5 viewer. E4's adaptive exposure is the base.

use super::light::LightFrame;
use cp_core::det;
use cp_render::{
    post::exposure::{ExposureInput, ExposureReading},
    settings::ExposureSettings,
};

// The sky meter estimates diffuse light falling on the ground. Above
// absorbing dust this can be night-dark even in direct sun. Fade the
// extra stops of both stellar layers together as the sun lights the
// column above the eye. Leave the sun, planets and exposure alone.
fn daylight_share(sun_height: f32, visible: f32, green_depth: f32) -> f32 {
    let ramp = |value: f32| {
        let t = det::clamp(value, 0., 1.);
        t * t * (3. - 2. * t)
    };
    ramp(sun_height / 0.1) * ramp(green_depth / 0.02) * visible
}

/// Holds the latest valid, unweighted histogram target. The visibility gate
/// always uses the eye's current visibility, even on a missed readback.
pub(super) struct Meter {
    settings: ExposureSettings,
    epoch: u64,
    gain: f32,
    gpu_visibility: f32,
    active: bool,
}

// Dark leaves can fill the centre-weighted histogram while bright gaps fall
// into the discarded top tenth. Blend in stops to a one-stop ceiling over
// the first few degrees of daylight and across the outer edge of the crown.
fn canopy_limit(
    mut input: ExposureInput,
    sun_height: f32,
    canopy: impl FnOnce() -> f32,
) -> ExposureInput {
    if input.base_to_live < 0.5 && sun_height > 0. {
        let t = det::clamp(sun_height / 0.06, 0., 1.);
        let weight = t * t * (3. - 2. * t) * canopy();
        if weight > 0. {
            input.base_to_live = 0.5 * det::powf(2. * input.base_to_live, 1. - weight);
        }
    }
    input
}

impl Meter {
    pub(super) fn new(settings: ExposureSettings) -> Self {
        Self {
            settings,
            epoch: 0,
            gain: 1.,
            gpu_visibility: 1.,
            active: false,
        }
    }

    /// Keep a settled meter when only raster quality or the window changes.
    pub(super) fn configure(&mut self, settings: ExposureSettings) {
        if self.settings != settings {
            self.settings = settings;
            self.reset();
        }
    }

    fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.gain = 1.;
        self.gpu_visibility = 1.;
        self.active = false;
    }

    fn update(
        &mut self,
        visibility: Option<[f32; 8]>,
        reading: Option<ExposureReading>,
        live: bool,
        cut: bool,
    ) -> Option<ExposureInput> {
        let v = visibility
            .filter(|cells| cells.iter().all(|v| (0. ..=1.).contains(v)))
            // Accumulate in f64 so eight open-boundary cells stay exactly
            // at the requested f32 threshold instead of one ULP below it.
            .map_or(1., |cells| {
                (cells.into_iter().map(f64::from).sum::<f64>() * 0.125) as f32
            });
        let enabled = live && v < self.settings.open_above;
        if cut || (self.active && !enabled) {
            self.reset();
        }
        if !enabled {
            return None;
        }
        self.active = true;
        let s = self.settings;
        if let Some(sample) = reading
            && sample.epoch == self.epoch
            && sample.middle_mean.is_finite()
            && sample.middle_mean >= 0.
        {
            self.gain = if sample.middle_mean == 0. {
                s.max_gain
            } else {
                det::clamp(s.middle_grey / sample.middle_mean, 1., s.max_gain)
            };
        }
        let x = det::clamp(
            (v - s.enclosed_below) / (s.open_above - s.enclosed_below),
            0.,
            1.,
        );
        let weight = 1. - x * x * (3. - 2. * x);
        let gain = det::powf(self.gain, weight);
        Some(ExposureInput {
            base_to_live: 1. / gain,
            epoch: self.epoch,
            open_above: s.open_above,
        })
    }

    // The GPU reports its own eye visibility alongside the histogram. Keep
    // requesting the inexpensive visibility test while the camera is outside.
    fn update_gpu(
        &mut self,
        reading: Option<ExposureReading>,
        live: bool,
        cut: bool,
    ) -> Option<ExposureInput> {
        if cut || !live {
            self.reset();
        }
        if !live {
            return None;
        }
        if let Some(sample) = reading
            && sample.epoch == self.epoch
            && (0. ..=1.).contains(&sample.visibility)
        {
            self.gpu_visibility = sample.visibility;
        }
        let current = self.update(Some([self.gpu_visibility; 8]), reading, true, false);
        Some(current.unwrap_or(ExposureInput {
            epoch: self.epoch,
            base_to_live: 1.,
            open_above: self.settings.open_above,
        }))
    }

    /// Apply only to the current frame. The caller has already saved the
    /// unchanged E4 exposure as its adaptation history. Fixed probes pass
    /// live=false, keeping even the floating-point representations intact.
    pub(super) fn apply(
        &mut self,
        light: &mut LightFrame,
        visibility: Option<[f32; 8]>,
        reading: Option<ExposureReading>,
        live: bool,
        cut: bool,
        canopy: impl FnOnce() -> f32,
    ) -> Option<ExposureInput> {
        let input = if visibility.is_some() {
            self.update(visibility, reading, live, cut)?
        } else {
            self.update_gpu(reading, live, cut)?
        };
        // Feed the same limited ratio to the next histogram and the draw.
        let sun_height = light.lighting.sun_direction.dot(light.lighting.up);
        if light.sky.aperture_gain > 1. && sun_height > 0. {
            let air = light.sky.air;
            let day = daylight_share(
                sun_height,
                light.sky.sun_visible,
                air.extinction_day[1] * air.up_column[3],
            );
            if day > 0. {
                light.sky.aperture_gain = det::powf(light.sky.aperture_gain, 1. - day);
                light.diffuse_gain = det::powf(light.diffuse_gain, 1. - day);
            }
        }
        let input = canopy_limit(input, sun_height, canopy);
        let gain = 1. / input.base_to_live;
        if gain != 1. {
            light.sky.exposure *= gain;
            light.data.exposure_fill[0] = light.sky.exposure;
            let l = &mut light.lighting;
            for v in [
                &mut l.sun_color,
                &mut l.ground,
                &mut l.sky_light,
                &mut l.sky_zenith,
                &mut l.sky_horizon,
                &mut l.sky_sunset,
            ] {
                *v *= gain;
            }
            // These are already pre-exposed in light_frame. The physical
            // irradiances of LightRecord and SkyFrame::sun_flux_rgb are not.
            for face in light.data.far_faces.iter_mut().flatten() {
                for channel in &mut face[..3] {
                    *channel *= gain;
                }
            }
            for point in &mut light.sky.points {
                for channel in &mut point.flux_rgb {
                    *channel *= gain;
                }
            }
        }
        Some(input)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stellar_adaptation_survives_vacuum_night_and_totality() {
        assert_eq!(daylight_share(1., 1., 0.), 0.);
        assert_eq!(daylight_share(-0.2, 1., 0.03), 0.);
        assert_eq!(daylight_share(0.42, 0., 0.03), 0.);
        assert_eq!(daylight_share(0.42, 1., 0.03), 1.);
        assert_eq!(daylight_share(0.42, 1., 0.01), 0.5);
        assert_eq!(daylight_share(0.05, 0.5, 0.03), 0.25);
    }

    #[test]
    fn daylight_under_leaves_gets_at_most_one_stop_without_changing_cave_or_night() {
        let mut m = meter();
        let dark = ExposureReading {
            epoch: m.epoch,
            visibility: 0.1,
            middle_mean: 0.01125,
        };
        let input = m.update_gpu(Some(dark), true, false).unwrap();
        assert!((input.base_to_live - 1. / 16.).abs() < 1e-6);
        assert_eq!(canopy_limit(input, 0.7, || 1.).base_to_live, 0.5);
        assert_eq!(canopy_limit(input, 0.7, || 0.), input);
        assert_eq!(canopy_limit(input, -0.1, || 1.), input);
        let edge = canopy_limit(input, 0.7, || 0.5);
        assert!((input.base_to_live..0.5).contains(&edge.base_to_live));
        // A missed readback still uses today's location and sun. The
        // unbounded histogram target stays available on entering a cave.
        let held = m.update_gpu(None, true, false).unwrap();
        assert_eq!(canopy_limit(held, 0.7, || 1.).base_to_live, 0.5);
        assert_eq!(held, input);
        let open = m.update_gpu(None, true, true).unwrap();
        assert_eq!(canopy_limit(open, 0.7, || unreachable!()), open);
    }

    #[test]
    fn delayed_eye_visibility_drives_the_live_meter_only_and_retains_history() {
        let mut m = meter();
        let initial = m.update_gpu(None, true, false).unwrap();
        assert_eq!(initial.base_to_live, 1.);
        let cave = ExposureReading {
            epoch: initial.epoch,
            visibility: 0.1,
            middle_mean: 0.01,
        };
        let inside = m.update_gpu(Some(cave), true, false).unwrap();
        assert!((1. / inside.base_to_live - 18.).abs() < 1e-4);
        m.configure(m.settings);
        assert_eq!(m.update_gpu(None, true, false), Some(inside));
        let outside = ExposureReading {
            visibility: 1.,
            ..cave
        };
        assert_eq!(
            m.update_gpu(Some(outside), true, false)
                .unwrap()
                .base_to_live,
            1.
        );
        assert_eq!(
            m.update_gpu(Some(cave), true, false).unwrap().base_to_live,
            1.
        );
        assert!(m.update_gpu(Some(cave), false, false).is_none());
    }
    fn meter() -> Meter {
        Meter::new(ExposureSettings {
            middle_grey: 0.18,
            max_gain: 1024.,
            enclosed_below: 0.2,
            open_above: 0.3,
            emission: 4.,
        })
    }

    #[test]
    fn readings_do_not_feed_the_enclosure_gain_back_into_the_next_histogram() {
        let mut m = meter();
        let dark = Some([0.; 8]);
        let first = m.update(dark, None, true, false).unwrap();
        assert_eq!(first.base_to_live, 1.);
        let measure = ExposureReading {
            epoch: first.epoch,
            visibility: 0.,
            middle_mean: 0.01125,
        };
        let next = m.update(dark, Some(measure), true, false).unwrap();
        assert!((next.base_to_live - 1. / 16.).abs() < 1e-6);
        for _ in 0..5 {
            assert_eq!(m.update(dark, None, true, false).unwrap(), next);
        }
        let half = m
            .update(Some([0.25; 8]), Some(measure), true, false)
            .unwrap();
        assert!((half.base_to_live - 0.25).abs() < 1e-5);
        let black = ExposureReading {
            epoch: half.epoch,
            visibility: 0.,
            middle_mean: 0.,
        };
        assert_eq!(
            m.update(dark, Some(black), true, false)
                .unwrap()
                .base_to_live,
            1. / 1024.
        );
    }

    #[test]
    fn open_sky_missing_clipmaps_and_fixed_probes_never_change_physical_exposure() {
        let mut m = meter();
        for visibility in [None, Some([1.; 8]), Some([0.3; 8]), Some([f32::NAN; 8])] {
            assert!(m.update(visibility, None, true, false).is_none());
        }
        assert!(m.update(Some([0.; 8]), None, false, false).is_none());
        let mixed = Some([0., 0., 0., 0., 0., 0., 1., 1.]);
        let enabled = m.update(mixed, None, true, false).unwrap();
        let black = ExposureReading {
            epoch: enabled.epoch,
            visibility: 0.25,
            middle_mean: 0.,
        };
        let result = m.update(mixed, Some(black), true, false).unwrap();
        assert!((1. / result.base_to_live - 32.).abs() < 0.001);
        let after_cut = m.update(mixed, Some(black), true, true).unwrap();
        assert_eq!(after_cut.base_to_live, 1.);
        assert_ne!(after_cut.epoch, enabled.epoch);
        assert!(m.update(None, Some(black), true, false).is_none());
        assert_eq!(
            m.update(mixed, Some(black), true, false)
                .unwrap()
                .base_to_live,
            1.
        );
    }
}
