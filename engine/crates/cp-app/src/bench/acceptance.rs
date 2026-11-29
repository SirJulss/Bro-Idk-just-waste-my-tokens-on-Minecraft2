//! `cpe bench --scene cube --acceptance` (docs/STREAMING.md §8.5, §9): runs the gates that
//! `cpe` can measure, prints a pass/fail table and writes `acceptance.json` with the reports it
//! used (`e3-<name>.json`) next to it.
//!
//! [`run`] produces the reports ([`Reports`]); [`evaluate`] turns them into [`Gate`]s and is a
//! pure function of the reports, so it is tested on recorded pass and fail fixtures.
//!
//! | report | what makes it |
//! |---|---|
//! | `flight`, `lowpass`, `descent`, `edge`, `edits` | the paced real-time route benches, Hi-Z off |
//! | `<route>-hiz` | the same four flying routes with Hi-Z on (A8's GPU P95 decision) |
//! | `check-<route>` | `--check` on `flight`, `lowpass`, `descent` and `edge` (A1 on all four routes, §14 K3) |
//! | `holes-<route>`, `holes-no-walls` | the holes probe on the same four routes, and its self-test with its test switch |
//! | `pop`, `pop-flat`, `silhouette` | the pop probe on `flight` and on `cube_flat`, the bias probe |
//! | `fade` | the fade probe on `flight`, `lowpass`, `descent` and `edge`, families pooled (A9's luminance step of route families) |
//! | `throughput` | `--throughput` |
//! | `hiz-images` | 8 settled showcase shots rendered with Hi-Z off and on, and 100 `lowpass` frames replayed by two sessions, one with Hi-Z off and one with Hi-Z on throughout |
//! | `determinism` | two `lowpass` shots at 42 s from two processes |
//! | `stability` | a static camera 1.5 m over the `+Z/+X` edge: 32 frames after 64 warm-up frames |
//! | `lattice` | a cube shot at lattice offset 21,845 against its copy at the origin ([`crate::bench::lattice`]) |
//! | `flight-warm` | `flight` again in a new process with the disk mesh cache the first run filled |
//! | `cache-entries` | 200 random entries of that cache against fresh builds ([`crate::bench::disk`]) |
//!
//! Gates A12, A15, A17, A18 and A20 are crate tests or the beauty review and are listed as not
//! run by `cpe`; A9 adds the crate tests of its first two criteria, A13 the six-face test and
//! A16 the Inline log test, which are cp-render's and cp-stream's.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cp_core::math::DVec3;
use cp_render::debug_view::DebugView;
use cp_render::headless::RgbaImage;
use cp_render::voxel::{DrawMode, VisibleCounts};

use crate::bench::stream::{
    CacheDir, CubeSession, DiskCache, SessionOptions, check_replay, route_bench,
};
use crate::bench::{BenchInfo, REPORT_SCHEMA, disk, lattice, throughput};
use crate::cli::{BenchArgs, CubeBench, ProbeArgs, ProbeKind};
use crate::json::Json;
use crate::metrics::{ImageDiff, image_difference, temporal_stability};
use crate::probe::{fade, holes, pop, silhouette};
use crate::scene::cube::{CubeCamera, ROUTE_FOV_Y, ROUTE_HZ, RouteName, SunAt};
use crate::scene::generators::CubeGenerator;
use crate::{Failure, write_file};

/// The routes of the real-time benches, the edits route last.
pub const BENCH_ROUTES: [RouteName; 5] = [
    RouteName::Flight,
    RouteName::Lowpass,
    RouteName::Descent,
    RouteName::Edge,
    RouteName::Edits,
];
/// The pop probe of the acceptance samples every this many frames (the probe's default is 15).
/// A fade lasts 15 frames, so a sample every 15th frame meets a family once at most and misses
/// those that another four of the same frame take; since the pressure levers act early, fewer
/// skyline nodes split and the default sampling found 183 families on the flight, fewer than
/// the 200 gate A10 asks for. Every 5th frame finds 223.
pub const POP_EVERY: u32 = 5;
/// The routes A2 and A8 compare.
pub const FLYING_ROUTES: [RouteName; 4] = [
    RouteName::Flight,
    RouteName::Lowpass,
    RouteName::Descent,
    RouteName::Edge,
];
/// The showcase shots of A8's image comparison.
pub const HIZ_SHOTS: [usize; 8] = [0, 2, 3, 4, 5, 8, 11, 15];
/// Route frames of A8's image comparison, from [`HIZ_ROUTE_START_S`] on `lowpass`.
pub const HIZ_ROUTE_FRAMES: u32 = 100;
/// See [`HIZ_ROUTE_FRAMES`].
pub const HIZ_ROUTE_START_S: f64 = 30.0;
/// The route shot of A16, twice.
pub const DETERMINISM_SHOT: (RouteName, f64) = (RouteName::Lowpass, 42.0);
/// Frames of A13: warm-up, then measured.
pub const STABILITY_FRAMES: (usize, usize) = (64, 32);
/// Frames of the holes probe's self-test with its test switch.
pub const NO_WALLS_FRAMES: u32 = 600;
/// A paced run holds 60 Hz (gates A4 and A5) when at most this share of its frames start late
/// (`frames.late_share`, more than 1 ms after their schedule) ...
pub const SCHEDULE_LATE_SHARE: f64 = 0.01;
/// ... and none starts more than one frame period late (ms): its camera still moves on by
/// 1/60 s, so a run that falls behind flies slower than its route says.
pub const SCHEDULE_LATE_MS: f64 = 1_000.0 / 60.0;

/// How a gate came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    /// Every check holds.
    Pass,
    /// A check fails or a measured field is missing.
    Fail,
    /// Only reported values (no threshold decides).
    Reported,
    /// A report it needs is missing, or the gate is not measured by `cpe`.
    NotRun,
}

impl Status {
    /// The word of the table.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "FAIL",
            Self::Reported => "reported",
            Self::NotRun => "not run",
        }
    }
}

/// A threshold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Rule {
    /// `value <= limit`.
    AtMost(f64),
    /// `value < limit`.
    Below(f64),
    /// `value >= limit`.
    AtLeast(f64),
    /// `value == limit`.
    Equals(f64),
    /// No threshold: the value is reported.
    Report,
}

impl Rule {
    fn holds(self, value: f64) -> Option<bool> {
        match self {
            Self::AtMost(limit) => Some(value <= limit),
            Self::Below(limit) => Some(value < limit),
            Self::AtLeast(limit) => Some(value >= limit),
            Self::Equals(limit) => Some(value == limit),
            Self::Report => None,
        }
    }

    fn describe(self) -> String {
        match self {
            Self::AtMost(limit) => format!("<= {limit}"),
            Self::Below(limit) => format!("< {limit}"),
            Self::AtLeast(limit) => format!(">= {limit}"),
            Self::Equals(limit) => format!("= {limit}"),
            Self::Report => "reported".to_owned(),
        }
    }
}

/// One measured value of a gate against its threshold.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    /// What is measured (`flight: stream.resident.max`).
    pub what: String,
    /// The value; `None` when the report lacks it.
    pub value: Option<f64>,
    /// The threshold.
    pub rule: Rule,
    /// Whether it holds; `None` for reported values and missing ones.
    pub pass: Option<bool>,
}

/// One gate of §9.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    /// `A1` … `A20`.
    pub id: &'static str,
    /// Its name in §9.
    pub name: &'static str,
    /// The outcome.
    pub status: Status,
    /// The checks.
    pub checks: Vec<Check>,
    /// Reports it needed that are missing.
    pub missing: Vec<String>,
    /// What else to know.
    pub note: &'static str,
}

/// The reports of an acceptance run by name ([`BENCH_ROUTES`] ids, `check-flight`, `holes`,
/// …); a failed step is a report with an `error` field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reports {
    /// The reports.
    pub map: BTreeMap<String, Json>,
}

impl Reports {
    /// Adds or replaces report `name`.
    pub fn insert(&mut self, name: &str, report: Json) {
        self.map.insert(name.to_owned(), report);
    }

    /// Report `name`, unless it is missing or failed.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Json> {
        self.map
            .get(name)
            .filter(|report| report.get("error").is_none())
    }

    fn number(&self, name: &str, path: &str) -> Option<f64> {
        let value = self.get(name)?.at(path)?;
        value
            .as_f64()
            .or_else(|| value.as_bool().map(|b| if b { 1.0 } else { 0.0 }))
    }
}

/// Collects the checks of one gate.
struct GateBuilder<'a> {
    reports: &'a Reports,
    checks: Vec<Check>,
    missing: Vec<String>,
}

impl<'a> GateBuilder<'a> {
    fn new(reports: &'a Reports) -> Self {
        Self {
            reports,
            checks: Vec::new(),
            missing: Vec::new(),
        }
    }

    fn need(&mut self, name: &str) -> bool {
        let present = self.reports.get(name).is_some();
        if !present && !self.missing.iter().any(|known| known == name) {
            self.missing.push(name.to_owned());
        }
        present
    }

