//! `cpe probe pop` (docs/STREAMING.md §8.7, gate A10): how far a fading family's skyline moves
//! between its parent and its children.
//!
//! The route (default `flight`) is replayed deterministically without temporal anti-aliasing,
//! after a deterministic settle at its start ([`Driver::settle_deterministically`]).
//! Every `--every` frames (15) up to four fading families of parent levels 1–8 are measured,
//! each once: of those whose parent box is in view, the ones whose parent box (widened by one
//! parent cell) holds a skyline point of the frame as rendered (only they can be the topmost
//! geometry of a column), nearest first. `Streamer::force_cut` shows only the parent and the
//! frame is rendered with a depth read-back, and again with every other chunk hidden
//! ([`Driver::isolate`]); then the same for only the children ([`FamilyCuts`]).
//!
//! The family is the topmost geometry of a column in a cut when the full image and the
//! family-only image of that cut have the same depth at the column's skyline pixel: the box of
//! the parent does not decide it, because the walls of the neighbours lie on its faces (the
//! same-level neighbour beyond the family keeps its wall towards it while the family fades,
//! whichever cut is forced) and neighbour geometry may stand inside it. In every image column
//! where the family is the topmost geometry in at least one cut, the row difference
//! `|y_P − y_C|` is taken in pixels and in coarse cells (divided by the projected parent cell
//! `2^Lp · f / d`, `d` the view depth of the family's skyline pixel, the parent's where it is
//! the family's); the area that changes between sky and geometry is counted over the whole
//! image.
//!
//! The gate's skyline displacement is the distance between the two skylines as curves in the
//! image ([`skyline_distances`]), in coarse cells. The row difference is that distance
//! measured straight down only: where a silhouette is steep (a landmark tower, a cliff, the
//! side of the cube seen along an edge) a sideways step of half a coarse cell, which every
//! point-sampled level pair has, counts as the whole height of the silhouette (24.9 cells at
//! a tower 256 m tall). It stays in the report as `row_difference_cells`, and the analytic
//! check on `cube_flat` keeps comparing rows.
//!
//! On `--generator cube_flat` every level of the world is an axis-aligned box (the cells whose
//! centre has `‖q‖∞ < R + 3.5 m`), so the skyline rows of both cuts are also predicted by
//! casting the pixel-centre rays against the parent's and the children's level box inside the
//! parent's region; in the columns where the family is the topmost geometry in both cuts the
//! measured displacements must equal the predicted ones (gate A10: within ±0.5 px). The
//! renderer moves every quad edge [`EDGE_OVERLAP_PX`] outward and lets a corner slide up to
//! [`OVERLAP_SLIDE_MAX_PX`] along an edge on screen, which the point-sampled model does not
//! know; a column where moving its rays by that much ([`SUBPIXEL_PROBE`]) changes a predicted
//! row is decided by the overlap, not by the levels, and is not compared (`ambiguous`).

use std::collections::BTreeSet;

use cp_core::coords::LodKey;
use cp_core::math::{DAabb, DVec3};
use cp_render::debug_view::DebugView;
use cp_render::voxel::{Camera, DepthImage, EDGE_OVERLAP_PX, OVERLAP_SLIDE_MAX_PX};
use cp_stream::{FamilyInfo, FamilyKind, ForcedCut};
use cp_worldgen::CubeFlatSource;

use crate::Failure;
use crate::bench::stream::{CubeSession, DiskCache, SessionOptions, header};
use crate::cli::ProbeArgs;
use crate::json::Json;
use crate::metrics::{sky_changes, skyline, skyline_distances};
use crate::probe::{
    Driver, MAX_SETTLE_UPDATES, ProbeInfo, box_in_view, focal_px, ray_box, ray_through, unproject,
    view_depth,
};
use crate::scene::cube::{CubeCamera, ROUTE_HZ, RouteName, SunAt};
use crate::scene::generators::CubeGenerator;
use crate::stats::{Summary, percentile};

/// Frames between two samples by default.
pub const DEFAULT_EVERY: u32 = 15;
/// Families measured by default (gate A10 asks for at least 200).
pub const DEFAULT_FAMILIES: u32 = 240;
/// Families measured per sampled frame at most.
pub const FAMILIES_PER_FRAME: usize = 4;
/// Parent levels measured.
pub const PARENT_LEVELS: std::ops::RangeInclusive<u8> = 1..=8;
/// How far the analytic check moves a column's rays to find out whether the renderer's edge
/// overlap decides its rows (px): across by the corner slide and the overlap, down by the
/// overlap (a pixel whose centre lies that close outside an edge is drawn).
pub const SUBPIXEL_PROBE: (f64, f64) = (
    (OVERLAP_SLIDE_MAX_PX + EDGE_OVERLAP_PX) as f64,
    EDGE_OVERLAP_PX as f64,
);
/// Relative depth difference below which a full image's pixel belongs to the family-only
/// image of the same cut (both draw the family's quads alike, so they agree to the bit; the
/// tolerance only absorbs rounding).
pub const OWN_DEPTH_TOLERANCE: f32 = 1.0e-5;

