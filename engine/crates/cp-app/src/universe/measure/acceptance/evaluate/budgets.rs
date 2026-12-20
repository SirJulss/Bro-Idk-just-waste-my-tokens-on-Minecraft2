//! U22's time lines on the idle machine (UNIVERSUM §9 U22, L36 (7)–(11), L37 (5)): every line a
//! route carries, from the first three valid guarded paced Vulkan runs of the code state submitted
//! for acceptance, every attempt listed.
//!
//! A run starts through `docs/bench/e4/pair/gpu-run.ps1`, whose guard (rule `L36 (7)`) writes
//! `<report>.guard/attempt-NN.jsonl` next to the report: a header (`kind` `attempt`: the rule,
//! the commit, the executable, the arguments, the backend), the waiting samples (`phase` `wait`,
//! not judged), the 30 window samples (`pre`), the start record with the bench's creation time,
//! the run samples (`run`), one closing sample (`close`), the verdict and the result. Every sample
//! lists the processes the rule names with their class and every process's GPU time per engine
//! type with its class. The reader recomputes from the logged classes, engine splits and
//! percentages what the guard decided and counts an attempt only under L36 (11)'s list; the idle
//! recordings `u22/idle-NN.jsonl` of L36 (8) decide whether a code state may be judged at all.
use super::{Gate, Records, array, get};
use crate::json::Json;
use std::path::{Path, PathBuf};
pub(in crate::universe::measure::acceptance) mod e5;

/// Where the guarded U22 runs, their `.guard` folders and the idle recordings live, relative to
/// `engine/`.
pub(in crate::universe::measure::acceptance) const GUARDED_DIR: &str = "docs/bench/e4/u22";
/// The record that [`load`] fills and [`gate`] reads.
pub(in crate::universe::measure::acceptance) const GUARDED: &str = "u22-guarded";
/// The guard's rule versions the reader accepts, each with its foreign GPU limit in 1e-4 %: rule
/// `L36 (7)`, and a later version of it only once the lead has entered it in §14 (L36 (8), (11)).
const RULES: [(&str, i64); 1] = [("L36 (7)", 30_000)];
/// The routes U22 reads (L36 (10)).
const ROUTES: [&str; 8] = [
    "kiesel",
    "thalassa",
    "transfer",
    "zoom",
    "night",
    "eclipse",
    "telescope",
    "observer",
];
/// The first three valid runs of a route count, each within every line the route carries.
const RUNS: usize = 3;
/// Window samples before the start (L36 (7)) and samples of an idle recording (L36 (8)).
const WINDOW: usize = 30;
const IDLE_SAMPLES: usize = 300;
/// The bench measures on this backend; DX12 runs are reported (O-U22-DX12).
const BACKEND: &str = "vulkan";
/// L36 (7) fixes one sample per second; the lead set this tolerance on 7 Dec to enforce it: judged
/// sample times strictly increase, consecutive window and run samples lie at most 1.5 s apart, and
/// the bench is created after the last window sample and at most 1.5 s later.
const MAX_INTERVAL_MS: i64 = 1_500;
/// The process clause's tools (L33 (6), L36 (7)).
const TOOLS: [&str; 5] = ["cargo", "rustc", "clippy-driver", "link", "cl"];
/// `System`, whose Copy engine counts as the bench from the second run sample on (L36 (7)).
const SYSTEM: i64 = 4;

/// Where a line's value comes from in a run's report (L37 (5)).
#[derive(Clone, Copy)]
enum Source {
    /// `p99_all` of a GPU summary over its frame set, whose size is at this path.
    Gpu(&'static str),
    /// A CPU or start-up value.
    Plain,
}

/// One time line: its name, where it is in the report, its limit.
#[derive(Clone, Copy)]
struct Line {
    name: &'static str,
    path: &'static str,
    limit: f64,
    source: Source,
}

/// The lines every route carries besides the lighting groups (L37 (5)).
const COMMON: [Line; 5] = [
    Line {
        name: "overlay_3d P99 in ms",
        path: "universe.gpu_ms.overlay_3d",
        limit: 0.10,
        source: Source::Gpu("frames.count"),
    },
    Line {
        name: "far_terrain P99 in ms over the frames that draw it",
        path: "universe.gpu_ms.far_terrain",
        limit: 0.30,
        source: Source::Gpu("universe.gpu_ms.far_terrain.frames_recorded"),
    },
    Line {
        name: "E4 frame-thread CPU P99 in us",
        path: "universe.cpu_us.total.p99",
        limit: 500.,
        source: Source::Plain,
    },
    Line {
        name: "selection P99 in us",
        path: "cpu.select_us.p99",
        limit: 500.,
        source: Source::Plain,
    },
    Line {
        name: "start-up in ms",
        path: "universe.startup_ms",
        limit: 3000.,
        source: Source::Plain,
    },
];
/// `night` also carries `sky_layer` (L33 (6), L37 (4)).
const SKY_LAYER: Line = Line {
    name: "sky_layer P99 in ms",
    path: "universe.gpu_ms.sky_layer",
    limit: 0.25,
    source: Source::Gpu("frames.count"),
};
/// `zoom` also carries the galaxy ray march over its frames from 300 pc (L37 (4)).
const GALAXY: Line = Line {
    name: "galaxy ray march P99 in ms",
    path: "universe.gpu_ms.galaxy_volume",
    limit: 0.6,
    source: Source::Gpu("universe.gpu_ms.galaxy_volume.frames_requested"),
};
/// The lighting delta's groups and their lines; a group carries its line on a route whose runs
/// request frames in it (L37 (5)).
const GROUPS: [(&str, f64); 2] = [("unocculted", 0.20), ("eclipse", 0.35)];

/// The lines `route` carries besides the lighting groups.
fn lines(route: &str) -> Vec<Line> {
    let mut lines = COMMON.to_vec();
    match route {
        "night" => lines.push(SKY_LAYER),
        "zoom" => lines.push(GALAXY),
        _ => {}
    }
    lines
}

/// The nearest rank of the 99th percentile over `n` frames, ⌈0.99·n⌉ (L37 (5)).
fn rank(n: i64) -> i64 {
    (99 * n + 99) / 100
}

/// A GPU line's `p99_all` (L37 (5)): rank ⌈0.99·n⌉ of the `n` frames of its set, a frame without a
/// timestamp counting as slower than every measured one. Not measurable when such frames reach the
/// rank, when the set is empty, or when the report disagrees with its own counts.
fn p99_all(summary: Option<&Json>, frames: Option<i64>) -> Result<f64, String> {
    let summary = summary
        .filter(|s| s.as_object().is_some())
        .ok_or("no summary")?;
    let n = frames.ok_or("no frame count")?;
    if n <= 0 {
        return Err("no frame in its set".into());
    }
    let measured = summary
        .get("count")
        .and_then(Json::as_i64)
        .ok_or("no timestamp count")?;
    if !(0..=n).contains(&measured) {
        return Err(format!("{measured} timestamps for {n} frames"));
    }
    let rank = rank(n);
    if measured < rank {
        return Err(format!(
            "{} of {n} frames without a timestamp reach rank {rank}",
            n - measured
        ));
    }
    summary
        .get("p99_all")
        .and_then(Json::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| "no p99_all".into())
}

/// A line's value in one run's report.
fn value(report: &Json, line: Line) -> Result<f64, String> {
    match line.source {
        Source::Gpu(frames) => p99_all(
            report.at(line.path),
            report.at(frames).and_then(Json::as_i64),
        ),
        Source::Plain => report
            .at(line.path)
            .and_then(Json::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| format!("no {}", line.path)),
    }
}

// --- Reading the logs. ---

/// A logged percentage in units of 1e-4 %, exactly as the guard summed it; `None` for anything
/// else (a negative value or more than four decimals).
fn units(j: &Json) -> Option<i64> {
    let x = j.as_f64().filter(|x| x.is_finite() && *x >= 0.0)?;
    let scaled = x * 10_000.0;
    let rounded = scaled.round();
    ((scaled - rounded).abs() < 1e-6).then_some(rounded as i64)
}

/// `units` as the guard prints them (`0.0000`).
fn percent(units: i64) -> String {
    format!("{}.{:04}", units / 10_000, units % 10_000)
}

/// One process's GPU time on one engine type with its class.
struct Part<'a> {
    engine: &'a str,
    units: i64,
    class: &'a str,
}

/// One logged sample.
struct Sample<'a> {
    phase: &'a str,
    unix_ms: i64,
    bench: Option<i64>,
    /// `[pid, name, class]` of every listed process.
    listed: Vec<(i64, &'a str, &'a str)>,
    /// `(pid, name, parts)` of every process with GPU time.
    gpu: Vec<(i64, Option<&'a str>, Vec<Part<'a>>)>,
    findings: Vec<&'a str>,
}

