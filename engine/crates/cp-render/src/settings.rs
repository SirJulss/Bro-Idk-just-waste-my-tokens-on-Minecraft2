//! The E5 render boundary. The application resolves data files, the renderer consumes values.
//! Absence of a tier selects the original universe path, including its original frame graph.
use crate::gpu::QualityTier;
use std::{fmt, str::FromStr};

/// Hardware-independent choice of visual quality (LICHT §8.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Tier {
    Low,
    Medium,
    High,
    Ultra,
    Maximum,
}

/// Sun-filter algorithm for shadow cascades.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Penumbra {
    #[default]
    Fixed,
    Blocker,
    Pcss,
}

/// Data-driven live exposure controls (LICHT §7.1). Physical probes bypass the live gain.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureSettings {
    /// Linear display reference for the trimmed mean of the histogram.
    pub middle_grey: f32,
    /// Largest allowed multiplier on the physical pre-exposure.
    pub max_gain: f32,
    /// Full adaptation below this fraction of the open sky.
    pub enclosed_below: f32,
    /// No enclosure adaptation above this fraction of the open sky.
    pub open_above: f32,
    /// Lighting units per unit emissive albedo.
    pub emission: f32,
}

/// Resolved raster settings, independent of presentation and player file handling.
/// Counts of zero turn off the corresponding effect. Distances are in metres.
/// The render scale applies per axis and never affects LOD.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderSettings {
    pub tier: Option<Tier>,
    pub custom: bool,
    pub render_scale: f32,
    pub dynamic_resolution: bool,
    pub cascades: u32,
    pub shadow_size: u32,
    pub shadow_range_m: f32,
    pub far_cascade_period: u32,
    pub penumbra: Penumbra,
    pub contact_steps: u32,
    pub contact_range_m: f32,
    pub gtao_directions: u32,
    pub gtao_half: bool,
    pub clipmap_levels: u32,
    pub clipmap_size: u32,
    pub froxels: [u32; 3],
    pub limb_divisor: u32,
    pub limb_steps: u32,
    pub bloom: bool,
    pub clouds: bool,
    pub haze_blur: bool,
}

impl Tier {
    /// Presets in increasing order of quality.
    pub const ALL: [Self; 5] = [
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Ultra,
        Self::Maximum,
    ];

    /// Stable identifier in content, CLI and reports.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
            Self::Maximum => "maximum",
        }
    }

    /// Initial raster preset. Ray queries still require the separate runtime opt-in.
    #[must_use]
    pub const fn suggest(class: QualityTier, ray_queries: bool) -> Self {
        match class {
            QualityTier::Low => Self::Low,
            QualityTier::Medium => Self::Medium,
            QualityTier::High if ray_queries => Self::Ultra,
            QualityTier::High => Self::High,
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for Tier {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|t| t.id() == s)
            .ok_or("expected low, medium, high, ultra or maximum")
    }
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            tier: None,
            custom: false,
            render_scale: 1.,
            dynamic_resolution: false,
            cascades: 0,
            shadow_size: 0,
            shadow_range_m: 0.,
            far_cascade_period: 1,
            penumbra: Penumbra::Fixed,
            contact_steps: 0,
            contact_range_m: 0.,
            gtao_directions: 0,
            gtao_half: false,
            clipmap_levels: 0,
            clipmap_size: 0,
            froxels: [0; 3],
            limb_divisor: 1,
            limb_steps: 0,
            bloom: false,
            clouds: false,
            haze_blur: false,
        }
    }
}

/// Array and volume bytes before temporal history, flags and occupancy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedBytes {
    /// Depth32Float cascade layers.
    pub depth: u64,
    /// Single-byte nearest-caster masks.
    pub foliage: u64,
    /// Single RGBA8 volume per clipmap level.
    pub clipmap_rgba: u64,
}

