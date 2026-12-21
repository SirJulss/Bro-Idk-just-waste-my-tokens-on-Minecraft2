//! The LOD metric (STREAMING.md §7.2) and the slack of the incremental walk (§7.5).
//!
//! For node N (level L, voxel box `B_N`) and every drawing view v:
//! `e_v(N) = 2^L · f_v · σ_v(N) / (τ · b · d_v)` if `inside_v(N)` and N is not occluded for v,
//! else 0, with `d_v = max(0.5 m, min(dist(eye_v, B_N), dist(ahead_v, B_N)))`;
//! `e(N) = max_v e_v(N)`. A leaf splits iff `e > 1`, a split node merges iff `e < 1 / 1.15`.
//!
//! The slack of a node is the smallest eye travel (m, as counted by the odometer) after which its
//! decision may change: per view the distance between `d_v` and the threshold distance of the
//! decision that applies to the node, capped at 64 m while occlusion can matter and the eye has
//! no clearance (§7.4, [`Occluder::clearance`]). Bias changes move the threshold distances instead of the
//! eye; the walk's odometer of level L adds that movement (`2^L · drift`, see
//! [`crate::octree::Odometer`]), so the same slack covers both.

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::math::{DAabb, DVec3};

use crate::grid::CubeFrame;
use crate::occlusion::Occluder;
use crate::view::{ViewKind, ViewParams, box_in_frustum};

/// Smallest distance the metric uses, m.
pub(crate) const MIN_DISTANCE_M: f64 = 0.5;
/// Longest eye travel between two occlusion checks of a node, m (§7.4).
pub(crate) const OCCLUSION_RECHECK_M: f64 = 64.0;
/// Growth of a split node's box for the occlusion merge test, as a fraction of its extent (§7.4).
const OCCLUSION_MERGE_GROWTH: f64 = 0.1;
/// Smallest half-width of the silhouette band, m.
const BAND_MIN_HALF_WIDTH_M: f64 = 256.0;
/// Safety margin subtracted from every slack, m (rounding of the distance computations).
const SLACK_MARGIN_M: f64 = 1e-6;

/// Euclidean distance from `p` to the closed box `b`, 0 inside.
#[must_use]
pub(crate) fn distance_to_box(p: DVec3, b: &DAabb) -> f64 {
    let axis = |i: usize| det::max(det::max(b.min[i] - p[i], 0.0), p[i] - b.max[i]);
    let (x, y, z) = (axis(0), axis(1), axis(2));
    (x * x + y * y + z * z).sqrt()
}

/// `2^level` as f64 (exact).
#[inline]
#[must_use]
pub(crate) fn cell_m(level: u8) -> f64 {
    f64::from(1_u32 << level.min(31))
}

/// The voxel box of `key` in lattice m.
#[inline]
#[must_use]
pub(crate) fn bounds_of(key: LodKey) -> DAabb {
    key.aabb_voxels().as_daabb()
}

/// Everything the metric reads besides the node.
pub(crate) struct MetricCtx<'a> {
    /// The grid's drawing views.
    pub views: &'a [ViewParams],
    /// τ in px.
    pub tau: f64,
    /// The merge factor (1.15).
    pub merge_factor: f64,
    /// Gain of the silhouette band (1.0 when the lever turned it off).
    pub silhouette_gain: f64,
    /// Gain of skyline nodes (1.0 when off).
    pub skyline_gain: f64,
    /// The grid's cube, if any.
    pub cube: Option<&'a CubeFrame>,
    /// The grid's occluder.
    pub occluder: &'a Occluder,
    /// Bit i: occlusion applies to view i from outside the grid's core.
    pub occlusion_views: u32,
}

/// The node-side inputs of one evaluation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeInput {
    /// The chunk.
    pub key: LodKey,
    /// True for a split node (the merge threshold applies), false for a leaf.
    pub split: bool,
    /// A skyline node.
    pub skyline: bool,
    /// `Some(bits)`: use these occlusion results instead of testing (the walk check's memo).
    pub occlusion_memo: Option<u32>,
}

/// The result of one evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Eval {
    /// `e(N)`.
    pub e: f64,
    /// `e` at the Primary eye without look-ahead, gains or occlusion.
    pub e_eye: f64,
    /// Eye travel after which the decision may change, m.
    pub slack: f64,
    /// Bit i: occluded for view i.
    pub occluded: u32,
    /// In the silhouette band of some omni view.
    pub band: bool,
}

