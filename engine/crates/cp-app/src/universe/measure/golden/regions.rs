//! Reference-frame reconstruction and mask selection, before photometry.
use super::{DVec3, E5Shot, Failure, Frame, Json, Masks, RouteSample};
use crate::universe::{UniverseScene, fixtures::Cave};
use cp_core::{det, ids::BodyId};
use cp_universe::RefFrame;

mod bodies;
mod ground;
#[cfg(test)]
mod physical;

/// Unjittered centre index used as the origin of the inspector's signed
/// offsets. Remove projection jitter here and add the measured delta in ray().
fn axis(render: u32, output: usize, jitter: f32) -> Vec<f64> {
    (0..output)
        .map(|p| {
            let texel = (2 * p + 1) * render as usize / (2 * output);
            (texel as f64 + 0.5) * 2. / f64::from(render) - 1. - f64::from(jitter)
        })
        .collect()
}

#[cfg(test)]
pub(super) use bodies::limb_region;

struct View<'a> {
    frame: Frame<'a>,
    slots: &'a [BodyId],
    eye: DVec3,
    width: usize,
    origin: DVec3,
    horizontal: Vec<DVec3>,
    vertical: Vec<DVec3>,
    texel_step: [DVec3; 2],
    pixel_step: f64,
}

impl View<'_> {
    fn ray(&self, i: usize) -> DVec3 {
        let centre = self.origin + self.horizontal[i % self.width] + self.vertical[i / self.width];
        let Some(delta) = self.frame.render_delta else {
            return centre;
        };
        let [dx, dy] = delta[i];
        centre + self.texel_step[0] * f64::from(dx) + self.texel_step[1] * f64::from(dy)
    }

    fn accepts(&self, i: usize, target: BodyId) -> bool {
        self.frame
            .slot
            .is_none_or(|slots| self.slots.get(usize::from(slots[i])) == Some(&target))
    }

    fn normal(&self, i: usize) -> Option<DVec3> {
        DVec3::from_array(self.frame.normal?[i].map(f64::from)).try_normalize()
    }
}

fn vector(v: DVec3) -> Vec<Json> {
    v.to_array().into_iter().map(Json::from).collect()
}

