//! Baseline JPEG files (ITU-T T.81 with a JFIF header): the frames of `cpe record`.
//!
//! Sequential DCT with 8-bit samples, YCbCr after JFIF with the chroma planes halved in both
//! directions (4:2:0, as every video codec stores them), Huffman coding with the example tables
//! of T.81 Annex K (they hold a code for every symbol a baseline encoder can emit). The
//! quantisation tables are those of Annex K scaled like the quality setting of the Independent
//! JPEG Group's library, so a quality means what it means in other tools. The workspace has no
//! image crate besides `png` (contract §3.2), hence this encoder.
//!
//! Only `+ − × /` and IEEE rounding touch the samples, so a file is the same on every machine.

/// Largest side of a JPEG file in pixels (16-bit fields of the frame header).
pub(crate) const MAX_SIDE: u32 = 65_535;

/// The chroma sampling of the files, by its usual name.
pub(crate) const CHROMA: &str = "4:2:0";

/// Side of a minimum coded unit in pixels: four luminance blocks and one block of each
/// chroma plane.
const MCU: usize = 16;

/// Encodes `pixels` (`width * height` RGBA8 texels, top row first; alpha is ignored) as a
/// baseline JPEG file of `quality` (1 to 100, clamped; 100 still quantises, to 1).
///
/// # Errors
/// A message when a side is not 1 to [`MAX_SIDE`] pixels or `pixels` does not hold
/// `width * height` texels.
pub(crate) fn encode_rgba(
    width: u32,
    height: u32,
    pixels: &[u8],
    quality: u8,
) -> Result<Vec<u8>, String> {
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err(format!(
            "a JPEG file is 1 to {MAX_SIDE} pixels per side, not {width} x {height}"
        ));
    }
    let expected = u64::from(width) * u64::from(height) * 4;
    if pixels.len() as u64 != expected {
        return Err(format!(
            "{} bytes for a {width} x {height} RGBA image, expected {expected}",
            pixels.len()
        ));
    }
    let tables = Tables::new(quality);
    let planes = Planes::new(width as usize, height as usize, pixels);
    let mut bytes = Vec::with_capacity(64 * 1024 + pixels.len() / 8);
    // Both sides were checked against MAX_SIDE above.
    write_headers(&mut bytes, width as u16, height as u16, &tables);
    let mut bytes = encode_scan(BitWriter::new(bytes), &planes, &tables);
    bytes.extend_from_slice(&[0xFF, 0xD9]);
    Ok(bytes)
}

/// Zigzag order (T.81 figure A.6): the natural (row-major) index of the `k`-th coefficient.
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Luminance quantisation table of T.81 table K.1, natural order.
const LUMA_QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, //
    12, 12, 14, 19, 26, 58, 60, 55, //
    14, 13, 16, 24, 40, 57, 69, 56, //
    14, 17, 22, 29, 51, 87, 80, 62, //
    18, 22, 37, 56, 68, 109, 103, 77, //
    24, 35, 55, 64, 81, 104, 113, 92, //
    49, 64, 78, 87, 103, 121, 120, 101, //
    72, 92, 95, 98, 112, 100, 103, 99,
];

/// Chrominance quantisation table of T.81 table K.2, natural order.
const CHROMA_QUANT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, //
    18, 21, 26, 66, 99, 99, 99, 99, //
    24, 26, 56, 99, 99, 99, 99, 99, //
    47, 66, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99,
];

/// Codes per length 1 to 16 of the DC luminance table (T.81 K.3.3.1).
const DC_LUMA_COUNTS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
/// Codes per length of the DC chrominance table (T.81 K.3.3.1).
const DC_CHROMA_COUNTS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
/// The symbols of both DC tables: the sizes 0 to 11 of a DC difference.
const DC_SYMBOLS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

/// Codes per length of the AC luminance table (T.81 K.3.3.2).
const AC_LUMA_COUNTS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
/// The symbols of the AC luminance table, `run << 4 | size`, in code order (T.81 K.3.3.2).
const AC_LUMA_SYMBOLS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// Codes per length of the AC chrominance table (T.81 K.3.3.2).
const AC_CHROMA_COUNTS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
/// The symbols of the AC chrominance table in code order (T.81 K.3.3.2).
const AC_CHROMA_SYMBOLS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// AC symbol of 16 zero coefficients (ZRL).
const ZERO_RUN: usize = 0xF0;
/// AC symbol of "the rest of the block is zero" (EOB).
const END_OF_BLOCK: usize = 0x00;

/// The scale factors of the factorised DCT ([`fdct`]): `1` and `√2 · cos(k π / 16)`.
const AAN_SCALE: [f64; 8] = [
    1.0,
    1.387_039_845,
    1.306_562_965,
    1.175_875_602,
    1.0,
    0.785_694_958,
    0.541_196_100,
    0.275_899_379,
];

/// `cos(π / 4)`.
const C4: f32 = std::f64::consts::FRAC_1_SQRT_2 as f32;
/// `cos(3π / 8)`.
const C6: f32 = 0.382_683_432_365_089_8_f64 as f32;
/// `cos(π / 8) − cos(3π / 8)`, times √2 (the rotation of the odd part).
const C2_MINUS_C6: f32 = 0.541_196_100_146_197_f64 as f32;
/// `cos(π / 8) + cos(3π / 8)`, times √2.
const C2_PLUS_C6: f32 = 1.306_562_964_876_377_f64 as f32;

