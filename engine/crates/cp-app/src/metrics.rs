//! Measured criteria of a rendered image, printed by `cpe shot` for the beauty review
//! (contract §9): numbers that back up what the judges see. They do not replace a judge; they
//! make a washed-out, single-hued, flat, featureless or clipped frame visible at a glance and
//! comparable between versions and cameras. Since round 3 of the review of E2 they also carry
//! the judges' own measures: the share of muddy, over-saturated darks and of near-black pixels
//! (a dusk frame must keep its shadows readable) and the hue of the meadows in the lower part
//! of the frame (the medians of a set of views must spread, or every place has one green).
//!
//! The E3 probes and gates (docs/STREAMING.md §8.5–§8.7, §9) measure images and depth
//! read-backs with the functions below: back-face pixels of the Holes view
//! ([`back_face_pixels`]), background pixels enclosed by geometry ([`enclosed_background`]),
//! the topmost geometry row of every column ([`skyline`], [`skyline_shifts`],
//! [`skyline_distances`]), the area that
//! changes between sky and geometry ([`sky_changes`]), image differences ([`image_difference`])
//! and temporal stability ([`temporal_stability`]). Depth images use the reversed Z of
//! contract §2.4: exactly 0 where nothing was drawn.

use std::fmt;

/// Hue bins of [`ImageMetrics::hue_variety`] (20 degrees each).
const HUE_BINS: usize = 18;

/// Measures of an sRGB-encoded RGBA8 image.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImageMetrics {
    /// Colourfulness after Hasler and Süsstrunk (2003) on the encoded channels: about 15 is
    /// slightly, 33 moderately, 45 quite, 59 highly colourful.
    pub colourfulness: f64,
    /// RMS contrast: the standard deviation of the luma (0 to 1), at most 0.5.
    pub contrast: f64,
    /// Variety of colour: the entropy in bits of the hue histogram (18 bins of 20 degrees) of
    /// the pixels that have a colour (saturation and value at least 0.15); 0 for a single
    /// hue, at most log2(18) = 4.17 bits.
    pub hue_variety: f64,
    /// Share of the pixels that have a colour in that sense.
    pub coloured: f64,
    /// Fine detail: the mean absolute luma difference between neighbouring pixels, 0 to 1.
    pub detail: f64,
    /// Mean luma, 0 to 1.
    pub mean_luma: f64,
    /// Share of the pixels with luma at most 2 / 255 (crushed shadows).
    pub black: f64,
    /// Share of the pixels with luma at least 253 / 255 (blown highlights).
    pub white: f64,
    /// Share of the pixels that are dark and over-saturated (HSV saturation above 0.75 and
    /// value below 0.45): mud olive and ink green rather than shade.
    pub dark_saturated: f64,
    /// Share of the pixels with an HSV value below 0.2: near black, unreadable.
    pub very_dark: f64,
    /// Median hue (degrees) of the green pixels (hue 40 to 170 degrees, saturation and value at
    /// least 0.15) in the lower 60 percent of the image, where the land is; `None` without
    /// any.
    pub green_hue: Option<f64>,
    /// The spread of that hue: from its 10th to its 90th percentile, degrees.
    pub green_spread: f64,
}