    /// The field `path` of report `name` against `rule`.
    fn check(&mut self, name: &str, path: &str, rule: Rule) {
        if !self.need(name) {
            return;
        }
        let value = self.reports.number(name, path);
        self.push(format!("{name}: {path}"), value, rule);
    }

    /// A value computed from reports (all of `names` must be present).
    fn derived(&mut self, names: &[&str], what: String, value: Option<f64>, rule: Rule) {
        let mut present = true;
        for name in names {
            present &= self.need(name);
        }
        if present {
            self.push(what, value, rule);
        }
    }

    fn push(&mut self, what: String, value: Option<f64>, rule: Rule) {
        let pass = match (value, rule) {
            (_, Rule::Report) => None,
            (Some(value), rule) => rule.holds(value),
            (None, _) => Some(false),
        };
        self.checks.push(Check {
            what,
            value,
            rule,
            pass,
        });
    }

    fn finish(self, id: &'static str, name: &'static str, note: &'static str) -> Gate {
        let status = if !self.missing.is_empty() {
            Status::NotRun
        } else if self.checks.iter().any(|check| check.pass == Some(false)) {
            Status::Fail
        } else if self.checks.iter().all(|check| check.pass.is_none()) {
            Status::Reported
        } else {
            Status::Pass
        };
        Gate {
            id,
            name,
            status,
            checks: self.checks,
            missing: self.missing,
            note,
        }
    }
}

/// A gate `cpe` does not measure.
fn not_run(id: &'static str, name: &'static str, note: &'static str) -> Gate {
    Gate {
        id,
        name,
        status: Status::NotRun,
        checks: Vec::new(),
        missing: Vec::new(),
        note,
    }
}

/// The ratio `a / b` of two fields, `None` when either is missing; `if_empty` when `b` is 0.
fn ratio(reports: &Reports, name: &str, a: &str, b: &str, if_empty: f64) -> Option<f64> {
    let (a, b) = (reports.number(name, a)?, reports.number(name, b)?);
    Some(if b == 0.0 { if_empty } else { a / b })
}

