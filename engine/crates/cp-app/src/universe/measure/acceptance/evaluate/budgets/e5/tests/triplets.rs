//! End-to-end reader input. The validity window is the real U22 guard fixture,
//! while the synthetic reports use the actual E5 row builder and JSON encoder.
use super::super::super::{binding, read_attempt, records, set, sha256};
use super::super::*;
use crate::universe::measure::e5_report;

const FIXTURE: &str = include_str!("../../../../fixtures/u22-attempt.jsonl");
const HEAD: &str = "c0ffee0000000000000000000000000000000000";
const START: i64 = 1_796_599_999_900;
const FRAME: i64 = 1_796_600_032_200;

fn line(value: f64) -> Json {
    Json::object()
        .with("count", 1)
        .with("frames_requested", 1)
        .with("missing_frames", 0)
        .with("p99", value)
        .with("p99_all", value)
}

fn report(route: &str, high: bool, frame: i64, ms: f64) -> Json {
    let mut cpu = Json::object();
    for key in ["ephemeris", "views", "lights", "sky_data", "total"] {
        cpu = cpu.with(key, line(if key == "total" { 20. } else { 5. }));
    }
    let paired = if high {
        Json::Null
    } else {
        line(0.1)
            .with("unocculted", line(0.1))
            .with("eclipse", Json::object().with("frames_requested", 0))
    };
    let original = Json::object()
        .with("overlay_3d", line(0.05))
        .with("far_terrain", line(0.15).with("frames_recorded", 1))
        .with("sky_layer", line(0.2))
        .with("galaxy_volume", line(0.3))
        .with("lighting_delta", paired);
    let mut universe = Json::object()
        .with("startup_ms", 2000)
        .with("gpu_ms", original)
        .with("cpu_us", cpu)
        .with("frame_submit_unix_ms", vec![Json::from(frame)]);
    if high {
        let mut gpu = Json::object().with("map_frames", 1);
        for (name, passes) in [
            ("shadow_cull", &["shadow_cull"][..]),
            ("shadows", &["shadow_maps", "contact"][..]),
            (
                "lighting",
                &["clipmap", "gtao", "lighting", "eclipse_tiles"][..],
            ),
            (
                "lighting_without_tiles",
                &["clipmap", "gtao", "lighting"][..],
            ),
            ("atmosphere", &["atmosphere", "limb"][..]),
            (
                "post",
                &["taa", "exposure", "bloom", "soft", "composite"][..],
            ),
            ("map_sky", &["sky_layer", "sky_bins"][..]),
        ] {
            gpu = gpu.with(
                name,
                line(0.1).with(
                    "passes",
                    passes.iter().copied().map(Json::from).collect::<Vec<_>>(),
                ),
            );
        }
        let timing = line(40.).with("combined", line(60.)).with(
            "per_frame",
            vec![
                Json::object()
                    .with("frame", 0)
                    .with("render_frame", 60)
                    .with("e4_us", 20.)
                    .with("e5_us", 40.)
                    .with("total_us", 60.),
            ],
        );
        universe = universe.with("e5_gpu_ms", gpu).with("e5_cpu_us", timing);
    }
    let base = Json::object()
        .with("schema", 3)
        .with("scene", "universe")
        .with("tool", "cpe universe bench")
        .with("route", route)
        .with("mode", "route")
        .with("build", "release")
        .with("config", Json::object().with("frame_hz", 60))
        .with("complete_route", true)
        .with("temporal_aa", true)
        .with("adapter", Json::object().with("backend", BACKEND))
        .with("resolution", vec![Json::from(1920), Json::from(1080)])
        .with("cpu", Json::object().with("select_us", line(250.)))
        .with(
            "frames",
            Json::object()
                .with("count", 1)
                .with("frame_ms", line(ms).with("max", ms))
                .with("unknown_frames", 0)
                .with("over_20", 0),
        )
        .with(
            "vram",
            Json::object()
                .with("samples", 1)
                .with("total", 900_000_000)
                .with("history", 33_177_600)
                .with("targets", 120_000_000),
        )
        .with("universe", universe);
    if high {
        e5_report(
            base.with("e5_pipeline_count", 55)
                .with("e5_peak_targets_bytes", 153_177_600)
                .with("e5_clipmap_bytes", 56_000_000),
            Settings::measurement(None, None).unwrap(),
            crate::content_check::Pack::Live,
        )
    } else {
        base
    }
}

