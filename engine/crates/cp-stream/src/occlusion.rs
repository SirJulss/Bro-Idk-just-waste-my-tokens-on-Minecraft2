//! Core occlusion (STREAMING.md §7.4): nodes hidden behind a grid's opaque core are not refined.
//!
//! The occluder `C_g` is the declared core shrunk by half a root cell, `2^(root_level − 1)` m, on
//! every side: a point of the shrunk box lies at least half a root cell inside the core, so the
//! cells of every drawn level that contain it are opaque. Every level-0 chunk with an override
//! inside `C_g` pushes the face of `C_g` nearest to it inward until `C_g` excludes that chunk
//! widened by the same margin (ties by `Face::index`), so player excavations stay visible.
//!
//! A node is occluded for an eye outside `C_g` iff every segment from the eye to the eight
//! corners of its box meets `C_g`: the shadow of a convex box seen from a point is convex, so the
//! corners decide for the whole box. All tests are f64 slab tests.

use cp_core::det;
use cp_core::face::Face;
use cp_core::math::{DAabb, DVec3};
use cp_voxel::{SourceShape, VoxelSnapshot};

use crate::view::ViewParams;

/// A grid's core occluder.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Occluder {
    /// The shrunk core before edits, `None` when the grid declares no (non-empty) core.
    base: Option<DAabb>,
    /// The occluder after excluding the edited chunks.
    current: Option<DAabb>,
    /// Half a root cell, m.
    margin: f64,
}

impl Occluder {
    /// No occluder: nothing is ever occluded.
    #[cfg(test)]
    pub(crate) fn none() -> Self {
        Self {
            base: None,
            current: None,
            margin: 0.0,
        }
    }

    /// The occluder of a grid with `shape`, roots at `root_level`, edits of `snapshot`.
    pub(crate) fn new(
        shape: Option<&SourceShape>,
        root_level: u8,
        snapshot: &VoxelSnapshot,
    ) -> Self {
        let margin = if root_level == 0 {
            0.5
        } else {
            f64::from(1_u32 << (root_level - 1).min(30))
        };
        let base = shape.and_then(|shape| {
            if shape.core.is_empty() {
                return None;
            }
            let core = shape.core.as_daabb().expand(-margin);
            (!core.is_empty() && core.size().cmpgt(DVec3::ZERO).all()).then_some(core)
        });
        let mut occluder = Self {
            base,
            current: base,
            margin,
        };
        occluder.rebuild(snapshot);
        occluder
    }

    /// Recomputes the edit exclusions from every level-0 override of `snapshot`, in key order.
    pub(crate) fn rebuild(&mut self, snapshot: &VoxelSnapshot) {
        self.current = self.base;
        if self.base.is_none() {
            return;
        }
        for (key, _) in snapshot.overrides() {
            if key.level == 0 {
                self.exclude(&key.aabb_voxels().as_daabb());
            }
        }
    }

    /// Pushes the nearest face inward until the occluder excludes `chunk` widened by the margin.
    fn exclude(&mut self, chunk: &DAabb) {
        let Some(current) = self.current else {
            return;
        };
        let widened = chunk.expand(self.margin);
        // Only an overlap of positive volume matters: touching boxes leave the chunk outside.
        let overlaps = (0..3).all(|axis| {
            widened.min[axis] < current.max[axis] && current.min[axis] < widened.max[axis]
        });
        if !overlaps {
            return;
        }
        let mut best: Option<(f64, Face)> = None;
        for face in Face::ALL {
            let axis = face.axis();
            let shrink = if face.is_negative() {
                widened.max[axis] - current.min[axis]
            } else {
                current.max[axis] - widened.min[axis]
            };
            // Strictly smaller wins, so ties keep the smaller face index.
            if best.is_none_or(|(amount, _)| shrink < amount) {
                best = Some((shrink, face));
            }
        }
        let Some((_, face)) = best else {
            return;
        };
        let axis = face.axis();
        let mut next = current;
        if face.is_negative() {
            next.min[axis] = widened.max[axis];
        } else {
            next.max[axis] = widened.min[axis];
        }
        self.current = (next.min[axis] < next.max[axis]).then_some(next);
    }

    /// True when `point` lies inside the (closed) occluder: occlusion is off for such an eye.
    pub(crate) fn contains(&self, point: DVec3) -> bool {
        self.current.is_some_and(|c| c.contains(point))
    }

