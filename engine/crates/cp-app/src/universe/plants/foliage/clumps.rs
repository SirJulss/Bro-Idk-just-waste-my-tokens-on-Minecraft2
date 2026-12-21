//! Painted foliage. The base of each cutout sits at the centre of its bottom edge.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // The concept study keeps the earlier strokes.
pub(super) enum Kind {
    Birch,
    Oak,
    Spruce,
}

impl Kind {
    pub(super) fn pick<T>(self, birch: T, oak: T, spruce: T) -> T {
        match self {
            Self::Birch => birch,
            Self::Oak => oak,
            Self::Spruce => spruce,
        }
    }
}
use cp_core::{hash::Rng, math::Vec2};
use std::f32::consts::TAU;

const SIZE: usize = 256;

/// Four single-channel masks. Zero is transparent, 200 is the local base colour.
pub(super) struct Atlas {
    pub(super) tiles: [Box<[u8]>; 4],
}

impl Atlas {
    /// Grow four stable variations for all trees of a species.
    #[allow(dead_code)] // The concept study keeps the earlier strokes.
    pub(super) fn new(kind: Kind) -> Self {
        Self {
            tiles: std::array::from_fn(|i| paint(kind, Rng::new(735 + i as u64, 8))),
        }
    }

    /// Hard cut and local paint value for a tile in 0..4 and unit texture coordinates.
    #[allow(dead_code)] // Point sampling is used by the software study.
    pub(super) fn sample(&self, index: usize, uv: Vec2) -> Option<f32> {
        if uv.min_element() < 0. || uv.max_element() > 1. {
            return None;
        }
        let texel = |x: f32| ((x * SIZE as f32) as usize).min(SIZE - 1);
        let value = self.tiles[index][texel(uv.y) * SIZE + texel(uv.x)];
        (value != 0).then_some(f32::from(value) / 200.)
    }
}

// Each side stroke starts in the central wash. The shorter marks start inside
// their parent stroke so the fringe can break up without leaving isolated ink.
fn paint(kind: Kind, mut rng: Rng) -> Box<[u8]> {
    let mut tile = vec![0; SIZE * SIZE];
    dab(&mut tile, Vec2::new(0.5, 0.46), Vec2::Y * 0.46, 0.226, 0.94);
    let phase = rng.f32() * TAU;
    let count = kind.pick(17, 12, 16);
    for i in 0..count {
        let angle = phase + TAU * (i as f32 + 0.22 * rng.f32()) / count as f32;
        let dir = Vec2::from_angle(angle);
        let span = 0.88 + 0.12 * rng.f32();
        let mut start = Vec2::splat(0.5) + dir * Vec2::new(0.125, 0.198);
        let mut end = Vec2::splat(0.5) + dir * Vec2::new(0.438, 0.45) * span;
        // Lift the birch tips and let the wider spruce sprays droop.
        start.y += kind.pick(-0.082, 0., 0.158) * dir.x * dir.x;
        end.y += kind.pick(0.038, 0., -0.08) * dir.x * dir.x;
        let axis = 0.5 * (end - start);
        let centre = start + axis;
        let width = kind.pick(0.085, 0.116, 0.093) * (0.8 + 0.35 * rng.f32());
        let side = Vec2::new(axis.y, -axis.x).normalize() * width;
        let value = 0.965 + 0.045 * dir.y + 0.035 * (angle * 3.).sin();
        dab(&mut tile, centre, axis, width, value);

        let bearing = axis.y.atan2(axis.x);
        for _ in 0..14 {
            let (s, c) = (rng.f32() * TAU).sin_cos();
            let pos = centre + 0.895 * c * axis + 0.90 * s * side;
            let angle = bearing + (rng.f32() - 0.5) * kind.pick(1.9, 1.8, 0.72);
            let length = kind.pick(0.05, 0.049, 0.062) * (0.7 + 0.51 * rng.f32());
            let width = kind.pick(0.019, 0.034, 0.021) * (0.8 + 0.4 * rng.f32());
            let tone = value + 0.15 * (rng.f32() - 0.32);
            dab(
                &mut tile,
                pos,
                Vec2::from_angle(angle) * length,
                width,
                tone,
            );
        }
    }
    tile.into_boxed_slice()
}

