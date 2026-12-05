use super::*;
use core::f64::consts::PI;
use cp_core::hash::Rng;

#[test]
fn boxes_behind_in_front_and_around_the_eye() {
    let box_at = |z| Obb {
        centre: DVec3::Z * z,
        rotation: DQuat::IDENTITY,
        half_extent: DVec3::ONE,
    };
    let star = box_at(1000.);
    assert_eq!(star.projected_silhouette(DVec3::ZERO).len(), 4);
    assert_eq!(
        star.projected_silhouette(DVec3::new(700., 600., 0.)).len(),
        6
    );
    for z in [-2.0, 1002.0] {
        assert_eq!(
            sun_silhouette_visibility(DVec3::ZERO, &star, &[box_at(z)]),
            1.0
        )
    }
    for z in [0.0, 2.0, 500.0] {
        assert_eq!(
            sun_silhouette_visibility(DVec3::ZERO, &star, &[box_at(z)]),
            0.0
        )
    }
    let clip = Obb {
        centre: DVec3::X,
        ..box_at(0.0)
    };
    assert!((sun_silhouette_visibility(DVec3::ZERO, &star, &[clip; 3]) - 0.5).abs() < 1e-12);
    // The box ends behind the first stellar face, but ahead of its centre.
    let buried = Obb {
        centre: DVec3::Z * 999.5,
        half_extent: DVec3::splat(0.4),
        ..star
    };
    assert_eq!(
        sun_silhouette_visibility(DVec3::ZERO, &star, &[buried]),
        1.0
    );
    // The near source straddles the ordinary eye plane. Its front face is bisected.
    let near = Obb {
        centre: DVec3::new(0.95, 0., 1.01),
        ..star
    };
    let half = Obb {
        centre: DVec3::Y,
        ..clip
    };
    assert!((sun_silhouette_visibility(DVec3::ZERO, &near, &[half]) - 0.5).abs() < 1e-12);
}

// Intersect the actual twelve edges with the plane of one horizontal ray
// stratum. Convexity makes every sampled ray between the two extremes a hit.
fn interval(corners: &[DVec3; 8], y: f64) -> (f64, f64) {
    let heights = corners.map(|p| p.y - y * p.z);
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for (i, p) in corners.iter().enumerate() {
        for bit in [1, 2, 4] {
            let j = i | bit;
            if (heights[i] > 0.) == (heights[j] > 0.) {
                continue;
            }
            let t = heights[i] / (heights[i] - heights[j]);
            let v = p.lerp(corners[j], t);
            lo = det::min(lo, v.x / v.z);
            hi = det::max(hi, v.x / v.z);
        }
    }
    (lo, hi)
}

#[test]
fn u6_two_thousand_silhouettes_against_a_million_stratified_rays_each() {
    let mut rng = Rng::new(67, 0);
    for case in 0..2000 {
        let r = rng.range_f64(1.0, 48.0);
        let rotation = if case % 3 == 0 {
            DQuat::IDENTITY
        } else {
            det::dquat_from_axis_angle(
                DVec3::new(rng.f64(), rng.f64(), rng.f64()).normalize(),
                rng.f64() * 2.0 * PI,
            )
        };
        let star = Obb {
            centre: DVec3::Z * 1000.0,
            rotation,
            half_extent: DVec3::splat(r),
        };
        let d = rng.range_f64(100., 850.);
        let width = r * d / 1000.;
        let mut bodies = Vec::new();
        for j in 0..1 + case % 3 {
            bodies.push(Obb {
                centre: DVec3::new(
                    rng.range_f64(-1.8, 1.8) * width,
                    rng.range_f64(-1.8, 1.8) * width,
                    if case % 7 == 0 && j == 0 { 1500. } else { d },
                ),
                rotation: det::dquat_from_axis_angle(
                    DVec3::new(rng.f64(), rng.f64(), rng.f64()).normalize(),
                    rng.f64() * 2. * PI,
                ),
                half_extent: DVec3::new(
                    rng.range_f64(0.1, 1.5),
                    rng.range_f64(0.1, 1.5),
                    rng.range_f64(0.1, 1.5),
                ) * width,
            });
        }
        let source = star.corners(DVec3::ZERO);
        // Fixtures separate each box in depth from the star, so depth ordering
        // is constant even when the box silhouettes overlap one another.
        let boxes: Vec<_> = bodies
            .iter()
            .filter(|b| b.centre.z < 1000.)
            .map(|b| b.corners(DVec3::ZERO))
            .collect();
        let bottom = source
            .iter()
            .map(|p| p.y / p.z)
            .fold(f64::INFINITY, det::min);
        let top = source
            .iter()
            .map(|p| p.y / p.z)
            .fold(f64::NEG_INFINITY, det::max);
        let mut total = 0.;
        let mut covered = 0.;
        for row in 0..1024 {
            let y = bottom + (top - bottom) * (f64::from(row) + rng.f64()) / 1024.;
            let (left, right) = interval(&source, y);
            let width = right - left;
            let phase = rng.f64();
            let index =
                |x: f64| det::clamp(((x - left) / width * 1024. - phase).ceil(), 0., 1024.) as i32;
            let mut ranges: Vec<_> = boxes
                .iter()
                .map(|b| interval(b, y))
                .filter(|(l, r)| r > l)
                .map(|(l, r)| (index(l), index(r)))
                .collect();
            ranges.sort_unstable();
            let mut end = 0;
            for (lo, hi) in ranges {
                covered += width * f64::from((hi - lo.max(end)).max(0)) / 1024.;
                end = end.max(hi);
            }
            total += width;
        }
        let expected = 1. - covered / total;
        let actual = sun_silhouette_visibility(DVec3::ZERO, &star, &bodies);
        assert!(
            (expected - actual).abs() <= 1e-3,
            "pose {case}: {actual} vs {expected}"
        );
    }
}

