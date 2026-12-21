//! CPU relief plates for GELAENDE §10. Run with
//! `cargo test -p cp-worldgen --release --lib land::pictures -- --ignored`.
//! Each row of the overview compares the same +Z window, palette and projection.
//! Colours encode height and depth, not the content pack's block colours.

use std::path::Path;

use cp_core::det::{clamp, max, min};
use cp_core::math::DVec3;

use super::trials::picture;

const N: usize = 2000;
const PAPER: Rgb = [243, 241, 234];
type Rgb = [u8; 3];

#[test]
#[ignore = "CPU comparison plates from the actual covered terrain"]
fn perspectives() {
    use super::{
        perspective::{Biome::*, render},
        trials,
    };
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/e6-2a/runde2");
    std::fs::create_dir_all(&dir).unwrap();
    let preview = std::env::var_os("LAND_PREVIEW").is_some();
    let width = if preview { 480 } else { 1280 };
    // Keep both a shore and a close view of the scarp. The second Cinder
    // place distinguishes an isolated mesa from a long valley wall.
    for (name, biome, land, eye, target, pitches) in [
        (
            "heimat",
            Heimat,
            trials::heimat(),
            [-3814.5, 844.5],
            [-3650., 2650.],
            [5., -1.],
        ),
        (
            "heimat-scarp",
            Heimat,
            trials::heimat(),
            [-4349.5, 2204.5],
            [-3300., 3040.],
            [8., -2.],
        ),
        (
            "kiesel",
            Kiesel,
            trials::kiesel(),
            [319.5, -132.5],
            [-790., 825.],
            [-6., -15.],
        ),
        (
            "kiesel-highlands",
            Kiesel,
            trials::kiesel(),
            [-471.5, 668.5],
            [-1770., 1280.],
            [-1., -11.],
        ),
        (
            "cinder",
            Cinder,
            trials::cinder(),
            [874.5, 17.5],
            [1240., 240.],
            [4., -10.],
        ),
        (
            "cinder-wall",
            Cinder,
            trials::cinder(),
            [1374.5, -216.5],
            [930., 50.],
            [4., -10.],
        ),
    ] {
        let src = land.render_cover();
        for (z, pitch) in [1.7, 60.].into_iter().zip(pitches) {
            let pixels = render(&src, biome, eye, target, z, pitch, width);
            assert_eq!(pixels.len(), width * (width * 9 / 16));
            let out = if preview {
                dir.join("scout")
            } else {
                dir.clone()
            };
            std::fs::create_dir_all(&out).unwrap();
            Image { width, pixels }.save(&out.join(format!("{name}-{z}m.png")));
        }
    }
}

type View = (&'static str, [f64; 2], [f64; 2], [f64; 2]);
const LOCATIONS: [View; 4] = [
    ("valley", [-893.5, 2616.5], [-1530., 4950.], [7., -4.]),
    ("pass", [-2437.5, 1732.5], [-4210., 3650.], [7., -4.]),
    ("shore", [630.5, -448.5], [740., -2800.], [7., -6.]),
    ("foothills", [-3385.5, 2210.5], [-4210., 3380.], [16., 11.]),
];

fn plates(i: usize) {
    let (name, eye, target, pitches) = LOCATIONS[i];
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/e6-2b/teil1b");
    let preview = std::env::var_os("LAND_PREVIEW").is_some();
    let dir = if preview { dir.join("preview") } else { dir };
    std::fs::create_dir_all(&dir).unwrap();
    let width = if preview { 480 } else { 1280 };
    let src = super::trials::heimat().render_cover();
    let images = super::perspective::render_pair(
        &src,
        super::perspective::Biome::Heimat,
        eye,
        target,
        pitches,
        width,
    );
    for (z, pixels) in [1.7, 60.].into_iter().zip(images) {
        assert_eq!(pixels.len(), width * (width * 9 / 16));
        let frame = Image { width, pixels };
        frame.save(&dir.join(format!("{name}-{z}m.png")));
        if !preview {
            let small = dir.join("preview");
            std::fs::create_dir_all(&small).unwrap();
            frame
                .reduce(2)
                .save(&small.join(format!("{name}-{z}m.png")));
        }
    }
}

#[test]
#[ignore = "CPU Heimat pair, valley"]
fn home_valley() {
    plates(0)
}
#[test]
#[ignore = "CPU Heimat pair, pass"]
fn home_pass() {
    plates(1)
}
#[test]
#[ignore = "CPU Heimat pair, shore"]
fn home_shore() {
    plates(2)
}
#[test]
#[ignore = "CPU Heimat pair, foothills"]
fn home_foothills() {
    plates(3)
}

#[test]
#[ignore = "CPU camera scouting maps"]
fn scout() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/e6-2a/runde2/scout");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src, n, step) in [
        ("heimat", super::trials::heimat(), 1024, 16.),
        ("cinder", super::trials::cinder(), 1024, 8.),
        ("kiesel", super::trials::kiesel(), 960, 5.),
    ] {
        let r = src.frame.half_edge();
        let mut map = Image::new(n, n);
        for (i, pixel) in map.pixels.iter_mut().enumerate() {
            let x = (i % n) as f64 - n as f64 * 0.5;
            let y = n as f64 * 0.5 - (i / n) as f64;
            let at = |a, b| src.height(0, DVec3::new(a, b, r));
            let h = at(x * step, y * step);
            let sun = clamp(
                0.8 + (h - at((x - 1.) * step, (y + 1.) * step)) * 0.023,
                0.28,
                1.55,
            );
            let col = if h <= 0. {
                [45., 100., 146.]
            } else if h < 60. {
                [145., 148., 84.]
            } else if h < 125. {
                [85., 149., 82.]
            } else if h < 200. {
                [63., 112., 75.]
            } else if h < 400. {
                [172., 136., 99.]
            } else if h < 600. {
                [185., 178., 156.]
            } else {
                [242., 249., 255.]
            };
            *pixel = col.map(|v| (sun * v) as u8);
        }
        map.save(&dir.join(format!("{name}.png")));
    }
}