impl<'a> Sample<'a> {
    fn parse(j: &'a Json) -> Result<Self, String> {
        let phase = j.get("phase").and_then(Json::as_str).ok_or("no phase")?;
        let unix_ms = j
            .get("unix_ms")
            .and_then(Json::as_i64)
            .ok_or("no unix_ms")?;
        let bench = match j.get("bench_pid") {
            Some(Json::Null) | None => None,
            Some(pid) => Some(pid.as_i64().ok_or("a bench_pid that is no number")?),
        };
        let mut listed = Vec::new();
        for p in array(j, "processes") {
            let row = p
                .as_array()
                .filter(|r| r.len() >= 4)
                .ok_or("a process row")?;
            listed.push((
                row[0].as_i64().ok_or("a process pid")?,
                row[1].as_str().ok_or("a process name")?,
                row[3].as_str().ok_or("a process class")?,
            ));
        }
        let mut gpu = Vec::new();
        for e in array(j, "gpu") {
            let row = e.as_array().filter(|r| r.len() >= 5).ok_or("a GPU row")?;
            let pid = row[0].as_i64().ok_or("a GPU pid")?;
            let name = row[1].as_str();
            let total = units(&row[2]).ok_or("a GPU total")?;
            let split = row[3].as_object().ok_or("a GPU split")?;
            let mut parts = Vec::new();
            for (engine, share) in split {
                let class = match &row[4] {
                    Json::String(class) => Some(class.as_str()),
                    classes => classes.get(engine).and_then(Json::as_str),
                }
                .ok_or_else(|| format!("no class for pid {pid} on {engine}"))?;
                parts.push(Part {
                    engine,
                    units: units(share).ok_or("a GPU share")?,
                    class,
                });
            }
            if parts.iter().map(|p| p.units).sum::<i64>() != total {
                return Err(format!(
                    "pid {pid}: the total is not the sum of its engine types"
                ));
            }
            gpu.push((pid, name, parts));
        }
        let findings = array(j, "findings")
            .iter()
            .map(|f| f.as_str().ok_or("a finding"))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            phase,
            unix_ms,
            bench,
            listed,
            gpu,
            findings,
        })
    }

    /// Classes against rule L36 (7): the bench; `System`'s Copy engine as the bench from the second
    /// run sample through the closing sample, its other engines and every earlier sample foreign;
    /// `dwm` the compositor; everything else foreign. Listed processes: the bench, a tool by name,
    /// or another project process.
    fn classes_follow_the_rule(&self, first_run: bool) -> Result<(), String> {
        for &(pid, name, class) in &self.listed {
            let expected = if Some(pid) == self.bench {
                "bench"
            } else if TOOLS.iter().any(|t| t.eq_ignore_ascii_case(name)) {
                "tool"
            } else {
                "project"
            };
            if class != expected {
                return Err(format!(
                    "{name} (pid {pid}) is {class}, the rule makes it {expected}"
                ));
            }
        }
        let copy_is_bench = self.phase == "close" || (self.phase == "run" && !first_run);
        for (pid, name, parts) in &self.gpu {
            for part in parts {
                let expected = if Some(*pid) == self.bench {
                    "bench"
                } else if *pid == SYSTEM {
                    if copy_is_bench && part.engine == "Copy" {
                        "bench"
                    } else {
                        "foreign"
                    }
                } else if *name == Some("dwm") {
                    "compositor"
                } else {
                    "foreign"
                };
                if part.class != expected {
                    return Err(format!(
                        "pid {pid} on {} is {}, the rule makes it {expected}",
                        part.engine, part.class
                    ));
                }
            }
        }
        Ok(())
    }

    fn foreign(&self) -> i64 {
        self.gpu
            .iter()
            .flat_map(|(_, _, parts)| parts)
            .filter(|p| p.class == "foreign")
            .map(|p| p.units)
            .sum()
    }

    /// The findings of rule L36 (7) from the logged classes and percentages.
    fn findings(&self, limit: i64) -> Vec<String> {
        let mut found = Vec::new();
        for &(pid, name, class) in &self.listed {
            match class {
                "tool" => found.push(format!("tool {name} (pid {pid})")),
                "project" => found.push(format!("project {name} (pid {pid})")),
                _ => {}
            }
        }
        let foreign = self.foreign();
        if foreign > limit {
            found.push(format!("foreign gpu {} %", percent(foreign)));
        }
        found
    }

    /// The logged findings equal the recomputed ones.
    fn recomputed(&self, limit: i64) -> Result<Vec<String>, String> {
        let found = self.findings(limit);
        if found
            .iter()
            .map(String::as_str)
            .ne(self.findings.iter().copied())
        {
            return Err(format!(
                "the {} sample at {} logs findings {:?}, the rule gives {found:?}",
                self.phase, self.unix_ms, self.findings
            ));
        }
        Ok(found)
    }
}

/// The parsed records of one log; an error names the first line that is no JSON.
fn records(text: &str) -> Result<Vec<Json>, String> {
    let mut records = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if !line.is_empty() {
            records.push(Json::parse(line).map_err(|e| format!("line {}: {e}", n + 1))?);
        }
    }
    Ok(records)
}

/// The foreign limit of a header's rule version (L36 (11)).
fn rule_limit(header: &Json) -> Result<(&str, i64), String> {
    let rule = header.get("rule").and_then(Json::as_str).unwrap_or("none");
    RULES
        .iter()
        .find(|(id, _)| *id == rule)
        .map(|&(id, limit)| (id, limit))
        .ok_or_else(|| {
            format!("rule {rule:?} is neither L36 (7) nor a version of it entered in §14")
        })
}

/// Checks one attempt log under L36 (11): the rule; waiting samples first and unjudged; the 30
/// window samples, the start record, the run samples, the closing sample, the verdict; the first
/// run sample at or after the logged creation time; classes, findings and verdict recomputed from
/// the logged values equal to the logged ones.
fn check_attempt(records: &[Json]) -> Result<(), String> {
    let header = records
        .first()
        .filter(|h| h.get("kind").and_then(Json::as_str) == Some("attempt"))
        .ok_or("no attempt header")?;
    let (_, limit) = rule_limit(header)?;
    let mut stage = 0;
    let mut start = None;
    let mut verdict = None;
    let mut judged = Vec::new();
    for record in &records[1..] {
        let kind = record.get("kind").and_then(Json::as_str).unwrap_or("none");
        let phase = record.get("phase").and_then(Json::as_str).unwrap_or("none");
        stage = match (kind, phase, stage) {
            ("sample", "wait", 0) => 0,
            ("sample", "pre", 0 | 1) => 1,
            ("start", _, 1) => 2,
            ("sample", "run", 2 | 3) => 3,
            ("sample", "close", 3) => 4,
            ("verdict", _, 4) => 5,
            ("result", _, 5) => 6,
            _ => return Err(format!("a {kind} record ({phase}) out of order")),
        };
        match kind {
            "start" => start = Some(record),
            "verdict" => verdict = Some(record),
            "sample" if phase != "wait" => judged.push(Sample::parse(record)?),
            _ => {}
        }
    }
    let count = |phase: &str| judged.iter().filter(|s| s.phase == phase).count();
    if count("pre") != WINDOW {
        return Err(format!(
            "{} window samples, {WINDOW} required",
            count("pre")
        ));
    }
    let (start, verdict) = match (start, verdict) {
        (Some(s), Some(v)) => (s, v),
        _ => return Err("no closing sample or no verdict".into()),
    };
    let created = start
        .get("created_unix_ms")
        .and_then(Json::as_i64)
        .ok_or("no creation time")?;
    let bench = start
        .get("bench_pid")
        .and_then(Json::as_i64)
        .ok_or("no bench pid")?;
    if judged[WINDOW].unix_ms < created {
        return Err("the first run sample precedes the creation of the bench".into());
    }
    sampling(&judged, created)?;
    let mut first_void = None;
    let mut void = 0i64;
    let mut foreign_max = 0;
    for (i, s) in judged.iter().enumerate() {
        let expected = (s.phase != "pre").then_some(bench);
        if s.bench != expected {
            return Err(format!(
                "the {} sample at {} names another bench",
                s.phase, s.unix_ms
            ));
        }
        s.classes_follow_the_rule(i == WINDOW)?;
        let found = s.recomputed(limit)?;
        foreign_max = foreign_max.max(s.foreign());
        if !found.is_empty() {
            void += 1;
            first_void.get_or_insert((i, found));
        }
    }
    let logged = |key: &str| verdict.get(key).cloned().unwrap_or(Json::Null);
    let first_findings = first_void
        .as_ref()
        .map(|(_, f)| f.iter().map(|s| Json::from(s.as_str())).collect::<Vec<_>>())
        .unwrap_or_default();
    let agrees = logged("verdict").as_str() == Some(if void > 0 { "void" } else { "valid" })
        && logged("samples").as_i64() == i64::try_from(judged.len()).ok()
        && logged("pre_samples").as_i64() == Some(WINDOW as i64)
        && logged("run_samples").as_i64() == i64::try_from(count("run")).ok()
        && logged("close_samples").as_i64() == Some(1)
        && logged("void_samples").as_i64() == Some(void)
        && logged("first_void_sample").as_i64() == first_void.as_ref().map(|(i, _)| *i as i64)
        && logged("first_void_findings").as_array() == Some(&first_findings[..])
        && units(&logged("foreign_max_percent")) == Some(foreign_max);
    if !agrees {
        return Err("the logged verdict disagrees with the recomputed one".into());
    }
    Ok(())
}

/// The 1 s sampling of L36 (7) with the lead's 1.5 s tolerance (7 Dec), on the judged samples in
/// order (30 window samples, the run samples, the closing sample).
fn sampling(judged: &[Sample], created: i64) -> Result<(), String> {
    for pair in judged.windows(2) {
        let dt = pair[1].unix_ms - pair[0].unix_ms;
        if dt <= 0 || (pair[1].phase != "close" && dt > MAX_INTERVAL_MS) {
            return Err(format!(
                "the {} sample at {} lies {dt} ms after the previous sample (1 s sampling, L36 (7))",
                pair[1].phase, pair[1].unix_ms
            ));
        }
    }
    let last = judged[WINDOW - 1].unix_ms;
    if !(0..=MAX_INTERVAL_MS).contains(&(created - last)) {
        return Err(format!(
            "the bench was created {} ms after the last window sample (1 s sampling, L36 (7))",
            created - last
        ));
    }
    Ok(())
}