/// The Huffman codes of one table: `(code, length)` per symbol, length 0 for a symbol the
/// table lacks.
struct Huffman {
    codes: [(u16, u8); 256],
}

impl Huffman {
    /// The canonical codes of a table given as code counts per length 1 to 16 and the symbols
    /// in code order (T.81 annex C).
    fn new(counts: &[u8; 16], symbols: &[u8]) -> Self {
        let mut codes = [(0, 0); 256];
        let mut code = 0_u16;
        let mut next = symbols.iter();
        for (length, &count) in (1_u8..).zip(counts) {
            for _ in 0..count {
                let symbol = next.next().expect("the counts add up to the symbols");
                codes[usize::from(*symbol)] = (code, length);
                code += 1;
            }
            code <<= 1;
        }
        Self { codes }
    }
}

/// Quantisation and coding of one kind of component (luminance or chrominance).
struct Coding {
    /// The quantiser per natural index, 1 to 255.
    quant: [u8; 64],
    /// What multiplies the output of [`fdct`] to give the quantised value:
    /// `1 / (quantiser · 8 · s(row) · s(column))`.
    scale: [f32; 64],
    dc: Huffman,
    ac: Huffman,
}

impl Coding {
    fn new(base: &[u8; 64], quality: u8, dc: Huffman, ac: Huffman) -> Self {
        let quality = u32::from(quality.clamp(1, 100));
        // The IJG library's scaling: 50 keeps the tables of annex K, 100 makes every entry 1.
        let percent = if quality < 50 {
            5000 / quality
        } else {
            200 - 2 * quality
        };
        let quant = base.map(|value| ((u32::from(value) * percent + 50) / 100).clamp(1, 255) as u8);
        let mut scale = [0.0; 64];
        for (index, value) in scale.iter_mut().enumerate() {
            let divisor =
                f64::from(quant[index]) * 8.0 * AAN_SCALE[index / 8] * AAN_SCALE[index % 8];
            *value = (1.0 / divisor) as f32;
        }
        Self {
            quant,
            scale,
            dc,
            ac,
        }
    }
}

/// The tables of a file: luminance first, chrominance second.
struct Tables {
    luma: Coding,
    chroma: Coding,
}

impl Tables {
    fn new(quality: u8) -> Self {
        Self {
            luma: Coding::new(
                &LUMA_QUANT,
                quality,
                Huffman::new(&DC_LUMA_COUNTS, &DC_SYMBOLS),
                Huffman::new(&AC_LUMA_COUNTS, &AC_LUMA_SYMBOLS),
            ),
            chroma: Coding::new(
                &CHROMA_QUANT,
                quality,
                Huffman::new(&DC_CHROMA_COUNTS, &DC_SYMBOLS),
                Huffman::new(&AC_CHROMA_COUNTS, &AC_CHROMA_SYMBOLS),
            ),
        }
    }
}

/// The three planes of an image, level-shifted (sample − 128) and padded to whole minimum
/// coded units by repeating the last column and row, the chroma planes at half the
/// resolution.
struct Planes {
    /// Padded width of the luminance plane (a multiple of [`MCU`]).
    width: usize,
    /// Padded height of the luminance plane.
    height: usize,
    /// Width of the chroma planes: half [`Self::width`].
    chroma_width: usize,
    y: Vec<f32>,
    cb: Vec<f32>,
    cr: Vec<f32>,
}

impl Planes {
    fn new(width: usize, height: usize, pixels: &[u8]) -> Self {
        let padded_width = width.div_ceil(MCU) * MCU;
        let padded_height = height.div_ceil(MCU) * MCU;
        let area = padded_width * padded_height;
        let (mut y, mut cb, mut cr) = (vec![0.0; area], vec![0.0; area], vec![0.0; area]);
        for row in 0..padded_height {
            let source = &pixels[row.min(height - 1) * width * 4..][..width * 4];
            let start = row * padded_width;
            for column in 0..padded_width {
                let pixel = &source[column.min(width - 1) * 4..][..3];
                let (r, g, b) = (
                    f32::from(pixel[0]),
                    f32::from(pixel[1]),
                    f32::from(pixel[2]),
                );
                // JFIF's conversion; the chroma offset of 128 and the level shift cancel.
                y[start + column] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                cb[start + column] = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                cr[start + column] = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
            }
        }
        cb = halve(&cb, padded_width, padded_height);
        cr = halve(&cr, padded_width, padded_height);
        Self {
            width: padded_width,
            height: padded_height,
            chroma_width: padded_width / 2,
            y,
            cb,
            cr,
        }
    }
}

/// A plane of even `width` and `height` at half the resolution: each sample the mean of its
/// 2 × 2 pixels (centred between them, as JFIF sites the chroma samples).
fn halve(plane: &[f32], width: usize, height: usize) -> Vec<f32> {
    let half = width / 2;
    let mut out = Vec::with_capacity(half * (height / 2));
    for pair in plane.chunks_exact(2 * width) {
        let (upper, lower) = pair.split_at(width);
        out.extend(
            upper
                .as_chunks::<2>()
                .0
                .iter()
                .zip(lower.as_chunks::<2>().0)
                .map(|(a, b)| 0.25 * ((a[0] + a[1]) + (b[0] + b[1]))),
        );
    }
    out
}