/// The outline of one painted leaf: card aspect, half width relative to
/// its length, and the depth of the rounded sinuses between lobes.
#[derive(Clone, Copy)]
pub(super) struct Blade {
    pub(super) aspect: f32,
    pub(super) slim: f32,
    pub(super) lobes: f32,
}

impl Blade {
    const fn plain(aspect: f32) -> Self {
        Self {
            aspect,
            slim: 0.52,
            lobes: 0.,
        }
    }
}

// One oval blade with a short tip and two planes meeting at the midrib.
// Work in units of tile height so the stroke also fits a rectangular card.
fn blade(tile: &mut [u8], base: Vec2, tip: Vec2, shape: Blade, value: f32) {
    let scale = Vec2::new(shape.aspect, 1.);
    let centre = (base + tip) * 0.5;
    let axis = (tip - base) * 0.5 * scale;
    let side = Vec2::new(axis.y, -axis.x) * shape.slim;
    let extent = (axis.abs() + side.abs()) / scale;
    let lo = ((centre - extent) * SIZE as f32).floor().as_ivec2();
    let hi = ((centre + extent) * SIZE as f32).ceil().as_ivec2();
    let along = scale * axis / axis.length_squared();
    let across = scale * side / side.length_squared();
    for y in lo.y..hi.y {
        for x in lo.x..hi.x {
            let d = (Vec2::new(x as f32, y as f32) + 0.5) / SIZE as f32 - centre;
            let u = d.dot(along);
            let v = d.dot(across);
            // A rounded base and oval cheeks with a short tapered tip.
            // Lobed leaves pinch in rounded bays along both margins.
            let oval = (1. - u * u).max(0.).sqrt();
            let bay = 0.5 - 0.5 * (u * 11.).cos();
            let width = oval
                * (1. - 0.08 * u)
                * (1. - 1.65 * (u - 0.78).max(0.))
                * (1. - shape.lobes * bay * bay);
            if v.abs() >= width {
                continue;
            }
            let tone = value + 0.095 * u + 0.05 * v.signum();
            // Surface sprays cross the tile edges. Rim blades fit inside.
            let col = x.rem_euclid(SIZE as i32) as usize;
            let row = y.rem_euclid(SIZE as i32) as usize;
            tile[row * SIZE + col] = (200. * tone.clamp(0.73, 1.25)).round() as u8;
        }
    }
}

// Three staggered pairs on one twig. The gaps between their tips stay
// open in the 32 px mip while the overlapping bases keep the heel solid.
fn birch_spray(ink: &mut [u8], rng: &mut Rng, lean: f32) {
    let pairs = [(0.17, 0.43, 0.20), (0.31, 0.455, 0.50), (0.44, 0.39, 0.81)];
    paired_spray(ink, rng, lean, &pairs, Blade::plain(1.1), [0.88, 0.97]);
}

// Staggered pairs and one terminal leaf on a short stem.
fn paired_spray(
    ink: &mut [u8],
    rng: &mut Rng,
    lean: f32,
    pairs: &[(f32, f32, f32)],
    shape: Blade,
    value: [f32; 2],
) {
    dab(ink, Vec2::new(0.5, 0.09), Vec2::Y * 0.09, 0.15, 0.8);
    dab(ink, Vec2::new(0.5, 0.29), Vec2::Y * 0.29, 0.055, 0.8);
    for side in [-1., 1.] {
        let lift = side * lean;
        for &(root, reach, height) in pairs {
            let base = Vec2::new(0.5 + 0.03 * side, root + 0.5 * lift);
            let tip = Vec2::new(0.5 + reach * side, height + lift);
            blade(ink, base, tip, shape, value[0] + 0.20 * rng.f32());
        }
    }
    let base = Vec2::new(0.5, 0.46);
    let tip = Vec2::new(0.5 - 2. * lean, 0.975);
    blade(ink, base, tip, shape, value[1] + 0.13 * rng.f32());
}

