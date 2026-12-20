//! Device-free checks for LICHT §7.2. G4 separately measures the real GPU resolve.

use super::{JITTER_PHASES, jitter_ndc, jitter_pixels};
use crate::shader::{ShaderLibrary, ShaderTarget, ValidatedShader};
use cp_core::{det, math::Vec2};
use wgpu::naga::{Binding, BuiltIn, Expression, Literal, ShaderStage, TypeInner};

fn shader() -> ValidatedShader {
    ShaderLibrary::builtin()
        .validate("voxel/taa_e5.wgsl", &ShaderTarget::baseline())
        .unwrap_or_else(|error| panic!("{error}"))
}

#[test]
fn both_resolves_read_all_nine_inputs_and_only_scaled_writes_depth_and_material() {
    let shader = shader();
    let module = &shader.module;
    for (name, scaled) in [("fs_taa_e5", false), ("fs_taa_scaled", true)] {
        let (index, entry) = module
            .entry_points
            .iter()
            .enumerate()
            .find(|(_, e)| e.name == name && e.stage == ShaderStage::Fragment)
            .expect("E5 resolve fragment entry point");
        let info = shader.info.get_entry_point(index);
        let mut bindings = module
            .global_variables
            .iter()
            .filter(|(handle, _)| !info[*handle].is_empty())
            .filter_map(|(_, var)| var.binding.as_ref())
            .map(|r| (r.group, r.binding))
            .collect::<Vec<_>>();
        bindings.sort_unstable();
        assert_eq!(
            bindings,
            (0..9).map(|i| (0, i)).collect::<Vec<_>>(),
            "{name}"
        );
        let result = entry.function.result.as_ref().unwrap();
        if scaled {
            let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
                panic!("scaled output must include depth and material");
            };
            assert_eq!(members.len(), 3);
            assert!(matches!(
                members[0].binding,
                Some(Binding::Location { location: 0, .. })
            ));
            assert!(matches!(
                members[1].binding,
                Some(Binding::Location { location: 1, .. })
            ));
            assert!(matches!(
                members[2].binding,
                Some(Binding::BuiltIn(BuiltIn::FragDepth))
            ));
        } else {
            assert!(matches!(
                result.binding,
                Some(Binding::Location { location: 0, .. })
            ));
        }
    }
}

#[test]
fn ramp_weight_limits_lag_when_the_last_dither_step_collapses_the_clip_box() {
    let shader = shader();
    let module = &shader.module;
    let (_, weight) = module
        .constants
        .iter()
        .find(|(_, c)| c.name.as_deref() == Some("RAMP_WEIGHT"))
        .expect("E5 ramp weight");
    let Expression::Literal(Literal::F32(weight)) = module.global_expressions[weight.init] else {
        panic!("RAMP_WEIGHT must be a scalar f32");
    };
    assert_eq!(weight, 1.0 / 3.0);
    // Ideal linear signal, 16 levels in both directions. The sixteen-frame
    // dither cycle and the real signal are exercised by the separate G4 gate.
    for start in [0.0f32, 1.0] {
        let end = 1.0 - start;
        let mut history = start;
        for step in 1..=15 {
            let sample = start + (end - start) * step as f32 / 15.0;
            history += weight * (sample - history);
        }
        assert!((end - history).abs() <= 2.0 / 15.0);
    }
}

#[test]
fn render_jitter_and_object_velocity_reproject_to_unjittered_output_pixels() {
    let out = Vec2::new(1921.0, 1081.0);
    let pixel = Vec2::new(403.5, 972.5);
    let velocity = Vec2::new(-16.5, 29.0);
    assert_eq!(JITTER_PHASES, 16);
    for scale in [0.5, 0.7, 1.0, 1.33, 2.0] {
        let render = (out * scale).round();
        let size = (render.x as u32, render.y as u32);
        for frame in 0..JITTER_PHASES {
            let jitter = Vec2::from(jitter_ndc(frame, size)) * render * Vec2::new(0.5, -0.5);
            assert!(jitter.abs_diff_eq(jitter_pixels(frame).into(), 1e-6));
            let uv = pixel / out;
            let source = uv * render + jitter;
            // G-buffer motion is previous (unjittered) minus current (jittered)
            // plus this frame's jitter. Zero is a valid object velocity.
            for delta in [Vec2::ZERO, velocity] {
                let prev = (pixel + delta) / out * render;
                let stored = prev - source + jitter;
                let prev_uv = uv + stored / render;
                assert!((prev_uv * out).abs_diff_eq(pixel + delta, 0.001));
                assert!(((prev_uv - uv) * out).abs_diff_eq(delta, 0.001));
            }
        }
    }
}

#[test]
fn three_taps_per_axis_cover_every_source_pixel_touched_by_the_output_box() {
    // Independent interval intersection against the centre-distance test
    // in foreground(). A shared endpoint alone contributes no depth sample.
    for scale in [0.5_f32, 0.7, 1.0, 1.33, 2.0] {
        let radius = 0.5 * (1.0 + scale);
        for i in -32..32 {
            let source = i as f32 / 16.0;
            let center = source.floor() as i32;
            let mut covered = 0;
            for dx in -2..=2 {
                let edge = (center + dx) as f32;
                let length = det::min(edge + 1.0, source + 0.5 * scale)
                    - det::max(edge, source - 0.5 * scale);
                let distance = (edge + 0.5 - source).abs();
                if length > 0.0 {
                    covered += 1;
                    assert!((-1..=1).contains(&dx));
                    assert!(det::max(radius, 1.0) - distance > 0.0);
                }
                assert_eq!(length > 0.0, distance < radius);
            }
            assert!((1..=3).contains(&covered));
        }
    }
}

#[test]
fn foreground_keeps_its_material_and_excludes_all_other_light_slots_from_clipping() {
    // LICHT §7.2 CPU oracle for R8. The brightest value is *behind* the
    // nearest texel. None of its transmission classes may widen the box.
    let encode = |slot: u8, class: u8| (class << 4) | (class ^ slot);
    let decode = |byte: u8| (byte >> 4) ^ (byte & 15);
    for slot in 0..16 {
        for class in 0..16 {
            let material = encode(slot, class);
            let taps = [
                (0.25_f32, encode(slot ^ 1, class), 12.0_f32),
                (0.0, encode(slot, class ^ 15), 0.2),
                (0.9, material, 0.4),
            ];
            let (_, selected, _) = *taps.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            assert_eq!(selected, material);
            assert_eq!(decode(selected), slot);
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for (_, byte, y) in taps {
                if decode(byte) == decode(selected) {
                    lo = det::min(lo, y);
                    hi = det::max(hi, y);
                }
            }
            assert_eq!((lo, hi), (0.2, 0.4));
        }
    }
}