/// Evaluates the gates of §9 on `reports` (see the module documentation).
#[must_use]
pub fn evaluate(reports: &Reports) -> Vec<Gate> {
    let mut gates = Vec::new();

    let mut g = GateBuilder::new(reports);
    for route in FLYING_ROUTES {
        let holes = format!("holes-{}", route.id());
        let check = format!("check-{}", route.id());
        g.check(&holes, "totals.magenta_pixels", Rule::Equals(0.0));
        g.check(
            &holes,
            "totals.enclosed_background_pixels",
            Rule::Equals(0.0),
        );
        g.check(&holes, "totals.enclosed_cutout_pixels", Rule::Report);
        g.check(&check, "validation.invariant_failures", Rule::Equals(0.0));
        g.check(&check, "validation.removed_while_drawn", Rule::Equals(0.0));
        g.check(&check, "background.enclosed_pixels", Rule::Equals(0.0));
        g.check(&check, "background.enclosed_cutout_pixels", Rule::Report);
        g.check(&check, "background.sight.solid", Rule::Report);
        g.check(&check, "background.sight.unsealed", Rule::Report);
        g.check(&check, "background.sight.clear", Rule::Report);
        g.check(&check, "background.sight.clear_under_leaf", Rule::Report);
        g.check(&check, "background.sight.clear_no_lid", Rule::Report);
    }
    let found = reports
        .number("holes-no-walls", "totals.magenta_pixels")
        .and_then(|m| {
            Some(m + reports.number("holes-no-walls", "totals.enclosed_background_pixels")?)
        });
    g.derived(
        &["holes-no-walls"],
        "holes-no-walls: cracks found with the test switch (magenta + enclosed)".to_owned(),
        found,
        Rule::AtLeast(1.0),
    );
    gates.push(g.finish(
        "A1",
        "seamless",
        "on flight, lowpass, descent and edge (14 K3): enclosed background pixels are holes \
         unless their line of sight passed through cutout geometry (reported apart); every \
         invariant failure of --check fails, its settle included; the lines of sight of the \
         holes of --check are traced through the shown cut as a diagnosis (sight.solid: a \
         drawn surface lies on them, a crack; sight.clear: none does, sky through a gap); \
         binds only once cp-render's Holes test shows 0 magenta pixels on a watertight scene \
         and more on a cracked one (WP-F)",
    ));

    let mut g = GateBuilder::new(reports);
    for route in FLYING_ROUTES {
        let name = route.id();
        g.check(name, "stream.resident.max", Rule::AtMost(5_500.0));
        g.check(name, "stream.in_frustum.max", Rule::AtMost(1_400.0));
        g.check(name, "stream.budget_limited_share", Rule::AtMost(0.02));
        g.check(name, "stream.refusals.sink_total", Rule::Equals(0.0));
        g.check(name, "stream.bias.share_at_most_1_2", Rule::AtLeast(0.9));
    }
    gates.push(g.finish("A2", "chunk budgets", ""));

    let mut g = GateBuilder::new(reports);
    g.check("throughput", "saturated.count", Rule::AtLeast(1.0));
    g.check("throughput", "saturated.mean", Rule::AtLeast(1_500.0));
    g.check("throughput", "saturated.min", Rule::AtLeast(1_200.0));
    gates.push(g.finish("A3", "throughput", "non-empty meshes accepted per second"));

    let mut g = GateBuilder::new(reports);
    g.check("lowpass", "stream.lag.share_p99", Rule::AtMost(0.01));
    g.check("lowpass", "stream.lag.share_max", Rule::AtMost(0.03));
    g.check("lowpass", "stream.lag.e_eye_max", Rule::AtMost(1.5));
    // The contract's population (14 K3): the refinements whose leaf lagged in a frame.
    g.check(
        "lowpass",
        "stream.lag.refine_ms_lagging_p99",
        Rule::AtMost(250.0),
    );
    g.check("lowpass", "stream.lag.refine_ms_max", Rule::AtMost(500.0));
    g.check("lowpass", "stream.lag.refinements", Rule::Report);
    g.check("lowpass", "stream.lag.refinements_lagging", Rule::Report);
    g.check("lowpass", "stream.lag.refine_ms_p99", Rule::Report);
    g.derived(
        &["lowpass"],
        "lowpass: fast fades / transitions of the measured frames".to_owned(),
        ratio(
            reports,
            "lowpass",
            "stream.frame_fast_fades",
            "stream.frame_transitions",
            0.0,
        ),
        Rule::AtMost(0.02),
    );
    g.check(
        "lowpass",
        "stream.frame_instant_switches",
        Rule::Equals(0.0),
    );
    g.check(
        "lowpass",
        "frames.late_share",
        Rule::AtMost(SCHEDULE_LATE_SHARE),
    );
    g.check(
        "lowpass",
        "frames.late_ms_max",
        Rule::AtMost(SCHEDULE_LATE_MS),
    );
    gates.push(g.finish(
        "A4",
        "no LOD lag at 321 m/s",
        "the run must hold 60 Hz: a late frame still moves the camera by 1/60 s, which lowers \
         the speed the stream has to keep up with; the refine latency P99 is taken over the \
         refinements whose leaf had e_eye > 1 in a frame (14 K3, the contract's population); \
         the P99 over every refinement (0 for one that never lagged) is reported",
    ));

    let mut g = GateBuilder::new(reports);
    for name in ["descent", "flight"] {
        g.check(name, "frames.frame_ms.p99", Rule::Below(16.6));
        g.check(name, "frames.over_20", Rule::Equals(0.0));
        g.check(name, "frames.unknown_frames", Rule::Equals(0.0));
        g.check(name, "frames.late_share", Rule::AtMost(SCHEDULE_LATE_SHARE));
        g.check(name, "frames.late_ms_max", Rule::AtMost(SCHEDULE_LATE_MS));
    }
    gates.push(g.finish(
        "A5",
        "frame time while streaming",
        "valid only on an idle machine (contract §10 rule 8); a frame whose GPU timestamps did \
         not arrive counts with the CPU's upper bound of its GPU time (bounded_frames), one \
         with neither is unknown and fails",
    ));

    let mut g = GateBuilder::new(reports);
    g.check("flight", "cpu.selection_us.p99", Rule::AtMost(500.0));
    g.check(
        "flight",
        "cpu.items_and_uploads_us.p99",
        Rule::AtMost(800.0),
    );
    g.check("flight", "frames.cpu_frame_ms.p99", Rule::AtMost(4.0));
    gates.push(g.finish("A6", "frame-thread CPU", ""));

    let mut g = GateBuilder::new(reports);
    // Both Hi-Z settings: A8 decides the default after the fact, and only the Hi-Z run has the
    // cost of the two phases (hiz, cull_late).
    for name in ["flight", "flight-hiz"] {
        let path_a = reports
            .get(name)
            .and_then(|report| report.get("draw_path"))
            .and_then(Json::as_str)
            .map(|path| if path == "a" { 1.0 } else { 0.0 });
        g.derived(
            &[name],
            format!("{name}: drawn on path A"),
            path_a,
            Rule::Equals(1.0),
        );
        g.check(name, "gpu_ms.visibility.p99_all", Rule::AtMost(0.25));
        g.check(name, "gpu_ms.gbuffer_both.p99_all", Rule::Report);
    }
    gates.push(g.finish(
        "A7",
        "visibility GPU",
        "on flight with Hi-Z off and on; P99 over every measured frame, frames without GPU \
         timestamps counted as the slowest (missing when they reach the 99th percentile); the \
         G-buffer P99 is reported against contract §7's 1.9 ms; above it is a recorded \
         deviation, not a fail",
    ));

    let mut g = GateBuilder::new(reports);
    g.check("hiz-images", "images.max_share", Rule::AtMost(0.000_05));
    g.check("hiz-images", "images.blocks", Rule::Equals(0.0));
    // The route frames prove something only if the Hi-Z replay culled items with a history it
    // kept over the moving camera, and if both replays streamed the same chunks.
    g.check(
        "hiz-images",
        "route_frames.hiz_culled_items",
        Rule::AtLeast(1.0),
    );
    g.check(
        "hiz-images",
        "route_frames.replays_identical",
        Rule::Equals(1.0),
    );
    for route in FLYING_ROUTES {
        let on = format!("{}-hiz", route.id());
        let off = route.id();
        let difference = reports
            .number(&on, "frames.gpu_total_ms.p95")
            .zip(reports.number(off, "frames.gpu_total_ms.p95"))
            .map(|(on, off)| on - off);
        g.derived(
            &[off, &on],
            format!("{off}: GPU P95 with Hi-Z minus without (ms; the default is on iff <= 0 on every route)"),
            difference,
            Rule::Report,
        );
    }
    gates.push(g.finish(
        "A8",
        "Hi-Z",
        "the zero-fragment test of culled items is cp-render's; the route frames come from two \
         sessions that replay lowpass deterministically, one with Hi-Z on throughout; the \
         integrator flips the default iff every GPU P95 difference is <= 0",
    ));

    let mut g = GateBuilder::new(reports);
    g.check(
        "fade",
        "summary.families_measured",
        Rule::AtLeast(fade::MIN_FAMILIES as f64),
    );
    g.check(
        "fade",
        "summary.share_within_limit",
        Rule::AtLeast(fade::SHARE_LIMIT),
    );
    g.check("fade", "summary.replays_identical", Rule::Equals(1.0));
    g.check("fade", "summary.max_step.p99", Rule::Report);
    g.check("fade", "summary.max_step.max", Rule::Report);
    g.check("fade", "summary.below_resolution", Rule::Report);
    g.check("fade", "summary.released_unseen", Rule::Report);
    g.check("fade", "summary.above_limit.families", Rule::Report);
    g.check(
        "fade",
        "summary.above_limit.largest_in_ramp_end_frame",
        Rule::Report,
    );
    g.check("fade", "summary.fast_fades", Rule::Report);
    g.check(
        "fade",
        "summary.projection_max_step.share_within_limit",
        Rule::Report,
    );
    g.check("fade", "summary.stray_pixels", Rule::Report);
    gates.push(g.finish(
        "A9",
        "exact fades",
        "the route criterion on flight, lowpass, descent and edge, their families pooled: per \
         family the largest per-frame luminance step after TAA (over its ramp and 8 frames \
         after it, net of the change the camera's motion brings) as a share of the luminance \
         it shows at the end of a 32-frame tail must be <= 0.25 in 99 % of at least 200 \
         measured families; four lockstep replays per route (the fade and its start state \
         with the route's history, start and end state as single jittered frames), in \
         episodes after which both histories start anew; the overdraw and partition criteria \
         are cp-render's GPU test and cp-stream's partition test",
    ));

    let mut g = GateBuilder::new(reports);
    g.check("pop", "summary.families", Rule::AtLeast(200.0));
    g.check("pop", "summary.displacement_cells.p95", Rule::AtMost(0.5));
    g.check("pop", "summary.displacement_cells.max", Rule::AtMost(1.0));
    g.check("pop", "summary.row_difference_cells.p95", Rule::Report);
    g.check("pop", "summary.row_difference_cells.max", Rule::Report);
    g.check("pop-flat", "summary.analytic.columns", Rule::AtLeast(1.0));
    g.check(
        "pop-flat",
        "summary.analytic.max_error_px",
        Rule::AtMost(0.5),
    );
    let cameras = ratio(
        reports,
        "silhouette",
        "summary.cameras_passing",
        "summary.cameras",
        0.0,
    );
    g.derived(
        &["silhouette"],
        "silhouette: share of cameras comparing bias 1.15 with 1.00 within p95 <= 6 px and max \
         <= 12 px"
            .to_owned(),
        cameras,
        Rule::Equals(1.0),
    );
    g.check(
        "silhouette",
        "summary.cameras_comparing_the_biases",
        Rule::Report,
    );
    gates.push(g.finish(
        "A10",
        "silhouette deviation",
        "the displacement is the distance between the two skylines as curves in the image (14 \
         K3); the row difference of one column (reported) counts a sideways step of a tower, a \
         cliff or the limb as its whole height; the bias probe runs with the caps lifted and \
         a camera passes only at the effective biases 1.15 and 1.00 with the levers idle",
    ));

    let mut g = GateBuilder::new(reports);
    g.check("edits", "stream.receipts", Rule::AtLeast(1.0));
    g.check("edits", "stream.group_frames_max", Rule::AtMost(2.0));
    let applied = reports
        .number("edits", "stream.groups_applied")
        .zip(reports.number("edits", "stream.receipts"))
        .map(|(groups, receipts)| groups - receipts);
    g.derived(
        &["edits"],
        "edits: edit groups applied minus receipts".to_owned(),
        applied,
        Rule::AtLeast(0.0),
    );
    gates.push(g.finish(
        "A11",
        "edits",
        "a group's meshes become visible in one frame by construction (RenderSink::apply_group)",
    ));

    gates.push(not_run("A12", "generator", "cp-worldgen cube tests"));

    let mut g = GateBuilder::new(reports);
    g.check("lattice", "identical", Rule::Equals(1.0));
    g.check("lattice", "copy_corner_lattice", Rule::Report);
    g.check("lattice", "chunks_copied", Rule::Report);
    g.check("lattice", "stream_vs_shot_at_offset.pixels", Rule::Report);
    g.check("lattice", "draw_order_sensitivity.pixels", Rule::Report);
    g.check("stability", "stable_share", Rule::AtLeast(0.999));
    gates.push(g.finish(
        "A13",
        "precision and six faces",
        "the corner shot at lattice 21,845 against its identical copy moved to the origin \
         (equal bytes; both drawn from the streamed chunks of the shot in one insertion order, \
         the streamed image and the draw-order ties reported) and the temporal stability are \
         cpe's; the six-face test is cp-render's",
    ));

    let mut g = GateBuilder::new(reports);
    let hits = reports
        .number("flight-warm", "stream.disk_hits")
        .and_then(|hits| {
            let misses = reports.number("flight-warm", "stream.disk_misses")?;
            Some(if hits + misses == 0.0 {
                0.0
            } else {
                hits / (hits + misses)
            })
        });
    g.derived(
        &["flight-warm"],
        "flight-warm: disk hits among level >= 3 lookups".to_owned(),
        hits,
        Rule::AtLeast(0.9),
    );
    g.check(
        "cache-entries",
        "sampled",
        Rule::AtLeast(disk::SAMPLE as f64),
    );
    let unequal = reports
        .number("cache-entries", "sampled")
        .zip(reports.number("cache-entries", "byte_equal"))
        .map(|(sampled, equal)| sampled - equal);
    g.derived(
        &["cache-entries"],
        "cache-entries: sampled entries not byte-equal to a fresh build".to_owned(),
        unequal,
        Rule::Equals(0.0),
    );
    g.check("cache-entries", "within_budget", Rule::Equals(1.0));
    g.check("cache-entries", "byte_equal_void_records", Rule::Report);
    gates.push(g.finish(
        "A14",
        "disk mesh cache",
        "200 random entries of the cache after the second flight against fresh builds, key \
         and value; the torn-tail, corruption and lock tests are cp-save's and cp-stream's",
    ));

    gates.push(not_run("A15", "simulation residency", "cp-stream test"));

    let mut g = GateBuilder::new(reports);
    g.check("determinism", "identical", Rule::Equals(1.0));
    for route in FLYING_ROUTES {
        g.check(
            &format!("check-{}", route.id()),
            "validation.walk_mismatches",
            Rule::Equals(0.0),
        );
    }
    gates.push(g.finish(
        "A16",
        "determinism",
        "the identical sink command logs of Inline runs are cp-stream's test",
    ));

    gates.push(not_run("A17", "budget forecast", "cp-stream Heimat test"));
    gates.push(not_run(
        "A18",
        "E2 unchanged",
        "hills and structures shots against the pre-E3 images and the calib bench",
    ));

    let mut g = GateBuilder::new(reports);
    g.check(
        "flight",
        "vram.total",
        Rule::Below(3.0 * f64::from(1_u32 << 30)),
    );
    g.check("flight", "pool.use_max_share", Rule::AtMost(0.6));
    gates.push(g.finish("A19", "memory", ""));

    gates.push(not_run("A20", "beauty", "the E3 beauty review"));
    gates
}

