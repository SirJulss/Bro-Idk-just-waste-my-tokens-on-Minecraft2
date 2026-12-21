//! Device-free checks for LICHT §6.4. The aerial writer traces a full-resolution
//! pixel centre, which need not coincide with its reduced texel's centre.
use crate::shader::{ShaderLibrary, ShaderTarget};
use cp_core::det;

#[test]
fn live_thin_air_keeps_the_sky_and_has_one_ground_fog_column() {
    let shader = include_str!("../shader/wgsl/voxel/lighting.wgsl");
    let gate = shader
        .split_once("fn e5_hard_world()")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    // Fold the real branch for both live tags and fixed exposure. Any
    // optical-depth dependency would require another input here.
    let condition = gate
        .split_once("return ")
        .unwrap()
        .1
        .trim_end_matches([';', '\n', ' ', '\r']);
    for (tag, hard) in [(-1., false), (0., false), (1., true)] {
        let expr = condition.replace("frame.ground.w", &format!("({tag:?}f)"));
        let src = format!("const_assert (({expr}) == {hard});");
        wgpu::naga::front::wgsl::parse_str(&src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
    }
    let volume = include_str!("../shader/wgsl/atmosphere/froxel.wgsl");
    let surface = include_str!("../shader/wgsl/atmosphere/clouds.wgsl");
    assert!(volume.contains("let fog = e5_ground_fog_share()"));
    assert!(surface.contains("0.075 * e5_ground_fog_share()"));
    for tau in [0.03_f64, 0.14] {
        let share = 0.8 * tau;
        // Integrate the same exponential by metre up to five scale heights.
        let column: f64 = (0..1500)
            .map(|h| 2.5e-4 * share * det::exp(-(f64::from(h) + 0.5) / 300.))
            .sum();
        let analytic = 0.06 * tau * (1. - det::exp(-5_f64));
        assert!((analytic - column).abs() < 5e-9);
    }
}

#[test]
fn a_near_riser_rejects_a_bright_column_even_when_all_four_taps_miss() {
    let shader = include_str!("../shader/wgsl/voxel/lighting_e5.wgsl");
    let receiver = 0.003_f32;
    let reject = |km: f32| (km - receiver).abs() > det::max(0.001, 0.1 * receiver);
    let distant = [0.15, 0.2, 0.25, 0.4];
    let sum: f32 = distant
        .iter()
        .map(|&km| 0.25 / (1. + det::powi((km - receiver) / 0.001, 2)))
        .sum();
    assert!(sum > 1e-6); // previously normalised to full weight
    assert!(distant.into_iter().all(reject));
    assert!(!reject(0.00305));
    assert!(shader.contains("abs(item.a-distance_km) > max(0.001,0.1*distance_km)"));
}

#[test]
fn the_solar_disc_distinguishes_a_ridge_from_sky_and_near_foliage() {
    let shader = include_str!("../shader/wgsl/atmosphere/froxel.wgsl");
    assert!(shader.contains("cloud_visibility*ridge"));
    let coverage = |depths: [f32; 9]| {
        let near = 0.05;
        let clip_w = 0.91;
        let occulted = depths
            .into_iter()
            .filter(|z| {
                let d = near / (det::max(*z, 1e-12) * clip_w);
                (96.0..30720.).contains(&d)
            })
            .count();
        1. - occulted as f32 / 9.
    };
    let ridge = 0.05 / (323. * 0.91);
    assert_eq!(coverage([ridge; 9]), 0.);
    assert_eq!(coverage([0.; 9]), 1.);
    assert_eq!(coverage([0.05 / 3.; 9]), 1.);
    assert_eq!(coverage([1e-9; 9]), 1.);
    let mut partial = [ridge; 9];
    partial[..3].fill(0.);
    assert!((coverage(partial) - 1. / 3.).abs() < 1e-6);
}

#[test]
fn live_wall_probe_stays_on_one_floor_row_inside_a_one_metre_step() {
    // A front-facing riser 3.5 m from the eye. Each screen row hits the same wall,
    // so the projected foot must stay on a single row too. At the old target a
    // one-pixel error crosses the end of the tread (the next cell may be air).
    let shader = include_str!("../shader/wgsl/voxel/lighting_e5.wgsl");
    let focal = 900_f32;
    for datum in [20480., -20480.] {
        let eye = datum + 1.25_f32;
        let mut old = std::collections::BTreeSet::new();
        let mut stable = std::collections::BTreeSet::new();
        for row in 620..850 {
            let y = -(row as f32 + 0.5 - 540.) * 3.5 / focal;
            let project = |h: f32, step: f32| (540. - h * focal / (3.5 - step)).floor() as i32;
            let absolute = eye + y;
            let legacy = y - (absolute - absolute.floor());
            let local = eye - eye.floor();
            let foot = (local + y).floor() - local;
            old.insert(project(legacy, 1.));
            stable.insert(project(foot, 0.5));
            for jitter in [-0.5, 0., 0.5] {
                let hit = |target| 3.5 - 1.25 * focal / (target as f32 + 0.5 + jitter - 540.);
                assert!((0.49..0.51).contains(&hit(project(foot, 0.5))));
            }
        }
        assert_eq!(old.len(), 2);
        assert_eq!(stable.len(), 1);
    }
    assert!(shader.contains("floor(local_eye + y) - local_eye"));
    assert!(shader.contains("side * reach"));
}

#[test]
fn ground_return_targets_the_foot_of_each_one_metre_riser() {
    // Intersect the actual screen ray with the floor on all six faces.
    // The grid offset is integral, so a body-coordinate integer is an L0 plane.
    use cp_core::math::DVec3;
    for (axis, side) in [
        (DVec3::X, DVec3::Y),
        (DVec3::Y, DVec3::Z),
        (DVec3::Z, DVec3::X),
    ] {
        for up in [axis, -axis] {
            for h in [0.01, 0.1, 0.4, 0.8, 0.99] {
                let foot = up * 20482.;
                let wall = foot + up * h;
                let height = wall.dot(up).fract();
                let target = wall + side - up * height;
                for d in [3., 20., 25., 45.] {
                    let eye = foot + d * side + 1.7 * up;
                    let ray = target - eye;
                    let hit = eye + ray * ((foot - eye).dot(up) / ray.dot(up));
                    assert!((hit - foot - side).length() < 1e-8);
                    assert!(hit.distance_squared(wall) < 2.);
                    let old_ray = wall + side - 0.8 * up - eye;
                    let old_hit = eye + old_ray * ((foot - eye).dot(up) / old_ray.dot(up));
                    if d >= 20. && h <= 0.1 {
                        assert!(old_hit.distance_squared(wall) > 16.);
                    }
                }
            }
        }
    }
}

#[test]
fn exterior_column_retires_before_the_environment_changes() {
    let share = |x: f64| {
        let t = det::clamp((x - 20.) / 5., 0., 1.);
        1. - t * t * (3. - 2. * t)
    };
    assert_eq!(share(300_000. / 20_480.), 1.);
    assert_eq!(share(25.), 0.);
    assert_eq!(share(27.5), 0.);
    let mut previous = 1.;
    for i in 0..=500 {
        let source = share(20. + f64::from(i) * 0.01);
        assert!(source <= previous && previous - source <= 0.00301);
        let transmission = 1. - source * (1. - 0.45);
        assert!((transmission + 0.55 * source - 1.).abs() < 1e-12);
        previous = source;
    }
}

#[test]
fn e5_air_filter_is_shared_by_the_scene_inspector_and_far_terrain() {
    let shader = ShaderLibrary::builtin()
        .validate("universe/far_body.wgsl", &ShaderTarget::baseline())
        .unwrap_or_else(|e| panic!("{e}"));
    let module = &shader.module;
    for helper in ["e5_air_cell", "e5_air_nearby_sky", "sample_air"] {
        assert!(
            module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some(helper)),
            "{helper}"
        );
    }
    for pass in ["fs_e5", "fs_e5_eclipse", "fs_e5_inspect", "far_terrain_e5"] {
        let index = module
            .entry_points
            .iter()
            .position(|p| p.name == pass)
            .expect("receiver entry");
        let info = shader.info.get_entry_point(index);
        for binding in [2, 3, 4] {
            let (handle, _) = module
                .global_variables
                .iter()
                .find(|(_, v)| {
                    v.binding
                        .as_ref()
                        .is_some_and(|b| b.group == 3 && b.binding == binding)
                })
                .expect("sky view or aerial texture");
            assert!(!info[handle].is_empty(), "{pass} binding {binding}");
        }
    }
}

