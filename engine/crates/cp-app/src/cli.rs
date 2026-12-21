//! The command line of `cpe`: a small hand-written parser (the workspace has no CLI crate,
//! contract 3.2).
//!
//! Options take their value as the next argument (`--out caps.md`) or after `=`
//! (`--out=caps.md`); switches (`--check`) take none. Paths may be any `OsString`; the `=`
//! form needs valid Unicode. Every problem is a [`UsageError`], never a panic.
//!
//! The cube scene (docs/STREAMING.md §8.4–§8.7) adds `--route` and `--generator` to `run`,
//! `shot` and `bench`, the bench modes `--throughput`, `--acceptance` and `--check`, `--hiz`,
//! `--warm-cache`, and the subcommands `probe` and `record` (a route as a JPEG sequence).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use cp_proctex::{MAX_SIZE, MIN_SIZE};
use cp_render::debug_view::DebugView;
use cp_render::voxel::DrawMode;

use crate::record::frame_rates;
use crate::scene::SceneName;
use crate::scene::cube::RouteName;
use crate::scene::generators::CubeGenerator;
use crate::scene::sky::Sun;
use crate::universe::options::E5Settings;

/// Name of the binary in the usage text.
pub const BIN: &str = "cpe";

/// Default texture size of `proctex-sheet`, in texels: the native size of the designs.
pub const DEFAULT_SHEET_SIZE: u32 = 16;
/// Default magnification of `proctex-sheet`, lowered automatically for large `--size`.
pub const DEFAULT_SHEET_SCALE: u32 = 8;
/// Widest tile of the contact sheet in pixels, `size * scale`; `cp_proctex::contact_sheet`
/// clamps the scale to it, so a larger request is rejected here instead of shrunk silently.
pub const MAX_SHEET_TILE: u32 = 256;

/// Default size of shots and benchmarks: 1920 x 1080 (contract §7: 1080p).
pub const DEFAULT_WIDTH: u32 = 1920;
/// See [`DEFAULT_WIDTH`].
pub const DEFAULT_HEIGHT: u32 = 1080;
/// Largest side of a shot or benchmark target in pixels.
pub const MAX_SIDE: u32 = 8192;
/// Default number of measured frames per sub-scene of `bench` on the E2 scenes.
pub const DEFAULT_BENCH_FRAMES: u32 = 300;
/// Most frames `--frames` may ask for.
pub const MAX_FRAMES: u32 = 100_000;

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Print the usage text: of everything (`None`) or of one subcommand.
    Help(Option<Subcommand>),
    /// `cpe caps`: the GPU capability report.
    Caps(CapsArgs),
    /// `cpe proctex-sheet`: the texture contact sheet.
    ProctexSheet(SheetArgs),
    /// `cpe content-check`: load and check content packs.
    ContentCheck(ContentCheckArgs),
    /// `cpe run`: a window with a free-fly camera.
    Run(RunArgs),
    /// `cpe shot`: one headless frame as PNG.
    Shot(ShotArgs),
    /// `cpe bench`: renderer measurements as JSON.
    Bench(BenchArgs),
    /// `cpe probe`: the image probes of the cube scene.
    Probe(ProbeArgs),
    /// `cpe probe fade --renderer universe --e5`: LICHT G4 with A9's replay.
    ProbeE5(ProbeArgs, E5Settings),
    /// `cpe record`: a route of the cube scene as a numbered JPEG sequence.
    Record(RecordArgs),
    /// Universe tools (UNIVERSUM §8.1).
    Universe(crate::universe::options::E4Args),
    /// Universe tools with explicit lighting settings (LICHT §2).
    UniverseE5(crate::universe::options::E5Args),
}

/// The subcommands of `cpe`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Subcommand {
    /// `caps`
    Caps,
    /// `proctex-sheet`
    ProctexSheet,
    /// `content-check`
    ContentCheck,
    /// `run`
    Run,
    /// `shot`
    Shot,
    /// `bench`
    Bench,
    /// `probe`
    Probe,
    /// `record`
    Record,
    /// `universe`
    Universe,
}

impl Subcommand {
    /// Every subcommand, in the order of the usage text.
    pub const ALL: [Self; 9] = [
        Self::Caps,
        Self::ProctexSheet,
        Self::ContentCheck,
        Self::Run,
        Self::Shot,
        Self::Bench,
        Self::Probe,
        Self::Record,
        Self::Universe,
    ];

