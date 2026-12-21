//! Land files use a deliberately small TOML grammar. The registry and file
//! I/O stay with the caller. Each assignment occupies one line: bare keys,
//! double-quoted identifiers, decimal numbers and flat numeric arrays.
//! No escapes, dotted keys, exponents, digit separators or inline tables.
//! Every present section must be complete, including the palette.

use super::*;
use crate::growth::{Crown, Habit};
use crate::{
    CubeShape, PaletteKeys, PaletteRole, ROLE_COUNT, TerrainPalette, cube::shape::CubeFrame,
};
use cp_core::{block::BlockFlags, face::Face, ids::BlockStateId, math::DVec3};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
    str::FromStr,
};

/// The offending line of a land file. Missing fields name their section
/// header. Errors that concern the entire document name the first line.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("land line {line}: {message}")]
pub struct LandLoadError {
    /// One-based line number.
    pub line: usize,
    /// Field or section and the expected value.
    pub message: String,
}

type Read<T> = Result<T, LandLoadError>;

fn error(line: usize, message: impl ToString) -> LandLoadError {
    LandLoadError {
        line,
        message: message.to_string(),
    }
}

#[derive(Default)]
struct Table<'a> {
    header: &'a str,
    line: usize,
    fields: BTreeMap<&'a str, (usize, &'a str)>,
}

// Splitting on '#' is safe because the quoted identifiers cannot contain '#'.
fn tables(input: &str) -> Read<Vec<Table<'_>>> {
    let mut result = Vec::new();
    let mut table = Table {
        line: 1,
        ..Table::default()
    };
    let mut seen = BTreeSet::new();
    for (i, row) in input.lines().enumerate() {
        let line = i + 1;
        let text = row.split_once('#').map_or(row, |(s, _)| s).trim();
        if text.is_empty() {
            continue;
        }
        if text.starts_with('[') {
            if !text.starts_with("[[") && !seen.insert(text) {
                return Err(error(line, format!("duplicate table {text}")));
            }
            result.push(table);
            table = Table {
                header: text,
                line,
                ..Table::default()
            };
        } else {
            let (field, value) = text
                .split_once('=')
                .ok_or_else(|| error(line, "expected key = value"))?;
            let key = field.trim();
            if table.fields.insert(key, (line, value.trim())).is_some() {
                return Err(error(line, format!("duplicate key {key}")));
            }
        }
    }
    result.push(table);
    Ok(result)
}

fn decimal<T: FromStr>(s: &str) -> Option<T> {
    let abs = s.strip_prefix(['+', '-']).unwrap_or(s);
    let (whole, fraction) = abs
        .split_once('.')
        .map_or((abs, None), |(a, b)| (a, Some(b)));
    let digits = |v: &str| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit());
    if !digits(whole) || (whole.len() > 1 && whole.starts_with('0')) || !fraction.is_none_or(digits)
    {
        return None;
    }
    s.parse().ok()
}

impl<'a> Table<'a> {
    fn at(&self, key: &str) -> usize {
        self.fields.get(key).map_or(self.line, |(line, _)| *line)
    }

    fn take(&mut self, key: &str) -> Read<(usize, &'a str)> {
        self.fields
            .remove(key)
            .ok_or_else(|| error(self.line, format!("missing {key}")))
    }