/// An attempt log as [`gate`] reads it: header values, the logged verdict and result, and why it
/// is unreadable, if it is.
fn read_attempt(text: &str) -> Json {
    let records = match records(text) {
        Ok(records) => records,
        Err(e) => return Json::object().with("unreadable", e),
    };
    let find = |kind: &str| {
        records
            .iter()
            .find(|r| r.get("kind").and_then(Json::as_str) == Some(kind))
            .cloned()
            .unwrap_or(Json::Null)
    };
    let (header, start, verdict, result) = (
        find("attempt"),
        find("start"),
        find("verdict"),
        find("result"),
    );
    let arguments = array(&header, "arguments");
    let route = arguments
        .iter()
        .position(|a| a.as_str() == Some("--route"))
        .and_then(|i| arguments.get(i + 1)?.as_str());
    let samples: Vec<&Json> = records
        .iter()
        .filter(|r| r.get("kind").and_then(Json::as_str) == Some("sample"))
        .collect();
    // The attempt's start: the header's, else its first sample, else the time the lock was taken.
    let started = header
        .get("started_unix_ms")
        .and_then(Json::as_i64)
        .or_else(|| samples.first()?.get("unix_ms")?.as_i64())
        .or_else(|| header.at("lock.taken_unix_ms")?.as_i64());
    let closed = samples
        .iter()
        .find(|s| s.get("phase").and_then(Json::as_str) == Some("close"))
        .and_then(|s| s.get("unix_ms")?.as_i64());
    let text_at = |j: &Json, key: &str| j.get(key).cloned().unwrap_or(Json::Null);
    Json::object()
        .with("rule", text_at(&header, "rule"))
        .with("git_head", text_at(&header, "git_head"))
        .with("git_dirty", text_at(&header, "git_dirty"))
        .with("backend", text_at(&header, "backend"))
        .with("route", route)
        .with("started_unix_ms", started)
        .with("samples", samples.len())
        .with("created_unix_ms", text_at(&start, "created_unix_ms"))
        .with("closed_unix_ms", closed)
        .with("verdict", text_at(&verdict, "verdict"))
        .with(
            "first_void_findings",
            text_at(&verdict, "first_void_findings"),
        )
        .with("outcome", text_at(&result, "outcome"))
        .with("report_path", text_at(&result, "report"))
        .with("clock_trace_path", text_at(&result, "clock_trace"))
        .with("result", result.clone())
        .with(
            "stop_written",
            result
                .get("stop_written")
                .and_then(Json::as_bool)
                .unwrap_or(false),
        )
        .with(
            "unreadable",
            check_attempt(&records).err().map(|e| {
                // An attempt aborted before its verdict says so in its result line.
                match result.get("outcome").and_then(Json::as_str) {
                    Some("aborted") => format!("aborted before its verdict ({e})"),
                    _ => e,
                }
            }),
        )
}

/// An idle recording as [`gate`] reads it (L36 (8)): `clean`, `over_limit` (a sample above 3 %
/// foreign), `repeat` (a tool or project process), `incomplete` (fewer than 300 samples), or
/// unreadable when its classes, findings or summary disagree with the rule.
fn read_idle(text: &str) -> Json {
    let checked = (|| -> Result<(String, Json), String> {
        let records = records(text)?;
        let header = records
            .first()
            .filter(|h| h.get("kind").and_then(Json::as_str) == Some("idle"))
            .ok_or("no idle header")?;
        let (_, limit) = rule_limit(header)?;
        let mut samples = Vec::new();
        let mut summary = None;
        for record in &records[1..] {
            match (record.get("kind").and_then(Json::as_str), summary.is_some()) {
                (Some("sample"), false) => {
                    let s = Sample::parse(record)?;
                    if s.phase != "idle" || s.bench.is_some() {
                        return Err(format!(
                            "an idle sample at {} with phase {} or a bench",
                            s.unix_ms, s.phase
                        ));
                    }
                    s.classes_follow_the_rule(false)?;
                    s.recomputed(limit)?;
                    samples.push(s);
                }
                (Some("summary"), false) => summary = Some(record),
                _ => return Err("a record out of order".into()),
            }
        }
        let process = samples.iter().any(|s| {
            s.findings(i64::MAX)
                .iter()
                .any(|f| !f.starts_with("foreign"))
        });
        let foreign_max = samples.iter().map(Sample::foreign).max().unwrap_or(0);
        let outcome = if process {
            "repeat"
        } else if samples.len() < IDLE_SAMPLES {
            "incomplete"
        } else if foreign_max > limit {
            "over_limit"
        } else {
            "clean"
        };
        let logged = summary.and_then(|s| s.get("outcome")?.as_str());
        if logged != Some(outcome) && !(outcome == "incomplete" && logged == Some("aborted")) {
            return Err(format!(
                "the summary says {logged:?}, the samples give {outcome}"
            ));
        }
        let row = Json::object()
            .with("rule", header.get("rule").cloned().unwrap_or(Json::Null))
            .with(
                "git_head",
                header.get("git_head").cloned().unwrap_or(Json::Null),
            )
            .with(
                "git_dirty",
                header.get("git_dirty").cloned().unwrap_or(Json::Null),
            )
            .with("samples", samples.len())
            .with("first_unix_ms", samples.first().map(|s| s.unix_ms))
            .with("last_unix_ms", samples.last().map(|s| s.unix_ms))
            .with("foreign_max_percent", percent(foreign_max));
        Ok((outcome.to_owned(), row))
    })();
    match checked {
        Ok((outcome, row)) => row.with("outcome", outcome).with("unreadable", Json::Null),
        Err(e) => Json::object().with("unreadable", e),
    }
}

/// Every attempt log and idle recording under [`GUARDED_DIR`], with the report and the clock
/// trace each valid attempt published.
pub(in crate::universe::measure::acceptance) fn load(engine: &Path) -> Json {
    load_directory(engine, GUARDED_DIR, attempt_log)
}

fn load_directory(engine: &Path, directory: &str, attempt: fn(&Path, &Path) -> Json) -> Json {
    let dir = engine.join(directory);
    let mut logs = Vec::new();
    collect(&dir, &mut logs);
    logs.sort();
    let mut idle: Vec<_> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    p.is_file() && name.starts_with("idle-") && name.ends_with(".jsonl")
                })
                .collect()
        })
        .unwrap_or_default();
    idle.sort();
    Json::object()
        .with("directory", directory)
        .with(
            "attempts",
            logs.iter()
                .map(|log| attempt(engine, log))
                .collect::<Vec<_>>(),
        )
        .with(
            "idle",
            idle.iter()
                .map(|path| {
                    let row = std::fs::read_to_string(path)
                        .map(|text| read_idle(&text))
                        .unwrap_or_else(|e| Json::object().with("unreadable", e.to_string()));
                    row.with("file", relative(engine, path))
                })
                .collect::<Vec<_>>(),
        )
}

fn collect(dir: &Path, logs: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let name = |p: &Path| {
            p.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned()
        };
        if path.is_dir() {
            collect(&path, logs);
        } else if path.parent().is_some_and(|p| name(p).ends_with(".guard"))
            && name(&path).starts_with("attempt-")
            && name(&path).ends_with(".jsonl")
        {
            logs.push(path);
        }
    }
}

