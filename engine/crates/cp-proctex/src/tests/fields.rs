//! The native-resolution fields for natural ground and their accent budget.
use crate::{Params, generate, is_painted_field, painted_field, painted_variant};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn legacy_tiles_keep_their_outputs_and_unknown_parameters_fail() {
    let params = Params::new();
    for &name in crate::recipes() {
        assert!(!is_painted_field(name));
        assert!(painted_field(name, &params, 983).unwrap().is_none());
        assert_eq!(
            painted_variant(name, &params, 983, 0).unwrap(),
            generate(name, &params, 983, 16).unwrap()
        );
    }
    let bad = params.with_variant("unknown", "bad");
    assert!(painted_field("painted_dirt", &bad, 19).is_err());
    assert!(painted_variant("painted_log_side", &bad, 19, 0).is_err());
}

#[test]
fn fields_span_cells_and_six_layouts_preserve_the_colour_balance() {
    let mut count = 0;
    for name in crate::style_recipes().filter(|name| is_painted_field(name)) {
        count += 1;
        let mut variants = BTreeSet::new();
        let mut histograms = BTreeSet::new();
        for seed in (0..6).map(|k| 121 + 7919 * k) {
            let tiles = painted_field(name, &Params::new(), seed).unwrap().unwrap();
            assert_eq!(tiles.len(), 16);
            let mut histogram = BTreeMap::new();
            for tile in &tiles {
                assert_eq!(tile.size, 16);
                for texel in &tile.albedo {
                    *histogram.entry(*texel).or_insert(0) += 1;
                }
            }
            assert!((3..=5).contains(&histogram.len()));
            histograms.insert(histogram);
            let pixel = |x: usize, y: usize| {
                tiles[(y % 64 / 16) * 4 + x % 64 / 16].albedo[(y % 16) * 16 + x % 16]
            };
            let mut seams = 0;
            let mut inner = 0;
            for x in 0..64 {
                for y in 0..64 {
                    let change = u32::from(pixel(x, y) != pixel(x + 1, y))
                        + u32::from(pixel(y, x) != pixel(y, x + 1));
                    if x % 16 == 15 {
                        seams += change;
                    } else {
                        inner += change;
                    }
                }
            }
            assert!(
                seams * 15 < inner * 2,
                "{name} {seed} seam {seams} interior {inner}"
            );
            assert!(variants.insert(tiles.into_iter().flat_map(|t| t.albedo).collect::<Vec<_>>()));
        }
        assert_eq!(histograms.len(), 1, "{name}");
    }
    assert_eq!(count, 9);
}

#[test]
fn each_single_cell_material_has_six_arrangements() {
    for name in crate::style_recipes().filter(|name| !is_painted_field(name)) {
        let mut layouts = BTreeSet::new();
        for variant in 0..6 {
            let tile = painted_variant(
                name,
                &Params::new(),
                102 + 7919 * u64::from(variant),
                variant,
            )
            .unwrap();
            assert!(layouts.insert(tile.albedo), "{name} {variant}");
        }
    }
}

#[test]
fn cutouts_and_colour_finds_are_rare() {
    // The shadow path uses the base leaf layer. All layouts must have its solid silhouette.
    for k in 0..6 {
        let tile = painted_variant(
            "painted_leaves",
            &Params::new(),
            204 + 7919 * u64::from(k),
            k,
        )
        .unwrap();
        assert!(tile.albedo.iter().all(|texel| texel[3] == 255));
    }
    for name in [
        "painted_relikt_glass",
        "painted_ignis_ground",
        "painted_cinder_slag",
    ] {
        for k in 0..6 {
            let tile = painted_variant(name, &Params::new(), 204 + 7919 * u64::from(k), k).unwrap();
            let hits = tile
                .albedo
                .iter()
                .filter(|&&[r, g, b, a]| {
                    a == 0 || [[146, 92, 190], [224, 183, 45], [185, 68, 34]].contains(&[r, g, b])
                })
                .count();
            assert_eq!(hits > 0, k == 1, "{name} {k}");
        }
    }
}
