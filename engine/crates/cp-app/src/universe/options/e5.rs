//! Typed selectors for the opt-in universe renderer (LICHT §§2, 11 and 12).
//! The CLI never loads player data. The caller resolves the default by command.

use super::{InitialView, ProbeName, RouteName, ShotSource, Tick, UniverseArgs, UsageError, err};
use crate::{
    content_check::{Pack, Reader, pack_for},
    settings::ScalePolicy,
};
use cp_render::settings::Tier;
use std::path::PathBuf;

/// E4 remains a distinct invocation, with no E5 settings to apply.
#[derive(Clone, Debug, PartialEq)]
pub enum ParsedUniverse {
    E4(E4Args),
    E5(E5Args),
}

/// An invocation without `--e5`.
#[derive(Clone, Debug, PartialEq)]
pub struct E4Args {
    pub command: UniverseArgs,
    /// `--pack-set`, if given. Read the pack through [`Self::pack`].
    pub pack_set: Option<Pack>,
}

impl From<UniverseArgs> for E4Args {
    fn from(command: UniverseArgs) -> Self {
        Self {
            command,
            pack_set: None,
        }
    }
}

impl E4Args {
    /// The content pack of this invocation.
    #[must_use]
    pub fn pack(&self) -> Pack {
        let reader = match self.command {
            UniverseArgs::Tour { .. } | UniverseArgs::TourHelp => Reader::Tour,
            _ => Reader::UniverseE4,
        };
        pack_for(reader, self.pack_set)
    }
}

/// Explicit choice of renderer settings. Default means High for measurements and
/// the player's configuration for the interactive viewer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum E5Settings {
    #[default]
    Default,
    Tier(Tier),
    File(PathBuf),
}

/// An E5 invocation has at most one explicit source of settings.
#[derive(Clone, Debug, PartialEq)]
pub struct E5Args {
    pub command: E5Command,
    pub settings: E5Settings,
    /// Measurements only: 100 % (the default) or the scale of the tier or file.
    pub scale: ScalePolicy,
    /// `--pack-set`, if given. Read the pack through [`Self::pack`].
    pub pack_set: Option<Pack>,
}

impl E5Args {
    /// The content pack of this invocation.
    #[must_use]
    pub fn pack(&self) -> Pack {
        pack_for(Reader::UniverseE5, self.pack_set)
    }
}

/// Universe commands for which LICHT defines E5 behaviour.
#[derive(Clone, Debug, PartialEq)]
pub enum E5Command {
    /// Read saved G2 attempts and G6 control runs without opening the GPU.
    Acceptance,
    Run {
        route: Option<E5Route>,
        warp: u32,
        start_tick: Option<Tick>,
        view: InitialView,
    },
    Shot {
        source: E5ShotSource,
        out: PathBuf,
    },
    Bench {
        route: E5Route,
        check: bool,
        frames: Option<u32>,
        out: PathBuf,
    },
    Probe(E5Probe),
}

/// Crown representation in the live forest-edge capture. The logs are identical.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeLeaves {
    Instances,
    Blocks,
    Bare,
}

/// Lighting fixtures on Heimat's +Z meadow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeLight {
    Noon,
    Evening,
    Overcast,
}

impl TreeLight {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Noon => "noon",
            Self::Evening => "evening",
            Self::Overcast => "overcast",
        }
    }
}

/// One reference tree with a zero-based template index, eye radius in metres
/// and azimuth in degrees. Zero faces +X on the +Z meadow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TreeSolo {
    pub species: &'static str,
    pub template: usize,
    pub distance: f64,
    pub angle: f64,
    pub light: TreeLight,
}