/// `path` below `engine` with forward slashes; logs are committed, so never an absolute path.
fn relative(engine: &Path, path: &Path) -> String {
    let inner = path
        .strip_prefix(engine)
        .unwrap_or(Path::new(path.file_name().unwrap_or(path.as_os_str())));
    inner
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A path the guard logged: relative to `engine/`; mapped or absolute paths are not read.
fn logged(engine: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    (!path.starts_with('%') && !path.starts_with('<') && relative.is_relative())
        .then(|| engine.join(relative))
}

/// SHA-256 of `bytes` as lower-case hex (FIPS 180-4); no hashing crate is in the dependency set.
fn sha256(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&(bytes.len() as u64 * 8).to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            (hh, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
        }
        for (state, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(add);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

/// `j` with `key` set to `value`, replacing an entry that is there.
fn set(j: Json, key: &str, value: impl Into<Json>) -> Json {
    match j {
        Json::Object(mut entries) => {
            let value = value.into();
            match entries.iter_mut().find(|(k, _)| k == key) {
                Some(entry) => entry.1 = value,
                None => entries.push((key.to_owned(), value)),
            }
            Json::Object(entries)
        }
        other => other,
    }
}

/// Why a published report or clock trace is not the one its attempt logged: SHA-256 and size of
/// each as the result record names them, and every route frame's submission stamp between the
/// bench's creation and the closing sample.
fn binding(row: &Json, report: &[u8], json: &Json, clock: Option<&[u8]>) -> Option<String> {
    let logged = |key: &str| {
        row.at(&format!("result.{key}"))
            .cloned()
            .unwrap_or(Json::Null)
    };
    let matches = |bytes: &[u8], hash: &str, size: &str| {
        logged(hash).as_str() == Some(sha256(bytes).as_str())
            && logged(size).as_i64() == i64::try_from(bytes.len()).ok()
    };
    if !matches(report, "report_sha256", "report_bytes") {
        return Some("the published report is not the one its result record names".into());
    }
    if let Some(clock) = clock
        && !matches(clock, "clock_trace_sha256", "clock_trace_bytes")
    {
        return Some("the clock trace is not the one its result record names".into());
    }
    let (created, closed) = (
        row.get("created_unix_ms").and_then(Json::as_i64),
        row.get("closed_unix_ms").and_then(Json::as_i64),
    );
    let stamps = array(json, "universe.frame_submit_unix_ms");
    let inside = |s: &Json| {
        s.as_i64()
            .zip(created.zip(closed))
            .is_some_and(|(t, (from, to))| (from..=to).contains(&t))
    };
    (!stamps.iter().all(inside)).then(|| {
        "a frame submission stamp lies outside the bench's run between its creation and the closing sample"
            .into()
    })
}

fn attempt_log(engine: &Path, log: &Path) -> Json {
    let row = match std::fs::read_to_string(log) {
        Ok(text) => read_attempt(&text),
        Err(e) => Json::object().with("unreadable", e.to_string()),
    };
    // The report and the clock trace a valid attempt published. The report also lies next to the
    // `.guard` folder under the folder's name.
    let mut report = Json::Null;
    let mut report_error = None;
    let mut clock = None;
    let mut unbound = None;
    if row.get("outcome").and_then(Json::as_str) == Some("published") {
        let sibling = log.parent().and_then(|guard| {
            let stem = guard.file_name()?.to_str()?.strip_suffix(".guard")?;
            Some(guard.parent()?.join(format!("{stem}.json")))
        });
        let path = row
            .get("report_path")
            .and_then(Json::as_str)
            .and_then(|p| logged(engine, p))
            .filter(|p| p.is_file())
            .or(sibling);
        let trace = row
            .get("clock_trace_path")
            .and_then(Json::as_str)
            .and_then(|p| logged(engine, p))
            .and_then(|p| std::fs::read(p).ok());
        clock = trace.as_ref().map(Vec::len);
        let bytes = path.map(|p| std::fs::read(&p).map_err(|e| e.to_string()));
        match bytes {
            Some(Ok(bytes)) => {
                let text = String::from_utf8_lossy(&bytes);
                match Json::parse(text.trim_start_matches('\u{feff}')) {
                    Ok(j) => {
                        unbound = binding(&row, &bytes, &j, trace.as_deref());
                        report = j;
                    }
                    Err(e) => report_error = Some(e.to_string()),
                }
            }
            Some(Err(e)) => report_error = Some(e),
            None => report_error = Some("no published report".to_owned()),
        }
    }
    let row = match unbound {
        Some(why) if row.get("unreadable") == Some(&Json::Null) => set(row, "unreadable", why),
        _ => row,
    };
    row.with("log", relative(engine, log))
        .with("report", report)
        .with("report_error", report_error)
        .with("clock_trace_bytes", clock)
}

// --- Judging. ---

/// One attempt as the evaluation reads it.
struct Attempt<'a> {
    row: &'a Json,
    log: &'a str,
    /// The start: the header's time (gpu-run.ps1 writes it), else the first sample's; `i64::MIN`
    /// for a log that names neither.
    started: i64,
    /// Logged samples of any phase; a log without any has no window or run.
    samples: i64,
    rule: Option<&'a str>,
    head: Option<&'a str>,
    dirty: Option<bool>,
    verdict: Option<&'a str>,
    outcome: Option<&'a str>,
    route: Option<&'a str>,
    backend: Option<&'a str>,
    report: Option<&'a Json>,
}

impl<'a> Attempt<'a> {
    fn new(row: &'a Json) -> Self {
        let text = |path: &str| row.at(path).and_then(Json::as_str);
        let report = row.get("report").filter(|r| r.as_object().is_some());
        Self {
            row,
            log: text("log").unwrap_or("?"),
            started: row
                .get("started_unix_ms")
                .and_then(Json::as_i64)
                .unwrap_or(i64::MIN),
            samples: row.get("samples").and_then(Json::as_i64).unwrap_or(0),
            rule: text("rule"),
            head: text("git_head"),
            dirty: row.get("git_dirty").and_then(Json::as_bool),
            verdict: text("verdict"),
            outcome: text("outcome"),
            route: report
                .and_then(|r| r.get("route")?.as_str())
                .or(text("route")),
            backend: report
                .and_then(|r| r.at("adapter.backend")?.as_str())
                .or(text("backend")),
            report,
        }
    }

    fn unreadable(&self) -> Option<&'a str> {
        self.row.get("unreadable").and_then(Json::as_str)
    }

    /// Void with only GPU findings in its first void sample: it counts toward L36 (8)'s three.
    fn gpu_void(&self) -> bool {
        let first = array(self.row, "first_void_findings");
        self.verdict == Some("void")
            && !first.is_empty()
            && first
                .iter()
                .all(|f| f.as_str().is_some_and(|f| f.starts_with("foreign gpu ")))
    }

    /// Why a readable attempt of `state` does not count toward a route; `None` when it does.
    fn not_counted(&self, state: &str) -> Option<String> {
        if self.verdict != Some("valid") || self.outcome != Some("published") {
            return Some(format!(
                "{}, {}",
                self.verdict.unwrap_or("no verdict"),
                self.outcome.unwrap_or("no result")
            ));
        }
        if self.head != Some(state) || self.dirty != Some(false) {
            return Some("another code state or an uncommitted tree".into());
        }
        if self.backend != Some(BACKEND) {
            return Some(format!(
                "{} runs are reported (O-U22-DX12)",
                self.backend.unwrap_or("an unknown backend")
            ));
        }
        let Some(j) = self.report else {
            return Some(
                self.row
                    .get("report_error")
                    .and_then(Json::as_str)
                    .unwrap_or("no report")
                    .to_owned(),
            );
        };
        let complete = j.get("schema").and_then(Json::as_i64) == Some(3)
            && j.get("mode").and_then(Json::as_str) == Some("route")
            && j.get("build").and_then(Json::as_str) == Some("release")
            && j.get("complete_route").and_then(Json::as_bool) == Some(true)
            && self.route.is_some_and(|r| ROUTES.contains(&r));
        (!complete).then(|| "not a complete paced release report of a U22 route".into())
    }

    /// The clock trace next to the report and one submission stamp per route frame, so the trace
    /// maps to frames (L33 (6)).
    fn traced(&self) -> bool {
        let stamps = self
            .report
            .map(|j| array(j, "universe.frame_submit_unix_ms").len());
        let frames = self
            .report
            .and_then(|j| j.at("frames.count")?.as_i64())
            .and_then(|n| usize::try_from(n).ok());
        self.row
            .get("clock_trace_bytes")
            .and_then(Json::as_i64)
            .is_some_and(|n| n > 0)
            && frames.is_some_and(|n| n > 0 && stamps == Some(n))
    }
}

/// One idle recording.
struct Idle<'a> {
    file: &'a str,
    head: Option<&'a str>,
    dirty: Option<bool>,
    outcome: Option<&'a str>,
    last: Option<i64>,
    row: &'a Json,
}

impl<'a> Idle<'a> {
    fn new(row: &'a Json) -> Self {
        Self {
            file: row.get("file").and_then(Json::as_str).unwrap_or("?"),
            head: row.get("git_head").and_then(Json::as_str),
            dirty: row.get("git_dirty").and_then(Json::as_bool),
            outcome: row.get("outcome").and_then(Json::as_str),
            last: row.get("last_unix_ms").and_then(Json::as_i64),
            row,
        }
    }

    /// A clean recording of `state` that ends before `first`, the state's first attempt (L36 (8)).
    fn clears(&self, state: &str, first: i64) -> bool {
        self.row.get("unreadable").is_none_or(|u| *u == Json::Null)
            && self.head == Some(state)
            && self.dirty == Some(false)
            && self.outcome == Some("clean")
            && self.last.is_some_and(|t| t < first)
    }
}

/// Every line of every route U22 reads from the first three valid guarded runs (L36 (10), (11),
/// L37 (5)); every attempt and idle recording listed.
pub(super) fn gate(g: &mut Gate, r: &Records) {
    let guarded = get(r, GUARDED);
    let mut attempts: Vec<_> = array(guarded, "attempts")
        .iter()
        .map(Attempt::new)
        .collect();
    attempts.sort_by(|a, b| a.started.cmp(&b.started).then(a.log.cmp(b.log)));
    let idle: Vec<_> = array(guarded, "idle").iter().map(Idle::new).collect();
    // Why each attempt does not count; `None` for an attempt that counts toward its route.
    let mut why: Vec<Option<String>> = attempts
        .iter()
        .map(|a| a.unreadable().map(|u| format!("unreadable: {u}")))
        .collect();
    // No attempt starts while a stop file exists (L36 (8)): an attempt of the same rule version
    // started after one that wrote it is not counted.
    for i in 0..attempts.len() {
        if let Some(stop) = attempts[..i].iter().find(|s| {
            s.row.get("stop_written") == Some(&Json::Bool(true)) && s.rule == attempts[i].rule
        }) {
            why[i].get_or_insert(format!(
                "started after the stop file of {} (L36 (8))",
                stop.log
            ));
        }
    }
    // The code state submitted for acceptance is that of the latest Vulkan attempt of a U22 route;
    // it must be a committed tree. DX12 attempts, reported only, never set it.
    let latest = attempts
        .iter()
        .rev()
        .find(|a| a.backend == Some(BACKEND) && a.route.is_some_and(|r| ROUTES.contains(&r)));
    let state = latest.and_then(|a| a.head.filter(|_| a.dirty == Some(false)));
    let mut counted: Vec<Option<&str>> = vec![None; attempts.len()];
    match (latest, state) {
        (None, _) => g.missing(&format!(
            "guarded {BACKEND} U22 time runs under {GUARDED_DIR} (gpu-run.ps1, rule L36 (7))"
        )),
        (Some(latest), None) => g.missing(&format!(
            "the latest guarded {BACKEND} attempt {} ran on an uncommitted tree; its code state is undefined",
            latest.log
        )),
        (Some(_), Some(state)) => {
            // The state's first attempt: a log without a sample (aborted before its window) starts
            // nothing the idle recording must precede.
            let first = attempts
                .iter()
                .filter(|a| a.head == Some(state) && a.samples > 0)
                .map(|a| a.started)
                .min()
                .unwrap_or(i64::MAX);
            if !idle.iter().any(|i| i.clears(state, first)) {
                g.missing(&format!(
                    "a clean idle recording of {state} before its first guarded attempt (idle.ps1, L36 (8))"
                ));
                for (a, w) in attempts.iter().zip(&mut why) {
                    if a.head == Some(state) {
                        w.get_or_insert(
                            "no clean idle recording of its commit before it (L36 (8))".into(),
                        );
                    }
                }
            }
            for (a, w) in attempts.iter().zip(&mut why) {
                if w.is_none() {
                    *w = a.not_counted(state);
                }
            }
            for route in ROUTES {
                let runs: Vec<usize> = (0..attempts.len())
                    .filter(|&i| why[i].is_none() && attempts[i].route == Some(route))
                    .take(RUNS)
                    .collect();
                for &i in &runs {
                    counted[i] = Some(route);
                }
                if runs.len() < RUNS {
                    g.missing(&format!(
                        "U22 {route}: {RUNS} valid guarded {BACKEND} runs of {state}, {} counted",
                        runs.len()
                    ));
                    continue;
                }
                let reports: Vec<&Json> = runs.iter().filter_map(|&i| attempts[i].report).collect();
                judge_route(g, route, &reports);
                let traced = runs.iter().all(|&i| attempts[i].traced());
                g.check(
                    &format!(
                        "U22 {route}: clock trace and per-frame submission stamps of each run"
                    ),
                    traced.into(),
                    "present",
                    traced.then_some(true),
                );
            }
            let (mut streak, mut longest) = (0, 0);
            for a in attempts.iter().filter(|a| a.head == Some(state)) {
                if a.gpu_void() {
                    streak += 1;
                } else if a.verdict == Some("valid") && a.outcome == Some("published") {
                    streak = 0;
                }
                longest = longest.max(streak);
            }
            g.diagnostics.push(
                Json::object()
                    .with(
                        "metric",
                        "U22 guarded attempts: most void attempts in a row with only GPU findings",
                    )
                    .with("value", longest)
                    .with(
                        "note",
                        "of this code state's logs; gpu-run.ps1 keeps the machine's count and stops at \
                         three (L36 (8))",
                    ),
            );
        }
    }
    for i in &idle {
        g.diagnostics.push(
            Json::object()
                .with("metric", format!("U22 idle recording {}", i.file))
                .with("value", i.row.clone())
                .with(
                    "note",
                    "300 s on the locked, untouched machine without a bench (L36 (8))",
                ),
        );
    }
    // Every started attempt of every code state, valid or void (L33 (6)); DX12 runs are
    // reported (O-U22-DX12).
    for ((a, w), route) in attempts.iter().zip(&why).zip(&counted) {
        let mut value = Json::object()
            .with("route", a.route)
            .with("backend", a.backend)
            .with("rule", a.rule)
            .with("git_head", a.head)
            .with("git_dirty", a.dirty)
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
            .with("counted_for", *route)
            .with("not_counted", w.clone());
        if let (Some(report), Some(route)) = (a.report, a.route) {
            for line in lines(route) {
                value = value.with(line.name, value_or_reason(report, line));
            }
            for (group, _) in GROUPS {
                value = value.with(
                    &format!("lighting {group} P99 in ms"),
                    report
                        .at(&format!("universe.gpu_ms.lighting_delta.{group}.p99_all"))
                        .cloned()
                        .unwrap_or(Json::Null),
                );
            }
            value = value
                .with(
                    "composite_p50",
                    report
                        .at("gpu_ms.composite.p50")
                        .cloned()
                        .unwrap_or(Json::Null),
                )
                .with(
                    "composite_p99",
                    report
                        .at("gpu_ms.composite.p99")
                        .cloned()
                        .unwrap_or(Json::Null),
                );
        }
        g.diagnostics.push(
            Json::object()
                .with("metric", format!("U22 guarded attempt {}", a.log))
                .with("value", value)
                .with(
                    "note",
                    "every started attempt, valid or void; composite reported next to sky_layer, DX12 \
                     reported (L33 (6), L36 (10))",
                ),
        );
    }
}

