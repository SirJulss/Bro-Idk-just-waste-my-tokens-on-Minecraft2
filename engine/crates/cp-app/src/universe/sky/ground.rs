//! C7. Record the original source elevation independently of the new view.
use super::*;
use crate::universe::RouteSample;
use cp_render::voxel::inspection::Inspection;
use cp_universe::RefFrame;

pub(in crate::universe) fn original_ground(
    scene: &UniverseScene,
    image: &RgbaImage,
    path: &Path,
    (settings, pack): (Settings, Pack),
) -> Result<(), Failure> {
    let pose = scene
        .showcase(16)
        .ok_or_else(|| failure("missing original Pebble pose"))?;
    let info = geometry(scene, &pose)
        .ok_or_else(|| failure("missing original Pebble geometry"))?
        .with("schema", crate::universe::measure::REPORT_SCHEMA)
        .with("condition", "C7")
        .with("source", "camera-16")
        .with("width", image.width)
        .with("height", image.height);
    let mut name = path.as_os_str().to_owned();
    name.push(".ground.json");
    let report = crate::universe::measure::e5_report(info, settings, pack);
    write_file(Path::new(&name), report.render().as_bytes())
}

fn geometry(scene: &UniverseScene, pose: &RouteSample) -> Option<Json> {
    let sys = scene.system();
    let moon = sys.find("cubeplanet:kiesel")?;
    let frames = sys.frames_at(pose.time);
    let camera = pose.camera.in_frame(RefFrame::Body(moon), sys, &frames);
    let local = frames[moon.index()];
    let observer = camera.position;
    let home = local.point_to_body(frames[scene.world.home.index()].position);
    let sun = local.point_to_body(frames[sys.root().index()].position);
    let dir = (home - observer).normalize();
    let up = sys.gravity(moon).up(observer);
    let face = cp_core::face::Face::from_dominant_axis(observer);
    let elevation = |v: f64| det::asin(det::clamp(v, -1., 1.)).to_degrees();
    Some(
        Json::object()
            .with("tick", pose.time.tick.0)
            .with("fraction", pose.time.frac)
            .with("reference_frame", "cubeplanet:kiesel")
            .with("position", observer.to_array().map(Json::from).to_vec())
            .with(
                "orientation",
                camera.orientation.to_array().map(Json::from).to_vec(),
            )
            .with("fov_y", camera.fov_y)
            .with("source_key", "cubeplanet:heimat")
            .with("source_elevation_deg", elevation(up.dot(dir)))
            .with("face", format!("{face:?}"))
            .with(
                "source_elevation_over_face_deg",
                elevation(face.normal().as_dvec3().dot(dir)),
            )
            .with(
                "sun_elevation_deg",
                elevation(up.dot((sun - observer).normalize())),
            ),
    )
}

pub(in crate::universe) fn moon_ground(
    scene: &UniverseScene,
    pose: &RouteSample,
    image: &RgbaImage,
    raw: &Inspection,
) -> Json {
    let Some(info) = geometry(scene, pose) else {
        return Json::Null;
    };
    let slot = scene
        .world
        .worlds
        .iter()
        .position(|w| w.id == scene.world.home)
        .and_then(|i| u8::try_from(i + 1).ok());
    let data = slot.and_then(|home| photometry(image, &raw.depth_m, &raw.slot, &raw.ground, home));
    let high = pose.camera.fov_y == std::f64::consts::FRAC_PI_2;
    info.with("source", if high { "kiesel-high" } else { "kiesel-ground" })
        .with("condition", if high { "C13" } else { "C7" })
        .with("home_slot", slot)
        .with("photometry", data.map(|d| d.json(high)))
}

struct Photometry {
    total: usize,
    ground_count: usize,
    median: Option<f64>,
    colour: Option<[f64; 3]>,
    home_count: usize,
    clipped: usize,
}