    /// Views eligible for this grid's core test (bits match the node's occlusion memo).
    pub(crate) fn view_mask(&self, views: &[ViewParams], frustum_core_occlusion: bool) -> u32 {
        let mut mask = 0;
        for (i, view) in views.iter().enumerate().take(u32::BITS as usize) {
            if (view.is_omni() || frustum_core_occlusion) && !self.contains(view.eye) {
                mask |= 1 << i;
            }
        }
        mask
    }

    /// How far `eye` may move (m) before the occluder can hide `target` from it, 0 when that
    /// is not known: the largest distance of the eye beyond a face plane of the occluder that
    /// `target` reaches beyond as well. While the eye stays beyond that plane, the segment from
    /// it to a corner of `target` beyond the same plane never enters the occluder, so
    /// [`Self::occludes`] is false. Infinite without an occluder.
    pub(crate) fn clearance(&self, eye: DVec3, target: &DAabb) -> f64 {
        let Some(core) = self.current.as_ref() else {
            return f64::INFINITY;
        };
        let mut clear = 0.0_f64;
        for axis in 0..3 {
            if target.max[axis] > core.max[axis] {
                clear = det::max(clear, eye[axis] - core.max[axis]);
            }
            if target.min[axis] < core.min[axis] {
                clear = det::max(clear, core.min[axis] - eye[axis]);
            }
        }
        clear
    }

    /// True when the box `target` is hidden behind the occluder from `eye` (an eye inside the
    /// occluder sees everything).
    pub(crate) fn occludes(&self, eye: DVec3, target: &DAabb) -> bool {
        let Some(core) = self.current.as_ref() else {
            return false;
        };
        if core.contains(eye) {
            return false;
        }
        (0..8).all(|corner| {
            let point = DVec3::new(
                if corner & 1 == 0 {
                    target.min.x
                } else {
                    target.max.x
                },
                if corner & 2 == 0 {
                    target.min.y
                } else {
                    target.max.y
                },
                if corner & 4 == 0 {
                    target.min.z
                } else {
                    target.max.z
                },
            );
            segment_meets_box(eye, point, core)
        })
    }
}

