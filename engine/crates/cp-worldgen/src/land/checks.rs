//! Bounds, identity and column tests, including the original warped-noise cases.
use super::{forms::Footprint, trials::*, *};
use crate::{
    CubeShape, cube::noise3::BandLimitedNoise3, field::NoiseShape, palette::numbered_palette,
};
use cp_core::{
    block::BlockFlags,
    coords::LodKey,
    det::{clamp, max, min},
    face::Face,
    hash::{Rng, hash_combine},
    ids::BlockStateId,
    math::{DVec3, IAabb, IVec3},
    noise::Fbm,
};
use cp_voxel::{BaseSource, NodeClass, chunk_cells, region_volume};

#[test]
fn neighbouring_seeds_own_disjoint_octaves() {
    let a = heimat();
    let b = build(14158, HOME, a.def.clone());
    // Swapping the two seeds must not merely permute the same four knot sets.
    let mut equal = 0;
    for i in 0..1000 {
        let p = DVec3::new(f64::from(i * 7), f64::from(i - 100), 20480.);
        equal += usize::from(a.height(0, p).to_bits() == b.height(0, p).to_bits());
    }
    assert_eq!(equal, 0);
    for i in 0..4 {
        for j in 0..4 {
            assert_ne!(field::octave_seed(14158, i), field::octave_seed(14159, j));
        }
    }
}

#[test]
fn every_blade_has_a_bound() {
    let src = blades().render_cover();
    let p = DVec3::new(11.5, 0.5, 20480.);
    let h = src.height(0, p);
    assert!(h > 14.);
    assert!(src.interval(0, 0, Footprint::point(p)).1 >= h);
    for l in 4..=9 {
        let x = 1376 >> l;
        let y = 1365 >> l;
        let f = src.foot(l, Face::PosZ, x, y);
        assert!(src.altitude(l, Face::PosZ, src.covered_row(l, Face::PosZ, f, None)) >= h);
    }
}

#[test]
fn smooth_channels_are_bounded_between_knots() {
    let mut rng = Rng::new(1927, 33);
    for level in [0, 7, 8, 9] {
        for i in 0..96 {
            let lo = DVec3::from_array(std::array::from_fn(|_| rng.range_f64(-3100., 3100.)));
            let mut hi = lo + DVec3::splat(rng.range_f64(1., 604.));
            hi[i % 3] = lo[i % 3];
            let b = field::bounds(&NoiseDef::default(), 42, level, Footprint { lo, hi });
            for _ in 0..50 {
                let p = lo
                    + (hi - lo) * DVec3::from_array(std::array::from_fn(|_| rng.range_f64(0., 1.)));
                let c = field::Channels::at(&NoiseDef::default(), 42, level, p);
                for (v, interval) in [
                    (c.plain, b.plain),
                    (c.ridge, b.ridge),
                    (c.phase, b.phase),
                    (c.select, b.select),
                    (c.cliff, b.cliff),
                ] {
                    assert!(interval.0 - 1e-12 <= v && v <= interval.1 + 1e-12);
                }
            }
        }
    }
}

#[test]
fn cliff_erosion_only_removes_rock() {
    let s = heimat();
    let mut smooth = s.clone();
    smooth.def.steps = None;
    let mut idle = 0;
    let mut deep = 0;
    for i in 0..4096 {
        let p = DVec3::new(
            f64::from(i % 64 * 417 - 13000),
            f64::from(i / 64 * 417 - 13000),
            20480.,
        );
        let drop = smooth.height(0, p) - s.height(0, p);
        assert!((-1e-8..=64.000001).contains(&drop));
        idle += usize::from(drop < 1e-8);
        deep += usize::from(drop > 35.);
    }
    assert!(idle > 2048 && deep > 32, "{idle} {deep}");
}