/// The 8 × 8 block of `plane` (rows of `stride` samples) whose top left sample is `(x, y)`.
fn block_at(plane: &[f32], stride: usize, x: usize, y: usize) -> [f32; 64] {
    let mut block = [0.0; 64];
    for (row, target) in block.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let start = (y + row) * stride + x;
        target.copy_from_slice(&plane[start..start + 8]);
    }
    block
}

/// The unnormalised 8-point DCT of the row or column `d` by the factorisation of Arai, Agui and
/// Nakajima (5 multiplications), as in the IJG library's float DCT; [`fdct`] states the scale
/// of the two-dimensional result.
fn aan(d: [f32; 8]) -> [f32; 8] {
    let tmp0 = d[0] + d[7];
    let tmp7 = d[0] - d[7];
    let tmp1 = d[1] + d[6];
    let tmp6 = d[1] - d[6];
    let tmp2 = d[2] + d[5];
    let tmp5 = d[2] - d[5];
    let tmp3 = d[3] + d[4];
    let tmp4 = d[3] - d[4];
    let mut out = [0.0; 8];
    // Even part.
    let tmp10 = tmp0 + tmp3;
    let tmp13 = tmp0 - tmp3;
    let tmp11 = tmp1 + tmp2;
    let tmp12 = tmp1 - tmp2;
    out[0] = tmp10 + tmp11;
    out[4] = tmp10 - tmp11;
    let z1 = (tmp12 + tmp13) * C4;
    out[2] = tmp13 + z1;
    out[6] = tmp13 - z1;
    // Odd part.
    let tmp10 = tmp4 + tmp5;
    let tmp11 = tmp5 + tmp6;
    let tmp12 = tmp6 + tmp7;
    let z5 = (tmp10 - tmp12) * C6;
    let z2 = C2_MINUS_C6 * tmp10 + z5;
    let z4 = C2_PLUS_C6 * tmp12 + z5;
    let z3 = tmp11 * C4;
    let z11 = tmp7 + z3;
    let z13 = tmp7 - z3;
    out[5] = z13 + z2;
    out[3] = z13 - z2;
    out[1] = z11 + z4;
    out[7] = z11 - z4;
    out
}

/// The forward DCT of `block` (row-major samples) in place: rows, then columns of [`aan`].
/// Coefficient `(v, u)` (vertical frequency `v`, horizontal `u`, at index `8 v + u`) comes out
/// as `8 · s(v) · s(u)` times its value under T.81 A.3.3, `s` being [`AAN_SCALE`]; the
/// quantisation scale of [`Coding`] takes that factor out again.
fn fdct(block: &mut [f32; 64]) {
    for row in block.as_chunks_mut::<8>().0 {
        *row = aan(*row);
    }
    for column in 0..8 {
        let line = aan(std::array::from_fn(|row| block[row * 8 + column]));
        for (row, value) in line.into_iter().enumerate() {
            block[row * 8 + column] = value;
        }
    }
}

/// Bits of the magnitude of `value`: its size category (T.81 F.1.2.1).
fn size_of(value: i32) -> u32 {
    32 - value.unsigned_abs().leading_zeros()
}

/// The `size` low bits that follow a category: the value itself when positive, `value − 1` in
/// two's complement when negative.
fn magnitude_bits(value: i32, size: u32) -> u32 {
    if value < 0 {
        (value - 1).cast_unsigned() & ((1 << size) - 1)
    } else {
        value.cast_unsigned()
    }
}

/// The entropy-coded segment as it grows: bits most significant first, a `0x00` after every
/// `0xFF` byte (T.81 F.1.2.3).
struct BitWriter {
    bytes: Vec<u8>,
    /// Pending bits, the newest in the low end.
    pending: u32,
    /// How many: fewer than 8 between calls.
    count: u32,
}

impl BitWriter {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            pending: 0,
            count: 0,
        }
    }

    /// Appends the `length` (at most 16) low bits of `value`.
    fn put(&mut self, value: u32, length: u32) {
        debug_assert!(length <= 16, "{length} bits at once");
        self.pending = (self.pending << length) | (value & ((1 << length) - 1));
        self.count += length;
        while self.count >= 8 {
            self.count -= 8;
            let byte = (self.pending >> self.count) as u8;
            self.bytes.push(byte);
            if byte == 0xFF {
                self.bytes.push(0x00);
            }
        }
        self.pending &= (1 << self.count) - 1;
    }

    /// Appends the code of `symbol` in `table`.
    fn code(&mut self, table: &Huffman, symbol: usize) {
        let (code, length) = table.codes[symbol];
        debug_assert!(length > 0, "symbol {symbol:#04x} has no code");
        self.put(u32::from(code), u32::from(length));
    }

    /// The bytes, the last one padded with 1 bits (T.81 F.1.2.3).
    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            let fill = 8 - self.count;
            self.put((1 << fill) - 1, fill);
        }
        self.bytes
    }
}

