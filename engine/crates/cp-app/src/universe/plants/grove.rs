//! Shared data and placement for the reference grove and the fixed view.
use cp_core::{
    hash::{Rng, hash_ivec3, hash_str},
    math::{IVec3, Vec3},
};
use cp_worldgen::growth::{Habit, Lump, Pose, Template, VARIANTS};
use serde::Deserialize;
use std::{error::Error, f32::consts::TAU};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub(crate) type Rgb = [u8; 3];
pub(crate) const RIM_STRIDE: u32 = 5;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rules {
    pub(crate) trees: [Species; 5],
    pub(crate) large_grid_m: i32,
    pub(crate) autumn: [Rgb; 3],
    pub(crate) drifts: [Drift; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Drift {
    pub(crate) kind: String,
    pub(crate) rgb: Rgb,
    pub(crate) length_m: [u32; 2],
    pub(crate) aspect: f32,
    pub(crate) height_m: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Species {
    pub(crate) key: String,
    pub(crate) bark: Rgb,
    pub(crate) colours: [Rgb; 3],
    pub(crate) leaf: Leaf,
    pub(crate) length_cm: [u8; 2],
    pub(crate) habit: Habit,
}

#[derive(Deserialize, Copy, Clone)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Leaf {
    Lobed,
    Needle,
    Diamond,
    Petal,
    Oval,
}

impl Rules {
    pub(crate) fn read() -> Result<Self> {
        // The study and the cost pair use the very same five habits as the
        // bundled land. In play, the land instance supplies its grown wood.
        let mut table: toml::Table = toml::from_str(include_str!("heimat.toml"))?;
        let land: toml::Table = toml::from_str(include_str!(
            "../../../../cp-worldgen/content/base/land/heimat.toml"
        ))?;
        let trees = table
            .get_mut("trees")
            .and_then(toml::Value::as_array_mut)
            .ok_or("missing tree colours")?;
        let habits = land
            .get("trees")
            .and_then(toml::Value::as_array)
            .ok_or("missing growth data")?;
        if trees.len() != habits.len() {
            return Err("growth and colour counts differ".into());
        }
        for (tree, habit) in trees.iter_mut().zip(habits) {
            let tree = tree.as_table_mut().ok_or("invalid tree")?;
            let mut fields = habit.as_table().ok_or("invalid growth")?.clone();
            if fields.remove("key").as_ref() != tree.get("key") {
                return Err("growth and colour keys differ".into());
            }
            tree.insert("habit".into(), toml::Value::Table(fields));
        }
        let data: Self = table.try_into()?;
        for s in &data.trees {
            if s.key.is_empty() || s.bark == [0; 3] {
                return Err("invalid tree species".into());
            }
            let [lo, hi] = s.length_cm;
            if !(12..=30).contains(&lo)
                || !(lo..=if matches!(s.leaf, Leaf::Needle) {
                    40
                } else {
                    30
                })
                    .contains(&hi)
            {
                return Err("invalid blade size".into());
            }
        }
        for d in &data.drifts {
            let [lo, hi] = d.length_m;
            if !(2..=15).contains(&lo)
                || !(lo..=15).contains(&hi)
                || !(0.1..=0.6).contains(&d.aspect)
                || !(0.1..=0.8).contains(&d.height_m)
                || d.kind.is_empty()
                || d.rgb == [0; 3]
            {
                return Err("invalid flower patch".into());
            }
        }
        Ok(data)
    }
}

pub(crate) fn ramp(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[derive(Clone, Copy)]
pub(crate) struct Detail {
    pub(crate) fraction: f32,
    // None leaves the full card size for continuous scaling in the shader.
    pub(crate) scale: Option<f32>,
    pub(crate) volume: f32,
    pub(crate) canopy: f32,
}

impl Detail {
    pub(crate) fn at(d: f32) -> Self {
        let mid = ramp(7., 26., d);
        let far = ramp(26., 47., d);
        // Keep the outside ragged well past 70 m. As the core fills in,
        // retire the last sparse prefix smoothly over the next twenty metres.
        let volume = ramp(45., 90., d);
        Self {
            fraction: (1. - 0.74 * mid) * (1. - 0.57 * far) * (1. - volume),
            scale: Some(1. + 0.47 * mid + 0.57 * far),
            volume,
            canopy: ramp(90., 240., d),
        }
    }

    pub(crate) fn count(self, leaves: u32) -> u32 {
        (self.fraction * leaves as f32).ceil() as u32
    }
}

// Any prefix is a complete shell. Shrink the last eighth of the remaining
// cards while they are still in the draw. Keep the full set intact up close.
pub(crate) fn leaves(
    lump: &Lump,
    species: &Species,
    lod: Detail,
    mut draw: impl FnMut(Vec3, f32, f32, f32),
) {
    let mut rng = Rng::new(lump.seed, hash_str("tree.shell"));
    let [lo, hi] = species.length_cm.map(|x| f32::from(x) / 100.);
    let phase = rng.f32();
    for i in 0..lod.count(lump.leaves) {
        let y = 2. * ((phase + i as f32 * 0.7548777 + rng.f32() * 0.08).fract() - 0.5);
        let a = TAU * (i as f32 * 0.5698403 + 0.06 * rng.f32()).fract();
        let r = (1. - y * y).sqrt();
        let distance = 1.004 + rng.f32().powi(3);
        let p = Vec3::new(r * a.cos(), y, r * a.sin()) * distance;
        let mut length = lo + (hi - lo) * rng.f32();
        if let Some(scale) = lod.scale {
            let remaining = lod.fraction * lump.leaves as f32;
            let rank = i as f32;
            let fade = ramp(
                rank,
                (rank + (rank / 7.).max(1.)).min(lump.leaves as f32),
                remaining,
            );
            length = length * scale * fade;
        }
        let turn = rng.f32();
        let width = rng.f32();
        if matches!(species.leaf, Leaf::Needle) {
            draw(p, (turn - 0.5) * 1.65, length, 0.50 + width * 0.35);
        } else {
            draw(p, turn * TAU, length, 0.54 + 0.26 * width);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Tree<'a> {
    pub(crate) tree: &'a Template,
    pub(crate) species: &'a Species,
    pub(crate) root: Vec3,
    pub(crate) pose: Pose,
    pub(crate) colour: Rgb,
    pub(crate) autumn: Option<Rgb>,
}

impl Tree<'_> {
    pub(crate) fn burial(&self) -> i32 {
        self.tree.buried
    }

    pub(crate) fn tint(&self, detail: Detail) -> Vec3 {
        let local = Vec3::from_array(self.autumn.unwrap_or(self.colour).map(f32::from));
        let canopy = match self.species.leaf {
            // Low shrubs lose their cards against grass before tree crowns
            // merge. Let the solid core take on the meadow's light then.
            Leaf::Oval => return local.lerp(Vec3::new(144., 171., 94.), detail.volume),
            Leaf::Needle => Vec3::new(56., 103., 75.),
            _ if self.autumn.is_some() => Vec3::new(191., 137., 48.),
            Leaf::Diamond => Vec3::new(136., 161., 79.),
            _ => Vec3::new(88., 126., 69.),
        };
        local.lerp(canopy, detail.canopy)
    }

    pub(crate) fn at(&self, p: cp_core::math::DVec3) -> Vec3 {
        self.root + self.pose.point(p).as_vec3()
    }
}

pub(crate) struct Library {
    pub(crate) rules: Rules,
    pub(crate) templates: Vec<[Template; VARIANTS]>,
}

impl Library {
    pub(crate) fn load() -> Result<Self> {
        let rules = Rules::read()?;
        let mut templates = rules
            .trees
            .iter()
            .map(|s| s.habit.grow(&s.key))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        // The fixed study owns its templates. Match the live worker's
        // sparse rim without changing any of the land's growth inputs.
        for tree in templates.iter_mut().flatten() {
            for l in &mut tree.lumps {
                l.leaves = l.leaves.div_ceil(RIM_STRIDE);
            }
        }
        Ok(Self { rules, templates })
    }

    pub(crate) fn tree(&self, kind: usize, x: i32, z: i32, autumn: bool) -> Tree<'_> {
        let root = IVec3::new(x, 0, z);
        let (index, pose) = Pose::at(14159, root);
        let species = &self.rules.trees[kind];
        let mut rng = Rng::new(hash_ivec3(14159, root), hash_str("tree.hue"));
        let hue = rng.range_u32(0, 3) as usize;
        Tree {
            tree: &self.templates[kind][index],
            species,
            pose,
            root: (root - IVec3::Y * self.templates[kind][index].buried).as_vec3(),
            colour: species.colours[hue],
            autumn: (autumn && kind != 1).then_some(self.rules.autumn[hue]),
        }
    }

    pub(crate) fn edge(&self, autumn: bool) -> Vec<Tree<'_>> {
        // A clearing between two old trees. Keep both eyes and all sites
        // fixed between exposures. Large trees occupy their own grid.
        let mut trees = Vec::new();
        let mut rng = Rng::new(14159, hash_str("tree.edge"));
        let spacing = self.rules.large_grid_m;
        for row in 0..5 {
            for col in -4i32..=4 {
                if row == 0 && col != -1 && col != 0 {
                    continue;
                }
                let x = col * spacing + spacing / 2 + rng.range_u32(0, 7) as i32 - 3;
                let z = -16 - row * spacing - rng.range_u32(0, 6) as i32;
                let kind = usize::from(row > 1 && rng.f32() < 0.77);
                trees.push(self.tree(kind, x, z, autumn));
            }
        }
        for row in 0..6 {
            for col in -8i32..=8 {
                let x = col * 8 + rng.range_u32(0, 6) as i32;
                let z = -27 - row * 9 - rng.range_u32(0, 4) as i32;
                if x.abs() < 7 && row < 2 {
                    continue;
                }
                let kind = if row == 0 && col == 1 && !autumn {
                    3
                } else if rng.f32() < 0.46 {
                    4
                } else {
                    2
                };
                trees.push(self.tree(kind, x, z, autumn));
            }
        }
        for (x, z) in [(-8, -14), (-6, -15), (10, -16), (4, -24)] {
            trees.push(self.tree(4, x, z, autumn));
        }
        trees
    }
}