impl ImageMetrics {
    /// Measures `rgba`, `width` x `height` pixels of four bytes, rows top to bottom. An image
    /// without pixels, or with fewer bytes than its size needs, measures all zero.
    pub fn measure(width: u32, height: u32, rgba: &[u8]) -> Self {
        let (width, height) = (width as usize, height as usize);
        let count = width * height;
        if count == 0 || rgba.len() < count * 4 {
            return Self::default();
        }
        let mut luma = Vec::with_capacity(count);
        let (mut rg_sum, mut rg_squares, mut yb_sum, mut yb_squares) = (0.0, 0.0, 0.0, 0.0);
        let (mut black, mut white, mut coloured) = (0_usize, 0_usize, 0_usize);
        let (mut dark_saturated, mut very_dark) = (0_usize, 0_usize);
        let mut greens = Vec::new();
        let land_from = height * 2 / 5;
        let mut hues = [0_usize; HUE_BINS];
        let (pixels, _) = rgba.as_chunks::<4>();
        for (index, pixel) in pixels.iter().take(count).enumerate() {
            let [r, g, b, _] = pixel.map(f64::from);
            let rg = r - g;
            let yb = 0.5 * (r + g) - b;
            rg_sum += rg;
            rg_squares += rg * rg;
            yb_sum += yb;
            yb_squares += yb * yb;
            let y = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            luma.push(y);
            black += usize::from(y <= 2.0 / 255.0);
            white += usize::from(y >= 253.0 / 255.0);
            if let Some(bin) = hue_bin(r, g, b) {
                hues[bin] += 1;
                coloured += 1;
            }
            let (hue, saturation, value) = hsv(r, g, b);
            dark_saturated += usize::from(saturation > 0.75 && value < 0.45);
            very_dark += usize::from(value < 0.2);
            if index / width >= land_from
                && (40.0..170.0).contains(&hue)
                && saturation >= 0.15
                && value >= 0.15
            {
                greens.push(hue);
            }
        }
        greens.sort_by(f64::total_cmp);
        let percentile = |p: f64| greens[((greens.len() - 1) as f64 * p).round() as usize];
        let (green_hue, green_spread) = if greens.is_empty() {
            (None, 0.0)
        } else {
            (Some(percentile(0.5)), percentile(0.9) - percentile(0.1))
        };
        let n = count as f64;
        let deviation = |sum: f64, squares: f64| (squares / n - (sum / n) * (sum / n)).max(0.0);
        let (rg_mean, yb_mean) = (rg_sum / n, yb_sum / n);
        let colourfulness = (deviation(rg_sum, rg_squares) + deviation(yb_sum, yb_squares)).sqrt()
            + 0.3 * (rg_mean * rg_mean + yb_mean * yb_mean).sqrt();
        let mean_luma = luma.iter().sum::<f64>() / n;
        let contrast = (luma.iter().map(|y| (y - mean_luma).powi(2)).sum::<f64>() / n).sqrt();
        let hue_variety = if coloured == 0 {
            0.0
        } else {
            hues.iter()
                .filter(|&&bin| bin > 0)
                .map(|&bin| {
                    let p = bin as f64 / coloured as f64;
                    -p * p.log2()
                })
                .sum()
        };
        let (mut differences, mut pairs) = (0.0, 0_usize);
        for y in 0..height {
            for x in 0..width {
                let here = luma[y * width + x];
                if x + 1 < width {
                    differences += (luma[y * width + x + 1] - here).abs();
                    pairs += 1;
                }
                if y + 1 < height {
                    differences += (luma[(y + 1) * width + x] - here).abs();
                    pairs += 1;
                }
            }
        }
        Self {
            colourfulness,
            contrast,
            hue_variety,
            coloured: coloured as f64 / n,
            detail: if pairs == 0 {
                0.0
            } else {
                differences / pairs as f64
            },
            mean_luma,
            black: black as f64 / n,
            white: white as f64 / n,
            dark_saturated: dark_saturated as f64 / n,
            very_dark: very_dark as f64 / n,
            green_hue,
            green_spread,
        }
    }
}

/// Hue (degrees, `0..360`), saturation and value (`0..=1`) of an encoded colour (channels
/// `0..=255`); a grey has hue 0.
fn hsv(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let high = r.max(g).max(b);
    let low = r.min(g).min(b);
    let span = high - low;
    let saturation = if high > 0.0 { span / high } else { 0.0 };
    let hue = if span <= 0.0 {
        0.0
    } else if high == r {
        60.0 * ((g - b) / span).rem_euclid(6.0)
    } else if high == g {
        60.0 * ((b - r) / span + 2.0)
    } else {
        60.0 * ((r - g) / span + 4.0)
    };
    (hue, saturation, high / 255.0)
}

/// The 20-degree hue bin of an encoded colour, or `None` when its saturation or value is
/// below 0.15.
fn hue_bin(r: f64, g: f64, b: f64) -> Option<usize> {
    let high = r.max(g).max(b);
    let low = r.min(g).min(b);
    if high < 0.15 * 255.0 || high - low < 0.15 * high {
        return None;
    }
    let span = high - low;
    let sector = if high == r {
        ((g - b) / span).rem_euclid(6.0)
    } else if high == g {
        (b - r) / span + 2.0
    } else {
        (r - g) / span + 4.0
    };
    // Degrees / 20 = sector * 60 / 20.
    Some(((sector * 3.0) as usize).min(HUE_BINS - 1))
}

impl fmt::Display for ImageMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "colourfulness {:.1}, contrast {:.3}, hue variety {:.2} bits over {:.0} % coloured \
             pixels, detail {:.4}, mean luma {:.3}, black {:.2} %, white {:.2} %, dark \
             saturated {:.1} %, very dark {:.1} %",
            self.colourfulness,
            self.contrast,
            self.hue_variety,
            100.0 * self.coloured,
            self.detail,
            self.mean_luma,
            100.0 * self.black,
            100.0 * self.white,
            100.0 * self.dark_saturated,
            100.0 * self.very_dark
        )?;
        match self.green_hue {
            Some(hue) => write!(
                f,
                ", meadow hue {hue:.0} deg (spread {:.0} deg)",
                self.green_spread
            ),
            None => write!(f, ", no meadow"),
        }
    }
}

/// True for a pixel of the Holes view's back-face colour, pure magenta `(1, 0, 1)` (stored as
/// (255, 0, 255) by the sRGB target), with the tolerances of cp-render's Holes test.
#[must_use]
pub fn is_back_face(pixel: [u8; 4]) -> bool {
    pixel[0] > 240 && pixel[1] < 15 && pixel[2] > 240
}

/// Back-face pixels ([`is_back_face`]) of an RGBA8 image (four bytes per pixel).
#[must_use]
pub fn back_face_pixels(rgba: &[u8]) -> usize {
    let (pixels, _) = rgba.as_chunks::<4>();
    pixels.iter().filter(|&&pixel| is_back_face(pixel)).count()
}

