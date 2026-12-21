//! E4 universe viewer. The tick ephemeris, camera-relative rendering and voxel grids
//! all refer to the same loaded system.
mod albedo;
mod camera;
mod clock;
pub(crate) mod clouds;
mod exposure;
mod faint;
#[cfg(test)]
mod far_silhouette;
pub mod fixtures;
mod flight;
#[cfg(test)]
mod forecast;
mod frame;
mod generators;
pub(crate) use generators::render as render_generator;
mod glue;
pub mod governor;
mod hud;
mod light;
pub mod map;
mod maps;
mod menu;
pub mod options;
mod plants;
#[cfg(test)]
mod previews;
mod represent;
pub mod route;
mod run;
pub mod showcase;
mod sky;
mod sky_data;
pub mod telescope;
#[cfg(test)]
mod tests;
mod tour;
mod transfer;
mod views;
mod worlds;
use crate::{Failure, scene::cube::FlyInput};
pub use camera::UniverseCamera;
use cp_core::{
    ids::{BodyId, GridId},
    time::Tick,
};
use cp_render::voxel::FrameStats;
use cp_stream::{FrameReport, StreamMode, ViewId, ViewKind};
use cp_universe::{RefFrame, Scene, SimTime};
pub use frame::UniverseScene;
pub use glue::UniverseBackend;
pub use map::{MapFocus, MapState};
pub use options::RouteName;
pub use route::{Route, RouteSample};
pub use showcase::{FIXED_SHOTS, SHOWCASE, ShowcaseShot};
use std::io::Write;
pub use telescope::{Target, TelescopeDesc};
use worlds::Worlds;
#[derive(Clone, Debug, PartialEq)]
pub enum ViewMode {
    Eye,
    Telescope(TelescopeDesc),
    Map(MapState),
}
#[derive(Clone, Debug, PartialEq)]
pub struct UniverseOptions {
    pub start_tick: Tick,
    pub warp: u32,
    pub view: ViewMode,
    pub mode: StreamMode,
}
impl Default for UniverseOptions {
    fn default() -> Self {
        Self {
            start_tick: Tick::ZERO,
            warp: 1,
            view: ViewMode::Eye,
            mode: StreamMode::Realtime,
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct FrameControls {
    pub dt_s: f64,
    pub fly: FlyInput,
    pub warp: u32,
    pub route_sample: Option<RouteSample>,
}
pub struct UniverseFrameReport {
    pub stream: FrameReport,
    pub render: FrameStats,
    pub time: SimTime,
    pub frame: RefFrame,
    pub scene: Scene,
    pub environment: Option<BodyId>,
}
#[derive(Default)]
pub struct UniverseStats {
    pub grids: Vec<GridStats>,
    pub views: Vec<ViewStats>,
    pub rebased: bool,
    pub declared_cut: bool,
    pub hand_over: Option<(Tick, f64, f64)>,
    pub representation_switches: u32,
    pub stars_drawn: u32,
    pub points_drawn: u32,
    pub cpu_us: [f64; 4],
    /// E5-only preparation, exclusive of the four E4 buckets and render encoding.
    pub e5_cpu_us: f64,
    /// The report statistics inside `cpu_us[1]` (views), on their own (§8.4, L37 (7)).
    pub report: ReportCost,
    pub startup_ms: f64,
    /// The frame recorded the post-TAA `far_terrain` pass (U22's CPU-side count, L32 (8)).
    pub far_terrain: bool,
}
/// The report statistics of one frame (§8.4, L37 (7)): the cut rebuilds and the frustum and lag
/// counts after the stream update. Their time stays inside the `views` bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportCost {
    /// µs of the report statistics.
    pub us: f64,
    /// Of those, µs of the cut rebuilds.
    pub cut_rebuild_us: f64,
    /// Grids whose cut was rebuilt. Each rebuild lists the grid's held chunks through
    /// `Streamer::drawn`, which walks the held chunks of every grid and sorts the grid's own.
    pub cut_rebuilds: u32,
    /// Chunks the rebuilt grids hold (the chunks the rebuilds list and sort).
    pub cut_chunks: u32,
    /// Frustum tests of the frustum and lag counts: visible chunks times the views that draw
    /// their grid.
    pub frustum_tests: u32,
}
pub struct GridStats {
    pub grid: GridId,
    pub resident: u32,
    pub in_frustum: u32,
    pub drawn_by_level: [u32; 21],
    pub draw: bool,
    pub quantised: bool,
}
pub struct ViewStats {
    pub id: ViewId,
    pub kind: ViewKind,
    pub lag_share: f64,
}
fn smooth(a: f64, b: f64, x: f64) -> f64 {
    let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}
fn failure(e: impl std::fmt::Display) -> Failure {
    Failure::new(e.to_string())
}
fn slot(index: usize, id: BodyId, env: Option<BodyId>) -> usize {
    if env == Some(id) { 0 } else { index + 1 }
}
pub mod measure;

/// Keep the opt-in at the command boundary. No player file is opened by a measurement.
pub fn run_e5(args: &options::E5Args, out: &mut dyn Write) -> Result<(), Failure> {
    use options::E5Command;
    if let E5Command::Run {
        route,
        warp,
        start_tick,
        view,
    } = &args.command
    {
        let route = route.map(options::E5Route::runtime);
        return run::window_e5(
            route,
            *warp,
            *start_tick,
            *view,
            &args.settings,
            args.pack(),
            out,
        );
    }
    measure::run_e5(
        &args.command,
        measurement_settings(&args.settings, args.scale)?,
        args.pack(),
        out,
    )
}

pub(crate) fn measurement_settings(
    choice: &options::E5Settings,
    scale: crate::settings::ScalePolicy,
) -> Result<crate::settings::Settings, Failure> {
    use crate::settings::Settings;
    use options::E5Settings;
    let (tier, file) = match choice {
        E5Settings::Default => (None, None),
        E5Settings::Tier(tier) => (Some(*tier), None),
        E5Settings::File(path) => (None, Some(path.as_path())),
    };
    Settings::measurement_at(tier, file, scale).map_err(failure)
}

pub fn run_command(args: &options::E4Args, out: &mut dyn Write) -> Result<(), Failure> {
    match &args.command {
        options::UniverseArgs::Run {
            route,
            warp,
            start_tick,
            view,
        } => run::window(*route, *warp, *start_tick, *view, args.pack(), out),
        options::UniverseArgs::Tour { bodies, out: dir } => tour::run(bodies.as_deref(), dir, out),
        options::UniverseArgs::TourHelp => out
            .write_all(crate::cli::Subcommand::Universe.description().as_bytes())
            .map_err(failure),
        command => measure::run_command(command, args.pack(), out),
    }
}