#[test]
#[ignore = "release shape survey, one native rock block per 64 m square"]
#[allow(clippy::print_stdout)]
fn exposed_walls_are_local() {
    // Measure both axes on the dry surface so sea level cannot hide a
    // step. Use a jittered block in each stratum to avoid phase locking.
    for (name, src) in [("Heimat", heimat()), ("Cinder", cinder())] {
        let mut rng = Rng::new(src.seed, 228);
        let mut n = 0;
        let mut walls = 0;
        let mut level = 0;
        let r = src.frame.half_edge_i();
        let w = i64::from(src.def.grid.width);
        let o = src.frame.offset();
        let sample = |start: i64, rng: &mut Rng| {
            let a = start + i64::from(rng.range_u32(0, 64));
            ((a + o).div_euclid(w) * w + w / 2).min(o + r - w - 1)
        };
        for face in Face::ALL {
            for v in (-r..r).step_by(64) {
                for u in (-r..r).step_by(64) {
                    let x = sample(u, &mut rng);
                    let y = sample(v, &mut rng);
                    let at = |i, j| {
                        let (a, b) = src.frame.column_coords(0, i, j);
                        src.height(0, src.frame.column_point(face, a, b).0)
                    };
                    let h = at(x, y);
                    let jump = max((at(x + w, y) - h).abs(), (at(x, y + w) - h).abs());
                    n += 1;
                    walls += usize::from(jump >= 20.);
                    level += usize::from(jump <= 1.);
                }
            }
        }
        println!(
            "{name}: {n} blocks, {level} with both changes <= 1 m, {walls} with a >= 20 m wall"
        );
        assert!(walls > 0 && 2 * walls < n);
    }
}

#[test]
fn shared_corners_and_rock_blocks_are_crop_independent() {
    let src = heimat().render_cover();
    for l in [0, 1, 4, 8, 9] {
        let k = IVec3::new(1173, 2073, 21845) >> u32::from(l);
        let b = IAabb::from_min_size(k, IVec3::new(6, 5, 4));
        let mut cells = vec![BlockStateId::AIR; region_volume(b)];
        src.fill(l, b, &mut cells, &|| false).unwrap();
        for j in 0..5 {
            for i in 0..6 {
                let p = k + IVec3::new(i, j, 0);
                let mut line = [BlockStateId::AIR; 4];
                src.fill(
                    l,
                    IAabb::from_min_size(p, IVec3::new(1, 1, 4)),
                    &mut line,
                    &|| false,
                )
                .unwrap();
                for (n, s) in line.into_iter().enumerate() {
                    assert_eq!(s, cells[cp_voxel::region_index(b, p + IVec3::Z * n as i32)]);
                }
            }
        }
    }
}

#[test]
fn shallow_sea_retains_water_in_the_last_inner_row() {
    let src = build(
        12,
        HOME,
        LandDef {
            macro_form: MacroForm {
                datum: -1.,
                ..Default::default()
            },
            rim: Rim::Sea,
            ..Default::default()
        },
    )
    .render_cover();
    for l in 4..=9 {
        for face in Face::ALL {
            let k = src.row(l, face, 0., false);
            let mut cell = IVec3::ZERO;
            cell[face.axis()] = if face.is_negative() {
                -k as i32
            } else {
                k as i32 - 1
            };
            let mut state = [BlockStateId::AIR];
            src.fill(
                l,
                IAabb::from_min_size(cell, IVec3::ONE),
                &mut state,
                &|| false,
            )
            .unwrap();
            assert_eq!(state[0], BlockStateId(7));
            assert_ne!(src.classify(LodKey::new(l, cell >> 5)), NodeClass::Opaque);
        }
    }
}

