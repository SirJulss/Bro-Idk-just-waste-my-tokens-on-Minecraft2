//! L15 compares like-for-like E3 observations from this session.
use super::{Gate, Json, Records, array, get};

fn text<'a>(row: &'a Json, field: &str) -> Option<&'a str> {
    row.get(field)?.as_str()
}

fn number(row: &Json, field: &str) -> Option<f64> {
    row.at(field)?.as_f64().filter(|v| v.is_finite())
}

/// A passing absolute value always qualifies. A failing value must be at least
/// as good as the reference in the direction specified by the same rule.
fn meets(limit: &str, head: f64, baseline: Option<f64>) -> Option<bool> {
    let (op, target) = limit.split_once(' ')?;
    let target: f64 = target.parse().ok()?;
    Some(match op {
        "<=" => head <= target || baseline.is_some_and(|b| head <= b),
        "<" => head < target || baseline.is_some_and(|b| b >= target && head <= b),
        ">=" => head >= target || baseline.is_some_and(|b| head >= b),
        "=" => {
            head == target || baseline.is_some_and(|b| (head - target).abs() <= (b - target).abs())
        }
        _ => return None,
    })
}

fn same_route(row: &Json, reference: &Json, name: &str) -> bool {
    row.at("schema").and_then(Json::as_i64) == Some(2)
        && text(row, "mode") == Some("route")
        && text(row, "route") == Some(name.strip_suffix("-hiz").unwrap_or(name))
        && row.at("hiz_enabled").and_then(Json::as_bool) == Some(name.ends_with("-hiz"))
        && number(reference, "frames.count").is_some_and(|n| n > 0.)
        && [
            "adapter",
            "resolution",
            "frames.count",
            "hiz_enabled",
            "temporal_aa",
            "quality_tier",
            "draw_path",
        ]
        .iter()
        .all(|key| reference.at(key).is_some_and(|v| row.at(key) == Some(v)))
}

fn route_metric(row: &Json, field: &str) -> Option<f64> {
    if field == "fast fades / transitions of the measured frames" {
        let fast = number(row, "stream.frame_fast_fades")?;
        let total = number(row, "stream.frame_transitions")?;
        return Some(if total == 0. { 0. } else { fast / total });
    }
    number(row, field)
}

/// The two adjacent comparisons in old/new/new/old must each satisfy L15.
/// A median of the four verdicts could hide a worsening of a maximum.
fn timed(g: &mut Gate, r: &Records, metric: &str, what: &str, limit: &str, raw: Json) {
    let Some((route, field)) = what.split_once(": ") else {
        g.missing(metric);
        return;
    };
    let pairs = get(r, &format!("e3-pair-{route}"));
    let reference = get(r, &format!("e3-pair-{route}-reference"));
    for (field, key) in [
        ("baseline_acceptance", "e3-baseline"),
        ("head_acceptance", "e3-acceptance"),
    ] {
        let source = get(r, key);
        let matches = pairs.get(field).is_some_and(|full| {
            number(source, "wall_seconds")
                .is_some_and(|t| t > 0. && number(full, "wall_seconds") == Some(t))
                && source
                    .get("gates")
                    .zip(full.get("gates"))
                    .is_some_and(|(a, b)| a.render() == b.render())
        });
        if !matches {
            g.missing(&format!(
                "{metric}: interleaved comparison from these E3 runs"
            ));
            return;
        }
    }
    for (old, new) in [("old-1", "new-1"), ("old-2", "new-2")] {
        let value = |name| {
            let row = pairs.get(name)?;
            same_route(row, reference, route)
                .then(|| route_metric(row, field))
                .flatten()
        };
        let (before, after) = (value(old), value(new));
        g.check(
            &format!("{metric} {old}/{new}"),
            raw.clone()
                .with("paired_baseline", before)
                .with("paired_head", after),
            &format!("{limit}, or no worse in this L15 pair"),
            before
                .zip(after)
                .and_then(|(b, h)| meets(limit, h, Some(b))),
        );
    }
}

