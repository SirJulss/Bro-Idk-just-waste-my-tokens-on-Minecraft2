//! Views (cameras) and their per-frame parameters (STREAMING.md §2.2 I2, §3.3, §7.2).

use cp_core::det;
use cp_core::math::{DAabb, DQuat, DVec3, Frustum, Mat3};

use crate::ids::ViewId;

/// What a view refines (STREAMING.md §2.1 "view kinds").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// The player camera, exactly one per frame: LOD in every direction.
    Primary,
    /// Other cameras that need LOD in every direction (other players, observers).
    Omni,
    /// Telescope or map camera: refines only inside its frustum widened by 5 %.
    Frustum,
}

/// A camera, the same for every grid it looks at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewDesc {
    /// Matches the [`GridView`]s of this view.
    pub id: ViewId,
    /// Primary, Omni or Frustum.
    pub kind: ViewKind,
    /// Full vertical field of view in radians, `0 < fov_y < π`.
    pub fov_y: f64,
    /// Width / height.
    pub aspect: f64,
    /// Viewport size in px; the height enters the focal length, capped at the reference height.
    pub viewport_px: [u32; 2],
    /// The governor's bias, `[1.0, 1.5]` (larger = coarser).
    pub lod_bias: f64,
    /// Weight of this view's demand in priorities (1.0 for the player).
    pub priority_weight: f64,
}

/// A view as seen from one grid, in that grid's lattice frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridView {
    /// The [`ViewDesc`] this belongs to.
    pub view: ViewId,
    /// Eye in lattice m (grid-local level-0 coordinates).
    pub eye: DVec3,
    /// Orientation of the view in the grid frame: maps view-space directions (camera looks along
    /// −Z, +Y up) to grid directions.
    pub view_to_grid: DQuat,
    /// Eye velocity in the grid frame, m/s (for the 0.5 s look-ahead).
    pub velocity: DVec3,
    /// Unit "up" at the eye (−gravity), in the grid frame (skylines).
    pub up: DVec3,
    /// False when the view does not draw this grid (it then adds no demand).
    pub draw: bool,
}

/// Widening of a Frustum view's frustum for its demand (I2).
const FRUSTUM_WIDENING: f64 = 1.05;

/// Focal length `f_v = min(H, reference) / 2 / tan(fov_y / 2)` in px.
#[must_use]
pub(crate) fn focal_px(fov_y: f64, height_px: u32, reference_px: u32) -> f64 {
    let height = f64::from(height_px.min(reference_px).max(1));
    height * 0.5 / det::tan(0.5 * fov_y)
}

/// The look-ahead point `eye + clamp_len(velocity · s, max_m)`.
#[must_use]
pub(crate) fn look_ahead(eye: DVec3, velocity: DVec3, seconds: f64, max_m: f64) -> DVec3 {
    let offset = velocity * seconds;
    let length = offset.length();
    if length > max_m && length > 0.0 {
        eye + offset * (max_m / length)
    } else {
        eye + offset
    }
}

/// The frustum of a view at the origin, for eye-relative boxes.
#[must_use]
pub(crate) fn frustum(rotation: DQuat, fov_y: f64, aspect: f64) -> Frustum {
    let view_rot = Mat3::from_quat(rotation.normalize().as_quat()).transpose();
    Frustum::from_rotation_fov(view_rot, fov_y as f32, aspect as f32)
}

/// The field of view whose half-angle tangent is `factor` times that of `fov_y`.
#[must_use]
pub(crate) fn widened_fov(fov_y: f64, factor: f64) -> f64 {
    let half = det::tan(0.5 * fov_y) * factor;
    2.0 * det::atan(half)
}

/// The core occlusion of §7.4 looks this many look-aheads along the velocity (1.5 s at the
/// default 0.5 s). The far faces of a body are hidden until the eye comes near an edge; without
/// a look-ahead they came into view four levels too coarse (`e_eye` 14 on the low pass, gate
/// A4) and refined in sight.
pub(crate) const OCCLUSION_LOOKAHEAD: f64 = 3.0;

/// True when the lattice box `bounds` meets `frustum` of a view at `eye` (conservative).
#[must_use]
pub(crate) fn box_in_frustum(frustum: &Frustum, eye: DVec3, bounds: &DAabb) -> bool {
    let centre = (bounds.center() - eye).as_vec3();
    let half = bounds.half_extent().as_vec3();
    frustum.intersects_aabb(centre, half)
}

