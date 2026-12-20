use super::*;
use cp_render::{
    frame_graph::{FrameGraphDesc, PassTiming},
    settings::Tier,
};

fn high() -> RenderSettings {
    RenderSettings {
        tier: Some(Tier::High),
        cascades: 3,
        shadow_size: 2048,
        shadow_range_m: 384.0,
        far_cascade_period: 2,
        contact_steps: 16,
        contact_range_m: 50.0,
        dynamic_resolution: true,
        ..Default::default()
    }
}

// Build real timing records without a device. The declared pass ids come from
// the same graph as the labels. CPU time must never affect GPU pressure.
fn timings(passes: &[(&str, f64)]) -> FrameTimings {
    let mut graph = FrameGraphDesc::new();
    FrameTimings {
        frame: 0,
        cpu_encode_ms: 100.0,
        passes: passes
            .iter()
            .map(|&(name, gpu_ms)| PassTiming {
                pass: graph.compute_pass(name, &[], &[]),
                name: name.into(),
                gpu_ms,
            })
            .collect(),
    }
}

fn advance(g: &mut Governor, sample: &mut FrameTimings, n: u64) -> Effective {
    for _ in 0..n {
        g.observe(Some(sample));
        sample.frame += 1;
    }
    g.current()
}

#[test]
fn shadows_use_the_p95_of_the_row_sum_with_strict_hysteresis() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut sample = timings(&[
        ("shadow_cull", 0.25),
        ("shadow_maps", 1.75),
        ("contact", 0.25),
        ("lighting", 9.0),
    ]);
    // At rank 114 of 120 exactly six samples may exceed the threshold.
    advance(&mut g, &mut sample, 114);
    sample.passes[1].gpu_ms = 1.8;
    let neutral = advance(&mut g, &mut sample, 6);
    assert_eq!(neutral.settings.shadow_range_m, 384.0);
    // Four outliers in one pass, three in the other, on different frames.
    advance(&mut g, &mut sample, 4);
    sample.passes[1].gpu_ms = 1.75;
    sample.passes[2].gpu_ms = 0.3;
    advance(&mut g, &mut sample, 3);
    sample.passes[2].gpu_ms = 0.25;
    assert_eq!(advance(&mut g, &mut sample, 112), neutral);
    let lowered = advance(&mut g, &mut sample, 1);
    assert!((lowered.settings.shadow_range_m - 345.6).abs() < 0.001);
    sample.passes[1].gpu_ms = 1.35;
    assert_eq!(advance(&mut g, &mut sample, 120), lowered);
    sample.passes[1].gpu_ms = 1.3;
    assert_eq!(advance(&mut g, &mut sample, 240), neutral);
}

#[test]
fn expensive_shadows_move_first_then_scale_and_bias_uses_the_e3_rule() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut sample = timings(&[("shadow_maps", 2.0), ("contact", 0.5), ("lighting", 18.0)]);
    let mut reference = BiasGovernor::default();
    for _ in 0..(7 * 120) {
        let expected = reference.observe(Some(&sample));
        let effective = advance(&mut g, &mut sample, 1);
        assert_eq!(effective.lod_bias, expected);
        assert_eq!(effective.settings.render_scale, 1.0);
    }
    assert_eq!(g.current().settings.shadow_range_m, 192.0);
    assert_eq!(g.current().lod_bias, 1.5);
    assert_eq!(g.current().settings.far_cascade_period, 3);
    let next = advance(&mut g, &mut sample, 120);
    assert!((next.settings.render_scale - 0.95).abs() < 1e-6);
    assert_eq!(next.settings.shadow_range_m, 192.0);
}

#[test]
fn live_far_cascade_period_has_a_dead_band_at_the_rounding_boundary() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut s = timings(&[("shadow_maps", 1.5), ("contact", 0.25), ("lighting", 18.0)]);
    let slow = advance(&mut g, &mut s, 13);
    assert!(slow.lod_bias > 1.25);
    assert_eq!(slow.settings.far_cascade_period, 3);
    s.passes[2].gpu_ms = 5.0;
    let between = advance(&mut g, &mut s, 5);
    assert!((1.2..1.25).contains(&between.lod_bias));
    assert_eq!(between.settings.far_cascade_period, 3);
    let fast = advance(&mut g, &mut s, 15);
    assert!(fast.lod_bias < 1.2);
    assert_eq!(fast.settings.far_cascade_period, 2);
}

