use super::{Target, UniverseCamera, ViewMode, represent::pixels};
use cp_core::{frames::BodyFrame, ids::BodyId, math::DVec3};
use cp_stream::{GridView, ViewDesc, ViewId, ViewKind};
use cp_universe::{CubeDef, RefFrame, SystemDef};
use std::collections::BTreeMap;
pub(super) struct View {
    pub cam: UniverseCamera,
    pub desc: ViewDesc,
    target: Option<Option<BodyId>>,
    /// The frame that carries this camera: the eye's frame for the eye, the telescope
    /// at the eye and the map camera, which rests in it. A camera at rest there has no
    /// motion of its own.
    carrier: RefFrame,
}
/// Wall-clock rates of the two parts of a camera velocity for the streamer's
/// look-ahead, which predicts in wall time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct VelocityScale {
    /// Applied to the camera's own motion in its carrying frame.
    pub own: f64,
    /// Applied to the motion of the carrying frame relative to each grid, which the
    /// ephemeris gives in metres per simulation second.
    pub frame: f64,
}
impl VelocityScale {
    /// Both parts as given: settling at a fixed pose.
    pub const REAL_TIME: Self = Self {
        own: 1.0,
        frame: 1.0,
    };
    /// A scripted route sample, whose every velocity is per simulation second, played
    /// at `rate` simulation seconds per wall-clock second.
    pub fn scripted(rate: f64) -> Self {
        Self {
            own: rate,
            frame: rate,
        }
    }
    /// Interactive flight: the eye flies in metres per wall-clock second while the
    /// bodies move `warp` simulation seconds per wall-clock second, none while paused.
    pub fn interactive(warp: u32) -> Self {
        Self {
            own: 1.0,
            frame: f64::from(warp),
        }
    }
}
pub(super) fn views(
    eye: UniverseCamera,
    display: UniverseCamera,
    mode: &ViewMode,
    observer: Option<UniverseCamera>,
    size: (u32, u32),
    bias: f64,
) -> Vec<View> {
    let mut views = Vec::new();
    let mut push = |id, kind, cam: UniverseCamera, fov, lod_bias, target| {
        views.push(View {
            cam,
            desc: ViewDesc {
                id: ViewId(id),
                kind,
                fov_y: fov,
                aspect: size.0 as f64 / size.1 as f64,
                viewport_px: [size.0, size.1],
                lod_bias,
                priority_weight: 1.0,
            },
            target,
            carrier: if kind == ViewKind::Omni {
                cam.frame
            } else {
                eye.frame
            },
        })
    };
    push(
        0,
        ViewKind::Primary,
        eye,
        eye.fov_y,
        if matches!(mode, ViewMode::Eye) && observer.is_none() {
            bias
        } else {
            1.5
        },
        None,
    );
    match mode {
        ViewMode::Eye => (),
        ViewMode::Telescope(t) => push(
            1,
            ViewKind::Frustum,
            display,
            display.fov_y.max(2.0 * (540.0 / t.lod_focal_cap_px).atan()),
            bias,
            Some(match t.target {
                Some(Target::Body(b)) => Some(b),
                _ => None,
            }),
        ),
        ViewMode::Map(_) => push(1, ViewKind::Frustum, display, display.fov_y, bias, None),
    }
    if let Some(c) = observer {
        push(2, ViewKind::Omni, c, c.fov_y, 1.0, None)
    }
    views
}
/// The view camera's velocity relative to grid `b` in metres per wall-clock second.
/// A camera at rest in its carrying frame moves with the frame rate; the remainder of
/// `total` (the converted camera velocity) is the camera's own motion.
fn wall_velocity(
    sys: &SystemDef,
    f: &[BodyFrame],
    view: &View,
    b: BodyId,
    total: DVec3,
    scale: VelocityScale,
) -> DVec3 {
    if scale.own == scale.frame {
        return total * scale.own;
    }
    let rest = UniverseCamera {
        velocity: DVec3::ZERO,
        ..view.cam.in_frame(view.carrier, sys, f)
    };
    let carried = rest.in_frame(RefFrame::Body(b), sys, f).velocity;
    (total - carried) * scale.own + carried * scale.frame
}
#[derive(Default)]
pub(super) struct Eyes(BTreeMap<(ViewId, BodyId), DVec3>);
impl Eyes {
    #[allow(clippy::too_many_arguments)] // one view of one grid, as `stream` has them
    pub fn grid(
        &mut self,
        sys: &SystemDef,
        f: &[BodyFrame],
        view: &View,
        b: BodyId,
        cube: &CubeDef,
        n: Option<BodyId>,
        scale: VelocityScale,
    ) -> (GridView, bool) {
        let cam = view.cam.in_frame(RefFrame::Body(b), sys, f);
        let eye = cube.body_to_lattice(cam.position);
        let size = pixels(
            cube.edge.into(),
            cam.position.length(),
            cam.fov_y,
            view.desc.viewport_px[1],
        );
        let draw = view
            .target
            .map_or(size >= 2.0 || n == Some(b), |target| target == Some(b));
        let draw = draw
            && !super::represent::behind_sun(sys, f, f[b.index()].point_to_parent(cam.position), b);
        let l = cube.root_level();
        let cell = f64::from(1u32 << l);
        let distance = (eye.abs() - DVec3::splat(32.0 * cell))
            .max(DVec3::ZERO)
            .length();
        let focal =
            0.5 * f64::from(view.desc.viewport_px[1].min(1080)) / (view.desc.fov_y * 0.5).tan();
        let far = distance > 4.0 * cell * focal / cp_stream::StreamConfig::default().tau_px;
        let last = self.0.entry((view.desc.id, b)).or_insert(eye);
        if !far || eye.distance(*last) > 0.01 * distance {
            *last = eye
        }
        (
            GridView {
                view: view.desc.id,
                eye: *last,
                velocity: if far {
                    DVec3::ZERO
                } else {
                    wall_velocity(sys, f, view, b, cam.velocity, scale)
                },
                view_to_grid: cam.orientation,
                up: sys.gravity(b).up(cam.position),
                draw,
            },
            far,
        )
    }
}