#[test]
fn first_hit_on_straddling_boxes_and_a_near_source() {
    fn first_hit(eye: DVec3, dir: DVec3, b: &Obb) -> f64 {
        let local = b.rotation.conjugate() * (eye - b.centre);
        let ray = b.rotation.conjugate() * dir;
        let mut lo = 0.0;
        let mut hi = f64::INFINITY;
        for i in 0..3 {
            if ray[i] == 0. {
                if local[i].abs() >= b.half_extent[i] {
                    return f64::INFINITY;
                }
                continue;
            }
            let a = (-b.half_extent[i] - local[i]) / ray[i];
            let c = (b.half_extent[i] - local[i]) / ray[i];
            lo = det::max(lo, det::min(a, c));
            hi = det::min(hi, det::max(a, c));
        }
        if hi > lo { lo } else { f64::INFINITY }
    }
    let star = Obb {
        centre: DVec3::Z * 3.,
        rotation: det::dquat_from_axis_angle(DVec3::Y, 0.61),
        half_extent: DVec3::ONE,
    };
    let mixed = Obb {
        centre: DVec3::new(0.7, 0., 2.15),
        rotation: det::dquat_from_axis_angle(DVec3::X, 0.65),
        half_extent: DVec3::splat(0.7),
    };
    let near = Obb {
        centre: DVec3::new(0.95, 0., 1.01),
        rotation: DQuat::IDENTITY,
        ..star
    };
    for (source, boxes) in [
        (
            star,
            [
                mixed,
                Obb {
                    centre: DVec3::new(-0.3, 0.7, 2.1),
                    ..mixed
                },
            ],
        ),
        (
            near,
            [
                Obb {
                    centre: DVec3::new(0.2, 0.22, 0.),
                    half_extent: DVec3::new(0.15, 0.3, 0.008),
                    ..mixed
                },
                Obb {
                    centre: DVec3::new(0., 0.4, 0.008),
                    half_extent: DVec3::splat(0.1),
                    ..near
                },
            ],
        ),
    ] {
        let corners = source.corners(DVec3::ZERO);
        // Both cases have all corners at positive z. +Z is the centre axis
        // in the first case and the most separated slab normal in the second.
        let bounds = |i: usize| {
            corners
                .iter()
                .map(|p| p[i] / p.z)
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                    (det::min(a, v), det::max(b, v))
                })
        };
        let (x0, x1) = bounds(0);
        let (y0, y1) = bounds(1);
        let mut rng = Rng::new(67, 1);
        let (mut count, mut lit) = (0, 0);
        for y in 0..1024 {
            for x in 0..1024 {
                let ray = DVec3::new(
                    x0 + (f64::from(x) + rng.f64()) * (x1 - x0) / 1024.,
                    y0 + (f64::from(y) + rng.f64()) * (y1 - y0) / 1024.,
                    1.,
                );
                let hit = first_hit(DVec3::ZERO, ray, &source);
                if hit.is_finite() {
                    count += 1;
                    lit += i32::from(boxes.iter().all(|b| first_hit(DVec3::ZERO, ray, b) >= hit));
                }
            }
        }
        let expected = f64::from(lit) / f64::from(count);
        let actual = sun_silhouette_visibility(DVec3::ZERO, &source, &boxes);
        assert!(expected > 0. && expected < 1.);
        assert!((actual - expected).abs() < 0.001, "{actual} vs {expected}");
    }
}

#[test]
fn map_distance_retains_core_area_and_partial_visibility() {
    let dir = DVec3::ONE.normalize();
    let eye = dir * 2e21;
    let star = Obb {
        centre: DVec3::ZERO,
        rotation: DQuat::IDENTITY,
        half_extent: DVec3::splat(70000.),
    };
    let moon = Obb {
        centre: dir * 5e6,
        half_extent: star.half_extent * 0.5,
        ..star
    };
    assert_eq!(star.projected_silhouette(eye).len(), 6);
    assert!((sun_silhouette_visibility(eye, &star, &[moon]) - 0.75).abs() < 1e-11);
}