impl TreeSolo {
    pub(super) fn parse(flags: &mut super::Flags) -> Result<Self, UsageError> {
        use cp_worldgen::growth::VARIANTS;
        let mut take = |key| {
            flags
                .remove(key)
                .ok_or_else(|| err(format!("tree-solo requires {key}")))
                .and_then(super::string)
        };
        let name = take("--species")?;
        let species = ["oak", "spruce", "birch", "cherry", "bush", "autumn"]
            .into_iter()
            .find(|&s| s == name)
            .ok_or_else(|| err(format!("unknown tree species {name}")))?;
        let template = take("--template")?
            .parse::<usize>()
            .ok()
            .filter(|&n| n < VARIANTS)
            .ok_or_else(|| err(format!("expected template 0..{}", VARIANTS - 1)))?;
        let distance = take("--distance")?
            .parse::<f64>()
            .ok()
            .filter(|&m| m > 0. && m <= 400.)
            .ok_or_else(|| err("expected a positive distance up to 400 m"))?;
        let angle = take("--angle")?
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| err("expected an angle in degrees"))?
            .rem_euclid(360.);
        let light = match take("--light")?.as_str() {
            "noon" => TreeLight::Noon,
            "evening" => TreeLight::Evening,
            "overcast" => TreeLight::Overcast,
            _ => return Err(err("expected noon, evening or overcast")),
        };
        Ok(Self {
            species,
            template,
            distance,
            angle,
            light,
        })
    }

    pub(super) fn path(self) -> PathBuf {
        format!(
            "target/tree-solo/{}-{}-{}m-{}-{}.png",
            self.species,
            self.template,
            self.distance,
            self.angle,
            self.light.id()
        )
        .into()
    }
}

/// A single source per capture. Named E5 shots have no E4 camera number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum E5ShotSource {
    Camera(usize),
    Named(E5Shot),
    /// Supplemental headless diagnostics, never part of G1 or G7.
    Interface(E5Interface),
    /// The night sky over the start at this height in metres. A diagnostic like the above.
    NightAir(u32),
    /// Gate G9 of GELAENDE.md §7: the eight cube bodies from the ground at noon and from space.
    Colours,
    /// Ephemeral forest edge on the live start meadow.
    Trees {
        leaves: TreeLeaves,
    },
    /// Ephemeral flat meadow, with only the requested specimen.
    TreeSolo(TreeSolo),
    Route {
        route: E5Route,
        time_s: f64,
    },
}

/// Interactive UI states captured over the unmodified first showcase pose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E5Interface {
    /// The English controls shown when starting a flight.
    Flight,
    /// The F10 graphics panel with the adapter's actual query support.
    Graphics,
}

impl E5Interface {
    /// Stable names in diagnostic receipts and the E5 shot command.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Flight => "flight-ui",
            Self::Graphics => "graphics-ui",
        }
    }

    pub(super) fn from_id(name: &str) -> Option<Self> {
        [Self::Flight, Self::Graphics]
            .into_iter()
            .find(|screen| screen.id() == name)
    }
}

/// G3 adds a shadow probe. G4 is a top-level fade probe, outside this parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E5Probe {
    Existing(ProbeName),
    Shadows,
    Inspection(E5Instrument),
}

/// Supplemental U18–U23 measurements. Their E4 entry point remains the
/// original acceptance runner. G6 calls each explicitly with E5 settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E5Instrument {
    Transfer,
    Zoom,
    Telescope,
    Observer,
    Resources,
}

impl E5Instrument {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Transfer => "transfer",
            Self::Zoom => "zoom",
            Self::Telescope => "telescope",
            Self::Observer => "observer",
            Self::Resources => "resources",
        }
    }

    pub(super) fn from_id(name: &str) -> Option<Self> {
        [
            Self::Transfer,
            Self::Zoom,
            Self::Telescope,
            Self::Observer,
            Self::Resources,
        ]
        .into_iter()
        .find(|i| i.id() == name)
    }
}

/// The eight U22 routes plus the two G2 routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E5Route {
    Existing(RouteName),
    Forest,
    Orbit,
}

impl E5Route {
    /// Route consumed by the viewer, captures and benchmarks after E5 opt-in.
    pub const fn runtime(self) -> RouteName {
        match self {
            Self::Existing(route) => route,
            Self::Forest => RouteName::Forest,
            Self::Orbit => RouteName::Orbit,
        }
    }

    /// Stable CLI spelling, also used in measurement reports.
    pub const fn id(self) -> &'static str {
        match self.runtime() {
            RouteName::Kiesel => "kiesel",
            RouteName::Thalassa => "thalassa",
            RouteName::Transfer => "transfer",
            RouteName::Telescope => "telescope",
            RouteName::Zoom => "zoom",
            RouteName::Night => "night",
            RouteName::Eclipse => "eclipse",
            RouteName::Observer => "observer",
            RouteName::Forest => "forest",
            RouteName::Orbit => "orbit",
        }
    }

    pub(super) fn parse(text: &str) -> Result<Self, UsageError> {
        use RouteName::*;
        [
            Self::Existing(Kiesel),
            Self::Existing(Thalassa),
            Self::Existing(Transfer),
            Self::Existing(Telescope),
            Self::Existing(Zoom),
            Self::Existing(Night),
            Self::Existing(Eclipse),
            Self::Existing(Observer),
            Self::Forest,
            Self::Orbit,
        ]
        .into_iter()
        .find(|route| route.id() == text)
        .ok_or_else(|| err(format!("unknown universe route {text}")))
    }

    fn into_e4(self) -> Result<RouteName, UsageError> {
        match self.runtime() {
            RouteName::Forest | RouteName::Orbit => {
                Err(err(format!("route {} requires --e5", self.id())))
            }
            route => Ok(route),
        }
    }
}

