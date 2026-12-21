//! Painted terrain keeps its mean albedo from the nearest stamp to the last mip.

use super::{coverage, default, palette, visible, weight};
use crate::color::rgb8_to_linear;
use crate::{Params, Tint, average_color, generate, generate_window, mip_chain, recipe_info};

const STUDY: &[&str] = &[
    "grass_top",
    "grass_side",
    "dirt",
    "stone",
    "slate",
    "limestone",
    "gravel",
    "sand",
    "clay",
    "snow",
    "water",
    "log_side",
    "log_top",
    "leaves",
    "ore",
    "basalt",
    "ice",
    "moon_dust",
    "moon_rock",
    "mare",
    "cinder_ash",
    "cinder_char",
    "cinder_slag",
    "ignis_basalt",
    "ignis_ground",
    "ignis_lava",
    "thalassa_brine",
    "thalassa_crust_top",
    "zephyr_crag",
    "zephyr_lichen_top",
    "zephyr_vein",
    "ignis_crust_top",
    "glacia_ice",
    "glacia_deep",
    "glacia_firn_top",
    "glacia_firn_side",
    "relikt_rust_top",
    "relikt_crag",
    "relikt_glass",
    "relikt_pale",
];

#[test]
fn three_distinct_arrangements_keep_the_same_far_colour() {
    for &surface in STUDY {
        let name = format!("painted_{surface}");
        let info = recipe_info(&name).unwrap_or_else(|| panic!("missing {name}"));
        let variants = [101, 8020, 15939].map(|seed| default(&name, seed));
        let base = &variants[0];
        assert_eq!(base, &default(&name, 101));
        for (i, tile) in variants.iter().enumerate() {
            for other in &variants[..i] {
                assert_ne!(tile.albedo, other.albedo, "{name}");
            }
            let mean = average_color(tile);
            assert_eq!(mean, average_color(base), "{name}");
            let chain = mip_chain(tile, info.alpha_mode());
            let last = chain.last().unwrap().albedo[0];
            let far = rgb8_to_linear([last[0], last[1], last[2]]);
            for (a, b) in far.into_iter().zip(mean) {
                assert!((a - f64::from(b)).abs() < 0.0046, "{name}");
            }
            let count = palette(tile).len();
            let range = if matches!(surface, "ignis_ground" | "ignis_crust_top" | "relikt_glass") {
                3..=5
            } else {
                4..=5
            };
            assert!(range.contains(&count), "{name}: {count} tones");
            if info.tint != Tint::None {
                assert!(visible(tile).all(|c| weight(c) == 1.0), "{name}");
            }
        }
    }
}

#[test]
fn motifs_wrap_and_follow_the_design_grid() {
    for &surface in STUDY {
        let name = format!("painted_{surface}");
        let tile = default(&name, 22);
        let shifted = generate_window(&name, &Params::new(), 22, 32, (-7, 37)).unwrap();
        for y in 0..32 {
            for x in 0..32 {
                let source = ((y + 37) % 32 / 2) * 16 + (x + 25) % 32 / 2;
                assert_eq!(shifted.albedo[y * 32 + x], tile.albedo[source], "{name}");
            }
        }
    }
}

#[test]
fn crowns_have_a_few_connected_openings() {
    let name = "painted_leaves";
    assert!(recipe_info(name).unwrap().cutout);
    for style in ["broad", "needle", "blossom"] {
        let params = Params::new().with_variant("style", style);
        for seed in 0..24 {
            let tile = generate(name, &params, seed, 16).unwrap();
            assert!((0.92..0.995).contains(&coverage(&tile)));
            let open = |x: usize, y: usize| tile.albedo[(y % 16) * 16 + x % 16][3] == 0;
            for y in 0..16 {
                for x in 0..16 {
                    if open(x, y) {
                        assert!(
                            open(x + 1, y) || open(x + 15, y) || open(x, y + 1) || open(x, y + 15),
                            "{name} {style} {seed}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_outer_rock_has_a_harder_value_break_than_the_meadow() {
    fn span(name: &str) -> f64 {
        let values = visible(&default(name, 104))
            .map(|rgb| {
                let y = super::luminance(rgb);
                if y > 0.008856 {
                    116.0 * cp_core::det::cbrt(y) - 16.0
                } else {
                    903.3 * y
                }
            })
            .collect::<Vec<_>>();
        let rank = |a: &&f64, b: &&f64| a.total_cmp(b);
        values.iter().max_by(rank).unwrap() - values.iter().min_by(rank).unwrap()
    }
    assert!(span("painted_grass_top") < 17.0);
    for name in [
        "moon_rock",
        "cinder_char",
        "ignis_basalt",
        "glacia_ice",
        "relikt_crag",
    ] {
        assert!(span(&format!("painted_{name}")) > 23.0, "{name}");
    }
}

#[test]
fn all_pack_styles_are_drawn_and_keep_their_colour_balance() {
    let catalog: Vec<_> = crate::style_recipes().collect();
    assert_eq!(catalog.len(), STUDY.len());
    for surface in STUDY {
        let name = format!("painted_{surface}");
        assert!(catalog.contains(&name.as_str()));
        for param in recipe_info(&name).unwrap().params {
            let crate::ParamKind::Variant(styles) = param.kind else {
                continue;
            };
            let mut seen = std::collections::BTreeSet::new();
            for style in styles {
                let p = Params::new().with_variant(param.key, style);
                let tile = generate(&name, &p, 101, 16).unwrap();
                for seed in [8020, 15939] {
                    let other = generate(&name, &p, seed, 16).unwrap();
                    assert_eq!(average_color(&tile), average_color(&other));
                }
                assert!(
                    seen.insert(tile.albedo),
                    "{name} {style} repeats another style"
                );
            }
        }
    }
}

#[test]
fn free_edges_have_no_frame() {
    for recipe in crate::style_recipes() {
        let info = recipe_info(recipe).unwrap();
        let entry = super::Entry {
            label: recipe.to_owned(),
            recipe,
            params: Params::new(),
            tint: info.tint,
            cutout: info.cutout,
        };
        for columns in [true, false] {
            // Turf and firn continue sideways only, with an exposed bank below.
            if !columns && matches!(recipe, "painted_grass_side" | "painted_glacia_firn_side") {
                continue;
            }
            let (seam, inside, peak) = super::tiling::edge_steps(&entry, columns);
            assert!(
                seam <= 1.2 * inside && seam <= peak,
                "{recipe} columns={columns} seam={seam} inside={inside}"
            );
        }
    }
}
