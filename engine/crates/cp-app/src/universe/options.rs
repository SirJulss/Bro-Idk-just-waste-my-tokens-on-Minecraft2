//! CLI options for the universe viewer and measurements.
use crate::cli::{Subcommand, UsageError};
use cp_core::time::Tick;
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf};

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
        start_tick: Tick,
        view: InitialView,
    },
    Shot {
        source: ShotSource,
        out: PathBuf,
    },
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
fn route(s: &str) -> Result<RouteName, UsageError> {
    use RouteName::*;
    match s {
        "kiesel" => Ok(Kiesel),
        "thalassa" => Ok(Thalassa),
        "transfer" => Ok(Transfer),
        "telescope" => Ok(Telescope),
        "zoom" => Ok(Zoom),
        "night" => Ok(Night),
        "eclipse" => Ok(Eclipse),
        "observer" => Ok(Observer),
        _ => Err(err(format!("unknown universe route {s}"))),
    }
}
/// An empty subcommand opens the interactive viewer.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<UniverseArgs, UsageError> {
    let mut args = args.into_iter();
    let command = args.next().unwrap_or_else(|| "run".into());
    let command = command.to_str().ok_or_else(|| err("invalid command"))?;
    if command == "probe" {
        let probe = match args.next().as_deref().and_then(|s| s.to_str()) {
            Some("positions") => ProbeName::Positions,
            Some("phases") => ProbeName::Phases,
            Some("eclipse") => ProbeName::Eclipse,
            Some("handover") => ProbeName::Handover,
            Some("shimmer") => ProbeName::Shimmer,
            Some("switch") => ProbeName::Switch,
            Some("holes") => ProbeName::Holes,
            _ => return Err(err("unknown universe probe")),
        };
        if args.next().is_some() {
            return Err(err("extra probe arguments"));
        }
        return Ok(UniverseArgs::Probe(probe));
    }
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        let flag = flag.into_string().map_err(|_| err("invalid flag"))?;
        let value = match flag.as_str() {
            "--check" | "--acceptance" => OsString::new(),
            "--out" | "--time" | "--frames" | "--route" | "--camera" | "--start-tick"
            | "--warp" | "--view" => args
                .next()
                .ok_or_else(|| err(format!("missing value for {flag}")))?,
            _ => return Err(err(format!("unknown flag {flag}"))),
        };
        if flags.insert(flag.clone(), value).is_some() {
            return Err(err(format!("duplicate {flag}")));
        }
    }
    let string = |s: OsString| s.into_string().map_err(|_| err("invalid UTF-8 argument"));
    let name = flags
        .remove("--route")
        .map(string)
        .transpose()?
        .map(|s| route(&s))
        .transpose()?;
    let result = match command {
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
            let start_tick = Tick(
                flags
                    .remove("--start-tick")
                    .map(string)
                    .transpose()?
                    .map_or(Ok(0), |s| s.parse())
                    .map_err(|_| err("invalid starting tick"))?,
            );
            UniverseArgs::Run {
                route: name,
                warp,
                start_tick,
                view,
            }
        }
        "bench" if flags.remove("--acceptance").is_some() && name.is_none() => {
            UniverseArgs::Acceptance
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
            UniverseArgs::Bench {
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
            let source = if let Some(route) = name {
                let time_s = flags
                    .remove("--time")
                    .ok_or_else(|| err("missing --time"))?
                    .to_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|t| t.is_finite() && *t >= 0.0)
                    .ok_or_else(|| err("invalid shot time"))?;
                ShotSource::Route { route, time_s }
            } else {
                ShotSource::Camera(
                    flags
                        .remove("--camera")
                        .and_then(|s| s.to_str()?.parse().ok())
                        .filter(|&i| i < 32)
                        .ok_or_else(|| err("expected camera 0..31"))?,
                )
            };
            UniverseArgs::Shot {
                source,
                out: flags
                    .remove("--out")
                    .ok_or_else(|| err("missing --out"))?
                    .into(),
            }
        }
        _ => return Err(err(format!("unknown universe command {command}"))),
    };
    if let Some(flag) = flags.keys().next() {
        return Err(err(format!("unexpected {flag}")));
    }
    Ok(result)
}