#[test]
fn old_spread_regressions() {
    for (seed, face, l, x, y, old, expected) in [
        (14159, Face::PosZ, 5, -15477, -16149, 587., 638.470),
        (14159, Face::NegX, 6, -17877, -7765, 213., 254.561),
        (14160, Face::PosZ, 6, -1813, 6827, 683., 704.481),
    ] {
        let src = heimat().render_cover();
        let noise = |i, w, n, shape| BandLimitedNoise3::new(hash_combine(seed, i), w, n, shape);
        let plains = noise(1, 8192., 3, NoiseShape::Plain);
        let mountains = noise(2, 3072., 4, NoiseShape::Ridged);
        let select = noise(3, 9000., 2, NoiseShape::Plain);
        let hills = noise(4, 1024., 2, NoiseShape::Plain);
        let carve = noise(5, 128., 4, NoiseShape::Plain);
        let warp = Fbm::new(1, 2., 0.5);
        let step = Step {
            height: 64,
            riser: 0.08,
        };
        let pos = |a, b| {
            src.frame
                .column_point(face, f64::from(x) + a, f64::from(y) + b)
                .0
        };
        let height = |p| {
            let t = clamp((select.sample(0, p) - 0.1) / 0.35, 0., 1.);
            let mask = t * t * (3. - 2. * t);
            let q = warp.domain_warp3(seed, p, 1. / 1500., 260.);
            let r = 0.5 * (mountains.sample(0, q) + 1.);
            60. * plains.sample(0, p) + 20. + 40. * hills.sample(0, q) + 900. * mask * r * r
        };
        let row = |h| src.row(l, face, h, true);
        let s = 1 << l;
        let w = f64::from(s);
        let five = [(0., 0.), (0., w), (w, 0.), (w, w), (w * 0.5, w * 0.5)]
            .map(|(a, b)| height(pos(a, b)));
        let lo = five.into_iter().fold(f64::INFINITY, min);
        let hi = five.into_iter().fold(f64::NEG_INFINITY, max);
        let likely = row(step.apply(hi + 0.5 * (hi - lo)));
        assert_eq!(src.altitude(l, face, likely), old);
        if l == 6 {
            assert_eq!(row(step.apply(hi + hi - lo)), likely)
        }
        let mut peak = f64::NEG_INFINITY;

        // This frozen, warped field explains the review's misses. Exercise
        // the production guard separately in real_cover_catches_crests.
        for j in 0..s {
            for i in 0..s {
                let p = pos(f64::from(i) + 0.5, f64::from(j) + 0.5);
                let h = step.apply(height(p)) - 2. * (carve.sample(0, p) + 1.);
                peak = max(peak, h);
            }
        }
        assert!((peak - expected).abs() < 0.01, "{peak}");
        assert!(src.altitude(l, face, likely) < peak);
    }
}

#[test]
fn arch_has_three_free_cells_and_boxes_keep_their_gap() {
    let src = islands().render_cover();
    let read = |l, x: i32, y: i32, z: i32| {
        let p = IVec3::new(x, y, 20480 + z) + IVec3::splat(1365);
        let mut out = [BlockStateId::UNCHANGED];
        src.fill(
            l,
            IAabb::from_min_size(p >> l, IVec3::ONE),
            &mut out,
            &|| false,
        )
        .unwrap();
        out[0].is_air()
    };
    for l in 0..=5 {
        for y in [12, 44, 76] {
            for x in [748, 780, 812] {
                assert!(read(l, x, 0, y), "{x} {y} {l}")
            }
            for x in [730, 860] {
                assert!(!read(l, x, 0, y))
            }
        }
        assert!(!read(l, 795, 0, 120));
        for z in [300, 1300] {
            assert!(!read(l, 0, 0, z))
        }
        for z in [500, 700, 1100] {
            assert!(read(l, 0, 0, z))
        }
    }
}

#[test]
fn reject_too_many_spans_even_if_only_a_far_column_overflows() {
    for (count, spacing) in [(4, 0), (9, 2)] {
        let spans = (0..count)
            .map(|i| BoxSpan {
                face: Face::PosZ,
                u: [spacing * i, spacing * i + 1],
                v: [0, 1],
                height: [i * 1100, i * 1100 + 10],
            })
            .collect();
        assert!(
            LandSource::new(
                0,
                HOME,
                LandDef {
                    spans,
                    ..LandDef::default()
                },
                numbered_palette(),
                &[BlockFlags::OPAQUE; 4]
            )
            .is_err()
        );
    }
}