impl RenderSettings {
    /// Rational scale shared between CPU placement and transient texture allocation.
    /// Round to one basis point before ceil division so 85% of 1920 stays 1632 pixels.
    pub fn scale_ratio(self) -> Result<(u32, u32), &'static str> {
        if !(0.5..=2.).contains(&self.render_scale) {
            return Err("render scale must be in 0.5..=2.0");
        }
        Ok((
            (f64::from(self.render_scale) * 10000.).round() as u32,
            10000,
        ))
    }

    /// Size of the pre-resolve render targets in pixels for a non-empty output.
    pub fn render_size(self, output: (u32, u32)) -> Result<(u32, u32), &'static str> {
        let (p, q) = self.scale_ratio()?;
        let side = |n: u32| {
            if n == 0 {
                return Err("empty output");
            }
            u32::try_from((u64::from(n) * u64::from(p)).div_ceil(u64::from(q)))
                .map_err(|_| "render size overflows")
        };
        Ok((side(output.0)?, side(output.1)?))
    }

    /// Checked byte counts for the large persistent raster allocations (LICHT §8.1).
    pub fn fixed_bytes(self) -> Result<FixedBytes, &'static str> {
        let size = |dims: &[u32]| {
            dims.iter()
                .try_fold(1u64, |acc, &v| acc.checked_mul(u64::from(v)))
                .ok_or("allocation size overflows")
        };
        let s = self.shadow_size;
        let c = self.clipmap_size;
        Ok(FixedBytes {
            depth: size(&[self.cascades, s, s, 4])?,
            foliage: size(&[self.cascades, s, s])?,
            clipmap_rgba: size(&[self.clipmap_levels, c, c, c, 4])?,
        })
    }

    /// Structural checks before assembling the render graph. Adapter limits are checked separately.
    pub fn validate(self) -> Result<(), &'static str> {
        if self.tier.is_none() && self != Self::default() {
            return Err("the e4 preset cannot enable E5 effects");
        }
        self.scale_ratio()?;
        self.fixed_bytes()?;
        if self.cascades > 5
            || (self.cascades > 0
                && (self.shadow_size == 0
                    || self.far_cascade_period == 0
                    || !self.shadow_range_m.is_finite()
                    || self.shadow_range_m <= 0.))
        {
            return Err("invalid shadow cascade layout");
        }
        if self.contact_steps > 0
            && (!self.contact_range_m.is_finite() || self.contact_range_m <= 0.)
        {
            return Err("invalid contact shadow range");
        }
        if self.clipmap_levels > 0 && self.clipmap_size == 0 {
            return Err("empty clipmap");
        }
        if self.froxels.contains(&0) && self.froxels != [0; 3] {
            return Err("partial froxel extent");
        }
        if self.limb_steps > 0 && !matches!(self.limb_divisor, 1 | 2 | 4) {
            return Err("invalid limb resolution");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e5_tiers_are_named_and_suggestions_never_force_maximum() {
        for (t, name) in Tier::ALL
            .into_iter()
            .zip(["low", "medium", "high", "ultra", "maximum"])
        {
            assert_eq!(t.to_string(), name);
            assert_eq!(name.parse::<Tier>(), Ok(t));
        }
        for word in ["e4", "custom", "High", "maximum ", ""] {
            assert!(word.parse::<Tier>().is_err());
        }
        for (hw, ordinary) in [
            (QualityTier::Low, Tier::Low),
            (QualityTier::Medium, Tier::Medium),
            (QualityTier::High, Tier::High),
        ] {
            assert_eq!(Tier::suggest(hw, false), ordinary);
            assert_eq!(
                Tier::suggest(hw, true),
                if hw == QualityTier::High {
                    Tier::Ultra
                } else {
                    ordinary
                }
            );
        }
    }

    #[test]
    fn e5_default_is_a_native_size_e4_with_no_additional_allocations() {
        let s = RenderSettings::default();
        assert_eq!(s.tier, None);
        assert_eq!(s.render_size((1919, 1079)), Ok((1919, 1079)));
        assert_eq!(s.fixed_bytes(), Ok(FixedBytes::default()));
        assert!(!s.dynamic_resolution && !s.bloom && !s.haze_blur && !s.clouds);
        assert_eq!(s.froxels, [0; 3]);
        assert_eq!(
            s.cascades + s.contact_steps + s.gtao_directions + s.limb_steps,
            0
        );
    }

    #[test]
    fn e5_scale_uses_ceil_and_rejects_bad_sizes_before_allocation() {
        let mut s = RenderSettings {
            tier: Some(Tier::Low),
            ..Default::default()
        };
        for (scale, size) in [
            (0.7, (1344, 756)),
            (0.85, (1632, 918)),
            (1.33, (2554, 1437)),
            (2., (3840, 2160)),
        ] {
            s.render_scale = scale;
            assert_eq!(s.render_size((1920, 1080)), Ok(size));
        }
        s.render_scale = 0.5;
        assert_eq!(s.render_size((1919, 1079)), Ok((960, 540)));
        assert_eq!(s.render_size((1, 1)), Ok((1, 1)));
        assert!(s.render_size((0, 100)).is_err());
        for v in [0.49, 2.1, f32::NAN, f32::INFINITY] {
            s.render_scale = v;
            assert!(s.render_size((1920, 1080)).is_err());
        }
        s.render_scale = 2.;
        assert!(s.render_size((u32::MAX, 1)).is_err());
    }

    #[test]
    fn e5_bytes_keep_cascade_depth_separate_from_foliage_and_clipmap() {
        const MIB: u64 = 1024 * 1024;
        for (tier, n, side, size, depth, rgba) in [
            (Tier::Ultra, 4, 2048, 128, 64, 32),
            (Tier::Maximum, 5, 4096, 192, 320, 108),
        ] {
            let s = RenderSettings {
                tier: Some(tier),
                cascades: n,
                shadow_size: side,
                clipmap_levels: 4,
                clipmap_size: size,
                ..Default::default()
            };
            let b = s.fixed_bytes().expect("bounded");
            assert_eq!(b.depth, depth * MIB);
            assert_eq!(b.foliage, depth * MIB / 4);
            assert_eq!(b.clipmap_rgba, rgba * MIB);
            let broken = RenderSettings {
                clipmap_size: u32::MAX,
                ..s
            };
            assert!(broken.fixed_bytes().is_err());
        }
    }
}
