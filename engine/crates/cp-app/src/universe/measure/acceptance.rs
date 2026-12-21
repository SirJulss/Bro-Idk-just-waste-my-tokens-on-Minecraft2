//! Run the §9 suites and evaluate their recorded evidence. Missing observations cannot pass.
use super::{Setup, bench, failure, instruments, probe};
use crate::{
    Failure,
    content_check::Pack,
    json::Json,
    universe::{RouteName, options::ProbeName},
    write_file,
};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

mod evaluate;
pub use evaluate::evaluate;
pub(super) use evaluate::with_conditions;
type Records = BTreeMap<String, Json>;
const E3_BASELINE: &str = "d4f65059";
const ROUTES: [RouteName; 8] = [
    RouteName::Kiesel,
    RouteName::Thalassa,
    RouteName::Transfer,
    RouteName::Zoom,
    RouteName::Telescope,
    RouteName::Observer,
    RouteName::Night,
    RouteName::Eclipse,
];
fn engine() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Evaluate saved E5 budgets and the paired E4 controls. Never launches a replay.
///
/// # Errors
/// The report cannot be written, or at least one required timing is missing or fails.
pub fn e5_guarded(out: &mut dyn Write) -> Result<(), Failure> {
    let root = engine();
    let report = evaluate::read_e5(&root).map_err(failure)?;
    let path = root.join("docs/bench/e5/g2.json");
    write_file(&path, super::encode::report(&report).as_bytes())?;
    writeln!(out, "{}", path.display()).map_err(failure)?;
    if report.get("all_pass") != Some(&Json::Bool(true)) {
        return Err(failure(
            "G2 or the guarded G6 checks failed or are incomplete. See g2.json",
        ));
    }
    Ok(())
}
fn read(path: &Path) -> Result<Json, Failure> {
    let s =
        std::fs::read_to_string(path).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    Json::parse(s.trim_start_matches('\u{feff}')).map_err(failure)
}
fn suite(dir: &Path, gate: &str) -> Result<Json, Failure> {
    let script = engine().join("crates/cp-app/src/universe/measure/test-gates.ps1");
    let path = dir.join(if gate == "e3" {
        "e3-tests.json".into()
    } else {
        format!("u{gate}-tests.json")
    });
    let status = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-Gate")
        .arg(gate)
        .arg("-OutputFile")
        .arg(&path)
        .current_dir(engine())
        .env("CP_E4_ACCEPTANCE_ACTIVE", "1")
        .env("CARGO_NET_OFFLINE", "true")
        .status()
        .map_err(failure)?;
    if !status.success() {
        return Err(failure(format!("U{gate} runner exited {status}")));
    }
    read(&path)
}
fn e3(dir: &Path) -> Result<Json, Failure> {
    let path = dir.join("e3/acceptance.json");
    let status = Command::new(std::env::current_exe().map_err(failure)?)
        .current_dir(engine())
        .args(["bench", "--scene", "cube", "--acceptance", "--out"])
        .arg(&path)
        .status()
        .map_err(failure)?;
    if !status.success() {
        return Err(failure(format!("E3 suite exited {status}")));
    }
    read(&path)
}
fn record(
    dir: &Path,
    key: &str,
    reuse: bool,
    f: impl FnOnce() -> Result<Json, Failure>,
    data: &mut Records,
) -> Result<(), Failure> {
    let path = dir.join(format!("{key}.json"));
    let refresh = std::env::var("CP_E4_REFRESH_REPORTS").unwrap_or_default();
    let value = if reuse && path.is_file() && !refresh.split(',').any(|name| name == key) {
        read(&path)?
    } else {
        log::info!("E4 acceptance: {key}");
        let j = f().unwrap_or_else(|e| Json::object().with("error", e.to_string()));
        write_file(&path, super::encode::report(&j).as_bytes())?;
        j
    };
    data.insert(key.to_owned(), value);
    Ok(())
}
/// Where the evidence for `pack` lies: the frozen pack's in E4's own folder, so that a run on the
/// live pack never overwrites or reuses it.
fn evidence(pack: Pack) -> PathBuf {
    engine().join(match pack {
        Pack::Frozen => "docs/bench/e4",
        Pack::Live => "docs/bench/e4-live",
    })
}
/// Measures and judges every E4 gate on `pack`. The test suites among them choose their packs
/// themselves, whatever `pack` says.
pub(super) fn run(pack: Pack, out: &mut dyn Write) -> Result<(), Failure> {
    if cfg!(debug_assertions) {
        return Err(failure("universe acceptance requires the release build"));
    }
    if std::env::var_os("CP_E4_ACCEPTANCE_ACTIVE").is_some() {
        return Err(failure("nested acceptance invocation"));
    }
    let dir = evidence(pack)
        .canonicalize()
        .or_else(|_| {
            let dir = evidence(pack);
            std::fs::create_dir_all(&dir)?;
            dir.canonicalize()
        })
        .map_err(failure)?;
    let setup = Setup {
        settings: None,
        pack,
    };
    let named = |report: Json| report.with("pack", pack.id());
    let evaluate_only =
        std::env::var_os("CP_E4_EVALUATE_REPORTS").as_deref() == Some(std::ffi::OsStr::new("1"));
    if evaluate_only {
        let mut data = Records::new();
        for entry in std::fs::read_dir(&dir).map_err(failure)? {
            let path = entry.map_err(failure)?.path();
            if path.extension().and_then(|v| v.to_str()) == Some("json")
                && let Some(key) = path.file_stem().and_then(|k| k.to_str())
                && key != "acceptance"
            {
                data.insert(key.to_owned(), read(&path)?);
            }
        }
        return finish(out, &dir, data, true, pack);
    }
    let reuse =
        std::env::var_os("CP_E4_REUSE_REPORTS").as_deref() == Some(std::ffi::OsStr::new("1"));
    let mut data = Records::new();
    for gate in (1..=10).chain([12, 14, 23, 24]) {
        record(
            &dir,
            &format!("u{gate}-tests"),
            reuse,
            || suite(&dir, &gate.to_string()),
            &mut data,
        )?;
    }
    record(
        &dir,
        "naked-eye-catalogue",
        reuse,
        || {
            let stars = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED)
                .observed_sky(
                    &cp_universe::HOME_POSITION,
                    6.5,
                    &cp_universe::ColorLut::new(),
                );
            Ok(Json::object()
                .with("magnitude_limit", 6.5)
                .with("count", stars.len()))
        },
        &mut data,
    )?;
    for r in ROUTES {
        let name = format!("{r:?}").to_lowercase();
        record(
            &dir,
            &format!("e4-{name}"),
            reuse,
            || bench::with_setup(r, false, None, setup).map(named),
            &mut data,
        )?;
        if matches!(
            r,
            RouteName::Kiesel | RouteName::Thalassa | RouteName::Transfer
        ) {
            record(
                &dir,
                &format!("e4-{name}-check"),
                reuse,
                || bench::with_setup(r, true, None, setup).map(named),
                &mut data,
            )?;
        }
    }
    let holes = probe::holes(|r| {
        let key = format!("e4-{r:?}-check").to_lowercase();
        data.get(&key)
            .and_then(|j| j.get("checks"))
            .cloned()
            .ok_or_else(|| failure(format!("missing validated readbacks in {key}")))
    });
    record(&dir, "probe-holes", false, || holes.map(named), &mut data)?;
    for probe in [
        ProbeName::Positions,
        ProbeName::Phases,
        ProbeName::Eclipse,
        ProbeName::Handover,
        ProbeName::Shimmer,
        ProbeName::Switch,
    ] {
        record(
            &dir,
            &format!("probe-{probe:?}").to_lowercase(),
            reuse,
            || probe::with_setup(probe, setup).map(named),
            &mut data,
        )?;
    }
    for (name, f) in [
        (
            "transfer",
            instruments::transfer as fn(Setup) -> Result<Json, Failure>,
        ),
        ("zoom", instruments::zoom),
        ("telescope", instruments::telescope),
        ("observer", instruments::observer),
        ("resources", instruments::resources),
    ] {
        record(
            &dir,
            &format!("inspection-{name}"),
            reuse,
            || f(setup).map(named),
            &mut data,
        )?;
    }
    record(&dir, "u11-tests", reuse, || suite(&dir, "11"), &mut data)?;
    record(&dir, "e3-tests", reuse, || suite(&dir, "e3"), &mut data)?;
    record(&dir, "e3-acceptance", reuse, || e3(&dir), &mut data)?;
    record(&dir, "u26-tests", reuse, || suite(&dir, "26"), &mut data)?;
    if let Ok(j) = read(&dir.join("beauty-scores.json")) {
        data.insert("beauty-scores".into(), j);
    }
    finish(out, &dir, data, reuse, pack)
}

