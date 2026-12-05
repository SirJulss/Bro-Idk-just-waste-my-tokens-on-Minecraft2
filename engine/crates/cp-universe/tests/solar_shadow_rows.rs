//! Exact f64 reference for the 30,000 geometric factors read back by U10.
#[path = "../../cp-render/tests/common/solar_rows.rs"]
mod solar_rows;
use cp_core::math::{DQuat, DVec3};
use cp_universe::{Obb, sun_silhouette_visibility};

#[test]
fn gpu_reference_matches_the_cpu() {
    let mut bytes = Vec::new();
    for row in 0..30 {
        let (rotation, boxes, count) = solar_rows::geometry(row);
        let star = Obb {
            centre: DVec3::Z * 1200.,
            rotation: DQuat::from_array(rotation.map(f64::from)),
            half_extent: DVec3::splat(9.),
        };
        let boxes = boxes.map(|(centre, rotation, half_extent)| Obb {
            centre,
            rotation,
            half_extent,
        });
        for pixel in 0..1000 {
            let x = (pixel as f32 + 0.5 - 500.) * 0.16;
            let eye = DVec3::new(f64::from(x), f64::from(x * 0.11), 0.);
            let v = sun_silhouette_visibility(eye, &star, &boxes[..count]);
            bytes.push(if v == 0. {
                0
            } else if v == 1. {
                255
            } else {
                (1. + (v * 253.).round()) as u8
            });
        }
    }
    assert_eq!(
        bytes.as_slice(),
        include_bytes!("../../cp-render/tests/common/solar_rows.bin")
    );
}
