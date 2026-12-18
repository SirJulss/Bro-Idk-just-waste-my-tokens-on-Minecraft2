use super::{E5Shot, Failure, Frame, Path, RgbaImage, Stats};
use cp_core::det;

pub(super) struct Masks {
    pub width: usize,
    pub height: usize,
    bits: Vec<u8>,
    // Supplemental geometry only. Neither the saved bitset nor G1 uses these lists.
    riser_halves: [Vec<usize>; 2],
}

impl Masks {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            bits: vec![0; width * height],
            riser_halves: Default::default(),
        }
    }

    pub fn mark(&mut self, i: usize, bit: usize) {
        self.bits[i] |= 1 << bit;
    }

    pub fn note_riser(&mut self, i: usize, below_top_m: f64) {
        self.riser_halves[usize::from(below_top_m > 0.5)].push(i);
    }

    /// Maximum contiguous cross section. A long thin line is still one
    /// pixel wide. Include both diagonals so a diagonal stripe cannot pass
    /// solely because of its orientation in the frame.
    pub fn thickness(&self, bit: usize) -> Option<f64> {
        let mask = 1 << bit;
        let span = |x: usize, y: usize, dx: isize, dy: isize| {
            let count = |sign: isize| {
                let mut x = x as isize;
                let mut y = y as isize;
                let mut n = 0;
                loop {
                    x += sign * dx;
                    y += sign * dy;
                    if x < 0
                        || y < 0
                        || x as usize >= self.width
                        || y as usize >= self.height
                        || self.bits[y as usize * self.width + x as usize] & mask == 0
                    {
                        break;
                    }
                    n += 1;
                }
                n
            };
            let step = if dx != 0 && dy != 0 {
                std::f64::consts::SQRT_2
            } else {
                1.
            };
            1.0 + f64::from(count(1) + count(-1)) * step
        };
        let mut widest = 0.0;
        for (i, &sample) in self.bits.iter().enumerate() {
            if sample & mask == 0 {
                continue;
            }
            let (x, y) = (i % self.width, i / self.width);
            let across = [(1, 0), (0, 1), (1, 1), (1, -1)]
                .into_iter()
                .map(|(a, b)| span(x, y, a, b))
                .fold(f64::INFINITY, det::min);
            widest = det::max(widest, across);
        }
        (widest > 0.).then_some(widest)
    }

    pub fn collect(
        &self,
        name: E5Shot,
        count: usize,
        image: &RgbaImage,
        frame: Frame<'_>,
    ) -> Vec<Stats> {
        let mut stats = vec![Stats::default(); count];
        for (i, &set) in self.bits.iter().enumerate() {
            let mut bits = set;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let (pixels, hdr) = if name == E5Shot::Noon && bit == 3 {
                    let Some(zenith) = frame.zenith else {
                        continue;
                    };
                    (zenith, None)
                } else {
                    (image, frame.hdr.map(|h| h[i]))
                };
                let k = i * 4;
                stats[bit].record(
                    [pixels.pixels[k], pixels.pixels[k + 1], pixels.pixels[k + 2]],
                    hdr,
                );
            }
        }
        if name == E5Shot::Night {
            for (bit, region) in stats.iter_mut().enumerate() {
                let indices = self
                    .bits
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &bits)| (bits & (1 << bit) != 0).then_some(i));
                region.diagnose_night(
                    indices,
                    (bit == 2).then_some(&self.riser_halves),
                    image,
                    frame,
                );
            }
        }
        stats
    }

    pub fn save(&self, path: &Path) -> Result<String, Failure> {
        let mut name = path.as_os_str().to_owned();
        name.push(".masks.png");
        let dest = Path::new(&name);
        let rgba: Vec<_> = self
            .bits
            .iter()
            .flat_map(|&bits| [bits, 0, 0, 255])
            .collect();
        let data = crate::image::encode_rgba(self.width as u32, self.height as u32, &rgba)
            .map_err(Failure::new)?;
        crate::write_file(dest, &data)?;
        Ok(dest
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned())
    }
}
