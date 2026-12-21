//! E5 player settings and the deterministic measurement policy (LICHT §§2, 8).
//!
//! Read the base pack once at load time. Menu edits validate against that same snapshot.
//! Only the live viewer consults CP_SETTINGS and the user's configuration directory.

mod file;
mod tiers;

use crate::json::Json;
use cp_core::det;
use cp_core::hash::{hash_combine, hash_str};
use cp_render::settings::{ExposureSettings, Penumbra, RenderSettings, Tier};
pub use file::{SettingsFile, default_path};
use serde::Deserialize;
use std::path::Path;
use tiers::Tiers;

/// Denoising requested for the optional ray-query path.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Denoise {
    Off,
    Temporal,
    Spatiotemporal,
}

impl Denoise {
    /// Stable file and measurement name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Temporal => "temporal",
            Self::Spatiotemporal => "spatiotemporal",
        }
    }
}

/// Acceleration-structure update policy. EveryN requires a nonzero frame interval.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AsUpdate {
    EveryFrame,
    EveryN,
    OnChange,
}

impl AsUpdate {
    /// Stable file and measurement name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::EveryFrame => "every_frame",
            Self::EveryN => "every_n",
            Self::OnChange => "on_change",
        }
    }
}

/// Requested RT settings. Device creation separately checks feature and adapter support.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RayTracing {
    /// Explicit runtime request, applied on restart.
    pub enabled: bool,
    /// Average rays per pixel in 0.25..=4, including sub-sampled patterns.
    pub rays_per_pixel: f32,
    /// Number of diffuse bounces in 0..=4.
    pub bounces: u32,
    /// Filter applied to the RT output.
    pub denoise: Denoise,
    /// Fraction of output resolution on each axis in 0.25..=1.
    pub resolution: f32,
    /// Camera-relative radius in metres, 32..=2048.
    pub range_m: f32,
    /// When to update the acceleration structures.
    pub as_update: AsUpdate,
    /// Frame interval for EveryN. Zero is never valid.
    pub n: Option<u32>,
}

/// Render scale of a shot, bench or probe (LICHT I6). Live play ignores it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScalePolicy {
    /// Every tier at 100 %, the default of all gates and earlier reports.
    #[default]
    Native,
    /// The scale that the chosen tier or file starts with in live play.
    /// Dynamic resolution stays off.
    Own,
}

impl ScalePolicy {
    /// Stable name in the command line and in reports.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Own => "own",
        }
    }

    /// The policy named `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Native, Self::Own].into_iter().find(|p| p.id() == id)
    }
}

/// Live-only controls. Fixed images and probes retain the E5 measurement fingerprint.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlantSettings {
    pub radius_m: f32,
    pub density: f32,
}

/// Effective E5 options. The E4 path bypasses this module altogether.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub(crate) plants: Option<PlantSettings>,
    /// Canonical hash of the resolved layer data, independent of TOML key order.
    pub clouds_hash: u64,
    /// Render inputs resolved from the tier and any local overrides.
    pub render: RenderSettings,
    /// Live adaptation and emission constants.
    pub exposure: ExposureSettings,
    /// Runtime preferences, including the explicit opt-in bit.
    pub ray_tracing: RayTracing,
    /// Frames per second. Zero means no limit.
    pub frame_limit: u32,
    /// Whether to ask the window surface for AutoVsync.
    pub vsync: bool,
    /// Vertical field of view in degrees, 50..=100.
    pub fov_deg: f32,
    /// How a measurement chose `render.render_scale`.
    pub scale: ScalePolicy,
}

impl Settings {
    /// Loads a complete, validated preset without reading any player options.
    pub fn for_tier(tier: Tier) -> Result<Self, String> {
        Tiers::load()?.resolve(tier, &toml::Table::new())
    }

    /// Resolves an E5 capture, bench or probe. Ignore CP_SETTINGS even if it is set.
    /// The caller also keeps the independent shadow governor off for measurements.
    pub fn measurement(tier: Option<Tier>, file: Option<&Path>) -> Result<Self, String> {
        Self::measurement_at(tier, file, ScalePolicy::Native)
    }

    /// [`Self::measurement`] at the given render scale. Own shows a tier as a player
    /// first sees it. Its reports and fingerprints never match those at 100 %, not even
    /// for a tier whose own scale is 100 %.
    pub fn measurement_at(
        tier: Option<Tier>,
        file: Option<&Path>,
        scale: ScalePolicy,
    ) -> Result<Self, String> {
        let mut settings = match (tier, file) {
            (Some(_), Some(_)) => return Err("--tier and --settings are mutually exclusive".into()),
            (None, Some(path)) => {
                let source = std::fs::read_to_string(path)
                    .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
                SettingsFile::parse(&source, Tier::High)
                    .map_err(|error| format!("invalid {}: {error}", path.display()))?
                    .settings()
            }
            (tier, None) => Self::for_tier(tier.unwrap_or(Tier::High))?,
        };
        let render = &mut settings.render;
        render.render_scale = match scale {
            ScalePolicy::Native => 1.,
            ScalePolicy::Own => live_start_scale(*render),
        };
        render.dynamic_resolution = false;
        settings.scale = scale;
        Ok(settings)
    }