/// Back-face pixels ([`is_back_face`]) of a `width` x `height` RGBA8 image whose reversed-Z
/// `depth` lies more than `ratio` (relative) behind the nearest non-back-face pixel among its
/// eight neighbours: the view goes *through* a surface there (a crack), rather than grazing a
/// back face at the silhouette of a front face (an edge sliver of the same depth). A back-face
/// pixel without such a neighbour counts as through. Returns `(through, total)`.
#[must_use]
pub fn back_faces_through(
    rgba: &[u8],
    depth: &[f32],
    width: u32,
    height: u32,
    ratio: f64,
) -> (usize, usize) {
    let (w, h) = (width as usize, height as usize);
    if rgba.len() < w * h * 4 || depth.len() < w * h {
        return (0, 0);
    }
    let back = |index: usize| {
        is_back_face([
            rgba[index * 4],
            rgba[index * 4 + 1],
            rgba[index * 4 + 2],
            rgba[index * 4 + 3],
        ])
    };
    let (mut through, mut total) = (0, 0);
    for y in 0..h {
        for x in 0..w {
            let index = y * w + x;
            if !back(index) {
                continue;
            }
            total += 1;
            // Reversed Z: a larger depth is nearer; the nearest neighbour has the largest.
            let mut nearest: Option<f32> = None;
            for dy in -1_i64..=1 {
                for dx in -1_i64..=1 {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if (dx, dy) == (0, 0) || nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let neighbour = ny as usize * w + nx as usize;
                    if back(neighbour) || is_background(depth[neighbour]) {
                        continue;
                    }
                    nearest = Some(nearest.map_or(depth[neighbour], |d| d.max(depth[neighbour])));
                }
            }
            let behind = match nearest {
                // View distance is 1 / depth up to a constant: behind by more than `ratio`.
                Some(near) => f64::from(near) > f64::from(depth[index]) * (1.0 + ratio),
                None => true,
            };
            through += usize::from(behind);
        }
    }
    (through, total)
}

/// True for a background pixel of a reversed-Z depth image: nothing was drawn there.
#[must_use]
pub fn is_background(depth: f32) -> bool {
    depth <= 0.0
}

/// Background pixels of a `width` x `height` depth image (rows top to bottom) that are not
/// connected to the image border through background pixels (4-neighbourhood): holes through
/// which the sky shows inside the geometry. An image shorter than its size counts 0.
#[must_use]
pub fn enclosed_background(depth: &[f32], width: u32, height: u32) -> usize {
    enclosed_background_mask(depth, width, height)
        .iter()
        .filter(|&&enclosed| enclosed)
        .count()
}

/// The pixels [`enclosed_background`] counts, one flag per pixel (rows top to bottom); empty
/// for an image shorter than its size.
#[must_use]
pub fn enclosed_background_mask(depth: &[f32], width: u32, height: u32) -> Vec<bool> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || depth.len() < w * h {
        return Vec::new();
    }
    let mut reached = vec![false; w * h];
    let mut stack = Vec::new();
    let seed = |index: usize, stack: &mut Vec<usize>, reached: &mut Vec<bool>| {
        if !reached[index] && is_background(depth[index]) {
            reached[index] = true;
            stack.push(index);
        }
    };
    for x in 0..w {
        seed(x, &mut stack, &mut reached);
        seed((h - 1) * w + x, &mut stack, &mut reached);
    }
    for y in 0..h {
        seed(y * w, &mut stack, &mut reached);
        seed(y * w + w - 1, &mut stack, &mut reached);
    }
    while let Some(index) = stack.pop() {
        let (x, y) = (index % w, index / w);
        if x > 0 {
            seed(index - 1, &mut stack, &mut reached);
        }
        if x + 1 < w {
            seed(index + 1, &mut stack, &mut reached);
        }
        if y > 0 {
            seed(index - w, &mut stack, &mut reached);
        }
        if y + 1 < h {
            seed(index + w, &mut stack, &mut reached);
        }
    }
    depth[..w * h]
        .iter()
        .zip(&reached)
        .map(|(&d, &reached)| is_background(d) && !reached)
        .collect()
}

/// True for a pixel of the Overdraw view (`DebugView::Overdraw`) that at least one fragment
/// covers: its heat ramp is black for no fragment and at least `(0.10, 0.15, 0.85)` for one
/// (cp-render's `composite.wgsl`, without the output dither of the lit image).
#[must_use]
pub fn is_overdrawn(pixel: [u8; 4]) -> bool {
    pixel[0] | pixel[1] | pixel[2] != 0
}

/// One flag per pixel of an RGBA8 image of the Overdraw view: [`is_overdrawn`].
#[must_use]
pub fn overdrawn_mask(rgba: &[u8]) -> Vec<bool> {
    let (pixels, _) = rgba.as_chunks::<4>();
    pixels.iter().map(|&pixel| is_overdrawn(pixel)).collect()
}

/// The crack pixels of one route frame over the images of its dither thresholds
/// (`VoxelRenderer::set_uniform_dither`): a pixel counts once when it is a back face or a hole
/// in at least one of the images.
///
/// A hole is an enclosed background pixel ([`enclosed_background_mask`]) whose line of sight
/// did not pass through cutout (leaf) geometry (STREAMING.md §14 K3); the enclosed pixels whose
/// line of sight did are counted apart ([`Self::cutout`]), and a pixel that is a hole in one
/// image and a cutout pixel in another is a hole.
#[derive(Clone, Debug, Default)]
pub struct CrackUnion {
    magenta: Vec<bool>,
    enclosed: Vec<bool>,
    cutout: Vec<bool>,
}