fn finish(
    out: &mut dyn Write,
    dir: &Path,
    mut data: Records,
    reuse: bool,
    pack: Pack,
) -> Result<(), Failure> {
    let baseline = engine().join("target/u11-baseline/a-gates");
    for (key, name) in [
        ("e3-baseline", "acceptance.json"),
        ("e3-baseline-tests", "external.json"),
    ] {
        let report = read(&baseline.join(name))
            .unwrap_or_else(|e| Json::object().with("error", e.to_string()));
        data.insert(key.into(), report);
    }
    // The full reference route fixes the frame count and GPU configuration of
    // each optional interleaved timing repeat (L15).
    for route in ["flight", "flight-hiz", "descent", "lowpass"] {
        let pair = baseline.join("paired").join(route).join("paired.json");
        if pair.is_file() {
            for (key, path) in [
                (
                    format!("e3-pair-{route}-reference"),
                    baseline.join(format!("e3-{route}.json")),
                ),
                (format!("e3-pair-{route}"), pair),
            ] {
                let report =
                    read(&path).unwrap_or_else(|e| Json::object().with("error", e.to_string()));
                data.insert(key, report);
            }
        }
    }
    // U22's guarded runs: every attempt's guard log and the idle recordings (L36 (7)–(11)).
    data.insert(evaluate::GUARDED.into(), evaluate::load_guarded(&engine()));
    let report = evaluate(&data)
        .with("reused_existing_reports", reuse)
        .with("pack", pack.id());
    let path = dir.join("acceptance.json");
    write_file(&path, super::encode::report(&report).as_bytes())?;
    writeln!(out, "{}", path.display()).map_err(failure)?;
    if report.at("all_pass").and_then(Json::as_bool) != Some(true) {
        return Err(failure(
            "E4 acceptance has failed or unmeasured gates; see acceptance.json",
        ));
    }
    Ok(())
}