    /// The name on the command line.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Caps => "caps",
            Self::ProctexSheet => "proctex-sheet",
            Self::ContentCheck => "content-check",
            Self::Run => "run",
            Self::Shot => "shot",
            Self::Bench => "bench",
            Self::Probe => "probe",
            Self::Record => "record",
            Self::Universe => "universe",
        }
    }

    /// The subcommand called `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.name() == name)
    }

    /// One-line synopsis: `cpe caps [--out <file.md>] [--json <file.json>]`.
    #[must_use]
    pub const fn synopsis(self) -> &'static str {
        match self {
            Self::Universe => "cpe universe run|shot|bench|probe|tour [<options>]",
            Self::Caps => "cpe caps [--out <file.md>] [--json <file.json>]",
            Self::ProctexSheet => {
                "cpe proctex-sheet --out <file.png> [--size <px>] [--scale <n>] [--pack <dir>]..."
            }
            Self::ContentCheck => "cpe content-check [--pack <dir>]...",
            Self::Run => {
                "cpe run [--scene <name>] [--frames <n>] [--route <name>] [--generator <name>]"
            }
            Self::Shot => {
                "cpe shot --scene <name> --out <file.png> [--camera <n>] [--time <s>] \
                 [--route <name>] [--generator <name>] [--sun <elevation>,<azimuth>] \
                 [--view <view>] [--path a|b|direct] [--hiz on|off] [--landmarks on|off] \
                 [--width <px>] [--height <px>]"
            }
            Self::Bench => {
                "cpe bench --scene <name> --out <file.json> [--frames <n>] [--path a|b|direct] \
                 [--width <px>] [--height <px>] [--route <name> | --throughput | \
                 --acceptance] [--check] [--hiz on|off] [--warm-cache <dir>] \
                 [--generator <name>]"
            }
            Self::Probe => {
                "cpe probe holes|pop|silhouette|fade [--route <name>] [--frames <n>] \
                 [--every <n>] [--families <n>] [--generator <name>] [--out <file.json>] \
                 [--width <px>] [--height <px>] [--test-no-walls] \
                 [--renderer universe --e5 [--tier <name> | --settings <file>]]"
            }
            Self::Record => {
                "cpe record --scene cube --route <name> --fps <n> --from <s> --to <s> \
                 --out <dir> [--view <view>] [--width <px>] [--height <px>]"
            }
        }
    }

    /// What the subcommand does and what its options mean, indented for the usage text.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Universe => {
                "    cpe universe run|shot|bench|probe ... --e5 [--tier NAME | --settings FILE]\n    \
                Tiers: low, medium, high, ultra, maximum. Measurements default to high.\n    \
                shot, bench and probe render at 100 % resolution. With --scale own they use\n    \
                the scale of the tier or file. Dynamic resolution stays off either way.\n    \
                Without --e5 these commands keep the original E4 renderer.\n    \
                run, shot, bench and probe read content/base with --e5 and the frozen E4\n    \
                content without it. --pack-set live|frozen chooses the pack by name.\n    \
                cpe universe shot --e5 trees [--leaf-blocks | --no-leaves] [--out FILE]\n    \
                compares live crowns, leaf blocks or bare wood on the same meadow.\n    \
                cpe universe shot --e5 tree-solo --species oak|spruce|birch|cherry|bush|autumn\n    \
                --template 0..19 --distance M --angle DEG --light noon|evening|overcast [--out FILE]\n    \
                puts one tree on a flat meadow. Use 2 m for the view up the trunk.\n    \
                cpe universe bench --e5 --guarded reads the saved G2 and G6 timing evidence.\n    \
                cpe universe probe transfer|zoom|telescope|observer|resources --e5 runs a G6 inspection.\n    \
                cpe universe tour [--bodies key,key] [--out DIR]\n    \
                Saves 1080p orbit, approach and ground views (star: orbit only) and tour.png.\n    \
                Accepts short or qualified body keys, --flag=value and tour --help.\n    \
                Defaults to every home-system body and the worktree's tour/ directory.\n"
            }
            Self::Caps => {
                "    Opens the GPU without a window (Vulkan first, then DX12) and prints the\n    \
                 capability report as Markdown: adapter, draw path, quality tier, features,\n    \
                 limits.\n    \
                 --out <file.md>      also save the Markdown report\n    \
                 --json <file.json>   also save the report as JSON\n"
            }
            Self::ProctexSheet => {
                "    Writes the contact sheet of every procedural texture (recipes, tinted\n    \
                 recipes, presets) as an RGBA PNG. With --pack it shows instead the textures\n    \
                 of content packs as the game uses them: each texture's own recipe,\n    \
                 parameters and seed, labelled with its key, tinted like its material.\n    \
                 --out <file.png>     where to write the sheet (required)\n    \
                 --size <px>          texture size: 16, 32, 64, 128 or 256 (default 16)\n    \
                 --scale <n>          magnification (default 8, at most 256 / size)\n    \
                 --pack <dir>         a pack directory; repeat for several (later packs\n    \
                 \x20                    override earlier ones)\n"
            }
            Self::ContentCheck => {
                "    Loads the content packs (later packs override earlier ones), generates\n    \
                 every procedural texture with cp-proctex, reads every image texture, fills\n    \
                 the material colours and prints the counts, the content hash and the\n    \
                 average colour of every material. Fails if a pack does not load or a\n    \
                 texture cannot be made.\n    \
                 --pack <dir>         a pack directory; repeat for several (default: the\n    \
                 \x20                    base pack of this workspace, content/base)\n"
            }
            Self::Run => {
                "    Opens a window over a scene (default hills). Mouse and WASD fly the\n    \
                 camera (Space up, C down, Shift fast; the speed grows with the height),\n    \
                 F1 shows the HUD, F2 cycles the debug views, F3 the draw paths, F4 the\n    \
                 cameras of the scene, F5 flies the scene's flight path (cube: the next\n    \
                 route). A click captures the mouse, Esc releases it, Esc again quits.\n    \
                 --scene <name>       hills, structures, calib or cube\n    \
                 --frames <n>         quit after n frames once the world has loaded\n    \
                 \x20                    (smoke tests)\n    \
                 --route <name>       cube: play flight, lowpass, descent, edge or edits\n    \
                 \x20                    once the world has settled\n    \
                 --generator <name>   cube: cube_hills, cube_flat or cube_land instead of the\n    \
                 \x20                    generator the body names\n"
            }
            Self::Shot => {
                "    Renders one frame of a scene camera without a window, after the camera's\n    \
                 world is generated and uploaded, and writes it as PNG.\n    \
                 --scene <name>       hills (cameras 0-7), structures (0-2), calib (0-6),\n    \
                 \x20                    cube (the 20 showcase shots 0-19)\n    \
                 --out <file.png>     where to write the image (required)\n    \
                 --camera <n>         camera of the scene (default 0)\n    \
                 --time <s>           hills: the flight path at this time instead; cube:\n    \
                 \x20                    the time on --route (needs --route)\n    \
                 --route <name>       cube: replay this route deterministically for 8 s\n    \
                 \x20                    up to --time\n    \
                 --generator <name>   cube: cube_hills, cube_flat or cube_land\n    \
                 --sun <el>,<az>      sun elevation and azimuth in degrees (default\n    \
                 \x20                    elevation 45, azimuth behind the camera; cube:\n    \
                 \x20                    azimuth clockwise from the view direction)\n    \
                 --view <view>        off, albedo, normal, depth, lod_level, overdraw,\n    \
                 \x20                    chunk_bounds, draw_path, fade, residency, walls,\n    \
                 \x20                    occlusion, lod_lag or holes (default off)\n    \
                 --path <path>        draw path a, b or direct (default: the device's)\n    \
                 --hiz on|off         two-phase Hi-Z culling of path A (default off)\n    \
                 --landmarks on|off   cube: the test towers, fins and plaza of Heimat\n    \
                 \x20                    (default off: the showcase leaves them out)\n    \
                 --width <px>         image width (default 1920)\n    \
                 --height <px>        image height (default 1080)\n"
            }
            Self::Bench => {
                "    Measures the renderer (release builds only) and writes the report as\n    \
                 JSON. The E2 scenes (hills, structures, calib): every sub-scene, each\n    \
                 frame rendered alone; GPU time per pass, CPU frame time, triangles, draws,\n    \
                 ns per draw, generation and meshing times (schema 1). The cube scene\n    \
                 streams Heimat (schema 2): --route flies a route in paced real time at\n    \
                 60 Hz after settling and 60 warm-up frames; --check replays it\n    \
                 deterministically instead, validating every frame and looking for sky\n    \
                 inside the geometry every 30th frame; --throughput measures meshes per\n    \
                 second over five teleports; --acceptance runs the automatable gates of\n    \
                 docs/STREAMING.md section 9, prints a pass/fail table and writes\n    \
                 acceptance.json and the reports it used.\n    \
                 --scene <name>       hills, structures, calib or cube\n    \
                 --out <file.json>    where to write the report (required; with\n    \
                 \x20                    --acceptance default engine/docs/bench/e3/\n    \
                 \x20                    acceptance.json, the reports next to it)\n    \
                 --frames <n>         measured frames per sub-scene (default 300); cube:\n    \
                 \x20                    route frames (default the whole route)\n    \
                 --path <path>        draw path a, b or direct (default: the device's)\n    \
                 --width <px>         target width (default 1920)\n    \
                 --height <px>        target height (default 1080)\n    \
                 --route <name>       cube: flight, lowpass, descent, edge or edits\n    \
                 --throughput         cube: five teleports, measured until settled\n    \
                 --acceptance         cube: the gates of docs/STREAMING.md section 9\n    \
                 --check              cube with --route: the deterministic replay\n    \
                 --hiz on|off         two-phase Hi-Z culling of path A (default off)\n    \
                 --warm-cache <dir>   cube: keep the disk mesh cache in this directory\n    \
                 \x20                    (default: a fresh one, deleted at exit)\n    \
                 --generator <name>   cube: cube_hills, cube_flat or cube_land\n"
            }
            Self::Probe => {
                "    Image probes of the cube scene (docs/STREAMING.md section 8.7), each a\n    \
                 deterministic replay (fade: four in lockstep, with temporal anti-aliasing;\n    \
                 the others without); prints what it measured and writes it as JSON with\n    \
                 --out.\n    \
                 holes                path A without Hi-Z, the Holes view every --every\n    \
                 \x20                    frames (default 30): magenta back faces and sky\n    \
                 \x20                    enclosed by geometry, sky through leaves apart\n    \
                 \x20                    (default route flight)\n    \
                 pop                  fading families rendered with only the parent and\n    \
                 \x20                    only the children: skyline steps in pixels and\n    \
                 \x20                    coarse cells (default route flight)\n    \
                 silhouette           12 fixed cameras settled at LOD bias 1.00 and 1.15\n    \
                 \x20                    with the caps lifted: skyline distance per column\n    \
                 fade                 fading families after temporal anti-aliasing, the\n    \
                 \x20                    largest per-frame luminance step as a share of\n    \
                 \x20                    each family's change (gate A9; without --route\n    \
                 \x20                    flight, lowpass, descent and edge, pooled)\n    \
                 --renderer universe --e5\n    \
                 \x20                    fade only. Run G4 with the E5 resolve and the\n    \
                 \x20                    same A9 replay. The default tier is high.\n    \
                 --tier <name>        E5 tier (low, medium, high, ultra, maximum)\n    \
                 --settings <file>    E5 settings file. Cannot be combined with --tier.\n    \
                 --route <name>       the route to replay (holes, pop, fade)\n    \
                 --frames <n>         route frames to replay (default the whole route)\n    \
                 --every <n>          holes: frames between checks; pop: between samples\n    \
                 \x20                    (default 15)\n    \
                 --families <n>       pop: stop after this many families (default 240);\n    \
                 \x20                    fade: families to pick at most (default 2000)\n    \
                 --generator <name>   cube_hills, cube_land or cube_flat (pop: the analytic\n    \
                 \x20                    steps of the flat cube)\n    \
                 --out <file.json>    also write the measurements as JSON\n    \
                 --width <px>         image width (default 1920)\n    \
                 --height <px>        image height (default 1080)\n    \
                 --test-no-walls      holes: a test switch that draws no wall quads, so\n    \
                 \x20                    that the cracks show\n"
            }
            Self::Record => {
                "    Replays a route of the cube scene deterministically, as a route shot\n    \
                 does, and writes every frame from --from to --to as a numbered JPEG\n    \
                 (quality 95): frame_00001.jpg, frame_00002.jpg, ... in --out, with\n    \
                 record.json about them. The stream settles 8 s before --from (standing\n    \
                 at the route's start for earlier times) and renders the 24 frames\n    \
                 before --from for temporal anti-aliasing. One process records the\n    \
                 whole stretch. Import the directory into a video editor as an image\n    \
                 sequence at --fps frames per second.\n    \
                 --scene cube         the scene (the routes are the cube's)\n    \
                 --route <name>       flight, lowpass, descent, edge or edits\n    \
                 --fps <n>            frames per second of route time: 1, 2, 3, 4, 5, 6,\n    \
                 \x20                    10, 12, 15, 20, 30 or 60 (the stream steps at 60 Hz)\n    \
                 --from <s>           route time of the first frame\n    \
                 --to <s>             route time where the recording ends (not included;\n    \
                 \x20                    past the route's end it stops there)\n    \
                 --out <dir>          directory of the frames (made if missing; it must\n    \
                 \x20                    not hold frames of another recording)\n    \
                 --view <view>        a debug view as for shot (default off)\n    \
                 --width <px>         image width (default 1920)\n    \
                 --height <px>        image height (default 1080)\n"
            }
        }
    }
}

/// Options of `cpe caps`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CapsArgs {
    /// Where to save the Markdown report, if anywhere.
    pub out: Option<PathBuf>,
    /// Where to save the JSON report, if anywhere.
    pub json: Option<PathBuf>,
}

/// Options of `cpe proctex-sheet`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetArgs {
    /// Where to write the PNG.
    pub out: PathBuf,
    /// Texture size in texels: a power of two from [`MIN_SIZE`] to [`MAX_SIZE`].
    pub size: u32,
    /// Magnification, `1..=MAX_SHEET_TILE / size`.
    pub scale: u32,
    /// Pack directories in load order; empty for the recipe and preset sheet.
    pub packs: Vec<PathBuf>,
}

/// Options of `cpe content-check`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentCheckArgs {
    /// Pack directories in load order; empty for the workspace's base pack.
    pub packs: Vec<PathBuf>,
}

/// Options of `cpe run`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArgs {
    /// The scene.
    pub scene: SceneName,
    /// Quit by itself after this many frames drawn once the world has loaded (smoke tests).
    pub frames: Option<u32>,
    /// Cube scene: the route to play once the world has settled.
    pub route: Option<RouteName>,
    /// Cube scene: the generator instead of the one the body names.
    pub generator: Option<CubeGenerator>,
}

/// Options of `cpe shot`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotArgs {
    /// The scene.
    pub scene: SceneName,
    /// Camera of the scene (cube: the showcase shot).
    pub camera: usize,
    /// Time (seconds) on the hills' flight path, or on the cube's [`Self::route`], instead of
    /// a fixed camera; `>= 0`.
    pub time: Option<f64>,
    /// Cube scene: the route of [`Self::time`] (set exactly when the cube shot has a time).
    pub route: Option<RouteName>,
    /// Cube scene: the generator instead of the one the body names.
    pub generator: Option<CubeGenerator>,
    /// The sun, if not the camera's default.
    pub sun: Option<Sun>,
    /// Debug view.
    pub view: DebugView,
    /// Draw path, if not the device's default.
    pub path: Option<DrawMode>,
    /// Two-phase Hi-Z culling on or off, if not the renderer's default.
    pub hiz: Option<bool>,
    /// Cube scene: Heimat's landmarks (the test towers, fins and the plaza with the structure
    /// set) on or off; `None` is off, the showcase of the beauty review.
    pub landmarks: Option<bool>,
    /// Where to write the PNG.
    pub out: PathBuf,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// What `cpe bench --scene cube` measures (docs/STREAMING.md §8.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CubeBenchKind {
    /// `--route <name>`: one route in paced real time (with [`CubeBench::check`] the
    /// deterministic replay instead).
    Route(RouteName),
    /// `--throughput`: five teleports, each measured until settled.
    Throughput,
    /// `--acceptance`: the automatable gates of §9.
    Acceptance,
}

