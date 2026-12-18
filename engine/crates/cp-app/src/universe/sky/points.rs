//! C17. Count independent image peaks near projected stars in the 1° eyepiece.
use super::*;
use cp_universe::{ColorLut, FaintSky, HOME_POSITION, HOME_SYSTEM_SEED, StarCatalogue};
use std::collections::BTreeSet;

pub(super) fn evaluate(scene: &UniverseScene, image: &RgbaImage, gain: f64) -> Option<Json> {
    let place = scene.system().placement()?;
    let camera = scene.displayed_camera();
    let axis = place.direction_to_galaxy(camera.orientation * DVec3::NEG_Z);
    let half = DVec2::new(image.width.into(), image.height.into()) * 0.5;
    let focal = half.y / det::tan(0.5 * camera.fov_y);
    let limit = 6.5 + 2.5 * det::log10(gain);
    let project = |(v, distance, magnitude): (DVec3, f64, f64)| {
        if magnitude > limit {
            return None;
        }
        let offset = place.direction_from_galaxy(v) * distance - camera.position;
        let local = camera.orientation.conjugate() * offset;
        if local.z >= 0. {
            return None;
        }
        let at = half + DVec2::new(local.x, -local.y) * (-focal / local.z);
        (at.min_element() >= 2. && (half * 2. - at).min_element() > 2.).then_some(at)
    };
    let catalogue = StarCatalogue::new(HOME_SYSTEM_SEED);
    let bright = catalogue.observed_sky(&HOME_POSITION, 17., &ColorLut::new());
    let faint = FaintSky::new(&catalogue, &HOME_POSITION);
    let cone = FaintSky::cone(axis, det::atan(half.length() / focal));
    let sources = bright
        .into_iter()
        .map(|s| (s.direction, s.distance, s.magnitude))
        .chain(
            cone.into_iter()
                .flat_map(|cell| faint.stars(cell))
                .map(|s| (s.direction, s.distance, s.magnitude)),
        )
        .filter_map(project)
        .collect::<Vec<_>>();
    let matches = confirmed(image, sources.iter().copied());
    let latitude = det::asin(det::clamp(axis.y, -1., 1.)).to_degrees();
    Some(Json::object()
        .with("condition","C17")
        .with("method",concat!(
            "Use the measured eyepiece and the projected bright and faint populations. ",
            "Distinct 5x5 peaks of at least 20 Rec.709 codes, within 0.75 px of a star (L33)."
        ))
        .with("fov_y_deg",camera.fov_y.to_degrees())
        .with("galactic_latitude_deg",latitude)
        .with("within_15_deg",latitude.abs()<=15.)
        .with("magnitude_limit",limit)
        .with("projected_sources",sources.len())
        .with("matched_stars",matches)
        .with("at_least_100",matches>=100))
}

fn confirmed(image: &RgbaImage, stars: impl IntoIterator<Item = DVec2>) -> usize {
    let (w, h) = (image.width as usize, image.height as usize);
    let mut peaks = BTreeSet::new();
    let y_at = |x: usize, y: usize| {
        let i = 4 * (y * w + x);
        let [r, g, b] = [0, 1, 2].map(|k| u32::from(image.pixels[i + k]));
        2126 * r + 7152 * g + 722 * b
    };
    for star in stars {
        let (ix, iy) = (star.x as usize, star.y as usize);
        if ix < 2 || iy < 2 || ix + 2 >= w || iy + 2 >= h {
            continue;
        }
        for y in iy - 1..=iy + 1 {
            for x in ix - 1..=ix + 1 {
                if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
                    continue;
                }
                let centre = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
                let peak = y_at(x, y);
                if centre.distance(star) > 0.75 || peak < 200_000 {
                    continue;
                }
                // Deterministic plateau tie-break identical to the E4 detector.
                let local = (y - 2..=y + 2).all(|row| {
                    (x - 2..=x + 2).all(|col| {
                        let other = y_at(col, row);
                        other < peak || (other == peak && (row, col) >= (y, x))
                    })
                });
                if local {
                    peaks.insert((x, y));
                }
            }
        }
    }
    peaks.len()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_eyepiece_matches_distinct_catalogue_peaks_instead_of_counting_pixels() {
        let mut image = RgbaImage {
            width: 40,
            height: 40,
            srgb: true,
            pixels: [2, 2, 2, 255].repeat(1600),
        };
        for (x, y, level) in [
            (5, 5, 20),
            (6, 5, 20),
            (10, 10, 19),
            (15, 15, 99),
            (22, 22, 25),
        ] {
            let at = (40 * y + x) * 4;
            image.pixels[at..at + 3].fill(level);
        }
        let here = |x: f64| DVec2::splat(x + 0.5);
        let stars = [here(5.), here(5.1), here(10.), here(22.)];
        assert_eq!(confirmed(&image, stars), 2);
        image.pixels.fill(120);
        assert_eq!(confirmed(&image, stars), 0);
    }
}
