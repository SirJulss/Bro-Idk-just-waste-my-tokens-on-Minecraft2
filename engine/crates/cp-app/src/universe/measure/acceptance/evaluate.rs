use super::{Json, Records};
use std::collections::BTreeMap;
const CONTRACT: &str = include_str!("../../../../../../docs/UNIVERSUM.md");
mod legacy;

#[derive(Default)]
struct Gate {
    checks: Vec<Json>,
    /// Values reported for the lead next to the gate; they never change its status.
    diagnostics: Vec<Json>,
    failed: bool,
    missing: bool,
}
impl Gate {
    fn diagnostic(&mut self, label: &str, j: &Json, path: &str, note: &str) {
        self.diagnostics.push(
            Json::object()
                .with("metric", format!("{label}.{path}"))
                .with("value", j.at(path).cloned().unwrap_or(Json::Null))
                .with("note", note),
        );
    }
    fn check(&mut self, label: &str, value: Json, limit: &str, pass: Option<bool>) {
        self.failed |= pass == Some(false);
        self.missing |= pass.is_none();
        self.checks.push(
            Json::object()
                .with("metric", label)
                .with("value", value)
                .with("threshold", limit)
                .with("pass", pass),
        );
    }
    fn missing(&mut self, why: &str) {
        self.check(why, Json::Null, "evidence required", None);
    }
    fn flag(&mut self, label: &str, ok: Option<bool>) {
        self.check(label, ok.into(), "true", ok);
    }
    fn upper(&mut self, label: &str, j: &Json, path: &str, max: f64) {
        let v = j.at(path).and_then(Json::as_f64).filter(|v| v.is_finite());
        self.check(
            &format!("{label}.{path}"),
            v.into(),
            &format!("<= {max}"),
            v.map(|v| v <= max),
        );
    }
    fn time(&mut self, label: &str, j: &Json) {
        let v = j.at("frames.frame_ms.p99").and_then(Json::as_f64);
        self.check(
            &format!("{label}.frame_ms.p99"),
            v.into(),
            "< 16.6 ms",
            v.map(|x| x < 16.6),
        );
        self.upper(label, j, "frames.frame_ms.max", 20.0);
    }
    fn suite(&mut self, j: &Json) {
        let rows = array(j, "");
        if rows.is_empty() {
            self.missing("test runner output");
        }
        for row in rows {
            let status = row.get("status").and_then(Json::as_str);
            self.check(
                row.get("command")
                    .or_else(|| row.get("reason"))
                    .and_then(Json::as_str)
                    .unwrap_or("suite"),
                row.clone(),
                "all assertions pass",
                match status {
                    Some("pass")
                        if row.get("exit_code").and_then(Json::as_i64) == Some(0)
                            && (row
                                .get("tests")
                                .and_then(Json::as_i64)
                                .is_some_and(|n| n > 0)
                                || row.get("command").and_then(Json::as_str)
                                    == Some("check.ps1")) =>
                    {
                        Some(true)
                    }
                    Some("fail") => Some(false),
                    _ => None,
                },
            );
        }
    }
    fn test_gate(&mut self, records: &Records, n: usize) {
        let report = get(records, &format!("u{n}-tests"));
        let expected = match n {
            1 | 6 | 23 => 3,
            2..=5 | 14 => 2,
            7 => 5,
            _ => 1,
        };
        if array(report, "").len() != expected {
            self.missing(&format!("U{n} requires {expected} test runner results"));
        }
        self.suite(report);
    }
    fn status(&self) -> &'static str {
        if self.failed {
            "fail"
        } else if self.missing || self.checks.is_empty() {
            "not_measurable"
        } else {
            "pass"
        }
    }
}
fn array<'a>(j: &'a Json, p: &str) -> &'a [Json] {
    j.at(p).and_then(Json::as_array).unwrap_or_default()
}
fn get<'a>(r: &'a Records, k: &str) -> &'a Json {
    r.get(k).unwrap_or(&Json::Null)
}
fn route<'a>(g: &mut Gate, r: &'a Records, name: &str, check: bool) -> &'a Json {
    let key = format!("e4-{name}{}", if check { "-check" } else { "" });
    let j = get(r, &key);
    let valid = j.at("schema").and_then(Json::as_i64) == Some(3)
        && j.at("mode").and_then(Json::as_str) == Some(if check { "check" } else { "route" })
        && j.at("route").and_then(Json::as_str) == Some(name)
        && j.at("complete_route").and_then(Json::as_bool) == Some(true);
    if !valid {
        g.missing(&format!("complete schema-3 report for {key}"));
        return &Json::Null;
    }
    j
}
fn seamless(g: &mut Gate, r: &Records, name: &str) {
    let j = route(g, r, name, false);
    g.time(name, j);
    between(g, j, "settle_count", 1., 1.);
    for (p, n) in [
        ("stream.resident.max", 5500.),
        ("stream.in_frustum.max", 1400.),
        ("stream.budget_limited_share", 0.02),
        ("stream.refusals.sink_total", 0.),
        ("stream.lag.share_p99", 0.01),
        ("stream.lag.share_max", 0.03),
        ("stream.lag.e_eye_max", 1.5),
        ("stream.lag.refine_ms_lagging_p99", 250.),
        ("stream.lag.refine_ms_max", 500.),
        ("universe.undeclared_cuts", 0.),
        ("stream.instant_switches", 0.),
    ] {
        g.upper(name, j, p, n);
    }
    let j = route(g, r, name, true);
    for p in [
        "checks.invalid_frames",
        "checks.stream_invariant_failures",
        "checks.walk_mismatches",
        "checks.magenta_pixels",
        "checks.crack_pixels",
    ] {
        g.upper(name, j, p, 0.);
    }
    g.diagnostic(
        name,
        j,
        "checks.enclosed_pixels",
        "raw enclosed background pixels (L19)",
    );
    g.diagnostic(
        name,
        j,
        "checks.aperture_pixels",
        "enclosed pixels with a free ray (L19)",
    );
    let validated = j.at("checks.validated_frames").and_then(Json::as_i64);
    g.flag(
        "validated every frame",
        validated.map(|n| Some(n) == j.at("frames.count").and_then(Json::as_i64) && n > 0),
    );
    g.flag(
        "depth readbacks",
        j.at("checks.depth_frames")
            .and_then(Json::as_i64)
            .map(|n| Some(n) == validated.map(|v| (v + 29) / 30)),
    );
}
fn between(g: &mut Gate, j: &Json, path: &str, min: f64, max: f64) {
    let x = j.at(path).and_then(Json::as_f64);
    g.check(
        path,
        x.into(),
        &format!("[{min}, {max}]"),
        x.map(|v| (min..=max).contains(&v)),
    );
}
fn probe<'a>(r: &'a Records, key: &str) -> &'a Json {
    get(r, &format!("probe-{key}"))
        .get("data")
        .unwrap_or(&Json::Null)
}
fn legacy_images(g: &mut Gate, backend: &str, suite: &Json) {
    let rows = array(suite, "");
    let mut matching = rows
        .iter()
        .filter(|row| row.at("backend").and_then(Json::as_str) == Some(backend));
    let Some(row) = matching.next() else {
        g.missing(&format!("U11 {backend} showcase suite"));
        return;
    };
    if matching.next().is_some() {
        g.missing(&format!("U11 requires one {backend} showcase suite"));
        return;
    }
    if row.at("status").and_then(Json::as_str) == Some("not_measurable") {
        return; // Gate::suite records the runner's reason.
    }
    for (scene, count) in [("hills", 8), ("structures", 3), ("cube", 20)] {
        for i in 0..count {
            let prefix = format!("{scene}-{i}: ");
            let pixels = array(row, "output")
                .iter()
                .filter_map(Json::as_str)
                .find_map(|line| line.strip_prefix(&prefix))
                .and_then(|line| line.split_once(' '))
                .and_then(|(fraction, _)| fraction.split_once('/'))
                .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
                .filter(|&(_, total)| total > 0);
            let share = pixels.map(|(a, b)| a as f64 / b as f64);
            g.check(
                &format!("{backend} {scene}-{i} differing fraction"),
                share.into(),
                "<= 0.0005",
                share.map(|v| v <= 0.0005),
            );
        }
    }
}
fn gate(n: usize, r: &Records, prior: &[Json]) -> Gate {
    let mut g = Gate::default();
    match n {
        1..=10 | 24 | 26 => {
            g.test_gate(r, n);
            if n == 6 {
                let count = get(r, "naked-eye-catalogue")
                    .at("count")
                    .and_then(Json::as_i64);
                g.check(
                    "catalogue stars at magnitude <= 6.5",
                    count.into(),
                    "count reported",
                    count.map(|n| n >= 0),
                );
            }
        }
        11 => {
            let suite = get(r, "u11-tests");
            if array(suite, "").len() != 2 {
                g.missing("U11 requires two backend results");
            }
            g.suite(suite);
            for backend in ["vulkan", "dx12"] {
                legacy_images(&mut g, backend, suite);
            }
            if array(get(r, "e3-baseline-tests"), "").is_empty() {
                g.missing("L15 E3 reference external suites at d4f65059");
            }
            legacy::check(&mut g, r);
        }
        12 => {
            let rows = array(probe(r, "positions"), "poses");
            if rows.len() != 8 {
                g.missing("six Heimat and two Kiesel poses");
            }
            for (i, p) in rows.iter().enumerate() {
                g.upper(&i.to_string(), p, "area_relative_error", 0.1);
                g.upper(&i.to_string(), p, "centroid_error_px", 1.0);
            }
            let points = array(probe(r, "positions"), "points");
            if points.is_empty() {
                g.missing("planetary point projections");
            }
            for p in points {
                g.flag("point detected", p.get("detected").and_then(Json::as_bool));
                g.upper("point", p, "brightest_error_px", 0.75);
            }
            // These GPU suites exercise the eight-corner hull, cropped edges and depth ordering.
            g.test_gate(r, 12);
        }
        13 => {
            let j = probe(r, "phases");
            if array(j, "kiesel").len() != 8 {
                g.missing("eight phase angles");
            }
            let mut ratios = 0;
            for (i, p) in array(j, "kiesel").iter().enumerate() {
                g.upper(&i.to_string(), p, "lit_fraction_error", 0.05);
                for ratio in array(p, "face_ratios") {
                    g.upper("illuminated face ratio", ratio, "relative_error", 0.10);
                    ratios += 1;
                }
            }
            between(&mut g, j, "thalassa.lit_fraction", 0.42, 0.58);
            if ratios == 0 {
                g.missing("no jointly visible illuminated face pair");
            }
        }
        14 => {
            let j = probe(r, "eclipse");
            g.upper("orbit", j, "area_relative_error", 0.15);
            g.upper("orbit", j, "centroid_width_error", 0.03);
            g.upper("ground", j, "ground_direct_ratio", 0.05);
            g.upper("ground", j, "ground_sky_sun_max", 1. / 255.);
            g.upper("lunar", j, "lunar_luminance_ratio", 0.10);
            // Fixed-exposure sky-layer and lunar body-light readbacks at the first two eclipses.
            g.test_gate(r, 14);
        }
        15 => {
            let j = probe(r, "handover");
            g.check(
                "receding bodies",
                array(j, "bodies").len().into(),
                "3 x 300 frames",
                j.get("bodies").map(|_| {
                    array(j, "bodies").len() == 3
                        && array(j, "bodies")
                            .iter()
                            .all(|b| array(b, "samples").len() == 300)
                }),
            );
            for b in array(j, "bodies") {
                g.upper("flux", b, "zero_to_nonzero_steps", 0.);
                g.upper("flux", b, "relative_flux_error_max", 0.15);
                g.upper("flux", b, "relative_step_max", 0.03);
            }
        }
        16 => {
            let j = probe(r, "shimmer");
            g.upper("night start", j, "night_start.still_std_max", 1.0 / 255.0);
            g.flag(
                "L30 measurement tick belongs to the night",
                j.at("darkest_tick")
                    .and_then(Json::as_i64)
                    .zip(j.at("evening_crossing_tick").and_then(Json::as_i64))
                    .zip(j.at("sunrise_tick").and_then(Json::as_i64))
                    .zip(j.at("tick").and_then(Json::as_i64))
                    .map(|(((t, evening), sunrise), measured)| {
                        evening <= t && t < sunrise && measured == t
                    }),
            );
            for key in [
                "darkest_tick",
                "darkest_sun_elevation_deg",
                "evening_crossing_tick",
                "sunrise_tick",
                "reflector_horizontal_darkest",
                "reflector_horizontal_start",
                "night_pre_exposure",
                "pan_display_raw_relative_std_max",
                "still_std_max",
                "night_start.tick",
                "night_start.night_detections",
                "night_start.night_pre_exposure",
                "night_start.pan_display_relative_std_max",
                "night_start.pan_display_raw_relative_std_max",
                "night_start.pan_relative_std_max",
                "night_start_zenith_radiance",
            ] {
                g.diagnostic("night", j, key, "L26/L30 comparison");
            }
            g.upper("pan", j, "pan_display_relative_std_max", 0.02);
            g.diagnostic(
                "pan",
                j,
                "pan_relative_std_max",
                "isolated pre-composite signal (L26 diagnostic)",
            );
            g.upper("noon", j, "noon_detections", 0.0);
            between(&mut g, j, "night_detections", 300., f64::from(1920 * 1080));
            g.upper("night", j, "zenith_radiance", 1e-8);
            g.diagnostic(
                "night",
                j,
                "planet_free_zenith_radiance",
                "first -20° crossing with every reflector down (L26 diagnostic)",
            );
            for (key, label) in [
                ("planetary_points", "night start point"),
                ("darkest_planetary_points", "darkest point"),
            ] {
                if array(j, key).is_empty() {
                    g.missing(&format!("no {label} observations"));
                }
                for p in array(j, key) {
                    g.flag(
                        &format!("{label} detected"),
                        p.at("source_contrast_codes")
                            .and_then(Json::as_i64)
                            .map(|v| v > 0),
                    );
                    if key == "planetary_points" {
                        g.upper(label, p, "still_std", 1. / 255.);
                        g.diagnostic(label, p, "pan_raw_relative_std", "night start comparison");
                    } else {
                        g.upper(label, p, "pan_raw_relative_std", 0.02);
                        g.diagnostic(label, p, "still_std", "darkest instant comparison");
                    }
                    g.diagnostic(
                        label,
                        p,
                        "pan_ring_relative_std",
                        "9x9 ring inside the glare (L30)",
                    );
                }
            }
        }
        17 => {
            for name in ["kiesel", "thalassa"] {
                seamless(&mut g, r, name);
            }
        }
        18 => {
            seamless(&mut g, r, "transfer");
            let j = get(r, "inspection-transfer");
            between(&mut g, j, "capture_periapsis_m", 7500., 10000.);
            g.upper("transfer", j, "landing_error_m", 1e-6);
            let replay = get(r, "e4-transfer-check");
            let h = array(replay, "universe.hand_over");
            g.flag(
                "single hand-over",
                replay.at("universe.hand_over").map(|_| h.len() == 1),
            );
            if let Some(h) = h.first() {
                g.upper("handover", h, "position_jump_m", 1e-6);
                g.upper("handover", h, "velocity_jump_m_s", 1e-9);
                g.flag(
                    "next_event tick",
                    h.get("tick")
                        .and_then(Json::as_i64)
                        .zip(j.get("expected_tick").and_then(Json::as_i64))
                        .map(|(a, b)| a == b),
                );
            }
        }
        19 => {
            let j = route(&mut g, r, "zoom", false);
            g.time("zoom", j);
            for k in [
                "universe.declared_cuts",
                "universe.undeclared_cuts",
                "stream.instant_switches",
            ] {
                g.upper("zoom", j, k, 0.);
            }
            g.flag(
                "every frame change rebased",
                j.at("universe.rebases")
                    .and_then(Json::as_i64)
                    .zip(j.at("universe.frame_changes").and_then(Json::as_i64))
                    .map(|(a, b)| a == b),
            );
            let j = get(r, "inspection-zoom");
            // L20, L27: the gate counts the residual after reprojection with the observed
            // camera motion and each pixel's scene depth, on the pixels visible in both frames.
            // The raw RGB change, the residual with the depth buffer only and the disocclusions
            // are reported next to it.
            g.upper("zoom", j, "residual_over_limit_share", 0.01);
            g.diagnostic(
                "zoom",
                j,
                "over_limit_share",
                "raw RGB change at the same pixel of consecutive frames; reported, not gated \
                 (L20, L27)",
            );
            g.diagnostic(
                "zoom",
                j,
                "depth_buffer_residual_over_limit_share",
                "residual with the depth buffer only, every pixel without geometry at \
                 infinity; reported, not gated (L27)",
            );
            g.diagnostic(
                "zoom",
                j,
                "disoccluded_share_max",
                "largest share of pixels the previous frame did not show; reported separately (L20)",
            );
            between(&mut g, j, "distance_min_m", 2., 2.);
            between(&mut g, j, "distance_end_m", 2., 2.);
            between(
                &mut g,
                j,
                "distance_max_m",
                2e21 * (1. - 1e-12),
                2e21 * (1. + 1e-12),
            );
            g.upper("zoom", j, "nonfinite_pixels", 0.);
            let checkpoints = array(j, "checkpoints");
            if checkpoints.len() != 7 {
                g.missing("seven representation checkpoints");
            }
            let mut measured = false;
            for p in checkpoints {
                g.flag(
                    "representation band",
                    p.get("representation_present").and_then(Json::as_bool),
                );
                if p.get("orbit_samples")
                    .and_then(Json::as_i64)
                    .is_some_and(|n| n > 0)
                {
                    measured = true;
                    g.upper("orbit line", p, "orbit_error_px", 1.);
                }
            }
            if !measured {
                g.missing("visible orbit segments");
            }
            let projections = array(j, "catalogue");
            if projections.len() != 2 {
                g.missing("catalogue projections at 1 and 30 kpc");
            }
            for p in projections {
                g.upper("home marker", p, "projection_error_px", 1.);
            }
        }
        20 => {
            let j = route(&mut g, r, "telescope", false);
            g.time("telescope", j);
            for (p, v) in [
                ("stream.lag.e_eye_max", 1.5),
                ("stream.resident.max", 5500.),
                ("stream.in_frustum.max", 1400.),
            ] {
                g.upper("telescope", j, p, v);
            }
            let j = get(r, "inspection-telescope");
            g.upper("closing", j, "primary_lag_after_close", 0.01);
            between(&mut g, j, "primary_retained_share", 0.9, 1.);
            g.upper("tracking", j, "kiesel_pixel_std_max", 2. / 255.);
            for (i, n) in [5., 4., 1.].into_iter().enumerate() {
                g.upper("telescope", j, &format!("levels.{i}.centre_level"), n);
            }
            between(&mut g, j, "tracking.observed_frames", 1801., 1801.);
            g.upper("tracking", j, "tracking.max_error_px", 5.);
        }
        21 => {
            let j = probe(r, "switch");
            for name in ["Kiesel", "Thalassa"] {
                let Some(row) = array(j, "routes")
                    .iter()
                    .find(|row| row.at("route").and_then(Json::as_str) == Some(name))
                else {
                    g.missing(&format!("frame-switch replay for {name}"));
                    continue;
                };
                g.flag(
                    "observed non-subject bodies",
                    row.at("non_subject_samples")
                        .and_then(Json::as_i64)
                        .map(|n| n > 0),
                );
                if array(row, "events").is_empty() {
                    g.missing(&format!("observed frame changes for {name}"));
                }
                g.upper("switch", row, "non_subject_max_px", 0.05);
                for e in array(row, "events") {
                    g.flag(
                        "no cut at switch",
                        e.get("taa_cut").and_then(Json::as_bool).map(|x| !x),
                    );
                    g.flag(
                        "image step within 2 x median",
                        e.get("image_pass").and_then(Json::as_bool),
                    );
                    g.upper("switch", e, "instant_switches", 0.);
                }
            }
        }
        22 => {
            for name in [
                "kiesel",
                "thalassa",
                "transfer",
                "zoom",
                "night",
                "eclipse",
                "telescope",
                "observer",
            ] {
                let j = route(&mut g, r, name, false);
                for (p, v) in [
                    ("universe.cpu_us.total.p99", 500.),
                    ("cpu.select_us.p99", 500.),
                    ("universe.startup_ms", 3000.),
                    ("universe.gpu_ms.overlay_3d.p99_all", 0.1),
                    ("vram.total", 3e9 - 1.),
                ] {
                    g.upper(name, j, p, v);
                }
                if name == "night" || name == "zoom" {
                    g.upper(
                        name,
                        j,
                        if name == "zoom" {
                            "universe.gpu_ms.galaxy_volume.p99_all"
                        } else {
                            "universe.gpu_ms.sky_layer.p99_all"
                        },
                        if name == "zoom" { 0.6 } else { 0.25 },
                    );
                }
                let delta = j
                    .at("universe.gpu_ms.lighting_delta")
                    .unwrap_or(&Json::Null);
                let mut measured = 0;
                for (group, limit) in [("unocculted", 0.20), ("eclipse", 0.35)] {
                    if let Some(n) = delta
                        .at(&format!("{group}.frames_requested"))
                        .and_then(Json::as_i64)
                        && n > 0
                    {
                        g.upper(name, delta, &format!("{group}.p99_all"), limit);
                        measured += n;
                    }
                }
                g.flag(
                    &format!("{name} lighting samples classified"),
                    j.at("frames.count")
                        .and_then(Json::as_i64)
                        .map(|total| total > 0 && measured == total),
                );
            }
            let j = get(r, "inspection-resources");
            g.upper("U22", j, "e4_extra_allocated_bytes", 96e6);
            g.upper("U22", j, "live_pipelines", 63.);
            let edges = array(j, "body_edges_m");
            let budgets = array(j, "base_cache_per_body_bytes");
            if edges.len() != 8 || budgets.len() != edges.len() {
                g.missing("eight configured base caches and body edges");
            }
            let mut total = 0i64;
            for (i, (edge, budget)) in edges.iter().zip(budgets).enumerate() {
                // 128 MiB / (40960 m)² = 2/25 bytes/m². The quoted 443.5 MiB
                // is the rounded sum of the eight individually configured caches.
                let expected = edge
                    .as_i64()
                    .filter(|n| *n > 0)
                    .and_then(|n| n.checked_mul(n)?.checked_mul(2))
                    .map(|square| (square / 25).max(32 * 1048576));
                let actual = budget.as_i64();
                g.check(
                    &format!("base cache {i} bytes"),
                    actual.into(),
                    &expected.map_or_else(|| "configured size".into(), |n| n.to_string()),
                    actual.zip(expected).map(|(a, b)| a == b),
                );
                total = total.saturating_add(actual.unwrap_or_default());
            }
            g.flag(
                "base cache total equals per-body sum",
                j.at("base_cache_bytes")
                    .and_then(Json::as_i64)
                    .map(|n| n == total),
            );
        }
        23 => {
            g.test_gate(r, 23);
            let j = get(r, "inspection-observer");
            g.flag(
                "occupied observer neighbourhood",
                j.get("observer_leaves")
                    .and_then(Json::as_i64)
                    .map(|n| n > 0),
            );
            g.upper("observer", j, "observer_max_level", 0.);
            g.upper("observer", j, "primary_lag_share_max", 0.01);
        }
        25 => {
            let judges = array(get(r, "beauty-scores"), "judges");
            g.flag(
                "three independent reviews",
                (!judges.is_empty()).then_some(judges.len() == 3),
            );
            for j in judges {
                let scores: Vec<_> = array(j, "scores").iter().filter_map(Json::as_f64).collect();
                g.flag(
                    "14 scores in range",
                    Some(scores.len() == 14 && scores.iter().all(|s| (1.0..=10.0).contains(s))),
                );
                if scores.len() == 14 {
                    let avg = scores.iter().sum::<f64>() / 14.;
                    let min = scores.into_iter().fold(10., f64::min);
                    g.check("average", avg.into(), ">= 8.0", Some(avg >= 8.));
                    g.check("minimum", min.into(), ">= 7.0", Some(min >= 7.));
                }
            }
            g.flag(
                "U1-U24 pass",
                Some(
                    prior.len() == 24
                        && prior
                            .iter()
                            .all(|j| j.get("status").and_then(Json::as_str) == Some("pass")),
                ),
            );
        }
        _ => unreachable!(),
    }
    g
}
/// Evaluates a set of recorded route, probe and suite reports without accessing the GPU.
pub fn evaluate(r: &BTreeMap<String, Json>) -> Json {
    let mut rows = Vec::new();
    for line in CONTRACT.lines().filter(|l| l.starts_with("| U")) {
        let cells = line
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect::<Vec<_>>();
        let Some(n) = cells
            .first()
            .and_then(|s| s.strip_prefix('U'))
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        if cells.len() != 4 || !(1..=26).contains(&n) {
            continue;
        }
        let g = gate(n, r, &rows);
        let mut row = Json::object()
            .with("id", cells[0])
            .with("name", cells[1])
            .with("threshold", cells[3])
            .with("status", g.status())
            .with("checks", g.checks);
        if !g.diagnostics.is_empty() {
            row = row.with("diagnostics", g.diagnostics);
        }
        rows.push(row);
    }
    let passed = rows
        .iter()
        .filter(|r| r.at("status").and_then(Json::as_str) == Some("pass"))
        .count();
    let mut errors = Json::object();
    for (name, value) in r {
        if let Some(error) = value.get("error") {
            errors = errors.with(name, error.clone());
        }
    }
    Json::object()
        .with("schema", crate::universe::measure::REPORT_SCHEMA)
        .with("tool", "cpe universe bench --acceptance")
        .with("timings_provisional", true)
        .with("all_pass", passed == 26 && rows.len() == 26)
        .with("gates", rows)
        .with("measurement_errors", errors)
        .with("e3_baseline_commit", super::E3_BASELINE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u11_requires_one_complete_image_suite_per_backend() {
        let output: Vec<_> = [("hills", 8), ("structures", 3), ("cube", 20)]
            .into_iter()
            .flat_map(|(scene, count)| {
                (0..count).map(move |i| Json::from(format!("{scene}-{i}: 0/921600 pixels")))
            })
            .collect();
        let row = |backend: &str| {
            Json::object()
                .with("backend", backend)
                .with("output", output.clone())
        };
        let images = |rows| {
            let mut gate = Gate::default();
            let suite = Json::Array(rows);
            for backend in ["vulkan", "dx12"] {
                legacy_images(&mut gate, backend, &suite);
            }
            gate
        };
        assert_eq!(images(vec![row("dx12"), row("vulkan")]).status(), "pass");
        for rows in [vec![row("vulkan")], vec![row("dx12"), row("dx12")]] {
            assert_eq!(images(rows).status(), "not_measurable");
        }
        let vulkan = row("vulkan");
        let mut bad = output;
        *bad.last_mut().unwrap() = "cube-19: 461/921600 pixels".into();
        let dx = Json::object().with("backend", "dx12").with("output", bad);
        assert_eq!(images(vec![vulkan, dx]).status(), "fail");
    }

    #[test]
    fn u17_and_u18_gate_cracks_and_report_the_raw_mask() {
        for (gate_id, name) in [(17, "kiesel"), (17, "thalassa"), (18, "transfer")] {
            for (cracks, pass) in [
                (Json::Null, None),
                (0.into(), Some(true)),
                (1.into(), Some(false)),
            ] {
                let report = Json::object()
                    .with("schema", 3)
                    .with("mode", "check")
                    .with("route", name)
                    .with("complete_route", true)
                    .with(
                        "checks",
                        Json::object()
                            .with("crack_pixels", cracks)
                            .with("enclosed_pixels", 9),
                    );
                let g = gate(
                    gate_id,
                    &Records::from([(format!("e4-{name}-check"), report)]),
                    &[],
                );
                let metric = |field| format!("{name}.checks.{field}");
                let crack = g
                    .checks
                    .iter()
                    .find(|row| row.get("metric") == Some(&metric("crack_pixels").into()))
                    .unwrap();
                assert_eq!(crack.get("pass").and_then(Json::as_bool), pass);
                let raw = metric("enclosed_pixels").into();
                assert!(!g.checks.iter().any(|row| row.get("metric") == Some(&raw)));
                assert!(
                    g.diagnostics
                        .iter()
                        .any(|row| row.get("metric") == Some(&raw)
                            && row.get("value").and_then(Json::as_i64) == Some(9))
                );
            }
        }
    }

    #[test]
    fn u16_uses_the_darkest_shot_and_the_raw_planet_aperture() {
        let verdict = |count, shot: f64, point: f64| {
            let j = Json::object()
                .with("tick", 8)
                .with("darkest_tick", 8)
                .with("evening_crossing_tick", 4)
                .with("sunrise_tick", 12)
                .with("night_detections", count)
                .with("pan_display_relative_std_max", shot)
                .with("pan_relative_std_max", 0.05141)
                .with(
                    "night_start",
                    Json::object()
                        .with("night_detections", 245)
                        .with("pan_display_relative_std_max", 0.12354)
                        .with("still_std_max", 0.001391),
                )
                .with("noon_detections", 0)
                .with("zenith_radiance", 2e-9)
                .with(
                    "planetary_points",
                    vec![
                        Json::object()
                            .with("source_contrast_codes", 255)
                            .with("still_std", 0.)
                            .with("pan_raw_relative_std", 0.10),
                    ],
                )
                .with(
                    "darkest_planetary_points",
                    vec![
                        Json::object()
                            .with("source_contrast_codes", 255)
                            .with("still_std", 0.)
                            .with("pan_raw_relative_std", point)
                            .with("pan_ring_relative_std", 0.03625),
                    ],
                );
            let r = Records::from([("probe-shimmer".into(), Json::object().with("data", j))]);
            gate(16, &r, &[]).status()
        };
        assert_eq!(verdict(300, 0.02, 0.02), "pass");
        assert_eq!(verdict(299, 0.02, 0.02), "fail");
        assert_eq!(verdict(300, 0.0201, 0.02), "fail");
        assert_eq!(verdict(300, 0.02, 0.0201), "fail");
    }

    #[test]
    fn u19_gates_the_scene_depth_residual_and_reports_the_other_two() {
        // L27: a red depth-buffer-only residual and raw change do not fail the gate.
        let zoom = Json::object()
            .with("over_limit_share", 0.34)
            .with("depth_buffer_residual_over_limit_share", 0.1)
            .with("residual_over_limit_share", 0.0);
        let g = gate(19, &Records::from([("inspection-zoom".into(), zoom)]), &[]);
        let row = |rows: &[Json], metric: &str| {
            rows.iter()
                .find(|j| j.get("metric").and_then(Json::as_str) == Some(metric))
                .cloned()
        };
        let gated = row(&g.checks, "zoom.residual_over_limit_share").expect("gated residual");
        assert_eq!(gated.get("pass").and_then(Json::as_bool), Some(true));
        for (metric, value) in [
            ("zoom.over_limit_share", 0.34),
            ("zoom.depth_buffer_residual_over_limit_share", 0.1),
        ] {
            assert!(row(&g.checks, metric).is_none(), "{metric} is gated");
            let reported = row(&g.diagnostics, metric).expect("diagnostic");
            assert_eq!(reported.get("value").and_then(Json::as_f64), Some(value));
        }
        // The rest of U19's evidence is absent here: unmeasured, not failed.
        assert!(!g.failed && g.missing);
    }
}
