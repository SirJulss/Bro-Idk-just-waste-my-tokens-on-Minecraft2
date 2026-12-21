use super::super::set;
use super::*;
mod triplets;

fn summary_frame(value: f64) -> Json {
    Json::object()
        .with("count", 100)
        .with("frames_requested", 100)
        .with("missing_frames", 0)
        .with("p99_all", value)
}

#[test]
fn e5_guarded_refuses_missing_tail_timestamps_and_negative_times() {
    let frame = summary_frame(0.7);
    let read = |s| measured(&s, Some(100));
    assert_eq!(read(frame.clone()), Some(0.7));
    assert_eq!(
        read(set(set(frame.clone(), "count", 99), "missing_frames", 1)),
        Some(0.7)
    );
    assert_eq!(
        read(set(set(frame.clone(), "count", 98), "missing_frames", 2)),
        None
    );
    assert_eq!(read(set(frame.clone(), "count", 99)), None);
    assert_eq!(read(set(frame, "frames_requested", 1)), None);
    assert_eq!(read(summary_frame(-0.2)), None);
}

#[test]
fn e5_guarded_refuses_report_masquerading_as_high() {
    let presets = Presets::load().unwrap();
    let settings = crate::settings::Settings::measurement(None, None).unwrap();
    let base = crate::universe::measure::e5_report(
        Json::object().with(
            "universe",
            Json::object().with("gpu_ms", Json::object().with("lighting_delta", Json::Null)),
        ),
        settings,
        crate::content_check::Pack::Live,
    );
    let high = Json::parse(&crate::universe::measure::encode::report(&base)).unwrap();
    assert_eq!(presets.classify(&high), Some(Kind::High));
    assert_eq!(
        presets.classify(&set(high.clone(), "settings_hash", "00")),
        None
    );
    let forged = set(high.get("settings").unwrap().clone(), "render_scale", 0.9);
    assert_eq!(
        presets.classify(&set(high.clone(), "settings", forged)),
        None
    );
    assert_eq!(presets.classify(&set(high, "renderer", "e4")), None);
    assert_eq!(presets.classify(&Json::object()), Some(Kind::Control));
}

#[test]
fn e5_guarded_first_three_keep_the_worst_even_when_the_fourth_is_fast() {
    let mut gate = Gate::default();
    let rows = [Some(0.1), Some(0.8), Some(0.9), Some(0.1)];
    check(&mut gate, "map sky", rows.into_iter().take(3), 0.8, false);
    assert!(gate.failed);
    assert_eq!(
        gate.checks[0].get("value").and_then(Json::as_f64),
        Some(0.9)
    );
    let mut gate = Gate::default();
    check(&mut gate, "frame", [Some(16.6); 3], 16.6, true);
    assert!(gate.failed);
    let mut gate = Gate::default();
    check(&mut gate, "frame", [Some(12.), None, Some(13.)], 16.6, true);
    assert!(gate.missing);
}

#[test]
fn e5_guarded_no_or_dirty_state_never_passes() {
    let presets = Presets::load().unwrap();
    for attempts in [
        vec![],
        vec![
            Json::object()
                .with("git_head", "abcdef")
                .with("git_dirty", true)
                .with("route", "forest")
                .with("backend", "vulkan"),
        ],
    ] {
        let data = Json::object().with("attempts", attempts);
        let result = judge(&data, &presets);
        assert_eq!(result.get("all_pass"), Some(&Json::Bool(false)));
    }
}