// Seven broad leaves with rounded lobes, fanned wider than the birch.
fn oak_spray(ink: &mut [u8], rng: &mut Rng, lean: f32) {
    let pairs = [(0.15, 0.42, 0.26), (0.29, 0.45, 0.56), (0.42, 0.37, 0.83)];
    let shape = Blade {
        aspect: 1.2,
        slim: 0.6,
        lobes: 0.3,
    };
    paired_spray(ink, rng, lean, &pairs, shape, [0.86, 0.95]);
}

// Four smaller pairs: the bush shows more and finer leaves per card.
fn bush_spray(ink: &mut [u8], rng: &mut Rng, lean: f32) {
    let pairs = [
        (0.14, 0.31, 0.17),
        (0.24, 0.36, 0.38),
        (0.34, 0.35, 0.60),
        (0.44, 0.28, 0.80),
    ];
    paired_spray(ink, rng, lean, &pairs, Blade::plain(1.05), [0.88, 0.97]);
}

// A hanging twig of thin needles swept towards its tip. The needles
// lighten towards the end of the spray, the fresh growth.
fn spruce_spray(ink: &mut [u8], rng: &mut Rng, lean: f32) {
    dab(ink, Vec2::new(0.5, 0.09), Vec2::Y * 0.09, 0.12, 0.8);
    dab(ink, Vec2::new(0.5, 0.5), Vec2::new(-lean, 0.44), 0.03, 0.8);
    let needle = Blade {
        aspect: 1.,
        slim: 0.15,
        lobes: 0.,
    };
    for k in 0..12 {
        let along = k as f32 / 11.;
        let y = 0.12 + 0.74 * along;
        let x = 0.5 - lean * (2. * along - 1.);
        let reach = 0.33 - 0.17 * along;
        let value = 0.82 + 0.30 * along;
        for side in [-1., 1.] {
            for fan in [0., 1.] {
                let base = Vec2::new(x, y);
                let tip = base + Vec2::new(side * reach * (1. - 0.35 * fan), 0.08 + 0.09 * fan);
                blade(ink, base, tip, needle, value + 0.06 * rng.f32());
            }
        }
    }
    let base = Vec2::new(0.5 + lean, 0.84);
    blade(ink, base, Vec2::new(0.5, 0.975), needle, 1.14);
}

// Five-petal blossoms on a short stem with two fresh leaves painted at
// the top of the range. The shader turns that band green.
fn cherry_spray(ink: &mut [u8], rng: &mut Rng, lean: f32) {
    dab(ink, Vec2::new(0.5, 0.09), Vec2::Y * 0.09, 0.15, 0.8);
    dab(ink, Vec2::new(0.5, 0.29), Vec2::Y * 0.29, 0.055, 0.8);
    let leaf = Blade::plain(1.1);
    for side in [-1., 1.] {
        let base = Vec2::new(0.5, 0.2);
        blade(
            ink,
            base,
            Vec2::new(0.5 + 0.35 * side, 0.27 + side * lean),
            leaf,
            CHERRY_LEAF,
        );
    }
    let blossoms = [
        (0.30, 0.42),
        (0.70, 0.40),
        (0.38, 0.62),
        (0.64, 0.64),
        (0.50, 0.80),
        (0.24, 0.66),
        (0.76, 0.66),
    ];
    for (x, y) in blossoms {
        // Each blossom hangs on its own stalk from the twig.
        let centre = Vec2::new(x + lean, y);
        let fork = Vec2::new(0.5, 0.42);
        dab(
            ink,
            0.5 * (fork + centre),
            0.5 * (centre - fork),
            0.014,
            0.8,
        );
        blossom(ink, rng, centre, 0.115);
    }
}

