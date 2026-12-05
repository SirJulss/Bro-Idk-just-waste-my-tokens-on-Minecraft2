use super::*;
use cp_core::{hash::Rng, math::DVec2};
#[test]
fn u6_lambert_against_a_megapixel_orthographic_image_on_a_thousand_geometries() {
    let mut rng = Rng::new(61, 1);
    let extent = 3.0_f64.sqrt();
    let pixel = 2.0 * extent / 1000.0;
    for case in 0..1000 {
        let axis = DVec3::new(rng.f64(), rng.f64(), rng.f64()).normalize();
        let orientation = det::dquat_from_axis_angle(axis, rng.f64() * 2.0 * PI);
        let eye = DVec3::Z;
        let angle = rng.range_f64(-1.5, 1.5);
        let sun = DVec3::new(det::sin(angle), 0.0, det::cos(angle));
        let albedo = core::array::from_fn(|_| rng.range_f64(0.1, 1.0));
        let mut sum = 0.0;
        for (i, rho) in albedo.iter().enumerate() {
            let axis = i / 2;
            let mut centre = DVec3::ZERO;
            centre[axis] = if i % 2 == 0 { 1.0 } else { -1.0 };
            let normal = orientation * centre;
            if normal.z <= 0.0 || normal.dot(sun) <= 0.0 {
                continue;
            }
            // Rasterise the projected quadrilateral, accumulating one radiance per
            // covered pixel, in scanline runs. This reference never uses projected area.
            let vertices = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(u, v)| {
                let mut p = centre;
                p[(axis + 1) % 3] = u;
                p[(axis + 2) % 3] = v;
                let p = orientation * p;
                DVec2::new(p.x, p.y)
            });
            let mut count = 0;
            for row in 0..1000 {
                let y = (f64::from(row) + 0.5) * pixel - extent;
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                for (&a, &b) in vertices.iter().zip(vertices.iter().cycle().skip(1)) {
                    if (a.y > y) == (b.y > y) {
                        continue;
                    }
                    let x = a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y);
                    lo = det::min(lo, x);
                    hi = det::max(hi, x);
                }
                if lo < hi {
                    let col = |x: f64| ((x + extent) / pixel - 0.5).ceil() as i32;
                    count += col(hi) - col(lo);
                }
            }
            sum += f64::from(count) * pixel * pixel * rho * normal.dot(sun) / PI;
        }
        let flux = lambert_cube_flux(albedo, 1.0, orientation, sun, eye, 1.0, 1.0);
        assert!(
            (sum - flux).abs() <= 0.005 * flux,
            "case {case}: {sum} vs {flux}"
        );
    }
}