/// True when the segment `[from, to]` meets the closed box `b` (slab test).
pub(crate) fn segment_meets_box(from: DVec3, to: DVec3, b: &DAabb) -> bool {
    let d = to - from;
    let mut t_min = 0.0_f64;
    let mut t_max = 1.0_f64;
    for axis in 0..3 {
        let (o, dir, lo, hi) = (from[axis], d[axis], b.min[axis], b.max[axis]);
        if dir == 0.0 {
            if o < lo || o > hi {
                return false;
            }
            continue;
        }
        let (mut t0, mut t1) = ((lo - o) / dir, (hi - o) / dir);
        if t0 > t1 {
            core::mem::swap(&mut t0, &mut t1);
        }
        t_min = det::max(t_min, t0);
        t_max = det::min(t_max, t1);
        if t_min > t_max {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(min: f64, max: f64) -> DAabb {
        DAabb::new(DVec3::splat(min), DVec3::splat(max))
    }

    #[test]
    fn a_clear_eye_is_never_occluded() {
        let occluder = Occluder {
            base: Some(cube(-100.0, 100.0)),
            current: Some(cube(-100.0, 100.0)),
            margin: 0.0,
        };
        // Targets on a lattice around the occluder, eyes on another: wherever the clearance is
        // positive the target is not occluded, also from every eye nearer to the plane.
        let mut clear = 0;
        for ex in [-300.0, -40.0, 20.0, 150.0, 400.0] {
            for ey in [-250.0, 0.0, 130.0] {
                for ez in [-500.0, 90.0, 101.0, 260.0] {
                    let eye = DVec3::new(ex, ey, ez);
                    for tx in [-220.0, -90.0, 10.0, 95.0, 180.0] {
                        for tz in [-240.0, -30.0, 70.0, 99.0, 140.0] {
                            let min = DVec3::new(tx, -20.0, tz);
                            let target = DAabb::new(min, min + DVec3::splat(16.0));
                            let c = occluder.clearance(eye, &target);
                            if c > 0.0 {
                                clear += 1;
                                assert!(!occluder.occludes(eye, &target), "{eye} {target:?}");
                            }
                        }
                    }
                }
            }
        }
        assert!(clear > 100, "{clear}");
        // Beyond the top plane by 30 m with a target that reaches above it: 30 m.
        let above = DAabb::new(DVec3::new(0.0, 0.0, 90.0), DVec3::new(16.0, 16.0, 106.0));
        assert_eq!(
            occluder.clearance(DVec3::new(0.0, 0.0, 130.0), &above),
            30.0
        );
        // A target wholly below the plane, an eye above it: unknown.
        let below = DAabb::new(DVec3::new(0.0, 0.0, -150.0), DVec3::new(16.0, 16.0, -134.0));
        assert_eq!(occluder.clearance(DVec3::new(0.0, 0.0, 130.0), &below), 0.0);
        assert_eq!(
            Occluder::none().clearance(DVec3::ZERO, &above),
            f64::INFINITY
        );
    }

    #[test]
    fn segments_against_a_box() {
        let b = cube(-1.0, 1.0);
        assert!(segment_meets_box(
            DVec3::new(-5.0, 0.0, 0.0),
            DVec3::new(5.0, 0.0, 0.0),
            &b
        ));
        assert!(!segment_meets_box(
            DVec3::new(-5.0, 2.0, 0.0),
            DVec3::new(5.0, 2.0, 0.0),
            &b
        ));
        // Stops short of the box.
        assert!(!segment_meets_box(
            DVec3::new(-5.0, 0.0, 0.0),
            DVec3::new(-2.0, 0.0, 0.0),
            &b
        ));
        // Ends inside.
        assert!(segment_meets_box(
            DVec3::new(-5.0, 0.0, 0.0),
            DVec3::ZERO,
            &b
        ));
        // Grazes a corner (closed box).
        assert!(segment_meets_box(
            DVec3::new(-3.0, 1.0, 1.0),
            DVec3::new(3.0, 1.0, 1.0),
            &b
        ));
    }

    #[test]
    fn far_side_is_occluded_near_side_is_not() {
        let occluder = Occluder {
            base: Some(cube(-100.0, 100.0)),
            current: Some(cube(-100.0, 100.0)),
            margin: 1.0,
        };
        let eye = DVec3::new(0.0, 0.0, 150.0);
        let far = DAabb::new(
            DVec3::new(-10.0, -10.0, -140.0),
            DVec3::new(10.0, 10.0, -120.0),
        );
        let near = DAabb::new(
            DVec3::new(-10.0, -10.0, 120.0),
            DVec3::new(10.0, 10.0, 140.0),
        );
        // Beside the cube and above its top face: in plain view.
        let beside = DAabb::new(
            DVec3::new(120.0, -10.0, 110.0),
            DVec3::new(140.0, 10.0, 130.0),
        );
        // Beside the cube at its equator: every sight line enters through the top face.
        let equator = DAabb::new(
            DVec3::new(120.0, -10.0, -10.0),
            DVec3::new(140.0, 10.0, 10.0),
        );
        assert!(occluder.occludes(eye, &far));
        assert!(!occluder.occludes(eye, &near));
        assert!(!occluder.occludes(eye, &beside));
        assert!(occluder.occludes(eye, &equator));
        // An eye inside the occluder sees everything.
        assert!(!occluder.occludes(DVec3::ZERO, &far));
    }

    #[test]
    fn edits_push_the_nearest_face_inward() {
        let mut occluder = Occluder {
            base: Some(cube(-100.0, 100.0)),
            current: Some(cube(-100.0, 100.0)),
            margin: 4.0,
        };
        // A chunk at the +Z side: the +Z face moves below it.
        occluder.exclude(&DAabb::new(
            DVec3::new(0.0, 0.0, 80.0),
            DVec3::new(32.0, 32.0, 112.0),
        ));
        let current = occluder.current.expect("still an occluder");
        assert_eq!(current.max.z, 76.0);
        assert_eq!(current.min, DVec3::splat(-100.0));
        assert_eq!(current.max.x, 100.0);
        // A chunk outside the occluder changes nothing.
        occluder.exclude(&DAabb::new(DVec3::splat(200.0), DVec3::splat(232.0)));
        assert_eq!(occluder.current.expect("unchanged"), current);
    }
}