/// True when `bounds` (level `level`) meets the silhouette band of a view with eye-side faces
/// `eye_side`.
pub(crate) fn in_band(cube: &CubeFrame, eye_side: u8, level: u8, bounds: &DAabb) -> bool {
    if eye_side == 0 {
        return false;
    }
    let w = det::max(4.0 * cell_m(level), BAND_MIN_HALF_WIDTH_M);
    CubeFrame::silhouette_edges(eye_side).any(|edge| cube.edge_box(edge, w).intersects(bounds))
}

/// `e` of `key` for the Primary view `view` at its eye, without look-ahead, gains or occlusion
/// (the lag metric of gate A4): `2^L · f / (τ · b · max(0.5 m, dist(eye, B)))`, with the
/// level-1 bias `b₁` for level 1.
#[must_use]
pub(crate) fn e_at_eye(view: &ViewParams, key: LodKey, tau: f64) -> f64 {
    let bounds = bounds_of(key);
    let bias = if key.level == 1 {
        view.bias1
    } else {
        view.bias
    };
    let d_eye = distance_to_box(view.eye, &bounds);
    cell_m(key.level) * view.focal / (tau * bias * det::max(MIN_DISTANCE_M, d_eye))
}

/// Evaluates one node.
pub(crate) fn evaluate(ctx: &MetricCtx<'_>, node: NodeInput) -> Eval {
    let level = node.key.level;
    let bounds = bounds_of(node.key);
    let size = cell_m(level);
    let mut eval = Eval {
        e: 0.0,
        e_eye: 0.0,
        slack: f64::INFINITY,
        occluded: 0,
        band: false,
    };
    for (i, view) in ctx.views.iter().enumerate() {
        let d_eye = distance_to_box(view.eye, &bounds);
        let d_ahead = distance_to_box(view.ahead, &bounds);
        let distance = det::min(d_eye, d_ahead);
        // A box in range has every ancestor in range. Keep split parents through
        // the usual merge margin, and revisit when either eye can cross the boundary.
        if let Some(radius) = view.detail_radius {
            let boundary = if node.split {
                radius * ctx.merge_factor
            } else {
                radius
            };
            eval.slack = det::min(eval.slack, (distance - boundary).abs());
            if distance > boundary {
                continue;
            }
        }
        let d = det::max(MIN_DISTANCE_M, distance);
        let inside = match view.kind {
            ViewKind::Frustum => view
                .demand
                .as_ref()
                .is_none_or(|f| box_in_frustum(f, view.eye, &bounds)),
            ViewKind::Primary | ViewKind::Omni => true,
        };
        let bias = if level == 1 { view.bias1 } else { view.bias };
        if view.kind == ViewKind::Primary {
            eval.e_eye = e_at_eye(view, node.key, ctx.tau);
        }
        if !inside {
            continue;
        }
        // LICHT §10 C10 extends §7.2 on the selected eyepiece only.
        // Use the higher demand in both the threshold and its slack.
        let mut sigma = view.detail_gain(&bounds);
        if view.is_omni() {
            let gain = view.silhouette(level, ctx.silhouette_gain);
            if let Some(cube) = ctx.cube
                && gain > 1.0
                && in_band(cube, view.eye_side, level, &bounds)
            {
                eval.band = true;
                sigma = det::max(sigma, gain);
            }
            if node.skyline && ctx.skyline_gain > 1.0 {
                sigma = det::max(sigma, ctx.skyline_gain);
            }
        }
        // Distance at which e_v = 1.
        let base = view.threshold(level, size * view.focal * sigma / (ctx.tau * bias));
        let e_raw = base / d;
        let threshold_d = if node.split {
            base * ctx.merge_factor
        } else {
            base
        };
        let mut slack = (d - threshold_d).abs();
        // Occlusion can only lower e; it matters when e_raw would keep the node refined.
        let matters = if node.split {
            e_raw * ctx.merge_factor >= 1.0
        } else {
            e_raw > 1.0
        };
        let mut occluded = false;
        if level >= 2 && ctx.occlusion_views & (1 << i) != 0 && matters {
            let target = if node.split {
                bounds.expand(OCCLUSION_MERGE_GROWTH * 32.0 * size)
            } else {
                bounds
            };
            // An eye beyond a face plane of the occluder sees every box that reaches beyond
            // the same plane, and goes on seeing it until it has crossed the plane: such a
            // node (every node of the face the eye flies over) needs no test and no recheck
            // within that distance. Without this every split node of level 2 and above came
            // due after 64 m of travel, twelve frames at 321 m/s (gate A6).
            let clear = ctx.occluder.clearance(view.eye, &target);
            occluded = match node.occlusion_memo {
                Some(memo) => memo & (1 << i) != 0,
                None if clear > 0.0 => false,
                None => {
                    // Hidden from the eye and from where it will be shortly (§7.4 with the
                    // occlusion look-ahead of [`crate::view::OCCLUSION_LOOKAHEAD`]).
                    ctx.occluder.occludes(view.eye, &target)
                        && (view.occlusion_ahead == view.eye
                            || ctx.occluder.occludes(view.occlusion_ahead, &target))
                }
            };
            slack = det::min(slack, det::max(clear, OCCLUSION_RECHECK_M));
        }
        if occluded {
            eval.occluded |= 1 << i;
        } else {
            eval.e = det::max(eval.e, e_raw);
        }
        eval.slack = det::min(eval.slack, slack);
    }
    // Neither a node in the silhouette band nor a skyline node has slack 0 (§7.5 gives both
    // slack 0, a recorded deviation). The band of a view is fixed in space while the eye stays
    // on the same side of every face plane and the silhouette lever stays where it is; a
    // change of either requests a full walk (`Core::ingest`, `Core::levers`). A skyline flag
    // changes only in a skyline pass, which makes the node due. Both gains are part of the
    // threshold distance above, so these slacks are as exact as any node's. With slack 0 the
    // walk visited every band node (about 230 on the low pass) and every skyline leaf with all
    // their ancestors in every frame (gate A6).
    if eval.slack.is_finite() {
        eval.slack = det::max(0.0, eval.slack - SLACK_MARGIN_M);
    }
    eval
}

