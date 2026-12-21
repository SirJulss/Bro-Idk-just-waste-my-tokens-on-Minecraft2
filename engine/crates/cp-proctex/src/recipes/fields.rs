//! Native painted ground lives on a four-metre torus. Cut it into array layers
//! only after computing the normals, so derivatives can cross the cell joins.
use cp_core::hash::Rng;

use super::{Canvas, Grid, Params, heights};
use crate::palette::{Shading, ramp};
use crate::{PbrTexture, ProcTexError, generate};

const BLOCK: usize = 16;
const ACROSS: usize = 4;
const SIZE: usize = BLOCK * ACROSS;

/// Whether the recipe has a four-metre painting at 16 pixels per metre.
#[must_use]
pub fn is_painted_field(recipe: &str) -> bool {
    matches!(
        recipe,
        "painted_grass_top"
            | "painted_dirt"
            | "painted_stone"
            | "painted_sand"
            | "painted_snow"
            | "painted_moon_dust"
            | "painted_cinder_ash"
            | "painted_relikt_rust_top"
            | "painted_relikt_crag"
    )
}

/// A four-metre painting split into sixteen 16 px array layers in row-major
/// order (image right, image down). Other names return `None`.
///
/// # Errors
/// Returns the same parameter errors as [`generate`] for field recipes.
pub fn painted_field(
    recipe: &str,
    params: &Params,
    seed: u64,
) -> Result<Option<Vec<PbrTexture>>, ProcTexError> {
    if !is_painted_field(recipe) {
        return Ok(None);
    }
    let entry = super::find(recipe).expect("fields have a registered base recipe");
    entry.check(params)?;
    let canvas = Canvas::new(recipe, seed, BLOCK, (0, 0));
    let mut paint = (entry.paint)(&canvas, params);
    // The light on Kiesel already carries the sky. Keep only a trace of blue
    // in the dust and use the pack colour for its value.
    if recipe == "painted_moon_dust" {
        let [r, g, b] = paint.palette[2].rgb.map(u16::from);
        let grey = ((r + g + b) / 3) as u8;
        let dust = ramp([grey; 3], Shading::new(9, 0.15).shift(0.25));
        for (tone, i) in paint.palette.iter_mut().zip([0, 3, 4, 5, 8]) {
            tone.rgb = dust[i];
        }
    }
    paint.index = layout(recipe, &mut canvas.rng(90));
    paint.height = heights(&paint.index, &[0.18, 0.34, 0.5, 0.66, 0.82]);
    paint.relief /= ACROSS as f64;
    let field = paint.finish();
    Ok(Some(
        (0..ACROSS * ACROSS)
            .map(|i| cell(&field, i % ACROSS, i / ACROSS))
            .collect(),
    ))
}

fn cell(field: &PbrTexture, x: usize, y: usize) -> PbrTexture {
    let extract = |row: usize| {
        let start = (y * BLOCK + row) * SIZE + x * BLOCK;
        start..start + BLOCK
    };
    let indices = (0..BLOCK).flat_map(extract);
    PbrTexture {
        size: BLOCK as u32,
        albedo: indices.clone().map(|i| field.albedo[i]).collect(),
        height: indices.clone().map(|i| field.height[i]).collect(),
        normal: indices.clone().map(|i| field.normal[i]).collect(),
        roughness: indices.clone().map(|i| field.roughness[i]).collect(),
        emissive: indices.map(|i| field.emissive[i]).collect(),
    }
}

/// A one-metre tile at 16 px for the painted array. `seed` already includes
/// the variant offset. Only variant 1 carries a find or a bright fracture.
/// All six leaf tiles have the same silhouette, including in the shadow pass.
///
/// # Errors
/// Returns the same recipe and parameter errors as [`generate`].
pub fn painted_variant(
    recipe: &str,
    params: &Params,
    seed: u64,
    variant: u32,
) -> Result<PbrTexture, ProcTexError> {
    if !recipe.starts_with("painted_") {
        return generate(recipe, params, seed, BLOCK as u32);
    }
    let entry = super::find(recipe).ok_or_else(|| ProcTexError::UnknownRecipe {
        recipe: recipe.to_owned(),
    })?;
    entry.check(params)?;
    let canvas = Canvas::new(recipe, seed, BLOCK, (0, 0));
    let mut paint = (entry.paint)(&canvas, params);
    // The lip now comes from neighbouring materials. A baked white stripe
    // would repeat at every metre down a wall of firn.
    if recipe == "painted_glacia_firn_side" {
        let crust = super::find("painted_glacia_firn_top").expect("firn has a top face");
        paint.index = (crust.paint)(&canvas, params).index;
    }
    if let Some(holes) = paint.holes.take() {
        paint.index = Grid::from_fn(BLOCK, |x, y| {
            if holes.get(x, y) {
                if variant == 1 { 3 } else { 1 }
            } else {
                paint.index.get(x, y)
            }
        });
    } else if variant != 1 {
        paint.index = paint.index.map(|value| match (recipe, value) {
            ("painted_ignis_ground", 3 | 4) => 2,
            ("painted_zephyr_lichen_top" | "painted_zephyr_vein", 4) => 3,
            ("painted_ignis_crust_top", 4) => 3,
            ("painted_cinder_slag" | "painted_relikt_glass", 4) => 1,
            (
                "painted_moon_rock"
                | "painted_mare"
                | "painted_relikt_pale"
                | "painted_cinder_char"
                | "painted_ignis_basalt",
                _,
            ) => value.clamp(1, 3),
            _ => value,
        });
    }
    // Each shear permutes complete rows or columns, so a change of brush
    // curvature cannot change coverage or the balance of the palette.
    let mut rng = canvas.rng(41);
    let mut phase = || rng.range_u32(0, 16) as usize;
    let (a, b) = (phase(), phase());
    let sway = |i: usize| [0, 0, 1, 1, 1, 1, 1, 0, 0, 0, -1, -1, -1, -1, -1, 0][i % 16];
    paint.index = Grid::from_fn(BLOCK, |x, y| {
        let u = x as i64 + sway(y + a);
        let v = y as i64 + sway(u.rem_euclid(16) as usize + b);
        paint.index.wrapped(u, v)
    });
    paint.height = heights(&paint.index, &[0.18, 0.34, 0.5, 0.66, 0.82]);
    Ok(paint.finish())
}

