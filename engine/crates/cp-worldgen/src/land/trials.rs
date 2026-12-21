use super::*;
use cp_core::face::Face;
use cp_core::math::DVec3;
use cp_voxel::BaseSource;

use crate::{CubeShape, palette::numbered_palette};
use cp_core::block::BlockFlags;

pub(super) const HOME: CubeShape = CubeShape {
    edge: 40960,
    grid_offset: 1365,
    sea_level: 0.,
};
const MOON: CubeShape = CubeShape {
    edge: 5500,
    grid_offset: 0,
    sea_level: 0.,
};

pub(super) fn build(seed: u64, cube: CubeShape, def: LandDef) -> LandSource {
    LandSource::new(
        seed,
        cube,
        def,
        numbered_palette(),
        &[BlockFlags::OPAQUE; 19],
    )
    .unwrap()
}

fn profile(i: usize) -> Steps {
    let phase_m = [0., 14., 32.][i];
    Steps {
        phase_m,
        threshold: 0.25,
        retreat_m: 31.,
        taper: [1.65, 0.75],
        width: 0.125,
        apron: 0.15,
    }
}

fn profiles(i: usize, cinder: bool) -> Vec<Landform> {
    let (h, riser) = [(32, 0.2), (48, 0.125), (64, 0.08)][i];
    let heights = if cinder { [42, h, 58] } else { [12, h, 24] };
    heights
        .into_iter()
        .enumerate()
        .map(|(i, height)| Landform {
            key: format!("form_{i}"),
            step: Step { height, riser },
            weights: std::array::from_fn(|j| {
                let x = (j % 3) as f64 * 0.5;
                let y = (j / 3) as f64 * 0.5;
                [(1. - x) * (1. - y), x * (1. - y), y][i]
            }),
            ..Landform::default()
        })
        .collect()
}

fn craters(r: f64) -> RoundClass {
    let sites = [
        (-180., -75., 510.),
        (470., 420., 225.),
        (-660., 640., 175.),
        (600., -590., 280.),
        (-770., -675., 95.),
        (95., -110., 65.),
        (730., 185., 117.),
        (310., 1050., 139.),
        (615., 1080., 231.),
        (r - 75., 180., 250.),
    ]
    .map(|(x, y, radius)| Round {
        centre: DVec3::new(x, y, r),
        radius,
        relief: (radius / 510.).sqrt(),
    })
    .to_vec();
    RoundClass {
        through: 5,
        roughness_m: 19.,
        sites,
        metric: Metric::Round,
        knots: vec![
            (0., -82.),
            (0.43, -80.),
            (0.56, -65.),
            (0.605, -64.),
            (0.62, -52.),
            (0.72, -49.),
            (0.74, -31.),
            (0.785, -29.),
            (0.81, -15.),
            (0.86, -12.),
            (0.87, 0.),
            (0.95, 8.),
            (0.965, 23.),
            (1., 34.17),
            (1.2, 6.),
            (1.55, 0.),
        ],
    }
}

pub(super) fn stage(i: usize) -> LandSource {
    build(
        14159,
        HOME,
        LandDef {
            macro_form: MacroForm {
                datum: 125.,
                hills: 110.,
                mountains: 1050.,
                shelf: None,
            },
            rim: Rim::Sea,
            valley: (i >= 1).then_some(Valley {
                offset: 0.,
                slope: 0.42,
                half_width: 320.,
                depth: 85.,
                meander_m: 275.,
            }),
            steps: (i >= 2).then_some(profile(2)),
            landforms: profiles(2, false),
            carve_m: if i >= 3 { 32. } else { 0. },
            grid: if i >= 4 {
                ColumnGrid {
                    width: 4,
                    jitter_m: 0.65,
                }
            } else {
                ColumnGrid {
                    width: 1,
                    jitter_m: 0.,
                }
            },
            rounds: if i >= 5 {
                vec![craters(20480.)]
            } else {
                vec![]
            },
            ..LandDef::default()
        },
    )
}