/// The options of `cpe bench --scene cube`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CubeBench {
    /// What is measured.
    pub kind: CubeBenchKind,
    /// `--check`: the untimed deterministic replay of the route with `validate()` every frame
    /// and the background-hole check (only with [`CubeBenchKind::Route`]).
    pub check: bool,
    /// The directory of the disk mesh cache, kept after the run; `None` for a fresh one under
    /// the system's temporary directory that is deleted at exit.
    pub warm_cache: Option<PathBuf>,
    /// The generator instead of the one the body names.
    pub generator: Option<CubeGenerator>,
}

/// Options of `cpe bench`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BenchArgs {
    /// The scene.
    pub scene: SceneName,
    /// Measured frames: per sub-scene of the E2 scenes ([`DEFAULT_BENCH_FRAMES`] when not
    /// given); route frames of the cube scene (the whole route when not given).
    pub frames: Option<u32>,
    /// Draw path, if not the device's default.
    pub path: Option<DrawMode>,
    /// Two-phase Hi-Z culling on or off, if not the renderer's default.
    pub hiz: Option<bool>,
    /// Where to write the JSON report (with `--acceptance`: `acceptance.json`; the reports it
    /// uses go next to it).
    pub out: PathBuf,
    /// Target width in pixels.
    pub width: u32,
    /// Target height in pixels.
    pub height: u32,
    /// The cube scene's options; `Some` exactly for `--scene cube`.
    pub cube: Option<CubeBench>,
}

impl BenchArgs {
    /// Measured frames per sub-scene of the E2 scenes.
    #[must_use]
    pub fn static_frames(&self) -> u32 {
        self.frames.unwrap_or(DEFAULT_BENCH_FRAMES)
    }
}

/// The probes of `cpe probe` (docs/STREAMING.md §8.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProbeKind {
    /// Cracks: back faces in the Holes view and sky enclosed by geometry.
    Holes,
    /// The skyline step of fading families between their parent and their children.
    Pop,
    /// The skyline distance between LOD bias 1.00 and 1.15 at fixed cameras.
    Silhouette,
    /// The per-frame luminance step of fading families after temporal anti-aliasing (A9).
    Fade,
}

impl ProbeKind {
    /// Every probe, in the order of the usage text.
    pub const ALL: [Self; 4] = [Self::Holes, Self::Pop, Self::Silhouette, Self::Fade];

    /// The name on the command line.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Holes => "holes",
            Self::Pop => "pop",
            Self::Silhouette => "silhouette",
            Self::Fade => "fade",
        }
    }

    /// The probe called `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }
}

/// Options of `cpe probe`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeArgs {
    /// The probe.
    pub kind: ProbeKind,
    /// The route to replay (holes and pop: flight when not given; fade: the four flying
    /// routes, pooled, when not given).
    pub route: Option<RouteName>,
    /// Route frames to replay from the start (the whole route when not given).
    pub frames: Option<u32>,
    /// Holes: frames between two checks (30); pop: frames between two samples (15).
    pub every: Option<u32>,
    /// Pop: stop after this many measured families (240); fade: pick at most this many
    /// families (2,000).
    pub families: Option<u32>,
    /// The generator instead of the one the body names.
    pub generator: Option<CubeGenerator>,
    /// Where to write the measurements as JSON, if anywhere.
    pub out: Option<PathBuf>,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Holes: the test switch that draws no wall quads (the probe must then find cracks).
    pub no_walls: bool,
}

/// Options of `cpe record` (the scene is always the cube's).
#[derive(Clone, Debug, PartialEq)]
pub struct RecordArgs {
    /// The route.
    pub route: RouteName,
    /// Frames per second of route time; divides 60, the stream's step rate.
    pub fps: u32,
    /// Route time of the first frame (s), `>= 0`.
    pub from: f64,
    /// Route time where the recording ends (s), `> from`: the last frame lies before it, and
    /// before the route's end.
    pub to: f64,
    /// Debug view.
    pub view: DebugView,
    /// The directory of the frames.
    pub out: PathBuf,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Where `cpe bench --scene cube --acceptance` writes `acceptance.json` without `--out`:
/// `engine/docs/bench/e3/acceptance.json` of the workspace this binary was built in.
#[must_use]
pub fn default_acceptance_out() -> PathBuf {
    let engine = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap_or_else(|| Path::new("."));
    engine
        .join("docs")
        .join("bench")
        .join("e3")
        .join("acceptance.json")
}

/// A command line that cannot be run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageError {
    /// What is wrong, without a trailing full stop.
    pub message: String,
    /// The subcommand the error concerns, if one was recognised.
    pub command: Option<Subcommand>,
}

impl UsageError {
    fn new(command: Option<Subcommand>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            command,
        }
    }

    /// A line that points to the right usage: the synopsis of the subcommand, or the
    /// general help.
    #[must_use]
    pub fn hint(&self) -> String {
        match self.command {
            Some(command) => format!(
                "usage: {}\nrun `{BIN} {} --help` for details",
                command.synopsis(),
                command.name()
            ),
            None => format!("run `{BIN} --help` for the usage"),
        }
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UsageError {}

/// The usage text: of everything for `None`, of one subcommand otherwise.
#[must_use]
pub fn usage(topic: Option<Subcommand>) -> String {
    let mut text = String::new();
    match topic {
        Some(command) => {
            text.push_str(&format!("usage: {}\n\n", command.synopsis()));
            text.push_str(command.description());
        }
        None => {
            text.push_str(&format!(
                "{BIN} {} - tools of the Cubeplanet engine\n\nUsage:\n",
                env!("CARGO_PKG_VERSION")
            ));
            for command in Subcommand::ALL {
                text.push_str(&format!("  {}\n", command.synopsis()));
                text.push_str(command.description());
                text.push('\n');
            }
            text.push_str(&format!(
                "  {BIN} --help | {BIN} help [<command>] | {BIN} <command> --help\n    \
                 Shows this text, or the text of one command. Without arguments, {BIN}\n    \
                 shows this text too.\n\n"
            ));
        }
    }
    let gpu_commands = [
        Subcommand::Caps,
        Subcommand::Run,
        Subcommand::Shot,
        Subcommand::Bench,
        Subcommand::Probe,
        Subcommand::Record,
    ];
    if topic.is_none_or(|command| gpu_commands.contains(&command)) {
        text.push_str(
            "Environment:\n  \
             CP_BACKEND=vulkan|dx12    use only this GPU backend\n  \
             CP_DXC=<dxcompiler.dll>   compile DX12 shaders with DXC instead of FXC\n",
        );
        if topic.is_none() {
            text.push_str(
                "  CP_LOG=<level>            log level of the engine: off, error, warn,\n  \
                 \x20                         info (default), debug or trace; other crates\n  \
                 \x20                         (wgpu, naga) log at most warnings\n",
            );
        }
        text.push('\n');
    }
    if topic.is_none() {
        text.push_str("Exit codes: 0 success, 1 the command failed, 2 bad command line.\n");
    }
    text
}

/// Parses the arguments after the program name.
///
/// No arguments ask for the general help.
///
/// # Errors
/// A [`UsageError`] for an unknown command or option, a missing, repeated or invalid value,
/// and for arguments that are not valid Unicode where a name is expected.
pub fn parse<I>(args: I) -> Result<Command, UsageError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Command::Help(None));
    };
    let Some(first) = first.to_str() else {
        return Err(UsageError::new(
            None,
            format!("unknown command `{}`", first.to_string_lossy()),
        ));
    };
    match first {
        "-h" | "--help" => {
            if let Some(extra) = args.next() {
                return Err(UsageError::new(
                    None,
                    format!("unexpected argument `{}`", extra.to_string_lossy()),
                ));
            }
            Ok(Command::Help(None))
        }
        "help" => parse_help(args),
        name => {
            let Some(command) = Subcommand::from_name(name) else {
                let what = if name.starts_with('-') {
                    "option"
                } else {
                    "command"
                };
                return Err(UsageError::new(None, format!("unknown {what} `{name}`")));
            };
            let mut scanner = Scanner { command, args };
            match command {
                Subcommand::Caps => parse_caps(&mut scanner),
                Subcommand::ProctexSheet => parse_sheet(&mut scanner),
                Subcommand::ContentCheck => parse_content_check(&mut scanner),
                Subcommand::Run => parse_run(&mut scanner),
                Subcommand::Shot => parse_shot(&mut scanner),
                Subcommand::Bench => parse_bench(&mut scanner),
                Subcommand::Probe => parse_probe(&mut scanner),
                Subcommand::Record => parse_record(&mut scanner),
                Subcommand::Universe => {
                    let mut args = scanner.args.peekable();
                    if args
                        .peek()
                        .is_some_and(|arg| arg == "--help" || arg == "-h")
                    {
                        args.next();
                        if let Some(extra) = args.next() {
                            return Err(UsageError::new(
                                Some(command),
                                format!("unexpected argument `{}`", extra.to_string_lossy()),
                            ));
                        }
                        return Ok(Command::Help(Some(command)));
                    }
                    use crate::universe::options::{ParsedUniverse, parse_with_settings};
                    parse_with_settings(args).map(|request| match request {
                        ParsedUniverse::E4(args) => Command::Universe(args),
                        ParsedUniverse::E5(args) => Command::UniverseE5(args),
                    })
                }
            }
        }
    }
}

/// `help [<command>]`.
fn parse_help(mut args: impl Iterator<Item = OsString>) -> Result<Command, UsageError> {
    let topic = match args.next() {
        None => None,
        Some(name) => {
            let name = name.to_string_lossy();
            Some(Subcommand::from_name(&name).ok_or_else(|| {
                UsageError::new(
                    None,
                    format!("no help for `{name}`: there is no such command"),
                )
            })?)
        }
    };
    if let Some(extra) = args.next() {
        return Err(UsageError::new(
            None,
            format!("unexpected argument `{}`", extra.to_string_lossy()),
        ));
    }
    Ok(Command::Help(topic))
}

fn parse_caps<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut args = CapsArgs::default();
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--out" => scanner.set_path(&mut args.out, &name, inline)?,
                "--json" => scanner.set_path(&mut args.json, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    Ok(Command::Caps(args))
}

