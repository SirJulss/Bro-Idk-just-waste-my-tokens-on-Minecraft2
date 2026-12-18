//! E5 fixed cloud layers in body coordinates. The player can disable the
//! layer independently of the body's atmosphere, including on airless Cinder.

use super::light::LightFrame;
use cp_core::{
    hash::{hash_combine, hash_str},
    ids::BodyId,
};
use cp_universe::SystemDef;
use serde::Deserialize;
use std::collections::BTreeMap;

const DEFAULTS: &str = include_str!("../../../../content/base/render/clouds.toml");

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    base_m: f32,
    top_m: f32,
    coverage: f32,
    color: [f32; 3],
    seed: u32,
    width_m: f32,
}

impl Layer {
    // Cinder's local ash ceiling follows its reference level until it
    // receives a climate profile. Other rows are relative to the sea.
    fn heights(self, key: &str, sea_level: f64) -> [f32; 2] {
        let datum = if key == "cubeplanet:cinder" {
            0.
        } else {
            sea_level
        };
        [self.base_m, self.top_m].map(|h| (f64::from(h) + datum) as f32)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloudTable {
    layers: BTreeMap<String, Layer>,
}

impl CloudTable {
    fn parse(source: &str) -> Result<Self, String> {
        let table: Self = toml::from_str(source).map_err(|why| why.to_string())?;
        if table.layers.is_empty() {
            return Err("empty cloud table".into());
        }
        for (key, layer) in &table.layers {
            let valid = |part: &str| {
                !part.is_empty()
                    && part.bytes().all(|c| {
                        c.is_ascii_lowercase()
                            || c.is_ascii_digit()
                            || matches!(c, b'_' | b'-' | b'.' | b'/')
                    })
            };
            if !key
                .split_once(':')
                .is_some_and(|(namespace, name)| valid(namespace) && valid(name))
            {
                return Err(format!("invalid cloud body key {key}"));
            }
            if !(layer.base_m.is_finite()
                && layer.top_m.is_finite()
                && layer.base_m >= 0.
                && layer.top_m > layer.base_m
                && layer.width_m.is_finite()
                && layer.width_m > 0.
                && (0. ..=1.).contains(&layer.coverage)
                && layer.color.iter().all(|c| (0. ..=1.).contains(c)))
            {
                return Err(format!("invalid cloud layer for {key}"));
            }
        }
        Ok(table)
    }

    fn read() -> Result<Self, String> {
        if let Some(pack) = crate::content_check::default_pack_dir() {
            let path = pack.join("render/clouds.toml");
            match std::fs::read_to_string(&path) {
                Ok(source) => {
                    return Self::parse(&source)
                        .map_err(|why| format!("{}: {why}", path.display()));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        Self::parse(DEFAULTS).map_err(|why| format!("built-in render/clouds.toml: {why}"))
    }

    pub(crate) fn content_hash() -> Result<u64, String> {
        Ok(Self::read()?.fingerprint())
    }

    pub(super) fn load(sys: &SystemDef) -> Result<Self, crate::Failure> {
        let table = Self::read().map_err(super::failure)?;
        table.validate_system(sys).map_err(super::failure)?;
        Ok(table)
    }

    fn validate_system(&self, sys: &SystemDef) -> Result<(), String> {
        for key in self.layers.keys() {
            if sys.find(key).and_then(|id| sys.body(id).cube()).is_none() {
                return Err(format!("cloud layer refers to unknown cube {key}"));
            }
        }
        Ok(())
    }

    pub(super) fn fingerprint(&self) -> u64 {
        let mut h = hash_str("cubeplanet.clouds.v1");
        for (key, l) in &self.layers {
            h = hash_combine(h, hash_str(key));
            h = hash_combine(h, u64::from(l.seed));
            for value in [l.base_m, l.top_m, l.coverage, l.width_m]
                .into_iter()
                .chain(l.color)
            {
                h = hash_combine(h, u64::from(value.to_bits()));
            }
        }
        h
    }

    /// The two reserved E5 rows contain body-relative heights and the noise
    /// period in metres, then linear colour and an integer seed. No E4 upload
    /// calls this function. Zero coverage is the disabled representation.
    pub(super) fn apply(
        &self,
        light: &mut LightFrame,
        sys: &SystemDef,
        env: Option<BodyId>,
        enabled: bool,
    ) {
        light.clouds = 0.;
        let data = &mut light.data;
        data.reserved_tail[..2].fill([0; 4]);
        if !enabled || data.header[3] != 0 {
            return;
        }
        let Some(body) = env.map(|id| sys.body(id)) else {
            return;
        };
        let Some(layer) = self.layers.get(&body.key) else {
            return;
        };
        if layer.coverage <= 0. {
            return;
        }
        light.clouds = 1. - super::smooth(2000., 4000., f64::from(data.exposure_fill[2])) as f32;
        let sea_level = body.cube().map_or(0., |cube| cube.sea_level);
        let [base, top] = layer.heights(&body.key, sea_level);
        data.reserved_tail[0] = [base, top, layer.coverage, layer.width_m].map(f32::to_bits);
        let [r, g, b] = layer.color.map(f32::to_bits);
        data.reserved_tail[1] = [r, g, b, layer.seed];
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::cube::{HEIMAT, load_body};

    // Independent ray/plane oracle for the flat part of a face. C26
    // exercises the GPU's secant solver with the same two eye heights.
    struct CloudPath {
        start: f32,
        midpoint: f32,
        end: f32,
        share: f32,
    }

    fn cloud_path(layer: Layer, altitude: f32, vertical: f32) -> Option<CloudPath> {
        let bottom = layer.base_m - altitude;
        let top = layer.top_m - altitude;
        let depth = top - bottom;
        if vertical == 0. {
            return (bottom <= 0. && top >= 0.).then_some(CloudPath {
                start: 0.,
                midpoint: 0.,
                end: depth / 0.08,
                share: 0.5,
            });
        }
        let a = bottom / vertical;
        let b = top / vertical;
        let start = a.min(b).max(0.);
        let end = a.max(b);
        (end > start).then_some(CloudPath {
            start,
            midpoint: (0.5 * (a + b)).max(0.),
            end,
            share: ((end - start) * vertical.abs() / depth).clamp(0., 1.),
        })
    }

    #[test]
    fn a_camera_crossing_a_layer_can_still_aim_at_its_centre_and_only_sees_the_remaining_depth() {
        let data = CloudTable::parse(DEFAULTS).unwrap();
        for layer in data.layers.values().filter(|l| l.coverage > 0.) {
            let centre = 0.5 * (layer.base_m + layer.top_m);
            let target = cp_core::math::Vec3::new(220., 0., centre);
            for eye in [100., 800.] {
                let origin = cp_core::math::Vec3::Z * eye;
                let dir = (target - origin).normalize();
                let path = cloud_path(*layer, eye, dir.z).unwrap();
                assert!((origin + path.midpoint * dir - target).length() < 1.);
                assert!(path.start >= 0. && path.end > path.start);
                assert!(path.start <= path.midpoint && path.midpoint <= path.end);
            }
        }
        let z = data.layers["cubeplanet:zephyr"];
        let up = cloud_path(z, 800., 1.).unwrap();
        assert_eq!((up.start, up.midpoint, up.end), (0., 155., 470.));
        let down = cloud_path(z, 800., -1.).unwrap();
        assert_eq!((down.start, down.midpoint, down.end), (0., 0., 160.));
        let inside = cloud_path(z, 800., 0.).unwrap();
        assert!(inside.end.is_finite() && inside.end > 0.);
        assert!(cloud_path(z, z.top_m, 1.).is_none());
        assert!(cloud_path(z, z.base_m, -1.).is_none());
        for i in 0..=64 {
            let fraction = i as f32 / 64.;
            let eye = z.base_m + (z.top_m - z.base_m) * fraction;
            let upward = cloud_path(z, eye, 1.).map_or(0., |p| p.share);
            let downward = cloud_path(z, eye, -1.).map_or(0., |p| p.share);
            assert!((upward + downward - 1.).abs() < 1e-6);
            assert!((downward - fraction).abs() < 1e-6);
        }
    }

    #[test]
    fn cloud_heights_follow_custom_sea_levels_except_airless_cinder() {
        let data = CloudTable::parse(DEFAULTS).unwrap();
        let home = data.layers[HEIMAT];
        assert_eq!(home.heights(HEIMAT, -250.), [1350., 1650.]);
        let cinder = data.layers["cubeplanet:cinder"];
        assert_eq!(
            cinder.heights("cubeplanet:cinder", 250.),
            [cinder.base_m, cinder.top_m]
        );
    }

    #[test]
    fn cloud_table_matches_the_eight_cubes_and_keeps_cinder_airless() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, _) = load_body(&path, HEIMAT).unwrap();
        let data = CloudTable::load(&sys).unwrap();
        assert_eq!(data.layers.len(), 8);
        let home = data.layers[HEIMAT];
        assert_eq!(
            (home.base_m, home.top_m, home.coverage),
            (1600., 1900., 0.54)
        );
        for key in ["cubeplanet:kiesel", "cubeplanet:relikt"] {
            assert_eq!(data.layers[key].coverage, 0.);
        }
        let ash = data.layers["cubeplanet:cinder"];
        assert!(
            sys.atmosphere(sys.find("cubeplanet:cinder").unwrap())
                .is_none()
        );
        assert!((0.92..=0.96).contains(&ash.coverage));
        assert!((1000. ..=3000.).contains(&ash.width_m));
        assert!(data.layers["cubeplanet:zephyr"].top_m < 1500.);
        assert_eq!(
            data.fingerprint(),
            crate::settings::Settings::for_tier(cp_render::settings::Tier::High)
                .unwrap()
                .clouds_hash
        );
        let mut bad = data;
        let ash = bad.layers.remove("cubeplanet:cinder").unwrap();
        bad.layers.insert("cubeplanet:unknown".into(), ash);
        assert!(bad.validate_system(&sys).is_err());
    }

    #[test]
    fn cloud_table_validates_numbers_and_hashes_semantic_values_in_key_order() {
        let row = "[layers.\"cubeplanet:test\"]\nbase_m=100.0\ntop_m=200.0\ncoverage=0.5\ncolor=[0.6,0.7,0.8]\nseed=44\nwidth_m=1100.0\n";
        let other = row.replace("test", "other");
        let expected = CloudTable::parse(&format!("{row}{other}"))
            .unwrap()
            .fingerprint();
        assert_eq!(
            CloudTable::parse(&format!("{other}{row}"))
                .unwrap()
                .fingerprint(),
            expected
        );
        assert_ne!(
            CloudTable::parse(&format!("{other}{}", row.replace("seed=44", "seed=1")))
                .unwrap()
                .fingerprint(),
            expected
        );
        for (old, new) in [
            ("100.0\ntop_m", "200.0\ntop_m"),
            ("0.5", "nan"),
            ("0.5", "1.1"),
            ("0.6", "-0.1"),
            ("1100.0", "0.0"),
            ("test", ""),
            ("seed=44", "seed=-2"),
        ] {
            assert!(CloudTable::parse(&row.replace(old, new)).is_err(), "{new}");
        }
    }
}
