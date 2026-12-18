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

/// An empty subcommand opens the interactive viewer.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<UniverseArgs, UsageError> {
    let mut args = args.into_iter();
    let command = args.next().unwrap_or_else(|| "run".into());
    let command = command.to_str().ok_or_else(|| err("invalid command"))?;
    if command == "tour" {
        return tour(args);
    }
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
                        .filter(|&i| i < super::SHOWCASE.len())
                        .ok_or_else(|| {
                            err(format!("expected camera 0..{}", super::SHOWCASE.len() - 1))
                        })?,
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