    fn name(&mut self, key: &str) -> Read<&'a str> {
        let (line, value) = self.take(key)?;
        value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_./:+-".contains(&b))
            })
            .ok_or_else(|| error(line, format!("expected quoted identifier for {key}")))
    }

    fn number<T: FromStr + PartialOrd + std::fmt::Debug>(
        &mut self,
        key: &str,
        range: RangeInclusive<T>,
    ) -> Read<T> {
        let (line, value) = self.take(key)?;
        decimal(value)
            .filter(|v| range.contains(v))
            .ok_or_else(|| error(line, format!("{key} must be in {range:?}")))
    }

    fn numbers<T: FromStr>(&mut self, key: &str) -> Read<Vec<T>> {
        let (line, value) = self.take(key)?;
        let bad = || error(line, format!("expected numeric array for {key}"));
        let list = value
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .ok_or_else(bad)?
            .trim();
        let list = list.strip_suffix(',').unwrap_or(list);
        list.split(',')
            .map(|s| decimal(s.trim()).ok_or_else(bad))
            .collect()
    }

    fn array<T: FromStr, const N: usize>(&mut self, key: &str) -> Read<[T; N]> {
        let line = self.at(key);
        self.numbers(key)?
            .try_into()
            .map_err(|_| error(line, format!("{key} needs {N} values")))
    }

    fn fractions<const N: usize>(&mut self, key: &str) -> Read<[f64; N]> {
        let line = self.at(key);
        let a = self.array(key)?;
        if a.iter().any(|x| !(0.0..=1.).contains(x)) || (a.iter().sum::<f64>() - 1.).abs() >= 1e-12
        {
            return Err(error(
                line,
                format!("{key} must be non-negative and sum to 1"),
            ));
        }
        Ok(a)
    }

    fn transfer(&mut self, key: &str) -> Read<[f64; 2]> {
        let line = self.at(key);
        let [gain, offset] = self.array(key)?;
        if !(0.0..=8.).contains(&gain) || !(-8.0..=8.).contains(&offset) {
            return Err(error(
                line,
                format!("{key} requires gain 0..8 and offset -8..8"),
            ));
        }
        Ok([gain, offset])
    }

    fn noise(&mut self) -> Read<NoiseDef> {
        let line = self.at("spurs");
        let spurs: [f64; 3] = self.fractions("spurs")?;
        if spurs[0] < spurs[1] {
            return Err(error(line, "first spur share must be at least the second"));
        }
        let line = self.at("fracture_m");
        let fracture_m: [f64; 3] = self.array("fracture_m")?;
        if fracture_m.iter().any(|x| !(2.0..=1024.).contains(x))
            || fracture_m.windows(2).any(|p| p[0] <= p[1])
        {
            return Err(error(line, "fracture_m must decrease within 2..1024"));
        }
        let edge_share = if self.fields.contains_key("edge_share") {
            let line = self.at("edge_share");
            let [edge, corner] = self.array("edge_share")?;
            if !(0.0..=1.).contains(&edge) || !(0.0..=edge).contains(&corner) {
                return Err(error(line, "edge_share needs 0 <= corner <= edge <= 1"));
            }
            [edge, corner]
        } else {
            [1., 1.]
        };
        let sea_width = if self.fields.contains_key("sea_width") {
            let line = self.at("sea_width");
            let sizes = self.array("sea_width")?;
            if sizes.iter().any(|w| !(-1.0..=1.).contains(w)) {
                return Err(error(line, "sea_width requires six fractions in -1..1"));
            }
            sizes
        } else {
            [0.; 6]
        };
        let mut optional = |key: &str, high| {
            if self.fields.contains_key(key) {
                self.number(key, 0.0..=high)
            } else {
                Ok(0.)
            }
        };
        Ok(NoiseDef {
            sea_width,
            sea_depth_m: optional("sea_depth_m", 4096.)?,
            crest_m: optional("crest_m", 64.)?,
            edge_share,
            edge_m: optional("edge_m", 8192.)?,
            tread_m: optional("tread_m", 4.)?,
            lip_m: optional("lip_m", 32.)?,
            base_m: self.number("base_m", 256..=65536)?,
            octave: self.fractions("octave")?,
            cliff_mix: self.fractions("cliff_mix")?,
            fracture_m,
            fracture_mix: self.fractions("fracture_mix")?,
            mask: self.transfer("mask")?,
            ridge_width: self.number("ridge_width", f64::from_bits(1)..=16.)?,
            spurs,
            select: self.transfer("select")?,
            phase: self.transfer("phase")?,
            block_share: self.number("block_share", 0.0..=1.)?,
        })
    }

    fn offsets(&mut self, key: &str) -> Read<[f64; 6]> {
        let line = self.at(key);
        let offsets = self.array(key)?;
        if offsets.iter().any(|x| !(-1.0..=1.).contains(x)) {
            return Err(error(
                line,
                format!("climate offsets for {key} must lie in -1..1"),
            ));
        }
        Ok(offsets)
    }

    fn role(&mut self, key: &str, allowed: &[PaletteRole]) -> Read<PaletteRole> {
        let line = self.at(key);
        let name = self.name(key)?;
        allowed
            .iter()
            .find(|r| r.name() == name)
            .copied()
            .ok_or_else(|| error(line, format!("invalid {key} role {name}")))
    }

    fn landform(&mut self) -> Read<Landform> {
        use PaletteRole::*;
        let line = self.at("grid");
        let width = self.number("grid", 1..=4)?;
        if width == 3 {
            return Err(error(line, "grid must be 1, 2 or 4"));
        }
        let line = self.at("weights");
        let weights = self.array("weights")?;
        if weights.iter().any(|w| !(0.0..=1.).contains(w)) {
            return Err(error(line, "landform weights must lie in 0..1"));
        }
        let f = Landform {
            key: self.name("key")?.to_owned(),
            woodland: if self.fields.contains_key("woodland") {
                self.number("woodland", 0.0..=1.)?
            } else {
                0.
            },
            weights,
            cliff_share: self.number("cliff_share", 0.0..=1.)?,
            step: Step {
                height: self.number("height", 0..=64)?,
                riser: self.number("riser", 0.01..=1.)?,
            },
            mountain_share: self.number("mountain_share", 0.0..=1.)?,
            grid: ColumnGrid {
                width,
                jitter_m: self.number("jitter_m", 0.0..=4096.)?,
            },
            carve_m: self.number("carve_m", 0.0..=4096.)?,
            skin: Skin {
                top: self.role(
                    "top",
                    &[Grass, Stone, Gravel, Sand, Snow, Slate, Clay, Limestone],
                )?,
                rock: self.role("rock", &[Stone, Slate, Limestone])?,
                soil_m: self.number("soil_m", 0..=16)?,
                snow_m: self.number("snow_m", -4096..=4096)?,
                tree_density: self.number("tree_density", 0.0..=1.)?,
            },
        };
        if !f.valid() {
            return Err(error(self.line, "invalid landform"));
        }
        Ok(f)
    }

    fn habit(&mut self, index: usize) -> Read<Habit> {
        let line = self.at("key");
        let key = self.name("key")?;
        if trees::grown::KEYS.get(index) != Some(&key) {
            return Err(error(
                line,
                "expected oak, spruce, birch, cherry and bush, in order",
            ));
        }
        let line = self.at("crown");
        let crown = match self.name("crown")? {
            "dome" => Crown::Dome,
            "spire" => Crown::Spire,
            "oval" => Crown::Oval,
            "fan" => Crown::Fan,
            "mound" => Crown::Mound,
            _ => return Err(error(line, "unknown crown shape")),
        };
        if crown
            != [
                Crown::Dome,
                Crown::Spire,
                Crown::Oval,
                Crown::Fan,
                Crown::Mound,
            ][index]
        {
            return Err(error(line, "crown shape must match the species"));
        }
        Ok(Habit {
            crown,
            height: self.array("height")?,
            radius: self.number("radius", 0.5..=10.)?,
            fork: self.number("fork", 0.5..=34.)?,
            diameter: self.array("diameter")?,
            angle_deg: self.number("angle_deg", 0.0..=100.)?,
            gnarl: self.number("gnarl", 0.0..=0.5)?,
            points: self.number("points", 8..=180)?,
            influence: self.number("influence", 0.2..=12.)?,
            kill: self.number("kill", 0.2..=2.5)?,
            lump: self.number("lump", 0.2..=3.)?,
            aspect: self.number("aspect", 0.35..=1.6)?,
            leaves_per_m2: self.number("leaves_per_m2", 1.0..=50.)?,
        })
    }

    fn face(&mut self) -> Read<Face> {
        let line = self.at("face");
        match self.name("face")? {
            "+X" => Ok(Face::PosX),
            "-X" => Ok(Face::NegX),
            "+Y" => Ok(Face::PosY),
            "-Y" => Ok(Face::NegY),
            "+Z" => Ok(Face::PosZ),
            "-Z" => Ok(Face::NegZ),
            _ => Err(error(line, "expected one of +X -X +Y -Y +Z -Z")),
        }
    }

    fn interval(&mut self, key: &str) -> Read<[i32; 2]> {
        let line = self.at(key);
        let pair = self.array(key)?;
        if pair[0] >= pair[1] {
            return Err(error(
                line,
                format!("{key} needs two increasing coordinates"),
            ));
        }
        Ok(pair)
    }

    fn round(&mut self, r: f64) -> Read<RoundClass> {
        let line = self.at("metric");
        let metric = match self.name("metric")? {
            "round" => Metric::Round,
            "square" => Metric::Square,
            _ => return Err(error(line, "expected round or square")),
        };
        let line = self.at("distance");
        let distance: Vec<f64> = self.numbers("distance")?;
        if distance.len() < 2
            || distance[0] != 0.
            || !distance.iter().all(|d| d.is_finite())
            || distance.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(error(line, "knot distances must increase from zero"));
        }
        let line = self.at("height");
        let height: Vec<f64> = self.numbers("height")?;
        if height.len() != distance.len()
            || height.last() != Some(&0.)
            || height.iter().any(|h| !(-4096.0..=4096.).contains(h))
        {
            return Err(error(
                line,
                "one height per distance within -4096..4096, ending at zero",
            ));
        }
        let line = self.at("sites");
        let points: Vec<f64> = self.numbers("sites")?;
        let (groups, tail) = points.as_chunks::<5>();
        if !tail.is_empty() {
            return Err(error(
                line,
                "sites must be groups of x, y, z, radius and relief",
            ));
        }
        let mut sites = Vec::with_capacity(groups.len());
        for &[x, y, z, radius, relief] in groups {
            if ![x, y, z].iter().all(|v| v.abs() <= r)
                || ![x, y, z].iter().any(|v| v.abs() == r)
                || !(1.0..=2. * r).contains(&radius)
                || !(relief > 0. && relief <= 1.)
            {
                return Err(error(
                    line,
                    "site must be on the cube, with radius 1..edge and relief in (0,1]",
                ));
            }
            sites.push(Round {
                centre: DVec3::new(x, y, z),
                radius,
                relief,
            });
        }
        Ok(RoundClass {
            sites,
            knots: distance.into_iter().zip(height).collect(),
            metric,
            through: self.number("through", 0..=cp_core::coords::MAX_LOD_LEVEL)?,
            roughness_m: self.number("roughness_m", 0.0..=4096.)?,
        })
    }
}