#[test]
fn plans_depend_on_data_and_allow_cancellation() {
    let src = heimat();
    for i in [0, 1, 2, 3, 5] {
        assert_ne!(src.identity(), stage(i).identity())
    }
    let mut out = [BlockStateId::AIR];
    assert!(
        src.fill(
            0,
            IAabb::from_min_size(IVec3::ZERO, IVec3::ONE),
            &mut out,
            &|| true
        )
        .is_err()
    );
    assert_eq!(
        src.render_cover().identity(),
        src.render_cover().render_cover().identity()
    );
}

#[test]
fn all_table_sizes_partition_the_column_and_affect_identity() {
    let home = heimat();
    let mut rng = Rng::new(391, 72);
    for seed in 0..16 {
        let src = random(seed, &mut rng);
        let n = src.def.landforms.len();
        assert_eq!(n, seed as usize + 1);
        for face in Face::ALL {
            for d in [0., 0.9, 1.] {
                let p = src
                    .frame
                    .column_point(face, d * src.frame.half_edge(), 374.)
                    .0;
                let w = src.weights(p);
                assert!(w.iter().all(|&x| x >= 0.));
                assert!((w[..n].iter().sum::<f64>() - 1.).abs() < 1e-12);
                assert!(w[n..].iter().all(|&x| x == 0.));
            }
        }
    }
    for i in 0..8 {
        let mut d = home.def.clone();
        match i {
            0 => d.noise.base_m += 1,
            1 => d.noise.octave.swap(2, 3),
            2 => d.noise.mask[1] += 0.1,
            3 => d.noise.ridge_width += 0.1,
            4 => d.noise.fracture_m[1] += 1.,
            5 => d.noise.fracture_mix.swap(1, 2),
            6 => d.climate[0].phase += 0.1,
            _ => {
                for f in &mut d.landforms {
                    f.weights.swap(0, 1);
                }
            }
        }
        assert_ne!(home.identity(), build(home.seed, HOME, d).identity());
    }
}