const CHERRY_LEAF: f32 = 1.4;

fn blossom(ink: &mut [u8], rng: &mut Rng, centre: Vec2, size: f32) {
    let petal = Blade {
        aspect: 1.,
        slim: 0.72,
        lobes: 0.,
    };
    let phase = rng.f32() * TAU;
    for k in 0..5 {
        let dir = Vec2::from_angle(phase + TAU * k as f32 / 5.);
        let value = 0.93 + 0.05 * rng.f32();
        blade(
            ink,
            centre - 0.12 * size * dir,
            centre + size * dir,
            petal,
            value,
        );
    }
    dab(ink, centre, Vec2::Y * 0.25 * size, 0.25 * size, 0.82);
}

/// How a species paints its two opaque proxy washes and two cutout sprays.
struct Style {
    seed: u64,
    fill: u8,
    groups: usize,
    half: i32,
    turn: f32,
    stem: [f32; 2],
    length: [f32; 2],
    wash: f32,
    shape: Blade,
    spray: fn(&mut [u8], &mut Rng, f32),
}

// Template order: oak, spruce, birch, cherry, bush.
const STYLES: [Style; 5] = [
    Style {
        seed: 431,
        fill: 150,
        groups: 9,
        half: 3,
        turn: 0.55,
        stem: [0.32, 0.10],
        length: [0.28, 0.08],
        wash: 0.80,
        shape: Blade {
            aspect: 1.,
            slim: 0.6,
            lobes: 0.3,
        },
        spray: oak_spray,
    },
    Style {
        seed: 547,
        fill: 140,
        groups: 22,
        half: 4,
        turn: 0.34,
        stem: [0.16, 0.0],
        length: [0.18, 0.06],
        wash: 0.80,
        shape: Blade {
            aspect: 1.,
            slim: 0.15,
            lobes: 0.,
        },
        spray: spruce_spray,
    },
    Style {
        seed: 319,
        fill: 159,
        groups: 10,
        half: 3,
        turn: 0.52,
        stem: [0.30, 0.10],
        length: [0.26, 0.08],
        wash: 0.83,
        shape: Blade::plain(1.),
        spray: birch_spray,
    },
    Style {
        seed: 661,
        fill: 150,
        groups: 44,
        half: 2,
        turn: TAU / 5.,
        stem: [0., 0.],
        length: [0.08, 0.03],
        wash: 0.90,
        shape: Blade {
            aspect: 1.,
            slim: 0.72,
            lobes: 0.,
        },
        spray: cherry_spray,
    },
    Style {
        seed: 773,
        fill: 152,
        groups: 18,
        half: 3,
        turn: 0.52,
        stem: [0.20, 0.07],
        length: [0.17, 0.05],
        wash: 0.83,
        shape: Blade::plain(1.),
        spray: bush_spray,
    },
];

// Keep two opaque surface layers separate from the two cutout silhouettes.
#[cfg(test)]
pub(super) fn birch() -> Atlas {
    painted(2)
}

/// The live atlas of one species in template order.
#[allow(dead_code)] // Only the live atlas separates surface and fringe.
pub(super) fn painted(kind: usize) -> Atlas {
    let style = &STYLES[kind];
    let tiles = std::array::from_fn(|i| {
        let mut rng = Rng::new(style.seed + i as u64, 13);
        let mut ink = vec![0; SIZE * SIZE];
        if i < 2 {
            ink.fill(style.fill);
            // Overlapping groups with shared light, alternating pairs and
            // a single tip. Leave some darker underpaint between groups.
            for _ in 0..style.groups {
                let c = Vec2::new(rng.f32(), rng.f32());
                let angle = 0.25 * TAU + 0.64 * (TAU * c.x).sin() + 2.4 * (rng.f32() - 0.5);
                let twig = Vec2::from_angle(angle);
                let wash = style.wash + 0.24 * rng.f32();
                for j in -style.half..=style.half {
                    let base = c + twig * (style.stem[0] - style.stem[1] * j.abs() as f32);
                    let turn = style.turn * j as f32 + 0.38 * (rng.f32() - 0.5);
                    let reach = style.length[0] + style.length[1] * rng.f32();
                    let tip = base + Vec2::from_angle(angle + turn) * reach;
                    blade(
                        &mut ink,
                        base,
                        tip,
                        style.shape,
                        wash + 0.26 * (rng.f32() - 0.4),
                    );
                }
            }
        } else {
            (style.spray)(&mut ink, &mut rng, if i == 2 { 0.03 } else { -0.03 });
        }
        ink.into_boxed_slice()
    });
    Atlas { tiles }
}

