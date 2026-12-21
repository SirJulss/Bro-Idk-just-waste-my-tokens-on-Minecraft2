//! Painted terrain. Both moods share the same brush scale, palette builder and sampling.

mod motifs;

use super::{
    Canvas, Grid, Painting, ParamInfo, ParamKind, Params, Recipe, Rgb8, Tint, color, color_param,
    heights, recipe, tinted,
};
use crate::palette::{Shading, ramp, swatches};

const BASE: ParamInfo = color_param("color", "body colour, before any biome tint");
const PLAIN: &[ParamInfo] = &[
    BASE,
    ParamInfo {
        key: "contrast",
        kind: ParamKind::Variant(&["soft", "quiet"]),
        summary: "compress the palette of a weathered or reflective surface",
    },
];
const BARK: &[ParamInfo] = &[
    BASE,
    ParamInfo {
        key: "style",
        kind: ParamKind::Variant(&["furrowed", "birch", "scaly", "smooth"]),
        summary: "long ridges, pale paper bark, plates or horizontal scars",
    },
];
const FOLIAGE: &[ParamInfo] = &[
    BASE,
    ParamInfo {
        key: "style",
        kind: ParamKind::Variant(&["broad", "needle", "blossom"]),
        summary: "rounded sprays, hanging needles or blossom clusters",
    },
];
const MINERAL: &[ParamInfo] = &[
    BASE,
    color_param("ore", "mineral colour against the stone body"),
    ParamInfo {
        key: "style",
        kind: ParamKind::Variant(&["nuggets", "crystals", "flecks", "lumps"]),
        summary: "rounded copper, pointed tin, iron seams or coal chunks",
    },
];

