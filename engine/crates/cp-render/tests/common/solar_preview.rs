// Tone mapping the diagnostic plate is render-only.
#![allow(clippy::disallowed_methods)]
use super::*;
#[path = "png.rs"]
mod png;

// Supply the depth-resolved sky transmission of a synthetic reference surface.
fn transmission(t: &Target, gpu: &GpuContext, clear: impl Fn(u32, u32) -> bool) {
    let (w, h) = t.size;
    let texels: Vec<_> = (0..w * h)
        .map(|i| [0u16, 0, 0, if clear(i % w, i / w) { 0x3c00 } else { 0 }])
        .collect();
    gpu.queue.write_texture(
        t.resolved.as_image_copy(),
        bytemuck::cast_slice(&texels),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 8),
            rows_per_image: None,
        },
        t.resolved.size(),
    );
}

#[test]
fn u14_eclipsed_ground_sky() {
    let Some(gpu) = gpu() else { return };
    let poses: [[[f32; 4]; 4]; 2] = include!("home_eclipses.in");
    let [star, sq, occ, oq] = poses[0];
    let xyz = |v: [f32; 4]| DVec3::new(v[0].into(), v[1].into(), v[2].into());
    let ray = xyz(occ) - xyz(star);
    let eye = xyz(occ) + ray * ((20480. - f64::from(occ[2])) / ray.z);
    let mut c = camera(8.);
    c.orientation = DQuat::from_rotation_arc(DVec3::NEG_Z, (xyz(star) - eye).normalize());
    let t = Target::new(&gpu, 201, 181);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let mut f = frame();
    f.sun_centre_m = (xyz(star) - eye).as_vec3().to_array();
    f.sun_rotation = sq;
    f.sun_half_edge_m = star[3];
    f.sun_flux_rgb = [4.; 3];
    sky.set_frame(&f);
    let lit = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    assert!(lit.channel(100, 90, 0) > 1.);
    let inv = DQuat::from_array(oq.map(f64::from)).normalize().conjugate();
    let origin = inv * (eye - xyz(occ));
    transmission(&t, &gpu, |x, y| {
        let v = inv * (c.orientation * direction(&t, &c, f64::from(x) + 0.5, f64::from(y) + 0.5));
        let a = (-DVec3::splat(2750.) - origin) / v;
        let b = (DVec3::splat(2750.) - origin) / v;
        a.max(b).min_element() <= a.min(b).max_element().max(0.)
    });
    let dark = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
    for y in 0..181 {
        for x in 0..201 {
            if lit.channel(x, y, 0) > 1. {
                assert!(dark.channel(x, y, 0) <= 1. / 255.);
            }
        }
    }
    // U14 reads the isolated sky in 128 pixels of a 30° view around the covered sun, ±1.78°:
    // the corona (CORONA_WIDTH, CORONA_SHARE) shows beyond Kiesel's outline and stays below 1/255
    // there too, without extinction (beauty round 1, action 8).
    let half = (1.78 / (8. / 181.)) as usize;
    let corona = (90 - half..=90 + half)
        .flat_map(|y| (100 - half..=100 + half).map(move |x| (x, y)))
        .map(|(x, y)| dark.channel(x, y, 0))
        .fold(0., f64::max);
    assert!(corona > 0. && corona <= 1. / 255., "{corona}");
}

#[test]
fn sunrise_and_closeup() {
    let Some(gpu) = gpu() else { return };
    let t = Target::new(&gpu, 640, 360);
    let read = Readback::new(&gpu, &t);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    let (centre, rotation): ([f32; 3], [f32; 4]) = include!("sunrise.in");
    let dir = std::env::var_os("CP_U7_PREVIEW").map(std::path::PathBuf::from);
    for sunrise in [true, false] {
        let mut f = frame();
        let c = camera(if sunrise { 4.5 } else { 2.1 });
        f.sun_half_edge_m = 70000.;
        f.sun_centre_m = if sunrise { centre } else { [0., 0., -8192000.] };
        // The second camera looks down on the rotation plane from space.
        f.sun_rotation = if sunrise {
            rotation
        } else {
            (DQuat::from_rotation_x(-0.49) * DQuat::from_rotation_y(0.64))
                .as_quat()
                .to_array()
        };
        f.sun_flux_rgb = [4., 3.84, 3.55];
        f.exposure = if sunrise { 0.005 } else { 0.00012 };
        if sunrise {
            f.air = CameraAir {
                up_column: [0., 1., 0., 1.],
                extinction_day: [0.075, 0.14, 0.30, 1.],
            };
        }
        transmission(&t, &gpu, |_, y| !sunrise || y < 180);
        sky.set_frame(&f);
        let im = read.draw(&t.ctx(&gpu, &c, 0), &t, &mut sky);
        if sunrise {
            assert_eq!(im.channel(320, 180, 0), 0.);
            assert!(im.channel(320, 179, 0) > 0.1);
        } else {
            assert!(im.channel(320, 180, 0) > 0.1);
        }
        if let Some(dir) = &dir {
            // Display composite for the owner: a level matte horizon underneath
            // the measured solar layer on the sunrise plate; vacuum in the close-up.
            let mut pixels = Vec::with_capacity(640 * 360 * 4);
            for y in 0..360 {
                for x in 0..640 {
                    let h = (180. - y as f64) / 180.;
                    let glow = (-3.5 * h.max(0.) - 2. * ((x as f64 - 320.) / 320.).powi(2)).exp();
                    for ch in 0..3 {
                        let background = if !sunrise {
                            0.
                        } else if h <= 0. {
                            [0.014, 0.012, 0.017][ch]
                        } else {
                            [0.075, 0.090, 0.145][ch] + [0.75, 0.185, 0.023][ch] * glow
                        };
                        let linear = im.channel(x, y, ch) + background;
                        let mapped = linear / (1. + linear);
                        pixels.push(
                            ((1.055 * mapped.powf(1. / 2.4) - 0.055).max(0.) * 255.).round() as u8,
                        );
                    }
                    pixels.push(255);
                }
            }
            std::fs::create_dir_all(dir).unwrap();
            let name = if sunrise {
                "sonnenaufgang.png"
            } else {
                "nahaufnahme.png"
            };
            std::fs::write(dir.join(name), png::encode_rgba(640, 360, &pixels, true)).unwrap();
        }
    }
}