// Layer a translucent oval stroke with a denser centre and brighter tip.
fn dab(tile: &mut [u8], centre: Vec2, axis: Vec2, width: f32, value: f32) {
    let length = axis.length();
    let extent = Vec2::splat(length.max(width));
    let lo = ((centre - extent) * SIZE as f32).as_uvec2();
    let hi = ((centre + extent).min(Vec2::ONE) * SIZE as f32)
        .ceil()
        .as_uvec2();
    let along = axis / (length * length);
    let across = Vec2::new(axis.y, -axis.x) / (length * width);
    for y in lo.y..hi.y {
        for x in lo.x..hi.x {
            let d = (Vec2::new(x as f32, y as f32) + 0.5) / SIZE as f32 - centre;
            let u = d.dot(along);
            let v = d.dot(across);
            let fill = 1. - u * u - v * v;
            if fill <= 0. {
                continue;
            }
            let ink = &mut tile[y as usize * SIZE + x as usize];
            let previous = f32::from(*ink);
            let opacity = if *ink == 0 { 1. } else { 0.59 + 0.29 * fill };
            let tone = (value + 0.084 * u + 0.05 * (fill - 0.5)).clamp(0.75, 1.16);
            *ink = (previous + opacity * (tone * 200. - previous)).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected(ink: Vec<u8>) -> bool {
        stray(ink) == 0
    }

    // Count inked pixels that no four-neighbour path joins to the heel.
    fn stray(mut ink: Vec<u8>) -> usize {
        let size = ink.len().isqrt();
        let mut stack = vec![size / 2];
        while let Some(i) = stack.pop() {
            if std::mem::take(&mut ink[i]) == 0 {
                continue;
            }
            let x = i % size;
            if x > 0 {
                stack.push(i - 1);
            }
            if x + 1 < size {
                stack.push(i + 1);
            }
            if i >= size {
                stack.push(i - size);
            }
            if i + size < ink.len() {
                stack.push(i + size);
            }
        }
        ink.iter().filter(|&&b| b != 0).count()
    }

    #[test]
    fn birch_blade_has_round_cheeks_and_a_short_tip() {
        let mut ink = vec![0; SIZE * SIZE];
        blade(
            &mut ink,
            Vec2::new(0.1, 0.5),
            Vec2::new(0.9, 0.5),
            Blade::plain(1.),
            1.,
        );
        let width = |x: usize| {
            ink.as_chunks::<SIZE>()
                .0
                .iter()
                .filter(|row| row[x] > 0)
                .count()
        };
        let middle = width(SIZE / 2);
        // An oval still has over half its width four fifths towards either end.
        for x in [46, 209] {
            assert!(width(x) * 2 > middle && width(x) < middle);
        }
        assert!(width(225) < width(30));
    }

    #[test]
    fn birch_tips_keep_their_stems_through_the_last_card_mip() {
        for mut ink in birch().tiles.into_iter().skip(2) {
            // Transparent margins keep the pointed ends off the card edges.
            assert!(
                ink.as_chunks::<SIZE>()
                    .0
                    .iter()
                    .all(|row| row[0] == 0 && row[SIZE - 1] == 0)
            );
            assert!(ink[(SIZE - 1) * SIZE..].iter().all(|&p| p == 0));
            for size in [256, 128, 64, 32, 16, 8] {
                let cut = ink.iter().map(|&p| u8::from(p >= 100)).collect();
                assert!(ink[size / 2] >= 100 && connected(cut), "{size}");
                if size == 32 {
                    // Across each flank the three leaves must still read
                    // separately and span several pixels apiece at 25 m.
                    for x in [size / 8, size - 1 - size / 8] {
                        let column: [bool; 32] = std::array::from_fn(|y| ink[y * size + x] >= 100);
                        let leaves = column
                            .split(|&v| !v)
                            .filter(|run| !run.is_empty())
                            .collect::<Vec<_>>();
                        assert_eq!(leaves.len(), 3);
                        assert!(leaves.iter().all(|run| run.len() >= 3));
                    }
                }
                // Match the live atlas box filter before the next hard cut.
                let mut next = Vec::new();
                for rows in ink.chunks_exact(2 * size) {
                    for x in (0..size).step_by(2) {
                        let sum = [x, x + 1, x + size, x + size + 1]
                            .into_iter()
                            .map(|j| u16::from(rows[j]))
                            .sum::<u16>();
                        next.push(((sum + 2) / 4) as u8);
                    }
                }
                ink = next.into_boxed_slice();
            }
        }
    }

    #[test]
    fn birch_washes_are_continuous_and_the_fringe_grows_from_one_heel() {
        let atlas = birch();
        for wash in &atlas.tiles[..2] {
            assert!(wash.iter().all(|&p| p >= 140));
            assert!(wash.iter().any(|&p| p >= 218));
        }
        for spray in &atlas.tiles[2..] {
            assert!(connected(spray.to_vec()));
            assert!(spray[SIZE / 2] > 100 && spray[SIZE * 105 + SIZE / 2] > 100);
            let area = spray.iter().filter(|&&b| b > 100).count();
            assert!(area > SIZE * SIZE / 3 && area < SIZE * SIZE * 3 / 4);
        }
    }

    #[test]
    fn every_species_paints_closed_washes_and_sprays_grown_from_one_heel() {
        for kind in 0..5 {
            let atlas = painted(kind);
            for wash in &atlas.tiles[..2] {
                assert!(wash.iter().all(|&p| p >= 120), "{kind}");
            }
            for spray in &atlas.tiles[2..] {
                // Thin needle points may leave a few corner pixels.
                let loose = stray(spray.to_vec());
                assert!(loose * 500 < SIZE * SIZE, "{kind}: {loose}");
                assert!(spray[SIZE * 20 + SIZE / 2] > 100, "{kind}");
                let area = spray.iter().filter(|&&b| b > 100).count() as f32 / (SIZE * SIZE) as f32;
                assert!((0.2..0.75).contains(&area), "{kind}: {area}");
                // The cherry carries the fresh leaf band above its petals.
                if kind == 3 {
                    let leaf = spray.iter().filter(|&&b| b >= 245).count();
                    assert!(leaf > 0);
                    let petal = spray.iter().filter(|&&b| (150..=230).contains(&b)).count();
                    assert!(petal > 2 * leaf, "{petal} {leaf}");
                }
            }
        }
    }

    #[test]
    fn every_mark_is_connected_to_the_base() {
        for kind in [Kind::Birch, Kind::Oak, Kind::Spruce] {
            let atlas = Atlas::new(kind);
            for layer in 0..4 {
                let ink = &atlas.tiles[layer];
                let area = ink.iter().filter(|&&b| b != 0).count() as f32 / ink.len() as f32;
                assert!((0.55..=0.70).contains(&area), "{kind:?} {layer}: {area}");
                assert!(atlas.sample(layer, Vec2::new(0.5, 0.)).is_some());
                assert!(connected(ink.to_vec()), "{kind:?} {layer}");
            }
        }
    }
}
