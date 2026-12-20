//! U15 (UNIVERSUM §9, L32 (9)): the 8 → 1 px rows and the nine passes of the
//! terrain↔cube↔point chain, all with U15's limits; Thalassa's 120° pass is reported.
use super::{Gate, array};
use crate::{json::Json, universe::measure::photometry::chain::REFERENCE};

/// The gated chain passes of every body: phase angle and lateral drift.
const PASSES: [(f64, bool); 3] = [(45., false), (60., false), (45., true)];
/// Frames of a chain pass, 128 px down to 1 px at U15's zoom rate.
const FRAMES: usize = 699;
/// The drift of 0.3 px per frame reaches this offset on the last frame (L32 (9)).
const DRIFT_END_PX: f64 = 0.3 * (FRAMES - 1) as f64;

/// U15's limits on one row: no step from zero flux, the flux within 15 % of the reference in
/// every frame, frame-to-frame change at most 3 %.
fn limits(g: &mut Gate, label: &str, row: &Json) {
    g.upper(label, row, "zero_to_nonzero_steps", 0.);
    g.upper(label, row, "relative_flux_error_max", 0.15);
    g.upper(label, row, "relative_step_max", 0.03);
}

pub(super) fn gate(g: &mut Gate, j: &Json) {
    let bodies = array(j, "bodies");
    g.check(
        "receding bodies",
        bodies.len().into(),
        "3 x 300 frames",
        j.get("bodies")
            .map(|_| bodies.len() == 3 && bodies.iter().all(|b| array(b, "samples").len() == 300)),
    );
    for b in bodies {
        limits(g, "flux", b);
    }
    // L32 (9): the chain from 128 px to 1 px, at 45° and 60° and drifting at 45°, per body.
    let chain = array(j, "i10");
    if chain.len() != bodies.len() * PASSES.len() {
        g.missing("three chain passes per receding body (45°, 60°, 45° drifting)");
    }
    for body in bodies
        .iter()
        .filter_map(|b| b.get("body").and_then(Json::as_i64))
    {
        for (phase, drift) in PASSES {
            let label = format!(
                "chain body {body} at {phase}°{}",
                if drift { " drifting" } else { "" }
            );
            let rows: Vec<_> = chain
                .iter()
                .filter(|row| {
                    row.get("body").and_then(Json::as_i64) == Some(body)
                        && row.get("phase_deg").and_then(Json::as_f64) == Some(phase)
                        && row
                            .get("drift_px_per_frame")
                            .and_then(Json::as_f64)
                            .is_some_and(|d| (d > 0.) == drift)
                })
                .collect();
            let [row] = rows.as_slice() else {
                g.missing(&format!("{label}: one pass"));
                continue;
            };
            chain_pass(g, &label, row, drift);
        }
    }
    for row in array(j, "i10_reported") {
        let label = format!(
            "chain body {} at {}° (reported, not gated)",
            row.get("body").and_then(Json::as_i64).unwrap_or(-1),
            row.get("phase_deg")
                .and_then(Json::as_f64)
                .unwrap_or(f64::NAN)
        );
        for path in [
            "relative_flux_error_max",
            "relative_step_max",
            "zero_to_nonzero_steps",
            "far_field_relative_flux_error_max",
        ] {
            g.diagnostic(&label, row, path, "L32 (3): Thalassa's crescent near 120°");
        }
    }
}

