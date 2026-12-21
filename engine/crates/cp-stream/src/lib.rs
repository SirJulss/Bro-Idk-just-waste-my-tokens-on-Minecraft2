//! `cp-stream`: render and simulation residency for the Cubeplanet engine (milestone E3).
//!
//! Binding contracts: `engine/docs/STREAMING.md` (E3) and `engine/docs/ARCHITEKTUR.md` §6.
//!
//! [`Streamer`] keeps, for any number of grids and views, the set of chunks the renderer holds:
//! it selects the LOD cut under hard caps (§7.2–§7.5), runs GPU-timed dithered transitions with
//! exact wall masks (§5.3, §6.3, §7.6), applies edit receipts atomically (§7.8) and talks to the
//! renderer only through the injected [`MeshBackend`] and [`RenderSink`] (cp-stream never names
//! cp-render types). Production — the request queue, the pump jobs, the meshing jobs and the
//! caches — sits behind the internal seam [`seam::Produce`] (WP-E, `src/produce/`), and
//! `SimResidency` (WP-E, `src/sim.rs`) pins level-0 chunks for the simulation independently of
//! the render side.
//!
//! | module | contents |
//! |---|---|
//! | `config` | [`StreamConfig`], [`DiskCacheConfig`], [`StreamMode`], [`StreamTables`] |
//! | `ids` | [`ViewId`], [`SinkChunk`], [`FamilyId`] |
//! | `view` | [`ViewKind`], [`ViewDesc`], [`GridView`]; focal lengths, look-ahead, frustums |
//! | `grid` | [`RootSet`], [`CubeFrame`], [`GridDesc`], [`GridFrame`], [`StreamFrame`] |
//! | `metric` | the LOD metric and the walk's slack (§7.2) |
//! | `octree` | the node arena |
//! | `select` | the incremental walk, never-split rules, admission, forced merges, pressure levers, requests, counts (§7.3, §7.5, §7.7) |
//! | `transition` | families, readiness, ramps, bootstrap, edit groups (§6.3, §7.6, §7.8) |
//! | `walls` | the display set and the exact wall rule (§5.3) |
//! | `occlusion` | the core occluder (§7.4) |
//! | `silhouette` | skyline nodes (§7.2) |
//! | `sink` | [`MeshBackend`], [`RenderSink`], [`Display`], [`WallBits`], [`FadeCmd`], groups and refusals (§3.4) |
//! | [`seam`] | the internal seam to the production side (§3.8) |
//! | `governor` | [`Governor`] (§3.7) |
//! | `streamer` | [`Streamer`], [`StreamError`], [`ForcedCut`] (§3.5, §7.1) |
//! | `stats` | [`FrameReport`], [`StreamStats`] |
//! | `check` | [`InvariantError`] and the checks of §7.1 step 10 |
//! | `diag` | [`DrawnChunk`], [`FamilyInfo`], [`CutLeaf`], the forecast of gate A17 |
//!
//! # Rules
//! cp-stream is not a deterministic crate (contract §2.5), but it follows the arithmetic rules so
//! that Deterministic mode reproduces: `min`/`max`/`clamp` and transcendental functions through
//! `cp_core::det`, no decision depends on hash-map iteration order, and wall-clock time decides
//! nothing outside Realtime and Settle mode (where only the result drain is time-limited).
//!
//! # Deviations (recorded for the lead)
//! - The seam is `pub` but hidden from the docs, so that `tests/stream/` can drive the streamer
//!   with a mock producer through [`Streamer::with_producer`]; §3.8 declares it `pub(crate)`.
//! - [`seam::Produce::set_mode`] and [`seam::BuildRequest::cache_salt`] are additions to §3.8.
//! - [`StreamError::InvalidConfig`] is an addition to §3.5's error list.
//! - The in-frustum term of admission and forced merges (§7.5) counts the drawn chunks that meet
//!   the Primary frustum at the eye *or* at the 0.5 s look-ahead point, so that motion does not
//!   carry the count over the cap; the reported count is the one at the eye.
//! - Wall masks: a member of another level turns a wall on unless it is *solid towards* the
//!   chunk (class Opaque, or cubes of the opaque layer on the whole shared face area); §5.3
//!   says "class is not Opaque" ([`walls`]).
//! - A family none of whose members is held by the sink switches at once, takes no ramp slot
//!   and is not counted as a transition (`StreamStats::unseen_transitions`).
//! - Core occlusion (§7.4) looks 1.5 s ahead: a node is occluded only when it is hidden from
//!   the eye and from the point 1.5 s along the velocity (at most 2,000 m). The lag of gate A4
//!   counts a leaf only while the core does not hide it from the eye.
//! - The bootstrap descent (§7.6) is budgeted like admission (80 % of both caps).
//! - Children of a running split may already prepare their own family (the start waits).
//! - [`Streamer::force_cut`] takes effect at a repeated update of the same frame index.
//! - The incremental walk refreshes occlusion at least every 64 m of travel (§7.4) and
//!   [`Streamer::check_walk`] compares against a full walk with each node's occlusion memo.
//! - A full-walk request does not restart the walk: the lap under way goes on in its order and
//!   the next lap follows at once (§7.5 "resumes in the same order"); the walk is complete when
//!   a lap without a request ends. Two changes that §7.5 answers with a full walk are exact
//!   without one: a bias change moves the split and merge thresholds, which the walk's odometer
//!   adds as a per-level drift (`travel + 2^L · drift`, `octree::Odometer`); a moving or turning
//!   Frustum view makes due only the nodes whose `inside_v` flips. Otherwise a governor ramp or
//!   a moving telescope requested a full walk every frame and the end of the walk order was
//!   never evaluated again.
//! - The walk check runs every 64th frame or, when that frame's walk is not complete, at the
//!   first complete walk after it ([`StreamStats::walk_checks`] counts the checks).
//! - I7 is also enforced where admission's projection (§7.5) does not reach: a split's children
//!   inserted hidden count for the in-frustum projection; split starts and reversals wait while
//!   they would carry the in-frustum count (eye or look-ahead) over 95 % of the cap; forced
//!   merges for the in-frustum cap act above 95 % instead of 100 %. Merges, forced or wanted,
//!   start while the count at the eye stays within that limit, one per frame beyond it and all
//!   of them over the cap: they end with fewer chunks, and a wanted merge held back like a split
//!   blocked the forced merges of its node for good. The 5 % are for motion: a ramp shows walls
//!   and parents before anything leaves.
//! - A sudden turn can still exceed the in-frustum cap of I7 (§7.5's `0.25 · resident` term is
//!   an assumption, and with the default caps it never binds); forced merges restore it
//!   (measured in `tests/stream/budgets.rs`). Holding the cap through a turn needs a contract
//!   decision.
//! - Pressure levers (§7.5 applies them after a second of refused splits, one step per half
//!   second, and gives them back after two seconds below 70 % of both caps). They also step
//!   *early*, without refusals: while the fuller admission limit is at least 95 % full and
//!   the fill went on rising since the last step, up to the last bias step below 1.2 (1.158).
//!   The fill counts the projected resident and in-frustum chunks against their admission
//!   limits and the largest *turn probe* against the count at which forced merges start: every
//!   frame the drawn chunks are counted in the Primary frustum turned about one camera axis
//!   (yaw in steps of 30°, pitch by ±30°, ±60°, ±90°; 17 probes, one per frame). When the
//!   in-frustum count itself is more than 2 % above its admission limit while splits are
//!   refused (a turn into a full view), the levers jump to the bias `1.15 · b₀ · √over`. The
//!   early bias steps are held for 8 s after the last refusal or early condition (the gains
//!   for 15 s), a higher bias is given back by the rule alone. With the rule of §7.5 alone an
//!   episode of refusals lasts 1.5 to 2 s (more than the 2 % of gate A2 on a route of 70 s),
//!   and after a turn over a corner the refusals went on for four seconds (`select.rs`).
//! - Edit groups (§7.8): walls-only neighbours whose wall the group turns on are built with the
//!   group (as helpers, requested again under the group's id when the receipt's class changes
//!   did not predict them); a waiting group does not hold back a later one that shares no chunk
//!   with it; Realtime polls hand edit-group results out first ([`seam::Produce`]); a group whose
//!   inserts would exceed the resident cap waits for room (counted by admission and forced
//!   merges) for at most 60 frames, then is applied with a warning.
//! - A failed build that the cut shows is rebuilt as a group after its back-off (§5.4): the chunk
//!   stays void until the flush that shows the new mesh, so `validate()` holds during retries.
//! - Skyline nodes (§7.2): a leaf is compared with the highest top over the azimuth bins its box
//!   spans (not its corner's bin alone), and a split node keeps the flag while a drawn leaf below
//!   it lies within twice its own tolerance. Judged by one bin, a big box could win an empty bin
//!   and its children not, so it split and merged back every 8 frames. [`Streamer::is_settled`]
//!   also waits for a skyline pass after the last change.
//!   A split node whose own mesh is known also keeps the flag by its own top (within twice its
//!   tolerance), and a node that is not split when a pass is applied gets the flag by the leaf
//!   rule alone (`silhouette.rs`): otherwise one family faded up and down for ever at a
//!   standing camera and the deterministic settle never ended (E3 acceptance, repair round 1).
//! - The cap of 512 sink operations per frame (§2.3, §7.1 step 8) does not hold back a display
//!   whose wall mask or fade differs from the rule: I10 and I9 hold in every frame, so such
//!   changes are sent in the frame of their cause even beyond the cap (a Deterministic or
//!   Inline frame accepts every result at once, a bootstrapping grid hundreds of classes).
//!   Inserts, replacements and debug-only display changes wait for room under the cap.
//! - A split whose parent is already seen too coarse (its refine latency of gate A4 runs:
//!   `e_eye > 1` at the eye, not hidden by the core) fades fast (66 ms); §7.6 asks for the
//!   fast fade only from `e_eye > 1.5` on. With the population of lead decision K3 the gate
//!   allows such a leaf 250 ms from its first lagging frame to the end of its fade.
//! - [`seam::Produce::forget_grid`] is an addition to §3.8 (a removed grid's cache entries,
//!   requests and results must not reach a grid added later under the same id).