struct File<'a> {
    def: LandDef,
    palette: PaletteKeys<'a>,
    lines: [usize; ROLE_COUNT],
}

fn parse(input: &str, cube: CubeShape) -> Read<File<'_>> {
    let r = CubeFrame::new(&cube).map_err(|e| error(1, e))?.half_edge();
    let mut def = LandDef {
        landforms: Vec::new(),
        ..LandDef::default()
    };
    let mut palette = PaletteKeys {
        keys: [""; ROLE_COUNT],
    };
    let mut lines = [0; ROLE_COUNT];
    let mut base_line = None;
    let mut weights_line = None;
    let mut climate = false;
    let mut habits = Vec::new();
    let mut autumn = None;
    for mut t in tables(input)? {
        let header = t.line;
        match t.header {
            "" => {
                if t.fields.contains_key("autumn_landform") {
                    autumn = Some((t.at("autumn_landform"), t.name("autumn_landform")?));
                }
                if t.fields.contains_key("start") {
                    let line = t.at("start");
                    def.start = Some(t.array("start")?);
                    if !def.valid_start(r) {
                        return Err(error(
                            line,
                            "start needs 12 m of clearance and a distinct aim on +Z",
                        ));
                    }
                }
                let line = t.at("rim");
                def.rim = match t.name("rim")? {
                    "sea" if cube.sea_level == 0. => Rim::Sea,
                    "dry" => Rim::Dry,
                    _ => {
                        return Err(error(
                            line,
                            "rim must be dry or sea (requires sea level zero)",
                        ));
                    }
                };
                def.macro_form = MacroForm {
                    datum: t.number("datum", -4096.0..=4096.)?,
                    hills: t.number("hills", 0.0..=4096.)?,
                    mountains: t.number("mountains", 0.0..=4096.)?,
                    shelf: None,
                };
            }
            "[palette]" => {
                for role in PaletteRole::ALL {
                    lines[role.index()] = t.at(role.name());
                    palette.keys[role.index()] = t.name(role.name())?;
                }
            }
            "[noise]" => {
                base_line = Some(t.at("base_m"));
                def.noise = t.noise()?;
            }
            "[climate]" => {
                let select = t.offsets("select")?;
                let phase = t.offsets("phase")?;
                def.climate = std::array::from_fn(|i| FaceClimate {
                    select: select[i],
                    phase: phase[i],
                });
                climate = true;
            }
            "[shelf]" => {
                let from = t.number("from", -r..=r)?;
                let to = t.number("to", -r..=r)?;
                if to <= from {
                    return Err(error(header, "shelf requires from < to"));
                }
                def.macro_form.shelf = Some(Shelf {
                    from,
                    to,
                    rise: t.number("rise", 0.0..=4096.)?,
                });
            }
            "[valley]" => {
                def.valley = Some(Valley {
                    offset: t.number("offset", -r..=r)?,
                    slope: t.number("slope", -16.0..=16.)?,
                    half_width: t.number("half_width", 1.0..=4096.)?,
                    depth: t.number("depth", 0.0..=4096.)?,
                    meander_m: t.number("meander_m", 0.0..=4096.)?,
                })
            }
            "[steps]" => {
                def.steps = Some(Steps {
                    phase_m: t.number("phase_m", 0.0..=4096.)?,
                    threshold: t.number("threshold", -1.0..=1.)?,
                    retreat_m: t.number("retreat_m", 0.0..=4096.)?,
                    taper: t.transfer("taper")?,
                    width: t.number("width", 0.001..=1.)?,
                    apron: t.number("apron", 0.0..=1.)?,
                })
            }
            "[blades]" => {
                def.blades = Some(Blades {
                    extent: t.number("extent", 1.0..=r - 1.)?,
                    pitch: t.number("pitch", 1..=255)?,
                    height: t.number("height", 0.0..=4096.)?,
                })
            }
            "[[trees]]" => habits.push((header, t.habit(habits.len())?)),
            "[[landform]]" => {
                if def.landforms.len() >= 16 {
                    return Err(error(header, "at most 16 landforms"));
                }
                weights_line.get_or_insert(t.at("weights"));
                let line = t.at("key");
                let f = t.landform()?;
                if def.landforms.iter().any(|x| x.key == f.key) {
                    return Err(error(line, "duplicate landform key"));
                }
                def.landforms.push(f);
            }
            "[[pool]]" => {
                let p = Pool {
                    face: t.face()?,
                    u: t.interval("u")?,
                    v: t.interval("v")?,
                    level_m: t.number("level_m", 1..=4096)?,
                };
                if !p.valid(r) {
                    return Err(error(header, "pool too close to cube edge"));
                }
                def.pools.push(p);
            }
            "[[span]]" => {
                let b = BoxSpan {
                    face: t.face()?,
                    u: t.interval("u")?,
                    v: t.interval("v")?,
                    height: t.interval("height")?,
                };
                if b.height[0] < 0 || !b.clear_of_edges(cube) {
                    return Err(error(
                        header,
                        "span starts below zero or too close to cube edge",
                    ));
                }
                def.spans.push(b);
            }
            "[[round]]" => def.rounds.push(t.round(r)?),
            other => return Err(error(header, format!("unknown table {other}"))),
        }
        if let Some((key, (line, _))) = t.fields.into_iter().min_by_key(|(_, pair)| pair.0) {
            return Err(error(line, format!("unknown key {key}")));
        }
    }
    if lines[0] == 0 {
        return Err(error(1, "missing [palette]"));
    }
    if !climate {
        return Err(error(1, "missing [climate]"));
    }
    let line = base_line.ok_or_else(|| error(1, "missing [noise]"))?;
    let weights = weights_line.ok_or_else(|| error(1, "at least one [[landform]] required"))?;
    let tallest = def
        .landforms
        .iter()
        .map(|f| f.step.height)
        .max()
        .unwrap_or_default();
    if !def.noise.valid(tallest) {
        return Err(error(
            line,
            "base_m must be at least 32 times the tallest step",
        ));
    }
    if !def.valid(r) {
        return Err(error(
            weights,
            "invalid land definition, check that landform weights sum to one per node",
        ));
    }
    if !habits.is_empty() || autumn.is_some() {
        let (line, key) = autumn.ok_or_else(|| error(1, "missing autumn_landform"))?;
        if !def.landforms.iter().any(|f| f.key == key) {
            return Err(error(line, "unknown autumn landform"));
        }
        let habits: [(_, _); 5] = habits
            .try_into()
            .map_err(|_| error(line, "expected five [[trees]] sections"))?;
        def.forest = Some(std::sync::Arc::new(
            Forest::grow(key, habits.map(|(_, habit)| habit))
                .map_err(|(i, e)| error(habits[i].0, e))?,
        ));
    }
    Ok(File {
        def,
        palette,
        lines,
    })
}

