// Independent floating-point image oracle for the render-only camera.
#![allow(clippy::disallowed_methods)]
use super::*;
use cp_core::math::DVec2;
use cp_render::sky::CORONA_WIDTH;

fn project(t: &Target, c: &Camera, v: DVec3) -> DVec2 {
    let v = c.orientation.conjugate() * v;
    DVec2::new(f64::from(t.size.0), f64::from(t.size.1)) * 0.5
        + DVec2::new(v.x, -v.y) * (focal(t, c) / -v.z)
}

// Independent monotone hull of the eight camera-projected corners.
fn outline(t: &Target, c: &Camera, f: &SkyFrame) -> Vec<DVec2> {
    let rot = DQuat::from_array(f.sun_rotation.map(f64::from)).normalize();
    let centre = DVec3::from_array(f.sun_centre_m.map(f64::from));
    let mut pts: Vec<_> = (0..8)
        .map(|i| {
            let s = |mask| if i & mask == 0 { -1.0 } else { 1.0 };
            project(
                t,
                c,
                centre + rot * DVec3::new(s(1), s(2), s(4)) * f64::from(f.sun_half_edge_m),
            )
        })
        .collect();
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let mut hull = Vec::<DVec2>::new();
    for _ in 0..2 {
        let start = hull.len();
        for &p in &pts {
            while hull.len() >= start + 2 {
                let b = hull[hull.len() - 1];
                let a = hull[hull.len() - 2];
                if (b - a).perp_dot(p - b) > 0. {
                    break;
                }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
        pts.reverse();
    }
    hull
}

fn bilinear(im: &Image, p: DVec2) -> f64 {
    let p = p - DVec2::splat(0.5);
    let (x, y) = (p.x.floor() as usize, p.y.floor() as usize);
    let d = p - p.floor();
    let sample = |j| im.channel(x, j, 0) * (1. - d.x) + im.channel(x + 1, j, 0) * d.x;
    sample(y) * (1. - d.y) + sample(y + 1) * d.y
}

fn verify_edges(image: &Image, hull: &[DVec2], size: (u32, u32)) -> usize {
    let mut checked = 0;
    for (&a, &b) in hull.iter().zip(hull.iter().cycle().skip(1)) {
        let len = (b - a).length();
        let outward = -(b - a).normalize().perp();
        for i in 1..len.floor() as usize {
            let at = a.lerp(b, i as f64 / len);
            if at.x < 2.
                || at.y < 2.
                || at.x > f64::from(size.0) - 2.
                || at.y > f64::from(size.1) - 2.
            {
                continue;
            }
            // White sky behind a non-emitting star measures 1 - pixel coverage.
            assert!(
                bilinear(image, at - outward * 0.5) <= 0.5
                    && bilinear(image, at + outward * 0.5) >= 0.5,
                "50% contour beyond half a pixel at {at:?}"
            );
            checked += 1;
        }
    }
    checked
}

#[test]
fn u8_u12_subpixel_contour_and_depth_order() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 213, 181);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    sky.set_glow(&gpu, 1, &[[1.; 4]]).unwrap();
    for fov in [60., 2., 1.] {
        let mut c = camera(fov);
        let half = if fov == 1. { 110. } else { 28. };
        f.sun_half_edge_m = (1000. * half / (half + focal(&t, &c))) as f32;
        for q in [
            DQuat::IDENTITY,
            DQuat::from_rotation_y(0.74),
            DQuat::from_rotation_x(0.52) * DQuat::from_rotation_y(0.74),
        ] {
            f.sun_rotation = q.as_quat().to_array();
            for pan in if fov == 1. {
                &[-0.42, 0.42][..]
            } else {
                &[0.0]
            } {
                c.orientation = DQuat::from_rotation_y(pan * f64::from(fov).to_radians());
                sky.set_frame(&f);
                let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
                assert!(verify_edges(&im, &outline(&t, &c, &f), t.size) > 20);
            }
        }
    }
    let c = camera(2.);
    f.sun_rotation = [0., 0., 0., 1.];
    f.sun_half_edge_m = 5.;
    let mid = DVec2::new(106.5, 90.5);
    for (offset, depth, visible) in [(0., 1e-6, false), (0., 0.01, true), (45., 1e-6, true)] {
        let d = direction(&t, &c, mid.x + offset, mid.y);
        f.points = vec![SkyPoint {
            direction: d.as_vec3().to_array(),
            depth,
            flux_rgb: [(4. * pixel_sr(&t, &c, d)) as f32; 3],
            weight: 1.,
        }];
        sky.set_frame(&f);
        let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        let value = im.channel((mid.x + offset) as usize, mid.y as usize, 0);
        if visible {
            assert!(value > 1.0);
        } else {
            assert_eq!(value, 0.);
        }
    }
    // A centred splat bisected by the projected edge: all samples beyond
    // the AA band survive, every sample behind the face disappears.
    let edge = outline(&t, &c, &f).iter().map(|p| p.x).fold(0., f64::max);
    let d = direction(&t, &c, edge, mid.y);
    f.points[0] = SkyPoint {
        direction: d.as_vec3().to_array(),
        depth: 1e-6,
        flux_rgb: [(4. * pixel_sr(&t, &c, d)) as f32; 3],
        weight: 1.,
    };
    sky.set_frame(&f);
    let occ = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    f.sun_half_edge_m = 0.;
    sky.set_frame(&f);
    let clear = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    for x in edge as usize - 3..=edge as usize + 3 {
        if (x as f64) + 1. < edge {
            assert_eq!(occ.channel(x, 90, 0), 0.);
        }
        if (x as f64) > edge {
            assert_eq!(occ.channel(x, 90, 0), clear.channel(x, 90, 0));
        }
    }
}

