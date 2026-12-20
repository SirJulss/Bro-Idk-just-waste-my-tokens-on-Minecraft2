//! Universe post-processing on the resolved scene. The sky is composited afterwards.

mod bloom;
pub mod exposure;
mod soft;

pub use bloom::BloomPass;
pub use soft::{SoftInputs, SoftPass};

use crate::voxel::light_frame::LightFrame;
use cp_core::det;

/// Independent controls for LICHT §7 and the isolated G1 fixtures (§11.1).
#[derive(Clone, Copy, Debug)]
pub struct SoftSettings {
    /// Source frame pre-exposure P, finite and positive.
    pub pre_exposure: f32,
    /// Blur a 3 × 3 neighbourhood within the current ramp band.
    pub band: bool,
    /// Use the aerial transmission on slot-zero terrain. Off for maps and telescopes.
    pub haze: bool,
    /// Sharpen resolved geometry before adding the sky.
    pub sharpen: bool,
    /// Apply the night tint only for a live LightFrame.
    pub scotopic: bool,
    /// Local dark adaptation of airless terrain in a live eye view, 0 to 1.
    /// Zero by default. This never contributes to the exposure meter.
    pub local_rod_weight: f32,
}

impl SoftSettings {
    /// Enable normal scene processing with this frame's linear exposure multiplier.
    pub fn new(pre_exposure: f32) -> Self {
        Self {
            pre_exposure,
            band: true,
            haze: true,
            sharpen: true,
            scotopic: true,
            local_rod_weight: 0.,
        }
    }

    // Constant over the whole image. The light frame gates this blend in physical probes.
    fn night_weight(self) -> f32 {
        if !self.scotopic || self.pre_exposure <= 1e3 {
            return 0.;
        }
        let t = det::clamp((det::log10(self.pre_exposure) - 3.) / 2., 0., 1.);
        0.6 * t * t * (3. - 2. * t)
    }

    // Keep the 16-byte uniform. The reference and the shader both use this
    // quantised weight, independent of the existing two filter bits.
    fn effects(self, bloom: bool) -> u32 {
        let weight = if self.scotopic && self.local_rod_weight.is_finite() {
            det::clamp(self.local_rod_weight, 0., 1.)
        } else {
            0.
        };
        let local = (weight * 65535. + 0.5) as u32;
        u32::from(self.sharpen) | (u32::from(bloom) << 1) | (local << 16)
    }
}

/// One output pixel and its corresponding nearest geometry sample for the CPU reference.
#[derive(Clone, Copy, Debug)]
pub struct SoftPixel {
    /// Pre-exposed linear scene RGB and unresolved sky transmission.
    pub scene: [f32; 4],
    /// Reversed-Z depth, 0 for no geometry.
    pub depth: f32,
    /// Fade code from the albedo alpha byte.
    pub fade: u8,
    /// Packed material B byte including the light slot.
    pub material_b: u8,
    /// RGB aerial transmittance in [0,1], white for clear air.
    pub aerial: [f32; 3],
}

impl SoftPixel {
    fn slot(self) -> u8 {
        (self.material_b & 15) ^ (self.material_b >> 4)
    }

    fn ramp(self) -> bool {
        (1..=34).contains(&self.fade)
    }

    fn neighbour_weight(self, other: Self) -> f32 {
        // A child at 1 + level and its complementary parent at 18 + level are
        // in one band. The G-buffer has no family id, so also guard slot and depth.
        let same_band = self.fade == other.fade
            || (self.ramp() && other.ramp() && self.fade.abs_diff(other.fade) == 17);
        if !same_band || other.depth <= 0. || self.slot() != other.slot() {
            return 0.;
        }
        let relative = (other.depth - self.depth).abs() / det::max(self.depth, other.depth);
        det::max(1. - 20. * relative, 0.)
    }
}

fn luminance(rgb: [f32; 3]) -> f32 {
    rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722
}

const ROD_JOIN: f32 = 0.18 / 4.;

fn smooth_unit(x: f32) -> f32 {
    let t = det::clamp(x, 0., 1.);
    t * t * (3. - 2. * t)
}

// A saturating rod response for live, local surfaces. Work in the
// pre-exposed image after metering and avoid introducing a black floor.
// The response is halved nine stops below middle grey and joins the
// cone response smoothly two stops below grey. With the amplitude set
// to half that join, the derivative of the sum stays above 1 - 0.75.
fn rod_response(y: f32, surround: f32, weight: f32) -> f32 {
    let signal = det::max(y, 0.);
    let response = signal / (signal + 0.18 / 512.);
    let adaptation = det::max(signal, surround);
    0.5 * ROD_JOIN * weight * response * (1. - smooth_unit(adaptation / ROD_JOIN))
}

