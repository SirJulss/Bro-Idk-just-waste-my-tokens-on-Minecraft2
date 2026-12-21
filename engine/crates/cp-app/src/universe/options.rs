//! CLI options for the universe viewer and measurements.
use crate::{
    cli::{Subcommand, UsageError},
    content_check::Pack,
    settings::ScalePolicy,
};
use cp_core::time::Tick;
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

mod e5;
pub use e5::{
    E4Args, E5Args, E5Command, E5Instrument, E5Interface, E5Probe, E5Route, E5Settings, E5Shot,
    E5ShotSource, LandView, ParsedUniverse, TreeLeaves, TreeLight, TreeSolo,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteName {
    Kiesel,
    Thalassa,
    Transfer,
    Telescope,
    Zoom,
    Night,
    Eclipse,
    Observer,
    /// E5-only playback names. The E4 entry point rejects both.
    Forest,
    Orbit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialView {
    Eye,
    Map,
    Telescope,
}
#[derive(Clone, Debug, PartialEq)]
pub enum ShotSource {
    Camera(usize),
    Route { route: RouteName, time_s: f64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeName {
    Positions,
    Phases,
    Eclipse,
    Handover,
    Shimmer,
    Switch,
    Holes,
}
#[derive(Clone, Debug, PartialEq)]
pub enum UniverseArgs {
    Run {
        route: Option<RouteName>,
        warp: u32,
        start_tick: Option<Tick>,
        view: InitialView,
    },
    Shot {
        source: ShotSource,
        out: PathBuf,
    },
    Tour {
        bodies: Option<Vec<String>>,
        out: PathBuf,
    },
    TourHelp,
    Bench {
        route: RouteName,
        check: bool,
        frames: Option<u32>,
        out: PathBuf,
    },
    Acceptance,
    Probe(ProbeName),
}
fn err(message: impl Into<String>) -> UsageError {
    UsageError {
        command: Some(Subcommand::Universe),
        message: message.into(),
    }
}

fn tour(mut args: impl Iterator<Item = OsString>) -> Result<UniverseArgs, UsageError> {
    let mut keys = None;
    let mut dir = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            if keys.is_none() && dir.is_none() && args.next().is_none() {
                return Ok(UniverseArgs::TourHelp);
            }
            return Err(err("use tour --help on its own"));
        }
        let token = arg.to_str().ok_or_else(|| err("invalid tour option"))?;
        let (flag, inline) = token
            .split_once('=')
            .map_or((token, None), |(f, v)| (f, Some(v)));
        let slot = match flag {
            "--bodies" => &mut keys,
            "--out" => &mut dir,
            _ => return Err(err(format!("unknown tour option {flag}"))),
        };
        if slot.is_some() {
            return Err(err(format!("duplicate {flag}")));
        }
        *slot = Some(
            inline
                .map(OsString::from)
                .or_else(|| args.next())
                .filter(|s| {
                    !s.to_string_lossy().trim().is_empty()
                        && !s.as_encoded_bytes().starts_with(b"-")
                })
                .ok_or_else(|| err(format!("expected a value for {flag}")))?,
        );
    }
    let bodies = keys
        .map(|s| {
            let s = s.into_string().map_err(|_| err("invalid body key"))?;
            let keys: Vec<_> = s.split(',').map(|k| k.trim().to_owned()).collect();
            if keys.iter().any(|k| k.is_empty() || k.starts_with('-')) {
                return Err(err("expected a comma-separated list of body keys"));
            }
            let sys = super::tour::home_system().map_err(|e| err(e.to_string()))?;
            super::tour::selection(&sys, Some(&keys)).map_err(|e| err(e.to_string()))?;
            Ok(keys)
        })
        .transpose()?;
    let out = dir.map(PathBuf::from).unwrap_or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .expect("crate inside engine/crates")
            .join("tour")
    });
    Ok(UniverseArgs::Tour { bodies, out })
}

/// The E4 entry point. Callers must opt in to handling the settings before
/// accepting E5 commands, even when the camera also exists in E4.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<UniverseArgs, UsageError> {
    match parse_with_settings(args)? {
        ParsedUniverse::E4(E4Args {
            command,
            pack_set: None,
        }) => Ok(command),
        ParsedUniverse::E4(_) => Err(err("--pack-set requires a pack-aware caller")),
        ParsedUniverse::E5(_) => Err(err("--e5 requires a settings-aware caller")),
    }
}