    /// Full effective configuration for a measurement report. The fingerprint is recorded
    /// alongside this object by the caller.
    #[must_use]
    pub fn report(&self) -> Json {
        let r = self.render;
        let e = self.exposure;
        let rt = self.ray_tracing;
        let exposure = Json::object()
            .with("middle_grey", e.middle_grey)
            .with("max_gain", e.max_gain)
            .with("enclosed_below", e.enclosed_below)
            .with("open_above", e.open_above)
            .with("emission", e.emission);
        let ray_tracing = Json::object()
            .with("enabled", rt.enabled)
            .with("rays_per_pixel", rt.rays_per_pixel)
            .with("bounces", rt.bounces)
            .with("denoise", rt.denoise.id())
            .with("resolution", rt.resolution)
            .with("range_m", rt.range_m)
            .with("as_update", rt.as_update.id())
            .with("n", rt.n);
        let report = Json::object()
            .with("tier", r.tier.map_or("e4", Tier::id))
            .with("custom", r.custom)
            .with("render_scale", r.render_scale)
            .with("dynamic_resolution", r.dynamic_resolution)
            .with("cascades", r.cascades)
            .with("shadow_size", r.shadow_size)
            .with("shadow_range_m", r.shadow_range_m)
            .with("far_cascade_period", r.far_cascade_period)
            .with("penumbra", penumbra_id(r.penumbra))
            .with("contact_steps", r.contact_steps)
            .with("contact_range_m", r.contact_range_m)
            .with("gtao_directions", r.gtao_directions)
            .with("gtao_half", r.gtao_half)
            .with("clipmap_levels", r.clipmap_levels)
            .with("clipmap_size", r.clipmap_size)
            .with("froxels", r.froxels.map(Json::from).to_vec())
            .with("limb_divisor", r.limb_divisor)
            .with("limb_steps", r.limb_steps)
            .with("bloom", r.bloom)
            .with("clouds", r.clouds)
            .with("clouds_hash", format!("{:016x}", self.clouds_hash))
            .with("haze_blur", r.haze_blur)
            .with("exposure", exposure)
            .with("ray_tracing", ray_tracing)
            .with("frame_limit", self.frame_limit)
            .with("vsync", self.vsync)
            .with("fov_deg", self.fov_deg);
        // Reports at 100 % keep their original fields and stay comparable.
        match self.scale {
            ScalePolicy::Native => report,
            ScalePolicy::Own => report.with("scale_policy", self.scale.id()),
        }
    }

    /// Hash effective settings in fixed field order, independent of TOML spelling or key order.
    /// Floats use their IEEE bits, enums their stable data names.
    #[must_use]
    pub fn fingerprint(&self) -> u64 {
        let r = self.render;
        let e = self.exposure;
        let rt = self.ray_tracing;
        let fields = [
            self.clouds_hash,
            hash_str(r.tier.map_or("e4", Tier::id)),
            r.custom.into(),
            r.render_scale.to_bits().into(),
            r.dynamic_resolution.into(),
            r.cascades.into(),
            r.shadow_size.into(),
            r.shadow_range_m.to_bits().into(),
            r.far_cascade_period.into(),
            hash_str(penumbra_id(r.penumbra)),
            r.contact_steps.into(),
            r.contact_range_m.to_bits().into(),
            r.gtao_directions.into(),
            r.gtao_half.into(),
            r.clipmap_levels.into(),
            r.clipmap_size.into(),
            r.froxels[0].into(),
            r.froxels[1].into(),
            r.froxels[2].into(),
            r.limb_divisor.into(),
            r.limb_steps.into(),
            r.bloom.into(),
            r.clouds.into(),
            r.haze_blur.into(),
            e.middle_grey.to_bits().into(),
            e.max_gain.to_bits().into(),
            e.enclosed_below.to_bits().into(),
            e.open_above.to_bits().into(),
            e.emission.to_bits().into(),
            rt.enabled.into(),
            rt.rays_per_pixel.to_bits().into(),
            rt.bounces.into(),
            hash_str(rt.denoise.id()),
            rt.resolution.to_bits().into(),
            rt.range_m.to_bits().into(),
            hash_str(rt.as_update.id()),
            rt.n.unwrap_or(0).into(),
            self.frame_limit.into(),
            self.vsync.into(),
            self.fov_deg.to_bits().into(),
        ];
        let hash = fields
            .into_iter()
            .fold(hash_str("cubeplanet.graphics.v1"), hash_combine);
        match self.scale {
            ScalePolicy::Native => hash,
            ScalePolicy::Own => hash_combine(hash, hash_str(self.scale.id())),
        }
    }
}

/// The scale a live session starts with: dynamic resolution never leaves 70–100 %.
#[must_use]
pub fn live_start_scale(render: RenderSettings) -> f32 {
    if render.tier.is_some() && render.dynamic_resolution {
        det::clamp(render.render_scale, 0.7, 1.0)
    } else {
        render.render_scale
    }
}

fn penumbra_id(penumbra: Penumbra) -> &'static str {
    match penumbra {
        Penumbra::Fixed => "fixed",
        Penumbra::Blocker => "blocker",
        Penumbra::Pcss => "pcss",
    }
}

#[cfg(test)]
mod tests;
