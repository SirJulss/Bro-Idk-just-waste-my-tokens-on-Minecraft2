//! LICHT C7, C11, C12. Fix the masks from geometry before reading photometry.
mod framing;
mod ground;
pub(super) use framing::framing;
mod eyepiece;
mod points;
pub(super) use eyepiece::{Eyepiece, eyepiece};
mod planets;
use super::{UniverseCamera, UniverseScene, failure};
use crate::{Failure, content_check::Pack, json::Json, settings::Settings, write_file};
use cp_core::{
    det,
    math::{DVec2, DVec3},
};
use cp_render::headless::RgbaImage;
pub(super) use ground::{moon_ground, original_ground};
pub(super) use planets::planets;
use std::path::Path;

const PROFILE: usize = 40;
const BACKGROUND: usize = 56;

pub(super) fn corona(
    scene: &UniverseScene,
    image: &RgbaImage,
    path: &Path,
    (settings, pack): (Settings, Pack),
) -> Result<(), Failure> {
    let system = scene.system();
    let time = scene
        .showcase(5)
        .ok_or_else(|| failure("missing eclipse pose"))?
        .time;
    let moon = system
        .find("cubeplanet:kiesel")
        .ok_or_else(|| failure("missing Pebble"))?;
    let camera = scene.displayed_camera().in_frame(
        cp_universe::RefFrame::Body(moon),
        system,
        &system.frames_at(time),
    );
    let r = system.body(moon).reference_radius();
    let measured = measure(image, camera, r);
    let vector = |values: &[f64]| values.iter().copied().map(Json::from).collect::<Vec<_>>();
    let report = Json::object()
        .with("schema", super::measure::REPORT_SCHEMA)
        .with("condition", "C11")
        .with("source", "camera-5")
        .with("width", image.width)
        .with("height", image.height)
        .with("tick", time.tick.0)
        .with("fraction", time.frac)
        .with("reference_frame", "cubeplanet:kiesel")
        .with("position", vector(&camera.position.to_array()))
        .with("orientation", vector(&camera.orientation.to_array()))
        .with("fov_y", camera.fov_y)
        .with("half_edge_m", r)
        .with("measured", measured.is_some())
        .with("corona", measured.map(|data| data.json()));
    let mut name = path.as_os_str().to_owned();
    name.push(".corona.json");
    let json = super::measure::e5_report(report, settings, pack);
    write_file(Path::new(&name), json.render().as_bytes())
}

struct Data {
    disc_count: usize,
    disc_y: f64,
    adjacent_y: f64,
    sides: [Side; 4],
}

impl Data {
    fn ratio(&self) -> Option<f64> {
        (self.adjacent_y > 0.).then(|| self.disc_y / self.adjacent_y)
    }

    fn json(&self) -> Json {
        let sides = ["left", "right", "top", "bottom"]
            .into_iter()
            .zip(&self.sides)
            .map(|(name, side)| side.json(name))
            .collect::<Vec<_>>();
        Json::object()
            .with(
                "method",
                concat!(
                    "Linear Rec.709 after sRGB decode. Disc eroded by 2 px. ",
                    "Adjacent sky at offsets 2..5 px, equal weight per side."
                ),
            )
            .with("disc_pixels", self.disc_count)
            .with("disc_linear_y", self.disc_y)
            .with("adjacent_linear_y", self.adjacent_y)
            .with("disc_to_sky", self.ratio())
            .with("disc_30_percent_darker", self.ratio().map(|r| r <= 0.70))
            .with(
                "profile_method",
                concat!(
                    "Mean Rec.709 code at offsets 1..40 px, central third of each side. ",
                    "Local sky at 49..56 px. Falloff from peak to within 1 code of sky, ",
                    "capped at 40 px from limb."
                ),
            )
            .with("goal_delta_codes", 15)
            .with("goal_falloff_px", 25)
            .with("sides", sides)
    }
}

struct Side {
    lines: usize,
    codes: [f64; PROFILE],
    background: f64,
    adjacent_y: f64,
}

