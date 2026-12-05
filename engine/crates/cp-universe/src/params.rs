//! Body data lives alongside the compatible body definitions. Generator parameters are opaque.
use crate::{AtmosphereDef, BodyDef, BodyKind, Photometry, StarLight};
use cp_core::hash::hash_bytes;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub struct BodyDetails {
    pub atmosphere: Option<AtmosphereDef>,
    pub photometry: Photometry,
    pub star_light: Option<StarLight>,
    pub generator_params: ParamTable,
}
impl BodyDetails {
    pub(crate) fn validate(&self, body: &BodyDef, i: usize) -> Result<(), crate::DefinitionError> {
        let error = |field, msg| crate::DefinitionError::body(i, field, msg);
        let positive = |x: f64| x.is_finite() && x > 0.0;
        if !positive(self.photometry.albedo) || self.photometry.albedo > 1.0 {
            return Err(error("albedo", "must be in (0, 1]"));
        }
        if !self.photometry.tint.iter().all(|v| (0.0..=1.0).contains(v))
            || !self.photometry.tint.contains(&1.0)
        {
            return Err(error(
                "tint",
                "must be linear RGB normalised to a peak of one",
            ));
        }
        if self.star_light.is_some() != (body.kind == BodyKind::Star) {
            return Err(error(
                "temperature_k",
                "only the star has stellar light data",
            ));
        }
        if body.kind == BodyKind::Star && !self.generator_params.0.is_empty() {
            return Err(error(
                "generator_params",
                "the star has no terrain generator",
            ));
        }
        if let Some(s) = self.star_light {
            if !(500.0..=1e6).contains(&s.temperature) {
                return Err(error("temperature_k", "must be in 500..=1000000 K"));
            }
            if !positive(s.luminosity_solar) {
                return Err(error("luminosity_solar", "must be positive and finite"));
            }
        }
        if self.atmosphere.is_some() != (body.atmosphere_height() > 0.0) {
            return Err(error(
                "atmosphere",
                "air data requires a positive atmosphere height",
            ));
        }
        if let Some(a) = &self.atmosphere {
            if a.top != body.atmosphere_height() {
                return Err(error(
                    "atmosphere_height_m",
                    "air top must match the body's atmosphere height",
                ));
            }
            for (field, v) in [
                ("atmosphere.surface_density_kg_m3", a.surface_density),
                ("atmosphere.scale_height_m", a.scale_height),
                ("atmosphere.taper_m", a.taper),
            ] {
                if !positive(v) {
                    return Err(error(field, "must be positive and finite"));
                }
            }
            if a.taper > a.top {
                return Err(error("atmosphere.taper_m", "cannot exceed the air top"));
            }
            for (field, v) in [
                ("atmosphere.extinction", Some(a.extinction)),
                ("atmosphere.rayleigh_per_m", a.rayleigh),
                ("atmosphere.absorption_per_m", a.absorption),
                ("atmosphere.tint", a.tint),
            ] {
                if v.is_some_and(|rgb| !rgb.into_iter().all(positive)) {
                    return Err(error(field, "requires three positive finite channels"));
                }
            }
            for (field, v) in [
                ("atmosphere.mie_per_m", a.mie),
                ("atmosphere.mie_g", a.mie_g),
            ] {
                if v.is_some_and(|x| !positive(x)) {
                    return Err(error(field, "must be positive and finite"));
                }
            }
        }
        Ok(())
    }

    pub fn for_body(body: &BodyDef) -> Self {
        let top = body.atmosphere_height();
        Self {
            atmosphere: (top > 0.0).then(|| AtmosphereDef::for_top(top)),
            photometry: Photometry {
                albedo: if body.kind == BodyKind::Moon {
                    0.12
                } else {
                    0.30
                },
                tint: [1.0; 3],
            },
            star_light: (body.kind == BodyKind::Star).then(StarLight::default),
            generator_params: ParamTable::default(),
        }
    }
}
/// Sorted generator keys, including nested inline tables.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ParamTable(pub BTreeMap<String, ParamValue>);

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum ParamValue {
    String(String),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Array(Vec<ParamValue>),
    Table(ParamTable),
}

fn length(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&(n as u64).to_le_bytes());
}
fn string(out: &mut Vec<u8>, s: &str) {
    length(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

impl ParamTable {
    pub fn get(&self, key: &str) -> Option<&ParamValue> {
        self.0.get(key)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ParamValue)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
    pub fn write_canonical(&self, out: &mut Vec<u8>) {
        length(out, self.0.len());
        for (k, v) in self.iter() {
            string(out, k);
            v.write_canonical(out);
        }
    }
    pub fn hash(&self) -> u64 {
        let mut bytes = Vec::new();
        self.write_canonical(&mut bytes);
        hash_bytes(&bytes)
    }
}
impl ParamValue {
    fn write_canonical(&self, out: &mut Vec<u8>) {
        match self {
            Self::String(s) => {
                out.push(0);
                string(out, s)
            }
            Self::Integer(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes())
            }
            Self::Float(f) => {
                out.push(2);
                out.extend_from_slice(&f.to_bits().to_le_bytes())
            }
            Self::Boolean(b) => out.extend_from_slice(&[3, u8::from(*b)]),
            Self::Array(a) => {
                out.push(4);
                length(out, a.len());
                for v in a {
                    v.write_canonical(out)
                }
            }
            Self::Table(t) => {
                out.push(5);
                t.write_canonical(out)
            }
        }
    }
}
