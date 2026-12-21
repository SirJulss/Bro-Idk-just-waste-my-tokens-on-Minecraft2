//! Merge raw values into the selected data row before constructing a checked render request.
//! Strict base-pack keys catch typos. Player files can carry fields from a newer client.

use super::{
    AsUpdate, ExposureSettings, Penumbra, RayTracing, RenderSettings, ScalePolicy, Settings, Tier,
};
use crate::content_check::{Reader, pack_dir, pack_for};
use serde::Deserialize;
use std::collections::BTreeMap;
use toml::{Table, Value};

const DEFAULTS: &str = include_str!("../../../../content/base/render/tiers.toml");

pub(super) const GROUPS: [(&str, &[&str]); 3] = [
    (
        "shadows",
        &[
            "cascades",
            "shadow_size",
            "shadow_range_m",
            "far_cascade_period",
            "penumbra",
            "contact_steps",
            "contact_range_m",
        ],
    ),
    ("ambient_occlusion", &["gtao_directions", "gtao_half"]),
    ("volumetrics", &["froxels"]),
];
pub(super) const CONTROLS: [&str; 4] =
    ["render_scale", "dynamic_resolution", "clouds", "haze_blur"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tiers {
    #[serde(skip)]
    clouds_hash: u64,
    window: Table,
    #[serde(with = "Exposure")]
    exposure: ExposureSettings,
    ray_tracing: Table,
    tiers: BTreeMap<String, Table>,
    plants: BTreeMap<String, super::PlantSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    vsync: bool,
    fov_deg: f32,
    frame_limit: u32,
}

// The application owns the TOML format. The renderer has no serde dependency.
#[derive(Deserialize)]
#[serde(remote = "ExposureSettings", deny_unknown_fields)]
struct Exposure {
    middle_grey: f32,
    max_gain: f32,
    enclosed_below: f32,
    open_above: f32,
    emission: f32,
}

#[derive(Deserialize)]
#[serde(remote = "Penumbra", rename_all = "snake_case")]
enum Filter {
    Fixed,
    Blocker,
    Pcss,
}

#[derive(Deserialize)]
#[serde(remote = "RenderSettings", deny_unknown_fields)]
struct Raster {
    #[serde(skip)]
    tier: Option<Tier>,
    #[serde(skip)]
    custom: bool,
    render_scale: f32,
    dynamic_resolution: bool,
    cascades: u32,
    shadow_size: u32,
    shadow_range_m: f32,
    far_cascade_period: u32,
    #[serde(with = "Filter")]
    penumbra: Penumbra,
    contact_steps: u32,
    contact_range_m: f32,
    gtao_directions: u32,
    gtao_half: bool,
    clipmap_levels: u32,
    clipmap_size: u32,
    froxels: [u32; 3],
    limb_divisor: u32,
    limb_steps: u32,
    bloom: bool,
    clouds: bool,
    haze_blur: bool,
}

impl Tiers {
    pub(super) fn load() -> Result<Self, String> {
        if let Some(pack) = pack_dir(pack_for(Reader::RenderTables, None)) {
            let path = pack.join("render/tiers.toml");
            match std::fs::read_to_string(&path) {
                Ok(source) => {
                    return Self::parse(&source)
                        .map_err(|error| format!("{}: {error}", path.display()));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    log::info!("{} missing, using built-in graphics tiers", path.display());
                }
                Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
            }
        }
        Self::parse(DEFAULTS).map_err(|error| format!("built-in render/tiers.toml: {error}"))
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        let mut data: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        data.clouds_hash = crate::universe::clouds::CloudTable::content_hash()?;
        if data.tiers.len() != Tier::ALL.len() {
            return Err("expected exactly five graphics tiers".into());
        }
        if data.plants.len() != 3 {
            return Err("expected plants on High, Ultra and Maximum".into());
        }
        for tier in [Tier::High, Tier::Ultra, Tier::Maximum] {
            let row = data
                .plants
                .get(tier.id())
                .ok_or_else(|| format!("missing plants.{tier}"))?;
            if !(34.0..=192.0).contains(&row.radius_m) || !(0.5..=2.0).contains(&row.density) {
                return Err(format!("invalid plant radius or density on {tier}"));
            }
        }
        let e = data.exposure;
        if !(0. < e.middle_grey
            && e.middle_grey <= 1.
            && e.max_gain.is_finite()
            && e.max_gain >= 1.
            && 0. <= e.enclosed_below
            && e.enclosed_below < e.open_above
            && e.open_above <= 1.
            && e.emission.is_finite()
            && e.emission >= 0.)
        {
            return Err("invalid exposure constants".into());
        }
        if data.ray_tracing.contains_key("bounces") {
            return Err("set bounces in each tier".into());
        }
        for tier in Tier::ALL {
            let preset = data
                .resolve(tier, &Table::new())
                .map_err(|err| format!("{tier}: {err}"))?;
            if preset.ray_tracing.enabled {
                return Err("ray tracing requires explicit player opt-in".into());
            }
        }
        Ok(data)
    }

    pub(super) fn row(&self, tier: Tier) -> Result<&Table, String> {
        self.tiers
            .get(tier.id())
            .ok_or_else(|| format!("missing tier {tier}"))
    }

    pub(super) fn resolve(&self, suggested: Tier, document: &Table) -> Result<Settings, String> {
        let mut root = document.clone();
        if let Some(version) = take::<u32>(&mut root, "version")?
            && version != 1
        {
            return Err(format!("unsupported settings version {version}"));
        }
        let mut graphics = take::<Table>(&mut root, "graphics")?.unwrap_or_default();
        let selection = take::<String>(&mut graphics, "tier")?;
        let tier = match selection.as_deref() {
            Some("custom") | None => suggested,
            Some(name) => tier_named("tier", name)?,
        };
        let row = self.row(tier)?;
        let mut knobs = row.clone();
        for (group, fields) in GROUPS {
            if let Some(name) = take::<String>(&mut graphics, group)? {
                if name == "off" {
                    disable(&mut knobs, group);
                } else {
                    let source = self.row(tier_named(group, &name)?)?;
                    for field in fields {
                        let value = source
                            .get(*field)
                            .ok_or_else(|| format!("missing {name}.{field}"))?;
                        knobs.insert((*field).into(), value.clone());
                    }
                }
            }
        }
        for key in CONTROLS {
            if let Some(value) = graphics.remove(key) {
                knobs.insert(key.into(), value);
            }
        }
        let mut custom = take::<Table>(&mut graphics, "custom")?.unwrap_or_default();
        if CONTROLS.iter().any(|key| custom.contains_key(*key)) {
            // A custom override must not hide an invalid top-level menu value.
            decode_row(tier, knobs.clone())?;
        }
        overlay(&mut knobs, &mut custom);
        let changed = &knobs != row;
        let (mut render, bounces) = decode_row(tier, knobs)?;
        // Compare typed values. TOML 1, 1.0 and 1e0 can select the same render scale.
        render.custom = selection.as_deref() == Some("custom")
            || (changed && render != decode_row(tier, row.clone())?.0);

        let mut ray = self.ray_tracing.clone();
        ray.insert("bounces".into(), Value::Integer(i64::from(bounces)));
        let mut ray_overrides = take::<Table>(&mut graphics, "ray_tracing")?.unwrap_or_default();
        if let Some(n) = ray_overrides.remove("n") {
            ray.insert("n".into(), n);
        }
        overlay(&mut ray, &mut ray_overrides);
        let ray_tracing = RayTracing::deserialize(Value::Table(ray))
            .map_err(|e| format!("graphics.ray_tracing: {e}"))?;
        validate_ray_tracing(ray_tracing)?;

        let mut window = self.window.clone();
        overlay(&mut window, &mut graphics);
        let Window {
            vsync,
            fov_deg,
            frame_limit,
        } = Window::deserialize(Value::Table(window)).map_err(|e| format!("graphics: {e}"))?;
        if !(50.0..=100.0).contains(&fov_deg) {
            return Err("graphics.fov_deg must be in 50..=100".into());
        }
        for (path, extra) in [
            ("", root),
            ("graphics.", graphics),
            ("graphics.custom.", custom),
            ("graphics.ray_tracing.", ray_overrides),
        ] {
            for key in extra.keys() {
                log::warn!("unknown settings key {path}{key}, preserving it");
            }
        }
        Ok(Settings {
            plants: self.plants.get(tier.id()).copied(),
            clouds_hash: self.clouds_hash,
            render,
            exposure: self.exposure,
            ray_tracing,
            frame_limit,
            vsync,
            fov_deg,
            scale: ScalePolicy::Native,
        })
    }
}

fn decode_row(tier: Tier, mut knobs: Table) -> Result<(RenderSettings, u32), String> {
    let bounces = take::<u32>(&mut knobs, "bounces")?.ok_or("missing bounces")?;
    if bounces > 4 {
        return Err("bounces must be in 0..=4".into());
    }
    let mut render =
        Raster::deserialize(Value::Table(knobs)).map_err(|e| format!("graphics: {e}"))?;
    render.tier = Some(tier);
    validate_render(render)?;
    Ok((render, bounces))
}

fn tier_named(key: &str, name: &str) -> Result<Tier, String> {
    name.parse()
        .map_err(|e| format!("graphics.{key}: {name:?}, {e}"))
}

fn take<T: serde::de::DeserializeOwned>(table: &mut Table, key: &str) -> Result<Option<T>, String> {
    table
        .remove(key)
        .map(|v| v.try_into().map_err(|e| format!("{key}: {e}")))
        .transpose()
}

// Only remove fields this version knows from the scratch document.
fn overlay(row: &mut Table, overrides: &mut Table) {
    for (name, value) in row.iter_mut() {
        if let Some(replacement) = overrides.remove(name) {
            *value = replacement;
        }
    }
}

fn disable(knobs: &mut Table, group: &str) {
    match group {
        "shadows" => {
            knobs.insert("cascades".into(), Value::Integer(0));
            knobs.insert("contact_steps".into(), Value::Integer(0));
        }
        "ambient_occlusion" => {
            knobs.insert("gtao_directions".into(), Value::Integer(0));
        }
        "volumetrics" => {
            knobs.insert("froxels".into(), Value::Array(vec![Value::Integer(0); 3]));
        }
        _ => unreachable!("group from GROUPS"),
    }
}

fn validate_ray_tracing(rt: RayTracing) -> Result<(), String> {
    for (key, in_range) in [
        ("rays_per_pixel", (0.25..=4.0).contains(&rt.rays_per_pixel)),
        ("bounces", rt.bounces <= 4),
        ("resolution", (0.25..=1.).contains(&rt.resolution)),
        ("range_m", (32.0..=2048.).contains(&rt.range_m)),
        (
            "n",
            rt.n != Some(0) && (rt.as_update != AsUpdate::EveryN || rt.n.is_some()),
        ),
    ] {
        if !in_range {
            return Err(format!("invalid graphics.ray_tracing.{key}"));
        }
    }
    Ok(())
}

fn validate_render(r: RenderSettings) -> Result<(), String> {
    r.validate().map_err(|err| format!("graphics: {err}"))?;
    // Custom layouts must fit the largest supported quality profile. Keep the
    // other settings valid even when their pass is currently switched off.
    for (key, ok) in [
        ("shadow_size", (1..=4096).contains(&r.shadow_size)),
        (
            "shadow_range_m",
            r.shadow_range_m > 0. && r.shadow_range_m <= 1536.,
        ),
        ("far_cascade_period", r.far_cascade_period > 0),
        ("contact_steps", r.contact_steps <= 32),
        (
            "contact_range_m",
            r.contact_range_m > 0. && r.contact_range_m.is_finite(),
        ),
        ("gtao_directions", r.gtao_directions <= 8),
        ("clipmap_levels", r.clipmap_levels <= 4),
        (
            "clipmap_size",
            (1..=192).contains(&r.clipmap_size) && r.clipmap_size.is_multiple_of(8),
        ),
        (
            "froxels",
            r.froxels[0] <= 320 && r.froxels[1] <= 180 && r.froxels[2] <= 128,
        ),
        ("limb_divisor", matches!(r.limb_divisor, 1 | 2 | 4)),
        ("limb_steps", r.limb_steps <= 96),
    ] {
        if !ok {
            return Err(format!("invalid graphics.custom.{key}"));
        }
    }
    Ok(())
}