/// Priority `p(N) = max_v(w_v · k_v · e_v(N))` (k = 1 inside a Primary or Frustum view's
/// frustum, 0.5 otherwise) and whether `B_N` meets such a frustum, from the evaluation's `e_v`
/// recomputed per view without occlusion (priorities only order requests).
pub(crate) fn priority(ctx: &MetricCtx<'_>, key: LodKey, skyline: bool) -> (f64, bool, bool) {
    let bounds = bounds_of(key);
    let size = cell_m(key.level);
    let mut p: f64 = 0.0;
    let mut in_frustum = false;
    let mut in_primary = false;
    for view in ctx.views {
        let distance = det::min(
            distance_to_box(view.eye, &bounds),
            distance_to_box(view.ahead, &bounds),
        );
        if view.detail_radius.is_some_and(|radius| distance > radius) {
            continue;
        }
        let d = det::max(MIN_DISTANCE_M, distance);
        if view.kind == ViewKind::Frustum
            && !view
                .demand
                .as_ref()
                .is_none_or(|f| box_in_frustum(f, view.eye, &bounds))
        {
            continue;
        }
        let inside_true = view
            .frustum
            .as_ref()
            .is_some_and(|f| box_in_frustum(f, view.eye, &bounds));
        if inside_true {
            in_frustum = true;
            if view.kind == ViewKind::Primary {
                in_primary = true;
            }
        }
        // Prioritise the same detail requested by evaluate.
        let mut sigma = view.detail_gain(&bounds);
        if view.is_omni() {
            let gain = view.silhouette(key.level, ctx.silhouette_gain);
            if let Some(cube) = ctx.cube
                && gain > 1.0
                && in_band(cube, view.eye_side, key.level, &bounds)
            {
                sigma = det::max(sigma, gain);
            }
            if skyline && ctx.skyline_gain > 1.0 {
                sigma = det::max(sigma, ctx.skyline_gain);
            }
        }
        let bias = if key.level == 1 {
            view.bias1
        } else {
            view.bias
        };
        let e = size * view.focal * sigma / (ctx.tau * bias * d);
        let e = if view.reserve < 1. || view.sky_pixel > 0. {
            view.threshold(key.level, e * d) / d
        } else {
            e
        };
        let k = if inside_true { 1.0 } else { 0.5 };
        p = det::max(p, view.weight * k * e);
    }
    (p, in_frustum, in_primary)
}