#[test]
fn u12_projected_sun_from_heimat_and_kiesel() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 213, 181);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_glow(&gpu, 1, &[[1.; 4]]).unwrap();
    let poses: [([f32; 3], [f32; 4]); 8] = include!("home_views.in");
    for (centre, rotation) in poses {
        let mut f = frame();
        f.sun_centre_m = centre;
        f.sun_rotation = rotation;
        f.sun_half_edge_m = 70000.;
        sky.set_frame(&f);
        let mut c = camera(2.);
        let aim = DQuat::from_rotation_arc(
            DVec3::NEG_Z,
            DVec3::from_array(centre.map(f64::from)).normalize(),
        );
        c.orientation = aim;
        let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        let hull = outline(&t, &c, &f);
        let mut centroid = DVec2::ZERO;
        let mut twice_area = 0.;
        for (&a, &b) in hull.iter().zip(hull.iter().cycle().skip(1)) {
            let w = a.perp_dot(b);
            twice_area += w;
            centroid += (a + b) * w;
        }
        let mut area = 0.;
        let mut sum = DVec2::ZERO;
        for y in 0..t.size.1 as usize {
            for x in 0..t.size.0 as usize {
                let v = 1. - im.channel(x, y, 0);
                area += v;
                sum += DVec2::new(x as f64 + 0.5, y as f64 + 0.5) * v;
            }
        }
        assert!((sum / area - centroid / (3. * twice_area)).length() <= 1.);
        near(area, twice_area / 2., 0.1);
        c.fov_y = 1.0_f32.to_radians();
        // Centre each edge in the eyepiece, including edges cropped on-axis.
        for (&a, &b) in hull.iter().zip(hull.iter().cycle().skip(1)) {
            let mid = (a + b) * 0.5;
            let dir = direction(&t, &camera(2.), mid.x, mid.y);
            c.orientation = aim * DQuat::from_rotation_arc(DVec3::NEG_Z, dir);
            let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
            assert!(verify_edges(&im, &outline(&t, &c, &f), t.size) > 0);
        }
    }
}

#[test]
fn u8_spin_flux_spot_and_contour_corona() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 361, 361);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    // Four degrees on 361 pixels keep the sun at the scale of the 2° view on 181 pixels and
    // two of the corona's widths (CORONA_WIDTH) beside every edge in the frame.
    let c = camera(4.);
    f.sun_half_edge_m = 5.;
    f.sun_flux_rgb = [0.35; 3];
    let mut first = None;
    let sr: Vec<_> = (0..361 * 361)
        .map(|i| {
            pixel_sr(
                &t,
                &c,
                direction(&t, &c, (i % 361) as f64 + 0.5, (i / 361) as f64 + 0.5),
            )
        })
        .collect();
    for phase in 0..=64 {
        let q = DQuat::from_rotation_x(0.45)
            * DQuat::from_rotation_y(std::f64::consts::TAU * f64::from(phase) / 64.);
        f.sun_rotation = q.as_quat().to_array();
        sky.set_frame(&f);
        let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        let flux: f64 = sr
            .iter()
            .enumerate()
            .map(|(i, w)| w * im.channel(i % 361, i / 361, 0))
            .sum();
        near(flux, f64::from(f.sun_flux_rgb[0]), 0.01);
        if phase <= 8 {
            let spot = project(
                &t,
                &c,
                DVec3::new(0., 0., -1000.) + q * DVec3::new(0.27, -0.18, 1.) * 5.,
            );
            let mut weight = 0.;
            let mut pos = DVec2::ZERO;
            let peak = im.channel((spot.x + 4.) as usize, spot.y as usize, 0);
            for y in spot.y as usize - 3..=spot.y as usize + 3 {
                for x in spot.x as usize - 3..=spot.x as usize + 3 {
                    let w = (0.93 * peak - im.channel(x, y, 0)).max(0.);
                    weight += w;
                    pos += DVec2::new(x as f64 + 0.5, y as f64 + 0.5) * w;
                }
            }
            assert!(
                weight > 0. && (pos / weight - spot).length() <= 1.,
                "spot phase {phase}"
            );
        }
        if phase == 8 {
            let hull = outline(&t, &c, &f);
            assert_eq!(hull.len(), 6);
            let rays: Vec<_> = hull.iter().map(|p| direction(&t, &c, p.x, p.y)).collect();
            let origin = rays[0];
            let omega = rays[1..]
                .windows(2)
                .map(|w| {
                    2. * origin
                        .dot(w[0].cross(w[1]))
                        .abs()
                        .atan2(1. + origin.dot(w[0]) + w[0].dot(w[1]) + w[1].dot(origin))
                })
                .sum::<f64>();
            for (&a, &b) in rays.iter().zip(rays.iter().cycle().skip(1)) {
                let mid = (a + b).normalize();
                let mut n = a.cross(b).normalize();
                if n.dot(DVec3::NEG_Z) > 0. {
                    n = -n;
                }
                let at = |widths| {
                    let w: f64 = widths * CORONA_WIDTH * omega.sqrt();
                    bilinear(&im, project(&t, &c, mid * w.cos() + n * w.sin()))
                };
                near(at(1.) / at(2.), std::f64::consts::E, 0.05);
            }
        }
        if phase == 64 {
            let start: &Image = first.as_ref().unwrap();
            let peak = start.channel(180, 180, 0);
            assert!((0..sr.len()).all(|i| {
                (im.channel(i % 361, i / 361, 0) - start.channel(i % 361, i / 361, 0)).abs()
                    <= 0.01 * peak
            }));
        }
        if phase == 0 {
            first = Some(im);
        }
    }
}