pub(super) fn build(
    name: E5Shot,
    scene: &UniverseScene,
    pose: &RouteSample,
    frame: Frame<'_>,
    masks: &mut Masks,
) -> Result<Json, Failure> {
    let sys = scene.system();
    let home = scene.world.home;
    let c = pose.camera;
    if c.frame != RefFrame::Body(home) {
        return Err(Failure::new("G1 camera is outside the Home frame"));
    }
    let body = scene
        .world
        .world(home)
        .ok_or_else(|| Failure::new("missing G1 terrain"))?;
    let frames = sys.frames_at(pose.time);
    let local = frames[home.index()];
    let sun = local.point_to_body(frames[sys.root().index()].position);
    let (width, height) = frame
        .render_size
        .unwrap_or((masks.width as u32, masks.height as u32));
    let tangent = det::tan(0.5 * c.fov_y);
    // The camera uses the output aspect even when scaled dimensions round
    // to a slightly different ratio. The jitter and offsets use render pixels.
    let step_x = c.orientation * DVec3::X * (tangent * masks.width as f64 / masks.height as f64);
    let step_y = c.orientation * DVec3::NEG_Y * tangent;
    let default_slots: Vec<_> = std::iter::once(home)
        .chain(scene.world.worlds.iter().map(|w| w.id))
        .collect();
    let view = View {
        frame,
        slots: frame.body_slots.unwrap_or(&default_slots),
        eye: c.position,
        width: masks.width,
        origin: c.orientation * DVec3::NEG_Z,
        horizontal: axis(width, masks.width, frame.jitter[0])
            .into_iter()
            .map(|x| step_x * x)
            .collect(),
        vertical: axis(height, masks.height, -frame.jitter[1])
            .into_iter()
            .map(|y| step_y * y)
            .collect(),
        texel_step: [
            step_x * (2. / f64::from(width)),
            step_y * (2. / f64::from(height)),
        ],
        pixel_step: 2. * tangent / masks.height as f64,
    };
    let info = Json::object()
        .with("render_width", width)
        .with("render_height", height)
        .with("scaled_resolve", frame.scaled_resolve)
        .with("jitter_ndc", frame.jitter.map(Json::from).to_vec())
        .with(
            "foreground_pixels",
            frame.render_delta.map_or(Json::Null, |d| {
                Json::from(d.iter().filter(|&&v| v != [0, 0]).count())
            }),
        )
        .with(
            "sampling",
            if frame.scaled_resolve {
                "The scaled resolve's nearest reverse-Z foreground texel"
            } else {
                "Native render centre"
            },
        )
        .with("depth", "axial metres, sky = 0")
        .with(
            "light_slots",
            view.slots
                .iter()
                .map(|id| Json::from(id.index()))
                .collect::<Vec<_>>(),
        )
        .with("sun_direction", vector((sun - c.position).normalize()));
    match name {
        E5Shot::Noon | E5Shot::Night => ground::ground(
            &view,
            body,
            name == E5Shot::Noon,
            (sun - c.position).normalize(),
            masks,
            info,
        ),
        E5Shot::Dusk => {
            let moon = sys
                .find("cubeplanet:kiesel")
                .ok_or_else(|| Failure::new("missing Pebble"))?;
            let receiver = frames[moon.index()];
            let centre = local.point_to_body(receiver.position);
            let dir = local.direction_to_body(receiver.direction_to_parent(DVec3::Y));
            let source = receiver.point_to_body(frames[sys.root().index()].position);
            let transform = |point| receiver.point_to_body(local.point_to_parent(point));
            let radius = sys.body(moon).reference_radius();
            bodies::dusk(&view, moon, centre, source, radius, transform, masks);
            Ok(info
                .with("moon_centre_m", vector(centre))
                .with("moon_up", vector(dir))
                .with("moon_sun_direction", vector(source.normalize()))
                .with("moon_sun_position_m", vector(source))
                .with("radius_m", radius)
                .with("sky_annulus", "2 to 3 half edges around disc centre")
                .with(
                    "width_method",
                    "widest inscribed 4-axis cross, including diagonals",
                ))
        }
        E5Shot::Orbit => {
            let radius = body.cube.half_edge();
            let height = body.cube.atmosphere_height;
            bodies::orbit(&view, home, sys.gravity(home), height, sun, masks);
            Ok(info.with("radius_m",radius).with("atmosphere_m",height)
                .with("sun_position_m", vector(sun))
                .with("limb","sky rays through the rounded atmospheric shell; outer/central 15 percent of the corresponding edge"))
        }
        E5Shot::Cave => {
            let cave = Cave::find(&body.cube, &body.source)?;
            ground::cave(&view, home, &cave, masks);
            Ok(info
                .with("mouth_m", vector(cave.mouth))
                .with("mouth_plane_m", vector(cave.mouth - cave.inward * 0.5))
                .with("inward", vector(cave.inward))
                .with("right", vector(cave.right))
                .with("up", vector(cave.up))
                .with("floor_m", Cave::floor(0))
                .with("lava_surface_m", Cave::floor(6))
                .with(
                    "side_wall_planes_m",
                    vec![Json::from(-2.5), Json::from(1.5)],
                )
                .with("wall_distance_m", 4.))
        }
        _ => Err(Failure::new("unexpected G1 camera")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g1_scaled_foreground_changes_both_axes_before_depth_reconstruction() {
        for (render, output) in [(7, 10), (17, 20), (133, 100), (20, 10)] {
            let p = output / 2;
            let at = (2 * p + 1) * render as usize / (2 * output);
            let two = 2. / f64::from(render);
            for j in [-0.4, 0.4] {
                let jitter = (j * two) as f32;
                let centre = axis(render, output, jitter)[p];
                for d in [-2_i8, -1, 0, 1, 2] {
                    let delta = [[d, -d]];
                    let view = View {
                        frame: Frame {
                            render_delta: Some(&delta),
                            ..Default::default()
                        },
                        slots: &[],
                        eye: DVec3::ZERO,
                        width: 1,
                        origin: DVec3::NEG_Z,
                        horizontal: vec![DVec3::X * centre],
                        vertical: vec![DVec3::NEG_Y * centre],
                        texel_step: [DVec3::X * two, DVec3::NEG_Y * two],
                        pixel_step: two,
                    };
                    let coord = |offset: i8| {
                        (at as f64 + f64::from(offset) + 0.5) * two - 1. - f64::from(jitter)
                    };
                    let ray = DVec3::new(coord(d), -coord(-d), -1.);
                    assert!(view.ray(0).abs_diff_eq(ray, 1e-14));
                }
            }
        }
    }

    #[test]
    fn g1_nearest_render_centres_account_for_scale_and_projection_jitter() {
        assert_eq!(axis(4, 4, 0.), vec![-0.75, -0.25, 0.25, 0.75]);
        assert_eq!(axis(2, 4, 0.125), vec![-0.625, -0.625, 0.375, 0.375]);
        assert_eq!(axis(4, 2, -0.125), vec![-0.125, 0.875]);
    }
}
