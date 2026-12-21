//! Content → renderer glue (contract §3.1: "cp-app glues content → textures → renderer").
//!
//! [`Assets::load`] loads the content packs, makes every texture with cp-proctex (or reads its
//! image file) and fills the material colours of the registry. From there it builds what the
//! other crates take as plain data: the material table and the block texture array of
//! cp-render, the terrain palette of cp-worldgen, the flag and LOD tables of cp-voxel and the
//! mesh tables of cp-mesh.
//!
//! The renderer of E2 samples albedo only. The textures' normal and roughness channels are
//! generated with them; roughness enters the material table as the material's factor times the
//! texture's mean roughness, normals are not uploaded (cp-render has no binding for them yet).
//!
//! **Variety.** So that a meadow or a cliff is not one tile repeated in one orientation, the
//! renderer turns each cell's tile by a transform its material allows and shows one of a few
//! variants of its texture ([`cp_render::material::TextureTurn`], [`GpuMaterial::variation`]).
//! Which transforms a texture allows follows from what its recipe paints ([`texture_turn`]);
//! the variants are the same recipe with the same parameters and other seeds
//! ([`variant_count`]), made here and appended to the block texture array behind the pack's
//! own layers. They are render data only: the content registry does not know them.
//!
//! **Ground cover.** Behind the variants of `grass_top` follow its ground covers (the same
//! texture with the styles `flowers`, `blossoms`, `litter`, `straw` and `heather`,
//! [`cp_render::material::variation::GROUND_COVER`]), which the renderer lays on the tops of
//! grass cells by the scene's ground map: fallen leaves under trees, straw in dry meadows,
//! clumps of heather in the driest heaths, patches of flowers in the open.

use std::path::{Path, PathBuf};

use cp_content::{BlockTables, MaterialFlags, Registry, TextureDef, TextureSource};
use cp_mesh::MeshTables;
use cp_proctex::{AlphaMode, PbrTexture};
use cp_render::gpu::GpuContext;
use cp_render::material::{GpuMaterial, MaterialTable, TextureTurn, variation};
use cp_render::texture::{TextureArray, TextureArrayBuilder, TextureArrayKind};
use cp_voxel::VoxelTables;
use cp_worldgen::{PaletteKeys, TerrainPalette};

use crate::Failure;
use crate::content_check::{
    Pack, TEXTURE_SIZE, check_with_textures, make_texture, require_pack_dir,
};

/// Emission of a material whose texture glows everywhere at full strength, as a multiple of
/// the albedo the lighting pass adds. A sunlit white surface reflects about 1 (sun illuminance
/// over π), so lava (half of its texels glow) ends up about as bright as a sunlit wall.
pub const EMISSIVE_SCALE: f32 = 2.0;

/// Seed distance between a texture and its variants.
const VARIANT_SEED_STEP: u64 = 7919;

/// How the renderer may turn a texture of `recipe` from cell to cell: freely where the pattern
/// has no direction, along its axes where it has a grain or layers, only mirrored left to
/// right where it has an up side; recipes this table does not know stay fixed.
pub fn texture_turn(recipe: &str) -> TextureTurn {
    match recipe {
        "painted_sand" | "painted_snow" | "painted_moon_dust" | "painted_cinder_ash"
        | "painted_slate" | "painted_clay" | "painted_ore" => TextureTurn::Axial,
        "painted_log_side"
        | "painted_grass_side"
        | "painted_glacia_firn_side"
        | "painted_basalt"
        | "painted_ignis_basalt" => TextureTurn::Upright,
        name if painted(name) => TextureTurn::Free,
        "dirt" | "grass_top" | "gravel" | "snow" | "ice" | "limestone" | "water" | "lava"
        | "leaves" | "log_top" | "cobble" | "crust" => TextureTurn::Free,
        "stone" | "sand" | "clay" | "slate" | "planks" | "ore" => TextureTurn::Axial,
        "grass_side" | "log_side" | "sandstone" | "basalt" => TextureTurn::Upright,
        _ => TextureTurn::Fixed,
    }
}

/// The ground cover styles of a recipe, in the order the renderer expects them
/// ([`cp_render::material::variation::GROUND_COVER`]); none for recipes without cover.
pub fn cover_styles(recipe: &str) -> &'static [&'static str] {
    match recipe {
        "grass_top" => &["flowers", "blossoms", "litter", "straw", "heather"],
        _ => &[],
    }
}

/// How many extra choices the renderer gets: five for the painted study, three of the
/// ground that covers large areas, two of foliage and of bark (a trunk showed the same marks
/// every metre), none of the rest (cut wood, ores, details).
pub fn variant_count(recipe: &str) -> u32 {
    match recipe {
        name if painted(name) => 5,
        "dirt" | "grass_top" | "grass_side" | "gravel" | "sand" | "snow" | "stone" | "clay"
        | "slate" | "limestone" | "sandstone" | "water" | "crust" => 3,
        "leaves" | "log_side" => 2,
        _ => 0,
    }
}

/// Whether a texture of `recipe` runs on along its up axis ([`cp_render::material::variation::COLUMN`]):
/// the bark of a log, whose furrows broke off at every metre when each cell picked its own
/// variant and mirror image (beauty review E2, round 5).
pub fn runs_along_its_axis(recipe: &str) -> bool {
    matches!(recipe, "log_side" | "painted_log_side")
}

/// Whether a material with a texture of `recipe` is natural ground
/// ([`cp_render::material::variation::TERRAIN`]): soil, grass, sand, gravel, rock and snow,
/// whose one-metre steps the lighting pass shades as one slope from a distance. Cut and laid
/// materials (planks, cobble, bricks) keep their own shading.
pub fn is_terrain(recipe: &str) -> bool {
    if painted(recipe) {
        return !matches!(
            recipe,
            "painted_log_side"
                | "painted_log_top"
                | "painted_leaves"
                | "painted_water"
                | "painted_ignis_lava"
                | "painted_thalassa_brine"
        );
    }
    matches!(
        recipe,
        "dirt"
            | "grass_top"
            | "grass_side"
            | "gravel"
            | "sand"
            | "snow"
            | "stone"
            | "clay"
            | "slate"
            | "limestone"
            | "sandstone"
            | "basalt"
            | "crust"
    )
}