fn random(seed: u64, rng: &mut Rng) -> LandSource {
    let mut def = heimat().def;
    // Include larger cubes so full L10 chunks can actually be opaque.
    // On Heimat that level is the root and every octant protrudes.
    let r = if seed % 3 == 2 {
        rng.range_u32(42000, 48000)
    } else {
        rng.range_u32(19000, 24600)
    };
    let offset = rng.range_u32(0, 3200) as i32 - 1600;
    let cube = CubeShape {
        edge: 2 * r,
        grid_offset: offset,
        sea_level: 0.,
    };
    let unit = |rng: &mut Rng| rng.range_f64(0., 1.);
    let mut fractions = |n: usize| {
        let mut v = (0..n).map(|_| unit(rng)).collect::<Vec<_>>();
        let sum = v.iter().sum::<f64>();
        for w in &mut v {
            *w /= sum;
        }
        v
    };
    let n = 1 + (seed % 16) as usize;
    def.landforms.resize(n, Landform::default());
    for j in 0..9 {
        for (f, w) in def.landforms.iter_mut().zip(fractions(n)) {
            f.weights[j] = w;
        }
    }
    def.noise.octave = fractions(4).try_into().unwrap();
    def.noise.cliff_mix = fractions(4).try_into().unwrap();
    def.noise.fracture_mix = fractions(3).try_into().unwrap();
    def.noise.spurs = fractions(3).try_into().unwrap();
    if def.noise.spurs[0] < def.noise.spurs[1] {
        def.noise.spurs.swap(0, 1);
    }
    def.noise.base_m = rng.range_u32(2048, 8193);
    def.noise.fracture_m = [
        rng.range_f64(66., 200.),
        rng.range_f64(22., 64.),
        rng.range_f64(2., 21.),
    ];
    def.noise.ridge_width = rng.range_f64(0.5, 4.);
    def.noise.block_share = unit(rng);
    // Keep the original sequence of all other parameters and test boxes.
    let mut erosion = Rng::new(seed, 996);
    def.noise.edge_m = erosion.range_f64(100., 4096.);
    let fraction = unit(&mut erosion);
    def.noise.edge_share = [fraction, fraction * unit(&mut erosion)];
    def.noise.tread_m = 4. * unit(&mut erosion);
    def.noise.lip_m = 32. * unit(&mut erosion);
    def.noise.sea_depth_m = erosion.range_f64(0., 240.);
    def.noise.sea_width = std::array::from_fn(|_| erosion.range_f64(-0.5, 0.5));
    def.noise.crest_m = erosion.range_f64(0., 64.);
    for a in [
        &mut def.noise.mask,
        &mut def.noise.select,
        &mut def.noise.phase,
    ] {
        *a = [rng.range_f64(0., 4.), rng.range_f64(-1., 1.)];
    }
    for c in &mut def.climate {
        c.phase = rng.range_f64(-1., 1.);
        c.select = rng.range_f64(-1., 1.);
    }
    for (i, f) in def.landforms.iter_mut().enumerate() {
        f.key = format!("form_{i}");
        f.step = Step {
            height: rng.range_u32(0, 65) as u8,
            riser: rng.range_f64(0.01, 1.),
        };
        f.mountain_share = unit(rng);
        f.cliff_share = unit(rng);
        f.grid = ColumnGrid {
            width: 1 << rng.range_u32(0, 3),
            jitter_m: rng.range_f64(0., 4.),
        };
        f.carve_m = rng.range_f64(0., 80.);
        f.skin.tree_density = unit(rng);
        f.skin.soil_m = rng.range_u32(0, 17) as u8;
        f.skin.snow_m = rng.range_u32(10, 600) as i32;
        f.skin.top = [
            crate::PaletteRole::Grass,
            crate::PaletteRole::Gravel,
            crate::PaletteRole::Sand,
        ][rng.range_u32(0, 3) as usize];
        f.skin.rock = [
            crate::PaletteRole::Stone,
            crate::PaletteRole::Limestone,
            crate::PaletteRole::Slate,
        ][rng.range_u32(0, 3) as usize];
    }
    // Alternate the uniform grid and the per-landform grids. They
    // are mutually exclusive and take different interval paths.
    let mut detail = Rng::new(seed, 995);
    def.carve_m = detail.range_f64(0., 20.);
    def.grid.jitter_m = detail.range_f64(0., 4.);
    if seed.is_multiple_of(5) {
        def.grid.width = 1 << detail.range_u32(1, 3);
        for f in &mut def.landforms {
            f.grid.width = 1;
        }
    }
    def.rim = if seed.is_multiple_of(2) {
        Rim::Dry
    } else {
        Rim::Sea
    };
    def.macro_form = MacroForm {
        datum: rng.range_f64(-220., 300.),
        hills: rng.range_f64(10., 260.),
        mountains: rng.range_f64(0., 1200.),
        shelf: seed.is_multiple_of(3).then_some(Shelf {
            from: rng.range_f64(-2000., 0.),
            to: rng.range_f64(1., 2000.),
            rise: rng.range_f64(1., 500.),
        }),
    };
    def.steps = Some(Steps {
        phase_m: rng.range_f64(0., 80.),
        threshold: rng.range_f64(-1., 1.),
        retreat_m: rng.range_f64(0., 60.),
        taper: [rng.range_f64(0., 4.), rng.range_f64(-1., 1.)],
        width: rng.range_f64(0.001, 1.),
        apron: unit(rng),
    });
    def.valley = Some(Valley {
        offset: rng.range_f64(-500., 500.),
        slope: rng.range_f64(-2., 2.),
        half_width: rng.range_f64(10., 600.),
        depth: rng.range_f64(0., 400.),
        meander_m: rng.range_f64(0., 350.),
    });
    def.blades = Some(Blades {
        pitch: rng.range_u32(3, 60) as u8,
        height: rng.range_f64(10., 140.),
        extent: rng.range_f64(420., 1200.),
    });
    def.rounds = vec![RoundClass {
        sites: vec![Round {
            centre: DVec3::new(
                rng.range_f64(-80., 80.),
                rng.range_f64(-100., 100.),
                f64::from(r),
            ),
            radius: rng.range_f64(30., 400.),
            relief: rng.range_f64(0.05, 1.),
        }],
        metric: if seed % 3 == 1 {
            Metric::Square
        } else {
            Metric::Round
        },
        through: rng.range_u32(0, 10) as u8,
        roughness_m: rng.range_f64(0., 35.),
        knots: vec![
            (0., rng.range_f64(-200., 0.)),
            (rng.range_f64(0.4, 1.), rng.range_f64(1., 160.)),
            (1.3, 0.),
        ],
    }];
    let k = rng.range_u32(28, 220) as i32;
    let site_face = Face::ALL[seed as usize % 6];
    def.spans = vec![BoxSpan {
        face: site_face,
        u: [-k, k],
        v: [-2 * k, k],
        height: [k, k + detail.range_u32(1, 96) as i32],
    }];
    def.pools = vec![Pool {
        face: site_face,
        u: [-k, 2 * k],
        v: [-k, k],
        level_m: k + 100,
    }];
    // The oracle below treats water as transparent, including the
    // deepest cell at the joint. Pass that same contract to the source.
    let palette = numbered_palette();
    let mut flags = [BlockFlags::OPAQUE; 19];
    flags[palette.water.index()] = BlockFlags::FLUID;
    LandSource::new(seed, cube, def, palette, &flags).unwrap()
}

