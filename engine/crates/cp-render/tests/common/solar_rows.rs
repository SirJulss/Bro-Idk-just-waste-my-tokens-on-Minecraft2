//! Shared U6/U10 geometry, quantised to the exact GPU upload before evaluation.
use cp_core::math::{DQuat, DVec3};
fn eclipse_box(k: usize) -> (DVec3, DQuat, DVec3) {
    let n = k as f64;
    let centre = DVec3::new(n % 5.0 - 2.0, n % 7.0 - 3.0, 230.0 + 9.0 * n);
    let rotation = DQuat::from_rotation_x(0.13 * n)
        * DQuat::from_rotation_y(0.21 * n)
        * DQuat::from_rotation_z(0.09 * n);
    (
        centre,
        rotation,
        DVec3::new(4.0 + n % 5.0, 5.0 + 0.2 * n, 3.0 + n % 7.0),
    )
}

pub fn geometry(k: usize) -> ([f32; 4], [(DVec3, DQuat, DVec3); 2], usize) {
    let source = match k % 3 {
        0 => DQuat::IDENTITY,
        1 => DQuat::from_rotation_y(std::f64::consts::FRAC_PI_4),
        _ => {
            DQuat::from_rotation_x(cp_core::det::atan2(1.0, 2.0_f64.sqrt()))
                * DQuat::from_rotation_y(std::f64::consts::FRAC_PI_4)
        }
    };
    let first = eclipse_box(k);
    let mut second = eclipse_box((k + 4) % 30);
    second.0.x += 3.;
    let boxes = [first, second].map(|(c, q, h)| {
        (
            c.as_vec3().as_dvec3(),
            q.as_quat().as_dquat(),
            h.as_vec3().as_dvec3(),
        )
    });
    (source.as_quat().to_array(), boxes, 1 + k % 2)
}