/// Transforms, quantises and codes one block of samples; `predictor` is the component's last
/// DC value.
fn encode_block(bits: &mut BitWriter, mut block: [f32; 64], coding: &Coding, predictor: &mut i32) {
    fdct(&mut block);
    let quantised: [i32; 64] =
        std::array::from_fn(|k| (block[ZIGZAG[k]] * coding.scale[ZIGZAG[k]]).round() as i32);
    // A DC value lies in −1024..=1016 and an AC value in −1023..=1023 for 8-bit samples; the
    // clamps keep every size within the tables (11 for DC differences, 10 for AC values).
    let dc = quantised[0].clamp(-1024, 1023);
    let difference = dc - *predictor;
    *predictor = dc;
    let size = size_of(difference);
    bits.code(&coding.dc, size as usize);
    bits.put(magnitude_bits(difference, size), size);
    let mut run = 0;
    for &value in &quantised[1..] {
        let value = value.clamp(-1023, 1023);
        if value == 0 {
            run += 1;
            continue;
        }
        while run >= 16 {
            bits.code(&coding.ac, ZERO_RUN);
            run -= 16;
        }
        let size = size_of(value);
        bits.code(&coding.ac, (run << 4) | size as usize);
        bits.put(magnitude_bits(value, size), size);
        run = 0;
    }
    if run > 0 {
        bits.code(&coding.ac, END_OF_BLOCK);
    }
}

/// The scan of all three components, interleaved MCU by MCU, appended to the headers in
/// `bits`.
fn encode_scan(mut bits: BitWriter, planes: &Planes, tables: &Tables) -> Vec<u8> {
    let mut predictors = [0_i32; 3];
    for top in (0..planes.height).step_by(MCU) {
        for left in (0..planes.width).step_by(MCU) {
            // The four luminance blocks of the unit, left to right, top to bottom (T.81 A.2.3).
            for (dx, dy) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
                let block = block_at(&planes.y, planes.width, left + dx, top + dy);
                encode_block(&mut bits, block, &tables.luma, &mut predictors[0]);
            }
            let (x, y) = (left / 2, top / 2);
            let cb = block_at(&planes.cb, planes.chroma_width, x, y);
            encode_block(&mut bits, cb, &tables.chroma, &mut predictors[1]);
            let cr = block_at(&planes.cr, planes.chroma_width, x, y);
            encode_block(&mut bits, cr, &tables.chroma, &mut predictors[2]);
        }
    }
    bits.finish()
}

/// Appends the marker segment `0xFF marker` with its length and `body`.
fn segment(bytes: &mut Vec<u8>, marker: u8, body: &[u8]) {
    let length = u16::try_from(body.len() + 2).expect("a marker segment is short");
    bytes.extend_from_slice(&[0xFF, marker]);
    bytes.extend_from_slice(&length.to_be_bytes());
    bytes.extend_from_slice(body);
}