// Independently trace the writer's rays as exact rationals in a wider integer type. Two
// pixels per texel belong together, also if the last one has no partner.
fn traced(i: u32, full: u32, size: u32) -> u32 {
    if size == full.div_ceil(2) {
        return (2 * i + 1).min(full - 1);
    }
    let q = (2 * u64::from(i) + 1) * u64::from(full) / (2 * u64::from(size));
    q as u32
}

fn centre(i: u32, full: u32, size: u32) -> f32 {
    traced(i, full, size) as f32 + 0.5
}

// Scalar equivalent of e5_air_cell. A sample at the beginning or end of the
// row extends constantly to the image boundary.
fn cell(x: f32, full: u32, stride: u32) -> [(u32, f32); 2] {
    let size = full.div_ceil(stride);
    let x = det::clamp(x, 0.5, full as f32 - 0.5);
    let (lo, f) = if full == stride * size {
        let at = det::clamp(
            (x - (stride / 2) as f32 - 0.5) / stride as f32,
            0.,
            (size - 1) as f32,
        );
        (at as u32, at - (at as u32) as f32)
    } else if size == full.div_ceil(2) {
        let lo = det::clamp(0.5 * (x - 1.5), 0., (size - 1) as f32) as u32;
        let a = centre(lo, full, size);
        let b = centre((lo + 1).min(size - 1), full, size);
        (lo, det::clamp((x - a) / det::max(b - a, 1.), 0., 1.))
    } else {
        let p = (x - 0.5).ceil() as u32;
        let lo = (p * size).saturating_sub(full / 2 + 1) / full;
        let a = centre(lo, full, size);
        let b = centre((lo + 1).min(size - 1), full, size);
        (lo, det::clamp((x - a) / det::max(b - a, 1.), 0., 1.))
    };
    [(lo, 1. - f), ((lo + 1).min(size - 1), f)]
}

