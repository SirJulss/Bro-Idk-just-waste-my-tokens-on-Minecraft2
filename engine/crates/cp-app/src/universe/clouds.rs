//! E5 fixed cloud layers in body coordinates. The player can disable the
//! layer independently of the body's atmosphere, including on airless Cinder.

use super::light::LightFrame;
use crate::content_check::{Reader, pack_dir, pack_for};
use cp_core::{
    hash::{hash_combine, hash_str},
    ids::BodyId,
    math::DVec3,
};
use cp_render::{
    atmosphere::{WIDTH_STEP, Weather},
    bodies::MAX_LIGHT_SLOTS as MAX_SLOTS,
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
    /// Art direction: how far the eye adapts to the shade under the layer. At 1 the ground
    /// looks as bright as in the sun, at 0 it keeps the whole shade.
    #[serde(default = "Layer::adapted")]
    adapt: f32,
    /// Art direction: share of the sky under cloud in live frames, where one weather gathers the
    /// clouds into fields. Without it `coverage` counts, which frames at fixed exposure keep.
    cover: Option<f32>,
    /// Art direction: which of eight patterns a live frame shows. Without it the seed decides.
    pattern: Option<u32>,
}

impl Layer {
    fn adapted() -> f32 {
        1.
    }

    /// The mean cover of live frames. Heimat's row states the clear share (E4's convention).
    fn mean_cover(self) -> f32 {
        self.cover.unwrap_or(if self.seed == 0 {
            1. - self.coverage
        } else {
            self.coverage
        })
    }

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

/// A body's layer as the meter sees it: the shade under the clouds over a place, matching the
/// cloud shadow on the ground (`e5_cloud_shadow`) as far as the eye adapts to it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ceiling {
    base: f64,
    middle: f64,
    coverage: f32,
    /// Share of the sun that full cover keeps from the ground.
    block: f64,
    adapt: f64,
    weather: Option<Weather>,
}

impl Ceiling {
    /// Height of the base and share of the sun's light under the layer, for the place `local` in
    /// body axes at the height `alt`. The cover is that of the broad weather overhead. It changes
    /// over kilometres, so the exposure does not follow a single heap.
    pub(super) fn at(&self, local: DVec3, up: DVec3, alt: f64) -> [f64; 2] {
        let overhead = local + up * (self.middle - alt);
        let cover = self.weather.map_or(0., |weather| {
            f64::from(weather.local_cover(overhead.as_vec3()))
        });
        [self.base, (1. - self.block * cover).powf(self.adapt)]
    }

    /// Share of a body's light that comes through the broad weather along `direction` to an eye
    /// at `local`, `alt` metres up. 1 from the layer's base on and towards the horizon.
    pub(super) fn through(&self, local: DVec3, up: DVec3, alt: f64, direction: DVec3) -> f64 {
        let rise = direction.dot(up);
        if alt >= self.base || rise < 0.05 {
            return 1.;
        }
        let at = local + direction * ((self.middle - alt) / rise);
        let cover = self
            .weather
            .map_or(0., |weather| f64::from(weather.local_cover(at.as_vec3())));
        1. - self.block * cover
    }

    /// Estimate 1 - cloud alpha on the displayed ray in body axes. One sample of
    /// the clipped slab, at the representative profile height of e5_cloud_cover.
    pub(super) fn eyepiece(
        &self,
        gravity: &cp_universe::GravityField,
        eye: DVec3,
        alt: f64,
        ray: DVec3,
    ) -> f64 {
        let Some(weather) = self.weather else {
            return 1.;
        };
        let up = gravity.up(eye);
        let rise = up.dot(ray);
        let depth = 2. * (self.middle - self.base);
        let top = self.base + depth;
        if rise <= 0. || alt >= top || depth <= 0. {
            return 1.;
        }
        let mu = rise.max(0.05);
        let left = ((top - alt) / depth).min(1.);
        let distance = (top - alt - 0.5 * left * depth) / mu;
        let mark = eye + ray * distance;
        let closed = self.coverage >= cp_render::atmosphere::CLOSED;
        let (density, core) = if self.coverage >= 1. {
            (1., 1.)
        } else {
            // e5_weather and e5_cloud_field, with the fitted live word.
            let h = 1. - 0.65 * left;
            let lift = if closed { 0. } else { 0.12 * h * h };
            let edge = 0.05 + 0.8 * f64::from(weather.word() & 127) / 127. + lift;
            let delta = f64::from(weather.weather(mark.as_vec3())) - edge;
            let (reach, scale) = if closed { (0.16, 0.5) } else { (0.095, 0.2) };
            (
                super::smooth(-0.045, reach, delta),
                (delta / scale).clamp(0., 1.),
            )
        };
        // Full-crossing envelope, core extinction and final visibility of the
        // foreground. Fade the tangent-plane estimate out at grazing incidence.
        let tau = 3. * 0.85 * left * density * (1. + 2.5 * core) / mu;
        let mut share = super::smooth(0., 0.05, rise);
        if !closed {
            let lean = up.abs().max_element();
            share *= super::smooth(0.8 * lean, 0.99 * lean, gravity.up(mark).dot(up))
                * (-distance / 30_000.).exp();
        }
        1. - share * (1. - (-tau).exp())
    }
}