type Flags = BTreeMap<String, OsString>;

// Keep paths as OS strings. Only a shot may take a name directly after --e5.
fn read_flags(args: impl Iterator<Item = OsString>, shot: bool) -> Result<Flags, UsageError> {
    let mut args = args.peekable();
    let mut flags = Flags::new();
    while let Some(arg) = args.next() {
        let token = arg.to_str().ok_or_else(|| err("invalid flag"))?;
        let (flag, inline) = token
            .split_once('=')
            .map_or((token, None), |(f, v)| (f, Some(OsString::from(v))));
        if flags.contains_key(flag) {
            return Err(err(format!("duplicate {flag}")));
        }
        let value = match flag {
            "--e5" if shot => {
                inline.or_else(|| args.next_if(|s| !s.as_encoded_bytes().starts_with(b"-")))
            }
            "--e5" | "--check" | "--acceptance" | "--guarded" | "--no-leaves" | "--leaf-blocks" => {
                if inline.is_some() {
                    return Err(err(format!("{flag} takes no value")));
                }
                None
            }
            "--out" | "--time" | "--frames" | "--route" | "--camera" | "--start-tick"
            | "--warp" | "--view" | "--tier" | "--settings" | "--scale" | "--pack-set"
            | "--species" | "--template" | "--distance" | "--angle" | "--light" => Some(
                inline
                    .or_else(|| args.next())
                    .ok_or_else(|| err(format!("missing value for {flag}")))?,
            ),
            _ => return Err(err(format!("unknown flag {flag}"))),
        };
        // E4 accepts a single leading dash in paths. Never swallow a flag
        // (including the short help flag) as the preceding option's value.
        if value.as_ref().is_some_and(|s| {
            let bytes = s.as_encoded_bytes();
            s.to_string_lossy().trim().is_empty()
                || bytes == b"-h"
                || bytes.starts_with(b"--")
                || (!matches!(flag, "--out" | "--settings" | "--angle") && bytes.starts_with(b"-"))
        }) {
            return Err(err(format!("missing value for {flag}")));
        }
        flags.insert(flag.to_owned(), value.unwrap_or_default());
    }
    Ok(flags)
}

fn string(s: OsString) -> Result<String, UsageError> {
    s.into_string().map_err(|_| err("invalid UTF-8 argument"))
}

fn settings(flags: &mut Flags) -> Result<E5Settings, UsageError> {
    match (flags.remove("--tier"), flags.remove("--settings")) {
        (Some(_), Some(_)) => Err(err("--tier and --settings exclude each other")),
        (None, None) => Ok(E5Settings::Default),
        _ if !flags.contains_key("--e5") => Err(err("--tier and --settings require --e5")),
        (Some(tier), None) => {
            let name = string(tier)?;
            let tier = name
                .parse()
                .map_err(|why| err(format!("unknown E5 tier {name} ({why})")))?;
            Ok(E5Settings::Tier(tier))
        }
        (None, Some(path)) => Ok(E5Settings::File(path.into())),
    }
}

fn scale(flags: &mut Flags, command: &str) -> Result<ScalePolicy, UsageError> {
    let Some(name) = flags.remove("--scale") else {
        return Ok(ScalePolicy::Native);
    };
    if !flags.contains_key("--e5") || !matches!(command, "shot" | "bench" | "probe") {
        return Err(err("--scale goes with shot, bench or probe and --e5"));
    }
    ScalePolicy::from_id(&string(name)?).ok_or_else(|| err("--scale is native or own"))
}

fn pack_set(flags: &mut Flags) -> Result<Option<Pack>, UsageError> {
    let Some(name) = flags.remove("--pack-set") else {
        return Ok(None);
    };
    Pack::from_id(&string(name)?)
        .map(Some)
        .ok_or_else(|| err("--pack-set is live or frozen"))
}

fn probe(name: Option<OsString>) -> Result<E5Probe, UsageError> {
    let existing = match name.as_deref().and_then(|s| s.to_str()) {
        Some("positions") => ProbeName::Positions,
        Some("phases") => ProbeName::Phases,
        Some("eclipse") => ProbeName::Eclipse,
        Some("handover") => ProbeName::Handover,
        Some("shimmer") => ProbeName::Shimmer,
        Some("switch") => ProbeName::Switch,
        Some("holes") => ProbeName::Holes,
        Some("shadows") => return Ok(E5Probe::Shadows),
        Some(name) => {
            return E5Instrument::from_id(name)
                .map(E5Probe::Inspection)
                .ok_or_else(|| err("unknown universe probe"));
        }
        None => return Err(err("unknown universe probe")),
    };
    Ok(E5Probe::Existing(existing))
}