/// The analytic world of `cubeplanet:cube_flat`: at level `L` the cells whose centre `q`
/// (body m) has `‖q‖∞ < R + 3.5 m` are ground, an axis-aligned box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlatModel {
    /// Half edge `R` (m).
    pub half_edge: f64,
    /// The lattice offset `o` (voxels): lattice = body + o.
    pub offset: i32,
    /// Height of the flat surface above the reference surface (m).
    pub surface: f64,
}

impl FlatModel {
    /// The solid of level `level` (body m): cells `k` with `|(k + ½)·2^L − o| < R + surface` on
    /// every axis.
    #[must_use]
    pub fn solid(&self, level: u8) -> DAabb {
        let size = f64::from(1_u32 << level);
        let o = f64::from(self.offset);
        let limit = self.half_edge + self.surface;
        let high = ((o + limit) / size - 0.5).ceil() - 1.0;
        let low = ((o - limit) / size - 0.5).floor() + 1.0;
        DAabb::new(
            DVec3::splat(low * size - o),
            DVec3::splat((high + 1.0) * size - o),
        )
    }

    /// The first row (from the top) of column `x` whose pixel-centre ray hits the level-`level`
    /// solid inside `region` (body m), `None` when no row does.
    #[must_use]
    pub fn top_row(
        &self,
        camera: &Camera,
        size: (u32, u32),
        x: u32,
        level: u8,
        region: &DAabb,
    ) -> Option<u32> {
        self.top_row_at(camera, size, f64::from(x) + 0.5, 0.0, level, region)
    }

    /// [`Self::top_row`] with the rays through `(px, y + 0.5 + dy)` instead of the pixel
    /// centres (image pixels, see [`ray_through`]).
    #[must_use]
    pub fn top_row_at(
        &self,
        camera: &Camera,
        size: (u32, u32),
        px: f64,
        dy: f64,
        level: u8,
        region: &DAabb,
    ) -> Option<u32> {
        let solid = self.solid(level).intersection(region)?;
        (0..size.1).find(|&y| {
            let ray = ray_through(camera, size, px, f64::from(y) + 0.5 + dy);
            ray_box(camera.position, ray, &solid).is_some()
        })
    }

    /// [`Self::top_row`] where the renderer's edge overlap cannot change it: `Some` when the
    /// rays moved by [`SUBPIXEL_PROBE`] (left, right, down) find the same row as the centre
    /// rays, `None` when they do not (the column is ambiguous).
    #[must_use]
    pub fn unambiguous_top_row(
        &self,
        camera: &Camera,
        size: (u32, u32),
        x: u32,
        level: u8,
        region: &DAabb,
    ) -> Option<Option<u32>> {
        let centre = f64::from(x) + 0.5;
        let (across, down) = SUBPIXEL_PROBE;
        let row = self.top_row_at(camera, size, centre, 0.0, level, region);
        let probes = [
            (centre - across, 0.0),
            (centre + across, 0.0),
            (centre, down),
        ];
        probes
            .iter()
            .all(|&(px, dy)| self.top_row_at(camera, size, px, dy, level, region) == row)
            .then_some(row)
    }
}

/// What one family's two cuts showed.
#[derive(Clone, Debug, PartialEq)]
pub struct FamilyMeasure {
    /// The route frame.
    pub frame: u32,
    /// The parent.
    pub parent: LodKey,
    /// Split or merge.
    pub split: bool,
    /// Skyline row difference `|y_P − y_C|` per measured column (px).
    pub shifts_px: Vec<f64>,
    /// The same in parent cells.
    pub shifts_cells: Vec<f64>,
    /// Skyline displacement per measured column in parent cells: the distance between the two
    /// skylines as curves ([`skyline_distances`]), which the gate reads.
    pub distance_cells: Vec<f64>,
    /// Pixels that change between sky and geometry.
    pub sky_changes: usize,
    /// Measured columns where the family is the topmost geometry in both cuts.
    pub both: usize,
    /// `cube_flat`: of those, the columns whose predicted rows the edge overlap decides (not
    /// compared).
    pub ambiguous: usize,
    /// `cube_flat`: `|measured − predicted|` displacement per compared column (px).
    pub analytic_errors: Vec<f64>,
    /// Per measured column, for the trace file (`CP_POP_TRACE`): the column, the parent's and
    /// the children's skyline row, which cuts own their skyline pixel (1 parent, 2 children,
    /// 3 both), the projected parent cell (px) and the view depth (m).
    pub trace: Vec<[f64; 6]>,
}

/// The depth images of one family's two cuts: each as rendered (`parent`, `children`) and with
/// only the family's chunks of that cut shown (`parent_own`: the parent; `children_own`: the
/// children). All of one size.
#[derive(Clone, Debug, PartialEq)]
pub struct FamilyCuts {
    /// Only the parent of the family shown, everything else as drawn.
    pub parent: DepthImage,
    /// The parent alone.
    pub parent_own: DepthImage,
    /// Only the children of the family shown, everything else as drawn.
    pub children: DepthImage,
    /// The children alone.
    pub children_own: DepthImage,
}

