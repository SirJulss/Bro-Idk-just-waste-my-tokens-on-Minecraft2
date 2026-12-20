//! LICHT G6 probe evidence and C27/C28 notes, outside the original verdict.
#[cfg(test)]
mod tests;

use super::{Gate, Json, array, shimmer};

/// Supplemental observations only. Never replace a recorded U16/U17 result
/// and never infer owner approval from a count or a repeatable star.
pub(in crate::universe::measure) fn with_conditions(report: Json) -> Json {
    match report.get("probe").and_then(Json::as_str) {
        Some("positions") => image_probe(report, 12),
        Some("phases") => image_probe(report, 13),
        Some("eclipse") => image_probe(report, 14),
        Some("handover") => image_probe(report, 15),
        Some("shimmer") => {
            let note = zephyr(report.get("data").unwrap_or(&Json::Null));
            report.with("C27", note)
        }
        Some("holes") => {
            let checks = array(&report, "data.routes")
                .iter()
                .find(|j| j.get("route").and_then(Json::as_str) == Some("Kiesel"))
                .and_then(|j| j.get("checks"));
            let note = cracks(checks);
            report.with("C28", note)
        }
        _ if report.get("mode").and_then(Json::as_str) == Some("check")
            && report.get("route").and_then(Json::as_str) == Some("kiesel") =>
        {
            let note = cracks(report.get("checks"));
            report.with("C28", note)
        }
        _ => report,
    }
}

// Run exactly the E4 evaluator on the new observation. Never import an
// older suite to fill a gap. In particular U12 and U14 need test reports
// in addition to this probe, so success here cannot complete those gates.
fn image_probe(report: Json, n: usize) -> Json {
    let name = report
        .get("probe")
        .and_then(Json::as_str)
        .expect("known image probe");
    let records = super::Records::from([(format!("probe-{name}"), report)]);
    let result = super::gate(n, &records, &[]);
    let evidence = Json::object()
        .with("gate", format!("U{n}"))
        .with("source", "single-probe")
        .with("status", result.status())
        .with("checks", result.checks)
        .with("diagnostics", result.diagnostics);
    records
        .into_values()
        .next()
        .expect("single image probe")
        .with("G6", evidence)
}

// L39 (4), judged E4 probe-shimmer.json. The reference identifies the case.
// The measured flux ratio and measurements below always come from this run.
const TICK: i64 = 214_800;
const STAR: i64 = 976_718_160_596_566_017;
const PAN: [&str; 4] = [
    "pan_input_relative_std",
    "pan_input_flux_normalised_relative_std",
    "pan_isolated_relative_std",
    "pan_isolated_flux_normalised_relative_std",
];

fn zephyr(data: &Json) -> Json {
    let mut original = Gate::default();
    shimmer::gate(&mut original, data);
    let original = Json::object()
        .with("status", original.status())
        .with("checks", original.checks)
        .with("diagnostics", original.diagnostics);
    let tick = data.get("planetary_point_tick").and_then(Json::as_i64);
    let mut entries = array(data, "planetary_points")
        .iter()
        .filter(|p| p.get("key").and_then(Json::as_str) == Some("cubeplanet:zephyr"));
    let point = entries.next().unwrap_or(&Json::Null);
    let neighbours = array(point, "sources_within_reach");
    let neighbour = neighbours.first().unwrap_or(&Json::Null);
    let crowded = point.get("crowded").and_then(Json::as_bool);
    let mut observed = || -> Option<bool> {
        let value = |k| neighbour.get(k)?.as_f64().filter(|v| v.is_finite());
        Some(
            tick? == TICK
                && entries.next().is_none()
                && point.get("body")?.as_i64()? == 7
                && point.get("pan_class")?.as_str()? == "c"
                && crowded?
                && neighbours.len() == 1
                && neighbour.get("kind")?.as_str()? == "star"
                && neighbour.get("id")?.as_i64()? == STAR
                && neighbour.get("frames")?.as_i64()? == 64
                && value("magnitude")? <= 6.5
                && value("flux_ratio")? > 0.
                && value("still_dx_px")?.abs() < 5.
                && value("still_dy_px")?.abs() < 5.
                && (0.0..5.).contains(&value("least_chebyshev_px")?),
        )
    };
    let mut numbers = Json::object();
    let mut status = match observed() {
        Some(true) => "within_limit",
        Some(false) => "different_case",
        None => "unmeasured",
    };
    for key in PAN {
        let number = point
            .get(key)
            .and_then(Json::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.);
        numbers = numbers.with(key, number);
        match number {
            None => status = "unmeasured",
            Some(v) if v > 0.02 && status == "within_limit" => status = "over_limit",
            _ => {}
        }
    }
    Json::object()
        .with("scope", "L39 (4), Zephyr at the night start only")
        .with("status", status)
        .with("limit", 0.02)
        .with("tick", tick)
        .with("crowded", crowded)
        .with("neighbour", neighbour.clone())
        .with("reference_star", STAR)
        .with("measurements", numbers)
        .with("original_U16", original)
}

fn cracks(checks: Option<&Json>) -> Json {
    let checks = checks.unwrap_or(&Json::Null);
    let total = checks
        .get("crack_pixels")
        .and_then(Json::as_i64)
        .filter(|v| *v >= 0);
    let samples = checks.get("crack_samples").and_then(Json::as_array);
    let present = total.zip(samples).map(|(n, list)| n == list.len() as i64);
    Json::object()
        .with("scope", "Kiesel level-0 occupancy oracle, L19 and L38 (2)")
        .with(
            "status",
            match (total, present) {
                (None, _) => "unmeasured",
                (_, Some(false) | None) => "incomplete",
                (Some(0), _) => "no_cracks",
                _ => "unapproved_cracks",
            },
        )
        .with("residual_pixels", total)
        .with("all_samples_present", present)
        .with(
            "samples",
            checks.get("crack_samples").cloned().unwrap_or(Json::Null),
        )
        .with("accepted_with_conditions", false)
        .with(
            "note",
            "No approved per-case counts supplied. The original U17 result stands.",
        )
}