#[test]
fn scale_uses_gpu_time_only_with_five_point_steps_and_separate_thresholds() {
    let mut g = Governor::new(
        RenderSettings {
            tier: Some(Tier::Medium),
            dynamic_resolution: true,
            ..Default::default()
        },
        Mode::Live,
    );
    let mut s = timings(&[("lighting", 15.5)]);
    assert_eq!(advance(&mut g, &mut s, 120).settings.render_scale, 1.0);
    s.passes[0].gpu_ms = 15.51;
    assert_eq!(advance(&mut g, &mut s, 119).settings.render_scale, 1.0);
    assert!((advance(&mut g, &mut s, 1).settings.render_scale - 0.95).abs() < 1e-6);
    assert_eq!(advance(&mut g, &mut s, 7 * 120).settings.render_scale, 0.7);
    s.passes[0].gpu_ms = 13.0;
    assert_eq!(advance(&mut g, &mut s, 120).settings.render_scale, 0.7);
    s.passes[0].gpu_ms = 12.99;
    assert!((advance(&mut g, &mut s, 120).settings.render_scale - 0.75).abs() < 1e-6);
    assert_eq!(advance(&mut g, &mut s, 7 * 120).settings.render_scale, 1.0);
}

#[test]
fn short_tiers_are_never_extended_and_disabled_contact_needs_no_timestamp() {
    let mut sample = timings(&[("shadow_maps", 3.0), ("lighting", 17.0)]);
    for range in [64.0, 192.0, 384.0] {
        let base = RenderSettings {
            shadow_range_m: range,
            render_scale: 1.33,
            contact_steps: 0,
            dynamic_resolution: false,
            ..high()
        };
        let mut g = Governor::new(base, Mode::Live);
        sample.passes[0].gpu_ms = 3.0;
        sample.passes[1].gpu_ms = 17.0;
        let slow = advance(&mut g, &mut sample, 8 * 120);
        assert_eq!(
            slow.settings.shadow_range_m,
            if range < 192.0 { range } else { 192.0 }
        );
        assert_eq!(slow.settings.render_scale, 1.33);
        sample.passes[0].gpu_ms = 1.0;
        sample.passes[1].gpu_ms = 5.0;
        let fast = advance(&mut g, &mut sample, 10 * 120);
        assert_eq!(fast.settings, base);
    }
    for (requested, initial) in [(0.5, 0.7), (0.85, 0.85), (1.33, 1.0)] {
        let mut settings = high();
        settings.render_scale = requested;
        assert_eq!(
            Governor::new(settings, Mode::Live)
                .current()
                .settings
                .render_scale,
            initial
        );
    }
}

#[test]
fn delayed_duplicate_missing_and_invalid_readbacks_never_supply_extra_observations() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut s = timings(&[("shadow_maps", 2.5), ("contact", 0.2), ("lighting", 12.0)]);
    // A delayed first result supplies one observation, not the elapsed frame count.
    s.frame = 900;
    let first = g.observe(Some(&s));
    assert!((first.lod_bias - 1.018).abs() < 1e-12);
    for _ in 0..240 {
        assert_eq!(g.observe(None), first);
        assert_eq!(g.observe(Some(&s)), first);
    }
    s.frame = 899;
    assert_eq!(g.observe(Some(&s)), first);
    let mut bad = s.clone();
    bad.frame = 901;
    for time in [f64::NAN, f64::INFINITY, -0.5] {
        bad.passes[1].gpu_ms = time;
        assert_eq!(advance(&mut g, &mut bad, 120), first);
    }
    bad.passes.clear();
    assert_eq!(advance(&mut g, &mut bad, 120), first);
    s.frame = bad.frame;
    assert_eq!(advance(&mut g, &mut s, 118).settings.shadow_range_m, 384.0);
    assert!(advance(&mut g, &mut s, 1).settings.shadow_range_m < 384.0);
}

#[test]
fn a_missing_enabled_shadow_pass_does_not_count_as_zero_cost() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut s = timings(&[("shadow_maps", 2.2), ("contact", 0.2), ("lighting", 10.0)]);
    let lowered = advance(&mut g, &mut s, 120);
    let mut incomplete = timings(&[("shadow_maps", 0.3), ("lighting", 12.0)]);
    incomplete.frame = s.frame;
    assert_eq!(advance(&mut g, &mut incomplete, 120), lowered);
    // Both P95 windows must represent the same observations. Otherwise a single
    // missed contact timing would let the resolution step ahead of shadow range.
    incomplete.passes[1].gpu_ms = 18.0;
    advance(&mut g, &mut incomplete, 1);
    s.passes[2].gpu_ms = 18.0;
    s.frame = incomplete.frame;
    let before = advance(&mut g, &mut s, 119);
    assert_eq!(before.settings.render_scale, 1.0);
    assert_eq!(
        before.settings.shadow_range_m,
        lowered.settings.shadow_range_m
    );
    let after = advance(&mut g, &mut s, 1);
    assert_eq!(after.settings.render_scale, 1.0);
    assert!(after.settings.shadow_range_m < before.settings.shadow_range_m);
}

