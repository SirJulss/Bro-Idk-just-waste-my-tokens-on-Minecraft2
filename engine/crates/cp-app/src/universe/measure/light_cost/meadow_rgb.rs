//! Display RGB on two open grass patches. Keep the same pixels under both suns.
//! Choosing by colour here would discard the very highlights under investigation.
use super::{DVec3, RouteSample, SIZE, Session};
use cp_core::{det, face::Face};
use std::fmt::Write as _;

fn mean(pixels: &[u8], stride: usize, x: usize, y: usize, w: usize, h: usize) -> [f64; 3] {
    let mut sum = [0_u64; 3];
    for row in y..y + h {
        let start = 4 * (row * stride + x);
        for rgba in pixels[start..start + 4 * w].as_chunks::<4>().0 {
            for (s, byte) in sum.iter_mut().zip(rgba) {
                *s += u64::from(*byte);
            }
        }
    }
    sum.map(|v| v as f64 / (w * h) as f64)
}

pub(super) fn record(
    table: &mut String,
    session: &Session,
    sample: &RouteSample,
    view: &str,
    feature: &str,
    pixels: &[u8],
) {
    if table.is_empty() {
        table.push_str("view,without,patch,range_m,left,top,width,height,mean_srgb_r,mean_srgb_g,mean_srgb_b\n");
    }
    let worlds = &session.scene.world;
    let home = worlds.world(worlds.home).expect("home terrain");
    let camera = &sample.camera;
    let (width, height) = (SIZE.0 as usize, SIZE.1 as usize);
    let focal = 0.5 * height as f64 / det::tan(camera.fov_y * 0.5);
    let face = Face::PosZ;
    for (name, along, radius) in [("near", 110., 8.), ("far", 560., 32.)] {
        let eye = camera.position;
        let centre = home.surface(face, eye[face.u_axis()] + along, eye[face.v_axis()], 0.);
        let d = centre - eye;
        let DVec3 { x, y, z } = camera.orientation.conjugate() * d;
        assert!(z < 0.);
        let scale = focal / -z;
        let u = (0.5 * width as f64 + x * scale).round() as usize;
        let v = (0.5 * height as f64 - y * scale).round() as usize;
        let half_w = (radius * scale).floor() as usize;
        let half_h = (radius * scale * d.z.abs() / d.length()).floor() as usize;
        assert!(half_w > 0 && half_h > 0 && u >= half_w && v >= half_h);
        assert!(u + half_w <= width && v + half_h <= height);
        let (left, top, w, h) = (u - half_w, v - half_h, 2 * half_w, 2 * half_h);
        let [r, g, b] = mean(pixels, width, left, top, w, h);
        writeln!(
            table,
            "{view},{feature},{name},{:.2},{left},{top},{w},{h},{r:.2},{g:.2},{b:.2}",
            d.length()
        )
        .unwrap();
    }
}

#[test]
fn display_mean_keeps_dark_and_clipped_pixels_and_excludes_alpha() {
    let mut pixels = [0; 24];
    pixels[4..8].copy_from_slice(&[255, 255, 255, 0]);
    pixels[16..20].copy_from_slice(&[0, 5, 65, 255]);
    assert_eq!(mean(&pixels, 3, 1, 0, 1, 2), [127.5, 130., 160.]);
}