impl CrackUnion {
    fn reset_to(&mut self, pixels: usize) {
        if self.enclosed.len() != pixels {
            self.magenta = vec![false; pixels];
            self.enclosed = vec![false; pixels];
            self.cutout = vec![false; pixels];
        }
    }

    /// Adds one image without the cutout classification, every enclosed background pixel a
    /// hole: its reversed-Z `depth` and, for the Holes view, its RGBA8 pixels. Returns the
    /// back-face and enclosed background pixels of this image alone.
    pub fn add(
        &mut self,
        rgba: Option<&[u8]>,
        depth: &[f32],
        width: u32,
        height: u32,
    ) -> (usize, usize) {
        let enclosed = enclosed_background_mask(depth, width, height);
        let (magenta, holes, _) = self.add_classified(rgba, &enclosed, &[]);
        (magenta, holes)
    }

    /// Adds one image: `enclosed` its enclosed background pixels ([`enclosed_background_mask`]
    /// of its depth), `cutout` the pixels whose line of sight passed through cutout geometry
    /// (an Overdraw-view image of the same frame and threshold, [`overdrawn_mask`]; empty or
    /// shorter for none) and, for the Holes view, its RGBA8 pixels. Returns the back-face
    /// pixels, the holes and the enclosed cutout pixels of this image alone.
    pub fn add_classified(
        &mut self,
        rgba: Option<&[u8]>,
        enclosed: &[bool],
        cutout: &[bool],
    ) -> (usize, usize, usize) {
        let pixels = rgba.map_or(enclosed.len(), |rgba| rgba.len() / 4);
        let mut counts = (0, 0, 0);
        if pixels == 0 {
            return counts;
        }
        self.reset_to(pixels);
        if let Some(rgba) = rgba {
            let (colours, _) = rgba.as_chunks::<4>();
            for (flag, &pixel) in self.magenta.iter_mut().zip(colours) {
                if is_back_face(pixel) {
                    *flag = true;
                    counts.0 += 1;
                }
            }
        }
        for (index, _) in enclosed.iter().enumerate().filter(|&(_, &e)| e) {
            if index >= self.enclosed.len() {
                break;
            }
            if cutout.get(index).copied().unwrap_or(false) {
                self.cutout[index] = true;
                counts.2 += 1;
            } else {
                self.enclosed[index] = true;
                counts.1 += 1;
            }
        }
        counts
    }

    /// Pixels that are a back face in at least one image.
    #[must_use]
    pub fn magenta(&self) -> usize {
        self.magenta.iter().filter(|&&flag| flag).count()
    }

    /// Pixels that are a hole (enclosed background, not through cutout geometry) in at least
    /// one image.
    #[must_use]
    pub fn enclosed(&self) -> usize {
        self.enclosed.iter().filter(|&&flag| flag).count()
    }

    /// Pixels that are enclosed background whose line of sight passed through cutout
    /// geometry in at least one image and a hole in none.
    #[must_use]
    pub fn cutout(&self) -> usize {
        self.cutout
            .iter()
            .zip(&self.enclosed)
            .filter(|&(&cutout, &hole)| cutout && !hole)
            .count()
    }

    /// The indices (`y * width + x`) of the pixels that are a hole in at least one image.
    pub fn enclosed_pixels(&self) -> impl Iterator<Item = usize> + '_ {
        self.enclosed
            .iter()
            .enumerate()
            .filter_map(|(index, &flag)| flag.then_some(index))
    }
}

/// The topmost geometry row of every column of a depth image: the smallest row whose pixel is
/// not background, `None` for a column of sky only.
#[must_use]
pub fn skyline(depth: &[f32], width: u32, height: u32) -> Vec<Option<u32>> {
    let (w, h) = (width as usize, height as usize);
    if depth.len() < w * h {
        return vec![None; w];
    }
    (0..w)
        .map(|x| {
            (0..h)
                .find(|&y| !is_background(depth[y * w + x]))
                .map(|y| y as u32)
        })
        .collect()
}

/// The distance in rows between the skylines `a` and `b` in every column where both have
/// geometry (columns in order; others are left out).
#[must_use]
pub fn skyline_shifts(a: &[Option<u32>], b: &[Option<u32>]) -> Vec<u32> {
    a.iter()
        .zip(b)
        .filter_map(|(&a, &b)| Some(a?.abs_diff(b?)))
        .collect()
}

