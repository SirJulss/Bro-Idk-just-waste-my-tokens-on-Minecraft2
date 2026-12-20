//! LICHT G2 plus the guarded part of G6. Never modifies the E4 verdict.
#[cfg(test)]
mod tests;

use super::{
    Attempt, BACKEND, Gate, Idle, Json, Path, ROUTES, RUNS, array, judge_paired, load_directory,
};
use crate::{settings::Settings, universe::measure::encode};
use cp_render::settings::Tier;
use std::collections::{BTreeMap, BTreeSet};

mod evidence;
mod limits;
#[cfg(test)]
use limits::{check, measured};

const DIR: &str = "docs/bench/e5/g2";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    High,
    Control,
    Ultra,
    Maximum,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Control => "e4",
            Self::Ultra => "ultra",
            Self::Maximum => "maximum",
        }
    }
}

struct Presets(Vec<(Kind, Json, String)>);

impl Presets {
    fn load() -> Result<Self, String> {
        let mut presets = Vec::new();
        for (kind, tier) in [
            (Kind::High, Tier::High),
            (Kind::Ultra, Tier::Ultra),
            (Kind::Maximum, Tier::Maximum),
        ] {
            let settings = Settings::measurement(Some(tier), None)?;
            // Match the persisted number representation, including integer-valued floats.
            let persisted =
                Json::parse(&encode::report(&settings.report())).map_err(|e| e.to_string())?;
            presets.push((kind, persisted, format!("{:016x}", settings.fingerprint())));
        }
        Ok(Self(presets))
    }
    fn classify(&self, report: &Json) -> Option<Kind> {
        match report.get("renderer").and_then(Json::as_str) {
            Some("universe-e5") => self.0.iter().find_map(|(kind, expected, hash)| {
                (report.get("settings") == Some(expected)
                    && report.get("settings_hash").and_then(Json::as_str) == Some(hash.as_str()))
                .then_some(*kind)
            }),
            None if [
                "renderer",
                "settings",
                "settings_hash",
                "universe.e5_gpu_ms",
                "universe.e5_cpu_us",
                "e5_pipeline_count",
            ]
            .iter()
            .all(|path| report.at(path).is_none()) =>
            {
                Some(Kind::Control)
            }
            _ => None,
        }
    }
}

pub(in crate::universe::measure::acceptance) fn read(engine: &Path) -> Result<Json, String> {
    let data = load_directory(engine, DIR, evidence::attempt);
    let mut report = judge(&data, &Presets::load()?);
    // The guard records the enclosing Git HEAD. It cannot certify an ignored
    // development copy living underneath a different engine's target tree.
    let checkout = engine
        .canonicalize()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join(".git")));
    if !checkout.is_some_and(|p| p.exists()) {
        report = super::set(report, "all_pass", false).with(
            "provenance_error",
            "engine is not directly in its recorded checkout",
        );
    }
    Ok(report)
}

type Submissions<'a> = BTreeMap<(Kind, &'a str), Vec<&'a Json>>;

fn outcome(g: Gate) -> Json {
    Json::object()
        .with("status", g.status())
        .with("checks", g.checks)
        .with("diagnostics", g.diagnostics)
}

fn required<'a>(
    g: &mut Gate,
    rows: &'a Submissions<'a>,
    kind: Kind,
    route: &'static str,
) -> Option<&'a [&'a Json]> {
    let selected = rows.get(&(kind, route)).map_or(&[][..], Vec::as_slice);
    if selected.len() != RUNS {
        g.missing(&format!(
            "{} {route} requires {RUNS} guarded runs, found {}",
            kind.id(),
            selected.len()
        ));
        return None;
    }
    Some(selected)
}

