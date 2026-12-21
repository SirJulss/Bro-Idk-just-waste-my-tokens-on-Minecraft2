//! Content fingerprints and the key dictionary used by saved scene and body references.
use crate::{BodyDef, BodyDetails, BodyShape, Rotation, SystemDef};
use cp_core::{hash::hash_bytes, ids::BodyId};

#[derive(Debug, thiserror::Error)]
#[error("invalid body identity")]
pub struct IdentityError;

/// Length-delimited UTF-8, also used in the on-disk body dictionary.
fn string(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(
        &u32::try_from(s.len())
            .expect("content key or name fits u32")
            .to_le_bytes(),
    );
    out.extend_from_slice(s.as_bytes());
}
fn numbers(out: &mut Vec<u8>, xs: impl IntoIterator<Item = f64>) {
    for x in xs {
        out.extend_from_slice(&x.to_le_bytes());
    }
}
fn optional<T>(out: &mut Vec<u8>, value: Option<T>, write: impl FnOnce(&mut Vec<u8>, T)) {
    out.push(u8::from(value.is_some()));
    if let Some(v) = value {
        write(out, v);
    }
}
fn body_bytes(out: &mut Vec<u8>, system: &SystemDef, b: &BodyDef, d: &BodyDetails) {
    string(out, &b.key);
    string(out, &b.display_name);
    string(out, b.kind.name());
    optional(out, b.parent, |w, p| string(w, &system.body(p).key));
    match &b.shape {
        BodyShape::Sphere { radius } => {
            out.push(0);
            numbers(out, [*radius]);
        }
        BodyShape::Cube(c) => {
            out.push(1);
            out.extend(c.edge.to_le_bytes());
            numbers(out, [c.sea_level]);
            out.extend(c.grid_offset.to_le_bytes());
            numbers(out, [c.atmosphere_height]);
            string(out, &c.generator);
            out.extend(c.generator_seed.to_le_bytes());
        }
    }
    numbers(out, [b.surface_gravity, b.axial_tilt]);
    match b.rotation {
        Rotation::Uniform { period, phase } => {
            out.push(0);
            numbers(out, [period, phase]);
        }
        Rotation::Synchronous => out.push(1),
        Rotation::SynchronousToward(direction) => {
            out.push(2);
            numbers(out, direction);
        }
    }
    optional(out, b.orbit, |w, o| {
        numbers(
            w,
            [
                o.semi_major_axis,
                o.eccentricity,
                o.inclination,
                o.ascending_node,
                o.periapsis_argument,
                o.mean_anomaly_at_epoch,
            ],
        )
    });
    numbers(out, [d.photometry.albedo]);
    numbers(out, d.photometry.tint);
    optional(out, d.star_light, |w, s| {
        numbers(w, [s.temperature, s.luminosity_solar])
    });
    optional(out, d.atmosphere.as_ref(), |w, a| {
        numbers(w, [a.top, a.surface_density, a.scale_height, a.taper]);
        numbers(w, a.extinction);
        optional(w, a.rayleigh, numbers);
        optional(w, a.mie, |b, v| numbers(b, [v]));
        optional(w, a.mie_g, |b, v| numbers(b, [v]));
        optional(w, a.absorption, numbers);
        optional(w, a.tint, numbers);
    });
    d.generator_params.write_canonical(out);
}
impl SystemDef {
    /// FNV-1a over resolved settings and key-sorted definitions, with parents named by key.
    pub fn canonical_hash(&self) -> u64 {
        let mut out = Vec::new();
        string(&mut out, self.key());
        string(&mut out, self.display_name());
        numbers(&mut out, self.galactic_angles);
        numbers(&mut out, [self.distance_scale()]);
        optional(&mut out, self.placement(), |w, p| {
            w.extend(p.id.0.to_le_bytes());
            for s in p.position.sector {
                w.extend(s.to_le_bytes());
            }
            numbers(w, p.position.local.to_array());
        });
        let table = BodyTable::new(self);
        out.extend((table.keys.len() as u32).to_le_bytes());
        for (_, id) in table.keys {
            body_bytes(&mut out, self, self.body(id), self.details(id));
        }
        hash_bytes(&out)
    }
}
/// Stored indices retain their meaning when new bodies are inserted into the system.
#[derive(Debug)]
pub struct BodyTable {
    keys: Vec<(String, BodyId)>,
    indices: Vec<Option<u32>>,
}
impl BodyTable {
    fn bind(keys: Vec<(String, BodyId)>, count: usize) -> Self {
        let mut indices = vec![None; count];
        for (index, (_, id)) in keys.iter().enumerate() {
            indices[id.0 as usize] = Some(index as u32);
        }
        Self { keys, indices }
    }
    /// Build a fresh dictionary sorted by the UTF-8 bytes of the body keys.
    pub fn new(system: &SystemDef) -> Self {
        let mut keys: Vec<_> = system
            .ids()
            .map(|id| (system.body(id).key.clone(), id))
            .collect();
        keys.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self::bind(keys, system.body_count())
    }
    /// Index in this dictionary for a session-local body.
    pub fn persistent(&self, body: BodyId) -> Option<u32> {
        self.indices.get(body.0 as usize).copied().flatten()
    }
    /// Session-local id bound to a saved index.
    pub fn body(&self, index: u32) -> Option<BodyId> {
        self.keys.get(index as usize).map(|p| p.1)
    }
    /// Append a little-endian u32 count and length-prefixed UTF-8 keys.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend((self.keys.len() as u32).to_le_bytes());
        for (key, _) in &self.keys {
            string(out, key);
        }
    }
    /// Bind the saved dictionary to current ids, rejecting malformed or unknown keys.
    pub fn read(mut bytes: &[u8], system: &SystemDef) -> Result<Self, IdentityError> {
        fn count(b: &mut &[u8]) -> Result<usize, IdentityError> {
            let (word, rest) = b.split_first_chunk().ok_or(IdentityError)?;
            *b = rest;
            Ok(u32::from_le_bytes(*word) as usize)
        }
        let n = count(&mut bytes)?;
        if n > system.body_count() || n > bytes.len() / 4 {
            return Err(IdentityError);
        }
        let mut keys = Vec::with_capacity(n);
        for _ in 0..n {
            let len = count(&mut bytes)?;
            let key = std::str::from_utf8(bytes.split_off(..len).ok_or(IdentityError)?)
                .map_err(|_| IdentityError)?;
            if keys
                .last()
                .is_some_and(|(prev, _): &(String, BodyId)| prev.as_str() >= key)
            {
                return Err(IdentityError);
            }
            keys.push((key.to_owned(), system.find(key).ok_or(IdentityError)?));
        }
        if !bytes.is_empty() {
            return Err(IdentityError);
        }
        Ok(Self::bind(keys, system.body_count()))
    }
}
#[cfg(test)]
mod tests;