/// The distance in pixels between two skylines as curves in the image, per column where both
/// have geometry (`None` elsewhere): the larger of the two directed distances of the column,
/// from the skyline point of one image to the nearest point of the other image's skyline.
///
/// A skyline is the staircase through its rows: a tread across every column at its row and a
/// riser on every column border between the rows of the two columns (a column of sky only
/// counts as row `height`). The row difference of [`skyline_shifts`] is the distance straight
/// down and therefore an upper bound; it measures a sideways move of a steep silhouette (a
/// tower, a cliff, a cube edge seen from the side) as the whole height of that silhouette,
/// which this distance does not.
#[must_use]
pub fn skyline_distances(a: &[Option<u32>], b: &[Option<u32>], height: u32) -> Vec<Option<f64>> {
    let directed = |to: &[Option<u32>], x: usize, y: u32, down: u32| {
        let row = |column: usize| f64::from(to[column].unwrap_or(height));
        let y = f64::from(y);
        let mut best = f64::from(down);
        let mut step = 1_usize;
        while (step as f64) - 0.5 < best {
            let across = step as f64 - 0.5;
            // The risers `step − ½` columns to the left and to the right of the point.
            let left = (x >= step).then(|| (x - step, x - step + 1));
            let right = (x + step < to.len()).then(|| (x + step - 1, x + step));
            for (near, far) in [left, right].into_iter().flatten() {
                let (lo, hi) = (row(near).min(row(far)), row(near).max(row(far)));
                let along = (lo - y).max(y - hi).max(0.0);
                best = best.min(across.hypot(along));
            }
            if left.is_none() && right.is_none() {
                break;
            }
            step += 1;
        }
        best
    };
    let columns = a.len().min(b.len());
    (0..columns)
        .map(|x| {
            let (ya, yb) = (a[x]?, b[x]?);
            let down = ya.abs_diff(yb);
            Some(directed(&b[..columns], x, ya, down).max(directed(&a[..columns], x, yb, down)))
        })
        .collect()
}

/// Pixels that are background in one depth image and geometry in the other (images of one
/// size; the longer one's extra pixels are ignored).
#[must_use]
pub fn sky_changes(a: &[f32], b: &[f32]) -> usize {
    a.iter()
        .zip(b)
        .filter(|&(&a, &b)| is_background(a) != is_background(b))
        .count()
}

/// How two RGBA8 images of one size differ (STREAMING.md gate A8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageDiff {
    /// Pixels whose colour (alpha ignored) differs.
    pub pixels: usize,
    /// Positions of a 2 x 2 window whose four pixels all differ.
    pub blocks: usize,
    /// Largest difference of one colour channel.
    pub max_channel: u8,
    /// Pixels compared.
    pub total: usize,
}

impl ImageDiff {
    /// The share of differing pixels, `0..=1`.
    #[must_use]
    pub fn share(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.pixels as f64 / self.total as f64
        }
    }
}

/// Compares two `width` x `height` RGBA8 images; images shorter than their size compare as
/// empty.
#[must_use]
pub fn image_difference(a: &[u8], b: &[u8], width: u32, height: u32) -> ImageDiff {
    let (w, h) = (width as usize, height as usize);
    let count = w * h;
    if a.len() < count * 4 || b.len() < count * 4 {
        return ImageDiff::default();
    }
    let mut differs = vec![false; count];
    let mut diff = ImageDiff {
        total: count,
        ..ImageDiff::default()
    };
    for (index, flag) in differs.iter_mut().enumerate() {
        let (pa, pb) = (&a[index * 4..index * 4 + 3], &b[index * 4..index * 4 + 3]);
        let largest = pa
            .iter()
            .zip(pb)
            .map(|(&x, &y)| x.abs_diff(y))
            .max()
            .unwrap_or(0);
        if largest > 0 {
            *flag = true;
            diff.pixels += 1;
            diff.max_channel = diff.max_channel.max(largest);
        }
    }
    for y in 0..h.saturating_sub(1) {
        for x in 0..w.saturating_sub(1) {
            let at = |dx: usize, dy: usize| differs[(y + dy) * w + x + dx];
            if at(0, 0) && at(1, 0) && at(0, 1) && at(1, 1) {
                diff.blocks += 1;
            }
        }
    }
    diff
}

/// Temporal stability of a series of RGBA8 frames of one size (STREAMING.md gate A13).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TemporalStability {
    /// Share of the pixels whose standard deviation over the frames, in every colour channel,
    /// is at most the limit asked for.
    pub stable_share: f64,
    /// Largest standard deviation of a channel, in 8-bit steps.
    pub max_deviation: f64,
    /// Frames compared.
    pub frames: usize,
}