// Keep the name, default sRGB, parameter schema and painter in one table. Planet
// surfaces use the pack texture key without its world_ prefix.
macro_rules! surfaces {
    ($(($key:literal, $surface:ident, $base:literal, $summary:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Surface { $($surface),+ }

        pub(super) static RECIPES: &[Recipe] = &[$(
            $surface.entry(concat!("painted_", $key), $summary, |c,p| paint(c,p,$surface,$base)),
        )+];
    };
}

use Surface::*;
surfaces![
    ("grass_top", Grass, 0xd6cbb2, "Windblown meadow"),
    ("grass_side", Bank, 0xd6cbb2, "A skirt of hanging turf"),
    ("dirt", Dirt, 0x935e40, "Clods of warm earth"),
    ("stone", Stone, 0x93877c, "Broken ledges"),
    ("slate", Slate, 0x627788, "Split seams"),
    ("limestone", Lime, 0xbaae98, "Pale chalk faces"),
    ("gravel", Gravel, 0x9e8a75, "River pebbles"),
    ("clay", Clay, 0xab7359, "Wet banks"),
    ("sand", Sand, 0xdbb473, "Low swept ridges"),
    ("snow", Snow, 0xe1ebf5, "Snowdrifts"),
    ("water", Water, 0xb8dfd3, "Reflections on water"),
    ("log_side", Bark, 0x905933, "Standing bark"),
    ("log_top", Rings, 0xd69851, "Open growth rings"),
    ("leaves", Leaves, 0xc6d9b3, "Overlapping sprays"),
    ("ore", Ore, 0x93877c, "Mineral lenses in broken stone"),
    ("basalt", Basalt, 0x514455, "Volcanic columns"),
    ("ice", Ice, 0x80bfde, "Fractured ice"),
    ("moon_dust", Dust, 0x929091, "Pale ejecta"),
    ("moon_rock", Rock, 0x777577, "Fractured crater wall"),
    ("mare", Mare, 0x494850, "Dark impact floor"),
    ("cinder_ash", Ash, 0x948f8c, "Ash over angular gravel"),
    ("cinder_char", Char, 0x56514f, "Scorched slate"),
    (
        "cinder_slag",
        Slag,
        0x393434,
        "Black basalt with an ember seam"
    ),
    ("ignis_basalt", Column, 0x3c3438, "Basalt with a burnt lip"),
    ("ignis_ground", Fume, 0x3c3438, "Sulphur on exposed basalt"),
    ("ignis_lava", Flow, 0xea661a, "Open seams in cooling lava"),
    ("thalassa_brine", Brine, 0x0a9282, "Turquoise tidal pools"),
    (
        "thalassa_crust_top",
        Salt,
        0xf3ebe3,
        "Wind-scoured salt pans"
    ),
    ("zephyr_crag", Purple, 0x42314a, "Violet cliff faces"),
    (
        "zephyr_lichen_top",
        Lichen,
        0x443349,
        "Pale lichen on violet rock"
    ),
    ("zephyr_vein", Vein, 0x44334a, "Gold in a broken ledge"),
    (
        "ignis_crust_top",
        Crust,
        0x3c3438,
        "A thicker sulphur crust"
    ),
    ("glacia_ice", Glacier, 0x439bc7, "Glacial fracture plane"),
    ("glacia_deep", Deep, 0x235f88, "Deep blue ice"),
    ("glacia_firn_top", Firn, 0xc4ddf2, "Windswept firn"),
    ("glacia_firn_side", Shelf, 0x8fc4e5, "Firn shelf over ice"),
    (
        "relikt_rust_top",
        Rust,
        0xa34a2b,
        "Rust over shattered rock"
    ),
    ("relikt_crag", Crag, 0x813925, "Iron red cliffs"),
    (
        "relikt_glass",
        Glass,
        0x322937,
        "Glassy fracture with a violet edge"
    ),
    ("relikt_pale", Pale, 0xae9580, "Pale wind-scoured rock"),
];

impl Surface {
    const fn entry(
        self,
        name: &'static str,
        summary: &'static str,
        painter: fn(&Canvas, &Params) -> Painting,
    ) -> Recipe {
        let params = match self {
            Bark => BARK,
            Leaves => FOLIAGE,
            Ore => MINERAL,
            _ => PLAIN,
        };
        let tint = match self {
            Grass | Bank => Tint::Grass,
            Water => Tint::Water,
            Leaves => Tint::Foliage,
            _ => Tint::None,
        };
        let mut entry = tinted(recipe(name, summary, params, painter), tint);
        entry.info.cutout = matches!(self, Leaves);
        entry
    }

    fn colors(self, base: Rgb8, params: &Params) -> Vec<Rgb8> {
        if self == Bark && params.variant("style") == Some("birch") {
            // Keep the paper close to white. Reserve the two darker inks
            // for the centres and frayed ends of the horizontal scars.
            let mut paper = ramp(base, Shading::new(5, 0.04));
            paper[0] = [62, 56, 59];
            paper[1] = [178, 171, 168];
            return paper;
        }
        // The middle three values carry most of a face. Save the full range for
        // small broken rims and fissures, especially against a dark sky.
        let shading = match self {
            Grass | Water => Shading::new(5, 0.12).shift(2.15).tintable(),
            // A bank stands in raking light and needs the drawing of its
            // locks to read from a few metres.
            Bank => Shading::new(5, 0.17).shift(2.15).tintable(),
            Leaves => Shading::new(5, 0.17).shift(2.15).tintable(),
            Sand | Snow | Salt => Shading::new(5, 0.108).shift(2.15),
            Brine | Purple | Lichen | Vein => Shading::new(5, 0.095).shift(1.2),
            Dirt | Clay | Stone | Ore | Slate | Lime | Gravel | Bark | Rings => {
                Shading::new(5, 0.155).shift(2.15)
            }
            Dust => Shading::new(9, 0.185).shift(0.52),
            Rock | Mare => Shading::new(9, 0.25).shift(0.52),
            Ice | Glacier | Deep | Shelf | Firn => Shading::new(9, 0.25).shift(1.3),
            _ => Shading::new(9, 0.265).shift(1.12),
        };
        let mut colors = ramp(base, shading);
        if shading.tones == 9 {
            // Compress the three body tones without lifting the fault or dulling its lip.
            colors = [0, 3, 4, 5, 8].map(|i| colors[i]).to_vec();
        }
        match self {
            Ore => {
                let ore = color(params, "ore", [231, 191, 134]);
                let piece = ramp(ore, Shading::new(2, 0.14).shift(1.7));
                colors = vec![colors[1], colors[2], colors[3], piece[0], piece[1]];
            }
            Fume | Crust => {
                colors[3] = [134, 101, 46];
                colors[4] = [224, 183, 45];
            }
            Slag => colors[4] = [185, 68, 34],
            Vein => colors[4] = [185, 134, 64],
            Lichen => colors[4] = [168, 146, 151],
            Flow => {
                colors[0] = [68, 32, 38];
                colors[3] = [255, 143, 24];
                colors[4] = [255, 202, 63];
            }
            Glass => colors[4] = [146, 92, 190],
            Rust => colors[0] = [53, 37, 44],
            _ => {}
        }
        colors
    }
}

fn paint(canvas: &Canvas, params: &Params, surface: Surface, default: u32) -> Painting {
    let [_, r, g, b] = default.to_be_bytes();
    let body = color(params, "color", [r, g, b]);
    let mut colors = surface.colors(body, params);
    // Keep silhouettes and the spacing of the brush marks. Reduce only the
    // code-value steps, including the edges of mineral inclusions.
    if let Some(contrast) = params.variant("contrast") {
        let weight = if contrast == "quiet" { 45 } else { 68 };
        for tone in &mut colors {
            for (channel, base) in tone.iter_mut().zip(body) {
                *channel = ((u16::from(*channel) * weight + u16::from(base) * (100 - weight) + 50)
                    / 100) as u8;
            }
        }
    }
    let style = params.variant("style").unwrap_or_default();
    let layer = canvas.stamp(&motifs::design(canvas, surface, style));
    let holes = (surface == Leaves).then(|| layer.map(|t| t == motifs::HOLE));
    let index = layer.map(|tone| match (surface, tone) {
        (_, motifs::HOLE) => 0,
        (Ore, _) => [0, 0, 1, 2, 2, 3, 4][usize::from(tone)],
        _ => tone,
    });
    let roughness = match surface {
        Water | Brine => 0.12,
        Ice | Deep | Glacier | Glass => 0.27,
        Bark | Rings => 0.81,
        Leaves => 0.78,
        _ => 0.93,
    };
    let mut palette = swatches(&colors, &[roughness; 5]);
    if surface == Flow {
        for (tone, emission) in palette.iter_mut().zip([0., 0.18, 0.58, 0.86, 1.]) {
            tone.emissive = emission;
        }
    }
    if surface == Ore && style != "lumps" {
        palette[3].roughness = 0.52;
        palette[4].roughness = 0.38;
    }
    Painting {
        palette,
        height: heights(&index, &[0.18, 0.34, 0.5, 0.66, 0.82]),
        index,
        holes,
        relief: 0.56,
    }
}
