//! G2 gates the per-frame sums, including the missing-timestamp rank.
//! The eight inherited U22 time lines are evaluated separately by G6.
use super::{Gate, Json, RUNS, array};
use crate::stats::Summary;
use cp_core::det;

fn number(j: &Json, path: &str) -> Option<f64> {
    j.at(path)?.as_f64().filter(|v| v.is_finite() && *v >= 0.)
}
fn count(j: &Json, path: &str) -> Option<i64> {
    j.at(path)?.as_i64().filter(|v| *v >= 0)
}

pub(super) fn measured(s: &Json, expected: Option<i64>) -> Option<f64> {
    let n = count(s, "frames_requested")?;
    let timed = count(s, "count")?;
    if n > u32::MAX.into()
        || expected.is_some_and(|want| want != n)
        || count(s, "missing_frames")? != n - timed
    {
        return None;
    }
    super::super::p99_all(Some(s), Some(n))
        .ok()
        .filter(|v| *v >= 0.)
}

pub(super) fn check(
    g: &mut Gate,
    label: &str,
    values: impl IntoIterator<Item = Option<f64>>,
    limit: f64,
    strict: bool,
) {
    let mut have = 0;
    let mut highest = None;
    for x in values
        .into_iter()
        .flatten()
        .filter(|v| v.is_finite() && *v >= 0.)
    {
        highest = Some(det::max(highest.unwrap_or(x), x));
        have += 1;
    }
    let complete = highest.filter(|_| have == RUNS);
    g.check(
        label,
        complete.into(),
        &format!(
            "{} {limit} in each of the first {RUNS} valid runs",
            if strict { "<" } else { "<=" }
        ),
        complete.map(|v| if strict { v < limit } else { v <= limit }),
    );
}

fn valid_cpu(j: &Json) -> Option<(f64, f64)> {
    let n = count(j, "frames.count")?;
    let timing = j.at("universe.e5_cpu_us")?;
    let frames = array(timing, "per_frame");
    if frames.len() as i64 != n || n == 0 {
        return None;
    }
    let mut e4 = Vec::new();
    let mut e5 = Vec::new();
    let mut total = Vec::new();
    let mut last = None;
    for (i, frame) in frames.iter().enumerate() {
        let id = count(frame, "render_frame")?;
        let a = number(frame, "e4_us")?;
        let b = number(frame, "e5_us")?;
        let sum = number(frame, "total_us")?;
        if count(frame, "frame")? != i as i64
            || last.is_some_and(|previous| id <= previous)
            || (sum - (a + b)).abs() > 1e-8
        {
            return None;
        }
        last = Some(id);
        e4.push(a);
        e5.push(b);
        total.push(sum);
    }
    for key in ["ephemeris", "views", "lights", "sky_data", "total"] {
        if count(j, &format!("universe.cpu_us.{key}.count"))? != n {
            return None;
        }
    }
    let a = Summary::of(&e4).p99;
    let b = Summary::of(&e5).p99;
    if number(j, "universe.cpu_us.total.p99")? != a
        || measured(timing, Some(n))? != b
        || measured(timing.get("combined")?, Some(n))? != Summary::of(&total).p99
    {
        return None;
    }
    Some((a, b))
}

// LICHT §3.2 puts E4's universe share, up to 0.35 ms on eclipse frames, inside the
// lighting line. U22 measures that share as lighting plus eclipse_tiles, and §3.1 runs
// the tiles as a pass of their own that no other row counts. The line therefore gates
// the sum with the tiles. The sum without them stays a diagnostic.
const PASSES: [(&str, &[&str], f64); 6] = [
    ("shadows", &["shadow_maps", "contact"], 2.0),
    ("shadow_cull", &["shadow_cull"], 0.2),
    (
        "lighting",
        &["clipmap", "gtao", "lighting", "eclipse_tiles"],
        1.6,
    ),
    ("atmosphere", &["atmosphere", "limb"], 1.5),
    (
        "post",
        &["taa", "exposure", "bloom", "soft", "composite"],
        1.45,
    ),
    ("map_sky", &["sky_layer", "sky_bins"], 0.8),
];

fn row(j: &Json, key: &str, names: &[&str]) -> Option<f64> {
    let frames = count(j, "frames.count")?;
    let sample = j.at(&format!("universe.e5_gpu_ms.{key}"))?;
    if !array(sample, "passes")
        .iter()
        .map(Json::as_str)
        .eq(names.iter().copied().map(Some))
    {
        return None;
    }
    let n = if key == "map_sky" {
        count(j, "universe.e5_gpu_ms.map_frames")?
    } else {
        frames
    };
    if n > frames {
        return None;
    }
    measured(sample, Some(n))
}