fn painted(recipe: &str) -> bool {
    cp_proctex::style_recipes().any(|name| name == recipe)
}

// A shared side can also be the substrate of a softer deposit. Keep the
// substrate's lower rank. Bottom faces do not grow a rim.
fn paint_flags(registry: &Registry) -> Result<Vec<u32>, Failure> {
    let mut flags = vec![0; registry.materials().len()];
    for block in registry.blocks() {
        let (Some(ext), Some(faces)) = (block.ext("painted"), block.faces) else {
            continue;
        };
        let rank = match ext.get("fringe") {
            Some(value) => value
                .as_integer()
                .filter(|n| (1..=7).contains(n))
                .ok_or_else(|| {
                    Failure::new(format!("{}: painted fringe must be in 1..=7", block.key))
                })? as u32,
            None => 0,
        };
        let wear = ext.get("wear").and_then(toml::Value::as_bool) == Some(true);
        for i in [0, 1, 2, 4, 5] {
            let item = &mut flags[faces[i].index()];
            if wear {
                *item = variation::WEAR;
            } else if rank > 0 && *item != variation::WEAR {
                let value = rank << variation::FRINGE_SHIFT;
                *item = if *item == 0 { value } else { value.min(*item) };
            }
        }
    }
    for block in registry.blocks() {
        let Some(faces) = block.faces else {
            continue;
        };
        // Include both cut ends. They are the faces seen below a branch step.
        if block.has_tag("birch") && block.has_tag("log") {
            for face in faces {
                flags[face.index()] |= variation::BIRCH_LOG;
            }
        }
        // Rust and sulphur have a bare rock side. Let them run down that
        // side once, without a second stripe on the next block below it.
        if block.ext("painted").is_some() {
            let top = faces[2].index();
            let rank = |i: usize| (flags[i] >> variation::FRINGE_SHIFT) & 7;
            if rank(faces[0].index()) < rank(top) {
                flags[top] |= variation::THIN;
            }
        }
    }
    Ok(flags)
}

/// The extra texture layers of one texture of the pack.
struct Variants {
    /// The pack's texture layer they vary.
    layer: usize,
    /// The variants, at the size of the texture: first the ones of other seeds, then the
    /// ground covers.
    textures: Vec<PbrTexture>,
    /// How many of them are variants of other seeds.
    seeds: u32,
    /// Whether the ground covers follow them.
    cover: bool,
}

/// The loaded content packs with their textures, ready to be turned into GPU resources.
pub struct Assets {
    registry: Registry,
    /// One texture per [`cp_core::ids::TextureLayer`], at the size it was made.
    textures: Vec<PbrTexture>,
    /// How the alpha channel of each texture is filtered into its mip chain.
    alpha: Vec<AlphaMode>,
    /// Variants of the textures that have any, in layer order; their layers follow the
    /// pack's in the block texture array.
    variants: Vec<Variants>,
    paint_flags: Vec<u32>,
    /// The pack directories in load order.
    packs: Vec<PathBuf>,
}

impl std::fmt::Debug for Assets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Assets")
            .field("packs", &self.packs)
            .field("states", &self.registry.state_count())
            .field("materials", &self.registry.materials().len())
            .field("textures", &self.textures.len())
            .finish()
    }
}