fn measured(g: &mut Gate, r: &Records, n: usize, id: &str) {
    let find_gate = |key| {
        array(get(r, key), "gates")
            .iter()
            .find(|j| text(j, "id") == Some(id))
    };
    let Some(head) = find_gate("e3-acceptance") else {
        g.missing(id);
        return;
    };
    let checks = array(head, "checks");
    if checks.is_empty()
        || !array(head, "missing").is_empty()
        || !matches!(text(head, "status"), Some("pass" | "FAIL"))
    {
        g.missing(id);
        return;
    }
    let baseline = find_gate("e3-baseline");
    let mut failures = 0;
    for check in checks {
        let (Some(what), Some(limit)) = (text(check, "what"), text(check, "limit")) else {
            g.missing(id);
            continue;
        };
        if limit == "reported" {
            continue;
        }
        let metric = format!("{id} {what}");
        let Some(current) = number(check, "value") else {
            g.missing(&metric);
            continue;
        };
        if meets(limit, current, None) == Some(true) {
            continue;
        }
        failures += 1;
        let old = baseline.and_then(|gate| {
            array(gate, "checks")
                .iter()
                .find(|row| text(row, "what") == Some(what) && text(row, "limit") == Some(limit))
        });
        let previous = old.and_then(|row| number(row, "value"));
        let evidence = Json::object()
            .with("head", current)
            .with("baseline", previous);
        if matches!(n, 4..=6) || (n == 7 && what.ends_with(": gpu_ms.visibility.p99_all")) {
            timed(g, r, &metric, what, limit, evidence);
            continue;
        }
        let pass = baseline.and_then(|gate| {
            if !array(gate, "missing").is_empty() {
                return None;
            }
            match text(gate, "status")? {
                "pass" => Some(false),
                "FAIL" => meets(limit, current, Some(previous?)),
                _ => None,
            }
        });
        g.check(
            &metric,
            evidence,
            &format!("{limit}, or no worse than the L15 baseline"),
            pass,
        );
    }
    if failures == 0 {
        g.flag(id, (text(head, "status") == Some("pass")).then_some(true));
    }
}

/// The test name, assertion and both operands identify a failed Rust assertion.
/// Thread IDs, checkout paths, source line numbers and elapsed times vary per run.
fn assertion_failures(row: &Json) -> Option<Vec<String>> {
    let mut failures = Vec::new();
    let mut test = None;
    for line in array(row, "output").iter().filter_map(Json::as_str) {
        let line = line.trim();
        if line.contains("panicked at") {
            if test.is_some() {
                return None;
            }
            test = Some(line.split_once("thread '")?.1.split_once('\'')?.0);
        } else if line.starts_with("assertion") {
            failures.push(format!("{}: {line}", test.take()?));
        } else if line.starts_with("left:") || line.starts_with("right:") {
            let last = failures.last_mut()?;
            last.push('\n');
            last.push_str(line);
        }
    }
    // A plain `assert!` prints only its expression, so equal text says nothing about
    // the observed values. Only failures with both printed operands can match.
    if failures
        .iter()
        .any(|message| !(message.contains("\nleft:") && message.contains("\nright:")))
    {
        return None;
    }
    (!failures.is_empty() && test.is_none()).then_some(failures)
}

fn same_assertions(head: &Json, base: &Json) -> bool {
    text(head, "status") == Some("fail")
        && text(base, "status") == Some("fail")
        && text(head, "command").is_some_and(|c| text(base, "command") == Some(c))
        && number(head, "tests").is_some_and(|n| n > 0. && number(base, "tests") == Some(n))
        && assertion_failures(head).is_some_and(|a| assertion_failures(base) == Some(a))
}