// LICHT §3.3 includes both history textures in the render-target limit.
// The vram row is the sample with the highest total, so its target sum
// is a lower bound for the independent peak reported by the benchmark.
fn peak_targets(report: &Json) -> Option<f64> {
    let peak = count(report, "e5_peak_targets_bytes")?;
    let targets = count(report, "vram.targets")?;
    let history = count(report, "vram.history")?;
    if count(report, "vram.samples")? == 0
        || targets == 0
        || history == 0
        || peak < targets.checked_add(history)?
        || peak > count(report, "vram.total")?
    {
        return None;
    }
    Some(peak as f64)
}

pub(super) fn route(g: &mut Gate, route: &str, reports: &[&Json]) {
    let label = |name: &str| format!("G2 {route} {name}");
    for (name, passes, limit) in PASSES {
        if name == "map_sky" && route != "zoom" {
            continue;
        }
        check(
            g,
            &label(name),
            reports.iter().map(|j| row(j, name, passes)),
            limit,
            false,
        );
    }
    check(
        g,
        &label("e5_peak_targets_bytes"),
        reports.iter().map(|j| peak_targets(j)),
        400_000_000.,
        false,
    );
    for (name, limit, strict) in [
        ("frames.frame_ms.p99", 16.6, true),
        ("frames.frame_ms.max", 20., false),
        ("frames.over_20", 0., false),
        ("frames.unknown_frames", 0., false),
        ("vram.total", 3e9, true),
        ("vram.targets", 4e8, false),
        ("e5_clipmap_bytes", 1e8, false),
        ("e5_pipeline_count", 64., true),
    ] {
        let read = |j: &&Json| {
            if name.starts_with("frames.") {
                if count(j, "frames.frame_ms.count")? != count(j, "frames.count")? {
                    return None;
                }
                return number(j, name);
            }
            if count(j, "vram.samples")? == 0
                || count(j, name)? == 0
                || count(j, "vram.total")? < count(j, "vram.targets")?
            {
                return None;
            }
            number(j, name)
        };
        check(g, &label(name), reports.iter().map(read), limit, strict);
    }
    let cpu: Vec<_> = reports.iter().map(|j| valid_cpu(j)).collect();
    check(
        g,
        &label("E4 CPU P99 us"),
        cpu.iter().map(|c| c.map(|v| v.0)),
        500.,
        false,
    );
    check(
        g,
        &label("E5 CPU P99 us"),
        cpu.iter().map(|c| c.map(|v| v.1)),
        200.,
        false,
    );
    for (path, budget) in [
        ("gpu_ms.visibility", 0.25),
        ("gpu_ms.gbuffer_both", 1.9),
        ("universe.e5_gpu_ms.lighting_without_tiles", 1.6),
    ] {
        let values: Vec<_> = reports
            .iter()
            .map(|j| Json::from(number(j, &format!("{path}.p99_all"))))
            .collect();
        g.diagnostics.push(
            Json::object()
                .with("metric", label(path))
                .with("p99_ms", values)
                .with("budget_ms", budget)
                .with(
                    "note",
                    "diagnostic only, G2 gates the lighting row with eclipse_tiles",
                ),
        );
    }
}

pub(super) fn diagnostics(j: &Json) -> Json {
    let mut result = Json::object();
    for path in [
        "frames.frame_ms",
        "frames.count",
        "gpu_ms.visibility",
        "gpu_ms.gbuffer_both",
        "gpu_ms.composite",
        "universe.e5_gpu_ms",
        "universe.e5_cpu_us.p99_all",
        "universe.cpu_us.total",
        "universe.gpu_ms.sky_layer",
        "universe.gpu_ms.galaxy_volume",
        "universe.gpu_ms.far_terrain.p99_all",
        "universe.gpu_ms.overlay_3d",
        "universe.gpu_ms.lighting_delta.eclipse",
        "universe.gpu_ms.lighting_delta.unocculted",
        "universe.startup_ms",
        "cpu.select_us",
        "vram",
        "e5_peak_targets_bytes",
        "e5_pipeline_count",
        "e5_catalogue_bytes",
        "e5_clipmap_bytes",
        "settings_hash",
        "settings",
    ] {
        result = result.with(path, j.at(path).cloned().unwrap_or(Json::Null));
    }
    result
}