/// True when the pixel `(x, y)` of the full image `full` shows the geometry of the family-only
/// image `own` of the same cut: `own` has geometry there at the same depth.
#[must_use]
pub fn owns(full: &DepthImage, own: &DepthImage, x: u32, y: u32) -> bool {
    let (seen, alone) = (full.at(x, y), own.at(x, y));
    alone > 0.0 && (seen - alone).abs() <= OWN_DEPTH_TOLERANCE * seen.max(alone)
}

/// The body box of `key` of a grid with lattice offset `offset`.
#[must_use]
pub fn body_box(key: LodKey, offset: i32) -> DAabb {
    let aabb = key.aabb_voxels();
    let shift = DVec3::splat(f64::from(offset));
    DAabb::new(aabb.min.as_dvec3() - shift, aabb.max.as_dvec3() - shift)
}

/// Measures the family of `parent` from the depth images of its two cuts of `camera` (see the
/// module documentation); a lattice offset of `offset` places the parent's region.
#[must_use]
pub fn measure_family(
    camera: &Camera,
    cuts: &FamilyCuts,
    parent: LodKey,
    offset: i32,
    flat: Option<&FlatModel>,
) -> FamilyMeasure {
    let (p, c) = (&cuts.parent, &cuts.children);
    let size = (p.width, p.height);
    let region = body_box(parent, offset);
    let cell = f64::from(parent.cell_size());
    let focal = focal_px(camera, p.height);
    let sky_p = skyline(&p.depth, p.width, p.height);
    let sky_c = skyline(&c.depth, c.width, c.height);
    let mut out = FamilyMeasure {
        frame: 0,
        parent,
        split: false,
        shifts_px: Vec::new(),
        shifts_cells: Vec::new(),
        distance_cells: Vec::new(),
        sky_changes: sky_changes(&p.depth, &c.depth),
        both: 0,
        ambiguous: 0,
        analytic_errors: Vec::new(),
        trace: Vec::new(),
    };
    let images = [c, &cuts.parent_own, &cuts.children_own];
    if images
        .iter()
        .any(|image| (image.width, image.height) != size)
    {
        log::warn!("pop probe: the depth images of family {parent:?} differ in size");
        return out;
    }
    let distances = skyline_distances(&sky_p, &sky_c, p.height);
    for x in 0..p.width {
        let (Some(yp), Some(yc)) = (sky_p[x as usize], sky_c[x as usize]) else {
            continue;
        };
        let own_p = owns(p, &cuts.parent_own, x, yp);
        let own_c = owns(c, &cuts.children_own, x, yc);
        if !(own_p || own_c) {
            continue;
        }
        let shift = f64::from(yp.abs_diff(yc));
        let depth = if own_p { p.at(x, yp) } else { c.at(x, yc) };
        let cell_px = cell * focal / view_depth(depth);
        out.trace.push([
            f64::from(x),
            f64::from(yp),
            f64::from(yc),
            f64::from(u8::from(own_p) + 2 * u8::from(own_c)),
            cell_px,
            view_depth(depth),
        ]);
        out.shifts_px.push(shift);
        out.shifts_cells.push(shift / cell_px);
        out.distance_cells
            .push(distances[x as usize].unwrap_or(shift) / cell_px);
        if !(own_p && own_c) {
            continue;
        }
        out.both += 1;
        let Some(model) = flat else {
            continue;
        };
        let rows = (
            model.unambiguous_top_row(camera, size, x, parent.level, &region),
            model.unambiguous_top_row(camera, size, x, parent.level - 1, &region),
        );
        match rows {
            (Some(Some(a)), Some(Some(b))) => out
                .analytic_errors
                .push((shift - f64::from(a.abs_diff(b))).abs()),
            (Some(_), Some(_)) => {}
            _ => out.ambiguous += 1,
        }
    }
    out
}