fn parse_sheet<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut out = None;
    let mut size = None;
    let mut scale = None;
    let mut packs = Vec::new();
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--out" => scanner.set_path(&mut out, &name, inline)?,
                "--size" => scanner.set_number(&mut size, &name, inline)?,
                "--scale" => scanner.set_number(&mut scale, &name, inline)?,
                "--pack" => {
                    let value = scanner.value(&name, inline)?;
                    packs.push(PathBuf::from(value));
                }
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    let out = out.ok_or_else(|| scanner.error("--out <file.png> is required"))?;
    let size = size.unwrap_or(DEFAULT_SHEET_SIZE);
    if !size.is_power_of_two() || !(MIN_SIZE..=MAX_SIZE).contains(&size) {
        return Err(scanner.error(format!(
            "--size {size} is not supported: use 16, 32, 64, 128 or 256"
        )));
    }
    let max_scale = MAX_SHEET_TILE / size;
    let scale = scale.unwrap_or(DEFAULT_SHEET_SCALE.min(max_scale));
    if scale == 0 || scale > max_scale {
        return Err(scanner.error(format!(
            "--scale {scale} is not supported with --size {size}: use 1 to {max_scale} \
             (a tile is at most {MAX_SHEET_TILE} px)"
        )));
    }
    Ok(Command::ProctexSheet(SheetArgs {
        out,
        size,
        scale,
        packs,
    }))
}

fn parse_content_check<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut args = ContentCheckArgs::default();
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--pack" => {
                    let value = scanner.value(&name, inline)?;
                    args.packs.push(PathBuf::from(value));
                }
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    Ok(Command::ContentCheck(args))
}

fn parse_run<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut scene = None;
    let mut frames = None;
    let mut route = None;
    let mut generator = None;
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--scene" => scanner.set_scene(&mut scene, &name, inline)?,
                "--frames" => scanner.set_number(&mut frames, &name, inline)?,
                "--route" => scanner.set_route(&mut route, &name, inline)?,
                "--generator" => scanner.set_generator(&mut generator, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    let scene = scene.unwrap_or(SceneName::Hills);
    scanner.cube_only(scene, route.is_some(), "--route")?;
    scanner.cube_only(scene, generator.is_some(), "--generator")?;
    Ok(Command::Run(RunArgs {
        scene,
        frames,
        route,
        generator,
    }))
}

fn parse_shot<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut scene = None;
    let mut camera = None;
    let mut time = None;
    let mut route = None;
    let mut generator = None;
    let mut sun = None;
    let mut view = None;
    let mut path = None;
    let mut hiz = None;
    let mut landmarks = None;
    let mut out = None;
    let mut width = None;
    let mut height = None;
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--scene" => scanner.set_scene(&mut scene, &name, inline)?,
                "--landmarks" => scanner.set_switch(&mut landmarks, &name, inline)?,
                "--camera" => scanner.set_number(&mut camera, &name, inline)?,
                "--time" => scanner.set_float(&mut time, &name, inline)?,
                "--route" => scanner.set_route(&mut route, &name, inline)?,
                "--generator" => scanner.set_generator(&mut generator, &name, inline)?,
                "--sun" => scanner.set_sun(&mut sun, &name, inline)?,
                "--view" => scanner.set_view(&mut view, &name, inline)?,
                "--path" => scanner.set_path_mode(&mut path, &name, inline)?,
                "--hiz" => scanner.set_switch(&mut hiz, &name, inline)?,
                "--out" => scanner.set_path(&mut out, &name, inline)?,
                "--width" => scanner.set_number(&mut width, &name, inline)?,
                "--height" => scanner.set_number(&mut height, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    let scene = scene.ok_or_else(|| scanner.error("--scene <name> is required"))?;
    let out = out.ok_or_else(|| scanner.error("--out <file.png> is required"))?;
    scanner.cube_only(scene, route.is_some(), "--route")?;
    scanner.cube_only(scene, generator.is_some(), "--generator")?;
    scanner.cube_only(scene, landmarks.is_some(), "--landmarks")?;
    match scene {
        SceneName::Hills | SceneName::Cube => {}
        SceneName::Structures | SceneName::Calib if time.is_some() => {
            return Err(scanner.error(
                "--time needs --scene hills (the flight path) or --scene cube with --route",
            ));
        }
        SceneName::Structures | SceneName::Calib => {}
    }
    if scene == SceneName::Cube && time.is_some() != route.is_some() {
        return Err(scanner.error("--route and --time go together on the cube scene"));
    }
    if time.is_some() && camera.is_some() {
        return Err(scanner.error("--time and --camera exclude each other"));
    }
    if let Some(time) = time
        && !(time.is_finite() && time >= 0.0)
    {
        return Err(scanner.error(format!("--time {time} must be a time of 0 s or more")));
    }
    let (width, height) = scanner.size(width, height)?;
    Ok(Command::Shot(ShotArgs {
        scene,
        camera: camera.unwrap_or(0) as usize,
        time,
        route,
        generator,
        sun,
        view: view.unwrap_or(DebugView::Off),
        path,
        hiz,
        landmarks,
        out,
        width,
        height,
    }))
}

fn parse_bench<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut scene = None;
    let mut frames = None;
    let mut path = None;
    let mut hiz = None;
    let mut out = None;
    let mut width = None;
    let mut height = None;
    let mut route = None;
    let mut throughput = false;
    let mut acceptance = false;
    let mut check = false;
    let mut warm_cache = None;
    let mut generator = None;
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--scene" => scanner.set_scene(&mut scene, &name, inline)?,
                "--frames" => scanner.set_number(&mut frames, &name, inline)?,
                "--path" => scanner.set_path_mode(&mut path, &name, inline)?,
                "--hiz" => scanner.set_switch(&mut hiz, &name, inline)?,
                "--out" => scanner.set_path(&mut out, &name, inline)?,
                "--width" => scanner.set_number(&mut width, &name, inline)?,
                "--height" => scanner.set_number(&mut height, &name, inline)?,
                "--route" => scanner.set_route(&mut route, &name, inline)?,
                "--throughput" => scanner.set_flag(&mut throughput, &name, inline)?,
                "--acceptance" => scanner.set_flag(&mut acceptance, &name, inline)?,
                "--check" => scanner.set_flag(&mut check, &name, inline)?,
                "--warm-cache" => scanner.set_path(&mut warm_cache, &name, inline)?,
                "--generator" => scanner.set_generator(&mut generator, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    let scene = scene.ok_or_else(|| scanner.error("--scene <name> is required"))?;
    for (given, option) in [
        (route.is_some(), "--route"),
        (throughput, "--throughput"),
        (acceptance, "--acceptance"),
        (check, "--check"),
        (warm_cache.is_some(), "--warm-cache"),
        (generator.is_some(), "--generator"),
    ] {
        scanner.cube_only(scene, given, option)?;
    }
    let cube = if scene == SceneName::Cube {
        let kind = match (route, throughput, acceptance) {
            (Some(route), false, false) => CubeBenchKind::Route(route),
            (None, true, false) => CubeBenchKind::Throughput,
            (None, false, true) => CubeBenchKind::Acceptance,
            (None, false, false) => {
                return Err(scanner.error(
                    "--scene cube needs one of --route <name>, --throughput or --acceptance",
                ));
            }
            _ => {
                return Err(
                    scanner.error("--route, --throughput and --acceptance exclude each other")
                );
            }
        };
        if check && !matches!(kind, CubeBenchKind::Route(_)) {
            return Err(scanner.error("--check needs --route (it replays a route)"));
        }
        if warm_cache.is_some() && kind == CubeBenchKind::Throughput {
            return Err(scanner.error(
                "--warm-cache does not go with --throughput (it measures without the disk cache)",
            ));
        }
        Some(CubeBench {
            kind,
            check,
            warm_cache,
            generator,
        })
    } else {
        None
    };
    let acceptance_run = matches!(&cube, Some(cube) if cube.kind == CubeBenchKind::Acceptance);
    let out = match out {
        Some(out) => out,
        None if acceptance_run => default_acceptance_out(),
        None => return Err(scanner.error("--out <file.json> is required")),
    };
    if let Some(frames) = frames {
        scanner.frame_count("--frames", frames)?;
    }
    let (width, height) = scanner.size(width, height)?;
    Ok(Command::Bench(BenchArgs {
        scene,
        frames,
        path,
        hiz,
        out,
        width,
        height,
        cube,
    }))
}

fn parse_probe<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    // The probe's name comes first.
    let kind = match scanner.args.next() {
        None => return Err(scanner.error("which probe? use holes, pop, silhouette or fade")),
        Some(arg) => {
            let text = arg.to_string_lossy();
            if text == "-h" || text == "--help" {
                return Ok(Command::Help(Some(scanner.command)));
            }
            ProbeKind::from_id(&text).ok_or_else(|| {
                scanner.error(format!(
                    "unknown probe `{text}`: use {}",
                    ProbeKind::ALL.map(ProbeKind::id).join(", ")
                ))
            })?
        }
    };
    let mut route = None;
    let mut frames = None;
    let mut every = None;
    let mut families = None;
    let mut generator = None;
    let mut out = None;
    let mut width = None;
    let mut height = None;
    let mut no_walls = false;
    let mut universe_renderer = false;
    let mut e5 = false;
    let mut tier = None;
    let mut settings = None;
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--route" => scanner.set_route(&mut route, &name, inline)?,
                "--frames" => scanner.set_number(&mut frames, &name, inline)?,
                "--every" => scanner.set_number(&mut every, &name, inline)?,
                "--families" => scanner.set_number(&mut families, &name, inline)?,
                "--generator" => scanner.set_generator(&mut generator, &name, inline)?,
                "--out" => scanner.set_path(&mut out, &name, inline)?,
                "--width" => scanner.set_number(&mut width, &name, inline)?,
                "--height" => scanner.set_number(&mut height, &name, inline)?,
                "--test-no-walls" => scanner.set_flag(&mut no_walls, &name, inline)?,
                "--renderer" => {
                    if scanner.text(universe_renderer, &name, inline)? != "universe" {
                        return Err(scanner.error("probe fade supports --renderer universe --e5"));
                    }
                    universe_renderer = true;
                }
                "--e5" => scanner.set_flag(&mut e5, &name, inline)?,
                "--tier" => {
                    let value = scanner.text(tier.is_some(), &name, inline)?;
                    tier = Some(value.parse().map_err(|why| {
                        scanner.error(format!("invalid E5 tier `{value}` ({why})"))
                    })?);
                }
                "--settings" => scanner.set_path(&mut settings, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    let only = |given: bool, option: &str, probes: &[ProbeKind]| {
        if given && !probes.contains(&kind) {
            let names: Vec<&str> = probes.iter().map(|probe| probe.id()).collect();
            return Err(scanner.error(format!(
                "{option} does not go with `probe {}` (only with {})",
                kind.id(),
                names.join(" or ")
            )));
        }
        Ok(())
    };
    let replays = [ProbeKind::Holes, ProbeKind::Pop, ProbeKind::Fade];
    only(route.is_some(), "--route", &replays)?;
    only(frames.is_some(), "--frames", &replays)?;
    only(
        every.is_some(),
        "--every",
        &[ProbeKind::Holes, ProbeKind::Pop],
    )?;
    only(
        families.is_some(),
        "--families",
        &[ProbeKind::Pop, ProbeKind::Fade],
    )?;
    only(no_walls, "--test-no-walls", &[ProbeKind::Holes])?;
    only(universe_renderer, "--renderer", &[ProbeKind::Fade])?;
    only(e5, "--e5", &[ProbeKind::Fade])?;
    if universe_renderer != e5 || (!e5 && (tier.is_some() || settings.is_some())) {
        return Err(scanner.error("use `probe fade --renderer universe --e5` for E5 settings"));
    }
    let choice = match (tier, settings) {
        (Some(_), Some(_)) => {
            return Err(scanner.error("--tier and --settings are mutually exclusive"));
        }
        (Some(tier), None) => E5Settings::Tier(tier),
        (None, Some(file)) if file.as_os_str().to_string_lossy().trim().is_empty() => {
            return Err(scanner.error("--settings needs a non-empty path"));
        }
        (None, Some(file)) => E5Settings::File(file),
        (None, None) => E5Settings::Default,
    };
    if route == Some(RouteName::Edits) {
        return Err(scanner.error(
            "the probes replay camera paths: `edits` stands still while it edits, use \
             `cpe bench --scene cube --route edits`",
        ));
    }
    for (value, option) in [
        (frames, "--frames"),
        (every, "--every"),
        (families, "--families"),
    ] {
        if let Some(value) = value {
            scanner.frame_count(option, value)?;
        }
    }
    let (width, height) = scanner.size(width, height)?;
    let args = ProbeArgs {
        kind,
        route,
        frames,
        every,
        families,
        generator,
        out,
        width,
        height,
        no_walls,
    };
    Ok(if e5 {
        Command::ProbeE5(args, choice)
    } else {
        Command::Probe(args)
    })
}

