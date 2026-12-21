//! Matched cameras and counterfactual cuts. The selection policy here is
//! a measurement parameter only. Nothing here enters a game build.
#![allow(clippy::print_stdout)]
use super::*;
use cp_core::block::BlockFlags;

fn views(src: &LandSource, ground: bool) -> [Camera; 5] {
    let o = src.frame.offset();
    let corner = |face: Face, body: [f64; 3], direction: [f64; 3]| {
        let mut eye = DVec3::from_array(body) + o as f64;
        let up = face.normal().as_dvec3();
        if ground {
            let h = src.drawn_top(
                0,
                face,
                eye[face.u_axis()].floor() as i64,
                eye[face.v_axis()].floor() as i64,
            );
            eye[face.axis()] = o as f64 + up[face.axis()] * (src.frame.half_edge() + h + 1.7);
        }
        Camera {
            eye,
            dir: DVec3::from_array(direction),
            up,
        }
    };
    let valley = |z: f64, p: f64| {
        let h = if ground {
            src.drawn_top(0, Face::PosZ, o - 894, o + 2616)
        } else {
            43.
        };
        let eye = DVec3::new(-893.5, 2616.5, src.frame.half_edge() + h + z) + o as f64;
        let dir = DVec3::new(-636.5, 2333.5, 0.).normalize() + DVec3::Z * det::tan(p.to_radians());
        Camera {
            eye,
            dir,
            up: DVec3::Z,
        }
    };
    [
        corner(Face::PosX, [21034.7, -20478.5, -20407.5], [-0.5, 1., 1.]),
        corner(Face::NegY, [20353.5, -21129.7, -20478.5], [-1., 0.5, 1.]),
        corner(Face::NegZ, [20353.5, -20478.5, -21127.7], [-1., 1., 0.5]),
        valley(1.7, 7.),
        valley(60., -4.),
    ]
}
fn show(i: usize, name: &str, r: Report) {
    println!(
        "cam{i} {name} {:?} outside={:?} walls={:?} air={:?} rock={:?} sides={:?} L={:?}",
        r.total, r.outside, r.walls, r.air, r.rock, r.sides, r.levels
    );
}
#[test]
#[ignore = "matched generator and LOD ablations, including voxel census"]
fn causes() {
    let src = trials::heimat().render_cover();
    let p = crate::palette::numbered_palette();
    let mut flags = [BlockFlags::SOLID | BlockFlags::OPAQUE; 19];
    flags[0] = BlockFlags::empty();
    flags[p.water.index()] = BlockFlags::FLUID;
    for id in [p.leaves, p.leaves_birch, p.leaves_cherry, p.leaves_spruce] {
        flags[id.index()] = BlockFlags::SOLID | BlockFlags::CUTOUT;
    }
    let old = crate::CubeHillsSource::new(
        src.seed,
        src.cube(),
        crate::CubeHillsConfig {
            landmarks: true,
            ..Default::default()
        },
        crate::CubePalettes::uniform(p),
        &flags,
    )
    .unwrap()
    .render_cover();
    let normal = Policy::normal(false);
    for (i, c) in views(&src, false).into_iter().enumerate() {
        let run = |name: &str, s: &dyn BaseSource, policy| {
            show(i, name, survey(s, src.cube(), c, policy))
        };
        println!(
            "cam{i} eye={} core={:?}",
            c.eye - src.frame.offset() as f64,
            src.shape().unwrap().core
        );
        run("hills", &old, normal);
        run("base", &src, normal);
        run("bias", &src, Policy::normal(true));
        if i == 1 || i == 2 {
            continue;
        }
        run("sigma1", &src, Policy { gain: 1., ..normal });
        run(
            "noCore",
            &src,
            Policy {
                core_offset: -25000.,
                ..normal
            },
        );
        // Optimistic upper bound on occlusion. Not a legal core.
        run(
            "seaCore",
            &src,
            Policy {
                core_offset: f64::from(src.shape().unwrap().core.min.x) - src.frame.offset() as f64
                    + src.frame.half_edge()
                    + 512.,
                ..normal
            },
        );
        let mut def = src.def.clone();
        let ablate = |name: &str, d: &super::super::LandDef| {
            run(
                name,
                &trials::build(src.seed, src.cube(), d.clone()).render_cover(),
                normal,
            )
        };
        for f in &mut def.landforms {
            f.skin.tree_density = 0.;
        }
        ablate("bare", &def);
        def.macro_form.mountains = 0.;
        ablate("noPeak", &def);
        def.steps = None;
        ablate("noWall", &def);
        def.macro_form.hills = 0.;
        def.valley = None;
        for f in &mut def.landforms {
            f.carve_m = 0.;
        }
        ablate("level", &def);
        def.macro_form.datum = 0.;
        ablate("flat", &def);
    }
    for i in [0, 3, 4] {
        show(
            i,
            "census",
            survey(
                &src,
                src.cube(),
                views(&src, false)[i],
                Policy {
                    census: true,
                    ..normal
                },
            ),
        );
    }
}

#[test]
#[ignore = "isolate each terrain change at exactly the old eye position"]
fn stages() {
    let old = trials::previous_relief();
    let new = trials::heimat();
    let mut def = old.def.clone();
    def.noise.edge_m = new.def.noise.edge_m;
    def.noise.edge_share = new.def.noise.edge_share;
    let roll = trials::build(old.seed, old.cube(), def.clone());
    def.noise.ridge_width = new.def.noise.ridge_width;
    let wide = trials::build(old.seed, old.cube(), def);
    for (name, src) in [
        ("core", old.render_cover()),
        ("roll", roll.render_cover()),
        ("wide", wide.render_cover()),
        ("live", new.render_cover()),
        ("L3", new.cover_from_three()),
    ] {
        println!("{name} core {:?}", src.shape().unwrap().core);
        for (i, c) in views(&old, false).into_iter().enumerate() {
            let run = |p| survey(&src, src.cube(), c, Policy::normal(p)).total;
            println!("{name} cam{i} {:?} {:?}", run(false), run(true));
        }
    }
}

#[test]
#[ignore = "selection proposals on fixed and regrounded cameras"]
fn comparison() {
    let src = trials::heimat().render_cover();
    for ground in [false, true] {
        for (i, c) in views(&src, ground).into_iter().enumerate() {
            print!("cam{i} {ground} {} ", c.eye - src.frame.offset() as f64);
            for (gain, bias, near_only) in [
                (1.5, 1., false),
                (1.5, 1.5, false),
                (1.0, 1., false),
                (1.0, 1.5, false),
                (1.0, 1.5, true),
                (1.25, 1.5, true),
                (1.0, 1.25, true),
            ] {
                let r = survey(
                    &src,
                    src.cube(),
                    c,
                    Policy {
                        gain,
                        bias,
                        near_only,
                        ..Policy::normal(false)
                    },
                );
                print!("{:?} ", r.total);
            }
            println!();
        }
    }
}