/// LICHT §3.2 counts E4's universe share on eclipse frames inside the 1.6 ms. A run
/// that only meets the line without eclipse_tiles fails G2.
#[test]
fn e5_guarded_lighting_line_includes_the_eclipse_tiles() {
    let base = report("eclipse", true, FRAME, 10.);
    let outcome = |with_tiles: f64, without: f64| {
        let mut gpu = base.at("universe.e5_gpu_ms").unwrap().clone();
        for (key, ms) in [
            ("lighting", with_tiles),
            ("lighting_without_tiles", without),
        ] {
            let row = set(gpu.get(key).unwrap().clone(), "p99_all", ms);
            gpu = set(gpu, key, row);
        }
        let universe = set(base.get("universe").unwrap().clone(), "e5_gpu_ms", gpu);
        let sample = set(base.clone(), "universe", universe);
        let mut gate = Gate::default();
        limits::route(&mut gate, "eclipse", &[&sample, &base, &base]);
        assert!(!gate.missing);
        assert!(gate.checks.iter().any(|row| {
            row.get("metric").and_then(Json::as_str) == Some("G2 eclipse lighting")
                && row.get("value").and_then(Json::as_f64) == Some(with_tiles)
        }));
        gate.failed
    };
    assert!(!outcome(1.6, 1.3));
    assert!(outcome(1.75, 1.5));
}

/// The greatest target sum can belong to a different sample from the
/// greatest total VRAM. Keep the 400 MB gate on the former in all runs.
#[test]
fn e5_guarded_target_peak_uses_history_and_the_highest_of_three_runs() {
    let base = report("forest", true, FRAME, 10.);
    let at = |peak: i64| {
        let mut gate = Gate::default();
        let usage = set(base.get("vram").unwrap().clone(), "samples", 2);
        let sample = set(
            set(base.clone(), "vram", usage),
            "e5_peak_targets_bytes",
            peak,
        );
        limits::route(&mut gate, "forest", &[&base, &sample, &base]);
        assert_eq!(
            limits::diagnostics(&sample)
                .get("e5_peak_targets_bytes")
                .and_then(Json::as_i64),
            Some(peak)
        );
        let check = gate
            .checks
            .iter()
            .find(|row| {
                row.get("metric").and_then(Json::as_str) == Some("G2 forest e5_peak_targets_bytes")
            })
            .unwrap();
        assert_eq!(check.get("value").and_then(Json::as_i64), Some(peak));
        assert!(!gate.missing);
        gate
    };
    assert!(!at(400_000_000).failed);
    assert!(at(400_000_001).failed);
}

#[test]
fn e5_guarded_target_peak_rejects_missing_inconsistent_and_overflowing_bytes() {
    let base = report("forest", true, FRAME, 10.);
    let vram = base.get("vram").unwrap();
    let alter = |key, value| set(base.clone(), "vram", set(vram.clone(), key, value));
    for malformed in [
        set(base.clone(), "e5_peak_targets_bytes", Json::Null),
        set(base.clone(), "e5_peak_targets_bytes", 153_177_599),
        set(base.clone(), "e5_peak_targets_bytes", 153_177_600.5),
        set(base.clone(), "e5_peak_targets_bytes", 900_000_001),
        alter("history", Json::Null),
        alter("history", Json::Integer(-1)),
        alter("history", Json::Integer(i64::MAX)),
        alter("samples", Json::Integer(0)),
    ] {
        let mut gate = Gate::default();
        limits::route(&mut gate, "forest", &[&base, &base, &malformed]);
        assert!(gate.missing);
        assert!(
            gate.checks
                .iter()
                .any(|row| row.get("metric").and_then(Json::as_str)
                    == Some("G2 forest e5_peak_targets_bytes")
                    && row.get("pass") == Some(&Json::Null))
        );
    }
}

fn attempt(route: &str, high: bool, i: i64, ms: f64) -> Json {
    let mut header = records(FIXTURE).unwrap().remove(0);
    let mut args = vec!["universe", "bench", "--route", route];
    if high {
        args.extend(["--e5", "--tier", "high"]);
    }
    args.push("--out");
    header = set(
        header,
        "arguments",
        args.into_iter().map(Json::from).collect::<Vec<_>>(),
    );
    let delta = i * 60_000;
    let base = read_attempt(FIXTURE);
    assert_eq!(base.get("unreadable"), Some(&Json::Null));
    let bytes = encode::report(&report(route, high, FRAME + delta, ms)).into_bytes();
    let json = Json::parse(std::str::from_utf8(&bytes).unwrap()).unwrap();
    let trace = b"timestamp, graphics, memory";
    let result = Json::object()
        .with("report_sha256", sha256(&bytes))
        .with("report_bytes", bytes.len())
        .with("clock_trace_sha256", sha256(trace))
        .with("clock_trace_bytes", trace.len());
    let mut row = set(base, "result", result);
    for key in ["started_unix_ms", "created_unix_ms", "closed_unix_ms"] {
        let at = row.get(key).unwrap().as_i64().unwrap();
        row = set(row, key, at + delta);
    }
    assert_eq!(binding(&row, &bytes, &json, Some(trace)), None);
    assert!(binding(&row, &bytes, &json, Some(b"different")).is_some());
    assert!(binding(&row, b"different", &json, Some(trace)).is_some());
    set(row, "route", route)
        .with("report", json)
        .with("header", header)
        .with("log", format!("run-{i}"))
        .with("clock_trace_bytes", trace.len())
}