impl Assets {
    /// Loads `packs` in order (later packs override earlier ones), or the workspace's base
    /// pack when `packs` is empty; makes every texture and fills the material colours.
    ///
    /// # Errors
    /// A [`Failure`] when no base pack is found, the packs do not load, or a texture cannot be
    /// made.
    pub fn load(packs: &[PathBuf]) -> Result<Self, Failure> {
        let dirs = if packs.is_empty() {
            vec![require_pack_dir(Pack::Live)?]
        } else {
            packs.to_vec()
        };
        let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        let mut registry = Registry::load(&refs)
            .map_err(|error| Failure::new(format!("the content packs do not load: {error}")))?;
        let (_, textures) = check_with_textures(&mut registry)?;
        let alpha = registry
            .textures()
            .iter()
            .zip(&textures)
            .enumerate()
            .map(|(layer, (def, texture))| alpha_mode(&registry, layer, def, texture))
            .collect();
        let paint_flags = paint_flags(&registry)?;
        let variants = make_variants(&registry)?;
        log::info!(
            "content: {} states, {} materials, {} textures (and {} variants for the renderer) \
             from {}",
            registry.state_count(),
            registry.materials().len(),
            textures.len(),
            variants.iter().map(|v| v.textures.len()).sum::<usize>(),
            dirs.iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(Self {
            registry,
            textures,
            alpha,
            variants,
            paint_flags,
            packs: dirs,
        })
    }

    /// The registry, material colours filled in.
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The per-state tables of the registry.
    pub fn tables(&self) -> &BlockTables {
        self.registry.tables()
    }

    /// The pack directories in load order.
    pub fn packs(&self) -> &[PathBuf] {
        &self.packs
    }

    /// The texture of layer `layer` as made (level 0).
    ///
    /// # Panics
    /// If `layer` is not a texture layer of the registry.
    pub fn texture(&self, layer: usize) -> &PbrTexture {
        &self.textures[layer]
    }

    /// How the alpha of texture `layer` is filtered.
    ///
    /// # Panics
    /// If `layer` is not a texture layer of the registry.
    pub fn alpha_mode(&self, layer: usize) -> AlphaMode {
        self.alpha[layer]
    }

    /// The material table entries, indexed by [`cp_core::ids::MaterialId`]: the texture's
    /// linear average albedo (what far LOD levels draw; of the side of a grass block the
    /// average of its top's texture, without a top the average of its fringe rows,
    /// `top_rows_average`), roughness = the material's factor
    /// times the texture's mean roughness, emission = the material's factor times the share of
    /// glowing texels times [`EMISSIVE_SCALE`], metalness, texture layer, tint class, and the
    /// variation: how its texture may turn ([`texture_turn`]), its variants, whether it is
    /// foliage (cutout materials and foliage-tinted ones), whether its texture runs on along
    /// its up axis ([`runs_along_its_axis`]) and whether it is natural ground ([`is_terrain`]).
    pub fn gpu_materials(&self) -> Vec<GpuMaterial> {
        // The first layer behind the pack's of each texture's variants.
        let mut next = self.textures.len() as u32;
        let mut first_variant = vec![(0_u32, 0_u32, false); self.textures.len()];
        for variants in &self.variants {
            first_variant[variants.layer] = (next, variants.seeds, variants.cover);
            next += variants.textures.len() as u32;
        }
        // Weight every sub-tile equally, in linear light, before applying biome tint.
        let mut means = vec![None; self.textures.len()];
        for set in &self.variants {
            if set.textures.len() > set.seeds as usize && !set.cover {
                let mut mean = [0.0; 3];
                for tile in &set.textures {
                    for (dst, src) in mean.iter_mut().zip(cp_proctex::average_color(tile)) {
                        *dst += src / set.textures.len() as f32;
                    }
                }
                means[set.layer] = Some(mean);
            }
        }
        let tops = self.top_layers();
        self.registry
            .materials()
            .iter()
            .enumerate()
            .map(|(id, material)| {
                let layer = material.texture.index();
                let texture = &self.textures[layer];
                let recipe = match &self.registry.textures()[layer].source {
                    TextureSource::Procedural { recipe, .. } => recipe.as_str(),
                    TextureSource::File { .. } => "",
                };
                // The far levels draw the side of a grass cell in the colour of its top, as the
                // textured levels do from 18 m on (cp-render's TOP_LAYER bit), or of its fringe
                // without a top: from afar the one-metre steps of a hillside are grass, not
                // brown contour lines, and not the pale dashes of a lighter fringe on every
                // step either (beauty review E2, round 6).
                let top = tops[id].filter(|_| recipe == "grass_side");
                let flags = if painted(recipe) {
                    let field = if cp_proctex::is_painted_field(recipe) {
                        variation::FIELD
                    } else {
                        0
                    };
                    let paint = if is_terrain(recipe) {
                        self.paint_flags[id] & !variation::BIRCH_LOG
                    } else if matches!(recipe, "painted_log_side" | "painted_log_top") {
                        self.paint_flags[id] & variation::BIRCH_LOG
                    } else {
                        0
                    };
                    variation::PAINTED | field | paint
                } else {
                    self.paint_flags[id] & variation::WEAR
                };
                let average = match top {
                    Some(top) => cp_proctex::average_color(&self.textures[top as usize]),
                    // The hanging blades and the bank retire into the same
                    // four-metre field as the meadow above them.
                    None if recipe == "painted_grass_side" => tops[id]
                        .and_then(|layer| means[layer as usize])
                        .unwrap_or_else(|| cp_proctex::average_color(texture)),
                    None if recipe == "grass_side" => top_rows_average(texture),
                    None => means[layer].unwrap_or_else(|| cp_proctex::average_color(texture)),
                }
                .map(|c| c.clamp(0.0, 1.0));
                let foliage = material.flags.contains(MaterialFlags::CUTOUT)
                    || material.tint == cp_content::TintClass::Foliage;
                let (variant_layer, variants, cover) = first_variant[layer];
                let cover_bit = if cover {
                    cp_render::material::variation::GROUND_COVER
                } else {
                    0
                };
                let column_bit = if runs_along_its_axis(recipe) {
                    cp_render::material::variation::COLUMN
                } else {
                    0
                };
                let terrain_bit = if is_terrain(recipe) {
                    cp_render::material::variation::TERRAIN
                } else {
                    0
                };
                // The side of a grass block fades into the texture of its top from a few
                // metres on (cp-render's TOP_LAYER bit).
                let top_bit = if top.is_some() {
                    cp_render::material::variation::TOP_LAYER
                } else {
                    0
                };
                GpuMaterial {
                    average_color: average,
                    roughness: (material.roughness * mean_unit(&texture.roughness)).clamp(0.0, 1.0),
                    emissive: (material.emissive * mean_unit(&texture.emissive) * EMISSIVE_SCALE)
                        .max(0.0),
                    metallic: material.metallic.clamp(0.0, 1.0),
                    // Keep the shadow pass on the closed crown silhouette too.
                    texture_layer: if recipe == "painted_leaves" {
                        variant_layer
                    } else {
                        material.texture.0.into()
                    },
                    tint_class: material.tint as u32,
                    variation: GpuMaterial::variation_bits(texture_turn(recipe), foliage, variants)
                        | cover_bit
                        | column_bit
                        | terrain_bit
                        | top_bit
                        | flags,
                    variant_layer,
                    top_layer: top.unwrap_or(0),
                    reserved: 0,
                }
            })
            .collect()
    }

    /// Per material id: the texture layer of the top of the first block (in registry order)
    /// that uses the material on a side and another texture on its top (`+Y`), if any.
    fn top_layers(&self) -> Vec<Option<u32>> {
        let materials = self.registry.materials();
        let mut tops = vec![None; materials.len()];
        for block in self.registry.blocks() {
            let Some(faces) = block.faces else {
                continue;
            };
            let top = materials[faces[2].index()].texture;
            for side in [0, 1, 4, 5] {
                let material = faces[side].index();
                if tops[material].is_none() && materials[material].texture != top {
                    tops[material] = Some(u32::from(top.0));
                }
            }
        }
        tops
    }

    /// The material table on the GPU.
    ///
    /// # Errors
    /// A [`Failure`] when cp-render refuses the table.
    pub fn material_table(&self, gpu: &GpuContext) -> Result<MaterialTable, Failure> {
        MaterialTable::new(gpu, &self.gpu_materials())
            .map_err(|error| Failure::new(format!("cannot create the material table: {error}")))
    }

    /// The block texture array (sRGB albedo, full mip chains filtered by each texture's alpha
    /// mode), layer `i` = texture layer `i`, then the variants of the textures that have any,
    /// in layer order (where [`Self::gpu_materials`] points their materials).
    ///
    /// # Errors
    /// A [`Failure`] when the textures have different sizes or the GPU refuses the array.
    pub fn albedo_array(&self, gpu: &GpuContext) -> Result<TextureArray, Failure> {
        let size = self.textures.first().map_or(16, |texture| texture.size);
        let mut builder =
            TextureArrayBuilder::new("block albedo", TextureArrayKind::Albedo, size, size)
                .map_err(|error| Failure::new(format!("block textures: {error}")))?;
        let variants = self
            .variants
            .iter()
            .flat_map(|variants| variants.textures.iter().map(|t| (variants.layer, t)));
        let layers = self.textures.iter().enumerate().chain(variants);
        for (layer, texture) in layers {
            let key = &self.registry.textures()[layer].key;
            if texture.size != size {
                return Err(Failure::new(format!(
                    "texture `{key}` is {} px, the block texture array holds {size} px layers",
                    texture.size
                )));
            }
            let chain = cp_proctex::mip_chain(texture, self.alpha[layer]);
            let mips: Vec<&[u8]> = chain.iter().map(|mip| mip.albedo.as_flattened()).collect();
            builder
                .push_layer(&mips)
                .map_err(|error| Failure::new(format!("texture `{key}`: {error}")))?;
        }
        builder
            .build(gpu)
            .map_err(|error| Failure::new(format!("cannot create the block textures: {error}")))
    }

    /// The terrain palette of the test generators: the base pack's states
    /// ([`PaletteKeys::BASE`]), with the key hash that enters the generator identities.
    ///
    /// # Errors
    /// A [`Failure`] naming the role whose state the packs do not define.
    pub fn palette(&self) -> Result<TerrainPalette, Failure> {
        TerrainPalette::resolve(&PaletteKeys::BASE, |key| self.registry.state(key))
            .map_err(|error| Failure::new(format!("terrain palette: {error}")))
    }

    /// The flag and LOD tables of cp-voxel.
    pub fn voxel_tables(&self) -> VoxelTables {
        let tables = self.registry.tables();
        VoxelTables::new(tables.flags.clone(), tables.lod.clone())
    }

    /// The tables of cp-mesh, borrowed from the registry.
    pub fn mesh_tables(&self) -> MeshTables<'_> {
        mesh_tables(self.registry.tables())
    }
}