impl Side {
    fn peak(&self) -> usize {
        (1..PROFILE).fold(0, |best, i| {
            if self.codes[i] > self.codes[best] {
                i
            } else {
                best
            }
        })
    }
    fn peak_delta(&self) -> f64 {
        self.codes[self.peak()] - self.background
    }
    fn falloff(&self) -> usize {
        let i = self.peak();
        let end = (i..PROFILE)
            .find(|&j| self.codes[j] <= self.background + 1.)
            .unwrap_or(PROFILE - 1);
        end - i
    }
    fn json(&self, name: &str) -> Json {
        let peak = self.peak();
        let dist = self.falloff();
        Json::object()
            .with("side", name)
            .with("sample_lines", self.lines)
            .with("codes", self.codes.map(Json::from).to_vec())
            .with("background_code", self.background)
            .with("peak_offset_px", peak + 1)
            .with("peak_code", self.codes[peak])
            .with("peak_delta_codes", self.peak_delta())
            .with("falloff_px", dist)
            .with(
                "falloff_lower_bound",
                self.codes[peak + dist] > self.background + 1.,
            )
            .with("delta_at_least_15_codes", self.peak_delta() >= 15.)
            .with(
                "falloff_observed_over_25_px",
                dist >= 25 && self.codes[peak] > self.codes[peak + dist],
            )
            .with("adjacent_linear_y", self.adjacent_y)
    }
}

// For a convex cube in front of the camera the projected hull is the hull
// of the projected corners. Every pairwise chord is interior. Its extrema
// on each scanline therefore give the exact silhouette, including corners.
type Scan = Vec<Option<(usize, usize)>>;

fn scan(points: &[DVec2; 8], axis: usize, count: usize) -> Scan {
    (0..count)
        .map(|row| {
            let centre = row as f64 + 0.5;
            let mut lo = f64::INFINITY;
            let mut hi = f64::NEG_INFINITY;
            for &a in points {
                if a[1 - axis] > centre {
                    continue;
                }
                for &b in points {
                    if b[1 - axis] <= centre {
                        continue;
                    }
                    let t = (centre - a[1 - axis]) / (b[1 - axis] - a[1 - axis]);
                    let cross = a[axis] + t * (b[axis] - a[axis]);
                    lo = det::min(lo, cross);
                    hi = det::max(hi, cross);
                }
            }
            let first = (lo - 0.5).ceil() as usize;
            let end = (hi - 0.5).ceil() as usize;
            (first < end).then_some((first, end))
        })
        .collect()
}

fn decode(value: u8) -> f64 {
    let c = f64::from(value) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        det::powf((c + 0.055) / 1.055, 2.4)
    }
}

fn luminance(image: &RgbaImage, x: usize, y: usize) -> (f64, f64) {
    let base = (y * image.width as usize + x) * 4;
    let rgb = [0, 1, 2].map(|i| image.pixels[base + i]);
    let [r, g, b] = rgb.map(u32::from);
    let code = f64::from(2126 * r + 7152 * g + 722 * b) / 10000.;
    let [red, green, blue] = rgb.map(decode);
    (code, 0.2126 * red + 0.7152 * green + 0.0722 * blue)
}

fn profile(image: &RgbaImage, spans: &Scan, horizontal: bool, positive: bool) -> Option<Side> {
    let start = spans.iter().position(Option::is_some)?;
    let end = spans.iter().rposition(Option::is_some)? + 1;
    let margin = (end - start) / 3;
    let mut side = Side {
        lines: 0,
        codes: [0.; PROFILE],
        background: 0.,
        adjacent_y: 0.,
    };
    for (row, span) in spans
        .iter()
        .enumerate()
        .take(end - margin)
        .skip(start + margin)
    {
        let (first, beyond) = (*span)?;
        side.lines += 1;
        for offset in 1..=BACKGROUND {
            let col = if positive {
                beyond + offset - 1
            } else {
                first - offset
            };
            let (x, y) = if horizontal { (col, row) } else { (row, col) };
            let (code, linear) = luminance(image, x, y);
            if offset <= PROFILE {
                side.codes[offset - 1] += code;
            }
            if offset >= 49 {
                side.background += code;
            }
            if (2..=5).contains(&offset) {
                side.adjacent_y += linear;
            }
        }
    }
    for v in &mut side.codes {
        *v /= side.lines as f64;
    }
    side.background /= 8. * side.lines as f64;
    side.adjacent_y /= 4. * side.lines as f64;
    Some(side)
}