/// One gated chain pass: the method first (frames, reference, drift), then U15's limits.
fn chain_pass(g: &mut Gate, label: &str, row: &Json, drift: bool) {
    if array(row, "samples").len() != FRAMES {
        g.missing(&format!("{label}: {FRAMES} frames"));
    }
    if row.get("reference").and_then(Json::as_str) != Some(REFERENCE) {
        g.missing(&format!("{label}: reference of {REFERENCE}"));
    }
    if drift
        && (row.get("drift_px_per_frame").and_then(Json::as_f64) != Some(0.3)
            || row
                .get("drift_offset_max_px")
                .and_then(Json::as_f64)
                .is_none_or(|end| end < DRIFT_END_PX - 1e-6))
    {
        g.missing(&format!(
            "{label}: 0.3 px per frame over all {FRAMES} frames ({DRIFT_END_PX:.1} px)"
        ));
    }
    limits(g, label, row);
    g.diagnostic(
        label,
        row,
        "far_field_relative_flux_error_max",
        "against the far-field lambert_cube_flux, reported next to the exact reference",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(n: usize) -> Vec<Json> {
        vec![Json::object(); n]
    }

    /// `j` with `key` set to `value` (replaced in place; `Json::with` would append a second key).
    fn set(j: Json, key: &str, value: impl Into<Json>) -> Json {
        let Json::Object(mut entries) = j else {
            unreachable!()
        };
        let value = value.into();
        match entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => entries.push((key.to_owned(), value)),
        }
        Json::Object(entries)
    }

    fn row(body: i64, phase: f64, drift: bool, error: f64, step: f64) -> Json {
        Json::object()
            .with("body", body)
            .with("phase_deg", phase)
            .with("drift_px_per_frame", if drift { 0.3 } else { 0. })
            .with("drift_offset_max_px", if drift { 209.4 } else { 0. })
            .with("reference", REFERENCE)
            .with("zero_to_nonzero_steps", 0)
            .with("relative_step_max", step)
            .with("relative_flux_error_max", error)
            .with("far_field_relative_flux_error_max", 0.2)
            .with("samples", samples(FRAMES))
    }

    fn probe(edit: impl Fn(&mut Vec<Json>), reported: Vec<Json>) -> Json {
        let bodies: Vec<_> = [2, 5, 6]
            .into_iter()
            .map(|b: i64| {
                Json::object()
                    .with("body", b)
                    .with("zero_to_nonzero_steps", 0)
                    .with("relative_flux_error_max", 0.01)
                    .with("relative_step_max", 0.015)
                    .with("samples", samples(300))
            })
            .collect();
        // Rows 0–2 belong to body 2, 3–5 to body 5 and 6–8 to body 6, in the order of PASSES.
        let mut chain = Vec::new();
        for body in [2, 5, 6] {
            for (phase, drift) in PASSES {
                chain.push(row(body, phase, drift, 0.08, 0.02));
            }
        }
        edit(&mut chain);
        Json::object()
            .with("bodies", bodies)
            .with("i10", chain)
            .with("i10_reported", reported)
    }

    fn status(j: &Json) -> (&'static str, Gate) {
        let mut g = Gate::default();
        gate(&mut g, j);
        (g.status(), g)
    }

    #[test]
    fn u15_gates_all_nine_chain_passes_with_its_own_limits() {
        let (verdict, g) = status(&probe(|_| {}, vec![]));
        assert_eq!(verdict, "pass");
        // The count, three 8 → 1 px rows and nine chain passes, three limits each.
        assert_eq!(g.checks.len(), 1 + 3 * 3 + 9 * 3);
        // A chain pass over a limit fails U15 as an 8 → 1 px row would.
        for (index, path, value) in [
            (4, "relative_flux_error_max", 0.1501),
            (8, "relative_step_max", 0.0301),
            (0, "zero_to_nonzero_steps", 1.),
        ] {
            let j = probe(
                |chain| chain[index] = set(chain[index].clone(), path, value),
                vec![],
            );
            assert_eq!(status(&j).0, "fail", "{path}");
        }
        // At the limits the passes hold.
        let j = probe(|chain| chain[3] = row(5, 45., false, 0.15, 0.03), vec![]);
        assert_eq!(status(&j).0, "pass");
    }

    #[test]
    fn u15_needs_the_whole_chain_and_its_exact_reference() {
        // A missing pass, a round-3 drift that stops at 48 px, the far-field reference, a short
        // pass and two passes in one slot cannot be judged.
        type Edit = dyn Fn(&mut Vec<Json>);
        let edits: [&Edit; 5] = [
            &|chain| {
                chain.pop();
            },
            &|chain| chain[2] = set(chain[2].clone(), "drift_offset_max_px", 48.),
            &|chain| chain[1] = set(chain[1].clone(), "reference", "lambert_cube_flux"),
            &|chain| chain[5] = set(chain[5].clone(), "samples", samples(300)),
            &|chain| chain.push(row(6, 60., false, 0.01, 0.01)),
        ];
        for edit in edits {
            let (verdict, g) = status(&probe(edit, vec![]));
            assert_eq!(verdict, "not_measurable");
            assert!(!g.failed);
        }
    }

    #[test]
    fn thalassas_crescent_at_120_degrees_is_reported_not_gated() {
        let crescent = row(5, 120., false, 0.4, 0.06).with("gated", false);
        let (verdict, g) = status(&probe(|_| {}, vec![crescent]));
        assert_eq!(verdict, "pass");
        let reported = g
            .diagnostics
            .iter()
            .find(|d| {
                d.get("metric").and_then(Json::as_str)
                    == Some("chain body 5 at 120° (reported, not gated).relative_flux_error_max")
            })
            .expect("the 120° pass is listed");
        assert_eq!(reported.get("value").and_then(Json::as_f64), Some(0.4));
    }
}