impl Photometry {
    fn clip_fraction(&self) -> Option<f64> {
        (self.home_count > 0).then(|| self.clipped as f64 / self.home_count as f64)
    }
    fn json(&self, high: bool) -> Json {
        let cover = self.ground_count as f64 / self.total as f64;
        let report = Json::object()
            .with(
                "method",
                concat!(
                    "Slot 0 natural ground, depth > 0. Rec.709 code median. ",
                    "Clipping is any channel at 255 in the Heimat slot."
                ),
            )
            .with("ground_pixels", self.ground_count)
            .with("ground_fraction", cover)
            .with("ground_at_least_30_percent", cover >= 0.3)
            .with("ground_median_code", self.median)
            .with(
                "mean_ground_rgb_codes",
                self.colour.map(|v| v.map(Json::from).to_vec()),
            )
            .with("heimat_pixels", self.home_count)
            .with("heimat_clipped_pixels", self.clipped)
            .with("heimat_clipped_fraction", self.clip_fraction());
        if high {
            return report;
        }
        report
            .with("ground_at_least_20_codes", self.median.map(|m| m >= 20.))
            .with(
                "heimat_at_most_2_percent_clipped",
                self.clip_fraction().map(|f| f <= 0.02),
            )
    }
}

fn photometry(
    image: &RgbaImage,
    depth: &[f32],
    slot: &[u8],
    ground: &[bool],
    home: u8,
) -> Option<Photometry> {
    let total = (image.width as usize).checked_mul(image.height as usize)?;
    if !image.srgb
        || total == 0
        || home == 0
        || image.pixels.len() != total.checked_mul(4)?
        || depth.len() != total
        || slot.len() != total
        || ground.len() != total
    {
        return None;
    }
    let mut values = Vec::new();
    let mut sum = DVec3::ZERO;
    let mut home_count = 0;
    let mut clipped = 0;
    for (i, &[r, g, b, _]) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        if !depth[i].is_finite() || depth[i] < 0. {
            return None;
        }
        if depth[i] == 0. {
            continue;
        }
        if slot[i] == 0 && ground[i] {
            let rgb = [r, g, b];
            let [r, g, b] = rgb.map(u32::from);
            values.push(2126 * r + 7152 * g + 722 * b);
            sum += DVec3::from_array(rgb.map(f64::from));
        } else if slot[i] == home {
            home_count += 1;
            clipped += usize::from([r, g, b].contains(&255));
        }
    }
    let ground_count = values.len();
    let median = (ground_count > 0).then(|| {
        let (left, &mut upper, _) = values.select_nth_unstable(ground_count / 2);
        let lower = if ground_count.is_multiple_of(2) {
            left.iter().copied().max().unwrap_or(upper)
        } else {
            upper
        };
        f64::from(upper + lower) / 20_000.
    });
    let colour = (ground_count > 0).then(|| (sum / ground_count as f64).to_array());
    Some(Photometry {
        total,
        ground_count,
        median,
        colour,
        home_count,
        clipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_solar_c7_masks_exclude_sky_lod_seams_and_other_bodies() {
        let levels = [10, 20, 30, 40, 255, 255, 255, 255, 200, 255];
        let image = RgbaImage {
            width: 10,
            height: 1,
            srgb: true,
            pixels: levels.into_iter().flat_map(|v| [v, v, v, 255]).collect(),
        };
        let depth = [10., 10., 10., 10., 0., 10., 200., 200., 200., 0.];
        let slot = [0, 0, 0, 0, 0, 0, 1, 2, 2, 2];
        let mut ground = [true; 10];
        ground[5] = false;
        let m = photometry(&image, &depth, &slot, &ground, 2).unwrap();
        assert_eq!(m.ground_count, 4);
        assert_eq!(m.median, Some(25.));
        assert_eq!(m.home_count, 2);
        assert_eq!(m.clip_fraction(), Some(0.5));
        let m = photometry(&image, &[0.; 10], &slot, &ground, 2).unwrap();
        assert_eq!(m.median, None);
        assert_eq!(m.clip_fraction(), None);
        assert!(photometry(&image, &depth[..9], &slot, &ground, 2).is_none());
    }
}