/// The pass/fail table of `gates`.
#[must_use]
pub fn table(gates: &[Gate]) -> String {
    let mut out = String::new();
    for gate in gates {
        let _ = writeln!(out, "{:<4} {:<9} {}", gate.id, gate.status.id(), gate.name);
        for check in &gate.checks {
            let value = check
                .value
                .map_or_else(|| "missing".to_owned(), |value| format!("{value:.6}"));
            let verdict = match check.pass {
                Some(true) => "ok",
                Some(false) => "FAIL",
                None => "",
            };
            let _ = writeln!(
                out,
                "       {}: {} ({}) {verdict}",
                check.what,
                value.trim_end_matches('0').trim_end_matches('.'),
                check.rule.describe()
            );
        }
        if !gate.missing.is_empty() {
            let _ = writeln!(out, "       missing: {}", gate.missing.join(", "));
        }
        if !gate.note.is_empty() {
            let _ = writeln!(out, "       note: {}", gate.note);
        }
    }
    out
}

/// `gates` as JSON.
#[must_use]
pub fn gates_json(gates: &[Gate]) -> Json {
    Json::Array(
        gates
            .iter()
            .map(|gate| {
                Json::object()
                    .with("id", gate.id)
                    .with("name", gate.name)
                    .with("status", gate.status.id())
                    .with("note", gate.note)
                    .with(
                        "missing",
                        gate.missing
                            .iter()
                            .map(|name| Json::from(name.as_str()))
                            .collect::<Vec<_>>(),
                    )
                    .with(
                        "checks",
                        gate.checks
                            .iter()
                            .map(|check| {
                                Json::object()
                                    .with("what", check.what.as_str())
                                    .with("value", check.value)
                                    .with("limit", check.rule.describe())
                                    .with("pass", check.pass)
                            })
                            .collect::<Vec<_>>(),
                    )
            })
            .collect(),
    )
}

/// Renders `frames` frames of `camera` with Hi-Z `hiz` and reads the last one back.
fn hiz_capture(
    session: &mut CubeSession,
    camera: &CubeCamera,
    sun: SunAt,
    hiz: bool,
    frames: usize,
) -> Result<RgbaImage, Failure> {
    session.renderer.set_hiz(hiz);
    for _ in 0..frames {
        session.render(camera, sun)?;
        session
            .renderer
            .wait_for_gpu(&session.gpu)
            .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    }
    session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))
}

fn diff_json(name: &str, diff: &ImageDiff) -> Json {
    Json::object()
        .with("name", name)
        .with("pixels", diff.pixels)
        .with("share", diff.share())
        .with("blocks", diff.blocks)
        .with("max_channel", diff.max_channel)
}

/// The options of A8's sessions: path A, Hi-Z `hiz`, no temporal anti-aliasing, no disk cache.
fn hiz_session(
    width: u32,
    height: u32,
    generator: Option<CubeGenerator>,
    hiz: bool,
) -> SessionOptions {
    SessionOptions {
        width,
        height,
        path: Some(DrawMode::A),
        hiz: Some(hiz),
        temporal_aa: false,
        generator,
        disk: DiskCache::Off,
        view: DebugView::Off,
    }
}

/// What A8's image comparisons found: the largest share of differing pixels and its image's
/// difference, and the differing 2 x 2 blocks of every image.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct HizDiffs {
    worst: ImageDiff,
    blocks: usize,
}

impl HizDiffs {
    fn add(&mut self, diff: ImageDiff) {
        self.blocks += diff.blocks;
        if diff.share() >= self.worst.share() {
            self.worst = diff;
        }
    }
}

/// A8's settled showcase shots, each rendered with Hi-Z off and then on in one session (path A,
/// no temporal anti-aliasing): the camera stands, so the three Hi-Z frames after the switch
/// (which resets the history) cull with the history of the frames before.
fn hiz_shots(
    width: u32,
    height: u32,
    generator: Option<CubeGenerator>,
    diffs: &mut HizDiffs,
) -> Result<Vec<Json>, Failure> {
    let mut session = CubeSession::open(&hiz_session(width, height, generator, false))?;
    let mut shots = Vec::new();
    let mut outcome = Ok(());
    for index in HIZ_SHOTS {
        let shot = session.world.showcase(index);
        let compared = shot
            .ok_or_else(|| Failure::new(format!("no showcase shot {index}")))
            .and_then(|shot| {
                session.settle(&shot.camera)?;
                let off = hiz_capture(&mut session, &shot.camera, shot.sun, false, 1)?;
                let on = hiz_capture(&mut session, &shot.camera, shot.sun, true, 3)?;
                Ok(image_difference(
                    &off.pixels,
                    &on.pixels,
                    off.width,
                    off.height,
                ))
            });
        match compared {
            Ok(diff) => {
                diffs.add(diff);
                shots.push(diff_json(&format!("showcase {index}"), &diff));
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    session.close()?;
    outcome.map(|()| shots)
}

/// What one of A8's route replays did in one frame: what it streamed and what path A counted.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ReplayFrame {
    /// The stream's counts: resident, drawn, in-frustum, hidden, sink operations, upload bytes.
    stream: [u64; 6],
    /// Path A's counters of the frame, if they arrived.
    counts: Option<VisibleCounts>,
}

/// Renders the next frame of a route replay at route time `t` and reads it back.
fn replay_frame(
    session: &mut CubeSession,
    camera: &CubeCamera,
    t: f64,
) -> Result<(RgbaImage, ReplayFrame), Failure> {
    let (report, stats) = session.frame(camera, SunAt::Clock(t))?;
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    let image = session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))?;
    let counts = session
        .renderer
        .latest_gpu_counts()
        .filter(|counts| counts.frame == stats.frame);
    let stream = [
        u64::from(report.resident),
        u64::from(report.drawn),
        u64::from(report.in_frustum),
        u64::from(report.hidden),
        u64::from(report.sink_ops),
        report.upload_bytes,
    ];
    Ok((image, ReplayFrame { stream, counts }))
}

/// A8's route frames: two sessions settle at `lowpass` at [`HIZ_ROUTE_START_S`] and replay
/// `frames` of its frames ([`HIZ_ROUTE_FRAMES`]) in Deterministic mode, so that they stream the
/// same chunks (I12); one renders with Hi-Z off, the other with Hi-Z on from its first frame
/// and never switched, so that its history carries over the moving camera (a switch resets it
/// and the next frame culls nothing). Frame `k` of the two is compared.
fn hiz_route(
    width: u32,
    height: u32,
    generator: Option<CubeGenerator>,
    frames: u32,
    diffs: &mut HizDiffs,
) -> Result<Json, Failure> {
    let mut off = CubeSession::open(&hiz_session(width, height, generator, false))?;
    let mut on = match CubeSession::open(&hiz_session(width, height, generator, true)) {
        Ok(session) => session,
        Err(error) => {
            off.close()?;
            return Err(error);
        }
    };
    let route = off.world.route(RouteName::Lowpass);
    let start = route.camera(HIZ_ROUTE_START_S);
    let settled = [
        crate::shot::replay::settle_deterministically(&mut off, &start),
        crate::shot::replay::settle_deterministically(&mut on, &start),
    ];
    let mut route_worst = 0.0_f64;
    let mut route_blocks = 0;
    let mut differing = 0_usize;
    let mut diverged: Option<u32> = None;
    let mut culled = 0_u64;
    let mut late_draws = 0_u64;
    let mut counted = 0_u32;
    let mut outcome = Ok(());
    for k in 1..=frames {
        let t = HIZ_ROUTE_START_S + f64::from(k) / ROUTE_HZ;
        let camera = route.camera(t);
        let rendered = replay_frame(&mut off, &camera, t)
            .and_then(|a| Ok((a, replay_frame(&mut on, &camera, t)?)));
        let ((image_off, frame_off), (image_on, frame_on)) = match rendered {
            Ok(frames) => frames,
            Err(error) => {
                outcome = Err(error);
                break;
            }
        };
        if frame_off.stream != frame_on.stream && diverged.is_none() {
            diverged = Some(k);
        }
        if let Some(counts) = frame_on.counts {
            counted += 1;
            culled += u64::from(counts.hiz_culled_items);
            late_draws += u64::from(counts.late_draws[0] + counts.late_draws[1]);
        }
        let diff = image_difference(
            &image_off.pixels,
            &image_on.pixels,
            image_off.width,
            image_off.height,
        );
        route_worst = route_worst.max(diff.share());
        route_blocks += diff.blocks;
        differing += usize::from(diff.pixels > 0);
        diffs.add(diff);
    }
    let closed = off.close().and(on.close());
    outcome?;
    closed?;
    Ok(Json::object()
        .with("route", RouteName::Lowpass.id())
        .with("from_s", HIZ_ROUTE_START_S)
        .with("frames", frames)
        .with(
            "method",
            "two sessions settle deterministically at the route's camera of from_s and replay \
             the frames after it in Deterministic mode; one renders with Hi-Z off, the other \
             with Hi-Z on from its first frame and never switched",
        )
        .with("settle_updates", settled[0].updates)
        .with("settled", settled[0].settled && settled[1].settled)
        .with("replays_identical", diverged.is_none())
        .with("first_diverging_frame", diverged)
        .with("hiz_frames_counted", counted)
        .with("hiz_culled_items", culled)
        .with("hiz_late_draws", late_draws)
        .with("max_share", route_worst)
        .with("blocks", route_blocks)
        .with("frames_differing", differing))
}