fn parse_record<I: Iterator<Item = OsString>>(
    scanner: &mut Scanner<I>,
) -> Result<Command, UsageError> {
    let mut scene = None;
    let mut route = None;
    let mut fps = None;
    let mut from = None;
    let mut to = None;
    let mut view = None;
    let mut out = None;
    let mut width = None;
    let mut height = None;
    while let Some(flag) = scanner.next_flag()? {
        match flag {
            Flag::Help => return Ok(Command::Help(Some(scanner.command))),
            Flag::Named { name, inline } => match name.as_str() {
                "--scene" => scanner.set_scene(&mut scene, &name, inline)?,
                "--route" => scanner.set_route(&mut route, &name, inline)?,
                "--fps" => scanner.set_number(&mut fps, &name, inline)?,
                "--from" => scanner.set_float(&mut from, &name, inline)?,
                "--to" => scanner.set_float(&mut to, &name, inline)?,
                "--view" => scanner.set_view(&mut view, &name, inline)?,
                "--out" => scanner.set_path(&mut out, &name, inline)?,
                "--width" => scanner.set_number(&mut width, &name, inline)?,
                "--height" => scanner.set_number(&mut height, &name, inline)?,
                _ => return Err(scanner.unknown_option(&name)),
            },
        }
    }
    match scene {
        None => return Err(scanner.error("--scene cube is required")),
        Some(SceneName::Cube) => {}
        Some(other) => {
            return Err(scanner.error(format!(
                "record replays the routes of the cube scene, not `{other}`: use --scene cube"
            )));
        }
    }
    let route = route.ok_or_else(|| scanner.error("--route <name> is required"))?;
    let fps = fps.ok_or_else(|| scanner.error("--fps <n> is required"))?;
    if !frame_rates().any(|rate| rate == fps) {
        let rates: Vec<String> = frame_rates().map(|rate| rate.to_string()).collect();
        return Err(scanner.error(format!(
            "--fps {fps} is not supported: the stream steps at 60 Hz, use {}",
            rates.join(", ")
        )));
    }
    let from = from.ok_or_else(|| scanner.error("--from <s> is required"))?;
    let to = to.ok_or_else(|| scanner.error("--to <s> is required"))?;
    if from < 0.0 {
        return Err(scanner.error(format!("--from {from} must be a time of 0 s or more")));
    }
    if to <= from {
        return Err(scanner.error(format!("--to {to} must lie after --from {from}")));
    }
    let out = out.ok_or_else(|| scanner.error("--out <dir> is required"))?;
    let (width, height) = scanner.size(width, height)?;
    Ok(Command::Record(RecordArgs {
        route,
        fps,
        from,
        to,
        view: view.unwrap_or(DebugView::Off),
        out,
        width,
        height,
    }))
}

/// One option on the command line of a subcommand.
enum Flag {
    /// `-h` or `--help`.
    Help,
    /// `--name`, with the value after `=` if it was written that way.
    Named {
        name: String,
        inline: Option<OsString>,
    },
}

/// Walks the arguments of one subcommand.
struct Scanner<I> {
    command: Subcommand,
    args: I,
}

impl<I: Iterator<Item = OsString>> Scanner<I> {
    fn error(&self, message: impl Into<String>) -> UsageError {
        UsageError::new(Some(self.command), message)
    }

    fn unknown_option(&self, name: &str) -> UsageError {
        self.error(format!(
            "unknown option `{name}` for `{BIN} {}`",
            self.command.name()
        ))
    }

    /// The next option; `None` after the last argument.
    fn next_flag(&mut self) -> Result<Option<Flag>, UsageError> {
        let Some(arg) = self.args.next() else {
            return Ok(None);
        };
        let Some(text) = arg.to_str() else {
            return Err(self.error(format!("unexpected argument `{}`", arg.to_string_lossy())));
        };
        if text == "-h" || text == "--help" {
            return Ok(Some(Flag::Help));
        }
        if let Some(body) = text.strip_prefix("--").filter(|body| !body.is_empty()) {
            let (name, inline) = match body.split_once('=') {
                Some((name, value)) => (name, Some(OsString::from(value))),
                None => (body, None),
            };
            return Ok(Some(Flag::Named {
                name: format!("--{name}"),
                inline,
            }));
        }
        if text.starts_with('-') && text.len() > 1 {
            return Err(self.unknown_option(text));
        }
        Err(self.error(format!("unexpected argument `{text}`")))
    }