fn value_or_reason(report: &Json, line: Line) -> Json {
    match value(report, line) {
        Ok(v) => v.into(),
        Err(e) => format!("not measurable: {e}").into(),
    }
}

/// The lines of `route` on its three counted runs (L37 (5)): each run within every line, the
/// largest value reported.
fn judge_route(g: &mut Gate, route: &str, reports: &[&Json]) {
    judge_paired(g, route, reports, reports);
}

// LICHT G6 supplies the original eight High runs and their independently
// guarded E4 pairs. U22 itself keeps both sources in a single report.
fn judge_paired(g: &mut Gate, route: &str, reports: &[&Json], controls: &[&Json]) {
    let check = |g: &mut Gate, name: &str, values: Vec<Result<f64, String>>, limit: f64| {
        let reasons: Vec<_> = values
            .iter()
            .filter_map(|v| v.as_ref().err().cloned())
            .collect();
        let largest = values
            .iter()
            .filter_map(|v| v.as_ref().ok().copied())
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
        g.check(
            &format!("U22 {route} {name}, the largest of the first {RUNS} valid guarded runs"),
            largest.into(),
            &format!("<= {limit} in each run"),
            reasons
                .is_empty()
                .then(|| values.iter().all(|v| v.as_ref().is_ok_and(|&v| v <= limit))),
        );
        if !reasons.is_empty() {
            g.diagnostics.push(
                Json::object()
                    .with("metric", format!("U22 {route} {name}: not measurable"))
                    .with("value", reasons.join("; ")),
            );
        }
    };
    for line in lines(route) {
        let values = reports.iter().map(|j| value(j, line)).collect();
        check(g, line.name, values, line.limit);
    }
    // The lighting lines of each group with requested frames, and their frames_requested check.
    let reports = controls;
    let requested = |j: &Json, group: &str| {
        j.at(&format!(
            "universe.gpu_ms.lighting_delta.{group}.frames_requested"
        ))
        .and_then(Json::as_i64)
        .unwrap_or(0)
    };
    for (group, limit) in GROUPS {
        let wanted: Vec<_> = reports.iter().map(|j| requested(j, group) > 0).collect();
        if wanted.iter().all(|w| !w) {
            continue;
        }
        let values = reports
            .iter()
            .zip(&wanted)
            .map(|(j, &w)| {
                if !w {
                    return Err(format!("no {group} frames requested in this run"));
                }
                let path = format!("universe.gpu_ms.lighting_delta.{group}");
                p99_all(j.at(&path), Some(requested(j, group)))
            })
            .collect();
        check(
            g,
            &format!("lighting {group} delta P99 in ms"),
            values,
            limit,
        );
    }
    let classified = reports.iter().all(|j| {
        let frames = j.at("frames.count").and_then(Json::as_i64).unwrap_or(0);
        let measured: i64 = GROUPS.iter().map(|(group, _)| requested(j, group)).sum();
        frames > 0 && measured == frames
    });
    g.flag(
        &format!(
            "U22 {route}: every route frame in a lighting group (frames_requested) in each run"
        ),
        Some(classified),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../fixtures/u22-attempt.jsonl");

    fn check<'a>(g: &'a Gate, metric: &str) -> &'a Json {
        g.checks
            .iter()
            .find(|c| c.get("metric").and_then(Json::as_str) == Some(metric))
            .unwrap_or_else(|| panic!("{metric}"))
    }

    fn unreadable(text: &str) -> Option<String> {
        read_attempt(text)
            .get("unreadable")
            .and_then(Json::as_str)
            .map(str::to_owned)
    }

    /// The fixture with `f` applied to each line.
    fn edited(f: impl Fn(&str) -> Option<String>) -> String {
        FIXTURE.lines().filter_map(f).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_reader_accepts_the_log_guard_ps1_writes() {
        // Written by guard.ps1's own functions (New-GuardSample, Get-GuardVerdict) with the test
        // key: waiting samples, the window, the start, three run samples (System's Copy engine at
        // 2.9049 % in the first, foreign, and 3.06 % in the second, the bench's), the closing sample.
        let row = read_attempt(FIXTURE);
        assert_eq!(row.get("unreadable"), Some(&Json::Null), "{}", row.render());
        for (key, value) in [
            ("rule", "L36 (7)"),
            ("verdict", "valid"),
            ("outcome", "published"),
            ("route", "night"),
            ("backend", "vulkan"),
        ] {
            assert_eq!(row.get(key).and_then(Json::as_str), Some(value), "{key}");
        }
        assert_eq!(
            row.get("created_unix_ms").and_then(Json::as_i64),
            Some(1_796_600_032_004)
        );
        // The start is the header's (gpu-run.ps1 writes it before the first waiting sample).
        assert_eq!(
            row.get("started_unix_ms").and_then(Json::as_i64),
            Some(1_796_599_999_900)
        );
        assert_eq!(row.get("samples").and_then(Json::as_i64), Some(36));
    }

    /// The fixture with the first `from` on line `n` replaced by `to`.
    fn on_line(n: usize, from: &str, to: &str) -> String {
        FIXTURE
            .lines()
            .enumerate()
            .map(|(i, l)| {
                if i == n {
                    l.replacen(from, to, 1)
                } else {
                    l.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn each_attempt_validity_rule_of_l36_11() {
        let line = |needle: &str| FIXTURE.lines().position(|l| l.contains(needle)).unwrap();
        let (first_pre, first_run) = (line(r#""phase":"pre""#), line(r#""phase":"run""#));
        let csrss = r#"[8204,"csrss",0.8,{"3D":0.8},"foreign"]"#;
        let cases: Vec<(&str, String, &str)> = vec![
            (
                "an older rule",
                on_line(0, r#""rule":"L36 (7)""#, r#""rule":"L33 (6)""#),
                "neither L36 (7)",
            ),
            (
                "29 window samples",
                edited(|l| (l != FIXTURE.lines().nth(first_pre).unwrap()).then(|| l.to_owned())),
                "29 window samples",
            ),
            (
                "no closing sample",
                edited(|l| (!l.contains(r#""phase":"close""#)).then(|| l.to_owned())),
                "out of order",
            ),
            (
                "no verdict",
                edited(|l| (!l.contains(r#""kind":"verdict""#)).then(|| l.to_owned())),
                "out of order",
            ),
            (
                "a waiting sample after the window",
                on_line(first_pre + 2, r#""phase":"pre""#, r#""phase":"wait""#),
                "out of order",
            ),
            (
                "the first run sample before the creation",
                FIXTURE.replace(
                    r#""created_unix_ms":1796600032004,"waited_s""#,
                    r#""created_unix_ms":1796600032013,"waited_s""#,
                ),
                "precedes the creation",
            ),
            (
                "findings that differ from the rule",
                on_line(
                    first_run + 1,
                    r#""findings":[]"#,
                    r#""findings":["tool cargo (pid 7)"]"#,
                ),
                "logs findings",
            ),
            (
                "a verdict that differs from the samples",
                FIXTURE.replace(
                    r#""verdict":"valid","samples":34"#,
                    r#""verdict":"void","samples":34"#,
                ),
                "disagrees",
            ),
            (
                "System's Copy engine as the bench in the first run sample",
                on_line(first_run, r#"{"Copy":"foreign"}"#, r#"{"Copy":"bench"}"#),
                "the rule makes it foreign",
            ),
            (
                "csrss logged as the compositor",
                on_line(first_pre, csrss, &csrss.replace("foreign", "compositor")),
                "the rule makes it foreign",
            ),
            (
                "a total that is not the sum of its engine types",
                on_line(first_pre, csrss, &csrss.replace(r#",0.8,{"#, r#",0.9,{"#)),
                "not the sum",
            ),
            (
                "a broken line",
                on_line(0, r#""void_count":0}"#, r#""void_count":0"#),
                "line 1",
            ),
        ];
        for (case, text, why) in cases {
            assert_ne!(
                text.trim_end(),
                FIXTURE.trim_end(),
                "{case}: the edit did not apply"
            );
            let found = unreadable(&text).unwrap_or_else(|| panic!("{case}: read as readable"));
            assert!(found.contains(why), "{case}: {found}");
        }
        // Waiting samples are logged but never judged: the fixture's first one shows csrss at
        // 16.4476 %, and the attempt is valid.
        assert!(
            FIXTURE
                .lines()
                .nth(1)
                .unwrap()
                .contains(r#""phase":"wait""#)
        );
        assert!(FIXTURE.lines().nth(1).unwrap().contains("16.4476"));
        assert_eq!(unreadable(FIXTURE), None);
    }

    #[test]
    fn u22_p99_all_ranks_frames_without_timestamps_as_slowest() {
        assert_eq!(
            [rank(1), rank(100), rank(200), rank(3601)],
            [1, 99, 198, 3565]
        );
        let summary = |count: i64, p99_all: Option<f64>| {
            Json::object().with("count", count).with("p99_all", p99_all)
        };
        // 200 frames: rank 198. Two frames without a timestamp leave the rank to a measured frame.
        assert_eq!(p99_all(Some(&summary(198, Some(0.2))), Some(200)), Ok(0.2));
        // Three reach it: not measurable, whatever the report gives.
        for value in [None, Some(0.2)] {
            let e = p99_all(Some(&summary(197, value)), Some(200)).unwrap_err();
            assert!(
                e.contains("3 of 200 frames without a timestamp reach rank 198"),
                "{e}"
            );
        }
        assert!(p99_all(Some(&summary(201, Some(0.2))), Some(200)).is_err());
        assert!(p99_all(Some(&summary(0, None)), Some(0)).is_err());
        assert!(p99_all(Some(&Json::Null), Some(10)).is_err());
        assert!(p99_all(Some(&summary(200, None)), Some(200)).is_err());
    }

    /// One attempt as [`load`] gives it.
    #[derive(Clone)]
    struct Run {
        log: String,
        started: i64,
        head: &'static str,
        dirty: bool,
        verdict: &'static str,
        outcome: &'static str,
        first_void: Vec<&'static str>,
        stop: bool,
        rule: &'static str,
        route: &'static str,
        backend: &'static str,
        values: Values,
        unreadable: Option<&'static str>,
        clock_bytes: Option<i64>,
        /// Logged samples; 0 for a log aborted before its window.
        samples: i64,
    }

    /// The lines' values in a run's report.
    #[derive(Clone)]
    struct Values {
        sky: f64,
        overlay: f64,
        far: f64,
        far_frames: i64,
        cpu: f64,
        select: f64,
        startup: f64,
        galaxy: f64,
        unocculted: f64,
        eclipse: f64,
        eclipse_frames: i64,
        /// The route's frames; the lighting groups request [`FRAMES`] between them.
        frames: i64,
        /// The first frame's submission stamp; the others follow 10 ms apart.
        stamp0: i64,
    }

    const FRAMES: i64 = 200;

    fn values() -> Values {
        Values {
            sky: 0.08,
            overlay: 0.003,
            far: 0.17,
            far_frames: 120,
            cpu: 410.,
            select: 320.,
            startup: 2200.,
            galaxy: 0.5,
            unocculted: 0.1,
            eclipse: 0.3,
            eclipse_frames: 20,
            frames: FRAMES,
            stamp0: 0,
        }
    }

    fn run(route: &'static str, k: i64) -> Run {
        Run {
            log: format!("docs/bench/e4/u22/{route}-{k}.guard/attempt-01.jsonl"),
            started: 1_000 + 10 * k,
            head: "c0ffee",
            dirty: false,
            verdict: "valid",
            outcome: "published",
            first_void: Vec::new(),
            stop: false,
            rule: "L36 (7)",
            route,
            backend: "vulkan",
            values: values(),
            unreadable: None,
            clock_bytes: Some(1000),
            samples: 35,
        }
    }

    fn void(route: &'static str, started: i64, first: &'static str) -> Run {
        Run {
            verdict: "void",
            outcome: "void",
            first_void: vec![first],
            started,
            log: format!("docs/bench/e4/u22/{route}-void-{started}.guard/attempt-01.jsonl"),
            ..run(route, 0)
        }
    }

    fn summary(count: i64, value: f64) -> Json {
        Json::object().with("count", count).with("p99_all", value)
    }

    fn report(route: &str, backend: &str, v: &Values) -> Json {
        let galaxy = (route == "zoom").then(|| summary(80, v.galaxy).with("frames_requested", 80));
        let lighting = Json::object()
            .with(
                "unocculted",
                summary(FRAMES - v.eclipse_frames, v.unocculted)
                    .with("frames_requested", FRAMES - v.eclipse_frames),
            )
            .with(
                "eclipse",
                summary(v.eclipse_frames, v.eclipse).with("frames_requested", v.eclipse_frames),
            );
        Json::object()
            .with("schema", 3)
            .with("mode", "route")
            .with("route", route)
            .with("build", "release")
            .with("complete_route", true)
            .with("adapter", Json::object().with("backend", backend))
            .with("frames", Json::object().with("count", v.frames))
            .with(
                "gpu_ms",
                Json::object().with(
                    "composite",
                    Json::object().with("p50", 0.13).with("p99", 0.2),
                ),
            )
            .with(
                "cpu",
                Json::object().with("select_us", Json::object().with("p99", v.select)),
            )
            .with(
                "universe",
                Json::object()
                    .with(
                        "frame_submit_unix_ms",
                        (0..FRAMES)
                            .map(|i| Json::from(v.stamp0 + 10 * i))
                            .collect::<Vec<_>>(),
                    )
                    .with("startup_ms", v.startup)
                    .with(
                        "cpu_us",
                        Json::object().with("total", Json::object().with("p99", v.cpu)),
                    )
                    .with(
                        "gpu_ms",
                        Json::object()
                            .with("sky_layer", summary(FRAMES, v.sky))
                            .with("overlay_3d", summary(FRAMES, v.overlay))
                            .with(
                                "far_terrain",
                                summary(v.far_frames, v.far).with("frames_recorded", v.far_frames),
                            )
                            .with("galaxy_volume", galaxy)
                            .with("lighting_delta", lighting),
                    ),
            )
    }

    fn row(r: &Run) -> Json {
        let published = r.outcome == "published";
        Json::object()
            .with("log", r.log.as_str())
            .with("rule", r.rule)
            .with("git_head", r.head)
            .with("git_dirty", r.dirty)
            .with("backend", r.backend)
            .with("route", r.route)
            .with("started_unix_ms", r.started)
            .with("samples", r.samples)
            .with("verdict", r.verdict)
            .with(
                "first_void_findings",
                r.first_void
                    .iter()
                    .map(|&f| Json::from(f))
                    .collect::<Vec<_>>(),
            )
            .with("outcome", r.outcome)
            .with("stop_written", r.stop)
            .with("unreadable", r.unreadable)
            .with(
                "report",
                published.then(|| report(r.route, r.backend, &r.values)),
            )
            .with("clock_trace_bytes", r.clock_bytes.filter(|_| published))
    }

    fn idle(head: &str, outcome: &str, last: i64, unreadable: Option<&str>) -> Json {
        Json::object()
            .with("file", "docs/bench/e4/u22/idle-01.jsonl")
            .with("rule", "L36 (7)")
            .with("git_head", head)
            .with("git_dirty", false)
            .with("samples", 300)
            .with("last_unix_ms", last)
            .with("outcome", outcome)
            .with("unreadable", unreadable)
    }

    /// Three valid runs of every route, after a void attempt and a clean idle recording.
    fn valid_set() -> Vec<Run> {
        let mut runs = vec![void("night", 500, "foreign gpu 3.0539 %")];
        for (n, route) in ROUTES.into_iter().enumerate() {
            for k in 0..3 {
                runs.push(run(route, 10 * n as i64 + k));
            }
        }
        runs
    }

    fn judge_with(runs: &[Run], idle_rows: Vec<Json>) -> Gate {
        let rows: Vec<_> = runs.iter().map(row).collect();
        let records = Records::from([(
            GUARDED.into(),
            Json::object()
                .with("attempts", rows)
                .with("idle", idle_rows),
        )]);
        let mut g = Gate::default();
        gate(&mut g, &records);
        g
    }

    fn judge(runs: &[Run]) -> Gate {
        judge_with(runs, vec![idle("c0ffee", "clean", 100, None)])
    }

    fn missing(g: &Gate) -> Vec<String> {
        g.checks
            .iter()
            .filter(|c| c.get("pass") == Some(&Json::Null))
            .filter_map(|c| c.get("metric")?.as_str().map(str::to_owned))
            .collect()
    }

    #[test]
    fn u22_judges_every_line_of_every_route_on_the_first_three_valid_runs() {
        let mut runs = valid_set();
        // A later valid run, slower than every line, does not count.
        let mut late = run("night", 99);
        late.values.sky = 0.9;
        late.values.select = 900.;
        runs.push(late);
        let g = judge(&runs);
        assert_eq!(g.status(), "pass", "{:?}", missing(&g));
        let metric = |route: &str, line: &str| {
            format!("U22 {route} {line}, the largest of the first 3 valid guarded runs")
        };
        for (route, line, value) in [
            ("night", "sky_layer P99 in ms", 0.08),
            ("zoom", "galaxy ray march P99 in ms", 0.5),
            (
                "kiesel",
                "far_terrain P99 in ms over the frames that draw it",
                0.17,
            ),
            ("observer", "selection P99 in us", 320.),
            ("eclipse", "lighting eclipse delta P99 in ms", 0.3),
            ("transfer", "start-up in ms", 2200.),
        ] {
            assert_eq!(
                check(&g, &metric(route, line))
                    .get("value")
                    .and_then(Json::as_f64),
                Some(value),
                "{route} {line}"
            );
        }
        // Only night carries sky_layer, only zoom the galaxy line.
        assert!(
            !g.checks
                .iter()
                .any(|c| c.get("metric") == Some(&metric("kiesel", "sky_layer P99 in ms").into()))
        );
        assert!(!g.checks.iter().any(
            |c| c.get("metric") == Some(&metric("night", "galaxy ray march P99 in ms").into())
        ));
        // Every attempt is listed: the void one and the uncounted fourth run included.
        let listed = g
            .diagnostics
            .iter()
            .filter(|d| {
                d.get("metric")
                    .and_then(Json::as_str)
                    .is_some_and(|m| m.starts_with("U22 guarded attempt "))
            })
            .count();
        assert_eq!(listed, 26);
    }

    #[test]
    fn u22_fails_on_any_line_of_the_first_three_runs() {
        type Edit = fn(&mut Values);
        let edits: [(usize, Edit); 7] = [
            (14, |v| v.sky = 0.2501),
            (1, |v| v.far = 0.3001),
            (5, |v| v.select = 500.1),
            (17, |v| v.eclipse = 0.3501),
            (8, |v| v.cpu = 501.),
            (11, |v| v.galaxy = 0.61),
            (20, |v| v.overlay = 0.11),
        ];
        for (index, edit) in edits {
            let mut runs = valid_set();
            edit(&mut runs[index].values);
            assert_eq!(judge(&runs).status(), "fail", "run {index}");
        }
    }

    #[test]
    fn u22_counts_an_attempt_only_after_a_clean_idle_recording_of_its_commit() {
        let runs = valid_set();
        for (case, idle_rows) in [
            ("no idle recording", vec![]),
            ("another commit", vec![idle("beef", "clean", 100, None)]),
            (
                "after the first attempt",
                vec![idle("c0ffee", "clean", 600, None)],
            ),
            (
                "over 3 % foreign",
                vec![idle("c0ffee", "over_limit", 100, None)],
            ),
            (
                "a tool or project process",
                vec![idle("c0ffee", "repeat", 100, None)],
            ),
            (
                "fewer than 300 samples",
                vec![idle("c0ffee", "incomplete", 100, None)],
            ),
            (
                "unreadable",
                vec![idle("c0ffee", "clean", 100, Some("no idle header"))],
            ),
        ] {
            let g = judge_with(&runs, idle_rows);
            assert_eq!(g.status(), "not_measurable", "{case}");
            assert!(
                missing(&g)
                    .iter()
                    .any(|m| m.starts_with("a clean idle recording of c0ffee")),
                "{case}"
            );
        }
    }

    #[test]
    fn u22_needs_three_counted_runs_on_every_route() {
        let mut too_few = valid_set();
        too_few.remove(6);
        // DX12 runs are reported, never counted for the Vulkan lines.
        too_few.push(Run {
            backend: "dx12",
            ..run("thalassa", 90)
        });
        let mut newer = valid_set();
        newer.push(Run {
            head: "beef",
            ..run("night", 95)
        });
        let mut dirty = valid_set();
        dirty[3].dirty = true;
        let mut unreadable = valid_set();
        unreadable[2].unreadable = Some("the logged verdict disagrees with the recomputed one");
        let mut untraced = valid_set();
        untraced[24].clock_bytes = None;
        for (case, runs) in [
            ("two thalassa runs and a DX12 run", too_few),
            ("a newer code state", newer),
            ("an uncommitted tree", dirty),
            ("an unreadable log", unreadable),
            ("no clock trace", untraced),
            ("no attempts", Vec::new()),
        ] {
            assert_eq!(judge(&runs).status(), "not_measurable", "{case}");
        }
    }

    #[test]
    fn u22_far_terrain_without_a_drawing_frame_is_not_measurable() {
        let mut runs = valid_set();
        runs[4].values.far_frames = 0;
        let g = judge(&runs);
        assert_eq!(g.status(), "not_measurable");
        let metric = |line: &str| {
            format!("U22 thalassa {line}, the largest of the first 3 valid guarded runs")
        };
        let far = check(
            &g,
            &metric("far_terrain P99 in ms over the frames that draw it"),
        );
        assert_eq!(far.get("pass"), Some(&Json::Null));
        // The route's other lines stay judged.
        assert_eq!(
            check(&g, &metric("start-up in ms"))
                .get("pass")
                .and_then(Json::as_bool),
            Some(true)
        );
    }

    #[test]
    fn u22_lighting_groups_gate_the_frames_they_request() {
        // A route without eclipse frames carries no eclipse line.
        let mut runs = valid_set();
        for kiesel in &mut runs[1..=3] {
            kiesel.values.eclipse_frames = 0;
        }
        let g = judge(&runs);
        assert_eq!(g.status(), "pass");
        assert!(!g.checks.iter().any(|c| {
            c.get("metric")
                .and_then(Json::as_str)
                .is_some_and(|m| m.starts_with("U22 kiesel lighting eclipse"))
        }));
        // Requested in one run only: not measurable.
        let mut runs = valid_set();
        runs[1].values.eclipse_frames = 0;
        assert_eq!(judge(&runs).status(), "not_measurable");
        // A route frame in no group fails the frames_requested check.
        let reports: Vec<Json> = (0..3)
            .map(|k| {
                let mut v = values();
                v.frames = FRAMES + i64::from(k == 1);
                report("kiesel", "vulkan", &v)
            })
            .collect();
        let refs: Vec<&Json> = reports.iter().collect();
        let mut g = Gate::default();
        judge_route(&mut g, "kiesel", &refs);
        let metric =
            "U22 kiesel: every route frame in a lighting group (frames_requested) in each run";
        assert_eq!(
            check(&g, metric).get("pass").and_then(Json::as_bool),
            Some(false)
        );
    }

    #[test]
    fn u22_counts_no_attempt_after_a_stop_file() {
        // Three void attempts with only GPU findings: the third wrote the stop file. Valid runs
        // started after it under the same rule are not counted.
        let mut runs = valid_set();
        let mut stop = void("night", 600, "foreign gpu 3.2 %");
        stop.stop = true;
        runs.insert(1, void("night", 550, "foreign gpu 3.1 %"));
        runs.insert(2, stop);
        for r in runs.iter_mut().skip(3) {
            r.started += 1_000;
        }
        let g = judge(&runs);
        assert_eq!(g.status(), "not_measurable");
        let diag = g
            .diagnostics
            .iter()
            .find(|d| {
                d.get("metric").and_then(Json::as_str)
                    == Some("U22 guarded attempt docs/bench/e4/u22/kiesel-0.guard/attempt-01.jsonl")
            })
            .unwrap();
        assert!(
            diag.at("value.not_counted")
                .and_then(Json::as_str)
                .is_some_and(|w| w.starts_with("started after the stop file")),
            "{}",
            diag.render()
        );
        assert_eq!(
            g.diagnostics
                .iter()
                .find(|d| d.get("metric").and_then(Json::as_str)
                    == Some(
                        "U22 guarded attempts: most void attempts in a row with only GPU findings"
                    ))
                .and_then(|d| d.get("value")?.as_i64()),
            Some(3)
        );
        // A void attempt of the process clause neither counts toward the three nor resets them.
        let process = void("night", 560, "tool cargo (pid 7)");
        assert!(!Attempt::new(&row(&process)).gpu_void());
    }

    #[test]
    fn u22_rule_versions_are_entered_in_the_contract() {
        for (rule, limit) in RULES {
            assert!(
                super::super::CONTRACT.contains(&format!("rule `{rule}`")),
                "{rule}"
            );
            assert_eq!(limit, 30_000);
        }
    }

    #[test]
    fn u22_arm_gates_vram_and_records_the_unguarded_times() {
        // Unguarded route reports far over every time line: records only (L36 (10), (11)).
        let slow = Values {
            sky: 0.985,
            overlay: 0.2,
            far: 0.33,
            cpu: 760.,
            select: 1233.,
            startup: 3500.,
            galaxy: 0.74,
            unocculted: 2.73,
            eclipse: 1.89,
            ..values()
        };
        let unguarded = |vram: f64| {
            Records::from_iter(ROUTES.map(|route| {
                let j =
                    report(route, "vulkan", &slow).with("vram", Json::object().with("total", vram));
                (format!("e4-{route}"), j)
            }))
        };
        let g = super::super::gate(22, &unguarded(339_561_536.), &[]);
        assert!(!g.failed, "an unguarded time line is gated");
        let records = g
            .diagnostics
            .iter()
            .filter(|d| {
                d.get("note")
                    .and_then(Json::as_str)
                    .is_some_and(|n| n.starts_with("unguarded acceptance run, a record"))
            })
            .count();
        assert_eq!(records, 8 * 11 + 1);
        assert_eq!(
            check(&g, "night.vram.total")
                .get("pass")
                .and_then(Json::as_bool),
            Some(true)
        );
        assert!(super::super::gate(22, &unguarded(3e9), &[]).failed);
    }

    #[test]
    fn u22_gates_the_far_body_of_the_resources_pose() {
        let metric = "U22 resources pose draws a far body (far_terrain_drawn)";
        for drawn in [Json::Bool(true), Json::Bool(false), Json::Null] {
            let resources = Json::object().with("far_terrain_drawn", drawn.clone());
            let records = Records::from([("inspection-resources".into(), resources)]);
            let g = super::super::gate(22, &records, &[]);
            assert_eq!(
                check(&g, metric).get("pass").and_then(Json::as_bool),
                drawn.as_bool()
            );
            // Everything else is absent here: only a pose without its far body fails.
            assert_eq!(g.failed, drawn == Json::Bool(false));
        }
    }

    /// The fixture with its result record naming `report` and `trace` (SHA-256 and size).
    fn bound(report: &str, trace: &str) -> String {
        let result = format!(
            r#"{{"kind":"result","outcome":"published","report":"docs/bench/e4/u22/night-1.json","report_sha256":"{}","report_bytes":{},"clock_trace":"docs/bench/e4/u22/night-1-gpu.csv","clock_trace_sha256":"{}","clock_trace_bytes":{},"void_count":0,"count_change":"reset"}}"#,
            sha256(report.as_bytes()),
            report.len(),
            sha256(trace.as_bytes()),
            trace.len()
        );
        FIXTURE
            .lines()
            .map(|l| {
                if l.contains(r#""kind":"result""#) {
                    result.clone()
                } else {
                    l.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256(&[b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn the_1_s_sampling_is_enforced_with_the_leads_tolerance() {
        // Window sample 10 of the fixture lies at ...012000, 1 s after sample 9.
        let shifted = |ms: i64| {
            FIXTURE.replacen(
                r#""unix_ms":1796600012000"#,
                &format!(r#""unix_ms":{}"#, 1_796_600_012_000 + ms),
                1,
            )
        };
        assert_eq!(unreadable(&shifted(500)), None, "1.5 s apart");
        for (case, text) in [
            ("1.501 s apart", shifted(501)),
            ("not after the previous sample", shifted(-1000)),
            (
                "created before the last window sample",
                FIXTURE.replace(
                    r#""created_unix_ms":1796600032004,"waited_s""#,
                    r#""created_unix_ms":1796600030999,"waited_s""#,
                ),
            ),
        ] {
            let why = unreadable(&text).unwrap_or_else(|| panic!("{case}: read as readable"));
            assert!(why.contains("1 s sampling"), "{case}: {why}");
        }
    }

    #[test]
    fn a_published_report_is_bound_to_its_attempt() {
        let engine = std::env::temp_dir().join(format!(
            "cp-u22-bound-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = engine.join(GUARDED_DIR);
        let guard = folder.join("night-1.guard");
        std::fs::create_dir_all(&guard).unwrap();
        let inside = Values {
            stamp0: 1_796_600_032_014,
            ..values()
        };
        let read = |report: &str, written: &str, trace: &str, logged_trace: &str| {
            std::fs::write(folder.join("night-1.json"), written).unwrap();
            std::fs::write(folder.join("night-1-gpu.csv"), trace).unwrap();
            std::fs::write(guard.join("attempt-01.jsonl"), bound(report, logged_trace)).unwrap();
            let loaded = load(&engine);
            array(&loaded, "attempts")[0]
                .get("unreadable")
                .and_then(Json::as_str)
                .map(str::to_owned)
        };
        let good = report("night", "vulkan", &inside).render();
        assert_eq!(read(&good, &good, "t\n", "t\n"), None);
        // A report changed after the attempt logged it, or another clock trace.
        let changed = good.replacen("0.08", "0.07", 1);
        assert!(read(&good, &changed, "t\n", "t\n").is_some_and(|w| w.contains("report")));
        assert!(read(&good, &good, "u\n", "t\n").is_some_and(|w| w.contains("clock trace")));
        // A frame submitted before the bench was created, or after the closing sample.
        for stamp0 in [1_796_600_031_000, 1_796_600_033_000] {
            let outside = report("night", "vulkan", &Values { stamp0, ..values() }).render();
            assert!(
                read(&outside, &outside, "t\n", "t\n")
                    .is_some_and(|w| w.contains("submission stamp")),
                "{stamp0}"
            );
        }
        std::fs::remove_dir_all(&engine).unwrap();
    }

    #[test]
    fn a_log_aborted_before_its_window_does_not_move_the_first_attempt() {
        // A header-only log of the same commit, started before the idle recording ended (its time
        // from the header) or without any time, aborted before its first sample.
        let mut runs = valid_set();
        for started in [50, i64::MIN] {
            runs.push(Run {
                verdict: "",
                outcome: "aborted",
                samples: 0,
                started,
                unreadable: Some("aborted before its verdict"),
                log: format!("docs/bench/e4/u22/night-x{started}.guard/attempt-01.jsonl"),
                ..run("night", 0)
            });
        }
        let g = judge(&runs);
        assert_eq!(g.status(), "pass", "{:?}", missing(&g));
    }

    #[test]
    fn dx12_attempts_on_another_commit_do_not_set_the_code_state() {
        let mut runs = valid_set();
        runs.push(Run {
            backend: "dx12",
            head: "beef",
            ..run("night", 95)
        });
        let g = judge(&runs);
        assert_eq!(g.status(), "pass", "{:?}", missing(&g));
        // A later Vulkan attempt of a U22 route on another commit does.
        runs.push(Run {
            head: "beef",
            ..run("kiesel", 96)
        });
        assert_eq!(judge(&runs).status(), "not_measurable");
    }

    #[test]
    fn guard_logs_load_with_their_published_report_and_the_idle_recordings() {
        let engine = std::env::temp_dir().join(format!(
            "cp-u22-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = engine.join(GUARDED_DIR);
        let guard = folder.join("night-1.guard");
        std::fs::create_dir_all(&guard).unwrap();
        // The route's frames were submitted between the bench's creation and the closing sample.
        let published = report(
            "night",
            "vulkan",
            &Values {
                stamp0: 1_796_600_032_014,
                ..values()
            },
        )
        .render();
        let trace = "t, P0\n";
        std::fs::write(folder.join("night-1.json"), &published).unwrap();
        std::fs::write(folder.join("night-1-gpu.csv"), trace).unwrap();
        std::fs::write(guard.join("attempt-01.jsonl"), bound(&published, trace)).unwrap();
        // An idle recording as idle.ps1 writes it: 300 samples of csrss and dwm.
        let sample = |k: i64| {
            format!(
                r#"{{"kind":"sample","phase":"idle","time":"t","unix_ms":{},"bench_pid":null,"processes":[],"gpu":[[4,"System",0.0293,{{"Copy":0.0293}},{{"Copy":"foreign"}}],[8204,"csrss",0.8,{{"3D":0.8}},"foreign"],[23328,"dwm",0.6,{{"3D":0.6}},"compositor"]],"findings":[]}}"#,
                1_796_590_000_000 + 1000 * k
            )
        };
        let mut idle_lines = vec![
            r#"{"kind":"idle","rule":"L36 (7)","seconds":300,"git_head":"c0ffee0000000000000000000000000000000000","git_dirty":false}"#.to_owned(),
        ];
        idle_lines.extend((0..300).map(sample));
        idle_lines.push(r#"{"kind":"summary","rule":"L36 (7)","outcome":"clean"}"#.into());
        std::fs::write(folder.join("idle-01.jsonl"), idle_lines.join("\n")).unwrap();
        let loaded = load(&engine);
        let attempts = array(&loaded, "attempts");
        let [attempt] = attempts else {
            panic!("{} attempts", attempts.len())
        };
        assert_eq!(
            attempt.get("log").and_then(Json::as_str),
            Some("docs/bench/e4/u22/night-1.guard/attempt-01.jsonl")
        );
        assert_eq!(attempt.get("unreadable"), Some(&Json::Null));
        assert_eq!(
            attempt.get("clock_trace_bytes").and_then(Json::as_i64),
            Some(6)
        );
        assert_eq!(
            attempt
                .at("report.universe.gpu_ms.sky_layer.p99_all")
                .and_then(Json::as_f64),
            Some(0.08)
        );
        let a = Attempt::new(attempt);
        assert_eq!(
            a.not_counted("c0ffee0000000000000000000000000000000000"),
            None
        );
        assert!(a.traced());
        let idle_rows = array(&loaded, "idle");
        let [recording] = idle_rows else {
            panic!("{} idle recordings", idle_rows.len())
        };
        assert_eq!(
            recording.get("outcome").and_then(Json::as_str),
            Some("clean")
        );
        assert_eq!(
            recording.get("file").and_then(Json::as_str),
            Some("docs/bench/e4/u22/idle-01.jsonl")
        );
        assert!(Idle::new(recording).clears(
            "c0ffee0000000000000000000000000000000000",
            1_796_600_000_000
        ));
        // csrss above 3 % in one sample makes the recording over the limit; a tool repeats it.
        let over = idle_lines.join("\n").replacen(
            r#"[8204,"csrss",0.8,{"3D":0.8},"foreign"],[23328,"dwm",0.6,{"3D":0.6},"compositor"]],"findings":[]"#,
            r#"[8204,"csrss",16.4476,{"3D":16.4476},"foreign"],[23328,"dwm",0.6,{"3D":0.6},"compositor"]],"findings":["foreign gpu 16.4769 %"]"#,
            1,
        ).replace(r#""outcome":"clean""#, r#""outcome":"over_limit""#);
        assert_eq!(
            read_idle(&over).get("outcome").and_then(Json::as_str),
            Some("over_limit")
        );
        let tool = idle_lines
            .join("\n")
            .replacen(
                r#""processes":[],"#,
                r#""processes":[[7,"cargo",null,"tool"]],"#,
                1,
            )
            .replacen(
                r#""findings":[]"#,
                r#""findings":["tool cargo (pid 7)"]"#,
                1,
            )
            .replace(r#""outcome":"clean""#, r#""outcome":"repeat""#);
        assert_eq!(
            read_idle(&tool).get("outcome").and_then(Json::as_str),
            Some("repeat")
        );
        // A summary that disagrees with the samples makes the recording unreadable.
        let wrong = idle_lines
            .join("\n")
            .replace(r#""outcome":"clean""#, r#""outcome":"over_limit""#);
        assert!(
            read_idle(&wrong)
                .get("unreadable")
                .and_then(Json::as_str)
                .is_some()
        );
        std::fs::remove_dir_all(&engine).unwrap();
    }
}
