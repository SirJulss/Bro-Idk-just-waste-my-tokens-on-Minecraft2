use super::{UniverseCamera, camera::look, smooth};
use cp_core::{
    frames::{BodyFrame, GalaxyPos},
    ids::BodyId,
    math::{DQuat, DVec3},
};
use cp_render::map::{MapFrame, MapLine, MapMarker};
use cp_universe::{PARSEC, RefFrame, SystemDef};
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapFocus {
    BodySurface(BodyId, DVec3),
    Body(BodyId),
    System,
    Galaxy,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MapState {
    pub focus: MapFocus,
    pub distance_m: f64,
    pub yaw: f64,
    pub pitch: f64,
}
impl MapState {
    pub fn open(eye: UniverseCamera) -> Self {
        let pivot = eye.position + eye.orientation * DVec3::NEG_Z * 2.0;
        Self {
            focus: match eye.frame {
                RefFrame::Body(b) => MapFocus::BodySurface(b, pivot),
                _ => MapFocus::System,
            },
            distance_m: 2.0,
            yaw: 0.0,
            pitch: 0.0,
        }
    }
    pub(super) fn camera(
        &self,
        eye: UniverseCamera,
        sys: &SystemDef,
        f: &[BodyFrame],
    ) -> UniverseCamera {
        let eye = eye.in_frame(RefFrame::System, sys, f);
        let d = self.distance_m;
        let galaxy = sys
            .placement()
            .map_or(DVec3::ZERO, |p| p.from_galaxy(&GalaxyPos::default()));
        let (mut focus, a) = match self.focus {
            MapFocus::BodySurface(id, p) => {
                let r = sys.body(id).reference_radius();
                (
                    f[id.index()].point_to_parent(p * (1.0 - smooth(2.0 * r, 20.0 * r, d))),
                    sys.orbit(id).map(|o| o.elements().semi_major_axis),
                )
            }
            MapFocus::Body(id) => (
                f[id.index()].position,
                sys.orbit(id).map(|o| o.elements().semi_major_axis),
            ),
            MapFocus::System => {
                let pivot = eye.position + eye.orientation * DVec3::NEG_Z * 2.0;
                (
                    pivot * (1.0 - smooth(2.0, eye.position.length().max(1e7), d)),
                    None,
                )
            }
            MapFocus::Galaxy => (galaxy, None),
        };
        if let Some(a) = a {
            focus *= 1.0 - smooth(0.05 * a, a, d)
        }
        focus = focus.lerp(galaxy, smooth(100.0 * PARSEC, 5000.0 * PARSEC, d));
        let high = look(DVec3::new(0.0, -0.8660254037844386, -0.5), DVec3::Y);
        let base = match self.focus {
            MapFocus::BodySurface(id, point) => {
                // Leave the eye looking along its original bearing, then lift the camera
                // above the local surface before backing away from the whole body.
                let up = f[id.index()].direction_to_parent(sys.gravity(id).up(point));
                let bearing = eye.orientation * DVec3::NEG_Z;
                let horizontal = (bearing - up * up.dot(bearing))
                    .try_normalize()
                    .unwrap_or_else(|| up.any_orthonormal_vector());
                let elevated = look(horizontal * 0.5 - up * (0.75f64).sqrt(), up);
                let local = eye.orientation.slerp(elevated, smooth(2.0, 5.0, d));
                let radius = sys.body(id).reference_radius();
                local.slerp(high, smooth(4.0 * radius, 1e7, d))
            }
            _ => eye.orientation.slerp(high, smooth(2.0, 1e7, d)),
        };
        let orientation =
            DQuat::from_rotation_y(self.yaw) * base * DQuat::from_rotation_x(self.pitch);
        UniverseCamera {
            position: focus + orientation * DVec3::Z * d,
            orientation,
            velocity: DVec3::ZERO,
            ..eye
        }
    }
    /// Orbits and body markers; `tints` gives each body's marker its measured colour (by body
    /// index), the neutral marker colour where it has none.
    pub(super) fn overlay(
        &self,
        sys: &SystemDef,
        paths: &[Vec<DVec3>],
        f: &[BodyFrame],
        cam: UniverseCamera,
        height: u32,
        tints: &[[f32; 3]],
    ) -> MapFrame {
        let mut out = MapFrame::default();
        let frame = sys.ref_frame(cam.frame, f);
        let relative = |p| frame.point_to_body(p) - cam.position;
        if self.distance_m > 1e12 {
            out.markers.push(MapMarker {
                centre: relative(DVec3::ZERO),
                radius_px: 4.0,
                rgba: [0.9, 0.8, 0.5, 1.0],
            });
            return out;
        }
        for id in sys.ids() {
            let Some(orbit) = sys.orbit(id) else { continue };
            let scale = 0.5 * f64::from(height)
                / (cam.fov_y * 0.5).tan()
                / relative(f[id.index()].position).length().max(1.0);
            let px = 2.0 * orbit.elements().semi_major_axis * scale;
            let parent = sys.body(id).parent.expect("orbit has parent");
            if (16.0..8.0 * f64::from(height)).contains(&px) {
                let points = paths[id.index()]
                    .iter()
                    .map(|point| relative(f[parent.index()].position + *point))
                    .collect();
                out.lines.push(MapLine {
                    points,
                    rgba: [0.45, 0.6, 0.78, 0.55],
                    dashed: false,
                });
            }
            if self.distance_m > 20.0 * sys.body(id).reference_radius() {
                let [r, g, b] = tints.get(id.index()).copied().unwrap_or([0.85, 0.8, 0.7]);
                out.markers.push(MapMarker {
                    centre: relative(f[id.index()].position),
                    radius_px: 3.0,
                    rgba: [r, g, b, 0.9],
                });
            }
        }
        out
    }
}

/// The orbital elements are constant for the lifetime of a loaded system.
pub(super) fn orbit_paths(sys: &SystemDef) -> Vec<Vec<DVec3>> {
    sys.ids()
        .map(|id| {
            sys.orbit(id).map_or_else(Vec::new, |orbit| {
                (0..=256)
                    .map(|i| orbit.state(orbit.period() * f64::from(i) / 256.0).position)
                    .collect()
            })
        })
        .collect()
}

/// The colour of each body's map marker (by body index): the mean of its six face albedos (the
/// measured D19 faces, `light::albedos`) raised to a marker's brightness, its brightest channel at
/// 0.9. The star keeps the neutral marker colour.
pub(super) fn marker_tints(albedos: &[[DVec3; 6]]) -> Vec<[f32; 3]> {
    albedos
        .iter()
        .map(|faces| {
            let mean = faces.iter().copied().sum::<DVec3>() / 6.0;
            if mean.max_element() <= 0.0 {
                [0.85, 0.8, 0.7]
            } else {
                (mean * (0.9 / mean.max_element())).as_vec3().to_array()
            }
        })
        .collect()
}