pub(super) fn check(g: &mut Gate, r: &Records) {
    if array(get(r, "e3-baseline"), "gates").is_empty() {
        g.missing("L15 E3 reference acceptance at d4f65059");
    }
    for n in 1..=19 {
        let id = format!("A{n}");
        let expected = match n {
            9 | 14 => 2,
            12 | 15 | 17 | 18 => 1,
            _ => 0,
        };
        if expected > 0 {
            let rows: Vec<_> = array(get(r, "e3-tests"), "")
                .iter()
                .filter(|j| text(j, "gate") == Some(&id))
                .cloned()
                .collect();
            if rows.len() != expected {
                g.missing(&format!("{id} external assertion suites"));
            } else {
                // Binary assertions have no numeric margin. Only identical observed
                // assertion failures can establish equality with a failed reference.
                for row in rows {
                    let same_failure = array(get(r, "e3-baseline-tests"), "")
                        .iter()
                        .any(|base| text(base, "gate") == Some(&id) && same_assertions(&row, base));
                    if same_failure {
                        g.check(
                            &id,
                            row,
                            "identical failed assertion on the L15 reference",
                            Some(true),
                        );
                    } else {
                        g.suite(&Json::Array(vec![row]));
                    }
                }
            }
        }
        if !matches!(n, 12 | 15 | 17 | 18) {
            measured(g, r, n, &id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l15_matches_the_failed_assertion_across_checkouts() {
        let result = |path, left| {
            Json::object()
                .with("status", "fail")
                .with("command", "cargo test pack")
                .with("tests", 2)
                .with(
                    "output",
                    vec![
                        Json::from(format!(
                            "thread 'pack_round_trip' (1234) panicked at {path}:43:5:"
                        )),
                        Json::from("assertion `left == right` failed"),
                        Json::from(format!("  left: {left}")),
                        Json::from(" right: 12"),
                    ],
                )
        };
        assert!(same_assertions(&result("a", 9), &result("b", 9)));
        assert!(!same_assertions(&result("a", 9), &result("b", 8)));
    }

    #[test]
    fn l15_never_matches_a_failed_assertion_without_operands() {
        // `assert!(stats.prefetched >= 2048)` prints the same text for 10 and for 2,000.
        let result = |path| {
            Json::object()
                .with("status", "fail")
                .with("command", "cargo test prefetch")
                .with("tests", 3)
                .with(
                    "output",
                    vec![
                        Json::from(format!(
                            "thread 'prefetch_warms_the_cache' (88) panicked at {path}:214:5:"
                        )),
                        Json::from("assertion failed: stats.prefetched >= 2048"),
                    ],
                )
        };
        assert_eq!(assertion_failures(&result("a")), None);
        assert!(!same_assertions(&result("a"), &result("b")));
    }

    #[test]
    fn l15_requires_the_same_or_better_failed_metric() {
        assert_eq!(meets("<= 0.5", 0.56, Some(0.56)), Some(true));
        assert_eq!(meets("<= 0.5", 0.57, Some(0.56)), Some(false));
        assert_eq!(meets(">= 0.99", 0.73, Some(0.725)), Some(true));
        assert_eq!(meets(">= 0.99", 0.72, Some(0.725)), Some(false));
        assert_eq!(meets("= 1", 0., Some(1.)), Some(false));
        assert_eq!(meets("< 20", 20., None), Some(false));
        assert_eq!(meets("< 20", 20., Some(20.)), Some(true));
    }

    #[test]
    fn l15_timing_repeats_must_match_the_runs_and_both_pairs() {
        let full = Json::object()
            .with("wall_seconds", 100.)
            .with("gates", Vec::<Json>::new());
        let measurement = |spikes: u32, hiz: bool| {
            Json::object()
                .with("schema", 2)
                .with("mode", "route")
                .with("route", "flight")
                .with("adapter", "test")
                .with("resolution", vec![1920.into(), 1080.into()])
                .with("hiz_enabled", hiz)
                .with("temporal_aa", true)
                .with("quality_tier", "high")
                .with("draw_path", "a")
                .with(
                    "frames",
                    Json::object().with("count", 128).with("over_20", spikes),
                )
        };
        let route = |spikes| measurement(spikes, false);
        let with_hiz = measurement(0, true);
        assert!(same_route(&with_hiz, &with_hiz, "flight-hiz"));
        assert!(!same_route(&route(0), &route(0), "flight-hiz"));
        assert!(!same_route(&with_hiz, &with_hiz, "flight"));
        let mut r = Records::from([
            ("e3-acceptance".into(), full.clone()),
            ("e3-baseline".into(), full.clone()),
            ("e3-pair-flight-reference".into(), route(1)),
        ]);
        let verdict = |r: &Records| {
            let mut gate = Gate::default();
            timed(
                &mut gate,
                r,
                "A5 flight timing",
                "flight: frames.over_20",
                "= 0",
                Json::object(),
            );
            gate.status()
        };
        for (new, expected) in [(2, "pass"), (3, "fail")] {
            r.insert(
                "e3-pair-flight".into(),
                Json::object()
                    .with("baseline_acceptance", full.clone())
                    .with("head_acceptance", full.clone())
                    .with("old-1", route(1))
                    .with("new-1", route(0))
                    .with("old-2", route(2))
                    .with("new-2", route(new)),
            );
            assert_eq!(verdict(&r), expected);
        }
        r.insert(
            "e3-acceptance".into(),
            Json::object().with("wall_seconds", 101.),
        );
        assert_eq!(verdict(&r), "not_measurable");
    }
}