/// The temporal stability of `frames` (`width` x `height` RGBA8 each): per pixel and colour
/// channel the population standard deviation of the 8-bit values over the frames; a pixel is
/// stable when every channel's deviation is at most `limit` steps. Frames shorter than the
/// size are left out.
#[must_use]
pub fn temporal_stability(
    frames: &[&[u8]],
    width: u32,
    height: u32,
    limit: f64,
) -> TemporalStability {
    let count = width as usize * height as usize;
    let frames: Vec<&[u8]> = frames
        .iter()
        .copied()
        .filter(|frame| frame.len() >= count * 4)
        .collect();
    if frames.is_empty() || count == 0 {
        return TemporalStability::default();
    }
    let n = frames.len() as f64;
    let mut stable = 0_usize;
    let mut max_deviation = 0.0_f64;
    for pixel in 0..count {
        let mut worst = 0.0_f64;
        for channel in 0..3 {
            let (mut sum, mut squares) = (0.0, 0.0);
            for frame in &frames {
                let value = f64::from(frame[pixel * 4 + channel]);
                sum += value;
                squares += value * value;
            }
            let mean = sum / n;
            let deviation = (squares / n - mean * mean).max(0.0).sqrt();
            worst = worst.max(deviation);
        }
        max_deviation = max_deviation.max(worst);
        stable += usize::from(worst <= limit);
    }
    TemporalStability {
        stable_share: stable as f64 / count as f64,
        max_deviation,
        frames: frames.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let [r, g, b] = pixel(x, y);
                [r, g, b, 255]
            })
            .collect()
    }

    #[test]
    fn a_grey_image_has_no_colour_contrast_or_detail() {
        let metrics = ImageMetrics::measure(8, 4, &image(8, 4, |_, _| [128, 128, 128]));
        assert_eq!(metrics.colourfulness, 0.0);
        assert_eq!(metrics.contrast, 0.0);
        assert_eq!(metrics.hue_variety, 0.0);
        assert_eq!(metrics.coloured, 0.0);
        assert_eq!(metrics.detail, 0.0);
        assert!((metrics.mean_luma - 128.0 / 255.0).abs() < 1e-9);
        assert_eq!((metrics.black, metrics.white), (0.0, 0.0));
    }

    #[test]
    fn two_hues_carry_one_bit_and_strong_colour() {
        let pixels = image(
            10,
            10,
            |x, _| if x < 5 { [220, 30, 30] } else { [30, 40, 220] },
        );
        let metrics = ImageMetrics::measure(10, 10, &pixels);
        assert!((metrics.hue_variety - 1.0).abs() < 1e-9, "{metrics}");
        assert_eq!(metrics.coloured, 1.0);
        assert!(metrics.colourfulness > 59.0, "{metrics}");
        // One column boundary: 10 of the 180 neighbour pairs differ.
        assert!(metrics.detail > 0.0 && metrics.detail < 0.05, "{metrics}");
    }

    #[test]
    fn a_checkerboard_is_all_contrast_detail_and_clipping() {
        let pixels = image(6, 6, |x, y| {
            if (x + y) % 2 == 0 {
                [255, 255, 255]
            } else {
                [0, 0, 0]
            }
        });
        let metrics = ImageMetrics::measure(6, 6, &pixels);
        assert!((metrics.contrast - 0.5).abs() < 1e-9);
        assert!((metrics.detail - 1.0).abs() < 1e-9);
        assert_eq!((metrics.black, metrics.white), (0.5, 0.5));
        assert_eq!(metrics.hue_variety, 0.0);
    }

    #[test]
    fn hue_bins_follow_the_colour_wheel() {
        assert_eq!(hue_bin(255.0, 0.0, 0.0), Some(0));
        assert_eq!(hue_bin(255.0, 255.0, 0.0), Some(3));
        assert_eq!(hue_bin(0.0, 255.0, 0.0), Some(6));
        assert_eq!(hue_bin(0.0, 255.0, 255.0), Some(9));
        assert_eq!(hue_bin(0.0, 0.0, 255.0), Some(12));
        assert_eq!(hue_bin(255.0, 0.0, 255.0), Some(15));
        assert_eq!(hue_bin(255.0, 0.0, 10.0), Some(17));
        // Too grey or too dark to count.
        assert_eq!(hue_bin(200.0, 190.0, 185.0), None);
        assert_eq!(hue_bin(30.0, 0.0, 0.0), None);
    }

    #[test]
    fn dark_saturated_very_dark_and_meadow_hues_are_counted() {
        // A row of black, four rows of mud olive (dark and saturated, 61 degrees), five rows of
        // a meadow green of 90 degrees.
        let pixels = image(10, 10, |_, y| match y {
            0 => [0, 0, 0],
            1..=4 => [83, 84, 12],
            _ => [118, 150, 86],
        });
        let metrics = ImageMetrics::measure(10, 10, &pixels);
        assert!((metrics.dark_saturated - 0.4).abs() < 1e-9, "{metrics}");
        assert!((metrics.very_dark - 0.1).abs() < 1e-9, "{metrics}");
        // The lower 60 percent are rows 4 to 9: one olive row, five meadow rows.
        let hue = metrics.green_hue.expect("greens");
        assert!((hue - 90.0).abs() < 0.5, "{metrics}");
        assert!(metrics.green_spread > 25.0, "{metrics}");
        assert!(format!("{metrics}").contains("meadow hue 90 deg"));
        let grey = ImageMetrics::measure(4, 4, &image(4, 4, |_, _| [128, 128, 128]));
        assert_eq!(grey.green_hue, None);
        assert_eq!((grey.dark_saturated, grey.very_dark), (0.0, 0.0));
        assert_eq!(hsv(255.0, 0.0, 0.0), (0.0, 1.0, 1.0));
        assert_eq!(hsv(0.0, 255.0, 0.0).0, 120.0);
        assert_eq!(hsv(0.0, 0.0, 255.0).0, 240.0);
    }

    #[test]
    fn short_or_empty_images_measure_zero() {
        assert_eq!(ImageMetrics::measure(0, 0, &[]), ImageMetrics::default());
        assert_eq!(
            ImageMetrics::measure(4, 4, &[0; 12]),
            ImageMetrics::default()
        );
    }

    /// A depth image of `width` x `height` with `geometry(x, y)` true where something was
    /// drawn (depth 0.5) and background (0) elsewhere.
    fn depth(width: u32, height: u32, geometry: impl Fn(u32, u32) -> bool) -> Vec<f32> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| if geometry(x, y) { 0.5 } else { 0.0 })
            .collect()
    }

    #[test]
    fn the_crack_counters_find_back_faces_and_enclosed_sky() {
        // Holes view: grey albedo with five magenta back-face pixels and two near misses.
        let mut pixels = image(16, 8, |_, _| [120, 110, 100]);
        for (index, colour) in [
            (3, [255, 0, 255]),
            (17, [255, 0, 255]),
            (40, [250, 10, 245]),
            (41, [255, 0, 255]),
            (127, [255, 0, 255]),
            (60, [230, 0, 255]),
            (61, [255, 20, 255]),
        ] {
            pixels[index * 4..index * 4 + 3].copy_from_slice(&colour);
        }
        assert_eq!(back_face_pixels(&pixels), 5);
        assert!(is_back_face([255, 0, 255, 255]));
        assert!(!is_back_face([255, 255, 255, 255]));
        // Depth: the surface at 0.01 (10 m with a 0.1 m near plane); pixel 17 sees a back face
        // 50 m away (through a crack), pixel 3 one level with its neighbours (a sliver).
        let mut depths = vec![0.01_f32; 16 * 8];
        depths[17] = 0.002;
        depths[3] = 0.0099;
        let (through, total) = back_faces_through(&pixels, &depths, 16, 8, 0.05);
        assert_eq!(total, 5);
        // Pixels 40 and 41 are neighbours: both back faces; 40's other neighbours are at the
        // surface's depth, so neither counts as through, nor does 127 or 3.
        assert_eq!(through, 1);
        assert_eq!(back_faces_through(&pixels, &[], 16, 8, 0.05), (0, 0));
        // Sky above a ground line touches the border: no hole.
        let open = depth(20, 10, |_, y| y >= 4);
        assert_eq!(enclosed_background(&open, 20, 10), 0);
        // A 3 x 2 window of sky inside the ground and a one-pixel crack: 7 enclosed pixels;
        // a notch open to the bottom border is not enclosed.
        let cracked = depth(20, 10, |x, y| {
            let window = (5..8).contains(&x) && (6..8).contains(&y);
            let crack = (x, y) == (14, 5);
            let notch = x == 17 && y >= 7;
            y >= 4 && !window && !crack && !notch
        });
        assert_eq!(enclosed_background(&cracked, 20, 10), 7);
        // Sky that reaches the border only diagonally is enclosed (4-neighbourhood).
        let diagonal = depth(3, 3, |x, y| (x, y) != (1, 1) && (x, y) != (0, 0));
        assert_eq!(enclosed_background(&diagonal, 3, 3), 1);
        assert_eq!(enclosed_background(&[], 4, 4), 0);
        assert_eq!(enclosed_background(&depth(1, 1, |_, _| false), 1, 1), 0);
    }

    #[test]
    fn enclosed_pixels_behind_cutout_geometry_are_counted_apart() {
        // Two enclosed windows of sky in the ground: pixels 0–2 of the window at row 6 lie
        // behind leaves (the Overdraw view covers them), the crack at (14, 5) does not.
        let (w, h) = (20_u32, 10_u32);
        let cracked = depth(w, h, |x, y| {
            let window = (5..8).contains(&x) && y == 6;
            let crack = (x, y) == (14, 5);
            y >= 4 && !window && !crack
        });
        let enclosed = enclosed_background_mask(&cracked, w, h);
        assert_eq!(enclosed.iter().filter(|&&e| e).count(), 4);
        // The Overdraw view: black where no fragment lands, the heat ramp where leaves do.
        let overdraw = image(w, h, |x, y| {
            if (5..8).contains(&x) && y == 6 {
                [26, 38, 217]
            } else {
                [0, 0, 0]
            }
        });
        let cutout = overdrawn_mask(&overdraw);
        assert!(is_overdrawn([26, 38, 217, 255]) && !is_overdrawn([0, 0, 0, 255]));
        let mut union = CrackUnion::default();
        assert_eq!(union.add_classified(None, &enclosed, &cutout), (0, 1, 3));
        assert_eq!((union.enclosed(), union.cutout()), (1, 3));
        assert_eq!(
            union.enclosed_pixels().collect::<Vec<_>>(),
            vec![5 * 20 + 14]
        );
        // In an image of another threshold the leaves are opaque where the first had a gap,
        // but one leaf pixel shows sky without a fragment over it: that pixel is a hole.
        let mut second = cutout.clone();
        second[6 * 20 + 5] = false;
        assert_eq!(union.add_classified(None, &enclosed, &second), (0, 2, 2));
        assert_eq!((union.enclosed(), union.cutout()), (2, 2));
        // Without the classification every enclosed pixel is a hole; an empty image changes
        // nothing.
        let mut plain = CrackUnion::default();
        assert_eq!(plain.add(None, &cracked, w, h), (0, 4));
        assert_eq!(plain.add_classified(None, &[], &[]), (0, 0, 0));
        assert_eq!((plain.enclosed(), plain.cutout()), (4, 0));
    }

    #[test]
    fn the_silhouette_metric_measures_a_known_shift() {
        let (w, h) = (64_u32, 48_u32);
        // A slanted skyline and the same one moved down by three rows.
        let line = |x: u32| 10 + x / 4;
        let first = depth(w, h, |x, y| y >= line(x));
        let second = depth(w, h, |x, y| y >= line(x) + 3);
        let a = skyline(&first, w, h);
        let b = skyline(&second, w, h);
        assert_eq!(a[0], Some(10));
        assert_eq!(a[63], Some(25));
        let shifts = skyline_shifts(&a, &b);
        assert_eq!(shifts.len(), 64);
        assert!(shifts.iter().all(|&shift| shift == 3), "{shifts:?}");
        // Three rows of 64 pixels changed from geometry to sky.
        assert_eq!(sky_changes(&first, &second), 3 * 64);
        // Columns of sky only are left out of the shifts.
        let half = depth(w, h, |x, y| x < 32 && y >= 20);
        let c = skyline(&half, w, h);
        assert_eq!(c[40], None);
        let shifts = skyline_shifts(&a, &c);
        assert_eq!(shifts.len(), 32);
        assert_eq!(shifts[0], 10);
        assert_eq!(skyline(&[], 4, 4), vec![None; 4]);
    }

    #[test]
    fn the_skyline_distance_measures_steep_silhouettes_sideways() {
        let h = 100_u32;
        // A flat skyline moved down by three rows: three pixels, as the row difference.
        let flat: Vec<Option<u32>> = vec![Some(50); 40];
        let lower: Vec<Option<u32>> = vec![Some(53); 40];
        let d = skyline_distances(&flat, &lower, h);
        assert!(d.iter().all(|&d| d == Some(3.0)), "{d:?}");
        // A tower 40 rows tall whose side moves by two columns: the row difference is 40 in
        // the two columns between, the distance of the curves 1.5 (to the riser on the border
        // of the second column).
        let tower = |edge: usize| -> Vec<Option<u32>> {
            (0..40)
                .map(|x| Some(if x < edge { 10 } else { 50 }))
                .collect()
        };
        let (a, b) = (tower(20), tower(22));
        assert_eq!(skyline_shifts(&a, &b).into_iter().max(), Some(40));
        let d = skyline_distances(&a, &b, h);
        let worst = d.iter().flatten().copied().fold(0.0, f64::max);
        assert!((worst - 1.5).abs() < 1e-9, "{worst}");
        assert_eq!(d[5], Some(0.0));
        // A tower that is missing in the other image keeps its whole height.
        let none: Vec<Option<u32>> = vec![Some(50); 40];
        let mut spike = none.clone();
        spike[20] = Some(10);
        let d = skyline_distances(&spike, &none, h);
        assert_eq!(d[20], Some(40.0));
        // Columns of sky only in either image are not measured.
        let mut gap = none.clone();
        gap[3] = None;
        assert_eq!(skyline_distances(&gap, &none, h)[3], None);
    }

    #[test]
    fn image_differences_count_pixels_and_blocks() {
        let a = image(8, 8, |_, _| [100, 100, 100]);
        let mut b = a.clone();
        assert_eq!(
            image_difference(&a, &b, 8, 8),
            ImageDiff {
                total: 64,
                ..ImageDiff::default()
            }
        );
        // An isolated pixel and a 2 x 2 square.
        b[(3 * 8 + 1) * 4] = 103;
        for (x, y) in [(5, 5), (6, 5), (5, 6), (6, 6)] {
            b[(y * 8 + x) * 4 + 1] = 90;
        }
        let diff = image_difference(&a, &b, 8, 8);
        assert_eq!(diff.pixels, 5);
        assert_eq!(diff.blocks, 1);
        assert_eq!(diff.max_channel, 10);
        assert!((diff.share() - 5.0 / 64.0).abs() < 1e-12);
        // Alpha does not count.
        let mut c = a.clone();
        c[3] = 0;
        assert_eq!(image_difference(&a, &c, 8, 8).pixels, 0);
    }

    #[test]
    fn temporal_stability_is_the_per_pixel_deviation() {
        let still = image(4, 4, |_, _| [50, 60, 70]);
        let mut flicker = still.clone();
        flicker[0] = 54;
        let frames: Vec<&[u8]> = vec![&still, &flicker, &still, &flicker];
        let stability = temporal_stability(&frames, 4, 4, 1.0);
        assert_eq!(stability.frames, 4);
        // Pixel 0 alternates 50/54: deviation 2 steps.
        assert!((stability.max_deviation - 2.0).abs() < 1e-12);
        assert!((stability.stable_share - 15.0 / 16.0).abs() < 1e-12);
        assert_eq!(temporal_stability(&frames, 4, 4, 2.0).stable_share, 1.0);
        assert_eq!(
            temporal_stability(&[], 4, 4, 1.0),
            TemporalStability::default()
        );
    }
}