#[test]
fn e5_air_centres_reproduce_a_linear_field_without_a_half_pixel_shift() {
    for full in [1_u32, 2, 3, 5, 6, 9, 17, 1079, 1080, 1081, 1919, 1920, 1921] {
        for stride in [1, 2, 4] {
            let size = full.div_ceil(stride);
            let first = centre(0, full, size);
            let last = centre(size - 1, full, size);
            for i in -4..=4 * full as i32 + 4 {
                let x = i as f32 * 0.25;
                let taps = cell(x, full, stride);
                let mut y = 0.;
                for (tile, w) in taps {
                    assert!(tile < size && (0.0..=1.0).contains(&w));
                    y += w * centre(tile, full, size);
                }
                assert!(
                    (y - det::clamp(x, first, last)).abs() < 0.00025,
                    "{full}/{stride} at {x}"
                );
            }
        }
    }
    // At 2:1, the writer traces 1.5 and 3.5. Using ideal texel centres
    // instead would assign 25 % of the second sample to the first ray.
    assert_eq!(cell(1.5, 1920, 2), [(0, 1.), (1, 0.)]);
    assert_eq!(cell(2.5, 1920, 2), [(0, 0.5), (1, 0.5)]);
}

#[test]
fn the_two_rows_of_a_texel_belong_to_it_at_every_scale_and_window() {
    use crate::settings::{RenderSettings, Tier};
    // 133 % of 1080 lines is 1437, an odd height, as a window can have at any scale. The old
    // centre, rounded down, left its texel's pair from the middle of the image on.
    let old = |i: u32, full: u32| (2 * i + 1) * full / (2 * full.div_ceil(2));
    assert_ne!(old(700, 1437) / 2 * 2 + 1, old(700, 1437));
    for output in [(1920, 1080), (1919, 1079), (1367, 769)] {
        for scale in [0.7, 0.85, 1., 1.33] {
            let settings = RenderSettings {
                tier: Some(Tier::High),
                render_scale: scale,
                ..Default::default()
            };
            let render = settings.render_size(output).unwrap();
            for full in [render.0, render.1] {
                let size = full.div_ceil(2);
                for pixel in 0..full {
                    let q = traced(pixel / 2, full, size);
                    assert_eq!(q / 2, pixel / 2);
                    assert!(q % 2 == 1 || q == full - 1);
                    // A traced pixel reads its own ray and nothing else.
                    let taps = cell(q as f32 + 0.5, full, 2);
                    let own: f32 = taps
                        .iter()
                        .filter(|t| traced(t.0, full, size) == q)
                        .map(|t| t.1)
                        .sum();
                    assert_eq!(own, 1.);
                }
            }
        }
    }
    let shader = include_str!("../shader/wgsl/atmosphere/lookup.wgsl");
    assert!(shader.contains("size == (full + vec2u(1)) / 2u"));
}

