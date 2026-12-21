//! The last mesh and the first coarse cap share the same face map.
use crate::{
    scene::cube::FACE_MAP_TEXEL_M,
    universe::{albedo::ground_tint, plants::grove::ramp},
};
use cp_core::{
    face::Face,
    math::{IVec3, Vec3, Vec4},
};
use cp_worldgen::land::LandSource;
use std::collections::BTreeMap;

/// Return an sRGB endpoint in 0..255 for each new root. Share the expensive
/// texel probes across new columns, then drop them with this worker request.
pub(super) fn targets(land: &LandSource) -> impl FnMut(Face, IVec3) -> Vec3 + '_ {
    let cube = land.cube();
    let edge = f64::from(cube.edge);
    let size = ((edge / FACE_MAP_TEXEL_M).round() as i32).max(1);
    let pitch = edge / f64::from(size);
    let centre = move |k: i32| (f64::from(k) + 0.5) * pitch - edge * 0.5;
    let mut texels = BTreeMap::new();
    move |face, root| {
        let uv = [face.u_axis(), face.v_axis()].map(|axis| {
            let body = f64::from(root[axis] - cube.grid_offset) + 0.5;
            (body + edge * 0.5) / pitch - 0.5
        });
        colour(filtered(size, uv, |x, y| {
            *texels.entry((face, x, y)).or_insert_with(|| {
                let texel = land.canopy_tint(face, centre(x), centre(y));
                Vec4::from_array(texel.map(f32::from))
            })
        }))
    }
}

fn filtered(size: i32, uv: [f64; 2], mut sample: impl FnMut(i32, i32) -> Vec4) -> Vec4 {
    let [[x, hi_x], [y, hi_y]] = uv.map(|p| {
        let k = p.floor() as i32;
        [k, k + 1].map(|i| i.clamp(0, size - 1))
    });
    let [u, v] = uv.map(|p| (p - p.floor()) as f32);
    let mut row = |j| sample(x, j).lerp(sample(hi_x, j), u);
    row(y).lerp(row(hi_y), v)
}

// Match forest_colour. In a clearing the canopy shares its footprint
// with grass. Do that blend in linear light before packing the instance.
fn colour(texel: Vec4) -> Vec3 {
    let [dry, wood, alpine, key] = texel.to_array();
    let blend = |a: f32, b: f32| ((key - a) / (b - a)).clamp(0., 1.);
    let rgb = Vec3::new(56., 103., 75.)
        .lerp(Vec3::new(88., 126., 69.), blend(238., 246.))
        .lerp(Vec3::new(136., 161., 79.), blend(246., 248.))
        .lerp(Vec3::new(191., 137., 48.), blend(248., 250.));
    let wood = wood / 255.;
    if wood >= 0.38 {
        return rgb;
    }
    let map = [dry.round() as u8, 0, alpine.round() as u8, 255];
    let turf = ground_tint(map, 1).as_vec3() * 0.5;
    let linear = (rgb / 255.).powf(2.2);
    let share = 0.78 * (1. - ramp(0.06, 0.38, wood));
    linear.lerp(turf, share).powf(1. / 2.2) * 255.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::universe::albedo::surface_colour;
    use cp_core::math::DVec3;

    #[test]
    fn closed_stands_match_the_four_orbit_colours() {
        for key in [238, 246, 248, 250] {
            let map = [128, 255, 0, key];
            let rgb = colour(Vec4::from_array(map.map(f32::from)));
            let linear = (rgb.as_dvec3() / 255.).powf(2.2);
            assert!(linear.distance(surface_colour(DVec3::ZERO, 0, true, map)) < 1e-6);
        }
    }

    #[test]
    fn filter_before_decoding_and_clamp_at_the_chart_edge() {
        // The middle of a spruce to birch transition has code 243.
        // Averaging decoded colours instead would leak yellow into pine.
        let sample = |x, y| Vec4::new(0., 255., 0., 238. + 8. * x as f32 + 2. * y as f32);
        let blend = filtered(2, [0.5, 0.5], sample);
        assert_eq!(blend.w, 243.);
        assert_eq!(colour(blend), Vec3::new(76., 117.375, 71.25));
        assert_eq!(filtered(2, [-0.5, 1.5], sample), sample(0, 1));
    }
}