    /// The value of the option `name`: the text after `=`, or the next argument. A next
    /// argument that looks like an option is not taken as the value; one that starts with a
    /// minus sign and a digit is (a negative number).
    fn value(&mut self, name: &str, inline: Option<OsString>) -> Result<OsString, UsageError> {
        let value = match inline {
            Some(value) => value,
            None => self
                .args
                .next()
                .ok_or_else(|| self.error(format!("{name} needs a value")))?,
        };
        if value.is_empty() {
            return Err(self.error(format!("{name} needs a non-empty value")));
        }
        let text = value.to_string_lossy();
        let negative_number = text
            .strip_prefix('-')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit() || c == '.'));
        if text.starts_with('-') && !negative_number {
            return Err(self.error(format!("{name} needs a value, not `{text}`")));
        }
        Ok(value)
    }

    fn set_path(
        &mut self,
        slot: &mut Option<PathBuf>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        if slot.is_some() {
            return Err(self.error(format!("{name} is given twice")));
        }
        *slot = Some(PathBuf::from(self.value(name, inline)?));
        Ok(())
    }

    /// The value of `name` as text.
    fn text(
        &mut self,
        is_set: bool,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<String, UsageError> {
        if is_set {
            return Err(self.error(format!("{name} is given twice")));
        }
        Ok(self.value(name, inline)?.to_string_lossy().into_owned())
    }

    fn set_number(
        &mut self,
        slot: &mut Option<u32>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let number = text.parse::<u32>().map_err(|_| {
            self.error(format!(
                "invalid value `{text}` for {name}: expected a whole number"
            ))
        })?;
        *slot = Some(number);
        Ok(())
    }

    fn set_float(
        &mut self,
        slot: &mut Option<f64>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let number = text
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| {
                self.error(format!(
                    "invalid value `{text}` for {name}: expected a number"
                ))
            })?;
        *slot = Some(number);
        Ok(())
    }

    fn set_scene(
        &mut self,
        slot: &mut Option<SceneName>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let scene = SceneName::from_id(&text).ok_or_else(|| {
            self.error(format!(
                "unknown scene `{text}`: use {}",
                SceneName::ALL.map(SceneName::id).join(", ")
            ))
        })?;
        *slot = Some(scene);
        Ok(())
    }

    fn set_view(
        &mut self,
        slot: &mut Option<DebugView>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let view = DebugView::from_id(&text.replace('-', "_")).ok_or_else(|| {
            self.error(format!(
                "unknown view `{text}`: use {}",
                DebugView::ALL.map(DebugView::id).join(", ")
            ))
        })?;
        *slot = Some(view);
        Ok(())
    }

    fn set_path_mode(
        &mut self,
        slot: &mut Option<DrawMode>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let mode = DrawMode::from_id(&text.to_ascii_lowercase())
            .ok_or_else(|| self.error(format!("unknown draw path `{text}`: use a, b or direct")))?;
        *slot = Some(mode);
        Ok(())
    }

    fn set_sun(
        &mut self,
        slot: &mut Option<Sun>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let invalid = || {
            self.error(format!(
                "invalid value `{text}` for {name}: expected <elevation>,<azimuth> in degrees, \
                 elevation from -90 to 90"
            ))
        };
        let (elevation, azimuth) = text.split_once(',').ok_or_else(invalid)?;
        let parse = |part: &str| part.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        let (Some(elevation_deg), Some(azimuth_deg)) = (parse(elevation), parse(azimuth)) else {
            return Err(invalid());
        };
        if !(-90.0..=90.0).contains(&elevation_deg) {
            return Err(invalid());
        }
        *slot = Some(Sun {
            elevation_deg,
            azimuth_deg: azimuth_deg.rem_euclid(360.0),
        });
        Ok(())
    }

    fn set_route(
        &mut self,
        slot: &mut Option<RouteName>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let route = RouteName::from_id(&text).ok_or_else(|| {
            self.error(format!(
                "unknown route `{text}`: use {}",
                RouteName::ALL.map(RouteName::id).join(", ")
            ))
        })?;
        *slot = Some(route);
        Ok(())
    }

    fn set_generator(
        &mut self,
        slot: &mut Option<CubeGenerator>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let generator = CubeGenerator::from_id(&text).ok_or_else(|| {
            self.error(format!(
                "unknown generator `{text}`: use {}",
                CubeGenerator::ALL.map(CubeGenerator::id).join(" or ")
            ))
        })?;
        *slot = Some(generator);
        Ok(())
    }

    /// `on` or `off`.
    fn set_switch(
        &mut self,
        slot: &mut Option<bool>,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        let text = self.text(slot.is_some(), name, inline)?;
        let on = match text.to_ascii_lowercase().as_str() {
            "on" => true,
            "off" => false,
            _ => {
                return Err(self.error(format!("invalid value `{text}` for {name}: use on or off")));
            }
        };
        *slot = Some(on);
        Ok(())
    }

    /// A switch without a value (`--check`).
    fn set_flag(
        &mut self,
        slot: &mut bool,
        name: &str,
        inline: Option<OsString>,
    ) -> Result<(), UsageError> {
        if inline.is_some() {
            return Err(self.error(format!("{name} takes no value")));
        }
        if *slot {
            return Err(self.error(format!("{name} is given twice")));
        }
        *slot = true;
        Ok(())
    }

    /// Refuses `option` (when `given`) on a scene other than the cube.
    fn cube_only(&self, scene: SceneName, given: bool, option: &str) -> Result<(), UsageError> {
        if given && scene != SceneName::Cube {
            return Err(self.error(format!("{option} needs --scene cube")));
        }
        Ok(())
    }

    /// Checks a count of frames (or families) against `1..=MAX_FRAMES`.
    fn frame_count(&self, option: &str, value: u32) -> Result<(), UsageError> {
        if value == 0 || value > MAX_FRAMES {
            return Err(self.error(format!(
                "{option} {value} is not supported: use 1 to {MAX_FRAMES}"
            )));
        }
        Ok(())
    }

    /// Width and height of a target, defaults for the ones not given.
    fn size(&self, width: Option<u32>, height: Option<u32>) -> Result<(u32, u32), UsageError> {
        let width = width.unwrap_or(DEFAULT_WIDTH);
        let height = height.unwrap_or(DEFAULT_HEIGHT);
        for (name, value) in [("--width", width), ("--height", height)] {
            if value == 0 || value > MAX_SIDE {
                return Err(self.error(format!(
                    "{name} {value} is not supported: use 1 to {MAX_SIDE}"
                )));
            }
        }
        Ok((width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Command, UsageError> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn e5_dispatch_preserves_explicit_tier_and_rejects_bad_file_before_gpu() {
        use crate::universe::options::{E5Args, E5Settings};
        let command = parse_strs(&[
            "universe", "shot", "--camera", "0", "--out", "a.png", "--e5", "--tier", "low",
        ])
        .unwrap();
        assert!(matches!(
            command,
            Command::UniverseE5(E5Args {
                settings: E5Settings::Tier(cp_render::settings::Tier::Low),
                ..
            })
        ));
        assert!(usage(Some(Subcommand::Universe)).contains("--e5"));
        let command = parse_strs(&[
            "universe",
            "shot",
            "--camera",
            "1",
            "--out",
            "b.png",
            "--e5",
            "--settings",
            "absent-e5/invalid.toml",
        ])
        .unwrap();
        let Command::UniverseE5(args) = command else {
            panic!("E5 option lost")
        };
        let error = crate::universe::run_e5(&args, &mut Vec::new()).unwrap_err();
        assert!(error.to_string().contains("invalid.toml"));
    }

    fn error_of(args: &[&str]) -> UsageError {
        match parse_strs(args) {
            Ok(command) => panic!("{args:?} must be rejected, got {command:?}"),
            Err(error) => error,
        }
    }

    #[test]
    fn help_in_every_spelling() {
        assert_eq!(parse_strs(&[]), Ok(Command::Help(None)));
        assert_eq!(parse_strs(&["--help"]), Ok(Command::Help(None)));
        assert_eq!(parse_strs(&["-h"]), Ok(Command::Help(None)));
        assert_eq!(parse_strs(&["help"]), Ok(Command::Help(None)));
        for command in Subcommand::ALL {
            let expected = Ok(Command::Help(Some(command)));
            assert_eq!(parse_strs(&["help", command.name()]), expected);
            assert_eq!(parse_strs(&[command.name(), "--help"]), expected);
            assert_eq!(parse_strs(&[command.name(), "-h"]), expected);
        }
        assert!(
            error_of(&["help", "frobnicate"])
                .message
                .contains("no such command")
        );
        assert!(
            error_of(&["help", "caps", "extra"])
                .message
                .contains("extra")
        );
        assert!(error_of(&["--help", "extra"]).message.contains("extra"));
    }

    #[test]
    fn the_usage_text_lists_exactly_the_commands_that_exist() {
        let text = usage(None);
        for command in Subcommand::ALL {
            assert!(text.contains(command.synopsis()), "{}", command.name());
            assert!(usage(Some(command)).contains(command.synopsis()));
        }
        // The E2 commands exist now; nothing of later milestones is announced.
        for now in ["cpe run", "cpe shot", "cpe bench"] {
            assert!(text.contains(now), "{now}");
        }
        for later in ["cpe physics-lab", "cpe bench-physics"] {
            assert!(!text.contains(later), "{later}");
        }
        assert!(text.is_ascii());
    }

    #[test]
    fn caps_takes_two_optional_paths() {
        assert_eq!(
            parse_strs(&["caps"]),
            Ok(Command::Caps(CapsArgs::default()))
        );
        assert_eq!(
            parse_strs(&["caps", "--json", "a.json", "--out=b.md"]),
            Ok(Command::Caps(CapsArgs {
                out: Some("b.md".into()),
                json: Some("a.json".into()),
            }))
        );
        assert!(
            error_of(&["caps", "--out", "a", "--out", "b"])
                .message
                .contains("twice")
        );
        assert!(
            error_of(&["caps", "--out"])
                .message
                .contains("needs a value")
        );
        assert!(error_of(&["caps", "--out="]).message.contains("non-empty"));
        assert!(
            error_of(&["caps", "--out", "--json", "x"])
                .message
                .contains("not `--json`")
        );
        assert!(
            error_of(&["caps", "--md", "x"])
                .message
                .contains("unknown option `--md`")
        );
        assert!(
            error_of(&["caps", "-x"])
                .message
                .contains("unknown option `-x`")
        );
        assert!(
            error_of(&["caps", "report.md"])
                .message
                .contains("unexpected argument")
        );
        assert_eq!(error_of(&["caps", "--md"]).command, Some(Subcommand::Caps));
    }

    #[test]
    fn proctex_sheet_needs_an_output_and_checks_its_numbers() {
        assert_eq!(
            parse_strs(&["proctex-sheet", "--out", "sheet.png"]),
            Ok(Command::ProctexSheet(SheetArgs {
                out: "sheet.png".into(),
                size: 16,
                scale: 8,
                packs: Vec::new(),
            }))
        );
        assert_eq!(
            parse_strs(&["proctex-sheet", "--size=64", "--out", "s.png"]),
            Ok(Command::ProctexSheet(SheetArgs {
                out: "s.png".into(),
                size: 64,
                scale: 4,
                packs: Vec::new(),
            }))
        );
        assert_eq!(
            parse_strs(&[
                "proctex-sheet",
                "--out",
                "s.png",
                "--size",
                "32",
                "--scale",
                "2",
                "--pack",
                "content/base",
                "--pack=mine"
            ]),
            Ok(Command::ProctexSheet(SheetArgs {
                out: "s.png".into(),
                size: 32,
                scale: 2,
                packs: vec!["content/base".into(), "mine".into()],
            }))
        );
        assert!(error_of(&["proctex-sheet"]).message.contains("--out"));
        for size in ["0", "8", "24", "512"] {
            let error = error_of(&["proctex-sheet", "--out", "s.png", "--size", size]);
            assert!(error.message.contains("not supported"), "{size}");
        }
        for scale in ["0", "17"] {
            let error = error_of(&["proctex-sheet", "--out", "s.png", "--scale", scale]);
            assert!(error.message.contains("use 1 to 16"), "{scale}");
        }
        let error = error_of(&["proctex-sheet", "--out", "s.png", "--scale", "-3"]);
        assert!(error.message.contains("expected a whole number"));
        let error = error_of(&["proctex-sheet", "--out", "s.png", "--size", "big"]);
        assert!(error.message.contains("expected a whole number"));
        let error = error_of(&["proctex-sheet", "--out", "s.png", "--size", "99999999999"]);
        assert!(error.message.contains("expected a whole number"));
        let error = error_of(&["proctex-sheet", "--out", "s.png", "--pack"]);
        assert!(error.message.contains("needs a value"));
    }

    #[test]
    fn content_check_collects_packs_in_order() {
        assert_eq!(
            parse_strs(&["content-check"]),
            Ok(Command::ContentCheck(ContentCheckArgs::default()))
        );
        assert_eq!(
            parse_strs(&["content-check", "--pack", "a", "--pack=b"]),
            Ok(Command::ContentCheck(ContentCheckArgs {
                packs: vec!["a".into(), "b".into()],
            }))
        );
        assert!(
            error_of(&["content-check", "--pack"])
                .message
                .contains("needs a value")
        );
    }

    #[test]
    fn run_takes_a_scene() {
        assert_eq!(
            parse_strs(&["run"]),
            Ok(Command::Run(RunArgs {
                scene: SceneName::Hills,
                frames: None,
                route: None,
                generator: None,
            }))
        );
        assert_eq!(
            parse_strs(&["run", "--scene", "calib", "--frames", "30"]),
            Ok(Command::Run(RunArgs {
                scene: SceneName::Calib,
                frames: Some(30),
                route: None,
                generator: None,
            }))
        );
        assert_eq!(
            parse_strs(&[
                "run",
                "--scene",
                "cube",
                "--route=descent",
                "--generator",
                "cube_flat"
            ]),
            Ok(Command::Run(RunArgs {
                scene: SceneName::Cube,
                frames: None,
                route: Some(RouteName::Descent),
                generator: Some(CubeGenerator::Flat),
            }))
        );
        assert!(
            error_of(&["run", "--route", "flight"])
                .message
                .contains("--route needs --scene cube")
        );
        assert!(
            error_of(&["run", "--scene", "hills", "--generator", "cube_flat"])
                .message
                .contains("--generator needs --scene cube")
        );
        assert!(
            error_of(&["run", "--scene", "cube", "--route", "moon"])
                .message
                .contains("unknown route `moon`: use flight, lowpass, descent, edge, edits")
        );
        assert!(
            error_of(&["run", "--scene", "cube", "--generator", "hills"])
                .message
                .contains("unknown generator `hills`: use cube_hills or cube_flat")
        );
        // The generator's full key works too.
        let Ok(Command::Run(keyed)) = parse_strs(&[
            "run",
            "--scene",
            "cube",
            "--generator",
            "cubeplanet:cube_hills",
        ]) else {
            panic!("a run with a generator key");
        };
        assert_eq!(keyed.generator, Some(CubeGenerator::Hills));
        assert!(
            error_of(&["run", "--scene", "moon"])
                .message
                .contains("unknown scene `moon`")
        );
        assert!(
            error_of(&["run", "--camera", "3"])
                .message
                .contains("unknown option")
        );
    }

    #[test]
    fn shot_reads_every_option() {
        let command = parse_strs(&[
            "shot",
            "--scene",
            "hills",
            "--camera",
            "3",
            "--sun",
            "-5,270",
            "--view",
            "lod-level",
            "--path",
            "B",
            "--out",
            "x.png",
            "--width",
            "640",
            "--height=360",
        ])
        .expect("a valid shot");
        assert_eq!(
            command,
            Command::Shot(ShotArgs {
                scene: SceneName::Hills,
                camera: 3,
                time: None,
                route: None,
                generator: None,
                sun: Some(Sun {
                    elevation_deg: -5.0,
                    azimuth_deg: 270.0
                }),
                view: DebugView::LodLevel,
                path: Some(DrawMode::B),
                hiz: None,
                landmarks: None,
                out: "x.png".into(),
                width: 640,
                height: 360,
            })
        );
        let Ok(Command::Shot(flight)) = parse_strs(&[
            "shot", "--scene", "hills", "--time", "12.5", "--out", "f.png",
        ]) else {
            panic!("a flight shot");
        };
        assert_eq!(flight.time, Some(12.5));
        assert_eq!((flight.width, flight.height), (1920, 1080));
        assert_eq!(flight.sun, None);
        assert!(
            error_of(&["shot", "--out", "x.png"])
                .message
                .contains("--scene")
        );
        assert!(
            error_of(&["shot", "--scene", "hills"])
                .message
                .contains("--out")
        );
        for (args, needle) in [
            (&["--sun", "45"][..], "expected <elevation>,<azimuth>"),
            (&["--sun", "95,10"], "elevation from -90 to 90"),
            (&["--view", "pretty"], "unknown view"),
            (&["--path", "c"], "unknown draw path"),
            (&["--width", "0"], "not supported"),
            (&["--height", "9000"], "not supported"),
            (&["--time", "-1"], "0 s or more"),
            (&["--time", "x"], "expected a number"),
        ] {
            let mut full = vec!["shot", "--scene", "hills", "--out", "x.png"];
            full.extend_from_slice(args);
            assert!(error_of(&full).message.contains(needle), "{args:?}");
        }
        assert!(
            error_of(&["shot", "--scene", "calib", "--time", "1", "--out", "x.png"])
                .message
                .contains("--scene hills")
        );
        assert!(
            error_of(&[
                "shot", "--scene", "hills", "--time", "1", "--camera", "2", "--out", "x.png"
            ])
            .message
            .contains("exclude")
        );
    }

    #[test]
    fn bench_needs_a_scene_and_an_output() {
        assert_eq!(
            parse_strs(&[
                "bench", "--scene", "calib", "--out", "b.json", "--frames", "60"
            ]),
            Ok(Command::Bench(BenchArgs {
                scene: SceneName::Calib,
                frames: Some(60),
                path: None,
                hiz: None,
                out: "b.json".into(),
                width: 1920,
                height: 1080,
                cube: None,
            }))
        );
        let Ok(Command::Bench(plain)) =
            parse_strs(&["bench", "--scene", "hills", "--out", "h.json"])
        else {
            panic!("a hills bench");
        };
        assert_eq!(plain.static_frames(), DEFAULT_BENCH_FRAMES);
        assert!(
            error_of(&[
                "bench", "--scene", "calib", "--out", "b.json", "--frames", "0"
            ])
            .message
            .contains("not supported")
        );
        assert!(
            error_of(&["bench", "--out", "b.json"])
                .message
                .contains("--scene")
        );
    }

    #[test]
    fn the_cube_bench_reads_its_modes_and_switches() {
        assert_eq!(
            parse_strs(&[
                "bench",
                "--scene",
                "cube",
                "--route",
                "lowpass",
                "--frames",
                "600",
                "--hiz",
                "on",
                "--check",
                "--warm-cache",
                "cache",
                "--path=a",
                "--out",
                "r.json",
            ]),
            Ok(Command::Bench(BenchArgs {
                scene: SceneName::Cube,
                frames: Some(600),
                path: Some(DrawMode::A),
                hiz: Some(true),
                out: "r.json".into(),
                width: 1920,
                height: 1080,
                cube: Some(CubeBench {
                    kind: CubeBenchKind::Route(RouteName::Lowpass),
                    check: true,
                    warm_cache: Some("cache".into()),
                    generator: None,
                }),
            }))
        );
        let Ok(Command::Bench(throughput)) = parse_strs(&[
            "bench",
            "--scene",
            "cube",
            "--throughput",
            "--hiz=OFF",
            "--out",
            "t.json",
        ]) else {
            panic!("a throughput bench");
        };
        assert_eq!(
            throughput.cube.as_ref().map(|cube| cube.kind),
            Some(CubeBenchKind::Throughput)
        );
        assert_eq!(throughput.hiz, Some(false));
        assert_eq!(throughput.frames, None);
        // --acceptance has a default output in the workspace.
        let Ok(Command::Bench(acceptance)) =
            parse_strs(&["bench", "--scene", "cube", "--acceptance"])
        else {
            panic!("an acceptance run");
        };
        assert_eq!(acceptance.out, default_acceptance_out());
        assert!(acceptance.out.ends_with("docs/bench/e3/acceptance.json"));
        let errors = [
            (
                &["bench", "--scene", "cube", "--out", "x.json"][..],
                "needs one of --route",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "cube",
                    "--route",
                    "edge",
                    "--throughput",
                    "--out",
                    "x",
                ],
                "exclude each other",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "cube",
                    "--throughput",
                    "--acceptance",
                    "--out",
                    "x",
                ],
                "exclude each other",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "cube",
                    "--throughput",
                    "--check",
                    "--out",
                    "x",
                ],
                "--check needs --route",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "cube",
                    "--throughput",
                    "--warm-cache",
                    "d",
                    "--out",
                    "x",
                ],
                "does not go with --throughput",
            ),
            (
                &["bench", "--scene", "cube", "--route", "edge"],
                "--out <file.json>",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "cube",
                    "--route",
                    "edge",
                    "--check=yes",
                    "--out",
                    "x",
                ],
                "--check takes no value",
            ),
            (
                &[
                    "bench", "--scene", "cube", "--route", "edge", "--check", "--check", "--out",
                    "x",
                ],
                "twice",
            ),
            (
                &[
                    "bench", "--scene", "cube", "--route", "edge", "--hiz", "maybe", "--out", "x",
                ],
                "use on or off",
            ),
            (
                &[
                    "bench", "--scene", "cube", "--route", "nowhere", "--out", "x",
                ],
                "unknown route",
            ),
            (
                &[
                    "bench", "--scene", "cube", "--route", "edge", "--frames", "100001", "--out",
                    "x",
                ],
                "use 1 to 100000",
            ),
            (
                &["bench", "--scene", "hills", "--route", "edge", "--out", "x"],
                "needs --scene cube",
            ),
            (
                &["bench", "--scene", "calib", "--check", "--out", "x"],
                "--check needs --scene cube",
            ),
            (
                &["bench", "--scene", "hills", "--acceptance", "--out", "x"],
                "--acceptance needs --scene cube",
            ),
            (
                &[
                    "bench",
                    "--scene",
                    "hills",
                    "--warm-cache",
                    "d",
                    "--out",
                    "x",
                ],
                "--warm-cache needs --scene cube",
            ),
        ];
        for (args, needle) in errors {
            let error = error_of(args);
            assert!(
                error.message.contains(needle),
                "{args:?}: {}",
                error.message
            );
            assert_eq!(error.command, Some(Subcommand::Bench));
        }
    }

    #[test]
    fn cube_shots_take_a_showcase_camera_or_a_route_time() {
        let Ok(Command::Shot(showcase)) = parse_strs(&[
            "shot", "--scene", "cube", "--camera", "11", "--hiz", "on", "--out", "s.png",
        ]) else {
            panic!("a showcase shot");
        };
        assert_eq!(
            (showcase.camera, showcase.time, showcase.route, showcase.hiz),
            (11, None, None, Some(true))
        );
        let Ok(Command::Shot(route)) = parse_strs(&[
            "shot",
            "--scene",
            "cube",
            "--route",
            "lowpass",
            "--time",
            "42",
            "--generator",
            "cube_flat",
            "--view",
            "holes",
            "--out",
            "r.png",
        ]) else {
            panic!("a route shot");
        };
        assert_eq!(route.route, Some(RouteName::Lowpass));
        assert_eq!(route.time, Some(42.0));
        assert_eq!(route.generator, Some(CubeGenerator::Flat));
        assert_eq!(route.view, DebugView::Holes);
        for (args, needle) in [
            (&["--time", "3"][..], "--route and --time go together"),
            (&["--route", "edge"], "--route and --time go together"),
            (
                &["--route", "edge", "--time", "3", "--camera", "1"],
                "exclude",
            ),
            (&["--route", "edge", "--time", "-3"], "0 s or more"),
            (&["--generator", "plane"], "unknown generator"),
            (&["--hiz", "1"], "use on or off"),
        ] {
            let mut full = vec!["shot", "--scene", "cube", "--out", "x.png"];
            full.extend_from_slice(args);
            assert!(error_of(&full).message.contains(needle), "{args:?}");
        }
        assert!(
            error_of(&[
                "shot", "--scene", "hills", "--route", "edge", "--out", "x.png"
            ])
            .message
            .contains("--route needs --scene cube")
        );
        assert!(
            error_of(&[
                "shot",
                "--scene",
                "structures",
                "--generator",
                "cube_flat",
                "--out",
                "x"
            ])
            .message
            .contains("--generator needs --scene cube")
        );
    }

    #[test]
    fn g4_preserves_a9_arguments_and_requires_explicit_renderer_and_e5() {
        use crate::universe::options::E5Settings;
        use cp_render::settings::Tier;

        let Command::Probe(defaults) = parse_strs(&["probe", "fade"]).unwrap() else {
            panic!("legacy A9 invocation");
        };
        assert_eq!(
            parse_strs(&["probe", "fade", "--renderer", "universe", "--e5"]),
            Ok(Command::ProbeE5(defaults.clone(), E5Settings::Default))
        );
        assert!(usage(Some(Subcommand::Probe)).contains("--renderer universe --e5"));
        let overrides = [
            "--route",
            "lowpass",
            "--frames",
            "480",
            "--families",
            "40",
            "--width",
            "641",
            "--height",
            "359",
            "--out",
            "a.json",
        ];
        let legacy = [&["probe", "fade"][..], &overrides].concat();
        let Command::Probe(args) = parse_strs(&legacy).unwrap() else {
            panic!("legacy diagnostic invocation");
        };
        let g4 = [
            &legacy[..],
            &["--e5", "--tier=medium", "--renderer=universe"],
        ]
        .concat();
        assert_eq!(
            parse_strs(&g4),
            Ok(Command::ProbeE5(args, E5Settings::Tier(Tier::Medium)))
        );
        assert_eq!(
            parse_strs(&[
                "probe",
                "fade",
                "--settings",
                "profile.toml",
                "--e5",
                "--renderer=universe"
            ]),
            Ok(Command::ProbeE5(
                defaults,
                E5Settings::File("profile.toml".into())
            ))
        );
    }

    #[test]
    fn g4_rejects_ambiguous_renderers_and_invalid_or_conflicting_settings() {
        for options in [
            "fade --renderer universe",
            "fade --e5",
            "fade --renderer legacy --e5",
            "fade --renderer universe --renderer=universe --e5",
            "fade --renderer --e5",
            "fade --renderer universe --e5 --e5",
            "fade --renderer universe --e5=high",
            "fade --tier high",
            "fade --settings config.toml",
            "fade --renderer universe --e5 --tier unknown",
            "fade --renderer universe --e5 --tier",
            "fade --renderer universe --e5 --tier high --tier high",
            "fade --renderer universe --e5 --settings=",
            "fade --renderer universe --e5 --settings=a --settings=b",
            "fade --renderer universe --e5 --settings=a --tier high",
            "fade --renderer universe --e5 --tier high --settings=a",
            "fade --renderer universe --e5 --every 5",
            "fade --renderer universe --e5 --route edits",
            "holes --renderer universe --e5",
            "pop --renderer universe --e5",
            "silhouette --renderer universe --e5",
        ] {
            let args = ["probe"]
                .into_iter()
                .chain(options.split_whitespace())
                .collect::<Vec<_>>();
            assert_eq!(
                error_of(&args).command,
                Some(Subcommand::Probe),
                "{options}"
            );
        }
    }

    #[test]
    fn probes_take_their_name_first() {
        assert_eq!(
            parse_strs(&["probe", "holes"]),
            Ok(Command::Probe(ProbeArgs {
                kind: ProbeKind::Holes,
                route: None,
                frames: None,
                every: None,
                families: None,
                generator: None,
                out: None,
                width: 1920,
                height: 1080,
                no_walls: false,
            }))
        );
        assert_eq!(
            parse_strs(&[
                "probe",
                "pop",
                "--route",
                "descent",
                "--frames",
                "900",
                "--every",
                "10",
                "--families",
                "200",
                "--generator",
                "cube_flat",
                "--out",
                "p.json",
                "--width",
                "960",
                "--height",
                "540",
            ]),
            Ok(Command::Probe(ProbeArgs {
                kind: ProbeKind::Pop,
                route: Some(RouteName::Descent),
                frames: Some(900),
                every: Some(10),
                families: Some(200),
                generator: Some(CubeGenerator::Flat),
                out: Some("p.json".into()),
                width: 960,
                height: 540,
                no_walls: false,
            }))
        );
        let Ok(Command::Probe(switched)) =
            parse_strs(&["probe", "holes", "--test-no-walls", "--frames", "61"])
        else {
            panic!("the test switch");
        };
        assert!(switched.no_walls);
        let Ok(Command::Probe(fade)) = parse_strs(&[
            "probe",
            "fade",
            "--route",
            "lowpass",
            "--frames",
            "600",
            "--families",
            "50",
        ]) else {
            panic!("the fade probe");
        };
        assert_eq!(
            (fade.kind, fade.route, fade.frames, fade.families),
            (
                ProbeKind::Fade,
                Some(RouteName::Lowpass),
                Some(600),
                Some(50)
            )
        );
        assert!(
            error_of(&["probe", "fade", "--every", "5"])
                .message
                .contains("only with holes or pop")
        );
        assert_eq!(
            parse_strs(&["probe", "--help"]),
            Ok(Command::Help(Some(Subcommand::Probe)))
        );
        assert_eq!(
            parse_strs(&["probe", "silhouette", "-h"]),
            Ok(Command::Help(Some(Subcommand::Probe)))
        );
        for (args, needle) in [
            (&["probe"][..], "which probe"),
            (
                &["probe", "cracks"],
                "unknown probe `cracks`: use holes, pop, silhouette",
            ),
            (
                &["probe", "silhouette", "--route", "flight"],
                "only with holes or pop",
            ),
            (&["probe", "holes", "--families", "3"], "only with pop"),
            (&["probe", "pop", "--test-no-walls"], "only with holes"),
            (
                &["probe", "holes", "--route", "edits"],
                "replay camera paths",
            ),
            (&["probe", "holes", "--every", "0"], "use 1 to 100000"),
            (&["probe", "holes", "extra"], "unexpected argument"),
            (&["probe", "pop", "--width", "0"], "not supported"),
        ] {
            let error = error_of(args);
            assert!(
                error.message.contains(needle),
                "{args:?}: {}",
                error.message
            );
            assert_eq!(error.command, Some(Subcommand::Probe));
        }
    }

    #[test]
    fn record_takes_a_route_a_frame_rate_and_a_time_range() {
        assert_eq!(
            parse_strs(&[
                "record",
                "--scene",
                "cube",
                "--route",
                "edge",
                "--fps",
                "30",
                "--from",
                "55.5",
                "--to=64",
                "--view",
                "chunk-bounds",
                "--width",
                "1280",
                "--height",
                "720",
                "--out",
                "clips/edge",
            ]),
            Ok(Command::Record(RecordArgs {
                route: RouteName::Edge,
                fps: 30,
                from: 55.5,
                to: 64.0,
                view: DebugView::ChunkBounds,
                out: "clips/edge".into(),
                width: 1280,
                height: 720,
            }))
        );
        let Ok(Command::Record(plain)) = parse_strs(&[
            "record", "--scene", "cube", "--route", "descent", "--fps", "60", "--from", "0",
            "--to", "999", "--out", "d",
        ]) else {
            panic!("a plain recording");
        };
        assert_eq!((plain.width, plain.height), (1920, 1080));
        assert_eq!(plain.view, DebugView::Off);
        assert_eq!(plain.route, RouteName::Descent);
        // The usage text names the quality the frames have.
        let quality = format!("(quality {})", crate::record::QUALITY);
        assert!(usage(Some(Subcommand::Record)).contains(&quality));
        let full = [
            "record", "--scene", "cube", "--route", "lowpass", "--fps", "30", "--from", "0",
            "--to", "40", "--out", "x",
        ];
        // Each required option missing in turn (an option and its value).
        for (at, needle) in [
            (1, "--scene cube is required"),
            (3, "--route <name> is required"),
            (5, "--fps <n> is required"),
            (7, "--from <s> is required"),
            (9, "--to <s> is required"),
            (11, "--out <dir> is required"),
        ] {
            let mut args = full.to_vec();
            args.drain(at..at + 2);
            let error = error_of(&args);
            assert!(
                error.message.contains(needle),
                "{args:?}: {}",
                error.message
            );
            assert_eq!(error.command, Some(Subcommand::Record));
        }
        for (args, needle) in [
            (&["--scene", "hills"][..], "not `hills`: use --scene cube"),
            (
                &["--fps", "24"],
                "use 1, 2, 3, 4, 5, 6, 10, 12, 15, 20, 30, 60",
            ),
            (&["--fps", "0"], "--fps 0 is not supported"),
            (&["--fps", "120"], "--fps 120 is not supported"),
            (&["--from", "-1"], "0 s or more"),
            (&["--to", "0"], "must lie after --from 0"),
            (&["--view", "pretty"], "unknown view"),
            (&["--width", "0"], "not supported"),
            (&["--route", "moon"], "unknown route"),
            (&["--frames", "3"], "unknown option `--frames`"),
        ] {
            // The bad option takes the place of the good one of `full`, or is added to it.
            let mut line: Vec<&str> = Vec::new();
            let mut rest = full.iter().copied();
            while let Some(arg) = rest.next() {
                if arg == args[0] {
                    rest.next();
                    continue;
                }
                line.push(arg);
            }
            line.extend_from_slice(args);
            let error = error_of(&line);
            assert!(
                error.message.contains(needle),
                "{line:?}: {}",
                error.message
            );
        }
    }

    #[test]
    fn unknown_commands_and_options_are_named() {
        assert_eq!(
            error_of(&["frobnicate"]).message,
            "unknown command `frobnicate`"
        );
        assert_eq!(
            error_of(&["--verbose"]).message,
            "unknown option `--verbose`"
        );
        assert_eq!(error_of(&["walk"]).message, "unknown command `walk`");
        assert!(error_of(&["frobnicate"]).hint().contains("--help"));
        assert!(
            error_of(&["caps", "--x"])
                .hint()
                .contains(Subcommand::Caps.synopsis())
        );
    }

    #[cfg(windows)]
    #[test]
    fn arguments_that_are_not_unicode_are_rejected_or_kept_as_paths() {
        use std::os::windows::ffi::OsStringExt;

        // An unpaired surrogate: valid in a Windows path, not valid Unicode.
        let odd = OsString::from_wide(&[0x0061, 0xD800]);
        let error = parse([odd.clone()]).expect_err("not a command name");
        assert!(error.message.starts_with("unknown command"));
        let error = parse([OsString::from("caps"), odd.clone()]).expect_err("not an option");
        assert!(error.message.starts_with("unexpected argument"));
        let parsed = parse([OsString::from("caps"), OsString::from("--out"), odd.clone()]);
        assert_eq!(
            parsed,
            Ok(Command::Caps(CapsArgs {
                out: Some(PathBuf::from(odd)),
                json: None,
            }))
        );
    }
}