/// A8's images (see [`hiz_shots`] and [`hiz_route`]).
fn hiz_images(width: u32, height: u32, generator: Option<CubeGenerator>) -> Result<Json, Failure> {
    let mut diffs = HizDiffs::default();
    let shots = hiz_shots(width, height, generator, &mut diffs)?;
    let route = hiz_route(width, height, generator, HIZ_ROUTE_FRAMES, &mut diffs)?;
    Ok(Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("mode", "hiz-images")
        .with("shots", shots)
        .with("route_frames", route)
        .with(
            "images",
            Json::object()
                .with("compared", HIZ_SHOTS.len() + HIZ_ROUTE_FRAMES as usize)
                .with("max_share", diffs.worst.share())
                .with("max_channel", diffs.worst.max_channel)
                .with("blocks", diffs.blocks),
        ))
}

/// A13's temporal part: settled, 64 warm-up frames, then 32 frames whose per-pixel deviation is
/// measured, at a static camera 1.5 m over the ground at the `+u` edge of S's face.
fn stability(width: u32, height: u32, generator: Option<CubeGenerator>) -> Result<Json, Failure> {
    let mut session = CubeSession::open(&SessionOptions {
        width,
        height,
        path: None,
        hiz: Some(false),
        temporal_aa: true,
        generator,
        disk: DiskCache::Off,
        view: DebugView::Off,
    })?;
    let terrain = session.world.terrain().clone();
    let s = terrain.start;
    let a = terrain.column_centre(terrain.half_edge - 0.5);
    let b = terrain.column_centre(s.b);
    let eye = terrain.chart_point(s.face, a, b, terrain.ground_top(s.face, a, b) + 1.5);
    let up = session.world.up_at(eye);
    let along = s.face.u_dir().as_dvec3();
    let horizontal = (along - up * along.dot(up)).normalize();
    let (sin, cos) = (-10.0_f64).to_radians().sin_cos();
    let camera = CubeCamera::look(
        eye,
        horizontal * cos + up * sin,
        up,
        DVec3::ZERO,
        ROUTE_FOV_Y,
    );
    let sun = SunAt::Local {
        elevation_deg: 45.0,
        azimuth_deg: 135.0,
    };
    session.settle(&camera)?;
    let (warm, measured) = STABILITY_FRAMES;
    let mut frames = Vec::with_capacity(measured);
    for frame in 0..warm + measured {
        session.frame(&camera, sun)?;
        session
            .renderer
            .wait_for_gpu(&session.gpu)
            .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
        if frame >= warm {
            let image = session
                .target
                .capture_image(&session.gpu)
                .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))?;
            frames.push(image.pixels);
        }
    }
    session.close()?;
    let slices: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
    let result = temporal_stability(&slices, width, height, 1.0);
    Ok(Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("mode", "stability")
        .with(
            "eye",
            vec![Json::from(eye.x), Json::from(eye.y), Json::from(eye.z)],
        )
        .with("warm_up_frames", warm)
        .with("frames", result.frames)
        .with("limit_steps", 1.0)
        .with("stable_share", result.stable_share)
        .with("max_deviation_steps", result.max_deviation))
}