/// Reference for a row-major 3 × 3 patch without bloom, returning the centre pixel.
/// Duplicate the nearest valid pixel at borders. For a missing atmospheric
/// transmission input set `settings.haze` to false as the GPU encoder does.
pub fn soft_reference(
    light: &LightFrame,
    settings: SoftSettings,
    patch: &[SoftPixel; 9],
) -> [f32; 4] {
    soft_with_bloom(light, settings, patch, None)
}

// The optional input is the already reconstructed bloom colour at the centre.
fn soft_with_bloom(
    light: &LightFrame,
    settings: SoftSettings,
    patch: &[SoftPixel; 9],
    bloom: Option<[f32; 3]>,
) -> [f32; 4] {
    let c = patch[4];
    if light.features[0] == 0 || light.frame[2] != 0 {
        return c.scene;
    }
    let [r, g, b, alpha] = c.scene;
    let mut rgb = [r, g, b];
    let mut local = 0.;
    if c.depth > 0. && c.fade != 0 {
        let local_weight = if light.frame[3] != 0 && c.slot() == 0 {
            (settings.effects(bloom.is_some()) >> 16) as f32 / 65535.
        } else {
            0.
        };
        let band = settings.band && c.ramp();
        let radius = if settings.haze && light.features[3] != 0 && c.slot() == 0 {
            let opacity = det::clamp(1. - luminance(c.aerial), 0., 1.);
            1.5 * opacity * opacity.sqrt()
        } else {
            0.
        };
        let sharpen = !band && radius == 0. && settings.sharpen;
        if band || radius > 0. || sharpen || local_weight > 0. {
            let mut sum = rgb;
            let mut total = 1.;
            let centre = luminance(rgb);
            let mut surround = det::clamp(centre, 0., ROD_JOIN);
            let (mut lo, mut hi) = (rgb, rgb);
            for (i, &tap) in patch.iter().enumerate() {
                if i == 4 {
                    continue;
                }
                let diagonal = i % 2 == 0;
                let mut weight = c.neighbour_weight(tap);
                if !band && radius > 0. {
                    let distance = if diagonal {
                        std::f32::consts::SQRT_2
                    } else {
                        1.
                    };
                    weight *= det::clamp(1. + radius - distance, 0., 1.);
                } else if band {
                    weight *= if diagonal { 0.25 } else { 0.5 };
                } else if diagonal {
                    continue;
                }
                if weight <= 0. {
                    continue;
                }
                let y = luminance([tap.scene[0], tap.scene[1], tap.scene[2]]);
                surround += weight * det::clamp(y, 0., ROD_JOIN);
                for k in 0..3 {
                    sum[k] += weight * tap.scene[k];
                    lo[k] = det::min(lo[k], tap.scene[k]);
                    hi[k] = det::max(hi[k], tap.scene[k]);
                }
                total += weight;
            }
            if sharpen || band || radius > 0. {
                for k in 0..3 {
                    let mean = sum[k] / total;
                    rgb[k] = if sharpen {
                        let amount = det::clamp(1.2 - light.ranges[2], 0.2, 0.5);
                        det::clamp(rgb[k] + amount * (rgb[k] - mean), lo[k], hi[k])
                    } else {
                        mean
                    };
                }
            }
            // Neither the filter nor bloom may supply signal to a black
            // receiver. A bright neighbour can only reduce the sensitivity.
            let filtered = luminance(rgb);
            let signal = det::min(centre, filtered);
            let adaptation = det::max(det::max(centre, filtered), surround / total);
            local = rod_response(signal, adaptation, local_weight);
        }
    }
    if let Some(glow) = bloom.filter(|_| light.features[2] != 0) {
        for (v, g) in rgb.iter_mut().zip(glow) {
            *v = 0.96 * *v + 0.04 * g;
        }
    }
    if light.frame[3] != 0 {
        let y = luminance(rgb);
        let weight = settings.night_weight();
        let rods = if c.depth > 0. && c.fade != 0 && c.slot() == 0 {
            det::max(local, rod_response(y, 0., smooth_unit(weight / 0.12)))
        } else {
            0.
        };
        for (v, tint) in rgb.iter_mut().zip([0.92, 0.97, 1.10]) {
            *v += weight * (tint * y - *v) + tint * rods;
        }
    }
    let [r, g, b] = rgb.map(|v| det::clamp(v, 0., 60_000.));
    [r, g, b, alpha]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{RenderSettings, Tier};
    use crate::shader::{ShaderLibrary, ShaderTarget};

    fn frame() -> LightFrame {
        LightFrame::new(
            RenderSettings {
                tier: Some(Tier::High),
                haze_blur: true,
                ..Default::default()
            },
            (3, 3),
            0,
            None,
        )
        .unwrap()
    }

    fn isolated() -> SoftSettings {
        SoftSettings {
            pre_exposure: 1.,
            band: false,
            haze: false,
            sharpen: false,
            scotopic: false,
            local_rod_weight: 0.,
        }
    }

    fn patch() -> [SoftPixel; 9] {
        let mut pixels = [SoftPixel {
            scene: [1., 0., 0., 1.],
            depth: 0.1,
            fade: 255,
            material_b: 0x55,
            aerial: [0.; 3],
        }; 9];
        pixels[4].scene = [0., 0., 0., 0.25];
        pixels
    }

    #[test]
    fn soft_band_blends_a_complementary_ramp_and_respects_protected_edges() {
        let settings = SoftSettings {
            band: true,
            ..isolated()
        };
        let mut p = patch();
        let original = p[4].scene;
        assert_eq!(soft_reference(&frame(), settings, &p), original);
        p[4].fade = 9;
        for tap in [0, 1, 2, 3, 5, 6, 7, 8] {
            p[tap].fade = 26;
        }
        let result = soft_reference(&frame(), settings, &p);
        assert_eq!(result, [0.75, 0., 0., 0.25]);
        for (depth, slot, fade) in [
            (0.01, 0x55, 9),
            (0., 0x55, 9),
            (0.1, 0x56, 9),
            (0.1, 0x55, 25),
            (0.1, 0x55, 255),
        ] {
            let mut protected = p;
            protected[4].depth = depth;
            protected[4].material_b = slot;
            protected[4].fade = fade;
            assert_eq!(soft_reference(&frame(), settings, &protected), original);
        }
    }

    #[test]
    fn soft_haze_changes_only_eligible_slot_zero_terrain() {
        let settings = SoftSettings {
            haze: true,
            ..isolated()
        };
        let mut p = patch();
        let original = p[4].scene;
        let blurred = soft_reference(&frame(), settings, &p);
        assert!(blurred[0] > 0. && blurred[0] < 1.);
        assert_eq!(blurred[3], 0.25);
        assert_eq!(soft_reference(&frame(), isolated(), &p), original);
        let mut no_haze = frame();
        no_haze.features[3] = 0;
        assert_eq!(soft_reference(&no_haze, settings, &p), original);
        p[4].aerial = [1.; 3];
        assert_eq!(soft_reference(&frame(), settings, &p), original);
        p[4].aerial = [0.; 3];
        for (depth, material, fade) in [(0., 0x55, 0), (0.1, 0x54, 255), (0.1, 0x55, 0)] {
            p[4].depth = depth;
            p[4].material_b = material;
            p[4].fade = fade;
            assert_eq!(soft_reference(&frame(), settings, &p), original);
        }
    }

    #[test]
    fn soft_isolated_masks_leave_every_ineligible_pixel_unchanged() {
        let mut image = [patch()[0]; 7 * 5];
        for (i, p) in image.iter_mut().enumerate() {
            let (x, y) = (i % 7, i / 7);
            p.scene = [((x + y) % 2) as f32, 0.25, 0., 0.125];
            match x {
                0 => {
                    p.depth = 0.;
                    p.fade = 0;
                }
                1 => p.material_b = 0x54,
                2 => p.fade = 9,
                3 => p.fade = 26,
                4 => p.fade = 10,
                _ => {}
            }
        }
        for band in [false, true] {
            let settings = SoftSettings {
                band,
                haze: !band,
                ..isolated()
            };
            let mut changed = 0;
            for (i, p) in image.iter().enumerate() {
                let patch = std::array::from_fn(|j| {
                    let x = (i % 7 + j % 3).clamp(1, 7) - 1;
                    let y = (i / 7 + j / 3).clamp(1, 5) - 1;
                    image[y * 7 + x]
                });
                let value = soft_reference(&frame(), settings, &patch);
                assert_eq!(value[3], p.scene[3]);
                if value != p.scene {
                    let eligible = if band {
                        (2..=4).contains(&(i % 7))
                    } else {
                        i % 7 >= 2
                    };
                    assert!(eligible, "pixel {i}, band={band}");
                    changed += 1;
                }
            }
            assert!(changed > 0);
        }
    }

    #[test]
    fn soft_rod_response_preserves_black_order_and_photometry() {
        let live = frame().with_live(true);
        let mut settings = SoftSettings {
            scotopic: true,
            pre_exposure: 3000.,
            ..isolated()
        };
        let mut p = patch();
        let mut previous = -1.;
        for i in 0..=1024 {
            let y = i as f32 * (0.09 / 1024.);
            p[4].scene = [y, y, y, 0.25];
            assert_eq!(soft_reference(&frame(), settings, &p), p[4].scene);
            let [r, g, b, a] = soft_reference(&live, settings, &p);
            let displayed = luminance([r, g, b]);
            assert_eq!(a, 0.25);
            assert!(displayed > previous && displayed.is_finite());
            previous = displayed;
            if i == 0 {
                assert_eq!(displayed, 0.);
            } else if (0.001..0.004).contains(&y) {
                assert!(displayed > y && b > r);
            }
            p[4].depth = 0.;
            let sky = soft_reference(&live, settings, &p);
            if y >= 0.045 {
                assert_eq!([r, g, b, a], sky);
            }
            p[4].depth = 0.1;
            p[4].material_b = 0x54;
            assert_eq!(soft_reference(&live, settings, &p), sky);
            p[4].material_b = 0x55;
        }
        p[4].scene = [0.002, 0.001, 0.003, 0.25];
        settings.scotopic = false;
        assert_eq!(soft_reference(&live, settings, &p), p[4].scene);
        settings.scotopic = true;
        settings.pre_exposure = 1e3;
        assert_eq!(soft_reference(&live, settings, &p), p[4].scene);
    }

    #[test]
    fn soft_scotopic_tint_is_live_only_and_never_tints_alpha() {
        let mut p = patch();
        p[4].scene = [1., 1., 1., 0.25];
        let mut settings = SoftSettings {
            scotopic: true,
            pre_exposure: 1e5,
            ..isolated()
        };
        assert_eq!(soft_reference(&frame(), settings, &p), p[4].scene);
        let live = frame().with_live(true);
        let result = soft_reference(&live, settings, &p);
        for (actual, expected) in result.into_iter().zip([0.952, 0.982, 1.06, 0.25]) {
            assert!((actual - expected).abs() < 1e-5);
        }
        settings.pre_exposure = 1e3;
        assert_eq!(soft_reference(&live, settings, &p), p[4].scene);
    }

    fn local_settings() -> SoftSettings {
        SoftSettings {
            scotopic: true,
            local_rod_weight: 1.,
            ..isolated()
        }
    }

    fn dark_surface(y: f32) -> [SoftPixel; 9] {
        let mut p = patch()[4];
        p.scene = [y, y, y, 0.25];
        [p; 9]
    }

    #[test]
    fn soft_local_rod_weight_is_explicit_and_shares_no_filter_bits() {
        assert_eq!(SoftSettings::new(1.).effects(true), 3);
        let mut settings = local_settings();
        assert_eq!(settings.effects(false), 0xffff_0000);
        settings.local_rod_weight = 0.5;
        assert_eq!(settings.effects(true), 0x8000_0002);
        settings.local_rod_weight = 2.;
        assert_eq!(settings.effects(true), 0xffff_0002);
        for weight in [-1., 0., f32::NAN, f32::INFINITY] {
            settings.local_rod_weight = weight;
            assert_eq!(settings.effects(false), 0);
        }
        settings.local_rod_weight = 1.;
        settings.scotopic = false;
        assert_eq!(settings.effects(true), 2);
    }

    #[test]
    fn soft_local_rods_preserve_black_and_order_without_changing_the_meter() {
        let live = frame().with_live(true);
        let settings = local_settings();
        let mut previous = -1.;
        for i in 0..=1024 {
            let y = i as f32 * (0.09 / 1024.);
            let patch = dark_surface(y);
            let result = soft_reference(&live, settings, &patch);
            let [r, g, b, alpha] = result;
            let displayed = luminance([r, g, b]);
            assert!(displayed.is_finite() && displayed > previous);
            assert_eq!(alpha, 0.25);
            if i == 0 || y >= 0.045 {
                assert_eq!(result, patch[4].scene);
            } else if (0.001..0.004).contains(&y) {
                assert!(displayed > 0.016 && b > r);
            }
            previous = displayed;
        }
        // Half saturation at nine stops below grey, even at daylight P.
        let patch = dark_surface(0.18 / 512.);
        let [r, _, _, _] = soft_reference(&live, settings, &patch);
        assert!((r - 0.0107).abs() < 0.00001);
        // Full dark adaptation already includes that signal, exactly once.
        let night = SoftSettings {
            pre_exposure: 1e5,
            ..settings
        };
        let global = SoftSettings {
            local_rod_weight: 0.,
            ..night
        };
        assert_eq!(
            soft_reference(&live, night, &patch),
            soft_reference(&live, global, &patch)
        );
    }

    #[test]
    fn soft_local_rods_require_live_slot_zero_geometry() {
        let patch = dark_surface(0.002);
        let settings = local_settings();
        let live = frame().with_live(true);
        let mut debug = frame().with_live(true);
        debug.frame[2] = 17;
        let mut disabled = frame().with_live(true);
        disabled.features[0] = 0;
        for inactive in [frame(), debug, disabled] {
            assert_eq!(soft_reference(&inactive, settings, &patch), patch[4].scene);
        }
        for (depth, fade, material) in [(0., 255, 0x55), (0.1, 0, 0x55), (0.1, 255, 0x54)] {
            let mut p = patch;
            p[4].depth = depth;
            p[4].fade = fade;
            p[4].material_b = material;
            assert_eq!(soft_reference(&live, settings, &p), p[4].scene);
        }
    }

    #[test]
    fn soft_local_surround_is_bounded_and_stops_at_geometry_edges() {
        let live = frame().with_live(true);
        let settings = local_settings();
        let mut p = dark_surface(0.002);
        let isolated = soft_reference(&live, settings, &p);
        p[1].scene = [0.18; 4];
        let neighbour = soft_reference(&live, settings, &p);
        assert!(neighbour[0] < isolated[0] && neighbour[0] > 0.8 * isolated[0]);
        p[1].scene = [60_000.; 4];
        assert_eq!(soft_reference(&live, settings, &p), neighbour);
        for (depth, fade, material) in [(0.01, 255, 0x55), (0.1, 9, 0x55), (0.1, 255, 0x54)] {
            p[1].depth = depth;
            p[1].fade = fade;
            p[1].material_b = material;
            assert_eq!(soft_reference(&live, settings, &p), isolated);
        }
    }

    #[test]
    fn soft_local_rods_never_amplify_bloom_or_light_filtered_into_black() {
        let mut live = frame().with_live(true);
        live.features[2] = 1;
        let mut p = dark_surface(0.);
        let local = SoftSettings {
            band: true,
            ..local_settings()
        };
        let off = SoftSettings {
            local_rod_weight: 0.,
            ..local
        };
        let bloom = Some([0.01, 0.02, 0.03]);
        let base = soft_with_bloom(&live, off, &p, bloom);
        assert!(base[0] > 0.);
        assert_eq!(soft_with_bloom(&live, local, &p, bloom), base);
        p[4].fade = 9;
        p[1].fade = 26;
        p[1].scene = [0.01; 4];
        let filtered = soft_reference(&live, off, &p);
        assert!(filtered[0] > 0.);
        assert_eq!(soft_reference(&live, local, &p), filtered);
    }

    #[test]
    fn soft_sharpen_stays_within_neighbour_extrema_and_skips_empty_depth() {
        let settings = SoftSettings {
            sharpen: true,
            ..isolated()
        };
        let mut p = patch();
        p[4].scene[0] = 0.5;
        p[1].scene[0] = 0.;
        let native = soft_reference(&frame(), settings, &p);
        assert!(native[0] > 0. && native[0] < 0.5);
        let mut scaled = frame();
        scaled.ranges[2] = 0.7;
        assert!(soft_reference(&scaled, settings, &p)[0] < native[0]);
        p[4].depth = 0.;
        assert_eq!(soft_reference(&frame(), settings, &p), p[4].scene);
    }

    #[test]
    fn soft_shader_has_one_compute_entry_and_no_sky_input() {
        let shader = ShaderLibrary::builtin()
            .validate("post/soft.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        assert_eq!(module.entry_points.len(), 1);
        let entry = &module.entry_points[0];
        assert_eq!(entry.name, "cs_soft");
        assert_eq!(entry.stage, wgpu::naga::ShaderStage::Compute);
        assert_eq!(entry.workgroup_size, [8, 8, 1]);
        let mut names = module
            .global_variables
            .iter()
            .filter_map(|(_, v)| {
                v.binding
                    .as_ref()
                    .map(|b| (b.group, b.binding, v.name.as_deref().unwrap()))
            })
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                (0, 0, "light"),
                (0, 1, "soft"),
                (0, 2, "scene"),
                (0, 3, "albedo"),
                (0, 4, "material"),
                (0, 5, "depth"),
                (0, 6, "aerial"),
                (0, 7, "post"),
                (0, 8, "bloom"),
                (0, 9, "bloom_sampler"),
            ]
        );
    }
}
