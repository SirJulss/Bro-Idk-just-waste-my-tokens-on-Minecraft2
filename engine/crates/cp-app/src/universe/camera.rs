//! Camera states in metres, radians and camera-to-frame unit quaternions.
use super::{MapFocus, Target, ViewMode};
use cp_core::{
    frames::BodyFrame,
    ids::BodyId,
    math::{DMat3, DQuat, DVec3},
};
use cp_render::voxel::Camera;
use cp_universe::{RefFrame, SystemDef};
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UniverseCamera {
    pub frame: RefFrame,
    pub position: DVec3,
    pub orientation: DQuat,
    pub velocity: DVec3,
    pub fov_y: f64,
}
impl UniverseCamera {
    pub fn in_frame(self, to: RefFrame, sys: &SystemDef, frames: &[BodyFrame]) -> Self {
        if self.frame == to {
            return self;
        }
        let (position, velocity) =
            sys.convert_state(self.frame, to, frames, self.position, self.velocity);
        Self {
            frame: to,
            position,
            velocity,
            orientation: sys.convert_orientation(self.frame, to, frames, self.orientation),
            ..self
        }
    }
    pub fn render(self) -> Camera {
        Camera {
            position: self.position,
            orientation: self.orientation,
            fov_y: self.fov_y as f32,
        }
    }
}
pub(super) fn look(dir: DVec3, up: DVec3) -> DQuat {
    let forward = dir.try_normalize().unwrap_or(DVec3::NEG_Z);
    let right = forward
        .cross(up)
        .try_normalize()
        .unwrap_or_else(|| forward.any_orthonormal_vector());
    DQuat::from_mat3(&DMat3::from_cols(right, right.cross(forward), -forward)).normalize()
}
pub(super) fn environment(
    sys: &SystemDef,
    frames: &[BodyFrame],
    p: DVec3,
    old: Option<BodyId>,
) -> Option<BodyId> {
    let alt = |id: BodyId| {
        sys.gravity(id)
            .altitude(frames[id.0 as usize].point_to_body(p))
    };
    let nearest = sys
        .bodies()
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let r = b.cube()?.half_edge();
            let id = BodyId(i as _);
            let a = alt(id);
            (a < 25.0 * r).then_some((id, a))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some(id) = old {
        let a = alt(id);
        if a <= 27.5 * sys.gravity(id).reference_radius()
            && nearest.is_none_or(|(m, b)| m == id || b >= 0.8 * a)
        {
            return Some(id);
        }
    }
    nearest.map(|v| v.0)
}
pub(super) fn render_frame(
    sys: &SystemDef,
    env: Option<BodyId>,
    mode: &ViewMode,
    geom: impl Fn(BodyId) -> bool,
) -> RefFrame {
    let body = match mode {
        ViewMode::Eye => env,
        ViewMode::Telescope(d) => match d.target {
            Some(Target::Body(b)) if geom(b) => Some(b),
            _ => env,
        },
        ViewMode::Map(m) => match m.focus {
            MapFocus::Body(b) | MapFocus::BodySurface(b, _)
                if m.distance_m < 20.0 * sys.gravity(b).reference_radius() =>
            {
                Some(b)
            }
            _ => None,
        },
    };
    body.map_or(RefFrame::System, RefFrame::Body)
}
pub(super) fn speed(alt: f64, fast: bool, wheel: i32) -> f64 {
    ((10.0 + alt.max(0.0)) * if fast { 5.0 } else { 1.0 }
        / f64::from(1u32 << (-wheel.clamp(-6, 0))))
    .min(2e7)
}
/// Nearest point on the stellar safety shell. For an interior point use its closest face.
pub(super) fn outside_star(q: DVec3, r: f64) -> DVec3 {
    let mut closest = q.clamp(DVec3::splat(-r), DVec3::splat(r));
    let diff = q - closest;
    if diff.length() >= 0.5 * r {
        return q;
    }
    if let Some(n) = diff.try_normalize() {
        closest + n * (0.5 * r)
    } else {
        let n = cp_core::face::Face::from_dominant_axis(q)
            .normal()
            .as_dvec3();
        closest += n * (1.5 * r - q.dot(n));
        closest
    }
}