// Paint overlapping strokes. A high absolute pressure wins a larger share
// of light or shade. Rank the result once over all sixteen cells to keep the
// amount of every tone constant across layouts, including the 1x1 mip mean.
fn layout(recipe: &str, rng: &mut Rng) -> Grid<u8> {
    let grass = recipe == "painted_grass_top";
    let dust = recipe == "painted_moon_dust";
    let rock = matches!(recipe, "painted_relikt_crag" | "painted_relikt_rust_top");
    let ash = recipe == "painted_cinder_ash";
    let angular = rock || ash || recipe == "painted_stone";
    let swept = matches!(recipe, "painted_sand" | "painted_snow") || dust;
    let mut ground = Grid::filled(SIZE, 0.0_f64);
    for pass in 0..2 {
        let detail = pass == 1;
        let count = if !detail {
            24
        } else if grass {
            75
        } else if rock {
            14
        } else {
            30
        };
        for n in 0..count {
            let x = i64::from(rng.range_u32(0, 64));
            let y = i64::from(rng.range_u32(0, 64));
            let w = i64::from(if detail {
                rng.range_u32(3, 10)
            } else {
                rng.range_u32(11, 26)
            });
            let h = i64::from(if detail {
                rng.range_u32(2, 5)
            } else {
                rng.range_u32(5, 12)
            });
            let h = if swept { 1 + 2 * h / 3 } else { h };
            let tilt = i64::from(rng.range_u32(0, 7)) - 3;
            let load = (0.7 + rng.f64() * 0.6) * if n % 2 == 0 { 1.0 } else { -1.0 };
            let phase = i64::from(rng.range_u32(0, 6));
            for u in -w..=w {
                let t = u as f64 / w as f64;
                let drift = if swept {
                    u * tilt / 10 + (phase - 2) * u * u / (w * w)
                } else {
                    u * tilt / 8
                };
                // Planes have bevelled ends. Softer strokes curve all the way
                // round and grass breaks into tufts of two or three blades.
                let cap = if angular {
                    ((w - u.abs()) * 2).min(h)
                } else {
                    (h as f64 * (1.0 - t * t).sqrt() + 0.5) as i64
                };
                let tips = if grass && detail {
                    (u + phase).rem_euclid(5) / 2
                } else {
                    0
                };
                for v in tips - cap..cap {
                    let bend = if grass { -v / 2 } else { 0 };
                    // Broken plates overlap across the main fault direction.
                    // Avoid combing the whole four-metre area along one axis.
                    let (a, b) = if angular && phase <= 1 {
                        (x + v + drift, y + u)
                    } else {
                        (x + u + bend, y + v + drift)
                    };
                    let old = ground.wrapped(a, b);
                    let depth = v as f64 / h as f64;
                    let mut mark = load * (1.0 - 0.25 * t * t - 0.25 * depth);
                    if angular && !detail && cap == h {
                        // A broken, narrow fault below a broad plane. Its
                        // upper lip catches light in a separate brush pass.
                        if v == cap - 1 && n % 4 == 0 {
                            mark = -2.4 - 0.7 * (1.0 - t * t);
                        } else if v == -cap && n % 5 == 1 {
                            mark = 2.0 + 0.8 * (1.0 - t * t);
                        }
                    }
                    ground.set_wrapped(a, b, 0.33 * old + mark);
                }
            }
        }
    }
    let spread = if rock {
        0.036
    } else if dust {
        0.006
    } else {
        0.019
    };
    let mut sorted: Vec<_> = ground.cells().iter().copied().enumerate().collect();
    sorted.sort_by(|(_, a), (_, b)| a.total_cmp(b));
    let mut tones = Grid::filled(SIZE, 2);
    for (rank, (i, _)) in sorted.into_iter().enumerate() {
        let q = rank as f64 / (SIZE * SIZE) as f64;
        let tone = [spread, 0.28, 0.72, 1.0 - spread].partition_point(|&edge| q >= edge);
        tones.set_wrapped((i % SIZE) as i64, (i / SIZE) as i64, tone as u8);
    }
    tones
}