#[test]
#[ignore = "CPU relief plates for three lands and three step profiles"]
fn relief_plates() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/e6-2a");
    std::fs::create_dir_all(&dir).unwrap();
    let mut plates = Vec::new();
    for (land, name, centre_x, radius) in [
        ('a', "heimat", 0.0, 20480.0),
        ('b', "kiesel", 0.0, 2750.0),
        ('c', "cliff", 19480.0, 20480.0),
    ] {
        // All four million column centres. The cliff window ends exactly on the +X edge.
        let fields = (0..3)
            .map(|variant| {
                let source = picture(land, variant);
                (0..N * N)
                    .map(|i| {
                        let p = DVec3::new(
                            centre_x + (i % N) as f64 - 999.5,
                            999.5 - (i / N) as f64,
                            radius,
                        );
                        source.height(0, p)
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let low = fields.iter().flatten().copied().fold(f64::INFINITY, min);
        let high = fields
            .iter()
            .flatten()
            .copied()
            .fold(f64::NEG_INFINITY, max);
        assert!(low.is_finite() && high.is_finite() && low < high);
        let range = Range {
            land,
            low: if land == 'b' { low } else { max(0.0, low) },
            high,
        };
        for (variant, field) in fields.iter().enumerate() {
            let (map, view) = range.render(field);
            let base = format!("{land}-{name}-{}m", [32, 48, 64][variant]);
            for (image, kind) in [(&map, "height"), (&view, "oblique")] {
                image.save(&dir.join(format!("{base}-{kind}.png")));
                plates.push(image.reduce(4));
            }
        }
    }
    // Pairs are in file-name order: height and oblique views, then the next step profile.
    let height = plates.iter().map(Image::height).max().unwrap() + 24;
    let mut sheet = Image::new(3 * 798, 3 * height);
    for (i, plate) in plates.iter().enumerate() {
        let x = 16 + (i / 2 % 3) * 798 + (i % 2) * 266;
        let y = (i / 6) * height + (height - plate.height()) / 2;
        for (dy, row) in plate.pixels.chunks_exact(plate.width).enumerate() {
            let start = (y + dy) * sheet.width + x;
            sheet.pixels[start..start + plate.width].copy_from_slice(row);
        }
    }
    sheet.save(&dir.join("overview.png"));
    sheet.reduce(2).save(&dir.join("preview.png"));
}

struct Range {
    land: char,
    low: f64,
    high: f64,
}

fn tint(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = clamp(t, 0.0, 1.0);
    std::array::from_fn(|i| (f64::from(a[i]) * (1.0 - t) + f64::from(b[i]) * t).round() as u8)
}

fn shade(rgb: Rgb, light: f64) -> Rgb {
    rgb.map(|c| (f64::from(c) * light).round() as u8)
}

impl Range {
    fn colour(&self, h: f64) -> Rgb {
        let t = (h - self.low) / (self.high - self.low);
        if self.land != 'b' && h < 0.0 {
            return tint([96, 193, 184], [21, 65, 99], -h / (65.0 - h));
        }
        match self.land {
            'a' => tint(
                tint([66, 122, 91], [194, 180, 122], t * 1.7),
                [245, 246, 232],
                2.0 * t - 1.0,
            ),
            'b' => tint([73, 73, 102], [242, 224, 199], t),
            _ => tint([113, 66, 57], [238, 195, 137], t),
        }
    }

    fn render(&self, field: &[f64]) -> (Image, Image) {
        let mut map = Image::new(N, N);
        // Orthographic, 45 degrees azimuth and 30 degrees elevation. Each metre projects
        // to (±1, 0.5) on the ground and (0, -sqrt(1.5)) vertically. No vertical stretch.
        // The extra 20 m of cut edge marks the boundary of the window.
        let edge = self.low.floor() - 20.0;
        let row = |d: usize, h: f64| {
            (2.25 + 0.5 * d as f64 + (self.high.ceil() - h) * 1.5_f64.sqrt()).round() as usize
        };
        let mut view = Image::new(2 * N, row(2 * N, edge).next_multiple_of(8));
        let height = |i| max(field[i], self.low);
        let voxel_top = |i| (height(i) - 0.5).ceil();
        // The sun is above (-X,-Y). A running horizon on each diagonal casts the
        // shadows. In the plan view +X points down the page and +Y points right.
        let mut horizon = vec![f64::NEG_INFINITY; N + 1];
        for x in 0..N {
            for y in 0..N {
                let i = y * N + x;
                let h = height(i);
                let roof = horizon[y + 1] - 0.9;
                horizon[y] = max(h, roof);
                let sun = clamp(1.0 + (h - roof) * 0.35, 0.0, 1.0);
                let slope = |pos: usize, stride: usize| {
                    if (3..N - 3).contains(&pos) {
                        (height(i + 3 * stride) - height(i - 3 * stride)) / 6.0
                    } else {
                        0.0
                    }
                };
                let dx = slope(x, 1);
                let dy = slope(y, N);
                let light = (dx - dy + 0.9) / (2.81 * (1.0 + dx * dx + dy * dy)).sqrt();
                let colour = self.colour(field[i]);
                map.pixels[x * N + N - 1 - y] = shade(colour, 0.54 + 0.84 * max(light, 0.0) * sun);

                // Paint the two half-diamonds of each voxel top, back to front. The
                // lower boundary is exactly the upper boundary of the next diamond
                // unless its height differs, in which case we also see the side.
                let top = voxel_top(i);
                let start = row(x + y, top);
                let end = row(x + y + 1, top);
                for (u, boundary, stride, side) in [
                    (N + x - y - 1, y + 1 == N, N, 0.80),
                    (N + x - y, x + 1 == N, 1, 0.51),
                ] {
                    let bottom = if boundary {
                        edge
                    } else {
                        voxel_top(i + stride)
                    };
                    for v in start..end {
                        view.pixels[v * view.width + u] = shade(colour, 0.59 + 0.45 * sun);
                    }
                    let wall = if boundary {
                        shade([69, 72, 81], side + 0.10)
                    } else {
                        shade(colour, side * (0.75 + 0.25 * sun))
                    };
                    for v in end..row(x + y + 1, bottom) {
                        view.pixels[v * view.width + u] = wall;
                    }
                }
            }
        }
        (map.reduce(2), view.reduce(2))
    }
}

pub(super) struct Image {
    pub(super) width: usize,
    pub(super) pixels: Vec<Rgb>,
}

impl Image {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            pixels: vec![PAPER; width * height],
        }
    }

    fn height(&self) -> usize {
        self.pixels.len() / self.width
    }

    pub(super) fn reduce(&self, n: usize) -> Self {
        let mut out = Self::new(self.width / n, self.height() / n);
        for (i, dst) in out.pixels.iter_mut().enumerate() {
            let first = n * ((i / out.width) * self.width + i % out.width);
            let mut sum = [0; 3];
            for y in 0..n {
                let at = first + y * self.width;
                for rgb in &self.pixels[at..at + n] {
                    for c in 0..3 {
                        sum[c] += usize::from(rgb[c]);
                    }
                }
            }
            *dst = sum.map(|v| ((v + n * n / 2) / (n * n)) as u8);
        }
        out
    }

    // The PNG encoder in cp-app is unavailable in this crate. RGB8, filter 0 and
    // stored DEFLATE blocks keep the export local to the test.
    pub(super) fn save(&self, path: &Path) {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8; 4], bytes: &[u8]| {
            png.extend((bytes.len() as u32).to_be_bytes());
            png.extend(kind);
            png.extend(bytes);
            let mut crc = !0_u32;
            for &byte in kind.iter().chain(bytes) {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ ((crc & 1).wrapping_neg() & 0xedb8_8320);
                }
            }
            png.extend((!crc).to_be_bytes());
        };
        let mut header = (self.width as u32).to_be_bytes().to_vec();
        header.extend((self.height() as u32).to_be_bytes());
        header.extend([8, 2, 0, 0, 0]);
        chunk(b"IHDR", &header);
        chunk(b"sRGB", &[0]);
        let mut zlib = vec![0x78, 0x01];
        let (mut a, mut b) = (1_u32, 0_u32);
        let len = u16::try_from(1 + 3 * self.width).unwrap();
        for (y, row) in self.pixels.chunks_exact(self.width).enumerate() {
            zlib.push(u8::from(y + 1 == self.height()));
            zlib.extend(len.to_le_bytes());
            zlib.extend((!len).to_le_bytes());
            for byte in std::iter::once(0).chain(row.as_flattened().iter().copied()) {
                zlib.push(byte);
                a = (a + u32::from(byte)) % 65521;
                b = (b + a) % 65521;
            }
        }
        zlib.extend(((b << 16) | a).to_be_bytes());
        chunk(b"IDAT", &zlib);
        chunk(b"IEND", &[]);
        std::fs::write(path, png).unwrap();
    }
}
