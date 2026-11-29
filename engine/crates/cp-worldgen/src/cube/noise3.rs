//! Band-limited 3D fractal noise: the 3D counterpart of [`crate::field::BandLimitedNoise`] with
//! exactly its per-level octave arithmetic (`field.rs`), sampled at points of the reference cube.

use cp_core::coords::MAX_LOD_LEVEL;
use cp_core::math::DVec3;
use cp_core::noise::Fbm;

use crate::field::{GAIN, LACUNARITY, MAX_OCTAVES, NoiseShape, amplitude_sum, kept_octaves};

/// Levels `0..=MAX_LOD_LEVEL`.
const LEVELS: usize = MAX_LOD_LEVEL as usize + 1;

/// One 3D noise channel with per-level band limiting.
///
/// At full resolution it is `Fbm` with `octaves` octaves of the first `wavelength` (m),
/// lacunarity 2 and gain 0.5. Level `L` keeps the octaves whose wavelength is at least
/// [`crate::BAND_LIMIT_CELLS`]` · 2^L` m and returns their **partial sum** in units of the full
/// sum's amplitude: `[−1, 1]` at level 0, `[−share(L), share(L)]` at level `L`. Octave `i` of an
/// `Fbm` never depends on the octaves after it (the ridged weight runs forward only), so every
/// level and every [`BandLimitedNoise3::prefix`] is a prefix of the full sum.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BandLimitedNoise3 {
    seed: u64,
    /// `1 / wavelength`, per metre.
    frequency: f64,
    shape: NoiseShape,
    octaves: u32,
    /// `amplitude_sum(octaves)`.
    total: f64,
    kept: [u32; LEVELS],
    share: [f64; LEVELS],
}

impl BandLimitedNoise3 {
    /// `wavelength` in metres (> 0), `octaves` at most [`MAX_OCTAVES`] (more are ignored).
    pub(crate) fn new(seed: u64, wavelength: f64, octaves: u32, shape: NoiseShape) -> Self {
        let octaves = octaves.min(MAX_OCTAVES);
        let total = amplitude_sum(octaves);
        let kept = core::array::from_fn(|level| kept_octaves(wavelength, octaves, level as u8));
        let share = kept.map(|kept| {
            if total > 0.0 {
                amplitude_sum(kept) / total
            } else {
                0.0
            }
        });
        Self {
            seed,
            frequency: 1.0 / wavelength,
            shape,
            octaves,
            total,
            kept,
            share,
        }
    }

    /// The channel at `p` (m) as level `level` sees it, in `[−share(level), share(level)]`.
    ///
    /// # Panics
    /// If `level > MAX_LOD_LEVEL`.
    #[inline]
    pub(crate) fn sample(&self, level: u8, p: DVec3) -> f64 {
        self.prefix(self.kept[usize::from(level)], p)
    }

    /// The sum of the first `count` octaves at `p` (m) in units of the full amplitude
    /// (`count` is capped at the channel's octaves).
    #[inline]
    pub(crate) fn prefix(&self, count: u32, p: DVec3) -> f64 {
        let count = count.min(self.octaves);
        if count == 0 {
            return 0.0;
        }
        let fbm = Fbm::new(count, LACUNARITY, GAIN);
        let q = p * self.frequency;
        let normalised = match self.shape {
            NoiseShape::Plain => fbm.sample3(self.seed, q),
            NoiseShape::Ridged => fbm.ridged3(self.seed, q),
            NoiseShape::Billow => fbm.billow3(self.seed, q),
        };
        normalised * (amplitude_sum(count) / self.total)
    }

    /// Octaves level `level` keeps.
    pub(crate) fn kept(&self, level: u8) -> u32 {
        self.kept[usize::from(level)]
    }

    /// Bound of `|sample(level, ..)|`: the kept share of the full amplitude.
    pub(crate) fn share(&self, level: u8) -> f64 {
        self.share[usize::from(level)]
    }

    /// The share of the full amplitude of the first `count` octaves.
    pub(crate) fn prefix_share(&self, count: u32) -> f64 {
        if self.total > 0.0 {
            amplitude_sum(count.min(self.octaves)) / self.total
        } else {
            0.0
        }
    }

    /// Number of octaves at full resolution.
    pub(crate) fn octaves(&self) -> u32 {
        self.octaves
    }

    /// Amplitude of octave `i` in units of the full amplitude, `0.5^i / total`.
    pub(crate) fn amplitude(&self, i: u32) -> f64 {
        let mut amplitude = 1.0;
        for _ in 0..i {
            amplitude *= GAIN;
        }
        if self.total > 0.0 {
            amplitude / self.total
        } else {
            0.0
        }
    }

    /// Frequency of octave `i` per metre, `2^i / wavelength`.
    pub(crate) fn frequency(&self, i: u32) -> f64 {
        let mut frequency = self.frequency;
        for _ in 0..i {
            frequency *= LACUNARITY;
        }
        frequency
    }

    /// The noise shape.
    pub(crate) fn shape(&self) -> NoiseShape {
        self.shape
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::hash::Rng;

    #[test]
    fn levels_are_prefixes_with_the_2d_octave_arithmetic() {
        let plain = BandLimitedNoise3::new(7, 512.0, 6, NoiseShape::Plain);
        let ridged = BandLimitedNoise3::new(9, 3072.0, 6, NoiseShape::Ridged);
        // The 2D rule: 512 m keeps 6 octaves to level 2, then one fewer per level.
        let kept: Vec<u32> = (0..=10).map(|level| plain.kept(level)).collect();
        assert_eq!(kept, [6, 6, 6, 5, 4, 3, 2, 1, 0, 0, 0]);
        let kept: Vec<u32> = (0..=10).map(|level| ridged.kept(level)).collect();
        assert_eq!(kept, [6, 6, 6, 6, 6, 5, 4, 3, 2, 1, 0]);
        assert_eq!(plain.share(0), 1.0);
        let mut rng = Rng::new(4, 4);
        for _ in 0..2000 {
            let p = DVec3::new(
                rng.range_f64(-3.0e4, 3.0e4),
                rng.range_f64(-3.0e4, 3.0e4),
                rng.range_f64(-3.0e4, 3.0e4),
            );
            let full = Fbm::new(6, 2.0, 0.5).sample3(7, p / 512.0);
            assert!((plain.sample(0, p) - full).abs() < 1.0e-15);
            for level in 0..=MAX_LOD_LEVEL {
                for noise in [&plain, &ridged] {
                    let value = noise.sample(level, p);
                    assert!(value.abs() <= noise.share(level) * (1.0 + 1.0e-12));
                    assert_eq!(value, noise.prefix(noise.kept(level), p));
                }
            }
            // A prefix plus the octaves after it is the longer prefix, octave by octave.
            for count in 0..6 {
                let next = plain.prefix(count + 1, p) - plain.prefix(count, p);
                assert!(next.abs() <= plain.amplitude(count) * (1.0 + 1.0e-9));
                let next = ridged.prefix(count + 1, p) - ridged.prefix(count, p);
                assert!(next.abs() <= ridged.amplitude(count) * (1.0 + 1.0e-9));
            }
        }
        assert_eq!(plain.prefix_share(6), 1.0);
        assert!((plain.amplitude(0) - 1.0 / amplitude_sum(6)).abs() < 1.0e-15);
        assert_eq!(plain.frequency(3), 8.0 / 512.0);
    }
}