/// The tables of cp-mesh over a bundle of registry tables.
pub fn mesh_tables(tables: &BlockTables) -> MeshTables<'_> {
    MeshTables {
        flags: &tables.flags,
        render: &tables.render,
        cull_group: &tables.cull_group,
    }
}

/// The variants of every procedural texture whose recipe has any ([`variant_count`]): the same
/// recipe and parameters with the seeds `seed + k * VARIANT_SEED_STEP`; then, for recipes with
/// ground cover ([`cover_styles`]), the texture with each cover style.
fn make_variants(registry: &Registry) -> Result<Vec<Variants>, Failure> {
    let mut all = Vec::new();
    for (layer, def) in registry.textures().iter().enumerate() {
        let TextureSource::Procedural { recipe, seed, .. } = &def.source else {
            continue;
        };
        let count = variant_count(recipe);
        let styles = cover_styles(recipe);
        if count == 0 && styles.is_empty() {
            continue;
        }
        if painted(recipe) {
            let params = recipe_params(def);
            let textures = paint_set(recipe, &params, *seed)
                .map_err(|e| Failure::new(format!("painted texture {}: {e}", def.key)))?;
            all.push(Variants {
                layer,
                textures,
                seeds: count,
                cover: false,
            });
            continue;
        }
        let mut textures = (1..=u64::from(count))
            .map(|k| {
                let mut variant = def.clone();
                if let TextureSource::Procedural { seed: other, .. } = &mut variant.source {
                    *other = seed.wrapping_add(k * VARIANT_SEED_STEP);
                }
                make_texture(&variant).map_err(|reason| {
                    Failure::new(format!("variant {k} of texture `{}`: {reason}", def.key))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        for style in styles {
            textures.push(make_cover(def, style).map_err(|reason| {
                Failure::new(format!("{style} cover of texture `{}`: {reason}", def.key))
            })?);
        }
        all.push(Variants {
            layer,
            textures,
            seeds: count,
            cover: !styles.is_empty(),
        });
    }
    Ok(all)
}

/// The procedural texture `def` with the cover style `style` (a variant parameter of its
/// recipe, [`cover_styles`]), at the size of the pack's textures.
fn make_cover(def: &TextureDef, style: &str) -> Result<PbrTexture, String> {
    let TextureSource::Procedural { recipe, seed, .. } = &def.source else {
        return Err("only procedural textures have ground cover".to_owned());
    };
    let mut p = recipe_params(def);
    p.set("style", cp_proctex::ParamValue::Variant(style.to_owned()));
    cp_proctex::generate(recipe, &p, *seed, TEXTURE_SIZE).map_err(|error| error.to_string())
}

// Keep the registry's original layer available. The E5 page holds all six
// choices in order, either one layer each or a row-major four by four field.
fn paint_set(
    recipe: &str,
    p: &cp_proctex::Params,
    seed: u64,
) -> Result<Vec<PbrTexture>, cp_proctex::ProcTexError> {
    let mut textures = Vec::new();
    for k in 0..=variant_count(recipe) {
        let s = seed.wrapping_add(u64::from(k) * VARIANT_SEED_STEP);
        if let Some(field) = cp_proctex::painted_field(recipe, p, s)? {
            textures.extend(field);
        } else {
            textures.push(cp_proctex::painted_variant(recipe, p, s, k)?);
        }
    }
    Ok(textures)
}

fn recipe_params(def: &TextureDef) -> cp_proctex::Params {
    let mut recipe_params = cp_proctex::Params::new();
    let TextureSource::Procedural { params, .. } = &def.source else {
        return recipe_params;
    };
    for (name, value) in params.iter() {
        let value = match value {
            cp_content::ParamValue::Color(rgb) => cp_proctex::ParamValue::Color(*rgb),
            cp_content::ParamValue::Variant(variant) => {
                cp_proctex::ParamValue::Variant(variant.clone())
            }
        };
        recipe_params.set(name, value);
    }
    recipe_params
}

/// The linear average albedo (alpha-weighted, before any tint) of the top eighth of the rows
/// of `texture`: of a `grass_side` texture the rows that are grass in every column (its fringe
/// is at least two of 16 rows deep).
fn top_rows_average(texture: &PbrTexture) -> [f32; 3] {
    let size = texture.size as usize;
    let rows = (size / 8).max(1);
    let top = PbrTexture {
        albedo: texture.albedo.iter().take(rows * size).copied().collect(),
        ..texture.clone()
    };
    cp_proctex::average_color(&top)
}

/// Mean of byte values as a fraction of 255; 0 for no values.
fn mean_unit(values: &[u8]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let sum: u64 = values.iter().map(|&value| u64::from(value)).sum();
    (sum as f64 / (values.len() as f64 * 255.0)) as f32
}

/// The alpha mode of texture `layer`: the recipe's for procedural textures; for image files
/// coverage when a cutout material uses it, blending when a translucent one does and the image
/// has translucent texels, opaque otherwise.
fn alpha_mode(
    registry: &Registry,
    layer: usize,
    def: &TextureDef,
    texture: &PbrTexture,
) -> AlphaMode {
    if let TextureSource::Procedural { recipe, .. } = &def.source
        && let Some(info) = cp_proctex::recipe_info(recipe)
    {
        return info.alpha_mode();
    }
    let users = || {
        registry
            .materials()
            .iter()
            .filter(move |material| material.texture.index() == layer)
    };
    if users().any(|material| material.flags.contains(MaterialFlags::CUTOUT)) {
        AlphaMode::Coverage
    } else if users().any(|material| material.flags.contains(MaterialFlags::TRANSLUCENT))
        && texture.albedo.iter().any(|texel| texel[3] < u8::MAX)
    {
        AlphaMode::Blend
    } else {
        AlphaMode::Opaque
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_uses_six_choices_without_reclassifying_construction() {
        for name in cp_proctex::style_recipes() {
            assert_eq!(variant_count(name), 5, "{name}");
            assert_ne!(texture_turn(name), TextureTurn::Fixed, "{name}");
        }
        assert!(is_terrain("painted_cinder_ash"));
        assert!(is_terrain("painted_glacia_ice"));
        assert!(!is_terrain("painted_leaves"));
        assert!(!is_terrain("planks"));
        assert_eq!(texture_turn("painted_log_side"), TextureTurn::Upright);
    }

    #[test]
    fn the_base_pack_gives_valid_materials_and_a_palette() {
        let assets = Assets::load(&[]).expect("the base pack loads");
        let materials = assets.gpu_materials();
        assert_eq!(materials.len(), assets.registry().materials().len());
        for (index, material) in materials.iter().enumerate() {
            material.validate(index).expect("every entry is in range");
            let source = assets.registry.materials()[index].texture.index();
            if matches!(&assets.registry.textures()[source].source,
                TextureSource::Procedural { recipe, .. } if recipe == "painted_leaves")
            {
                assert_eq!(material.texture_layer, material.variant_layer);
                assert!(material.texture_layer as usize >= assets.textures.len());
            } else {
                assert_eq!(material.texture_layer as usize, source);
                assert!(source < assets.textures.len());
            }
        }
        // Lava glows, stone does not; grass is tinted, stone is not.
        let id = |key: &str| assets.registry().material(key).expect(key).index();
        assert!(materials[id("cubeplanet:lava")].emissive > 0.1);
        assert_eq!(materials[id("cubeplanet:stone")].emissive, 0.0);
        assert_eq!(materials[id("cubeplanet:grass_top")].tint_class, 1);
        assert_eq!(materials[id("cubeplanet:leaves_oak")].tint_class, 2);
        assert_eq!(materials[id("cubeplanet:water")].tint_class, 3);
        assert_eq!(materials[id("cubeplanet:stone")].tint_class, 0);
        // Leaves are cutout textures, filtered by coverage.
        let leaves = assets
            .registry()
            .texture("cubeplanet:leaves_oak")
            .expect("leaves");
        assert_eq!(assets.alpha_mode(leaves.index()), AlphaMode::Coverage);
        let stone = assets
            .registry()
            .texture("cubeplanet:stone")
            .expect("stone");
        assert_eq!(assets.alpha_mode(stone.index()), AlphaMode::Opaque);

        let palette = assets
            .palette()
            .expect("the base pack has every terrain role");
        assert_eq!(
            Some(palette.grass),
            assets.registry().state("cubeplanet:grass")
        );
        assert_ne!(palette.key_hash, 0);
        assert_eq!(assets.voxel_tables().len(), assets.registry().state_count());
        assert_eq!(
            assets.mesh_tables().flags.len(),
            assets.registry().state_count()
        );
    }

    #[test]
    fn painted_turf_has_one_mean_colour_across_the_lip() {
        let assets = Assets::load(&[]).unwrap();
        let materials = assets.gpu_materials();
        let mean =
            |name| materials[assets.registry().material(name).unwrap().index()].average_color;
        assert_eq!(mean("cubeplanet:grass_side"), mean("cubeplanet:grass_top"));
    }

    #[test]
    fn painted_tree_colours_identify_only_leaves_and_bark() {
        use cp_render::material::variation::{COLUMN, FOLIAGE, PAINTED};
        let assets = Assets::load(&[]).unwrap();
        let materials = assets.gpu_materials();
        let bits = |key: &str| {
            let id = assets.registry().material(key).expect(key);
            materials[id.index()].variation & (PAINTED | COLUMN | FOLIAGE)
        };
        for species in ["oak", "birch", "spruce", "cherry"] {
            let leaves = format!("cubeplanet:leaves_{species}");
            let log = format!("cubeplanet:log_{species}");
            assert_eq!(bits(&leaves), PAINTED | FOLIAGE);
            assert_eq!(bits(&format!("{log}_side")), PAINTED | COLUMN);
            assert_eq!(bits(&format!("{log}_top")), PAINTED);
            assert_eq!(bits(&format!("cubeplanet:planks_{species}")), 0);
        }
        assert_eq!(bits("cubeplanet:grass_side"), PAINTED);
    }

    #[test]
    fn only_live_birch_log_faces_receive_daylight_wrap() {
        let assets = Assets::load(&[]).unwrap();
        let materials = assets.gpu_materials();
        for (def, gpu) in assets.registry().materials().iter().zip(&materials) {
            let birch = matches!(
                def.key.as_str(),
                "cubeplanet:log_birch_side" | "cubeplanet:log_birch_top"
            );
            assert_eq!(
                gpu.variation & variation::BIRCH_LOG != 0,
                birch,
                "{}",
                def.key
            );
            if birch {
                assert_eq!(gpu.emissive, 0.0);
            }
        }
        let frozen = Assets::load(&[require_pack_dir(Pack::Frozen).unwrap()]).unwrap();
        assert!(
            frozen
                .gpu_materials()
                .iter()
                .all(|m| m.variation & variation::BIRCH_LOG == 0)
        );
    }

    #[test]
    fn painted_birch_keeps_white_paper_between_sparse_dark_marks() {
        let assets = Assets::load(&[]).unwrap();
        let key = "cubeplanet:log_birch_side";
        let layer = assets.registry.texture(key).unwrap().index();
        let variants = assets.variants.iter().find(|v| v.layer == layer).unwrap();
        assert_eq!(variants.textures.len(), 6);
        for tile in &variants.textures {
            let marks = tile.albedo.iter().filter(|p| p[0] < 100).count();
            let paper = tile
                .albedo
                .iter()
                .filter(|p| p[0] >= 235 && p[1] >= 230 && p[2] >= 220)
                .count();
            assert!((4..=12).contains(&marks));
            assert!(paper >= 230);
        }
        let id = assets.registry.material(key).unwrap().index();
        let bark = assets.gpu_materials()[id];
        assert!(bark.average_color.iter().all(|&channel| channel >= 0.76));
        assert_eq!(bark.emissive, 0.0);
    }

    #[test]
    fn frozen_materials_vary_by_what_their_textures_paint() {
        use cp_render::material::variation;
        let assets = Assets::load(&[require_pack_dir(Pack::Frozen).unwrap()]).unwrap();
        let materials = assets.gpu_materials();
        let id = |key: &str| assets.registry().material(key).expect(key).index();
        let turn = |key: &str| materials[id(key)].variation & variation::TURN_MASK;
        let variants = |key: &str| materials[id(key)].variation >> variation::VARIANT_SHIFT;
        let foliage = |key: &str| materials[id(key)].variation & variation::FOLIAGE != 0;
        // Directionless ground turns freely, ripples keep their axes, the fringe its up side.
        assert_eq!(turn("cubeplanet:grass_top"), TextureTurn::Free as u32);
        assert_eq!(turn("cubeplanet:sand"), TextureTurn::Axial as u32);
        assert_eq!(turn("cubeplanet:grass_side"), TextureTurn::Upright as u32);
        assert_eq!(turn("cubeplanet:log_oak_side"), TextureTurn::Upright as u32);
        assert_eq!(variants("cubeplanet:grass_top"), 3);
        assert_eq!(variants("cubeplanet:leaves_birch"), 2);
        assert_eq!(variants("cubeplanet:log_birch_side"), 2);
        assert_eq!(variants("cubeplanet:planks_oak"), 0);
        assert!(foliage("cubeplanet:leaves_oak") && foliage("cubeplanet:leaves_cherry"));
        assert!(!foliage("cubeplanet:grass_top"));
        // Bark runs on along the trunk; natural ground is terrain, cut wood and leaves not.
        let bit = |key: &str, bit: u32| materials[id(key)].variation & bit != 0;
        assert!(bit("cubeplanet:log_oak_side", variation::COLUMN));
        assert!(!bit("cubeplanet:log_oak_top", variation::COLUMN));
        assert!(!bit("cubeplanet:grass_side", variation::COLUMN));
        for key in [
            "cubeplanet:grass_top",
            "cubeplanet:grass_side",
            "cubeplanet:stone",
            "cubeplanet:snow",
            "cubeplanet:sand",
        ] {
            assert!(bit(key, variation::TERRAIN), "{key}");
        }
        for key in [
            "cubeplanet:planks_oak",
            "cubeplanet:leaves_oak",
            "cubeplanet:log_oak_side",
        ] {
            assert!(!bit(key, variation::TERRAIN), "{key}");
        }
        // The side of a grass block knows the texture of its top; nothing else does.
        let side = materials[id("cubeplanet:grass_side")];
        assert!(bit("cubeplanet:grass_side", variation::TOP_LAYER));
        assert_eq!(
            side.top_layer,
            materials[id("cubeplanet:grass_top")].texture_layer
        );
        for key in [
            "cubeplanet:grass_top",
            "cubeplanet:log_oak_side",
            "cubeplanet:stone",
        ] {
            assert!(!bit(key, variation::TOP_LAYER), "{key}");
            assert_eq!(materials[id(key)].top_layer, 0, "{key}");
        }
        for material in &materials {
            assert_eq!(material.validate(0), Ok(()));
        }
        // The variants follow the pack's layers in the texture array, each where its
        // material points.
        let layers = assets.registry().textures().len() as u32;
        let total: u32 = assets
            .variants
            .iter()
            .map(|v| v.textures.len() as u32)
            .sum();
        for material in &materials {
            let count = material.variation >> variation::VARIANT_SHIFT;
            if count > 0 {
                assert!(material.variant_layer >= layers);
                assert!(material.variant_layer + count <= layers + total);
            }
        }
        assert!(total >= 30, "{total}");
        // Ground cover: as many styles as the renderer has cover layers, heather last
        // (COVER_HEATHER), each a texture behind the seed variants of the grass top.
        let styles = cover_styles("grass_top");
        assert_eq!(styles.len(), variation::COVER_LAYERS as usize);
        assert_eq!(styles.last(), Some(&"heather"));
        let grass_top = assets
            .registry()
            .texture("cubeplanet:grass_top")
            .expect("grass top");
        let covered = assets
            .variants
            .iter()
            .find(|v| v.layer == grass_top.index())
            .expect("the grass top has variants");
        assert!(covered.cover);
        assert_eq!(
            covered.textures.len() as u32,
            covered.seeds + variation::COVER_LAYERS
        );
    }

    /// The owner's rule of 2026-12-20: the planets' ground is calm. Noise is the mean difference
    /// in code values between neighbouring texels.
    #[test]
    fn planet_ground_is_no_noisier_than_heimats_stone() {
        let assets = Assets::load(&[]).expect("the base pack loads");
        let size = TEXTURE_SIZE as usize;
        let noise = |key: &str| {
            let layer = assets.registry().texture(key).expect(key).index();
            let texels = &assets.textures[layer].albedo;
            let mut sum = 0_u32;
            for y in 0..size {
                for x in 0..size {
                    let here = texels[y * size + x];
                    for other in [(x + 1) % size + y * size, x + (y + 1) % size * size] {
                        sum += (0..3)
                            .map(|c| u32::from(here[c].abs_diff(texels[other][c])))
                            .sum::<u32>();
                    }
                }
            }
            f64::from(sum) / (6 * size * size) as f64
        };
        let limit = noise("cubeplanet:stone");
        let mut noisy = Vec::new();
        for texture in assets.registry().textures() {
            // Lava glows in flows, it is no ground.
            if texture.key.starts_with("cubeplanet:world_") && !texture.key.ends_with("_lava") {
                let found = noise(&texture.key);
                if found > limit {
                    noisy.push(format!("{} {found:.2} > {limit:.2}", texture.key));
                }
            }
        }
        assert!(noisy.is_empty(), "{noisy:?}");
    }

    #[test]
    fn mean_unit_is_a_fraction_of_full_scale() {
        assert_eq!(mean_unit(&[]), 0.0);
        assert_eq!(mean_unit(&[255, 255]), 1.0);
        assert!((mean_unit(&[0, 255]) - 0.5).abs() < 1e-6);
    }
}

#[cfg(test)]
mod painted_tests {
    use super::*;
    // CPU mirror of the Painted G-buffer addressing, in 16 px/m face coordinates.
    fn hash(x: i32, y: i32, z: i32, face: u32) -> u32 {
        let h = (x as u32).wrapping_mul(0x8da6b343)
            ^ (y as u32).wrapping_mul(0xd8163841)
            ^ (z as u32).wrapping_mul(0xcb1ab31f)
            ^ face.wrapping_mul(0x165667b1);
        let h = (h ^ (h >> 16)).wrapping_mul(0x7feb352d);
        let h = (h ^ (h >> 15)).wrapping_mul(0x846ca68b);
        h ^ (h >> 16)
    }

    fn address(x: i32, y: i32, depth: i32, face: u32, turn: u32, field: bool) -> usize {
        let bits = if field { 6 } else { 4 };
        // Stagger the joins by 0..14 texels. Only ownership changes, never the
        // texel spacing. The hash stays constant along each metre of the join.
        let bend = |along: i32, across: i32| {
            let w = hash(along >> 6, across >> 4, depth, face);
            ((w & 7) + ((w >> (8 + ((across & 15) / 3) * 3)) & 7)) as i32
        };
        let a = if field { (x + bend(x, y)) >> 6 } else { x >> 4 };
        let b = if field { (y + bend(y, x)) >> 6 } else { y >> 4 };
        let h = hash(a, b, depth, face);
        // Opposite parities use disjoint sets of three variants.
        let variant = ((a ^ b ^ depth) & 1) as u32 * 3 + (h >> 8) % 3;
        let pick = match turn {
            1 => h & 7,
            2 => (h & 1) | ((h & 2) << 1),
            3 => h & 1,
            _ => 0,
        };
        let x = if pick & 1 != 0 { !x } else { x };
        let (u, v) = match pick >> 1 {
            1 => (!y, x),
            2 => (!x, !y),
            3 => (y, !x),
            _ => (x, y),
        };
        let mask = (1 << bits) - 1;
        let u = (u as u32).wrapping_add(h >> 12) & mask;
        let v = (v as u32).wrapping_add(h >> 20) & mask;
        let layer = if field {
            variant * 16 + (v >> 4) * 4 + (u >> 4)
        } else {
            variant
        };
        (layer * 256 + (v & 15) * 16 + (u & 15)) as usize
    }

    fn noise(x: f32, y: f32) -> f32 {
        let ix = x.floor() as i32;
        let iy = y.floor() as i32;
        let ramp = |v: f32| v * v * (3.0 - 2.0 * v);
        let u = ramp(x - ix as f32);
        let v = ramp(y - iy as f32);
        let at = |i: i32, j: i32| {
            let h = (i as u32).wrapping_mul(0x8da6b343) ^ (j as u32).wrapping_mul(0xd8163841);
            let h = (h ^ (h >> 15)).wrapping_mul(0x2c1b3c6d);
            ((h ^ (h >> 12)) & 65535) as f32 / 65535.0
        };
        let row = |j| at(ix, j) * (1.0 - u) + at(ix + 1, j) * u;
        row(iy) * (1.0 - v) + row(iy + 1) * v
    }

    // Linear RGB multiplier. The short wave links the one-metre patterns,
    // the long wave varies temperature without lighting a whole hillside.
    fn gain(x: i32, y: i32) -> [f32; 3] {
        let x = (x as f32 + 0.5) / 16.0;
        let y = (y as f32 + 0.5) / 16.0;
        let dab = noise(x / 2.5, y / 2.5) - 0.5;
        let drift =
            noise(x / 11.0 + 9.0, y / 11.0 - 19.0) + noise(x / 43.0 - 7.0, y / 43.0 + 23.0) - 1.0;
        let value = 1.0 + 0.072 * dab;
        [
            value + 0.06 * drift,
            value - 0.007 * drift,
            value - 0.045 * drift,
        ]
    }

    // Measure linear luminance. A non-wrapping lag has zero contribution outside
    // the image, so displacement by a whole wall never compares it with itself.
    fn peaks(data: &[f32], n: usize, scale: usize) -> (f64, f64) {
        let count = data.len() as f64;
        let mean = data.iter().map(|&x| f64::from(x)).sum::<f64>() / count;
        let mut phase = [0.0; 256];
        let centered: Vec<f32> = data
            .iter()
            .enumerate()
            .map(|(i, &x)| {
                let c = f64::from(x) - mean;
                phase[(i / n % 16) * 16 + i % 16] += c;
                c as f32
            })
            .collect();
        let power = centered.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
        if power == 0.0 {
            return (0., 0.);
        }
        // Fraction of RMS locked to the same within-block texel positions.
        let locked = (phase.iter().map(|&x| x * x).sum::<f64>() * 256.0 / (count * power)).sqrt();
        let mut peak = 0.0f64;
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(&x, &y)| x * y).sum::<f32>() as f64;
        for lag in 1..=32 {
            let d = lag * 16;
            let across = centered
                .chunks_exact(n)
                .map(|row| dot(row, &row[d..]))
                .sum::<f64>();
            let down = dot(&centered, &centered[d * n..]);
            if lag > scale {
                peak = peak.max(across.abs().max(down.abs()) / power);
            }
        }
        (peak, locked)
    }

    fn brightness(t: &PbrTexture) -> Vec<[f32; 3]> {
        t.albedo
            .iter()
            .map(|&[r, g, b, a]| {
                let linear = |x: u8| {
                    let v = f32::from(x) / 255.;
                    if v <= 0.04045 {
                        v / 12.92
                    } else {
                        ((v + 0.055) / 1.055).powf(2.4)
                    }
                };
                [linear(r) * 0.2126, linear(g) * 0.7152, linear(b) * 0.0722]
                    .map(|c| c * f32::from(a) / 255.)
            })
            .collect()
    }

    fn measure(
        name: &str,
        tiles: &[PbrTexture],
        n: usize,
        face: u32,
        gains: &[[f32; 3]],
    ) -> (f64, f64) {
        let field = cp_proctex::is_painted_field(name);
        let texels: Vec<_> = tiles.iter().flat_map(brightness).collect();
        let turn = texture_turn(name) as u32;
        let values: Vec<_> = gains
            .iter()
            .enumerate()
            .map(|(i, &[r, g, b])| {
                let x = (i % n) as i32;
                let y = (i / n) as i32;
                let index = address(x, y, 0, face, turn, field);
                let c = texels[index];
                r * c[0] + g * c[1] + b * c[2]
            })
            .collect();
        peaks(&values, n, if field { 4 } else { 1 })
    }

    #[test]
    fn no_metre_grid_or_periodic_ground_and_wall() {
        // Exercise the shipped palettes and seeds as well as the recipe defaults.
        let mut cases = Vec::new();
        {
            let assets = Assets::load(&[]).unwrap();
            let materials = assets.gpu_materials();
            for (i, m) in materials.iter().enumerate() {
                m.validate(i).unwrap();
            }
            let flags =
                |key: &str| materials[assets.registry().material(key).unwrap().index()].variation;
            let order = |key: &str| (flags(key) >> variation::FRINGE_SHIFT) & 7;
            let ranks = [
                "stone",
                "gravel",
                "sand",
                "dirt",
                "grass_top",
                "moss",
                "snow",
            ];
            for (i, key) in ranks.into_iter().enumerate() {
                assert_eq!(order(&format!("cubeplanet:{key}")), i as u32 + 1);
            }
            for key in [
                "moon_dust",
                "world_cinder_ash",
                "world_thalassa_salt",
                "world_ignis_crust_top",
                "world_relikt_rust_top",
                "world_glacia_firn_top",
            ] {
                assert!(order(&format!("cubeplanet:{key}")) > 1);
            }
            assert_ne!(
                flags("cubeplanet:world_ignis_crust_top") & variation::THIN,
                0
            );
            assert_eq!(flags("cubeplanet:grass_top") & variation::THIN, 0);
            assert_eq!(order("cubeplanet:planks_oak"), 0);
            assert_ne!(flags("cubeplanet:planks_oak") & variation::WEAR, 0);
            let mut layers = assets.textures.len();
            for set in &assets.variants {
                layers += set.textures.len();
                let def = &assets.registry.textures()[set.layer];
                if let TextureSource::Procedural { recipe, .. } = &def.source
                    && painted(recipe)
                {
                    cases.push((recipe.clone(), set.textures.clone()));
                }
            }
            log::info!("{} materials, {layers} albedo layers", cases.len());
            assert!(layers <= 2048);
            assert!(cases.len() >= cp_proctex::style_recipes().count());
        }
        {
            for name in cp_proctex::style_recipes() {
                cases.push((
                    name.to_owned(),
                    paint_set(name, &cp_proctex::Params::new(), 101).unwrap(),
                ));
            }
        }
        let frozen = Assets::load(&[require_pack_dir(Pack::Frozen).unwrap()]).unwrap();
        let dust = frozen
            .registry
            .textures()
            .iter()
            .position(|d| d.key == "cubeplanet:moon_dust")
            .unwrap();
        let TextureSource::Procedural { recipe, .. } = &frozen.registry.textures()[dust].source
        else {
            panic!()
        };
        assert_eq!(variant_count(recipe), 0);
        assert_eq!(texture_turn(recipe), TextureTurn::Fixed);
        for (n, face) in [(1024, 2), (512, 4)] {
            let gains: Vec<_> = (0..n * n)
                .map(|i| gain((i % n) as i32, (i / n) as i32))
                .collect();
            let mut maxima = [0.0f64; 2];
            for (name, tiles) in &cases {
                let stride = if cp_proctex::is_painted_field(name) {
                    16
                } else {
                    1
                };
                assert_eq!(tiles.len(), stride * 6);
                for (i, tile) in tiles.chunks_exact(stride).enumerate() {
                    for other in tiles[..i * stride].chunks_exact(stride) {
                        assert!(
                            tile.iter().zip(other).any(|(a, b)| a.albedo != b.albedo),
                            "duplicate {name} variant {i}"
                        );
                    }
                }
                let (lag, grid) = measure(name, tiles, n, face, &gains);
                maxima[0] = maxima[0].max(lag);
                maxima[1] = maxima[1].max(grid);
                assert!(
                    lag <= 0.15 && grid <= 0.15,
                    "{name} size {n} peak {lag} grid {grid}"
                );
            }
            // Both the frozen pack and the original study used one fixed layer for dust.
            let old =
                cp_proctex::generate("painted_moon_dust", &cp_proctex::Params::new(), 186, 16)
                    .unwrap();
            for (label, tile) in [("frozen", frozen.texture(dust)), ("old painted", &old)] {
                let pixels = brightness(tile);
                let image: Vec<_> = (0..n * n)
                    .map(|i| pixels[(i / n % 16) * 16 + i % 16].iter().sum())
                    .collect();
                let before = peaks(&image, n, 1);
                assert!(before.0 > 0.15 && before.1 > 0.15);
                log::info!("{}m {label} {before:?}, new maxima {maxima:?}", n / 16);
            }
        }
    }

    #[test]
    fn adjacent_choices_are_distinct_on_both_axes() {
        for field in [true, false] {
            let step = if field { 64 } else { 16 };
            let variant =
                |x, y| address(x * step, y * step, 0, 2, 1, field) / (step * step) as usize;
            for x in -32..32 {
                for y in -32..32 {
                    assert_ne!(variant(x, y), variant(x + 1, y));
                    assert_ne!(variant(x, y), variant(x, y + 1));
                }
            }
        }
    }
}