/// SOI, the JFIF header, the tables, the frame header and the scan header.
fn write_headers(bytes: &mut Vec<u8>, width: u16, height: u16, tables: &Tables) {
    bytes.extend_from_slice(&[0xFF, 0xD8]);
    // JFIF 1.02, no units (pixel aspect 1:1), no thumbnail.
    segment(bytes, 0xE0, b"JFIF\0\x01\x02\x00\x00\x01\x00\x01\x00\x00");
    let mut quant = Vec::with_capacity(2 * 65);
    for (id, coding) in [(0, &tables.luma), (1, &tables.chroma)] {
        // 8-bit entries; the table in zigzag order.
        quant.push(id);
        quant.extend(ZIGZAG.iter().map(|&natural| coding.quant[natural]));
    }
    segment(bytes, 0xDB, &quant);
    let [h1, h0] = height.to_be_bytes();
    let [w1, w0] = width.to_be_bytes();
    // Baseline frame of 8-bit samples: Y sampled 2 × 2 per unit with table 0, Cb and Cr once
    // with table 1.
    let components = [1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1];
    let mut frame = vec![8, h1, h0, w1, w0, 3];
    frame.extend_from_slice(&components);
    segment(bytes, 0xC0, &frame);
    let mut huffman = Vec::with_capacity(4 * 17 + 2 * 12 + 2 * 162);
    for (class_and_id, counts, symbols) in [
        (0x00, &DC_LUMA_COUNTS, &DC_SYMBOLS[..]),
        (0x10, &AC_LUMA_COUNTS, &AC_LUMA_SYMBOLS[..]),
        (0x01, &DC_CHROMA_COUNTS, &DC_SYMBOLS[..]),
        (0x11, &AC_CHROMA_COUNTS, &AC_CHROMA_SYMBOLS[..]),
    ] {
        huffman.push(class_and_id);
        huffman.extend_from_slice(counts);
        huffman.extend_from_slice(symbols);
    }
    segment(bytes, 0xC4, &huffman);
    // One scan of the three components: Y with DC and AC table 0, Cb and Cr with tables 1;
    // spectral selection 0 to 63, no successive approximation.
    segment(bytes, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// A small deterministic generator for test data.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as u32
        }
    }

    /// `C(k)` of T.81 A.3.3.
    fn c(k: usize) -> f64 {
        if k == 0 {
            std::f64::consts::FRAC_1_SQRT_2
        } else {
            1.0
        }
    }

    /// The forward DCT of T.81 A.3.3 as written there: `S(v, u)` at index `8 v + u`.
    fn reference_fdct(samples: &[f64; 64]) -> [f64; 64] {
        let pi = std::f64::consts::PI;
        std::array::from_fn(|index| {
            let (v, u) = (index / 8, index % 8);
            let mut sum = 0.0;
            for y in 0..8 {
                for x in 0..8 {
                    sum += samples[y * 8 + x]
                        * ((2 * x + 1) as f64 * u as f64 * pi / 16.0).cos()
                        * ((2 * y + 1) as f64 * v as f64 * pi / 16.0).cos();
                }
            }
            0.25 * c(u) * c(v) * sum
        })
    }

    /// The inverse DCT of T.81 A.3.3 as written there.
    fn reference_idct(coefficients: &[f64; 64]) -> [f64; 64] {
        let pi = std::f64::consts::PI;
        std::array::from_fn(|index| {
            let (y, x) = (index / 8, index % 8);
            let mut sum = 0.0;
            for v in 0..8 {
                for u in 0..8 {
                    sum += c(u)
                        * c(v)
                        * coefficients[v * 8 + u]
                        * ((2 * x + 1) as f64 * u as f64 * pi / 16.0).cos()
                        * ((2 * y + 1) as f64 * v as f64 * pi / 16.0).cos();
                }
            }
            0.25 * sum
        })
    }

    #[test]
    fn the_factorised_dct_matches_the_definition() {
        let mut random = Lcg(7);
        for _ in 0..200 {
            let samples: [f64; 64] =
                std::array::from_fn(|_| f64::from(random.next() % 256) - 128.0);
            let expected = reference_fdct(&samples);
            let mut block = samples.map(|value| value as f32);
            fdct(&mut block);
            for (index, (&got, &want)) in block.iter().zip(&expected).enumerate() {
                let got = f64::from(got) / (8.0 * AAN_SCALE[index / 8] * AAN_SCALE[index % 8]);
                assert!(
                    (got - want).abs() < 2e-3,
                    "coefficient {index}: {got} instead of {want}"
                );
            }
        }
        // The scale factors are what the factorisation assumes.
        for (k, &scale) in AAN_SCALE.iter().enumerate().skip(1) {
            let exact = std::f64::consts::SQRT_2 * (k as f64 * std::f64::consts::PI / 16.0).cos();
            assert!((scale - exact).abs() < 1e-8, "{k}: {scale} vs {exact}");
        }
    }

    #[test]
    fn the_zigzag_walks_the_anti_diagonals() {
        let mut order = Vec::new();
        for sum in 0..15_usize {
            let cells: Vec<usize> = (0..8)
                .filter(|&row| sum >= row && sum - row < 8)
                .map(|row| row * 8 + (sum - row))
                .collect();
            // Even diagonals run up and to the right, odd ones down and to the left.
            if sum % 2 == 0 {
                order.extend(cells.into_iter().rev());
            } else {
                order.extend(cells);
            }
        }
        assert_eq!(order, ZIGZAG);
    }

    #[test]
    fn the_huffman_codes_are_those_of_annex_k() {
        let dc = Huffman::new(&DC_LUMA_COUNTS, &DC_SYMBOLS);
        // Table K.3.
        assert_eq!(dc.codes[0], (0b00, 2));
        assert_eq!(dc.codes[1], (0b010, 3));
        assert_eq!(dc.codes[5], (0b110, 3));
        assert_eq!(dc.codes[6], (0b1110, 4));
        assert_eq!(dc.codes[11], (0b1_1111_1110, 9));
        let dc = Huffman::new(&DC_CHROMA_COUNTS, &DC_SYMBOLS);
        // Table K.4.
        assert_eq!(dc.codes[0], (0b00, 2));
        assert_eq!(dc.codes[3], (0b110, 3));
        assert_eq!(dc.codes[11], (0b111_1111_1110, 11));
        let ac = Huffman::new(&AC_LUMA_COUNTS, &AC_LUMA_SYMBOLS);
        // Table K.5: EOB, ZRL, 0/1, 1/1 and the longest codes.
        assert_eq!(ac.codes[END_OF_BLOCK], (0b1010, 4));
        assert_eq!(ac.codes[ZERO_RUN], (0b111_1111_1001, 11));
        assert_eq!(ac.codes[0x01], (0b00, 2));
        assert_eq!(ac.codes[0x11], (0b1100, 4));
        assert_eq!(ac.codes[0xFA], (0xFFFE, 16));
        let ac = Huffman::new(&AC_CHROMA_COUNTS, &AC_CHROMA_SYMBOLS);
        // Table K.6.
        assert_eq!(ac.codes[END_OF_BLOCK], (0b00, 2));
        assert_eq!(ac.codes[ZERO_RUN], (0b11_1111_1010, 10));
        // Every symbol a baseline encoder emits has a code in all four tables.
        for table in [
            Huffman::new(&AC_LUMA_COUNTS, &AC_LUMA_SYMBOLS),
            Huffman::new(&AC_CHROMA_COUNTS, &AC_CHROMA_SYMBOLS),
        ] {
            for run in 0..16 {
                for size in 1..=10 {
                    assert!(table.codes[(run << 4) | size].1 > 0, "{run}/{size}");
                }
            }
        }
        for table in [
            Huffman::new(&DC_LUMA_COUNTS, &DC_SYMBOLS),
            Huffman::new(&DC_CHROMA_COUNTS, &DC_SYMBOLS),
        ] {
            assert!((0..=11).all(|size| table.codes[size].1 > 0));
        }
    }

    #[test]
    fn values_are_coded_by_size_and_bits() {
        assert_eq!(size_of(0), 0);
        assert_eq!(size_of(1), 1);
        assert_eq!(size_of(-1), 1);
        assert_eq!(size_of(-3), 2);
        assert_eq!(size_of(1023), 10);
        assert_eq!(size_of(-2047), 11);
        assert_eq!(magnitude_bits(3, 2), 0b11);
        assert_eq!(magnitude_bits(-3, 2), 0b00);
        assert_eq!(magnitude_bits(-2, 2), 0b01);
        assert_eq!(magnitude_bits(-1, 1), 0b0);
        assert_eq!(magnitude_bits(-1023, 10), 0);
    }

    #[test]
    fn bytes_are_stuffed_and_the_last_one_padded() {
        let mut bits = BitWriter::new(Vec::new());
        bits.put(0xFF, 8);
        bits.put(0b101, 3);
        assert_eq!(bits.finish(), [0xFF, 0x00, 0b1011_1111]);
        let mut bits = BitWriter::new(vec![0xAB]);
        bits.put(0x7FFF, 15);
        bits.put(0b1, 1);
        bits.put(0, 0);
        assert_eq!(bits.finish(), [0xAB, 0xFF, 0x00, 0xFF, 0x00]);
    }

    #[test]
    fn the_quality_scales_the_tables_like_the_ijg_library() {
        let at = |quality| Tables::new(quality).luma.quant;
        assert_eq!(at(50), LUMA_QUANT);
        assert!(at(100).iter().all(|&value| value == 1));
        // 92: 16 % of annex K, rounded.
        assert_eq!(at(92)[0], 3);
        assert_eq!(at(92)[63], 16);
        // 10: five times annex K, at most 255.
        assert_eq!(at(10)[0], 80);
        assert_eq!(at(10)[63], 255);
        assert_eq!(at(0), at(1));
    }

    /// The segments of a file before its scan: `(marker, body)`, and where the scan starts.
    fn segments(bytes: &[u8]) -> (Vec<(u8, &[u8])>, usize) {
        assert_eq!(&bytes[..2], [0xFF, 0xD8], "SOI");
        let mut found = Vec::new();
        let mut at = 2;
        loop {
            assert_eq!(bytes[at], 0xFF, "a marker at {at}");
            let marker = bytes[at + 1];
            let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            found.push((marker, &bytes[at + 4..at + 2 + length]));
            at += 2 + length;
            if marker == 0xDA {
                return (found, at);
            }
        }
    }

    /// A baseline decoder for the tests. It reads the tables, the frame header and the scan
    /// header from the file (not from this module's constants), samples the chroma planes
    /// nearest-neighbour and uses the inverse DCT of the definition. Returns the size and the
    /// RGB values, unrounded.
    fn decode(bytes: &[u8]) -> (usize, usize, Vec<[f64; 3]>) {
        let (found, scan_start) = segments(bytes);
        let mut quant = [[0.0_f64; 64]; 4];
        let mut huffman: HashMap<u8, HashMap<(u8, u16), u8>> = HashMap::new();
        let mut size = (0, 0);
        // (id, horizontal and vertical sampling, quantisation table)
        let mut components: Vec<(u8, usize, usize, usize)> = Vec::new();
        let mut selectors: Vec<(u8, u8, u8)> = Vec::new();
        for (marker, body) in found {
            match marker {
                0xDB => {
                    for table in body.as_chunks::<65>().0 {
                        assert_eq!(table[0] >> 4, 0, "8-bit tables");
                        for (k, &value) in table[1..].iter().enumerate() {
                            quant[usize::from(table[0] & 15)][ZIGZAG[k]] = f64::from(value);
                        }
                    }
                }
                0xC4 => {
                    let mut at = 0;
                    while at < body.len() {
                        let class_and_id = body[at];
                        let counts = &body[at + 1..at + 17];
                        let total: usize = counts.iter().map(|&count| usize::from(count)).sum();
                        let symbols = &body[at + 17..at + 17 + total];
                        let mut codes = HashMap::new();
                        let mut code = 0_u16;
                        let mut next = symbols.iter();
                        for (length, &count) in (1_u8..).zip(counts) {
                            for _ in 0..count {
                                codes.insert((length, code), *next.next().expect("a symbol"));
                                code += 1;
                            }
                            code <<= 1;
                        }
                        huffman.insert(class_and_id, codes);
                        at += 17 + total;
                    }
                }
                0xC0 => {
                    assert_eq!(body[0], 8, "8-bit samples");
                    size = (
                        usize::from(u16::from_be_bytes([body[3], body[4]])),
                        usize::from(u16::from_be_bytes([body[1], body[2]])),
                    );
                    for part in body[6..].as_chunks::<3>().0 {
                        components.push((
                            part[0],
                            usize::from(part[1] >> 4),
                            usize::from(part[1] & 15),
                            usize::from(part[2]),
                        ));
                    }
                }
                0xDA => {
                    for part in body[1..1 + 2 * usize::from(body[0])].as_chunks::<2>().0 {
                        selectors.push((part[0], part[1] >> 4, part[1] & 15));
                    }
                }
                _ => {}
            }
        }
        let (width, height) = size;
        let max_h = components.iter().map(|c| c.1).max().expect("components");
        let max_v = components.iter().map(|c| c.2).max().expect("components");
        let units_x = width.div_ceil(8 * max_h);
        let units_y = height.div_ceil(8 * max_v);
        let mut reader = BitReader {
            data: bytes,
            at: scan_start,
            byte: 0,
            left: 0,
        };
        let mut planes: Vec<Vec<f64>> = components
            .iter()
            .map(|c| vec![0.0; units_x * c.1 * 8 * units_y * c.2 * 8])
            .collect();
        let mut predictors = vec![0_i32; components.len()];
        for unit_y in 0..units_y {
            for unit_x in 0..units_x {
                for (index, &(id, h, v, tq)) in components.iter().enumerate() {
                    let &(_, dc_id, ac_id) = selectors
                        .iter()
                        .find(|selector| selector.0 == id)
                        .expect("the component is in the scan");
                    let dc_table = &huffman[&dc_id];
                    let ac_table = &huffman[&(0x10 | ac_id)];
                    let stride = units_x * h * 8;
                    for by in 0..v {
                        for bx in 0..h {
                            let mut coefficients = [0.0; 64];
                            let size = u32::from(reader.symbol(dc_table));
                            predictors[index] += extend(reader.bits(size), size);
                            coefficients[0] = f64::from(predictors[index]) * quant[tq][0];
                            let mut k = 1;
                            while k < 64 {
                                let symbol = reader.symbol(ac_table);
                                let (run, size) = (usize::from(symbol >> 4), symbol & 15);
                                if size == 0 {
                                    if run == 15 {
                                        k += 16;
                                        continue;
                                    }
                                    break;
                                }
                                k += run;
                                let value = extend(reader.bits(u32::from(size)), u32::from(size));
                                coefficients[ZIGZAG[k]] = f64::from(value) * quant[tq][ZIGZAG[k]];
                                k += 1;
                            }
                            let samples = reference_idct(&coefficients);
                            let x0 = (unit_x * h + bx) * 8;
                            let y0 = (unit_y * v + by) * 8;
                            for (i, sample) in samples.iter().enumerate() {
                                planes[index][(y0 + i / 8) * stride + x0 + i % 8] = sample + 128.0;
                            }
                        }
                    }
                }
            }
        }
        let mut rgb = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let sample = |index: usize| {
                    let (_, h, v, _) = components[index];
                    let stride = units_x * h * 8;
                    planes[index][(y * v / max_v) * stride + x * h / max_h]
                };
                let (luma, cb, cr) = (sample(0), sample(1) - 128.0, sample(2) - 128.0);
                rgb.push([
                    luma + 1.402 * cr,
                    luma - 0.344_136 * cb - 0.714_136 * cr,
                    luma + 1.772 * cb,
                ]);
            }
        }
        (width, height, rgb)
    }

    /// `bits` received after a category `size` as the value they code (T.81 F.2.2.1).
    fn extend(bits: u32, size: u32) -> i32 {
        if size == 0 {
            return 0;
        }
        let value = bits.cast_signed();
        if value < 1 << (size - 1) {
            value - (1 << size) + 1
        } else {
            value
        }
    }

    /// Reads the entropy-coded segment bit by bit, dropping the stuffed zero bytes.
    struct BitReader<'a> {
        data: &'a [u8],
        at: usize,
        byte: u32,
        left: u32,
    }

    impl BitReader<'_> {
        fn bit(&mut self) -> u32 {
            if self.left == 0 {
                let byte = self.data[self.at];
                self.at += 1;
                if byte == 0xFF {
                    assert_eq!(self.data[self.at], 0x00, "a stuffed zero after 0xFF");
                    self.at += 1;
                }
                self.byte = u32::from(byte);
                self.left = 8;
            }
            self.left -= 1;
            (self.byte >> self.left) & 1
        }

        fn bits(&mut self, count: u32) -> u32 {
            (0..count).fold(0, |value, _| (value << 1) | self.bit())
        }

        fn symbol(&mut self, table: &HashMap<(u8, u16), u8>) -> u8 {
            let mut code = 0_u16;
            for length in 1..=16 {
                code = (code << 1) | self.bit() as u16;
                if let Some(&symbol) = table.get(&(length, code)) {
                    return symbol;
                }
            }
            panic!("no code matches at byte {}", self.at);
        }
    }

    /// A test image of `width` x `height`: smooth gradients with a hard-edged red square whose
    /// sides lie on even coordinates, so that halved chroma loses nothing at its edges (a 2 × 2
    /// chroma sample across a saturated edge is the mix of both sides in any 4:2:0 file).
    fn picture(width: u32, height: u32) -> Vec<u8> {
        let mut pixels = Vec::new();
        let even = |value: u32| value / 2 * 2;
        for y in 0..height {
            for x in 0..width {
                let inside = (even(width / 4)..even(width / 2)).contains(&x)
                    && (even(height / 4)..even(height / 2)).contains(&y);
                let (r, g, b) = if inside {
                    (230, 40, 60)
                } else {
                    (40 + 4 * x, 200 - 3 * y, 90 + 2 * (x + y))
                };
                pixels.extend_from_slice(&[
                    r.min(255) as u8,
                    g.min(255) as u8,
                    b.min(255) as u8,
                    255,
                ]);
            }
        }
        pixels
    }

    /// Peak signal-to-noise ratio (dB) of `pairs` of decoded and original values (0 to 255).
    fn psnr(pairs: impl Iterator<Item = (f64, f64)>) -> f64 {
        let (mut squared, mut count) = (0.0, 0.0);
        for (got, original) in pairs {
            let error = got.clamp(0.0, 255.0) - original;
            squared += error * error;
            count += 1.0;
        }
        10.0 * (255.0 * 255.0 / (squared / count)).log10()
    }

    /// PSNR of the decoded RGB values against the RGBA input.
    fn rgb_psnr(input: &[u8], decoded: &[[f64; 3]]) -> f64 {
        psnr(
            input
                .as_chunks::<4>()
                .0
                .iter()
                .zip(decoded)
                .flat_map(|(pixel, got)| (0..3).map(|c| (got[c], f64::from(pixel[c])))),
        )
    }

    /// PSNR of the luminance alone, the plane that is not subsampled: JFIF's luma of the
    /// decoded RGB values is the decoded luma, the conversions being each other's inverse.
    fn luma_psnr(input: &[u8], decoded: &[[f64; 3]]) -> f64 {
        let luma = |r: f64, g: f64, b: f64| 0.299 * r + 0.587 * g + 0.114 * b;
        psnr(
            input
                .as_chunks::<4>()
                .0
                .iter()
                .zip(decoded)
                .map(|(pixel, got)| {
                    let [r, g, b, _] = pixel.map(f64::from);
                    (luma(got[0], got[1], got[2]), luma(r, g, b))
                }),
        )
    }

    #[test]
    fn files_decode_to_the_image_they_were_made_of() {
        // Sides that are no multiple of a unit, so that the padding is decoded and cut too.
        let (width, height) = (45, 29);
        let pixels = picture(width, height);
        // (quality, RGB at least, luma at least); measured on 29.11.2026: 92 → 36.7 dB RGB,
        // 50 → 26.3 dB RGB.
        let cases = [
            (100, 40.0, 55.0),
            (95, 37.0, 45.0),
            (92, 35.0, 43.0),
            (50, 25.0, 33.0),
        ];
        let measured: Vec<(f64, f64)> = cases
            .iter()
            .map(|&(quality, _, _)| {
                let file = encode_rgba(width, height, &pixels, quality).expect("encodes");
                let (w, h, decoded) = decode(&file);
                assert_eq!((w, h), (width as usize, height as usize));
                (rgb_psnr(&pixels, &decoded), luma_psnr(&pixels, &decoded))
            })
            .collect();
        for (&(quality, rgb, luma), &(got_rgb, got_luma)) in cases.iter().zip(&measured) {
            assert!(
                got_rgb > rgb && got_luma > luma,
                "quality {quality}: {got_rgb:.1} dB RGB, {got_luma:.1} dB luma (all: \
                 {measured:.1?})"
            );
        }
        // Noise decodes too: every coefficient size and long runs occur. Its chroma does not
        // survive the halving, its luma does.
        let mut random = Lcg(3);
        let noise: Vec<u8> = (0..64 * 48 * 4).map(|_| random.next() as u8).collect();
        let file = encode_rgba(64, 48, &noise, 100).expect("encodes");
        let (_, _, decoded) = decode(&file);
        let noise_db = luma_psnr(&noise, &decoded);
        assert!(noise_db > 45.0, "{noise_db:.1} dB");
        // A flat image is its headers (about 610 bytes) and 4 bytes per unit: DC difference 0
        // and an end of block in each of its six blocks.
        let flat = [128_u8, 128, 128, 255].repeat(256 * 256);
        let file = encode_rgba(256, 256, &flat, 92).expect("encodes");
        assert!(file.len() < 610 + 256 * 4 + 16, "{} bytes", file.len());
    }

    #[test]
    fn the_headers_name_the_size_and_the_sampling() {
        let pixels = picture(70, 33);
        let file = encode_rgba(70, 33, &pixels, 92).expect("encodes");
        let (found, scan_start) = segments(&file);
        let markers: Vec<u8> = found.iter().map(|(marker, _)| *marker).collect();
        assert_eq!(markers, [0xE0, 0xDB, 0xC0, 0xC4, 0xDA]);
        assert!(found[0].1.starts_with(b"JFIF\0"));
        assert_eq!(found[1].1.len(), 130);
        assert_eq!(
            found[2].1,
            [8, 0, 33, 0, 70, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]
        );
        assert_eq!(found[3].1.len(), 416);
        assert_eq!(found[4].1, [3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
        assert_eq!(&file[file.len() - 2..], [0xFF, 0xD9], "EOI");
        // Inside the scan every 0xFF is a stuffed one.
        let scan = &file[scan_start..file.len() - 2];
        for (at, pair) in scan.windows(2).enumerate() {
            if pair[0] == 0xFF {
                assert_eq!(pair[1], 0x00, "a marker inside the scan at {at}");
            }
        }
        assert_ne!(scan.last(), Some(&0xFF));
    }

    #[test]
    fn bad_sizes_are_errors() {
        assert!(encode_rgba(0, 1, &[], 90).is_err());
        assert!(encode_rgba(70_000, 1, &[0; 280_000], 90).is_err());
        assert!(encode_rgba(2, 2, &[0; 15], 90).is_err());
        assert!(encode_rgba(1, 1, &[1, 2, 3, 4], 90).is_ok());
    }
}
