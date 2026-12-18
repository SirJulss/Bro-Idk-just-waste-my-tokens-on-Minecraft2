//! C17. Reproject tracked pixels in Kiesel coordinates and sky in the inertial frame.
use super::*;
use crate::universe::{RouteSample, Target, ViewMode};
use cp_render::voxel::inspection::Inspection;
use cp_universe::{RefFrame, SimTime};

pub(in crate::universe) fn eyepiece(
    scene: &UniverseScene,
    pose: &RouteSample,
    image: &RgbaImage,
) -> Json {
    let ViewMode::Telescope(t) = &pose.view else {
        return Json::Null;
    };
    if !valid(image) {
        return Json::Null;
    }
    let Some(Target::Body(id)) = t.target else {
        return points::evaluate(scene, image, t.aperture_gain()).unwrap_or(Json::Null);
    };
    let sys = scene.system();
    let frames = sys.frames_at(pose.time);
    let star = frames[id.index()].point_to_body(frames[sys.root().index()].position);
    let face = cp_core::face::Face::from_dominant_axis(t.body_point);
    let sun = (star - t.body_point).normalize();
    let angle = det::asin(det::clamp(sun.dot(face.normal().as_dvec3()), -1., 1.)).to_degrees();
    Json::object()
        .with("condition", "C17")
        .with("face", format!("{face:?}"))
        .with(
            "body_point_m",
            t.body_point.to_array().map(Json::from).to_vec(),
        )
        .with("solar_elevation_deg", angle)
        .with("between_3_and_10_deg", (3.0..=10.).contains(&angle))
}