/// One knot of [`AirLook::gain`]: the sun's elevation in degrees, the gain of the sky's own
/// scattering in linear RGB, that of the haze's forward scattering, and the share of the gain
/// that the sky's light on the ground and on the clouds takes.
type Knot = [f64; 6];

/// Art direction of a body's air in live frames, not physics: the optics in `systems/home.toml`
/// stay what every fixed-exposure frame measures. A gain of 1 is the physical light.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AirLook {
    /// Sorted by elevation. The first knot is neutral, so that no night is touched.
    gain: Vec<Knot>,
    /// Share of the haze's sunlight that leaves it evenly in all directions, by day. Higher
    /// orders of scattering do that in real haze: they whiten the horizon and distant land.
    mist: f64,
    /// Gain of the gas (RGB) and of the haze's forward lobe for an eye in orbit.
    orbit: [f64; 4],
}

/// The gains above 1 of [`AirLook`] in one frame.
#[derive(Clone, Copy)]
pub(super) struct AirGain {
    pub(super) air: [f64; 4],
    pub(super) fill: [f64; 3],
    pub(super) mist: f64,
    /// The fill is this share of the mean between the gain and its luminance.
    pub(super) share: f64,
}

impl AirLook {
    fn valid(&self) -> bool {
        self.gain.first().is_some_and(|k| k[1..5] == [1.; 4])
            && self.gain.windows(2).all(|w| w[0][0] < w[1][0])
            && self.gain.iter().all(|k| {
                (-90. ..=90.).contains(&k[0])
                    && k[1..5].iter().all(|g| (0. ..=32.).contains(g))
                    && (0. ..=1.).contains(&k[5])
            })
            && (0. ..=4.).contains(&self.mist)
            && self.orbit.iter().all(|g| (0. ..=32.).contains(g))
    }