#[test]
fn a_fresh_graph_keeps_quality_and_bias_but_restarts_frame_ids_and_statistics() {
    let mut g = Governor::new(high(), Mode::Live);
    let mut s = timings(&[("shadow_maps", 2.5), ("contact", 0.3), ("lighting", 18.0)]);
    let before = advance(&mut g, &mut s, 239);
    g.graph_recreated();
    assert_eq!(g.current(), before);
    s.frame = 0;
    assert_eq!(advance(&mut g, &mut s, 119), before);
    assert!(advance(&mut g, &mut s, 1).settings.shadow_range_m < before.settings.shadow_range_m);
    g.graph_recreated();
    s.frame = 0;
    s.passes[2].gpu_ms = 2.0;
    assert!(g.observe(Some(&s)).lod_bias < before.lod_bias);
}

#[test]
fn measurements_fix_both_e5_controls_and_deterministic_streaming_also_fixes_bias() {
    let mut requested = high();
    requested.render_scale = 1.33;
    let mut sample = timings(&[("shadow_maps", 2.0), ("contact", 0.5), ("lighting", 18.0)]);
    for (mode, expected_bias) in [(Mode::Measurement, 1.5), (Mode::Deterministic, 1.0)] {
        let mut g = Governor::new(requested, mode);
        let effective = advance(&mut g, &mut sample, 240);
        assert_eq!(
            effective.settings,
            RenderSettings {
                render_scale: 1.0,
                dynamic_resolution: false,
                ..requested
            }
        );
        assert_eq!(effective.lod_bias, expected_bias);
    }
    let e4 = RenderSettings::default();
    let mut g = Governor::new(e4, Mode::Live);
    let effective = advance(&mut g, &mut sample, 240);
    assert_eq!(effective.settings, e4);
    assert_eq!(effective.lod_bias, 1.5);
}

#[test]
fn the_eye_takes_its_own_bias_up_again_after_a_cheap_telescope() {
    for mode in [Mode::Live, Mode::Measurement] {
        let mut g = Governor::new(high(), mode);
        let mut ground = timings(&[("lighting", 18.0)]);
        let mut eyepiece = timings(&[("lighting", 6.0)]);
        g.set_aside(false);
        assert_eq!(advance(&mut g, &mut ground, 60).lod_bias, 1.5);
        eyepiece.frame = ground.frame;
        g.set_aside(true);
        assert_eq!(g.current().lod_bias, 1.5, "the eyepiece starts as before");
        for _ in 0..300 {
            g.set_aside(true);
            advance(&mut g, &mut eyepiece, 1);
        }
        assert_eq!(g.current().lod_bias, 1.0);
        g.set_aside(false);
        assert_eq!(g.current().lod_bias, 1.5);
        // The last eyepiece frame arrives late, then the eye's own frames count again.
        assert!(advance(&mut g, &mut eyepiece, 1).lod_bias > 1.49);
        ground.frame = eyepiece.frame;
        g.set_aside(false);
        assert_eq!(advance(&mut g, &mut ground, 2).lod_bias, 1.5);
    }
}

#[test]
fn the_eye_keeps_its_whole_governed_state_through_a_telescope_and_a_map() {
    let heavy = timings(&[("shadow_maps", 2.0), ("contact", 0.5), ("lighting", 18.0)]);
    let cheap = timings(&[("shadow_maps", 0.3), ("contact", 0.1), ("lighting", 4.0)]);
    // A cheap eyepiece after an expensive ground, and the other way round.
    for (mut ground, mut eyepiece) in [(heavy.clone(), cheap.clone()), (cheap, heavy)] {
        let mut g = Governor::new(high(), Mode::Live);
        // Nine whole windows and a half one.
        let eye = advance(&mut g, &mut ground, 9 * 120 + 60);
        eyepiece.frame = ground.frame;
        for _ in 0..20 * 120 {
            g.set_aside(true);
            advance(&mut g, &mut eyepiece, 1);
        }
        let other = g.current();
        assert_ne!(other.settings.render_scale, eye.settings.render_scale);
        assert_ne!(other.settings.shadow_range_m, eye.settings.shadow_range_m);
        assert_ne!(
            other.settings.far_cascade_period,
            eye.settings.far_cascade_period
        );
        assert_ne!(other.lod_bias, eye.lod_bias);
        g.set_aside(false);
        assert_eq!(g.current(), eye);
        // The eye's next step comes where it would have come without the telescope.
        let mut never = Governor::new(high(), Mode::Live);
        let mut alone = ground.clone();
        alone.frame = 0;
        advance(&mut never, &mut alone, 9 * 120 + 60);
        ground.frame = eyepiece.frame;
        for _ in 0..3 * 120 {
            assert_eq!(
                advance(&mut g, &mut ground, 1),
                advance(&mut never, &mut alone, 1)
            );
        }
    }
}