/// The queue key of priority `p`: `⌊2^24 / (1 + p)⌋` (lower is more urgent).
#[must_use]
pub(crate) fn queue_key(p: f64) -> u32 {
    let p = det::max(p, 0.0);
    let key = (f64::from(1_u32 << 24) / (1.0 + p)).floor();
    if key.is_finite() { key as u32 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StreamConfig;
    use crate::ids::ViewId;
    use crate::view::{GridView, ViewDesc};
    use cp_core::math::{DQuat, IVec3};

    fn primary(eye: DVec3, velocity: DVec3) -> ViewParams {
        primary_grid(eye, velocity, "", false, 1.0)
    }

    fn primary_grid(
        eye: DVec3,
        velocity: DVec3,
        key: &str,
        pressure: bool,
        bias: f64,
    ) -> ViewParams {
        let desc = ViewDesc {
            id: ViewId(0),
            kind: ViewKind::Primary,
            fov_y: 60.0_f64.to_radians(),
            aspect: 16.0 / 9.0,
            viewport_px: [1920, 1080],
            lod_bias: 1.0,
            priority_weight: 1.0,
        };
        let view = GridView {
            view: ViewId(0),
            eye,
            view_to_grid: DQuat::IDENTITY,
            velocity,
            up: DVec3::Y,
            draw: true,
        };
        ViewParams::new(
            &desc,
            &view,
            &StreamConfig::default(),
            bias,
            None,
            key,
            pressure,
        )
    }

    #[test]
    fn shared_pressure_protects_zoom_and_the_ground_floor() {
        let cube = CubeFrame {
            centre: DVec3::ZERO,
            half_edge: 20480.,
        };
        let mut v = primary_grid(
            DVec3::Z * 20500.,
            DVec3::ZERO,
            "cubeplanet:cube_land",
            true,
            1.5,
        );
        v.altitude = 20.;
        let near = v.bias1;
        v.share_budget(&cube, 1, true);
        assert_eq!(v.reserve, 1.);
        v.share_budget(&cube, 5, true);
        assert!(v.reserve < 1.);
        assert_eq!(v.bias1, near);
        let mut sky = primary(DVec3::Z * 600000., DVec3::ZERO);
        sky.altitude = 579520.;
        sky.share_budget(&cube, 1, true);
        assert!(sky.weight < v.weight);
        assert!(sky.threshold(5, 100000.) < 100000.);
        assert_eq!(sky.threshold(8, 100000.), 100000.);
        let mut zoom = primary(DVec3::Z * 600000., DVec3::ZERO);
        zoom.kind = ViewKind::Frustum;
        zoom.altitude = sky.altitude;
        zoom.focal *= 100.;
        zoom.share_budget(&cube, 5, true);
        assert_eq!(zoom.threshold(5, 100000.), 100000.);
    }

    #[test]
    fn only_a_pressured_land_grid_drops_near_silhouette_refinements() {
        let land = "cubeplanet:cube_land";
        let view =
            |key, pressure, bias| primary_grid(DVec3::ZERO, DVec3::ZERO, key, pressure, bias);
        for ordinary in [
            view("cubeplanet:cube_hills", true, 1.),
            view(land, false, 1.),
        ] {
            assert_eq!(ordinary.bias, 1.);
            assert_eq!(ordinary.silhouette(1, 1.5), 1.5);
            assert_eq!(ordinary.silhouette(6, 1.), 1.);
        }
        assert_eq!(
            view("cubeplanet:cube_flat", true, 1.5).silhouette(3, 1.5),
            1.5
        );
        for pressed in [view(land, true, 1.), view(land, false, 1.5)] {
            assert_eq!(pressed.bias, 1.5);
            assert!((2. * pressed.focal / (6. * pressed.bias1) - 240.).abs() < 1e-8);
            for l in 1..=5 {
                assert_eq!(pressed.silhouette(l, 1.5), 1.);
            }
            assert_eq!(pressed.silhouette(6, 1.), 1.5);
            assert_eq!(pressed.silhouette(10, 1.), 1.5);
        }
    }

    fn ctx<'a>(views: &'a [ViewParams], occluder: &'a Occluder) -> MetricCtx<'a> {
        MetricCtx {
            views,
            tau: 6.0,
            merge_factor: 1.15,
            silhouette_gain: 1.5,
            skyline_gain: 1.5,
            cube: None,
            occluder,
            occlusion_views: 0,
        }
    }

    fn no_occluder() -> Occluder {
        Occluder::none()
    }

    #[test]
    fn distance_to_a_box() {
        let b = DAabb::new(DVec3::ZERO, DVec3::splat(10.0));
        assert_eq!(distance_to_box(DVec3::splat(5.0), &b), 0.0);
        assert_eq!(distance_to_box(DVec3::new(13.0, 5.0, 5.0), &b), 3.0);
        assert_eq!(distance_to_box(DVec3::new(13.0, 14.0, 5.0), &b), 5.0);
    }

    #[test]
    fn level_distances_match_the_table() {
        // D_L = 2^L · 935.3 / 6: a level-2 node splits below 623.5 m.
        let occluder = no_occluder();
        let key = LodKey::new(2, IVec3::ZERO);
        let at = |x: f64| {
            let views = [primary(DVec3::new(128.0 + x, 64.0, 64.0), DVec3::ZERO)];
            evaluate(
                &ctx(&views, &occluder),
                NodeInput {
                    key,
                    split: false,
                    skyline: false,
                    occlusion_memo: None,
                },
            )
        };
        let near = at(623.0);
        let far = at(624.5);
        assert!(near.e > 1.0 && far.e < 1.0, "{near:?} {far:?}");
        assert!((near.slack - 0.538).abs() < 0.01, "{near:?}");
    }

    #[test]
    fn look_ahead_and_level1_floor() {
        let occluder = no_occluder();
        let key = LodKey::new(3, IVec3::ZERO);
        // 2,000 m away, approaching at 2,000 m/s: the look-ahead point is 1,000 m away.
        let views = [primary(
            DVec3::new(2256.0, 128.0, 128.0),
            DVec3::new(-2000.0, 0.0, 0.0),
        )];
        let eval = evaluate(
            &ctx(&views, &occluder),
            NodeInput {
                key,
                split: false,
                skyline: false,
                occlusion_memo: None,
            },
        );
        assert!(
            (eval.e - 8.0 * 935.307 / 6.0 / 1000.0).abs() < 1e-3,
            "{eval:?}"
        );
        assert!((eval.e_eye - 8.0 * 935.307 / 6.0 / 2000.0).abs() < 1e-3);
        // At bias 1.5 the level-1 split still happens at 240 m.
        let mut view = primary(DVec3::new(32.0, 32.0, 32.0 + 239.0 + 32.0), DVec3::ZERO);
        view.bias = 1.5;
        view.bias1 = det::min(1.5, 2.0 * view.focal / (240.0 * 6.0));
        let views = [view];
        let eval = evaluate(
            &ctx(&views, &occluder),
            NodeInput {
                key: LodKey::new(1, IVec3::ZERO),
                split: false,
                skyline: false,
                occlusion_memo: None,
            },
        );
        assert!(eval.e > 1.0, "{eval:?}");
    }

    #[test]
    fn queue_keys() {
        assert_eq!(queue_key(0.0), 1 << 24);
        assert_eq!(queue_key(1.0), 1 << 23);
        assert!(queue_key(1e30) < 2);
    }

    #[test]
    fn bounded_omni_keeps_near_detail_and_leaves_other_views_in_control_outside() {
        let occluder = no_occluder();
        let key = LodKey::new(3, IVec3::ZERO);
        let error = |distance: f64, split, other: Option<ViewParams>, velocity| {
            let mut omni = primary(DVec3::new(-distance, 10.0, 10.0), velocity);
            omni.kind = ViewKind::Omni;
            omni.frustum = None;
            omni.detail_radius = Some(312.0);
            let mut views = vec![omni];
            views.extend(other);
            evaluate(
                &ctx(&views, &occluder),
                NodeInput {
                    key,
                    split,
                    skyline: false,
                    occlusion_memo: None,
                },
            )
        };
        assert!(error(312.0, false, None, DVec3::ZERO).e > 1.0);
        let outside = error(320.0, false, None, DVec3::ZERO);
        assert_eq!(outside.e, 0.0);
        assert!((outside.slack - 8.0).abs() < 1e-5);
        assert!(error(320.0, true, None, DVec3::ZERO).e > 1.0);
        assert_eq!(error(360.0, true, None, DVec3::ZERO).e, 0.0);
        assert!(error(320.0, false, None, 20.0 * DVec3::X).e > 1.0);
        let player = primary(DVec3::splat(1.0), DVec3::ZERO);
        assert!(error(1000.0, false, Some(player), DVec3::ZERO).e > 1.0);
    }
}