/// The round field stop used by MapOverlay, in camera-relative grid space.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Aperture {
    forward: DVec3,
    slope: f64,
    blend: f64,
}

impl Aperture {
    fn new(eye: DVec3, rotation: DQuat, slope: f64, cube: Option<&crate::grid::CubeFrame>) -> Self {
        // A whole-body image gets the full C10 demand. When the nominal
        // edge spans two diameters the lens covers at most half an edge:
        // use the ordinary close-up metric. Smoothstep has zero slope
        // at both ends, and the original split/merge hysteresis still applies.
        let blend = cube.map_or(1., |body| {
            let radius = slope * eye.distance(body.centre);
            if radius <= 0. {
                return 0.;
            }
            let t = det::clamp(2. - body.half_edge / radius, 0., 1.);
            t * t * (3. - 2. * t)
        });
        Self {
            forward: rotation.normalize() * DVec3::NEG_Z,
            slope,
            blend,
        }
    }

    /// The box's support against the cone plane through its radial direction
    /// conservatively retains edge cells. No centre-only test or screen warp.
    pub(crate) fn weight(self, eye: DVec3, bounds: &DAabb) -> f64 {
        if self.blend == 0. {
            return 0.;
        }
        let q = bounds.center() - eye;
        let half = bounds.half_extent();
        let z = q.dot(self.forward);
        if z + self.forward.abs().dot(half) < 0. {
            return 0.;
        }
        let radial = q - self.forward * z;
        let distance = radial.length();
        if distance > self.slope * z && distance > 0. {
            let n = radial / distance - self.forward * self.slope;
            if distance - self.slope * z > half.dot(n.abs()) {
                return 0.;
            }
        }
        self.blend
    }
}

/// One view's parameters for one grid in the current frame.
#[derive(Clone, Debug)]
pub(crate) struct ViewParams {
    /// The view.
    pub id: ViewId,
    /// Its kind.
    pub kind: ViewKind,
    /// Eye, lattice m.
    pub eye: DVec3,
    /// Look-ahead point, lattice m.
    pub ahead: DVec3,
    /// The eye [`OCCLUSION_LOOKAHEAD`] look-aheads on (at most the longest look-ahead), lattice
    /// m: a node counts as occluded by the core only when it is hidden from the eye and from
    /// here, so that what is about to come into view is refined before it does.
    pub occlusion_ahead: DVec3,
    /// Unit up.
    pub up: DVec3,
    /// Orientation (view → grid).
    pub rotation: DQuat,
    /// Vertical field of view, radians.
    pub fov_y: f64,
    /// Aspect ratio.
    pub aspect: f64,
    /// Focal length, px.
    pub focal: f64,
    /// Additional LICHT §10 C10 demand. One for every ordinary view.
    pub eyepiece_gain: f64,
    aperture: Aperture,
    /// Effective bias `b`.
    pub bias: f64,
    /// Keep the distant silhouette but stop boosting L1 through L5 on busy land grids.
    pub land_pressure: bool,
    /// The role in a multi-body cut, retained even on frames without pressure.
    pub secondary: Option<bool>,
    /// Resolution retained for the ground eye when another view shares its cut.
    pub reserve: f64,
    /// Projected cell threshold in pixels on a secondary body (0 disables it).
    pub sky_pixel: f64,
    /// Effective bias of level 1 (the level-1 floor).
    pub bias1: f64,
    /// Priority weight.
    pub weight: f64,
    /// The true frustum (Primary and Frustum views): priorities and in-frustum counts.
    pub frustum: Option<Frustum>,
    /// The widened frustum of a Frustum view: demand only inside it.
    pub demand: Option<Frustum>,
    /// Maximum distance to a box at which this view contributes detail, if bounded.
    pub detail_radius: Option<f64>,
    /// Eye-side faces of the grid's cube (bit `Face::index`), 0 without a cube frame.
    pub eye_side: u8,
    /// Eye altitude above the cube's reference surface (`‖e − c‖∞ − R`), +∞ without a cube.
    pub altitude: f64,
}

impl ViewParams {
    // At step 1 the sky alone yields detail. The other steps reserve
    // progressively less of the background Primary above its ground ring.
    const GROUND_RESERVE: [f64; 4] = [1., 0.85, 0.7, 0.58];