fn shot_source(
    flags: &mut Flags,
    e5: Option<&OsString>,
    route: Option<E5Route>,
) -> Result<E5ShotSource, UsageError> {
    let named = e5.filter(|s| !s.is_empty());
    match (named, route, flags.remove("--camera")) {
        (Some(shot), None, None) => {
            let id = shot.to_str().ok_or_else(|| err("invalid E5 shot name"))?;
            if let Some(screen) = E5Interface::from_id(id) {
                return Ok(E5ShotSource::Interface(screen));
            }
            if id == "colours" {
                return Ok(E5ShotSource::Colours);
            }
            if id == "tree-solo" {
                return TreeSolo::parse(flags).map(E5ShotSource::TreeSolo);
            }
            if id == "trees" {
                let leaves = match (flags.remove("--no-leaves"), flags.remove("--leaf-blocks")) {
                    (None, None) => TreeLeaves::Instances,
                    (Some(_), None) => TreeLeaves::Bare,
                    (None, Some(_)) => TreeLeaves::Blocks,
                    (Some(_), Some(_)) => {
                        return Err(err("--no-leaves and --leaf-blocks exclude each other"));
                    }
                };
                return Ok(E5ShotSource::Trees { leaves });
            }
            if let Some(metres) = id.strip_prefix("night-air-") {
                return metres
                    .parse()
                    .ok()
                    .filter(|m| (2..=100_000).contains(m))
                    .map(E5ShotSource::NightAir)
                    .ok_or_else(|| err("night-air-<metres> takes 2 to 100000"));
            }
            Ok(E5ShotSource::Named(E5Shot::parse(id)?))
        }
        (None, Some(route), None) => {
            let time_s = flags
                .remove("--time")
                .ok_or_else(|| err("missing --time"))?
                .to_str()
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|t| t.is_finite() && *t >= 0.0)
                .ok_or_else(|| err("invalid shot time"))?;
            Ok(E5ShotSource::Route { route, time_s })
        }
        (None, None, Some(camera)) => camera
            .to_str()
            .and_then(|s| s.parse().ok())
            .filter(|&i| i < super::SHOWCASE.len())
            .map(E5ShotSource::Camera)
            .ok_or_else(|| err(format!("expected camera 0..{}", super::SHOWCASE.len() - 1))),
        _ => Err(err(
            "shot needs exactly one of --camera, --route or --e5 <name>",
        )),
    }
}