/// Renders the current frame with a depth read-back and returns the depth.
fn depth_of(
    session: &mut CubeSession,
    camera: &CubeCamera,
    sun: SunAt,
) -> Result<DepthImage, Failure> {
    session.renderer.request_depth_readback();
    session.render(camera, sun)?;
    session
        .renderer
        .take_depth(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the depth back: {error}")))?
        .ok_or_else(|| Failure::new("the renderer read no depth back"))
}

/// Shows only one side of `family` (a repeated update of the frame) and returns the depth of
/// that cut, as drawn and with only the family's chunks of that side shown.
fn forced_depth(
    driver: &mut Driver,
    session: &mut CubeSession,
    family: &FamilyInfo,
    cut: ForcedCut,
    camera: &CubeCamera,
    sun: SunAt,
) -> Result<(DepthImage, DepthImage), Failure> {
    let size = session.size();
    session.world.streamer_mut().force_cut(family.id, cut);
    driver.repeat(&mut session.world, &mut session.renderer, camera, size);
    let full = depth_of(session, camera, sun)?;
    let side: Vec<LodKey> = match cut {
        ForcedCut::Parent => vec![family.parent],
        ForcedCut::Children => family
            .members
            .iter()
            .copied()
            .filter(|&member| member != family.parent)
            .collect(),
    };
    let isolated = driver.isolate(&mut session.renderer, &side);
    let own = depth_of(session, camera, sun);
    driver.restore(&mut session.renderer, isolated);
    Ok((full, own?))
}

/// The skyline points of a depth image of `camera`: per column the render-frame point of its
/// topmost geometry pixel.
#[must_use]
pub fn skyline_points(camera: &Camera, depth: &DepthImage) -> Vec<DVec3> {
    let size = (depth.width, depth.height);
    skyline(&depth.depth, depth.width, depth.height)
        .into_iter()
        .zip(0_u32..)
        .filter_map(|(row, x)| row.map(|y| unproject(camera, size, x, y, depth.at(x, y))))
        .collect()
}

/// The families to measure now: fading, parent level in [`PARENT_LEVELS`], parent box in view,
/// not measured before and, with `skyline`, holding one of its points in the parent box widened
/// by one parent cell (only such a family can be the topmost geometry of a column); nearest
/// first, at most [`FAMILIES_PER_FRAME`].
fn pick(
    families: Vec<FamilyInfo>,
    camera: &Camera,
    size: (u32, u32),
    offset: i32,
    done: &BTreeSet<u64>,
    skyline: Option<&[DVec3]>,
) -> Vec<FamilyInfo> {
    let on_skyline = |family: &FamilyInfo| {
        skyline.is_none_or(|points| {
            let widened =
                body_box(family.parent, offset).expand(f64::from(family.parent.cell_size()));
            points.iter().any(|&point| widened.contains(point))
        })
    };
    let distance = |family: &FamilyInfo| {
        let aabb = body_box(family.parent, offset);
        let nearest = camera.position.clamp(aabb.min, aabb.max);
        nearest.distance(camera.position)
    };
    let mut picked: Vec<(f64, FamilyInfo)> = families
        .into_iter()
        .filter(|family| PARENT_LEVELS.contains(&family.parent.level))
        .filter(|family| !done.contains(&family.id.0))
        .filter(|family| box_in_view(camera, size, &body_box(family.parent, offset)))
        .filter(|family| on_skyline(family))
        .map(|family| (distance(&family), family))
        .collect();
    picked.sort_by(|(a, fa), (b, fb)| a.total_cmp(b).then(fa.id.0.cmp(&fb.id.0)));
    picked
        .into_iter()
        .take(FAMILIES_PER_FRAME)
        .map(|(_, family)| family)
        .collect()
}

fn pooled(measures: &[FamilyMeasure], value: impl Fn(&FamilyMeasure) -> &[f64]) -> Vec<f64> {
    measures
        .iter()
        .flat_map(|m| value(m).iter().copied())
        .collect()
}

/// What the whole pixels of the skyline rows do to the gate's measure (information for the
/// reader, not a gate): two levels of one lattice differ by half a parent cell wherever the
/// finer level's top is an odd multiple of its cell, a step of `cell_px / 2` pixels that whole
/// rows show as the next whole number half of the time. Reports the share of the measured
/// columns above half a parent cell, split into those above it by at most one pixel and by
/// more, and the displacement less half a pixel (the accuracy the contract gives a measured
/// row, §9 A10 on `cube_flat`).
fn resolution_json(measures: &[FamilyMeasure]) -> Json {
    let columns: Vec<(f64, f64)> = measures
        .iter()
        .flat_map(|m| {
            m.distance_cells
                .iter()
                .zip(&m.trace)
                .map(|(&cells, column)| (cells, column[4]))
        })
        .collect();
    let share = |keep: &dyn Fn(f64, f64) -> bool| {
        if columns.is_empty() {
            0.0
        } else {
            columns
                .iter()
                .filter(|&&(cells, cell_px)| keep(cells, cell_px))
                .count() as f64
                / columns.len() as f64
        }
    };
    let less: Vec<f64> = columns
        .iter()
        .map(|&(cells, cell_px)| (cells - 0.5 / cell_px).max(0.0))
        .collect();
    let summary = Summary::of(&less);
    Json::object()
        .with("above_half_cell_share", share(&|cells, _| cells > 0.5))
        .with(
            "above_by_at_most_one_px_share",
            share(&|cells, cell_px| cells > 0.5 && cells <= 0.5 + 1.0 / cell_px),
        )
        .with(
            "above_by_more_share",
            share(&|cells, cell_px| cells > 0.5 + 1.0 / cell_px),
        )
        .with(
            "displacement_cells_less_half_px",
            Json::object()
                .with("p95", summary.p95)
                .with("max", summary.max),
        )
}

/// The report's summary of `measures`.
#[must_use]
pub fn summary_json(measures: &[FamilyMeasure], flat: bool) -> Json {
    let px = pooled(measures, |m| &m.shifts_px);
    let rows = pooled(measures, |m| &m.shifts_cells);
    let cells = pooled(measures, |m| &m.distance_cells);
    let errors = pooled(measures, |m| &m.analytic_errors);
    let by_level: Vec<Json> = (0..=8_u8)
        .map(|level| Json::from(measures.iter().filter(|m| m.parent.level == level).count()))
        .collect();
    let stats = |values: &[f64]| {
        let summary = Summary::of(values);
        Json::object()
            .with("count", values.len())
            .with("p50", summary.p50)
            .with("p95", summary.p95)
            .with("max", summary.max)
    };
    let mut json = Json::object()
        .with("families", measures.len())
        .with(
            "families_with_columns",
            measures.iter().filter(|m| !m.shifts_px.is_empty()).count(),
        )
        .with("families_by_parent_level", by_level)
        .with("splits", measures.iter().filter(|m| m.split).count())
        .with("columns", px.len())
        .with(
            "columns_topmost_in_both",
            measures.iter().map(|m| m.both).sum::<usize>(),
        )
        .with("displacement_px", stats(&px))
        .with("displacement_cells", stats(&cells))
        .with("row_difference_cells", stats(&rows))
        .with("pixel_resolution", resolution_json(measures))
        .with(
            "sky_changes",
            Json::object()
                .with(
                    "total",
                    measures.iter().map(|m| m.sky_changes).sum::<usize>(),
                )
                .with(
                    "max",
                    measures.iter().map(|m| m.sky_changes).max().unwrap_or(0),
                ),
        );
    if flat {
        json = json.with(
            "analytic",
            Json::object()
                .with("columns", errors.len())
                .with(
                    "ambiguous_columns",
                    measures.iter().map(|m| m.ambiguous).sum::<usize>(),
                )
                .with("max_error_px", errors.iter().copied().fold(0.0, f64::max))
                .with(
                    "share_within_half_px",
                    crate::stats::share(&errors, |error| error <= 0.5),
                )
                .with("p99_error_px", percentile(&errors, 99.0)),
        );
    }
    json
}

/// Developer aid: with the environment variable `CP_POP_TRACE` naming a file, appends one
/// tab-separated line per measured column of `measure` to it (frame, level, parent position,
/// split, camera position in body m, then [`FamilyMeasure::trace`] and the displacement in
/// parent cells).
fn trace_family(measure: &FamilyMeasure, camera: &CubeCamera) {
    use std::io::Write as _;
    let Some(path) = std::env::var_os("CP_POP_TRACE") else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let eye = camera.render_camera().position;
    let mut text = String::new();
    for (column, cells) in measure.trace.iter().zip(&measure.distance_cells) {
        text.push_str(&format!(
            "{}	{}	{}	{}	{}	{}	{:.1}	{:.1}	{:.1}	{}	{}	{}	{}	{:.3}	{:.1}	{:.4}
",
            measure.frame,
            measure.parent.level,
            measure.parent.pos.x,
            measure.parent.pos.y,
            measure.parent.pos.z,
            u8::from(measure.split),
            eye.x,
            eye.y,
            eye.z,
            column[0],
            column[1],
            column[2],
            column[3],
            column[4],
            column[5],
            cells,
        ));
    }
    // A failed write only loses trace lines.
    let _ = file.write_all(text.as_bytes());
}

/// Runs the pop probe of `args`.
///
/// # Errors
/// A [`Failure`] for GPU or world problems.
pub fn run(args: &ProbeArgs) -> Result<ProbeInfo, Failure> {
    let name = args.route.unwrap_or(RouteName::Flight);
    let every = args.every.unwrap_or(DEFAULT_EVERY).max(1);
    let wanted = args.families.unwrap_or(DEFAULT_FAMILIES) as usize;
    let mut session = CubeSession::open(&SessionOptions {
        width: args.width,
        height: args.height,
        path: None,
        hiz: Some(false),
        temporal_aa: false,
        generator: args.generator,
        disk: DiskCache::Off,
        view: DebugView::Off,
    })?;
    let flat = (session.world.source().generator() == CubeGenerator::Flat).then(|| FlatModel {
        half_edge: session.world.cube().half_edge(),
        offset: session.world.cube().grid_offset,
        surface: CubeFlatSource::SURFACE_M,
    });
    let offset = session.world.cube().grid_offset;
    let route = session.world.route(name);
    let frames = args
        .frames
        .map_or(route.frames(), |n| n.min(route.frames()));
    let size = session.size();
    let mut driver = Driver::new(&session.world);
    let started = std::time::Instant::now();
    driver.settle_deterministically(
        &mut session.world,
        &mut session.renderer,
        &session.gpu,
        &route.camera(0.0),
        size,
        MAX_SETTLE_UPDATES,
    );
    let mut measures = Vec::new();
    let mut done = BTreeSet::new();
    let mut outcome = Ok(());
    let mut replayed = 0;
    for n in 0..frames {
        if measures.len() >= wanted {
            break;
        }
        replayed = n + 1;
        let t = f64::from(n) / ROUTE_HZ;
        let camera = route.camera(t);
        driver.frame(&mut session.world, &mut session.renderer, &camera, size);
        let render_camera = camera.render_camera();
        let candidates = if n.is_multiple_of(every) {
            pick(
                session.world.streamer().fading_families(),
                &render_camera,
                size,
                offset,
                &done,
                None,
            )
        } else {
            Vec::new()
        };
        // Of the candidates, the ones on the skyline of the frame as it is.
        let families = if candidates.is_empty() {
            Vec::new()
        } else {
            match depth_of(&mut session, &camera, SunAt::Clock(t)) {
                Ok(depth) => pick(
                    session.world.streamer().fading_families(),
                    &render_camera,
                    size,
                    offset,
                    &done,
                    Some(&skyline_points(&render_camera, &depth)),
                ),
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
            }
        };
        if families.is_empty() {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
            continue;
        }
        for family in families {
            done.insert(family.id.0);
            let sun = SunAt::Clock(t);
            let measured = forced_depth(
                &mut driver,
                &mut session,
                &family,
                ForcedCut::Parent,
                &camera,
                sun,
            )
            .and_then(|(parent, parent_own)| {
                let (children, children_own) = forced_depth(
                    &mut driver,
                    &mut session,
                    &family,
                    ForcedCut::Children,
                    &camera,
                    sun,
                )?;
                Ok(FamilyCuts {
                    parent,
                    parent_own,
                    children,
                    children_own,
                })
            });
            match measured {
                Ok(cuts) => {
                    let mut measure =
                        measure_family(&render_camera, &cuts, family.parent, offset, flat.as_ref());
                    measure.frame = n;
                    measure.split = family.kind == FamilyKind::Split;
                    trace_family(&measure, &camera);
                    measures.push(measure);
                }
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
            }
        }
        if outcome.is_err() {
            break;
        }
    }
    driver.shutdown(&mut session.world, &mut session.renderer);
    let method = "deterministic replay without temporal anti-aliasing after a deterministic \
                  settle at the route's start; every n-th frame up to four fading families \
                  (parent levels 1-8, parent box in view, nearest first) are rendered with only \
                  the parent and only the children (Streamer::force_cut), each also with every \
                  other chunk hidden, and their depth read back; in each column where the \
                  family is the topmost geometry in at least one cut (the full and the \
                  family-only depth agree at the skyline pixel), the row difference of the two \
                  skylines in px and in parent cells (2^Lp * f / d, row_difference_cells) and \
                  the skyline displacement: the distance between the two skylines as curves in \
                  the image in parent cells (displacement_cells, the gate's measure; the row \
                  difference counts a sideways step of a tower, a cliff or a cube edge as its \
                  whole height); on cube_flat, in the columns where it is \
                  topmost in both cuts, the rows are also predicted by casting pixel-centre rays \
                  against the analytic level boxes (columns where rays moved by the renderer's \
                  edge overlap, 0.8 px across or 0.05 px down, give other rows are ambiguous and \
                  not compared)";
    let report = header(&session, "probe-pop", Some(name), method)
        .with("probe", "pop")
        .with("every", every)
        .with("frames", replayed)
        .with("summary", summary_json(&measures, flat.is_some()))
        .with(
            "families",
            measures
                .iter()
                .map(|m| {
                    let worst = m.distance_cells.iter().copied().fold(0.0, f64::max);
                    let mut entry = Json::object()
                        .with("frame", m.frame)
                        .with("level", m.parent.level)
                        .with(
                            "parent",
                            vec![
                                Json::from(m.parent.pos.x),
                                Json::from(m.parent.pos.y),
                                Json::from(m.parent.pos.z),
                            ],
                        )
                        .with("split", m.split)
                        .with("columns", m.shifts_px.len())
                        .with("columns_topmost_in_both", m.both)
                        .with("max_px", m.shifts_px.iter().copied().fold(0.0, f64::max))
                        .with("max_cells", worst)
                        .with("sky_changes", m.sky_changes);
                    if flat.is_some() {
                        entry = entry
                            .with("analytic_columns", m.analytic_errors.len())
                            .with("ambiguous_columns", m.ambiguous)
                            .with(
                                "analytic_max_error_px",
                                m.analytic_errors.iter().copied().fold(0.0, f64::max),
                            );
                    }
                    entry
                })
                .collect::<Vec<_>>(),
        )
        .with("wall_seconds", started.elapsed().as_secs_f64());
    session.close()?;
    outcome?;
    let summary = report.get("summary").cloned().unwrap_or(Json::Null);
    let at = |path: &str| summary.at(path).and_then(Json::as_f64).unwrap_or(f64::NAN);
    let mut line = format!(
        "pop on `{name}`: {} families ({} with skyline columns) over {replayed} frames, {} \
         columns: displacement p95 {:.3} / max {:.3} parent cells ({:.1} / {:.1} px), sky \
         changes {:.0} px",
        measures.len(),
        at("families_with_columns"),
        at("columns"),
        at("displacement_cells.p95"),
        at("displacement_cells.max"),
        at("displacement_px.p95"),
        at("displacement_px.max"),
        at("sky_changes.total"),
    );
    if flat.is_some() {
        line.push_str(&format!(
            "; cube_flat: {:.0} columns against the analytic steps, max error {:.1} px, {:.1} % \
             within 0.5 px",
            at("analytic.columns"),
            at("analytic.max_error_px"),
            100.0 * at("analytic.share_within_half_px")
        ));
    }
    Ok(ProbeInfo {
        report,
        lines: vec![line],
        path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIMAT: FlatModel = FlatModel {
        half_edge: 20_480.0,
        offset: 1365,
        surface: 3.5,
    };

    #[test]
    fn the_flat_cube_is_one_box_per_level() {
        // Level 0: the top cell's centre lies 2.5 m above the reference surface.
        let solid = HEIMAT.solid(0);
        assert_eq!(solid.max, DVec3::splat(20_483.0));
        assert_eq!(solid.min, DVec3::splat(-20_483.0));
        for level in 0..=10_u8 {
            let size = f64::from(1_u32 << level);
            let solid = HEIMAT.solid(level);
            for (bound, outward) in [(solid.max.x, 1.0), (solid.min.x, -1.0)] {
                // Cell edges on the lattice: bound + o is a multiple of 2^L.
                let lattice = bound + f64::from(HEIMAT.offset);
                assert_eq!(lattice.rem_euclid(size), 0.0, "level {level}");
                // The last cell inside has its centre below the limit, the next one not.
                let inside = bound - outward * 0.5 * size;
                let outside = bound + outward * 0.5 * size;
                assert!(inside.abs() < 20_483.5, "level {level}");
                assert!(outside.abs() >= 20_483.5, "level {level}");
            }
        }
    }

    #[test]
    fn predicted_skylines_follow_the_level_boxes() {
        // A camera 2 m above the +Z face looking along +X at the face's far edge.
        let camera = Camera::look_at(
            DVec3::new(0.0, 0.0, 20_485.0),
            DVec3::new(10_000.0, 0.0, 20_485.0),
            DVec3::Z,
            1.0,
        );
        let size = (64, 48);
        let region = DAabb::new(
            DVec3::new(-30_000.0, -30_000.0, 0.0),
            DVec3::new(30_000.0, 30_000.0, 30_000.0),
        );
        let fine = HEIMAT
            .top_row(&camera, size, 32, 0, &region)
            .expect("the face");
        let coarse = HEIMAT
            .top_row(&camera, size, 32, 8, &region)
            .expect("the face");
        // The eye is above both surfaces: the far edge is below the horizon row (24), and
        // the coarser box (a higher or lower top) moves it.
        assert!(fine >= 24 && coarse >= 24, "{fine} {coarse}");
        let top = |level| HEIMAT.solid(level).max.z;
        if top(8) > top(0) {
            assert!(coarse <= fine);
        } else {
            assert!(coarse >= fine);
        }
        // Nothing above the horizon is ground.
        let sky = DAabb::new(
            DVec3::new(0.0, -1.0, 30_000.0),
            DVec3::new(1.0, 1.0, 30_001.0),
        );
        assert_eq!(HEIMAT.top_row(&camera, size, 32, 0, &sky), None);
    }

    #[test]
    fn columns_the_edge_overlap_decides_are_ambiguous() {
        // A strip of the +Z face 100 m wide, 1 km ahead: its top edge ends a few columns left
        // and right of the image centre.
        let camera = Camera::look_at(
            DVec3::new(0.0, 0.0, 20_485.0),
            DVec3::new(1_000.0, 0.0, 20_485.0),
            DVec3::Z,
            1.0,
        );
        let size = (64, 48);
        let region = DAabb::new(
            DVec3::new(1_000.0, -50.0, 0.0),
            DVec3::new(1_100.0, 50.0, 30_000.0),
        );
        // In the middle of the edge the moved rays agree with the centre rays.
        let middle = HEIMAT.top_row(&camera, size, 32, 0, &region);
        assert!(middle.is_some());
        assert_eq!(
            HEIMAT.unambiguous_top_row(&camera, size, 32, 0, &region),
            Some(middle)
        );
        // Next to an end some column hits the strip with its centre ray, or misses it, where
        // a ray moved by the corner slide does the opposite: the overlap decides it.
        let ambiguous: Vec<u32> = (0..size.0)
            .filter(|&x| {
                HEIMAT
                    .unambiguous_top_row(&camera, size, x, 0, &region)
                    .is_none()
            })
            .collect();
        assert!(!ambiguous.is_empty());
        assert!(
            ambiguous.iter().all(|&x| x.abs_diff(32) > 0),
            "{ambiguous:?}"
        );
        // Far from the strip every ray misses it alike: unambiguously nothing.
        assert_eq!(
            HEIMAT.unambiguous_top_row(&camera, size, 2, 0, &region),
            Some(None)
        );
    }

    /// A depth image of `width` x `height` from `depth(x, y)`.
    fn image(width: u32, height: u32, depth: impl Fn(u32, u32) -> f32) -> DepthImage {
        DepthImage {
            width,
            height,
            depth: (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| depth(x, y))
                .collect(),
        }
    }

    /// The cuts of a family that is all the geometry there is.
    fn alone(parent: DepthImage, children: DepthImage) -> FamilyCuts {
        FamilyCuts {
            parent_own: parent.clone(),
            parent,
            children_own: children.clone(),
            children,
        }
    }

    #[test]
    fn a_family_on_the_skyline_measures_its_shift_in_pixels_and_cells() {
        // Looking along −Z from the origin at a wall of chunks 100 m away: depth 0.001.
        let camera = Camera::look_at(DVec3::ZERO, DVec3::NEG_Z, DVec3::Y, 1.0);
        let (w, h) = (40_u32, 30_u32);
        let parent_cut = image(w, h, |_, y| if y >= 10 { 0.001 } else { 0.0 });
        let child_cut = image(w, h, |_, y| if y >= 12 { 0.001 } else { 0.0 });
        // A level-4 parent (16 m cells, 512 m chunks) around the wall's skyline points.
        let probe_point = unproject(&camera, (w, h), 20, 10, 0.001);
        let parent = LodKey::containing(4, probe_point.floor().as_ivec3());
        let cuts = alone(parent_cut.clone(), child_cut.clone());
        let measure = measure_family(&camera, &cuts, parent, 0, None);
        assert_eq!(measure.shifts_px.len(), w as usize);
        assert!(measure.shifts_px.iter().all(|&shift| shift == 2.0));
        assert_eq!(measure.both, w as usize);
        // One 16 m cell at 100 m: 16 · f / 100 px.
        let cell_px = 16.0 * focal_px(&camera, h) / 100.0;
        for cells in &measure.shifts_cells {
            assert!((cells - 2.0 / cell_px).abs() < 1e-6, "{cells}");
        }
        assert_eq!(measure.sky_changes, 2 * w as usize);
        // A family that draws nothing where the skyline is is not measured.
        let empty = image(w, h, |_, _| 0.0);
        let elsewhere = FamilyCuts {
            parent_own: empty.clone(),
            children_own: empty,
            ..cuts
        };
        let none = measure_family(&camera, &elsewhere, parent, 0, None);
        assert!(none.shifts_px.is_empty());
    }

    #[test]
    fn neighbour_walls_on_the_family_box_are_not_the_family() {
        // The children cut of a family seen from the side: in columns 0–19 the family's own
        // geometry is the skyline in both cuts (rows 10 and 12); in columns 20–39 a neighbour's
        // wall, which lies on the far face of the parent's box, rises above the children to
        // row 10, as the parent did (the family's children stop at row 12 there).
        let camera = Camera::look_at(DVec3::ZERO, DVec3::NEG_Z, DVec3::Y, 1.0);
        let (w, h) = (40_u32, 30_u32);
        let wall = 0.000_9_f32;
        let children = image(w, h, |x, y| match (x < 20, y) {
            (true, y) if y >= 12 => 0.001,
            (false, 10..=11) => wall,
            (false, y) if y >= 12 => 0.001,
            _ => 0.0,
        });
        let children_own = image(w, h, |_, y| if y >= 12 { 0.001 } else { 0.0 });
        // The parent's own image: the parent alone, except that in columns 30–39 the neighbour
        // stands in front of it at its skyline row.
        let parent_own = image(w, h, |_, y| if y >= 10 { 0.001 } else { 0.0 });
        let parent_cut = image(w, h, |x, y| match (x >= 30, y) {
            (true, y) if y >= 10 => 0.002,
            (_, y) if y >= 10 => 0.001,
            _ => 0.0,
        });
        // A point on the parent's box face: the old closed-box test took it for the family.
        let probe_point = unproject(&camera, (w, h), 25, 10, wall);
        let key = LodKey::containing(4, probe_point.floor().as_ivec3());
        let cuts = FamilyCuts {
            parent: parent_cut,
            parent_own,
            children,
            children_own,
        };
        let measure = measure_family(&camera, &cuts, key, 0, None);
        // Columns 0–19: the family in both cuts, shift 2. Columns 20–29: the parent is the
        // skyline of its cut, the neighbour's wall of the children cut (shift 0, the step the
        // eye sees there). Columns 30–39: the neighbour in both cuts, not measured.
        assert_eq!(measure.shifts_px.len(), 30);
        assert_eq!(measure.both, 20);
        assert!(measure.shifts_px[..20].iter().all(|&shift| shift == 2.0));
        assert!(measure.shifts_px[20..].iter().all(|&shift| shift == 0.0));
        // The analytic check compares only the 20 columns where the family is topmost in both
        // cuts. The camera stands on a corner of the parent's region inside a flat cube, so the
        // model sees the region's solid from every pixel (row 0 at both levels) and predicts no
        // step: the error of a compared column is its measured shift.
        let flat = FlatModel {
            half_edge: 20_480.0,
            offset: 0,
            surface: 3.5,
        };
        let model = measure_family(&camera, &cuts, key, 0, Some(&flat));
        assert_eq!(model.analytic_errors.len(), 20);
        assert!(model.analytic_errors.iter().all(|&error| error == 2.0));
        assert!(owns(&cuts.children, &cuts.children_own, 5, 12));
        assert!(!owns(&cuts.children, &cuts.children_own, 25, 10));
        assert!(!owns(&cuts.parent, &cuts.parent_own, 35, 10));
    }
}