mod check;
mod config;
mod diag;
mod governor;
mod grid;
mod ids;
mod metric;
mod occlusion;
mod octree;
// WP-E (STREAMING.md §10.1): the production side.
mod produce;
#[doc(hidden)]
pub mod seam;
mod select;
mod silhouette;
// WP-E: the simulation residency.
mod sim;
mod sink;
mod stats;
mod streamer;
mod subdivision;
mod transition;
mod view;
mod walls;

pub use check::InvariantError;
pub use config::{DiskCacheConfig, StreamConfig, StreamMode, StreamTables};
pub use diag::{
    CutLeaf, DrawnChunk, FamilyInfo, Forecast, forecast, forecast_with_eyepiece,
    forecast_with_pressure,
};
pub use governor::{Governor, MAX_BIAS, MIN_BIAS};
pub use grid::{CubeFrame, GridDesc, GridFrame, MAX_ROOTS, RootSet, StreamFrame};
pub use ids::{FamilyId, SinkChunk, ViewId};
pub use sim::{AnchorDesc, AnchorId, AnchorStatus, SimResidency, SimStats};
pub use sink::{
    Display, FADE_LEVELS, FadeCmd, FadeRamp, FadeRole, MeshBackend, Refusal, RefusalReason,
    RefusedGroup, RenderSink, SinkCapacity, SinkGroup, WallBits, ramp_level,
};
pub use stats::{FrameReport, LimitCause, StreamStats};
pub use streamer::{ForcedCut, StreamError, Streamer};
pub use subdivision::{land_mesh_source, refine as land_patches};
pub use transition::FamilyKind;
pub use view::{GridView, ViewDesc, ViewKind};
