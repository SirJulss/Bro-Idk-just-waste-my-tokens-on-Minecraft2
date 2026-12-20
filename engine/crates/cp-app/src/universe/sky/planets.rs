//! C12. Compare the observed RGB of each projected planet with its local sky.
use super::*;
use crate::universe::RouteSample;
use cp_universe::RefFrame;

pub(in crate::universe) fn planets(
    scene: &UniverseScene,
    pose: &RouteSample,
    image: &RgbaImage,
) -> Json {
    let sys = scene.system();
    let frames = sys.frames_at(pose.time);
    let eye = pose.camera.in_frame(RefFrame::System, sys, &frames);
    let home = scene.world.home;
    let base = frames[home.index()];
    let up = base.direction_to_parent(sys.gravity(home).up(base.point_to_body(eye.position)));
    let elevation = |v: DVec3| det::asin(det::clamp(up.dot(v.normalize()), -1., 1.)).to_degrees();
    let source = |key: &str| {
        let body = sys.find(key)?;
        let offset = frames[body.index()].position - eye.position;
        let view = eye.orientation.conjugate() * offset;
        if view.z >= 0. {
            return None;
        }
        let size = DVec2::new(image.width.into(), image.height.into());
        let focal = size.y * 0.5 / det::tan(eye.fov_y * 0.5);
        let centre = size * 0.5 + DVec2::new(view.x, -view.y) * (-focal / view.z);
        let obs = aperture(image, centre);
        Some(
            Json::object()
                .with("body", key)
                .with("elevation_deg", elevation(offset))
                .with("centre_px", centre.to_array().map(Json::from).to_vec())
                .with("observation", obs.map(|o| o.json())),
        )
    };
    Json::object()
        .with("condition", "C12")
        .with(
            "method",
            concat!(
                "Radius 2.5 px at the ephemeris position. Subtract the median of each ",
                "linear RGB channel at radii 5 to 8 px. Report any channel clipped in the aperture."
            ),
        )
        .with(
            "sun_elevation_deg",
            elevation(frames[sys.root().index()].position - eye.position),
        )
        .with("thalassa", source("cubeplanet:thalassa"))
        .with("ignis", source("cubeplanet:ignis"))
}

struct Observation {
    count: usize,
    peak: [u8; 3],
    clipped: usize,
    excess: DVec3,
    sky: DVec3,
}
impl Observation {
    fn json(&self) -> Json {
        Json::object()
            .with("samples", self.count)
            .with("peak_rgb_codes", self.peak.map(Json::from).to_vec())
            .with("clipped_pixels", self.clipped)
            .with(
                "sky_linear_rgb",
                self.sky.to_array().map(Json::from).to_vec(),
            )
            .with(
                "excess_linear_rgb_sum",
                self.excess.to_array().map(Json::from).to_vec(),
            )
    }
}

fn aperture(image: &RgbaImage, centre: DVec2) -> Option<Observation> {
    let w = image.width as usize;
    let h = image.height as usize;
    if !image.srgb
        || w.checked_mul(h)?.checked_mul(4)? != image.pixels.len()
        || !centre.is_finite()
        || centre.min_element() < 8.
        || centre.x + 8. > w as f64
        || centre.y + 8. > h as f64
    {
        return None;
    }
    let mut peak = [0; 3];
    let mut best = -1.;
    let mut count = 0;
    let mut clipped = 0;
    let mut sum = DVec3::ZERO;
    let mut ring = [Vec::new(), Vec::new(), Vec::new()];
    let y0 = centre.y.floor() as usize;
    let x0 = centre.x.floor() as usize;
    for y in y0 - 8..=(y0 + 8).min(h - 1) {
        for x in x0 - 8..=(x0 + 8).min(w - 1) {
            let distance = (DVec2::new(x as f64 + 0.5, y as f64 + 0.5) - centre).length_squared();
            let at = (y * w + x) * 4;
            let rgb = [0, 1, 2].map(|i| image.pixels[at + i]);
            let linear = DVec3::from_array(rgb.map(decode));
            if distance <= 2.5 * 2.5 {
                count += 1;
                clipped += usize::from(rgb.contains(&255));
                sum += linear;
                let luminance = linear.dot(DVec3::new(0.2126, 0.7152, 0.0722));
                if luminance > best {
                    best = luminance;
                    peak = rgb;
                }
            } else if (25.0..=64.0).contains(&distance) {
                for (channel, value) in ring.iter_mut().zip(linear.to_array()) {
                    channel.push(value);
                }
            }
        }
    }
    if count == 0 || ring[0].is_empty() {
        return None;
    }
    let sky = DVec3::from_array(ring.map(|mut channel| {
        channel.sort_by(f64::total_cmp);
        let n = channel.len();
        0.5 * (channel[(n - 1) / 2] + channel[n / 2])
    }));
    Some(Observation {
        count,
        peak,
        clipped,
        excess: sum - sky * count as f64,
        sky,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_solar_c12_planet_apertures_measure_fixed_sources_without_recentering() {
        let mut image = RgbaImage {
            width: 40,
            height: 40,
            srgb: true,
            pixels: [6, 8, 16, 255].repeat(1600),
        };
        let centre = DVec2::splat(18.5);
        let set = |im: &mut RgbaImage, x: usize, rgb: [u8; 3]| {
            let i = (18 * 40 + x) * 4;
            im.pixels[i..i + 3].copy_from_slice(&rgb);
        };
        set(&mut image, 18, [35, 62, 220]);
        set(&mut image, 24, [255, 255, 255]);
        let blue = aperture(&image, centre).unwrap();
        assert_eq!(blue.peak, [35, 62, 220]);
        assert_eq!(blue.clipped, 0);
        assert!(blue.excess.z > blue.excess.x);
        set(&mut image, 18, [255, 131, 45]);
        let amber = aperture(&image, centre).unwrap();
        assert!(amber.excess.x > amber.excess.y && amber.excess.y > amber.excess.z);
        assert_eq!(amber.clipped, 1);
        assert!(aperture(&image, DVec2::ZERO).is_none());
    }
}