impl LandDef {
    /// Decode a land file for a cube, borrowing all palette keys from the input.
    /// Requires `[noise]`, `[climate]`, `[palette]` and 1..16 landform tables. Sections
    /// are one line per key with simple decimal numbers, numeric arrays or
    /// double-quoted identifiers. Unknown keys and incomplete tables fail.
    /// Resolve and rotate these keys for [LandSource::new_with_palettes] when
    /// the pack has directional blocks such as grass or logs.
    pub fn from_toml(
        input: &str,
        cube: CubeShape,
    ) -> Result<(Self, PaletteKeys<'_>), LandLoadError> {
        let f = parse(input, cube)?;
        Ok((f.def, f.palette))
    }
}

impl LandSource {
    /// Resolve a uniform palette and validate the plain source. The lookup and
    /// block flags must describe the same registry. Use [LandDef::from_toml]
    /// and [LandSource::new_with_palettes] for face-oriented blocks.
    pub fn from_toml(
        seed: u64,
        cube: CubeShape,
        input: &str,
        mut lookup: impl FnMut(&str) -> Option<BlockStateId>,
        flags: &[BlockFlags],
    ) -> Result<Self, LandLoadError> {
        let f = parse(input, cube)?;
        let mut lines = f.lines.into_iter();
        let mut line = 1;
        let palette = TerrainPalette::resolve(&f.palette, |key| {
            line = lines.next().unwrap_or(1);
            lookup(key).filter(|s| !s.is_unchanged() && !s.is_air())
        })
        .map_err(|e| error(line, e))?;
        Self::new(seed, cube, f.def, palette, flags).map_err(|e| error(1, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land::trials::HOME;
    use cp_voxel::BaseSource;

    const FILE: &str = include_str!("../../content/base/land/heimat.toml");
    const MOON: &str = include_str!("../../content/base/land/kiesel.toml");

    fn number(text: &str, prefix: &str) -> usize {
        text.lines().position(|l| l.starts_with(prefix)).unwrap() + 1
    }

    fn source(input: &str) -> Result<LandSource, LandLoadError> {
        LandSource::from_toml(
            14159,
            HOME,
            input,
            |key| {
                PaletteKeys::BASE
                    .keys
                    .iter()
                    .position(|&x| x == key)
                    .map(|i| BlockStateId(i as u32 + 1))
            },
            &[BlockFlags::OPAQUE; crate::ROLE_COUNT + 1],
        )
    }

    #[test]
    fn start_validates_both_columns_and_contributes_to_identity() {
        let line = number(FILE, "start = ");
        let replace = |value: &str| FILE.replace(FILE.lines().nth(line - 1).unwrap(), value);
        for bad in [
            "start = [1,2,1,2]",
            "start = [-20480,0,1,1]",
            "start = [0,0,1,20480]",
        ] {
            assert_eq!(parse(&replace(bad), HOME).err().unwrap().line, line);
        }
        assert_ne!(
            source(FILE).unwrap().identity(),
            source(&replace("start = [0,0,1,1]")).unwrap().identity()
        );
    }

    #[test]
    fn both_files_load_and_palette_identity_uses_keys() {
        let home = source(FILE).unwrap();
        assert_eq!(home.def.landforms.len(), 8);
        let swapped = FILE.replace("cubeplanet:stone", "cubeplanet:slate");
        assert_ne!(home.identity(), source(&swapped).unwrap().identity());
        assert_eq!(
            home.identity(),
            source(&FILE.replace('\n', "\r\n")).unwrap().identity()
        );
        let moon = CubeShape {
            edge: 5500,
            grid_offset: 0,
            sea_level: 0.,
        };
        let (def, _) = LandDef::from_toml(MOON, moon).unwrap();
        assert_ne!(home.def.noise.base_m, def.noise.base_m);
        assert!(!def.rounds.is_empty());
    }

    #[test]
    fn no_missing_or_unknown_palette_roles() {
        for role in PaletteRole::ALL {
            let line = number(FILE, &format!("{} =", role.name()));
            let text = FILE.lines().nth(line - 1).unwrap();
            let missing = FILE.replacen(text, "", 1);
            let error = source(&missing).unwrap_err();
            assert_eq!(error.line, number(FILE, "[palette]"));
            assert!(error.to_string().contains(role.name()));
            let unknown = format!("{} = \"other:nosuchblock\"", role.name());
            assert_eq!(
                source(&FILE.replacen(text, &unknown, 1)).unwrap_err().line,
                line
            );
        }
    }

    #[test]
    fn syntax_and_range_errors_point_to_the_field() {
        for (key, bad) in [
            ("base_m", "0128"),
            ("base_m", "1"),
            ("ridge_width", "inf"),
            ("ridge_width", "0"),
            ("sea_width", "[1, -2, 0, 0, 0, 0]"),
            ("sea_depth_m", "-1"),
            ("crest_m", "65"),
            ("phase_m", "NaN"),
            ("octave", "[0, 0, 0, 0]"),
            ("fracture_m", "[4, 8, 2]"),
            ("weights", "[0,,0]"),
            ("grid", "3"),
            ("height", "65"),
            ("top", "\"not_a_role\""),
        ] {
            let n = number(FILE, &format!("{key} ="));
            let text = FILE.lines().nth(n - 1).unwrap();
            let changed = FILE.replacen(text, &format!("{key} = {bad}"), 1);
            let e = source(&changed).unwrap_err();
            assert_eq!(n, e.line, "{key}: {e}");
        }
        for extra in ["[palette]", "tree_density = 0.2", "typo = 1", "height"] {
            let extended = format!("{FILE}\n{extra}");
            assert_eq!(
                source(&extended).unwrap_err().line,
                extended.lines().count()
            );
        }
    }

    #[test]
    fn spans_observe_the_loaded_cube() {
        let extended = format!(
            "{FILE}\n[[span]]\nface = \"+Z\"\nu = [0, 16]\nv = [0, 16]\nheight = [50, 100]"
        );
        assert_eq!(source(&extended).unwrap().def.spans.len(), 1);
        let near = extended.replace("u = [0, 16]", "u = [20472, 20479]");
        assert_eq!(source(&near).unwrap_err().line, number(&near, "[[span]]"));
    }

    #[test]
    fn optional_forms_are_hashed_and_checked() {
        let extra = r#"
[shelf]
from = -10
to = 250
rise = 70

[blades]
extent = 125
pitch = 7
height = 23

[[pool]]
face = "-X"
u = [10, 78]
v = [-50, -12]
level_m = 178
"#;
        let all = format!("{FILE}{extra}");
        let world = source(&all).unwrap();
        assert_eq!(world.def.pools[0].face, Face::NegX);
        assert_eq!(world.def.blades.unwrap().pitch, 7);
        assert_eq!(world.def.macro_form.shelf.unwrap().rise, 70.);
        for field in ["rise", "pitch", "level_m"] {
            let n = number(&all, &format!("{field} ="));
            let line = all.lines().nth(n - 1).unwrap();
            let changed = all.replace(line, &format!("{field} = 2"));
            assert_ne!(world.identity(), source(&changed).unwrap().identity());
            let invalid = all.replace(line, &format!("{field} = -1"));
            assert_eq!(source(&invalid).unwrap_err().line, n);
        }
    }
}