/// Runs `cpe` (this binary) with `args` and fails when it fails.
fn cpe(args: &[String]) -> Result<(), Failure> {
    let exe = std::env::current_exe()
        .map_err(|error| Failure::new(format!("cannot find the cpe binary: {error}")))?;
    let output = std::process::Command::new(&exe)
        .args(args)
        .output()
        .map_err(|error| Failure::new(format!("cannot run {}: {error}", exe.display())))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Failure::new(format!(
            "`cpe {}` failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// A16's shots: the same route shot from two processes, compared byte by byte.
fn determinism(dir: &Path, width: u32, height: u32) -> Result<Json, Failure> {
    let (route, time) = DETERMINISM_SHOT;
    let mut files = Vec::new();
    for run in 0..2 {
        let path = dir.join(format!("e3-determinism-{run}.png"));
        cpe(&[
            "shot".into(),
            "--scene".into(),
            "cube".into(),
            "--route".into(),
            route.id().into(),
            "--time".into(),
            time.to_string(),
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
            "--out".into(),
            path.display().to_string(),
        ])?;
        let bytes = std::fs::read(&path)
            .map_err(|error| Failure::new(format!("cannot read {}: {error}", path.display())))?;
        files.push((path, bytes));
    }
    let identical = files[0].1 == files[1].1;
    let mut report = Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("mode", "determinism")
        .with("route", route.id())
        .with("time", time)
        .with("identical", identical)
        .with(
            "bytes",
            vec![Json::from(files[0].1.len()), Json::from(files[1].1.len())],
        );
    if !identical {
        let decode = |bytes: &[u8]| crate::image::decode_rgba(bytes).map_err(Failure::new);
        let (w, h, a) = decode(&files[0].1)?;
        let (_, _, b) = decode(&files[1].1)?;
        let flat = |pixels: Vec<[u8; 4]>| pixels.into_iter().flatten().collect::<Vec<u8>>();
        let diff = image_difference(&flat(a), &flat(b), w, h);
        report = report.with("difference", diff_json("route shots", &diff));
    }
    for (path, _) in &files {
        let _ = std::fs::remove_file(path);
    }
    Ok(report)
}

/// A14's second flight: a new process with the disk mesh cache in `cache`.
fn warm_flight(dir: &Path, cache: &Path, args: &BenchArgs) -> Result<Json, Failure> {
    let out = dir.join("e3-flight-warm.json");
    let mut command: Vec<String> = [
        "bench",
        "--scene",
        "cube",
        "--route",
        "flight",
        "--warm-cache",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    command.push(cache.display().to_string());
    command.extend([
        "--width".into(),
        args.width.to_string(),
        "--height".into(),
        args.height.to_string(),
        "--out".into(),
        out.display().to_string(),
    ]);
    if let Some(frames) = args.frames {
        command.extend(["--frames".into(), frames.to_string()]);
    }
    cpe(&command)?;
    let text = std::fs::read_to_string(&out)
        .map_err(|error| Failure::new(format!("cannot read {}: {error}", out.display())))?;
    Json::parse(&text).map_err(|error| Failure::new(format!("{}: {error}", out.display())))
}

/// A report that says why its step failed.
fn failed(error: &Failure) -> Json {
    Json::object().with("error", error.message())
}

/// One line about A13's lattice copy.
fn lattice_line(report: &Json) -> String {
    let number = |path: &str| report.at(path).and_then(Json::as_f64).unwrap_or(f64::NAN);
    let yes = |path: &str| report.at(path).and_then(Json::as_bool) == Some(true);
    format!(
        "lattice: corner shot at lattice {:.0} against its copy moved by {:.0} (corner at {:.0}): \
         {} ({:.0} differing pixels); streamed shot against the copy at its offset {:.0} \
         pixels, the copy in reverse insertion order {:.0}; {:.0} chunks copied up to level \
         {:.0}",
        number("corner_lattice"),
        number("shift"),
        number("copy_corner_lattice"),
        if yes("identical") {
            "identical"
        } else {
            "DIFFERENT"
        },
        number("shot_at_offset_vs_copy_at_origin.pixels"),
        number("stream_vs_shot_at_offset.pixels"),
        number("draw_order_sensitivity.pixels"),
        number("chunks_copied"),
        number("level_max"),
    )
}

/// One line about A14's entries.
fn cache_line(report: &Json) -> String {
    let number = |path: &str| report.at(path).and_then(Json::as_f64).unwrap_or(f64::NAN);
    format!(
        "cache entries: {:.0} of {:.0} sampled entries byte-equal to fresh builds ({:.0} void \
         records), {:.0} keys equal, {:.0} distinct keys in {:.0} packs of {:.1} MB",
        number("byte_equal"),
        number("sampled"),
        number("byte_equal_void_records"),
        number("keys_equal"),
        number("distinct_keys"),
        number("packs"),
        number("pack_bytes_total") / 1.0e6,
    )
}

/// The probe options of the acceptance run.
fn probe_args(args: &BenchArgs, kind: ProbeKind) -> ProbeArgs {
    ProbeArgs {
        kind,
        route: None,
        frames: args.frames,
        every: None,
        families: None,
        generator: None,
        out: None,
        width: args.width,
        height: args.height,
        no_walls: false,
    }
}

/// `cpe bench --scene cube --acceptance` (see the module documentation).
///
/// # Errors
/// A [`Failure`] when the output directory or `acceptance.json` cannot be written; failed
/// steps are recorded in their reports and make their gates fail or not run.
pub fn run(args: &BenchArgs, cube: &CubeBench) -> Result<BenchInfo, Failure> {
    let started = Instant::now();
    let dir: PathBuf = args
        .out
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    std::fs::create_dir_all(&dir)
        .map_err(|error| Failure::new(format!("cannot create {}: {error}", dir.display())))?;
    let mut reports = Reports::default();
    let mut files = Json::object();
    let mut lines = Vec::new();
    let mut record = |name: &str, outcome: Result<Json, Failure>, lines: &mut Vec<String>| {
        let report = match outcome {
            Ok(report) => report,
            Err(error) => {
                lines.push(format!("{name}: FAILED: {error}"));
                log::error!("acceptance step `{name}` failed: {error}");
                failed(&error)
            }
        };
        let path = dir.join(format!("e3-{name}.json"));
        match write_file(&path, report.render().as_bytes()) {
            Ok(()) => {
                files =
                    std::mem::replace(&mut files, Json::Null).with(name, path.display().to_string())
            }
            Err(error) => lines.push(format!("{name}: {error}")),
        }
        reports.insert(name, report);
    };
    let warm_cache = CacheDir::fresh()?;
    let bench = |disk: DiskCache, hiz: bool| SessionOptions {
        width: args.width,
        height: args.height,
        path: args.path,
        hiz: Some(hiz),
        temporal_aa: true,
        generator: cube.generator,
        disk,
        view: DebugView::Off,
    };
    // The real-time routes; the flight fills the cache of A14's second run.
    for (hiz, routes) in [(false, &BENCH_ROUTES[..]), (true, &FLYING_ROUTES[..])] {
        for &route in routes {
            let disk = if route == RouteName::Flight && !hiz {
                DiskCache::Keep(warm_cache.path.clone())
            } else {
                DiskCache::Fresh
            };
            let outcome = CubeSession::open(&bench(disk, hiz)).and_then(|mut session| {
                let measured = route_bench(&mut session, route, args.frames);
                session.close()?;
                let measured = measured?;
                lines.push(measured.line);
                Ok(measured.report)
            });
            let name = if hiz {
                format!("{}-hiz", route.id())
            } else {
                route.id().to_owned()
            };
            record(&name, outcome, &mut lines);
        }
    }
    // A1 on every flying route (14 K3): the deterministic replay with its checks.
    let check = SessionOptions {
        temporal_aa: false,
        ..bench(DiskCache::Fresh, false)
    };
    for route in FLYING_ROUTES {
        let outcome = CubeSession::open(&check).and_then(|mut session| {
            let checked = check_replay(&mut session, route, args.frames);
            session.close()?;
            let checked = checked?;
            lines.push(checked.line);
            Ok(checked.report)
        });
        record(&format!("check-{}", route.id()), outcome, &mut lines);
    }
    let holes_probe = |route: RouteName| ProbeArgs {
        generator: cube.generator,
        route: Some(route),
        // The worst frame goes next to the report, `e3-holes-<route>-worst.png`.
        out: Some(dir.join(format!("e3-holes-{}.json", route.id()))),
        ..probe_args(args, ProbeKind::Holes)
    };
    let no_walls_probe = ProbeArgs {
        no_walls: true,
        frames: Some(
            args.frames
                .map_or(NO_WALLS_FRAMES, |n| n.min(NO_WALLS_FRAMES)),
        ),
        out: None,
        ..holes_probe(RouteName::Flight)
    };
    let pop_probe = ProbeArgs {
        generator: cube.generator,
        every: Some(POP_EVERY),
        ..probe_args(args, ProbeKind::Pop)
    };
    let flat_probe = ProbeArgs {
        generator: Some(CubeGenerator::Flat),
        ..probe_args(args, ProbeKind::Pop)
    };
    let silhouette_probe = ProbeArgs {
        generator: cube.generator,
        frames: None,
        ..probe_args(args, ProbeKind::Silhouette)
    };
    // Without a route the fade probe replays the four flying routes and pools their families
    // (`fade::DEFAULT_ROUTES`): the flight alone measures too few.
    let fade_probe = ProbeArgs {
        generator: cube.generator,
        route: None,
        ..probe_args(args, ProbeKind::Fade)
    };
    let mut probes: Vec<(String, ProbeArgs)> = FLYING_ROUTES
        .iter()
        .map(|&route| (format!("holes-{}", route.id()), holes_probe(route)))
        .collect();
    probes.extend([
        ("holes-no-walls".to_owned(), no_walls_probe),
        ("pop".to_owned(), pop_probe),
        ("pop-flat".to_owned(), flat_probe),
        ("silhouette".to_owned(), silhouette_probe),
        ("fade".to_owned(), fade_probe),
    ]);
    for (name, probe) in probes {
        let outcome = match probe.kind {
            ProbeKind::Holes => holes::run(&probe),
            ProbeKind::Pop => pop::run(&probe),
            ProbeKind::Silhouette => silhouette::run(&probe),
            ProbeKind::Fade => fade::run(&probe),
        }
        .map(|info| {
            lines.extend(info.lines);
            info.report
        });
        record(&name, outcome, &mut lines);
    }
    let outcome = CubeSession::open(&bench(DiskCache::Off, false)).and_then(|mut session| {
        let measured = throughput::measure(&mut session);
        session.close()?;
        let (report, line) = measured?;
        lines.extend(line.lines().map(str::to_owned));
        Ok(report)
    });
    record("throughput", outcome, &mut lines);
    record(
        "hiz-images",
        hiz_images(args.width, args.height, cube.generator),
        &mut lines,
    );
    record(
        "determinism",
        determinism(&dir, args.width, args.height),
        &mut lines,
    );
    record(
        "stability",
        stability(args.width, args.height, cube.generator),
        &mut lines,
    );
    record(
        "lattice",
        lattice::run(args.width, args.height, cube.generator).inspect(|report| {
            lines.push(lattice_line(report));
        }),
        &mut lines,
    );
    record(
        "flight-warm",
        warm_flight(&dir, &warm_cache.path, args),
        &mut lines,
    );
    // A14's entries: the cache as the second flight left it, against fresh builds.
    let compared = CubeSession::open(&bench(DiskCache::Off, false)).and_then(|session| {
        let checked = disk::check(&warm_cache.path, &session);
        session.close()?;
        checked
    });
    record(
        "cache-entries",
        compared.inspect(|report| lines.push(cache_line(report))),
        &mut lines,
    );
    drop(warm_cache);
    let gates = evaluate(&reports);
    let table = table(&gates);
    let count = |status: Status| gates.iter().filter(|gate| gate.status == status).count();
    let report = Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("tool", "cpe bench")
        .with("scene", "cube")
        .with("mode", "acceptance")
        .with("frames_limit", args.frames)
        .with(
            "resolution",
            vec![Json::from(args.width), Json::from(args.height)],
        )
        .with(
            "summary",
            Json::object()
                .with("pass", count(Status::Pass))
                .with("fail", count(Status::Fail))
                .with("reported", count(Status::Reported))
                .with("not_run", count(Status::NotRun)),
        )
        .with("gates", gates_json(&gates))
        .with("reports", files)
        .with("wall_seconds", started.elapsed().as_secs_f64());
    write_file(&args.out, report.render().as_bytes())?;
    lines.push(String::new());
    lines.extend(table.lines().map(str::to_owned));
    Ok(BenchInfo {
        path: args.out.clone(),
        lines,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recorded set of reports that passes every gate `cpe` measures (values from a
    /// hypothetical good run; only the fields the gates read).
    fn passing() -> Reports {
        let route = |resident: f64, frame_p99: f64, gpu_p95: f64| {
            format!(
                r#"{{"schema": 2, "draw_path": "a",
                  "frames": {{"frame_ms": {{"p99": {frame_p99}}}, "over_20": 0,
                              "unknown_frames": 0, "late_share": 0.0005, "late_ms_max": 3.2,
                              "cpu_frame_ms": {{"p99": 2.5}}, "gpu_total_ms": {{"p95": {gpu_p95}}}}},
                  "gpu_ms": {{"visibility": {{"p99": 0.12, "p99_all": 0.12}},
                              "gbuffer_both": {{"p99": 1.7, "p99_all": 1.7}}}},
                  "cpu": {{"selection_us": {{"p99": 310}}, "items_and_uploads_us": {{"p99": 520}}}},
                  "stream": {{"resident": {{"max": {resident}}}, "in_frustum": {{"max": 900}},
                              "budget_limited_share": 0.004, "refusals": {{"sink_total": 0}},
                              "bias": {{"share_at_most_1_2": 0.97}},
                              "lag": {{"share_p99": 0.004, "share_max": 0.02, "e_eye_max": 1.3,
                                       "refine_ms_p99": 0, "refine_ms_max": 410,
                                       "refine_ms_lagging_p99": 180}},
                              "frame_fast_fades": 3, "frame_transitions": 600,
                              "frame_instant_switches": 0,
                              "receipts": 21, "groups_applied": 21, "group_frames_max": 1,
                              "disk_hits": 950, "disk_misses": 50}},
                  "vram": {{"total": 500000000}}, "pool": {{"use_max_share": 0.2}}}}"#
            )
        };
        let mut reports = Reports::default();
        for name in [
            "flight",
            "lowpass",
            "descent",
            "edge",
            "edits",
            "flight-warm",
        ] {
            reports.insert(
                name,
                Json::parse(&route(4000.0, 14.0, 9.0)).expect("fixture"),
            );
        }
        for name in ["flight-hiz", "lowpass-hiz", "descent-hiz", "edge-hiz"] {
            reports.insert(
                name,
                Json::parse(&route(4000.0, 13.0, 8.0)).expect("fixture"),
            );
        }
        for route in FLYING_ROUTES {
            reports.insert(
                &format!("holes-{}", route.id()),
                Json::parse(
                    r#"{"totals": {"magenta_pixels": 0, "enclosed_background_pixels": 0,
                        "enclosed_cutout_pixels": 37}}"#,
                )
                .expect("fixture"),
            );
            reports.insert(
                &format!("check-{}", route.id()),
                Json::parse(
                    r#"{"validation": {"invariant_failures": 0, "removed_while_drawn": 0,
                        "walk_mismatches": 0, "first_error": null},
                        "background": {"enclosed_pixels": 0, "enclosed_cutout_pixels": 12}}"#,
                )
                .expect("fixture"),
            );
        }
        let fixtures = [
            (
                "holes-no-walls",
                r#"{"totals": {"magenta_pixels": 812, "enclosed_background_pixels": 40}}"#,
            ),
            (
                "fade",
                r#"{"summary": {"families_measured": 231, "share_within_limit": 0.996,
                    "replays_identical": true, "max_step": {"p99": 0.19, "max": 0.31},
                    "below_resolution": 80, "fast_fades": 2}}"#,
            ),
            (
                "lattice",
                r#"{"identical": true, "copy_corner_lattice": -11, "chunks_copied": 30,
                    "stream_vs_shot_at_offset": {"pixels": 9},
                    "draw_order_sensitivity": {"pixels": 7}}"#,
            ),
            (
                "cache-entries",
                r#"{"sampled": 200, "byte_equal": 200, "within_budget": true,
                    "byte_equal_void_records": 61}"#,
            ),
            (
                "throughput",
                r#"{"saturated": {"count": 41, "mean": 2210.5, "min": 1450}}"#,
            ),
            (
                "pop",
                r#"{"summary": {"families": 240, "displacement_cells": {"p95": 0.3, "max": 0.9}}}"#,
            ),
            (
                "pop-flat",
                r#"{"summary": {"analytic": {"columns": 3000, "max_error_px": 0}}}"#,
            ),
            (
                "silhouette",
                r#"{"summary": {"cameras": 12, "cameras_passing": 12,
                    "cameras_comparing_the_biases": 12}}"#,
            ),
            (
                "hiz-images",
                r#"{"images": {"max_share": 0.00001, "blocks": 0},
                    "route_frames": {"hiz_culled_items": 14000, "replays_identical": true}}"#,
            ),
            ("determinism", r#"{"identical": true}"#),
            ("stability", r#"{"stable_share": 0.9995}"#),
        ];
        for (name, text) in fixtures {
            reports.insert(name, Json::parse(text).expect(name));
        }
        reports
    }

    fn status(gates: &[Gate], id: &str) -> Status {
        gates
            .iter()
            .find(|gate| gate.id == id)
            .map(|gate| gate.status)
            .expect(id)
    }

    #[test]
    fn a_recorded_good_run_passes_every_measured_gate() {
        let gates = evaluate(&passing());
        assert_eq!(gates.len(), 20);
        for (id, expected) in [
            ("A1", Status::Pass),
            ("A2", Status::Pass),
            ("A3", Status::Pass),
            ("A4", Status::Pass),
            ("A5", Status::Pass),
            ("A6", Status::Pass),
            ("A7", Status::Pass),
            ("A8", Status::Pass),
            ("A9", Status::Pass),
            ("A10", Status::Pass),
            ("A11", Status::Pass),
            ("A12", Status::NotRun),
            ("A13", Status::Pass),
            ("A14", Status::Pass),
            ("A15", Status::NotRun),
            ("A16", Status::Pass),
            ("A17", Status::NotRun),
            ("A18", Status::NotRun),
            ("A19", Status::Pass),
            ("A20", Status::NotRun),
        ] {
            assert_eq!(status(&gates, id), expected, "{id}");
        }
        // The Hi-Z decision is reported: on is 1 ms faster on every route.
        let a8 = gates.iter().find(|gate| gate.id == "A8").expect("A8");
        let reported: Vec<&Check> = a8
            .checks
            .iter()
            .filter(|c| c.rule == Rule::Report)
            .collect();
        assert_eq!(reported.len(), 4);
        assert!(reported.iter().all(|c| c.value == Some(-1.0)));
        let text = table(&gates);
        assert!(text.contains("A3   pass      throughput"), "{text}");
        assert!(text.contains("not run"));
        let json = gates_json(&gates);
        assert_eq!(json.at("0.id").and_then(Json::as_str), Some("A1"));
        assert_eq!(json.at("0.status").and_then(Json::as_str), Some("pass"));
    }

    #[test]
    fn recorded_bad_runs_fail_the_gates_they_break() {
        let mut reports = passing();
        // A4: the low pass lags; A2: a refusal on the edge route; A16: two different shots.
        let lagging = passing()
            .get("lowpass")
            .expect("lowpass")
            .render()
            .replace("\"share_max\": 0.02", "\"share_max\": 0.05")
            .replace(
                "\"frame_instant_switches\": 0",
                "\"frame_instant_switches\": 2",
            );
        reports.insert("lowpass", Json::parse(&lagging).expect("valid"));
        let refused = passing()
            .get("edge")
            .expect("edge")
            .render()
            .replace("\"sink_total\": 0", "\"sink_total\": 3");
        reports.insert("edge", Json::parse(&refused).expect("valid"));
        reports.insert(
            "determinism",
            Json::parse(r#"{"identical": false}"#).expect("valid"),
        );
        // A3: throughput below 1,500 per second.
        reports.insert(
            "throughput",
            Json::parse(r#"{"saturated": {"count": 10, "mean": 1320, "min": 900}}"#)
                .expect("valid"),
        );
        // A10: a field is missing from the pop report; A1: a step failed.
        reports.insert(
            "pop",
            Json::parse(r#"{"summary": {"families": 250}}"#).expect("valid"),
        );
        reports.insert("holes-flight", failed(&Failure::new("no GPU")));
        let gates = evaluate(&reports);
        assert_eq!(status(&gates, "A4"), Status::Fail);
        assert_eq!(status(&gates, "A2"), Status::Fail);
        assert_eq!(status(&gates, "A16"), Status::Fail);
        assert_eq!(status(&gates, "A3"), Status::Fail);
        assert_eq!(status(&gates, "A10"), Status::Fail);
        assert_eq!(status(&gates, "A1"), Status::NotRun);
        // Untouched gates still pass.
        assert_eq!(status(&gates, "A6"), Status::Pass);
        let a1 = gates.iter().find(|gate| gate.id == "A1").expect("A1");
        assert_eq!(a1.missing, vec!["holes-flight".to_owned()]);
        let a2 = gates.iter().find(|gate| gate.id == "A2").expect("A2");
        let broken: Vec<&Check> = a2.checks.iter().filter(|c| c.pass == Some(false)).collect();
        assert_eq!(broken.len(), 1);
        assert!(broken[0].what.contains("edge: stream.refusals.sink_total"));
        let a10 = gates.iter().find(|gate| gate.id == "A10").expect("A10");
        assert!(
            a10.checks
                .iter()
                .any(|c| c.value.is_none() && c.pass == Some(false))
        );
        let text = table(&gates);
        assert!(text.contains("A4   FAIL"), "{text}");
        assert!(text.contains("missing: holes"), "{text}");
        // Without any report every measured gate is not run.
        let empty = evaluate(&Reports::default());
        assert!(empty.iter().all(|gate| gate.status == Status::NotRun));
    }

    /// `report` of `reports` with `from` replaced by `to` in its text.
    fn edited(reports: &Reports, name: &str, from: &str, to: &str) -> Json {
        let text = reports.get(name).expect(name).render();
        assert!(text.contains(from), "{name} has no `{from}`");
        Json::parse(&text.replace(from, to)).expect("valid")
    }

    #[test]
    fn every_route_counts_for_seamlessness_and_the_new_gates_bind() {
        let good = passing();
        // A1: the three invariant failures of the edge route's settle (acceptance of 29.11.).
        let mut reports = passing();
        reports.insert(
            "check-edge",
            edited(
                &good,
                "check-edge",
                "\"invariant_failures\": 0",
                "\"invariant_failures\": 3",
            ),
        );
        let gates = evaluate(&reports);
        assert_eq!(status(&gates, "A1"), Status::Fail);
        let a1 = gates.iter().find(|gate| gate.id == "A1").expect("A1");
        let broken: Vec<&str> = a1
            .checks
            .iter()
            .filter(|c| c.pass == Some(false))
            .map(|c| c.what.as_str())
            .collect();
        assert_eq!(broken, ["check-edge: validation.invariant_failures"]);
        // A hole on the descent fails A1; sky through leaves alone does not.
        let mut reports = passing();
        reports.insert(
            "holes-descent",
            edited(
                &good,
                "holes-descent",
                "\"enclosed_background_pixels\": 0",
                "\"enclosed_background_pixels\": 4",
            ),
        );
        assert_eq!(status(&evaluate(&reports), "A1"), Status::Fail);
        let mut reports = passing();
        reports.insert(
            "holes-lowpass",
            edited(
                &good,
                "holes-lowpass",
                "\"enclosed_cutout_pixels\": 37",
                "\"enclosed_cutout_pixels\": 900",
            ),
        );
        assert_eq!(status(&evaluate(&reports), "A1"), Status::Pass);
        // A1 needs all four routes.
        let mut reports = passing();
        reports.map.remove("check-lowpass");
        assert_eq!(status(&evaluate(&reports), "A1"), Status::NotRun);
        // A9: too many families above a quarter, too few families, diverged replays.
        for (from, to) in [
            (
                "\"share_within_limit\": 0.996",
                "\"share_within_limit\": 0.97",
            ),
            ("\"families_measured\": 231", "\"families_measured\": 150"),
            (
                "\"replays_identical\": true",
                "\"replays_identical\": false",
            ),
        ] {
            let mut reports = passing();
            reports.insert("fade", edited(&good, "fade", from, to));
            assert_eq!(status(&evaluate(&reports), "A9"), Status::Fail, "{to}");
        }
        // A13: the copy at the origin differs.
        let mut reports = passing();
        reports.insert(
            "lattice",
            edited(
                &good,
                "lattice",
                "\"identical\": true",
                "\"identical\": false",
            ),
        );
        assert_eq!(status(&evaluate(&reports), "A13"), Status::Fail);
        // A14: one entry differs from its fresh build, or the sample is short.
        for (from, to) in [
            ("\"byte_equal\": 200", "\"byte_equal\": 199"),
            ("\"sampled\": 200", "\"sampled\": 120"),
        ] {
            let mut reports = passing();
            reports.insert("cache-entries", edited(&good, "cache-entries", from, to));
            assert_eq!(status(&evaluate(&reports), "A14"), Status::Fail, "{to}");
        }
        // A16: a walk mismatch on any route.
        let mut reports = passing();
        reports.insert(
            "check-descent",
            edited(
                &good,
                "check-descent",
                "\"walk_mismatches\": 0",
                "\"walk_mismatches\": 1",
            ),
        );
        assert_eq!(status(&evaluate(&reports), "A16"), Status::Fail);
    }

    #[test]
    fn unknown_frame_times_and_a_lost_schedule_fail_the_frame_gates() {
        let good = passing();
        // A5: a frame of the descent whose frame time is unknown.
        let mut reports = passing();
        reports.insert(
            "descent",
            edited(
                &good,
                "descent",
                "\"unknown_frames\": 0",
                "\"unknown_frames\": 1",
            ),
        );
        let gates = evaluate(&reports);
        assert_eq!(status(&gates, "A5"), Status::Fail);
        assert_eq!(status(&gates, "A4"), Status::Pass);
        // A5 and A4: runs that fell behind their schedule.
        let mut reports = passing();
        reports.insert(
            "flight",
            edited(
                &good,
                "flight",
                "\"late_share\": 0.0005",
                "\"late_share\": 0.03",
            ),
        );
        reports.insert(
            "lowpass",
            edited(
                &good,
                "lowpass",
                "\"late_ms_max\": 3.2",
                "\"late_ms_max\": 40",
            ),
        );
        let gates = evaluate(&reports);
        assert_eq!(status(&gates, "A5"), Status::Fail);
        assert_eq!(status(&gates, "A4"), Status::Fail);
        let a5 = gates.iter().find(|gate| gate.id == "A5").expect("A5");
        let broken: Vec<&str> = a5
            .checks
            .iter()
            .filter(|c| c.pass == Some(false))
            .map(|c| c.what.as_str())
            .collect();
        assert_eq!(broken, ["flight: frames.late_share"]);
        // A report of the old layout (no unknown_frames) fails A5 instead of passing.
        let mut reports = passing();
        reports.insert(
            "flight",
            edited(&good, "flight", "\"unknown_frames\": 0,", ""),
        );
        assert_eq!(status(&evaluate(&reports), "A5"), Status::Fail);
    }

    #[test]
    fn the_visibility_budget_binds_with_hiz_on_too() {
        let good = passing();
        // A7: the two phases of the Hi-Z run cost 0.4 ms, the single cull only 0.12 ms.
        let mut reports = passing();
        reports.insert(
            "flight-hiz",
            edited(&good, "flight-hiz", "\"p99_all\": 0.12", "\"p99_all\": 0.4"),
        );
        let gates = evaluate(&reports);
        assert_eq!(status(&gates, "A7"), Status::Fail);
        let a7 = gates.iter().find(|gate| gate.id == "A7").expect("A7");
        assert!(
            a7.checks
                .iter()
                .any(|c| c.what == "flight-hiz: gpu_ms.visibility.p99_all" && c.pass == Some(false))
        );
        // Too many frames without timestamps leave the P99 unknown: a fail, not a pass.
        let mut reports = passing();
        reports.insert(
            "flight",
            edited(&good, "flight", "\"p99_all\": 0.12", "\"p99_all\": null"),
        );
        assert_eq!(status(&evaluate(&reports), "A7"), Status::Fail);
        // Without the Hi-Z run A7 is not run.
        let mut reports = passing();
        reports.map.remove("flight-hiz");
        assert_eq!(status(&evaluate(&reports), "A7"), Status::NotRun);
    }

    #[test]
    fn hiz_route_frames_must_cull_and_replay_the_same_stream() {
        // Route frames rendered right after a Hi-Z switch cull nothing: identical images that
        // prove nothing.
        let mut reports = passing();
        reports.insert(
            "hiz-images",
            Json::parse(
                r#"{"images": {"max_share": 0, "blocks": 0},
                    "route_frames": {"hiz_culled_items": 0, "replays_identical": true}}"#,
            )
            .expect("valid"),
        );
        assert_eq!(status(&evaluate(&reports), "A8"), Status::Fail);
        // Two replays that streamed different chunks cannot be compared.
        reports.insert(
            "hiz-images",
            Json::parse(
                r#"{"images": {"max_share": 0, "blocks": 0},
                    "route_frames": {"hiz_culled_items": 900, "replays_identical": false}}"#,
            )
            .expect("valid"),
        );
        assert_eq!(status(&evaluate(&reports), "A8"), Status::Fail);
        assert_eq!(status(&evaluate(&passing()), "A8"), Status::Pass);
    }

    /// False (with a log line) when the machine has no GPU adapter for the GPU-gated tests.
    fn gpu_available(test: &str) -> bool {
        use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
        match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(_) => true,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("{test}: skipped: {error}");
                false
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        }
    }

    /// Needs a GPU adapter: A8's two route replays stream the same chunks, and the one with
    /// Hi-Z on culls items with the history it keeps over the moving camera. Rendered right
    /// after a switch of Hi-Z, as the route frames were before, every frame reset the history
    /// and culled nothing.
    #[test]
    // The test prints what it measured.
    #[allow(clippy::print_stdout)]
    fn hiz_route_replays_cull_with_a_continuous_history() {
        if !gpu_available("hiz_route_replays_cull_with_a_continuous_history") {
            return;
        }
        let mut diffs = HizDiffs::default();
        let report = hiz_route(1920, 1080, None, 30, &mut diffs).expect("the replays run");
        let text = report.render();
        assert_eq!(
            report.get("replays_identical").and_then(Json::as_bool),
            Some(true),
            "{text}"
        );
        let counted = report.get("hiz_frames_counted").and_then(Json::as_i64);
        assert!(counted.is_some_and(|n| n > 0), "{text}");
        let culled = report.get("hiz_culled_items").and_then(Json::as_i64);
        assert!(culled.is_some_and(|n| n > 0), "{text}");
        println!("A8 route replays at 1920 x 1080: {text}");
    }

    #[test]
    fn rules_compare_as_named() {
        assert_eq!(Rule::AtMost(2.0).holds(2.0), Some(true));
        assert_eq!(Rule::Below(2.0).holds(2.0), Some(false));
        assert_eq!(Rule::AtLeast(2.0).holds(1.9), Some(false));
        assert_eq!(Rule::Equals(0.0).holds(0.0), Some(true));
        assert_eq!(Rule::Report.holds(5.0), None);
        assert_eq!(Rule::Below(16.6).describe(), "< 16.6");
    }
}