    pub(crate) fn joint_steps<'a>(
        mut snapshots: impl ExactSizeIterator<Item = &'a cp_voxel::VoxelSnapshot>,
    ) -> u8 {
        if snapshots.len() > 1
            && snapshots.any(|s| s.base().identity().key == "cubeplanet:cube_land")
        {
            Self::GROUND_RESERVE.len() as u8
        } else {
            0
        }
    }

    /// The admission counters already sum all grids. Spend the first lever
    /// on small bodies, using the optics of each view (including the scope).
    /// A secondary body's demand can only end early below one projected pixel.
    /// Further levers release distant ground refinements. Keep the 240 m
    /// player ring and the 312 m Omni requirement on the shared observer cut.
    pub(crate) fn share_budget(&mut self, cube: &crate::CubeFrame, step: u8, aside: bool) {
        if step == 0 {
            return;
        }
        if self.secondary.unwrap_or(self.altitude > cube.half_edge) {
            let fraction = cube.half_edge / (self.altitude * det::tan(self.fov_y * 0.5));
            let share = det::clamp(fraction * fraction / self.aspect, 0., 1.);
            self.weight *= 0.25 + 0.75 * share;
            // Quantise the threshold (and thus the incremental walk's
            // invalidation), not the distance or the priority. A view
            // filling the frame gets the most conservative error bound.
            self.sky_pixel = (8. - (share * 7.).ceil()) / 8.;
        } else if aside && self.kind == ViewKind::Primary && self.land_pressure {
            let i = usize::from(step - 1).min(Self::GROUND_RESERVE.len() - 1);
            self.reserve = Self::GROUND_RESERVE[i];
        }
    }

    pub(crate) fn threshold(&self, parent: u8, ordinary: f64) -> f64 {
        if self.sky_pixel > 0. {
            return det::min(
                ordinary,
                self.focal * f64::from(1u32 << parent) / self.sky_pixel,
            );
        }
        if parent > 1 && self.reserve < 1. {
            return det::max(ordinary * self.reserve, det::min(ordinary, 240.));
        }
        ordinary
    }

    /// Gain for a refinement of this parent. The global silhouette lever still
    /// controls every other generator independently of the land policy.
    pub(crate) fn silhouette(&self, parent: u8, ordinary: f64) -> f64 {
        if self.land_pressure {
            if parent <= 5 { 1.0 } else { 1.5 }
        } else {
            ordinary
        }
    }

    /// Builds the parameters of `desc` seen through `view`, with the effective bias `bias`.
    pub(crate) fn new(
        desc: &ViewDesc,
        view: &GridView,
        config: &crate::config::StreamConfig,
        bias: f64,
        cube: Option<&crate::grid::CubeFrame>,
        generator: &str,
        pressure: bool,
    ) -> Self {
        // A forecast has no admission loop. Request the same cut there by
        // supplying the maximum bias. Apply the L1 floor after the override.
        let land_pressure =
            generator == "cubeplanet:cube_land" && (pressure || bias == crate::MAX_BIAS);
        let bias = if land_pressure { crate::MAX_BIAS } else { bias };
        let focal = focal_px(desc.fov_y, desc.viewport_px[1], config.reference_height_px);
        // b₁ = min(b, 2 · f / (floor · τ)) keeps the level-0/1 split at or beyond the floor.
        let bias1 = if config.level1_floor_m > 0.0 {
            det::min(bias, 2.0 * focal / (config.level1_floor_m * config.tau_px))
        } else {
            bias
        };
        let (frustum, demand) = match desc.kind {
            ViewKind::Primary => (
                Some(frustum(view.view_to_grid, desc.fov_y, desc.aspect)),
                None,
            ),
            ViewKind::Omni => (None, None),
            ViewKind::Frustum => {
                let wide = widened_fov(desc.fov_y, FRUSTUM_WIDENING);
                (
                    Some(frustum(view.view_to_grid, desc.fov_y, desc.aspect)),
                    Some(frustum(view.view_to_grid, wide, desc.aspect)),
                )
            }
        };
        let (eye_side, altitude) = match cube {
            Some(cube) => (cube.eye_side(view.eye), cube.altitude(view.eye)),
            None => (0, f64::INFINITY),
        };
        Self {
            id: desc.id,
            kind: desc.kind,
            eye: view.eye,
            ahead: look_ahead(
                view.eye,
                view.velocity,
                config.lookahead_s,
                config.lookahead_max_m,
            ),
            occlusion_ahead: look_ahead(
                view.eye,
                view.velocity,
                OCCLUSION_LOOKAHEAD * config.lookahead_s,
                config.lookahead_max_m,
            ),
            up: view.up,
            rotation: view.view_to_grid,
            fov_y: desc.fov_y,
            aspect: desc.aspect,
            focal,
            eyepiece_gain: 1.0,
            aperture: if desc.kind == ViewKind::Frustum {
                Aperture::new(
                    view.eye,
                    view.view_to_grid,
                    det::tan(0.5 * desc.fov_y) * det::min(1., desc.aspect),
                    cube,
                )
            } else {
                Aperture::default()
            },
            bias,
            land_pressure,
            secondary: None,
            reserve: 1.,
            sky_pixel: 0.,
            bias1,
            weight: desc.priority_weight,
            frustum,
            demand,
            detail_radius: if desc.kind == ViewKind::Omni {
                config.omni_detail_radius_m
            } else {
                None
            },
            eye_side,
            altitude,
        }
    }

    /// Extra sampling demand for the E5 1° eyepiece. Keep the optical
    /// focal length and the 5% demand frustum unchanged. The governor's
    /// bias still applies. Never exceed the 250,000 px telescope budget.
    pub(crate) fn request_eyepiece_detail(&mut self, tau_px: f64) {
        if self.kind == ViewKind::Frustum {
            self.eyepiece_gain = det::max(1., det::min(tau_px / 2., 250_000. / self.focal));
        }
    }

    /// The additional demand is confined to the actual visible circle.
    pub(crate) fn detail_gain(&self, bounds: &DAabb) -> f64 {
        if self.eyepiece_gain == 1. {
            return 1.;
        }
        1. + (self.eyepiece_gain - 1.) * self.aperture.weight(self.eye, bounds)
    }

    /// Preserve incremental-walk correctness when the camera moves or turns
    /// without crossing the rectangular demand frustum.
    pub(crate) fn aperture_change(
        &self,
        eye: DVec3,
        rotation: DQuat,
        cube: Option<&crate::grid::CubeFrame>,
    ) -> Option<[Aperture; 2]> {
        if self.eyepiece_gain == 1. {
            return None;
        }
        let old = Aperture::new(eye, rotation, self.aperture.slope, cube);
        (old.blend > 0. || self.aperture.blend > 0.).then_some([old, self.aperture])
    }

    /// True for Primary and Omni views (they refine in every direction, get the gains and are
    /// occluded by the core).
    pub(crate) fn is_omni(&self) -> bool {
        matches!(self.kind, ViewKind::Primary | ViewKind::Omni)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focal_length_of_the_reference_viewport() {
        let f = focal_px(60.0_f64.to_radians(), 1080, 1080);
        assert!((f - 935.307).abs() < 1e-3, "{f}");
        // Larger viewports are capped at the reference height.
        assert_eq!(focal_px(60.0_f64.to_radians(), 2160, 1080), f);
        // A 2° telescope.
        let tele = focal_px(2.0_f64.to_radians(), 1080, 1080);
        assert!((tele - 30_940.0).abs() < 5.0, "{tele}");
    }

    #[test]
    fn look_ahead_is_clamped() {
        let eye = DVec3::new(1.0, 2.0, 3.0);
        assert_eq!(
            look_ahead(eye, DVec3::new(100.0, 0.0, 0.0), 0.5, 2000.0),
            DVec3::new(51.0, 2.0, 3.0)
        );
        let far = look_ahead(eye, DVec3::new(0.0, 0.0, -10_000.0), 0.5, 2000.0);
        assert!((far - DVec3::new(1.0, 2.0, -1997.0)).length() < 1e-9);
    }

    #[test]
    fn widened_fov_scales_the_tangent() {
        let fov = 2.0_f64.to_radians();
        let wide = widened_fov(fov, 1.05);
        let ratio = det::tan(0.5 * wide) / det::tan(0.5 * fov);
        assert!((ratio - 1.05).abs() < 1e-12);
    }

    #[test]
    fn identity_view_looks_along_negative_z() {
        let f = frustum(DQuat::IDENTITY, 1.0, 1.0);
        let ahead = DAabb::new(DVec3::new(-1.0, -1.0, -20.0), DVec3::new(1.0, 1.0, -10.0));
        let behind = DAabb::new(DVec3::new(-1.0, -1.0, 10.0), DVec3::new(1.0, 1.0, 20.0));
        assert!(box_in_frustum(&f, DVec3::ZERO, &ahead));
        assert!(!box_in_frustum(&f, DVec3::ZERO, &behind));
    }
}
