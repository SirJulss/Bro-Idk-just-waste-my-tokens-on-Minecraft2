//! Reuse U22 guard recomputation and keep the extra command and binary binding for G2.
use super::{
    super::{attempt_log, relative},
    Attempt, BACKEND, DIR, Json, Kind, Path, Presets, ROUTES, array,
};
use crate::content_check::Pack;
use crate::settings::ScalePolicy;
use crate::universe::options::{
    E4Args, E5Command, E5Route, E5Settings, ParsedUniverse, UniverseArgs, parse_with_settings,
};
use std::ffi::OsString;

pub(super) fn hex(value: &str, n: usize) -> bool {
    value.len() == n && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn unique(j: &Json) -> bool {
    match j {
        Json::Object(fields) => {
            let mut keys = std::collections::BTreeSet::new();
            fields.iter().all(|(k, v)| keys.insert(k) && unique(v))
        }
        Json::Array(items) => items.iter().all(unique),
        _ => true,
    }
}

pub(super) fn attempt(engine: &Path, log: &Path) -> Json {
    let source = std::fs::read_to_string(log);
    let loaded = source
        .as_deref()
        .ok()
        .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
        .and_then(|first| Json::parse(first.trim_start_matches('\u{feff}')).ok());
    let header = loaded.unwrap_or(Json::Null);
    let invalid = |why: &str| {
        Json::object()
            .with("unreadable", why)
            .with("log", relative(engine, log))
            .with("header", header.clone())
            .with(
                "backend",
                header.get("backend").cloned().unwrap_or(Json::Null),
            )
    };
    if !unique(&header) {
        return invalid("duplicate keys in attempt header");
    }
    // U22 accepts mapped fallback paths. Here the exact paths of both
    // products must remain within the guarded input directory.
    if let Ok(text) = source
        && let Some(last) = text.lines().rev().find(|s| !s.trim().is_empty())
        && let Ok(result) = Json::parse(last)
        && result.get("outcome").and_then(Json::as_str) == Some("published")
    {
        if !unique(&result) {
            return invalid("duplicate keys in result");
        }
        for key in ["report", "clock_trace"] {
            let Some(name) = result.get(key).and_then(Json::as_str) else {
                return invalid("missing output path");
            };
            let path = Path::new(name);
            if header.get(key) != result.get(key)
                || !path.starts_with(DIR)
                || !path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return invalid("invalid or inconsistent output path");
            }
            if key == "report"
                && log.parent() != Some(engine.join(path).with_extension("guard").as_path())
            {
                return invalid("report and guard must be siblings");
            }
            if let Ok(canonical) = engine.join(path).canonicalize()
                && !engine
                    .join(DIR)
                    .canonicalize()
                    .is_ok_and(|base| canonical.starts_with(base))
            {
                return invalid("guard product escapes the input directory");
            }
        }
    }
    attempt_log(engine, log).with("header", header)
}

fn command(header: &Json, kind: Kind, route: &str) -> bool {
    let Some(mut args) = array(header, "arguments")
        .iter()
        .map(|arg| arg.as_str().map(OsString::from))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if args.first().and_then(|s| s.to_str()) != Some("universe")
        || args.last().and_then(|s| s.to_str()) != Some("--out")
    {
        return false;
    }
    // gpu-run.ps1 appends a random path after logging the driver's arguments.
    args.push("capture.part".into());
    match parse_with_settings(args.into_iter().skip(1)) {
        Ok(ParsedUniverse::E4(E4Args {
            command:
                UniverseArgs::Bench {
                    route: r,
                    check: false,
                    frames: None,
                    ..
                },
            ..
        })) => kind == Kind::Control && E5Route::Existing(r).id() == route,
        Ok(ParsedUniverse::E5(args)) => {
            // Only the game's own content counts as evidence for its speed.
            let live = args.pack() == Pack::Live;
            let E5Command::Bench {
                route: r,
                check: false,
                frames: None,
                ..
            } = args.command
            else {
                return false;
            };
            live && kind != Kind::Control
                && args.scale == ScalePolicy::Native
                && r.id() == route
                && match args.settings {
                    E5Settings::Default => kind == Kind::High,
                    E5Settings::Tier(tier) => tier.id() == kind.id(),
                    E5Settings::File(_) => true, // Full effective settings verified by Presets.
                }
        }
        _ => false,
    }
}

type Evidence<'a> = (Kind, &'a str, &'a Json, (&'a str, i64));
pub(super) fn eligible<'a>(
    a: &Attempt<'a>,
    presets: &Presets,
    state: Option<&str>,
) -> Result<Evidence<'a>, String> {
    if let Some(reason) = a.unreadable() {
        return Err(format!("unreadable: {reason}"));
    }
    if a.verdict != Some("valid") || a.outcome != Some("published") {
        return Err("not a valid published run".into());
    }
    if state.is_none() || a.head != state || a.dirty != Some(false) {
        return Err("not the clean submitted code state with a preceding idle recording".into());
    }
    let header = a.row.get("header").ok_or("no attempt header")?;
    let report = a.report.ok_or("no report")?;
    let text = |field| report.at(field).and_then(Json::as_str);
    let route = text("route").ok_or("no route")?;
    let kind = presets
        .classify(report)
        .ok_or("settings or renderer mismatch")?;
    let hash = header
        .get("executable_sha256")
        .and_then(Json::as_str)
        .filter(|s| hex(s, 64))
        .ok_or("no executable SHA-256")?;
    let size = header
        .get("executable_bytes")
        .and_then(Json::as_i64)
        .filter(|n| *n > 0)
        .ok_or("no executable size")?;
    let number = |field| report.at(field).and_then(Json::as_i64);
    if !unique(report)
        || (!ROUTES.contains(&route) && !matches!(route, "forest" | "orbit"))
        || header.get("report_on_stdout") != Some(&Json::Bool(false))
        || !header
            .at("lock.taken_unix_ms")
            .and_then(Json::as_i64)
            .is_some_and(|t| t > 0 && t <= a.started)
        || !command(header, kind, route)
        || a.backend != Some(BACKEND)
        || header.get("backend").and_then(Json::as_str) != Some(BACKEND)
        || text("adapter.backend") != Some(BACKEND)
        || number("schema") != Some(3)
        || text("mode") != Some("route")
        || text("build") != Some("release")
        || text("tool") != Some("cpe universe bench")
        || text("scene") != Some("universe")
        || report.get("complete_route") != Some(&Json::Bool(true))
        || number("config.frame_hz") != Some(60)
        || number("resolution.0") != Some(1920)
        || number("resolution.1") != Some(1080)
        || report.get("temporal_aa") != Some(&Json::Bool(true))
    {
        return Err(
            "expected a full paced Vulkan release run of the stated route and profile".into(),
        );
    }
    if !a.traced()
        || !array(report, "universe.frame_submit_unix_ms")
            .windows(2)
            .all(|pair| pair[0].as_i64() <= pair[1].as_i64())
    {
        return Err("missing clock trace or invalid frame stamps".into());
    }
    if kind != Kind::Control && report.at("universe.gpu_ms.lighting_delta") != Some(&Json::Null) {
        return Err("embedded lighting control on an E5 capture".into());
    }
    Ok((kind, route, report, (hash, size)))
}