#[test]
fn e5_air_diagonal_depth_step_does_not_mix_sky_and_surface() {
    for stride in [1, 2, 4] {
        for full in [16_u32, 17] {
            let size = full.div_ceil(stride);
            for p in 0..full {
                for q in 0..full {
                    let mut sum = 0.;
                    let mut st = [0.; 2];
                    let surface = p > q;
                    for (i, wx) in cell(p as f32 + 0.5, full, stride) {
                        for (j, wy) in cell(q as f32 + 0.5, full, stride) {
                            let solid = centre(i, full, size) > centre(j, full, size);
                            if solid != surface {
                                continue;
                            }
                            let pair = if solid { [0.2, 0.8] } else { [0.6, 0.4] };
                            let w = wx * wy;
                            sum += w;
                            st[0] += w * pair[0];
                            st[1] += w * pair[1];
                        }
                    }
                    if sum > 0. {
                        let expected = if surface { [0.2, 0.8] } else { [0.6, 0.4] };
                        assert!((st[0] / sum - expected[0]).abs() < 1e-6);
                        assert!((st[1] / sum - expected[1]).abs() < 1e-6);
                    } else {
                        assert_ne!(stride, 1);
                    }
                }
            }
        }
    }
}

#[test]
fn e5_air_sky_recovery_handles_one_pixel_edges_and_irregular_spacing() {
    let recover = |full: u32, at: i32, sky: &[i32]| {
        let size = full.div_ceil(4);
        let x = centre(at as u32, full, size);
        [at - 1, at + 1]
            .into_iter()
            .filter(|&i| (0..size as i32).contains(&i) && sky.contains(&i))
            .min_by(|&a, &b| {
                let d = |i| (centre(i as u32, full, size) - x).abs();
                d(a).total_cmp(&d(b))
            })
    };
    assert_eq!(recover(1, 0, &[-1, 1]), None);
    assert_eq!(recover(8, 0, &[-1, 1]), Some(1));
    assert_eq!(recover(8, 1, &[0, 2]), Some(0));
    assert_eq!(recover(8, 1, &[]), None);
    // At 10:3 the ray at 5.5 is closer to 8.5 than to 1.5.
    assert_eq!(recover(10, 1, &[0, 2]), Some(2));
}