/// Live terrain diagnostics. These do not consume numbered showcase cameras.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LandView {
    Start,
    Valley,
    Pass,
    Cliff,
    Wall,
    WallNoon,
    GlaciaWall,
    ReliktGround,
    ForestStep,
    UnderCrown,
    Backlight,
    BacklightNoon,
    SunBehindRidge,
    Verge,
    Snowfield,
    Edge,
    Space,
}

#[cfg(test)]
impl LandView {
    pub(in crate::universe) fn parse(text: &str) -> Option<Self> {
        match E5Shot::parse(text).ok()? {
            E5Shot::Land(view) => Some(view),
            _ => None,
        }
    }
}

/// Golden shots (§11.1), the additional showcase (§11.2) and terrain diagnostics.
/// The capture code selects the frame of a pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum E5Shot {
    Noon,
    Dusk,
    Night,
    Cave,
    Orbit,
    ShadowNear,
    ShadowOver,
    PlanetsDusk,
    KieselGround,
    KieselHigh,
    EclipseFromSpace,
    EclipseFromHome,
    EclipseFromKiesel,
    EclipseRingFar,
    NightApproach,
    ThalassaTerminator,
    TeleRelief,
    TeleTrack,
    TelePoints,
    Interplanetary,
    MapOrbit,
    MapNeighbours,
    MapGalaxy,
    Land(LandView),
}

impl E5Shot {
    /// Stable CLI spelling in showcase order.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Noon => "noon",
            Self::Dusk => "dusk",
            Self::Night => "night",
            Self::Cave => "cave",
            Self::Orbit => "orbit",
            Self::ShadowNear => "shadow-near",
            Self::ShadowOver => "shadow-over",
            Self::PlanetsDusk => "planets-dusk",
            Self::KieselGround => "kiesel-ground",
            Self::KieselHigh => "kiesel-high",
            Self::EclipseFromSpace => "eclipse-from-space",
            Self::EclipseFromHome => "eclipse-from-home",
            Self::EclipseFromKiesel => "eclipse-from-kiesel",
            Self::EclipseRingFar => "eclipse-ring-far",
            Self::NightApproach => "night-approach",
            Self::ThalassaTerminator => "thalassa-terminator",
            Self::TeleRelief => "tele-relief",
            Self::TeleTrack => "tele-track",
            Self::TelePoints => "tele-points",
            Self::Interplanetary => "interplanetary",
            Self::MapOrbit => "map-orbit",
            Self::MapNeighbours => "map-neighbours",
            Self::MapGalaxy => "map-galaxy",
            Self::Land(LandView::Start) => "land-start",
            Self::Land(LandView::Valley) => "land-valley",
            Self::Land(LandView::Pass) => "land-pass",
            Self::Land(LandView::Cliff) => "land-cliff",
            Self::Land(LandView::Wall) => "land-wall",
            Self::Land(LandView::WallNoon) => "land-wall-noon",
            Self::Land(LandView::GlaciaWall) => "glacia-wall",
            Self::Land(LandView::ReliktGround) => "relikt-ground",
            Self::Land(LandView::ForestStep) => "forest-step",
            Self::Land(LandView::UnderCrown) => "under-crown",
            Self::Land(LandView::Backlight) => "land-backlight",
            Self::Land(LandView::BacklightNoon) => "land-backlight-noon",
            Self::Land(LandView::SunBehindRidge) => "sun-behind-ridge",
            Self::Land(LandView::Verge) => "land-verge",
            Self::Land(LandView::Snowfield) => "land-snow",
            Self::Land(LandView::Edge) => "land-edge",
            Self::Land(LandView::Space) => "land-space",
        }
    }

    pub(super) fn parse(text: &str) -> Result<Self, UsageError> {
        use E5Shot::*;
        [
            Noon,
            Dusk,
            Night,
            Cave,
            Orbit,
            ShadowNear,
            ShadowOver,
            PlanetsDusk,
            KieselGround,
            KieselHigh,
            EclipseFromSpace,
            EclipseFromHome,
            EclipseFromKiesel,
            EclipseRingFar,
            NightApproach,
            ThalassaTerminator,
            TeleRelief,
            TeleTrack,
            TelePoints,
            Interplanetary,
            MapOrbit,
            MapNeighbours,
            MapGalaxy,
            Land(LandView::Start),
            Land(LandView::Valley),
            Land(LandView::Pass),
            Land(LandView::Cliff),
            Land(LandView::Wall),
            Land(LandView::WallNoon),
            Land(LandView::GlaciaWall),
            Land(LandView::ReliktGround),
            Land(LandView::ForestStep),
            Land(LandView::UnderCrown),
            Land(LandView::Backlight),
            Land(LandView::BacklightNoon),
            Land(LandView::SunBehindRidge),
            Land(LandView::Verge),
            Land(LandView::Snowfield),
            Land(LandView::Edge),
            Land(LandView::Space),
        ]
        .into_iter()
        .find(|shot| shot.id() == text)
        .ok_or_else(|| err(format!("unknown E5 shot {text}")))
    }
}

