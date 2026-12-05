use crate::{Failure, image, write_file};
use cp_render::{
    headless::RgbaImage,
    overlay::font::{GLYPH_ADVANCE, GLYPH_HEIGHT, GLYPH_WIDTH, glyph_index, glyph_pixel},
};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Keep the previous complete tour until every new capture and caption is ready.
pub(super) struct Output {
    pub staging: PathBuf,
}

impl Output {
    pub fn new(dir: &Path) -> Result<Self, Failure> {
        fs::create_dir_all(dir).map_err(super::failure)?;
        for i in 0_u64.. {
            let staging = dir.join(format!(".tour-{}-{i}", std::process::id()));
            match fs::create_dir(&staging) {
                Ok(()) => return Ok(Self { staging }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(super::failure(e)),
            }
        }
        unreachable!("exhausted staging directory names")
    }

    pub fn publish(&self, dir: &Path, names: &[String]) -> Result<(), Failure> {
        // A failed rename may leave individual captures, but never a sheet
        // claiming to index that incomplete set.
        let sheet = dir.join("tour.png");
        match fs::remove_file(&sheet) {
            Ok(()) => (),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(super::failure(e)),
        }
        for name in names {
            fs::rename(self.staging.join(name), dir.join(name)).map_err(super::failure)?;
        }
        fs::rename(self.staging.join("tour.png"), sheet).map_err(super::failure)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.staging);
    }
}

const TILE: usize = 480;
const HEIGHT: usize = 270;
const ROW: usize = HEIGHT + 32;
const WIDTH: usize = TILE * 3;

pub(super) struct Sheet {
    pixels: Vec<[u8; 4]>,
}

impl Sheet {
    pub fn new(rows: usize) -> Self {
        Self {
            pixels: vec![[22, 24, 28, 255]; rows * ROW * WIDTH],
        }
    }

    pub fn add(&mut self, row: usize, column: usize, caption: &str, image: &RgbaImage) {
        let origin = row * ROW * WIDTH + column * TILE;
        // 4×4 box reduction keeps thin silhouettes and isolated stars in the overview.
        for y in 0..HEIGHT {
            for x in 0..TILE {
                let mut rgb = [0_u32; 3];
                for dy in 0..4 {
                    let start = ((4 * y + dy) * image.width as usize + 4 * x) * 4;
                    for texel in image.pixels[start..start + 16].as_chunks::<4>().0 {
                        for (sum, &c) in rgb.iter_mut().zip(texel) {
                            *sum += u32::from(c);
                        }
                    }
                }
                let dst = &mut self.pixels[origin + y * WIDTH + x];
                for (out, sum) in dst.iter_mut().zip(rgb) {
                    *out = ((sum + 8) / 16) as u8;
                }
            }
        }
        let label = origin + (HEIGHT + 8) * WIDTH + 8;
        for (i, c) in caption
            .chars()
            .take((TILE - 16) / (2 * GLYPH_ADVANCE as usize))
            .enumerate()
        {
            let glyph = glyph_index(c);
            for y in 0..GLYPH_HEIGHT {
                for x in 0..GLYPH_WIDTH {
                    if glyph_pixel(glyph, x, y) {
                        let k = label
                            + (2 * y as usize) * WIDTH
                            + 2 * (i * GLYPH_ADVANCE as usize + x as usize);
                        self.pixels[k..k + 2].fill([238, 238, 238, 255]);
                        self.pixels[k + WIDTH..k + WIDTH + 2].fill([238, 238, 238, 255]);
                    }
                }
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), Failure> {
        let png = image::encode_rgba_with(
            WIDTH as u32,
            (self.pixels.len() / WIDTH) as u32,
            self.pixels.as_flattened(),
            true,
        )
        .map_err(super::failure)?;
        write_file(path, &png)
    }
}