pub(super) fn heimat() -> LandSource {
    let (def, _) =
        LandDef::from_toml(include_str!("../../content/base/land/heimat.toml"), HOME).unwrap();
    build(14159, HOME, def)
}
// Parameters of the three pre-rolloff regression cells.
pub(super) fn previous_relief() -> LandSource {
    let mut def = heimat().def;
    let n = &mut def.noise;
    n.edge_m = 0.;
    n.sea_depth_m = 0.;
    n.crest_m = 0.;
    n.tread_m = 0.;
    n.lip_m = 0.;
    n.ridge_width = 2.2;
    n.block_share = 0.04;
    n.fracture_mix = [0.54, 0.30, 0.16];
    def.steps.as_mut().unwrap().retreat_m = 23.;
    for (form, carve) in def
        .landforms
        .iter_mut()
        .zip([32., 17., 24., 20., 1.3, 2., 15., 5.])
    {
        form.carve_m = carve;
    }
    build(14159, HOME, def)
}
pub(super) fn cinder() -> LandSource {
    let mut profile = profile(2);
    profile.threshold = -0.21;
    profile.retreat_m = 40.;
    build(
        14165,
        HOME,
        LandDef {
            macro_form: MacroForm {
                datum: 80.,
                hills: 57.,
                mountains: 460.,
                shelf: None,
            },
            steps: Some(profile),
            landforms: profiles(2, true),
            grid: ColumnGrid {
                width: 4,
                jitter_m: 0.98,
            },
            carve_m: 26.,
            ..LandDef::default()
        },
    )
}
pub(super) fn kiesel() -> LandSource {
    let (def, _) =
        LandDef::from_toml(include_str!("../../content/base/land/kiesel.toml"), MOON).unwrap();
    build(14160, MOON, def)
}
pub(super) fn sea() -> LandSource {
    build(
        42,
        HOME,
        LandDef {
            macro_form: MacroForm {
                datum: -700.,
                ..MacroForm::default()
            },
            rim: Rim::Sea,
            ..LandDef::default()
        },
    )
}
pub(super) fn cliff() -> LandSource {
    build(
        42,
        HOME,
        LandDef {
            macro_form: MacroForm {
                datum: -700.,
                shelf: Some(Shelf {
                    from: 0.,
                    to: 20476.,
                    rise: 1700.,
                }),
                ..MacroForm::default()
            },
            rim: Rim::Sea,
            ..LandDef::default()
        },
    )
}
pub(super) fn cliff_dry() -> LandSource {
    build(
        42,
        HOME,
        LandDef {
            rim: Rim::Dry,
            ..cliff().def
        },
    )
}
fn slab(u: [i32; 2], v: [i32; 2], height: [i32; 2]) -> BoxSpan {
    BoxSpan {
        face: Face::PosZ,
        u,
        v,
        height,
    }
}

pub(super) fn islands() -> LandSource {
    // The opening is exactly three complete 32 m cells on both axes.
    let x = 25 * 32 - 5;
    build(
        1,
        HOME,
        LandDef {
            spans: vec![
                slab([-320, 320], [-320, 320], [250, 410]),
                slab([-320, 320], [-320, 320], [1240, 1400]),
                slab([x - 112, x - 48], [-32, 32], [0, 107]),
                slab([x + 48, x + 112], [-32, 32], [0, 107]),
                slab([x - 112, x + 112], [-32, 32], [107, 160]),
            ],
            ..LandDef::default()
        },
    )
}
pub(super) fn blades() -> LandSource {
    let mut spans = Vec::new();
    for x in [-180, -60, 60, 180] {
        for i in 0..3 {
            spans.push(slab(
                [x + i * 10, x + i * 10 + 14],
                [-20, 20],
                [30 * i, 30 * i + 30],
            ));
        }
    }
    build(
        42,
        HOME,
        LandDef {
            blades: Some(Blades {
                extent: 512.,
                pitch: 12,
                height: 25.,
            }),
            spans,
            ..LandDef::default()
        },
    )
}
pub(super) fn picture(land: char, variant: usize) -> LandSource {
    let src = match land {
        'a' => heimat(),
        'b' => kiesel(),
        'c' => cliff(),
        _ => unreachable!(),
    };
    let mut def = src.def.clone();
    if land == 'c' {
        def.macro_form.hills = 180.;
        def.macro_form.mountains = 110.;
    }
    def.steps = Some(profile(variant));
    def.noise.base_m = def.noise.base_m.max(2048);
    def.landforms = profiles(variant, false);
    build(src.seed, src.cube(), def)
}

#[test]
fn separate_cover_identity_and_root() {
    let source = heimat();
    let covered = source.render_cover();
    assert_ne!(source.identity(), covered.identity());
    assert!(covered.covers(9));
    assert!(!covered.covers(10));
    assert_eq!(covered.plane(8, -76), -76.0 * 256.0 - 1365.0 + 170.0);
    assert!(!kiesel().render_cover().covers(7));
}

#[test]
fn tread_and_riser_are_monotone_even_below_sea() {
    let step = Step {
        height: 64,
        riser: 0.08,
    };
    let mut previous = f64::NEG_INFINITY;
    for i in -3000..=3000 {
        let u = i as f64 / 16.0;
        let h = step.apply(u);
        assert!(h >= previous && h <= u + 1e-10);
        previous = h;
    }
}

#[test]
fn phase_and_weights_move_the_row() {
    let steps = [64, 16, 16].map(|height| Step {
        height,
        riser: 0.08,
    });
    let blend = |u: f64, phase: f64, a: f64, b: f64| {
        let [x, y, z] = steps.map(|s| s.apply(u + phase) - phase);
        field::mix(field::mix(x, y, a), z, b)
    };
    for (w, expected) in [(0.01, 1.2624), (0.5, 21.96)] {
        assert!((blend(51.0, 6.0, w, 0.0) - expected).abs() < 1e-8);
    }
}