fn input(attempts: Vec<Json>) -> Json {
    Json::object().with("attempts", attempts).with(
        "idle",
        vec![
            Json::object()
                .with("git_head", HEAD)
                .with("git_dirty", false)
                .with("outcome", "clean")
                .with("last_unix_ms", START - 1000)
                .with("samples", 300),
        ],
    )
}

#[test]
fn e5_guarded_ten_high_and_eight_control_triples_are_independent() {
    let presets = Presets::load().unwrap();
    let mut attempts = Vec::new();
    for route in ROUTES.into_iter().chain(["forest", "orbit"]) {
        for high in [true, false] {
            if !high && !ROUTES.contains(&route) {
                continue;
            }
            for _ in 0..RUNS {
                attempts.push(attempt(route, high, attempts.len() as i64, 12.));
            }
        }
    }
    let all = judge(&input(attempts.clone()), &presets);
    assert_eq!(
        all.get("all_pass"),
        Some(&Json::Bool(true)),
        "{:?}",
        all.at("attempts.0.not_counted")
    );
    attempts[0] = attempt("kiesel", true, 0, 16.6);
    attempts.push(attempt("kiesel", true, 54, 10.));
    let slower = judge(&input(attempts.clone()), &presets);
    assert_eq!(slower.at("G2.status").and_then(Json::as_str), Some("fail"));
    assert_eq!(slower.at("attempts.54.ordinal"), Some(&Json::Null));
    attempts.remove(0);
    attempts.remove(2);
    let missing = judge(&input(attempts), &presets);
    assert_eq!(missing.at("G2.status").and_then(Json::as_str), Some("pass"));
    assert_eq!(
        missing.at("G6_U22.status").and_then(Json::as_str),
        Some("not_measurable")
    );
}

#[test]
fn e5_guarded_rejects_reused_stop_wrong_command_and_dirty_inputs() {
    let presets = Presets::load().unwrap();
    let first = attempt("forest", true, 0, 10.);
    let second = attempt("forest", true, 1, 11.);
    let replay = judge(&input(vec![first.clone(), first.clone()]), &presets);
    assert_eq!(
        replay.at("attempts.0.ordinal").and_then(Json::as_i64),
        Some(1)
    );
    assert_eq!(replay.at("attempts.1.ordinal"), Some(&Json::Null));
    let stop = judge(
        &input(vec![
            set(first.clone(), "stop_written", true),
            second.clone(),
        ]),
        &presets,
    );
    assert_eq!(stop.at("attempts.1.ordinal"), Some(&Json::Null));
    let mixed = judge(
        &input(vec![first.clone(), set(second, "git_dirty", true)]),
        &presets,
    );
    assert_eq!(mixed.at("attempts.0.ordinal"), Some(&Json::Null));
    let bad = set(
        first.clone(),
        "header",
        attempt("orbit", true, 3, 11.)
            .get("header")
            .unwrap()
            .clone(),
    );
    assert!(evidence::eligible(&Attempt::new(&bad), &presets, Some(HEAD)).is_err());
    // G2 is High at 100 %. A run at the tier's own scale is never evidence for it.
    let with = |flag: &str, value: &str| {
        let mut args = array(first.get("header").unwrap(), "arguments").to_vec();
        let out = args.len() - 1;
        args.splice(out..out, [Json::from(flag), Json::from(value)]);
        let header = set(first.get("header").unwrap().clone(), "arguments", args);
        set(first.clone(), "header", header)
    };
    let scaled = with("--scale", "own");
    assert!(evidence::eligible(&Attempt::new(&first), &presets, Some(HEAD)).is_ok());
    assert!(evidence::eligible(&Attempt::new(&scaled), &presets, Some(HEAD)).is_err());
    // Nor is a run over the frozen content.
    let live = with("--pack-set", "live");
    let frozen = with("--pack-set", "frozen");
    assert!(evidence::eligible(&Attempt::new(&live), &presets, Some(HEAD)).is_ok());
    assert!(evidence::eligible(&Attempt::new(&frozen), &presets, Some(HEAD)).is_err());
    let dirty = set(first, "git_dirty", true);
    assert!(evidence::eligible(&Attempt::new(&dirty), &presets, Some(HEAD)).is_err());
}