/// Parse a universe invocation without reading settings files or environment
/// variables. An empty subcommand opens the original interactive viewer.
pub fn parse_with_settings(
    args: impl IntoIterator<Item = OsString>,
) -> Result<ParsedUniverse, UsageError> {
    let mut args = args.into_iter();
    let command = args.next().unwrap_or_else(|| "run".into());
    let command = command.to_str().ok_or_else(|| err("invalid command"))?;
    if command == "tour" {
        return tour(args).map(|args| ParsedUniverse::E4(args.into()));
    }
    let probe_name = if command == "probe" {
        args.next()
    } else {
        None
    };
    let mut flags = read_flags(args, command == "shot")?;
    let settings = settings(&mut flags)?;
    let scale = scale(&mut flags, command)?;
    let e5 = flags.remove("--e5");
    if command == "bench" && flags.remove("--guarded").is_some() {
        if e5.is_none()
            || !flags.is_empty()
            || settings != E5Settings::Default
            || scale != ScalePolicy::Native
        {
            return Err(err("use bench --e5 --guarded on its own"));
        }
        return Ok(ParsedUniverse::E5(E5Args {
            command: E5Command::Acceptance,
            settings,
            scale,
            pack_set: None,
        }));
    }
    if command == "bench" && flags.remove("--acceptance").is_some() {
        let pack_set = pack_set(&mut flags)?;
        if e5.is_some() || !flags.is_empty() {
            return Err(err("use bench --acceptance on its own or with --pack-set"));
        }
        return Ok(ParsedUniverse::E4(E4Args {
            command: UniverseArgs::Acceptance,
            pack_set,
        }));
    }
    let pack_set = pack_set(&mut flags)?;
    let name = flags
        .remove("--route")
        .map(string)
        .transpose()?
        .map(|s| E5Route::parse(&s))
        .transpose()?;
    let result = match command {
        "probe" if name.is_none() => E5Command::Probe(probe(probe_name)?),
        "probe" => return Err(err("unexpected --route for probe")),
        "run" => {
            let warp = flags
                .remove("--warp")
                .map(string)
                .transpose()?
                .map_or(Ok(1), |s| s.parse())
                .map_err(|_| err("invalid warp"))?;
            if !matches!(warp, 0 | 1 | 10 | 100 | 1000) {
                return Err(err("warp must be 0, 1, 10, 100 or 1000"));
            }
            let view = match flags.remove("--view").map(string).transpose()?.as_deref() {
                None | Some("eye") => InitialView::Eye,
                Some("map") => InitialView::Map,
                Some("telescope") => InitialView::Telescope,
                _ => return Err(err("invalid view")),
            };
            let start_tick = flags
                .remove("--start-tick")
                .map(string)
                .transpose()?
                .map(|s| s.parse().map(Tick))
                .transpose()
                .map_err(|_| err("invalid starting tick"))?;
            E5Command::Run {
                route: name,
                warp,
                start_tick,
                view,
            }
        }
        "bench" => {
            let frames = flags
                .remove("--frames")
                .map(string)
                .transpose()?
                .map(|s| s.parse())
                .transpose()
                .map_err(|_| err("invalid frame count"))?;
            if frames == Some(0) {
                return Err(err("frame count must be positive"));
            }
            E5Command::Bench {
                out: flags
                    .remove("--out")
                    .ok_or_else(|| err("missing --out"))?
                    .into(),
                frames,
                check: flags.remove("--check").is_some(),
                route: name.ok_or_else(|| err("missing --route"))?,
            }
        }
        "shot" => {
            let source = shot_source(&mut flags, e5.as_ref(), name)?;
            if matches!(source, E5ShotSource::Trees { .. }) && pack_set == Some(Pack::Frozen) {
                return Err(err("shot trees requires the live pack"));
            }
            if matches!(source, E5ShotSource::TreeSolo(_)) && pack_set == Some(Pack::Frozen) {
                return Err(err("shot tree-solo requires the live pack"));
            }
            let out = match (flags.remove("--out"), source) {
                (Some(path), _) => path.into(),
                (None, E5ShotSource::TreeSolo(solo)) => solo.path(),
                (None, E5ShotSource::Trees { leaves }) => match leaves {
                    TreeLeaves::Instances => "target/e6-p4/trees.png".into(),
                    TreeLeaves::Blocks => "target/e6-p4/trees-blocks.png".into(),
                    TreeLeaves::Bare => "target/e6-p4/trees-bare.png".into(),
                },
                _ => return Err(err("missing --out")),
            };
            E5Command::Shot { source, out }
        }
        _ => return Err(err(format!("unknown universe command {command}"))),
    };
    if let Some(flag) = flags.keys().next() {
        return Err(err(format!("unexpected {flag}")));
    }
    if pack_set == Some(Pack::Frozen)
        && matches!(
            result,
            E5Command::Shot {
                source: E5ShotSource::Named(
                    E5Shot::Land(_)
                        | E5Shot::EclipseFromSpace
                        | E5Shot::EclipseFromHome
                        | E5Shot::EclipseFromKiesel
                        | E5Shot::EclipseRingFar
                        | E5Shot::NightApproach
                ),
                ..
            }
        )
    {
        return Err(err("land and lunar views require --pack-set live"));
    }
    // Keep diagnostic captures entirely independent of player files, even
    // when an explicit path would otherwise be legal for a measurement.
    if matches!(
        result,
        E5Command::Shot {
            source: E5ShotSource::Interface(_),
            ..
        }
    ) && matches!(settings, E5Settings::File(_))
    {
        return Err(err("UI diagnostics use --tier and do not read --settings"));
    }
    if e5.is_some() {
        Ok(ParsedUniverse::E5(E5Args {
            command: result,
            settings,
            scale,
            pack_set,
        }))
    } else {
        let command = result.into_e4()?;
        Ok(ParsedUniverse::E4(E4Args { command, pack_set }))
    }
}