fn measure(image: &RgbaImage, camera: UniverseCamera, r: f64) -> Option<Data> {
    let (width, height) = (image.width as usize, image.height as usize);
    if !image.srgb || width.checked_mul(height)?.checked_mul(4)? != image.pixels.len() {
        return None;
    }
    let size = DVec2::new(width as f64, height as f64);
    let focal = size.y * 0.5 / det::tan(camera.fov_y * 0.5);
    let mut points = [DVec2::ZERO; 8];
    for (i, point) in points.iter_mut().enumerate() {
        let sign = |mask: usize| if i & mask == 0 { -r } else { r };
        let corner = DVec3::new(sign(1), sign(2), sign(4));
        let local = camera.orientation.conjugate() * (corner - camera.position);
        if local.z >= 0. {
            return None;
        }
        *point = size * 0.5 + DVec2::new(local.x, -local.y) * (-focal / local.z);
        if !point.is_finite()
            || point.min_element() < BACKGROUND as f64
            || (size - *point).min_element() < BACKGROUND as f64
        {
            return None;
        }
    }
    let rows = scan(&points, 0, height);
    let columns = scan(&points, 1, width);
    let mut disc_y = 0.;
    let mut disc_count = 0;
    for (y, span) in rows.iter().enumerate() {
        let Some((lo, end)) = *span else { continue };
        for (x, column) in columns.iter().enumerate().take(end - 2).skip(lo + 2) {
            if column.is_some_and(|(first, last)| first + 2 <= y && y + 2 < last) {
                disc_y += luminance(image, x, y).1;
                disc_count += 1;
            }
        }
    }
    if disc_count == 0 {
        return None;
    }
    let sides = [
        profile(image, &rows, true, false)?,
        profile(image, &rows, true, true)?,
        profile(image, &columns, false, false)?,
        profile(image, &columns, false, true)?,
    ];
    let adjacent_y = sides.iter().map(|s| s.adjacent_y).sum::<f64>() * 0.25;
    Some(Data {
        disc_count,
        disc_y: disc_y / disc_count as f64,
        adjacent_y,
        sides,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (RgbaImage, UniverseCamera) {
        let camera = UniverseCamera {
            frame: cp_universe::RefFrame::System,
            position: 6. * DVec3::Z,
            orientation: cp_core::math::DQuat::IDENTITY,
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_2,
        };
        // Focal length = 80 pixels. Front face is 5 radii away.
        let mut pixels = Vec::new();
        for y in 0i32..160 {
            for x in 0i32..160 {
                let distance = (64 - x).max(64 - y).max(x - 95).max(y - 95);
                let v = if distance <= 0 {
                    14
                } else {
                    6 + (35 - distance).max(0) as u8
                };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        (
            RgbaImage {
                width: 160,
                height: 160,
                srgb: true,
                pixels,
            },
            camera,
        )
    }

    #[test]
    fn e5_solar_corona_linear_contrast_and_four_profiles_follow_geometric_limb() {
        let (image, camera) = fixture();
        let data = measure(&image, camera, 1.).unwrap();
        assert_eq!(data.disc_count, 28 * 28);
        let ratio = data.ratio().unwrap();
        assert!((0.20..0.30).contains(&ratio), "{ratio}");
        for side in &data.sides {
            assert_eq!(side.codes.len(), 40);
            assert_eq!(side.codes[0], 40.);
            assert_eq!(side.codes[39], 6.);
            assert_eq!(side.peak_delta(), 34.);
            assert!(side.falloff() >= 25);
        }
    }

    #[test]
    fn e5_solar_corona_missing_screen_margin_or_black_sky_cannot_pass() {
        let (mut image, mut camera) = fixture();
        image.pixels.fill(0);
        let data = measure(&image, camera, 1.).unwrap();
        assert!(data.ratio().is_none());
        assert_eq!(data.sides[0].falloff(), 0);
        camera.position.x = 2.;
        assert!(measure(&image, camera, 1.).is_none());
    }
}