fn valid(image: &RgbaImage) -> bool {
    image.srgb
        && image.width > 0
        && image.height > 0
        && (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(image.pixels.len())
}

struct First {
    time: SimTime,
    size: (u32, u32),
    eye: UniverseCamera,
    target: UniverseCamera,
    pixels: Vec<u8>,
    lit: f64,
}

#[derive(Default)]
pub(in crate::universe) struct Eyepiece {
    first: Option<First>,
}

impl Eyepiece {
    pub(in crate::universe) fn track(
        &mut self,
        scene: &UniverseScene,
        pose: &RouteSample,
        image: &RgbaImage,
        raw: &Inspection,
    ) -> Json {
        let ViewMode::Telescope(t) = &pose.view else {
            return Json::Null;
        };
        let Some(Target::Body(id)) = t.target else {
            return Json::Null;
        };
        let Some(index) = scene.world.worlds.iter().position(|w| w.id == id) else {
            return Json::Null;
        };
        let Some(slot) = u8::try_from(index + 1).ok() else {
            return Json::Null;
        };
        let n = image.pixels.len() / 4;
        if !valid(image)
            || [
                raw.depth_m.len(),
                raw.slot.len(),
                raw.shadow.len(),
                raw.normal.len(),
            ]
            .into_iter()
            .any(|length| length != n)
        {
            return Json::Null;
        }
        let sys = scene.system();
        let frames = sys.frames_at(pose.time);
        let sun = (frames[id.index()].point_to_body(frames[sys.root().index()].position)
            - t.body_point)
            .normalize();
        let eye = scene.displayed_camera();
        let target = eye.in_frame(RefFrame::Body(id), sys, &frames);
        let size = (image.width, image.height);
        let mut coverage = 0;
        let mut illuminated = 0.;
        for i in 0..n {
            if raw.slot[i] != slot || raw.depth_m[i] <= 0. {
                continue;
            }
            coverage += 1;
            // render_frame binds the resolved telescope target as render axes.
            let normal = DVec3::from_array(raw.normal[i].map(f64::from));
            if normal.dot(sun) > 0. {
                illuminated += f64::from(raw.shadow[i]);
            }
        }
        let lit = illuminated / n as f64;
        let info = Json::object()
            .with("condition", "C17")
            .with("target_slot", slot)
            .with(
                "body_point_m",
                t.body_point.to_array().map(Json::from).to_vec(),
            )
            .with(
                "method",
                "Direct visibility on sun-facing target samples, divided by the entire field.",
            )
            .with("target_pixels", coverage)
            .with("field_pixels", n)
            .with("lit_fraction", lit)
            .with("at_least_half_lit", lit >= 0.5);
        let Some(first) = self.first.take() else {
            self.first = Some(First {
                time: pose.time,
                size,
                eye,
                target,
                pixels: image.pixels.clone(),
                lit,
            });
            return info;
        };
        if first.size != size
            || first.target.frame != target.frame
            || first.time.tick + 2 != pose.time.tick
            || first.time.frac != pose.time.frac
        {
            return info.with("pair", Json::Null);
        }
        let pair = compare(&first, image, raw, slot, eye, target)
            .with("first_tick", first.time.tick.0)
            .with("second_tick", pose.time.tick.0)
            .with("elapsed_s", pose.time.seconds() - first.time.seconds())
            .with("first_lit_fraction", first.lit);
        info.with("pair", pair)
    }
}

struct Projection {
    half: DVec2,
    inv_focal: f64,
    focal: f64,
    rotation: cp_core::math::DQuat,
    offset: DVec3,
}

impl Projection {
    fn new(now: UniverseCamera, old: UniverseCamera, size: DVec2) -> Self {
        let half = size * 0.5;
        let inverse = old.orientation.conjugate();
        Self {
            half,
            inv_focal: det::tan(0.5 * now.fov_y) / half.y,
            focal: half.y / det::tan(0.5 * old.fov_y),
            rotation: inverse * now.orientation,
            offset: inverse * (now.position - old.position),
        }
    }

    fn project(&self, at: DVec2, depth: Option<f64>) -> Option<DVec2> {
        let d = (at - self.half) * self.inv_focal;
        let ray = self.rotation * DVec3::new(d.x, -d.y, -1.);
        let local = depth.map_or(ray, |z| ray * z + self.offset);
        if local.z >= 0. {
            return None;
        }
        let old = self.half + DVec2::new(local.x, -local.y) * (-self.focal / local.z);
        (old.min_element() >= 0.5 && (self.half * 2. - old).min_element() >= 0.5).then_some(old)
    }
}

fn rgb(pixels: &[u8], index: usize) -> DVec3 {
    DVec3::from_array([0, 1, 2].map(|i| f64::from(pixels[4 * index + i])))
}

fn sample(pixels: &[u8], width: usize, at: DVec2) -> DVec3 {
    let v = at - DVec2::splat(0.5);
    let (x, y) = (v.x as usize, v.y as usize);
    let right = (x + 1).min(width - 1);
    let lower = (y + 1).min(pixels.len() / 4 / width - 1);
    let row = |j| rgb(pixels, j * width + x).lerp(rgb(pixels, j * width + right), v.x - x as f64);
    row(y).lerp(row(lower), v.y - y as f64)
}

#[derive(Default)]
struct Delta {
    compared: usize,
    changed: usize,
    offscreen: usize,
}

impl Delta {
    fn record(&mut self, now: DVec3, old: DVec3) {
        self.compared += 1;
        self.changed += usize::from((now - old).abs().max_element() > 32.);
    }
    fn json(&self) -> Json {
        Json::object()
            .with("compared", self.compared)
            .with("any_channel_over_32", self.changed)
            .with("outside_previous_frame", self.offscreen)
    }
}

fn compare(
    first: &First,
    image: &RgbaImage,
    raw: &Inspection,
    slot: u8,
    eye: UniverseCamera,
    target: UniverseCamera,
) -> Json {
    let size = DVec2::new(image.width.into(), image.height.into());
    let width = image.width as usize;
    let terrestrial = Projection::new(target, first.target, size);
    let sky = Projection::new(eye, first.eye, size);
    let mut surface = Delta::default();
    let mut background = Delta::default();
    let mut other = Delta::default();
    let mut direct = Delta::default();
    for (i, &z) in raw.depth_m.iter().enumerate() {
        let at = DVec2::new((i % width) as f64 + 0.5, (i / width) as f64 + 0.5);
        let colour = rgb(&image.pixels, i);
        direct.record(colour, rgb(&first.pixels, i));
        let (delta, previous) = if z <= 0. {
            (&mut background, sky.project(at, None))
        } else if raw.slot[i] == slot {
            (&mut surface, terrestrial.project(at, Some(z.into())))
        } else {
            // No single rigid transform for unidentified foreground objects.
            // Keep them in the count at their original pixel coordinates.
            (&mut other, Some(at))
        };
        if let Some(old) = previous {
            delta.record(colour, sample(&first.pixels, width, old));
        } else {
            delta.offscreen += 1;
        }
    }
    let changes = surface.changed + background.changed + other.changed;
    Json::object()
        .with(
            "method",
            concat!(
                "Reproject target by measured axial depth in body axes and sky by inertial rays. ",
                "Bilinear RGB codes on the first frame. Compare other surfaces at fixed pixels. ",
                "Record new edge pixels separately."
            ),
        )
        .with("raw_same_pixel", direct.json())
        .with("tracked_target", surface.json())
        .with("inertial_sky", background.json())
        .with("other_geometry", other.json())
        .with("changed_over_32", changes)
        .with(
            "at_most_5_changes",
            (surface.compared > 0).then_some(changes <= 5),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_eyepiece_tracks_the_surface_and_sky_in_their_own_frames() {
        let c = UniverseCamera {
            frame: cp_universe::RefFrame::System,
            position: DVec3::ZERO,
            orientation: cp_core::math::DQuat::IDENTITY,
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_2,
        };
        let old = UniverseCamera {
            position: DVec3::X,
            ..c
        };
        let shape = DVec2::new(12., 8.);
        let at = DVec2::new(6.5, 4.5);
        let mapping = Projection::new(c, old, shape);
        let object = mapping.project(at, Some(4.)).unwrap();
        let sky = mapping.project(at, None).unwrap();
        assert!(object.distance(at - DVec2::X) < 1e-8);
        assert!(sky.distance(at) < 1e-8);
        assert!(mapping.project(DVec2::splat(0.5), Some(4.)).is_none());
    }
    #[test]
    fn e5_eyepiece_counts_delta_strictly_over_32_once_per_pixel() {
        let mut d = Delta::default();
        for v in [32., 33., 100.] {
            d.record(DVec3::splat(v), DVec3::ZERO);
        }
        assert_eq!(d.compared, 3);
        assert_eq!(d.changed, 2);
        let image = [
            0, 0, 0, 255, 100, 100, 100, 255, 50, 50, 50, 255, 150, 150, 150, 255,
        ];
        assert_eq!(sample(&image, 2, DVec2::ONE), DVec3::splat(75.));
        assert_eq!(sample(&image, 2, DVec2::splat(1.5)), DVec3::splat(150.));
    }
}