#[test]
fn diagnostic_names_round_trip_as_distinct_land_shots() {
    for name in [
        "land-wall",
        "land-wall-noon",
        "glacia-wall",
        "relikt-ground",
        "forest-step",
        "under-crown",
        "land-backlight",
        "land-backlight-noon",
        "sun-behind-ridge",
        "land-verge",
        "land-snow",
    ] {
        let shot = E5Shot::parse(name).unwrap();
        assert!(matches!(shot, E5Shot::Land(_)));
        assert_eq!(LandView::parse(name).map(E5Shot::Land), Some(shot));
        assert_eq!(shot.id(), name);
    }
}

impl E5Command {
    /// Reuse an existing command's parameters without assigning a substitute
    /// pose, route or probe to any operation that only E5 defines.
    pub fn into_e4(self) -> Result<UniverseArgs, UsageError> {
        self.into_args(E5Route::into_e4)
    }

    /// Reuse the route and numbered-camera runtime for the E5 renderer.
    /// Named cameras and the shadow probe require their dedicated fixtures.
    pub fn into_runtime(self) -> Result<UniverseArgs, UsageError> {
        self.into_args(|route| Ok(route.runtime()))
    }

    fn into_args(
        self,
        convert: fn(E5Route) -> Result<RouteName, UsageError>,
    ) -> Result<UniverseArgs, UsageError> {
        Ok(match self {
            Self::Acceptance => return Err(err("E5 guarded reports require their own reader")),
            Self::Run {
                route,
                warp,
                start_tick,
                view,
            } => UniverseArgs::Run {
                route: route.map(convert).transpose()?,
                warp,
                start_tick,
                view,
            },
            Self::Shot { source, out } => UniverseArgs::Shot {
                source: match source {
                    E5ShotSource::Camera(i) => ShotSource::Camera(i),
                    E5ShotSource::Route { route, time_s } => ShotSource::Route {
                        route: convert(route)?,
                        time_s,
                    },
                    E5ShotSource::Named(shot) => {
                        return Err(err(format!("shot {} requires --e5", shot.id())));
                    }
                    E5ShotSource::Interface(screen) => {
                        return Err(err(format!("UI diagnostic {} requires --e5", screen.id())));
                    }
                    E5ShotSource::NightAir(_) => {
                        return Err(err("shot night-air requires --e5"));
                    }
                    E5ShotSource::Colours => {
                        return Err(err("shot colours requires --e5"));
                    }
                    E5ShotSource::Trees { .. } => {
                        return Err(err("shot trees requires --e5"));
                    }
                    E5ShotSource::TreeSolo(_) => {
                        return Err(err("shot tree-solo requires --e5"));
                    }
                },
                out,
            },
            Self::Bench {
                route,
                check,
                frames,
                out,
            } => UniverseArgs::Bench {
                route: convert(route)?,
                check,
                frames,
                out,
            },
            Self::Probe(E5Probe::Existing(probe)) => UniverseArgs::Probe(probe),
            Self::Probe(E5Probe::Shadows) => return Err(err("probe shadows requires --e5")),
            Self::Probe(E5Probe::Inspection(name)) => {
                return Err(err(format!("probe {} requires --e5", name.id())));
            }
        })
    }
}