    /// The gains above 1 for the sun at `elevation` degrees. `ground` is the share of an eye on
    /// the ground under an open sun, `orbit` that of one in space.
    pub(super) fn at(&self, elevation: f64, ground: f64, orbit: f64) -> AirGain {
        let next = self.gain.partition_point(|k| k[0] <= elevation);
        let b = self.gain[next.min(self.gain.len() - 1)];
        let a = self.gain[next.saturating_sub(1)];
        let t = if b[0] > a[0] {
            super::smooth(a[0], b[0], elevation)
        } else {
            0.
        };
        let air: [f64; 4] = std::array::from_fn(|i| a[i + 1] + (b[i + 1] - a[i + 1]) * t - 1.);
        // A grey that leans to the warm side: the light of the sky is blue by itself, and a blue
        // gain on top turned green ground in the shade teal.
        let luma = 0.2126 * air[0] + 0.7152 * air[1] + 0.0722 * air[2];
        let fill = a[5] + (b[5] - a[5]) * t;
        AirGain {
            air: std::array::from_fn(|i| ground * air[i] + orbit * (self.orbit[i] - 1.)),
            fill: std::array::from_fn(|i| {
                ground * fill * (0.1 * air[i] + [1.02, 0.9, 0.6][i] * luma)
            }),
            share: fill,
            mist: ground * self.mist * super::smooth(0., 20., elevation),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CloudTable {
    layers: BTreeMap<String, Layer>,
    #[serde(default)]
    air: BTreeMap<String, AirLook>,
    /// Fitted to the bodies of the system (`fit_weather`).
    #[serde(skip)]
    weather: BTreeMap<String, Weather>,
}

impl CloudTable {
    fn parse(source: &str) -> Result<Self, String> {
        let table: Self = toml::from_str(source).map_err(|why| why.to_string())?;
        if table.layers.is_empty() {
            return Err("empty cloud table".into());
        }
        if let Some((key, _)) = table.air.iter().find(|(_, look)| !look.valid()) {
            return Err(format!("invalid air look for {key}"));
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
                && (0. ..=1.).contains(&layer.adapt)
                && layer.pattern.is_none_or(|p| p < 8)
                && layer.cover.is_none_or(|c| (0. ..=1.).contains(&c))
                && layer.color.iter().all(|c| (0. ..=1.).contains(c)))
            {
                return Err(format!("invalid cloud layer for {key}"));
            }
        }
        Ok(table)
    }

    fn read() -> Result<Self, String> {
        if let Some(pack) = pack_dir(pack_for(Reader::RenderTables, None)) {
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
        let mut table = Self::read().map_err(super::failure)?;
        table.validate_system(sys).map_err(super::failure)?;
        table.fit_weather(sys);
        Ok(table)
    }

    fn validate_system(&self, sys: &SystemDef) -> Result<(), String> {
        for key in self.layers.keys().chain(self.air.keys()) {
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
            h = hash_combine(h, l.pattern.map_or(u64::MAX, u64::from));
            for value in [
                l.base_m,
                l.top_m,
                l.coverage,
                l.width_m,
                l.adapt,
                l.mean_cover(),
            ]
            .into_iter()
            .chain(l.color)
            {
                h = hash_combine(h, u64::from(value.to_bits()));
            }
        }
        for (key, look) in &self.air {
            h = hash_combine(h, hash_str(key));
            for value in look
                .gain
                .iter()
                .flatten()
                .chain([&look.mist])
                .chain(&look.orbit)
            {
                h = hash_combine(h, value.to_bits());
            }
        }
        h
    }

    /// What the meter expects of a body's layer. None for a clear sky.
    pub(super) fn ceiling(&self, key: &str, sea_level: f64) -> Option<Ceiling> {
        let layer = self.layers.get(key).filter(|l| l.coverage > 0.)?;
        let [base, top] = layer.heights(key, sea_level).map(f64::from);
        let dark = 1. - f64::from(layer.color.into_iter().fold(0., f32::max));
        Some(Ceiling {
            base,
            middle: 0.5 * (base + top),
            coverage: layer.coverage,
            block: 0.75 + 0.17 * dark * dark,
            adapt: f64::from(layer.adapt),
            weather: self.weather.get(key).copied(),
        })
    }

    pub(super) fn air_look(&self, key: &str) -> Option<AirLook> {
        self.air.get(key).cloned()
    }

    /// Mean live cover and equivalent Lambert albedo of the cloud tops seen from orbit.
    /// The orbital shader's e5_cloud_far gives radiance per unit irradiance.
    pub(super) fn reflection(&self, key: &str) -> Option<(f64, DVec3)> {
        let layer = self.layers.get(key).filter(|l| l.coverage > 0.)?;
        let cover = layer.mean_cover();
        let white = if cover >= cp_render::atmosphere::CLOSED {
            0.42
        } else {
            0.52
        };
        let colour = DVec3::from_array(layer.color.map(f64::from));
        Some((f64::from(cover), colour * (white * std::f64::consts::PI)))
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
        // A live deck counts as closed or broken by its live cover, the same as from space.
        let live = layer.mean_cover();
        let closed = cp_render::atmosphere::CLOSED;
        let coverage = if light.from_space && (live >= closed) != (layer.coverage >= closed) {
            live
        } else {
            layer.coverage
        };
        data.reserved_tail[0] = [base, top, coverage, layer.width_m].map(f32::to_bits);
        let [r, g, b] = layer.color.map(f32::to_bits);
        data.reserved_tail[1] = [r, g, b, layer.seed];
    }

    /// The weather of every body with a layer, one field for the clouds over the ground and for
    /// the cover seen from space.
    fn fit_weather(&mut self, sys: &SystemDef) {
        for (key, layer) in self.layers.iter().filter(|(_, l)| l.coverage > 0.) {
            let Some(cube) = sys.find(key).and_then(|id| sys.body(id).cube()) else {
                continue;
            };
            let [base, top] = layer.heights(key, cube.sea_level);
            let weather = Weather::fit(
                cube.half_edge() as f32,
                0.5 * (base + top),
                layer.width_m,
                layer.mean_cover(),
                layer.color,
                layer.pattern.unwrap_or(layer.seed),
            );
            self.weather.insert(key.clone(), weather);
        }
    }

    /// Live frames only (`LightFrame::from_space`, light.rs). The measured ones stay at zero.
    pub(super) fn apply_space(
        &self,
        light: &mut LightFrame,
        sys: &SystemDef,
        ids: impl Iterator<Item = BodyId>,
        env: Option<BodyId>,
        enabled: bool,
    ) {
        let data = &mut light.data;
        data.reserved_tail[14..].fill([0; 4]);
        data.reserved_header[5][3] = 0;
        if !enabled || !light.from_space {
            return;
        }
        let mut words = [0; MAX_SLOTS];
        for (index, id) in ids.enumerate() {
            let slot = super::slot(index, id, env);
            if let (Some(weather), Some(word)) =
                (self.weather.get(&sys.body(id).key), words.get_mut(slot))
            {
                *word = weather.word();
            }
        }
        // The shader counts the bits below a slot to find its word.
        let covered = words.iter().enumerate().filter(|(_, word)| **word != 0);
        for (rank, (slot, &word)) in covered.take(8).enumerate() {
            data.reserved_tail[14 + rank / 4][rank % 4] = word;
            data.reserved_header[5][3] |= 1 << slot;
            if slot == 0 {
                // The word holds the width in steps. Both distances must read the same one.
                let width = f32::from_bits(data.reserved_tail[0][3]);
                let steps = (width / WIDTH_STEP).clamp(1., 31.).round();
                data.reserved_tail[0][3] = (steps * WIDTH_STEP).to_bits();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_check::{Pack, source_systems};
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
    fn the_look_of_the_air_is_neutral_at_night_and_bounded_by_its_knots() {
        let data = CloudTable::parse(DEFAULTS).unwrap();
        for (key, look) in &data.air {
            for elevation in [-90., -20., -19.] {
                let gain = look.at(elevation, 1., 0.);
                assert_eq!(
                    (gain.air, gain.fill, gain.mist),
                    ([0.; 4], [0.; 3], 0.),
                    "{key}"
                );
            }
            // Neither the ground nor space: the physical light.
            let none = look.at(45., 0., 0.);
            assert_eq!((none.air, none.fill, none.mist), ([0.; 4], [0.; 3], 0.));
            let mut old = look.at(-19., 1., 0.).air;
            for i in 1..=1280 {
                let new = look.at(-19. + f64::from(i) * 0.05, 1., 0.).air;
                for (a, b) in old.into_iter().zip(new) {
                    assert!((a - b).abs() < 0.25 && b > -1., "{key} jumps at step {i}");
                }
                old = new;
            }
        }
        let home = &data.air[HEIMAT];
        let noon = home.at(45., 1., 0.);
        assert!(noon.air[2] > noon.air[0] && noon.fill[2] < noon.air[2]);
        assert!(home.at(45., 0., 1.).air[3] < -0.5);
        let text = DEFAULTS.replace(
            "[-19.0, 1.0, 1.0, 1.0, 1.0, 0.0]",
            "[-19.0, 1.0, 1.0, 1.1, 1.0, 0.0]",
        );
        assert!(CloudTable::parse(&text).is_err(), "nights stay physical");
    }

    #[test]
    fn every_layer_has_one_weather_with_the_cover_of_its_row() {
        let path = source_systems(Pack::Live);
        let (sys, _) = load_body(&path, HEIMAT).unwrap();
        let data = CloudTable::load(&sys).unwrap();
        for (key, layer) in &data.layers {
            let Some(weather) = data.weather.get(key) else {
                assert_eq!(layer.coverage, 0., "{key}");
                continue;
            };
            let cover = layer.mean_cover();
            let mean = weather.mean_cover();
            assert!((mean - cover).abs() < 0.02, "{key}: {mean} for {cover}");
        }
    }

    #[test]
    fn the_meter_sees_the_cover_over_its_own_place() {
        let path = source_systems(Pack::Live);
        let (sys, _) = load_body(&path, HEIMAT).unwrap();
        let data = CloudTable::load(&sys).unwrap();
        assert!(data.ceiling("cubeplanet:kiesel", 0.).is_none());
        // The shares under the layer along a line over the middle of the upper face.
        let walk = |key: &str| {
            let half = sys.body(sys.find(key).unwrap()).cube().unwrap().half_edge();
            let ceiling = data.ceiling(key, 0.).unwrap();
            (0..400)
                .map(|i| {
                    let x = (f64::from(i) / 200. - 1.) * 0.9 * half;
                    ceiling.at(DVec3::new(x, half, 0.1 * half), DVec3::Y, 0.)[1]
                })
                .collect::<Vec<_>>()
        };
        let bounds = |shares: &[f64]| {
            shares.iter().fold([1_f64, 0.], |[low, high], &share| {
                [low.min(share), high.max(share)]
            })
        };
        // Clear and overcast stretches on Heimat, and no jump on the way from one to the other.
        let home = walk(HEIMAT);
        let [low, high] = bounds(&home);
        assert!(low < 0.5 && high > 0.8, "{low} to {high}");
        assert!(home.windows(2).all(|pair| (pair[1] - pair[0]).abs() < 0.12));
        // Zephyr's ceiling shades almost every place. Cinder's leaves the eye as it was, so the
        // land under the ash stays dark.
        let [low, high] = bounds(&walk("cubeplanet:zephyr"));
        assert!((0.25..0.35).contains(&low) && high < 0.6, "{low} to {high}");
        assert_eq!(bounds(&walk("cubeplanet:cinder")), [1., 1.]);
    }

    #[test]
    fn the_light_through_the_weather_is_that_over_the_point_the_sight_line_meets() {
        let path = source_systems(Pack::Live);
        let (sys, id) = load_body(&path, HEIMAT).unwrap();
        let data = CloudTable::load(&sys).unwrap();
        let half = sys.body(id).cube().unwrap().half_edge();
        let ceiling = data.ceiling(HEIMAT, 0.).unwrap();
        let up = DVec3::Y;
        let slant = DVec3::new(0.6, 0.8, 0.);
        let mut range = [1_f64, 0.];
        for i in 0..200 {
            let eye = DVec3::new((f64::from(i) / 100. - 1.) * 0.7 * half, half, 0.1 * half);
            let share = ceiling.through(eye, up, 0., slant);
            // The same place straight overhead.
            let under = eye + DVec3::X * (0.75 * ceiling.middle);
            assert!((share - ceiling.through(under, up, 0., up)).abs() < 1e-6);
            range = [range[0].min(share), range[1].max(share)];
            assert_eq!(ceiling.through(eye, up, ceiling.base, slant), 1.);
            assert_eq!(ceiling.through(eye, up, 0., DVec3::X), 1.);
        }
        assert!(range[0] < 0.5 && range[1] > 0.8, "{range:?}");
    }

    #[test]
    fn eyepiece_sees_a_heap_in_a_mostly_clear_region() {
        let path = source_systems(Pack::Live);
        let (sys, home) = load_body(&path, HEIMAT).unwrap();
        let data = CloudTable::load(&sys).unwrap();
        let layer = data.ceiling(HEIMAT, 0.).unwrap();
        let g = sys.gravity(home);
        let eye = DVec3::new(-679.5, 1584.5, 20_485.7);
        let ray = DVec3::new(-0.621_607_004, -0.174_342_843, 0.763_681_416).normalize();
        let at = |p, d| layer.eyepiece(g, p, g.altitude(p), d);
        assert!(layer.through(eye, DVec3::Z, g.altitude(eye), ray) > 0.9);
        // Two-tap reference including the final distance fade, before raster filtering.
        assert!((at(eye, ray) - 0.073635).abs() < 0.001);
        assert_eq!(at(eye, -ray), 1.);
        assert_eq!(at(eye, DVec3::X), 1.);
        assert_eq!(at(eye + DVec3::Z * 2000., ray), 1.);
        let full = Ceiling {
            coverage: 1.,
            ..layer
        };
        let dark = full.eyepiece(g, eye, g.altitude(eye), DVec3::Z);
        assert!((dark - (-8.925_f64).exp()).abs() < 1e-10);
        let t = |x: f64| at(eye, (ray + DVec3::X * x).normalize());
        assert_eq!(t(-0.6), 1.);
        for i in -600..=200 {
            let x = f64::from(i) / 1000.;
            assert!((0. ..=1.).contains(&t(x)));
            assert!((t(x + 1e-7) - t(x)).abs() < 0.001);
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
        let path = source_systems(Pack::Live);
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