#[allow(clippy::print_stdout)]
fn bounds(start: u64, lands: u64, per: u32) {
    let mut rng = Rng::new(1927, start + 33);
    let mut counts = [[[0usize; 3]; 11]; 2];
    let mut classified = [[[0usize; 3]; 11]; 2];
    let mut out = vec![BlockStateId::AIR; 32768];
    for seed in start..start + lands {
        let plain = random(seed, &mut rng);
        let cover = plain.render_cover();
        // Check a separate deep-core crop on each source. Do not count
        // these probes towards the per-level whole-chunk minimum.
        for (i, src) in [&plain, &cover].into_iter().enumerate() {
            let b = IAabb::from_min_size(IVec3::splat(-2), IVec3::splat(4));
            let mut cells = [BlockStateId::AIR; 64];
            src.fill(10, b, &mut cells, &|| false).unwrap();
            assert!(cells.iter().all(|s| !s.is_air() && *s != BlockStateId(7)));
            assert_ne!(src.shape().unwrap().core, IAabb::EMPTY, "source {i}");
        }
        for i in 0..per {
            let l = rng.range_u32(0, 11) as u8;
            let r = plain.frame.half_edge();
            let face = match i % 8 {
                1 => Face::PosZ,
                5 => plain.def.spans[0].face,
                _ => Face::ALL[(i as usize + seed as usize) % 6],
            };
            let mut u = rng.range_f64(-r, r);
            let mut v = rng.range_f64(-r, r);
            if i % 4 == 0 {
                u = r * u.signum();
            }
            if i % 4 == 1 {
                u *= 0.01;
                v *= 0.01;
            }
            let n = f64::from(1u32 << l);
            let point = |u, v| plain.frame.column_point(face, u, v).0;
            let foot = Footprint {
                lo: point(u - n, v - n),
                hi: point(u + n, v + n),
            };
            let range = plain.interval(0, l, foot);
            for j in [0, l / 2, l] {
                for p in [foot.lo, point(u, v), foot.hi] {
                    let h = plain.height(j, p);
                    assert!(range.0 <= h && h <= range.1, "{seed} {l} {p} {range:?} {h}");
                }
            }
            let local = plain.height(l, point(u, v));
            let h = match i % 5 {
                1 | 2 => local,
                3 => local + n * 40. + 600.,
                4 => max(-r + 1., local - n * 40. - 600.),
                _ => local + rng.range_f64(-2., 2.) * n,
            };
            let k = LodKey::containing(
                l,
                (point(u, v)
                    + face.normal().as_dvec3() * h
                    + DVec3::splat(plain.frame.offset() as f64))
                .floor()
                .as_ivec3(),
            );
            for (source, src) in [&plain, &cover].into_iter().enumerate() {
                let b = chunk_cells(k);
                assert_eq!(out.len(), region_volume(b));
                src.fill(l, b, &mut out, &|| false).unwrap();
                let shape = src.shape().unwrap();
                let class = src.classify(k);
                classified[source][l as usize][match class {
                    NodeClass::Empty => 0,
                    NodeClass::Mixed => 1,
                    NodeClass::Opaque => 2,
                }] += 1;
                let empty = src.subtree_empty(k);
                let centre = |p: IVec3| p.as_dvec3() * n + DVec3::splat(n * 0.5);
                let mut all_air = true;
                let mut all_solid = true;
                for (idx, &s) in out.iter().enumerate() {
                    let i = idx as i32;
                    let p = centre(b.min + IVec3::new(i & 31, i >> 10, (i >> 5) & 31));
                    let core = shape.core.as_daabb();
                    let hull = shape.hull.as_daabb();
                    if p.cmpgt(core.min).all() && p.cmplt(core.max).all() {
                        assert!(
                            !s.is_air() && s != BlockStateId(7),
                            "{seed} {k:?} {p} {s:?}"
                        )
                    }
                    if p.cmplt(hull.min).any() || p.cmpgt(hull.max).any() {
                        assert!(s.is_air(), "{seed} {k:?} {p:?} hull {hull:?} state {s:?}")
                    }
                    all_air &= s.is_air();
                    all_solid &= !s.is_air() && s != BlockStateId(7);
                }
                counts[source][l as usize][if all_air {
                    0
                } else if all_solid {
                    2
                } else {
                    1
                }] += 1;
                assert!(class != NodeClass::Empty || all_air, "{seed} {k:?}");
                assert!(class != NodeClass::Opaque || all_solid, "{seed} {k:?}");
                if let Some(promised) = shape.class_of(k) {
                    assert!(
                        match promised {
                            NodeClass::Empty => all_air,
                            NodeClass::Opaque => all_solid,
                            NodeClass::Mixed => true,
                        },
                        "{seed} {k:?} {promised:?}"
                    );
                }
                if empty {
                    assert!(all_air);
                    if l > 0 {
                        let child = k.children()[i as usize % 8];
                        src.fill(l - 1, chunk_cells(child), &mut out, &|| false)
                            .unwrap();
                        assert!(out.iter().all(|s| s.is_air()));
                    }
                }
            }
        }
    }
    if lands >= 50 {
        for source in counts {
            println!("G1 empty/mixed/solid {source:?}");
            for (l, [e, m, o]) in source.into_iter().enumerate() {
                assert!(e >= 20 && m >= 20 && o >= 20, "L{l} {e}/{m}/{o}");
            }
        }
        for source in classified {
            println!("G1 classified empty/mixed/opaque {source:?}");
            for (l, [e, m, o]) in source.into_iter().enumerate() {
                assert!(e >= 20 && m >= 20 && o >= 20, "classes L{l} {e}/{m}/{o}");
            }
        }
    }
}

#[test]
fn short_bounds() {
    bounds(0, 4, 24)
}
macro_rules! batch {
    ($name:ident,$start:expr) => {
        #[test]
        #[ignore = "release G1, fifty random lands and 200 footprints each"]
        fn $name() {
            bounds($start, 50, 200)
        }
    };
}
batch!(fifty_random_lands, 0);
batch!(fifty_random_lands_050, 50);
batch!(fifty_random_lands_100, 100);
batch!(fifty_random_lands_150, 150);
batch!(fifty_random_lands_200, 200);
batch!(fifty_random_lands_250, 250);
