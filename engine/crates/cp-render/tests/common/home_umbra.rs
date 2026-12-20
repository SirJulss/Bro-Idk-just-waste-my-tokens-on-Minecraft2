// Independent f64 ray/slab reference for the GPU readback.
#![allow(clippy::disallowed_methods)]
use super::*;
const POSES: [[[f32; 4]; 4]; 2] = include!("home_eclipses.in");
fn xyz(v: [f32; 4]) -> DVec3 {
    DVec3::new(v[0].into(), v[1].into(), v[2].into())
}

fn configure(kind: usize, eye: DVec3) -> UniverseData {
    let [star, rotation, box_centre, box_rotation] = POSES[kind];
    let mut u = table();
    let centre = xyz(star) - eye;
    u.star = centre.as_vec3().extend(star[3]).to_array();
    u.star_rotation = rotation;
    u.header[2] = 1;
    u.occluders[0] = OccluderRecord {
        centre: (xyz(box_centre) - eye).as_vec3().extend(0.).to_array(),
        rotation: box_rotation,
        half_extents: [box_centre[3], box_centre[3], box_centre[3], 0.],
        glow: [0.; 4],
    };
    let slot = kind;
    u.lights[slot].centre_radius = (-eye).as_vec3().extend([20480., 2750.][kind]).to_array();
    u.lights[slot].occluders = [1, 0, 0, 0];
    u.lights[slot].sun_angle = xyz(star).normalize().as_vec3().extend(0.015).to_array();
    u
}

#[test]
fn u14_first_home_eclipses() {
    first_home_eclipses(1);
}

#[test]
fn high_home_eclipses_under_the_gpu_lock() {
    first_home_eclipses(8);
}

fn first_home_eclipses(far_op: u8) {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 100);
    let [star, sq, occ, oq] = POSES[0];
    let ray = xyz(occ) - xyz(star);
    let centre = xyz(occ) + ray * ((20480. - f64::from(occ[2])) / ray.z);
    let eye = centre + 60000. * DVec3::Z;
    let u = configure(0, eye);
    let local = DQuat::from_array(oq.map(f64::from)).normalize().conjugate();
    let rotation = DQuat::from_array(sq.map(f64::from)).normalize();
    let corners: [DVec3; 8] = std::array::from_fn(|i| {
        let s = |bit| if i & bit == 0usize { -1.0 } else { 1.0 };
        xyz(star) + rotation * DVec3::new(s(1), s(2), s(4)) * f64::from(star[3])
    });
    let mut expected = Vec::new();
    let mut points = Vec::new();
    for y in 0..100 {
        for x in 0..100 {
            // Nadir view from 60 km. Pixels project to 100 m on the flat +Z face.
            let p = centre + DVec3::new(f64::from(x) - 49.5, f64::from(y) - 49.5, 0.) * 100.;
            let origin = local * (p - xyz(occ));
            let hit = corners.iter().all(|corner| {
                let v = local * (*corner - p);
                let a = (-DVec3::splat(2750.) - origin) / v;
                let b = (DVec3::splat(2750.) - origin) / v;
                a.min(b).max_element().max(0.) < a.max(b).min_element().min(1.)
            });
            expected.push(hit);
            points.push(sample(p - eye, DVec3::Z, 5));
        }
    }
    let pixels = pass.run(&gpu, &u, &points);
    let geometry = |mask: &[bool]| {
        let mut sum = DVec3::ZERO;
        for (i, &hit) in mask.iter().enumerate() {
            if hit {
                sum += DVec3::new((i % 100) as f64, (i / 100) as f64, 1.);
            }
        }
        assert!(sum.z > 0.);
        (sum.truncate() / sum.z, sum.z)
    };
    let (pos, area) = geometry(&expected);
    let (gpu_pos, gpu_area) = geometry(&pixels.iter().map(|p| p[0] == 0.).collect::<Vec<_>>());
    assert!((gpu_pos - pos).length() <= 0.03 * area.sqrt());
    assert!((gpu_area / area - 1.).abs() <= 0.15);
    let direct = sample(centre - eye, DVec3::Z, 0);
    let dark = pass.run(&gpu, &u, &[direct])[0][0];
    let mut clear = u;
    clear.lights[0].occluders[0] = 0;
    let lit = pass.run(&gpu, &clear, &[direct])[0][0];
    assert!(lit > 0. && dark <= 0.05 * lit);

    // Airless Kiesel seen from Heimat: irradiance and shading on its near face.
    let eye = xyz(POSES[1][2]);
    let u = configure(1, eye);
    let points: Vec<_> = (0..10000)
        .map(|i| {
            let p = DVec3::new(
                -2750.,
                ((i % 100) as f64 - 49.5) * 55.,
                ((i / 100) as f64 - 49.5) * 55.,
            );
            sample(p - eye, DVec3::NEG_X, far_op)
        })
        .collect();
    let mean = |data: &UniverseData| {
        pass.run(&gpu, data, &points)
            .iter()
            .map(|px| {
                f64::from(px[0]) * 0.2126 + f64::from(px[1]) * 0.7152 + f64::from(px[2]) * 0.0722
            })
            .sum::<f64>()
            / 10000.
    };
    let shadow = mean(&u);
    let mut clear = u;
    clear.lights[1].occluders[0] = 0;
    let lit = mean(&clear);
    assert!(lit > 0. && shadow <= lit * 0.1);
}