fn judge(data: &Json, presets: &Presets) -> Json {
    let mut attempts: Vec<_> = array(data, "attempts").iter().map(Attempt::new).collect();
    attempts.sort_by_key(|a| (a.started, a.log));
    let idle: Vec<_> = array(data, "idle").iter().map(Idle::new).collect();
    let mut g2 = Gate::default();
    let mut g6 = Gate::default();
    let mut accepted = Submissions::new();
    let mut listed = Vec::new();
    let mut used = BTreeSet::new();
    let mut binary = None;
    let mut stops = BTreeSet::new();
    let mut previous_end = i64::MIN;
    let mut streak = 0u32;
    let state = attempts
        .iter()
        .rev()
        .find(|a| a.backend == Some(BACKEND))
        .and_then(|a| {
            a.head
                .filter(|s| a.dirty == Some(false) && evidence::hex(s, 40))
        });
    let first = attempts
        .iter()
        .filter(|a| a.head == state && a.samples > 0)
        .map(|a| a.started)
        .min()
        .unwrap_or(i64::MAX);
    let clean = state.filter(|s| idle.iter().any(|i| i.clears(s, first)));
    if clean.is_none() {
        g2.missing("clean code state and preceding idle recording");
        g6.missing("clean code state and preceding idle recording");
    }
    for a in &attempts {
        let mut why = None;
        let mut counted = None;
        let mut profile = None;
        let mut note = Json::Null;
        let eligible = evidence::eligible(a, presets, clean);
        if stops.contains(&a.rule) {
            why = Some("attempt after a guard stop".into());
        } else if let Ok((kind, route, report, identity)) = eligible {
            profile = Some(kind.id());
            note = limits::diagnostics(report);
            let set = accepted.entry((kind, route)).or_default();
            if a.started <= previous_end
                || !used.insert(a.row.at("result.report_sha256").and_then(Json::as_str))
            {
                why = Some("overlapping or repeated measurement".into());
            } else if *binary.get_or_insert(identity) != identity {
                why = Some("the same code state used a different binary".into());
                g2.missing("same executable for each guarded run");
                g6.missing("same executable for both renderer paths");
            } else if set.len() == RUNS {
                why = Some("later than the first three valid runs".into());
            } else {
                set.push(report);
                counted = Some(set.len());
            }
            previous_end = previous_end.max(
                a.row
                    .get("closed_unix_ms")
                    .and_then(Json::as_i64)
                    .unwrap_or(a.started),
            );
        } else if let Err(message) = eligible {
            why = Some(message);
        }
        if a.gpu_void() {
            streak += 1;
        } else if a.verdict == Some("valid") && a.outcome == Some("published") {
            streak = 0;
        }
        if streak >= 3 || a.row.get("stop_written") == Some(&Json::Bool(true)) {
            stops.insert(a.rule);
        }
        listed.push(
            Json::object()
                .with("log", a.log)
                .with("route", a.route)
                .with("backend", a.backend)
                .with("git_head", a.head)
                .with("git_dirty", a.dirty)
                .with("rule", a.rule)
                .with("started_unix_ms", a.started)
                .with("verdict", a.verdict)
                .with("outcome", a.outcome)
                .with(
                    "first_void_findings",
                    a.row
                        .get("first_void_findings")
                        .cloned()
                        .unwrap_or(Json::Null),
                )
                .with(
                    "executable_sha256",
                    a.row
                        .at("header.executable_sha256")
                        .cloned()
                        .unwrap_or(Json::Null),
                )
                .with("result", a.row.get("result").cloned().unwrap_or(Json::Null))
                .with("profile", profile)
                .with("ordinal", counted)
                .with("not_counted", why)
                .with("metrics", note),
        );
    }
    for route in ROUTES.into_iter().chain(["forest", "orbit"]) {
        let high = required(&mut g2, &accepted, Kind::High, route);
        if let Some(reports) = high {
            limits::route(&mut g2, route, reports);
        }
        if ROUTES.contains(&route) {
            let control = required(&mut g6, &accepted, Kind::Control, route);
            if let (Some(high), Some(control)) = (high, control) {
                if high.iter().zip(control).all(|(a, b)| {
                    a.at("frames.count") == b.at("frames.count")
                        && a.get("adapter") == b.get("adapter")
                        && a.get("config") == b.get("config")
                        && b.at("universe.gpu_ms.lighting_delta.frames_requested")
                            == b.at("frames.count")
                }) {
                    judge_paired(&mut g6, route, high, control);
                } else {
                    g6.missing(&format!("unmatched frame counts or adapter for {route}"));
                }
            } else if high.is_none() {
                g6.missing(&format!("missing High timing triple for {route}"));
            }
        }
    }
    let pass = g2.status() == "pass" && g6.status() == "pass";
    Json::object()
        .with("schema", 1)
        .with("directory", DIR)
        .with("code_state", state)
        .with("executable_sha256", binary.map(|(hash, _)| hash))
        .with("idle", data.get("idle").cloned().unwrap_or(Json::Null))
        .with("attempts", listed)
        .with("G2", outcome(g2))
        .with("G6_U22", outcome(g6))
        .with(
            "scope",
            "Timing, memory and pipeline checks only. Other G6 checks are evaluated independently.",
        )
        .with("all_pass", pass)
}
