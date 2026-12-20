/// Edge-on angular size in pixels at the actual displayed focal length.
pub(super) fn pixels(edge: f64, d: f64, fov: f64, height: u32) -> f64 {
    edge / d.max(0.001) * (0.5 * f64::from(height) / (0.5 * fov).tan())
}
pub(super) fn fade(px: f64) -> u8 {
    ((px - 2.0) * 8.0).round().clamp(0.0, 16.0) as u8
}
/// L17: share of a far body's light that its analytic cube carries instead of the lit
/// terrain. One G-buffer sample per pixel through the TAA resolve neither keeps the
/// flux of a body a few pixels wide nor changes it steadily, so the cube takes over
/// completely at 10 px and the terrain alone shows from 20 px. Below 4 px the cube
/// hands over to the point with §5.3's weights.
pub(super) fn far_cube_share(px: f64) -> f64 {
    // Both terms are integrated over an area. Interpolate the footprint in
    // square pixels between the same two edge lengths.
    1.0 - super::smooth(10.0_f64.powi(2), 20.0_f64.powi(2), px.max(0.0).powi(2))
}
/// L17: weight of the footprint prefilter in the shading of a far body's terrain. The
/// self-shadow slab is soft over 0.00366·R (§6.2) and one pixel covers 2R/px: the
/// prefilter is complete where a pixel spans four such widths (137 px) and off where it
/// spans one (546 px), where the relief and its shadows are resolved.
pub(super) fn prefilter(px: f64) -> f64 {
    1.0 - super::smooth(2.0 / (4.0 * 0.00366), 2.0 / 0.00366, px)
}
/// The opaque emitter can hide a whole grid only when even the root hull is behind
/// it. At a limb the renderer resolves the individual star and voxel depths.
pub(super) fn behind_sun(
    sys: &cp_universe::SystemDef,
    frames: &[cp_core::frames::BodyFrame],
    eye: cp_core::math::DVec3,
    id: cp_core::ids::BodyId,
) -> bool {
    use cp_core::math::DVec3;
    use cp_universe::Obb;
    let Some(cube) = sys.body(id).cube() else {
        return false;
    };
    let sun = frames[sys.root().index()];
    let r = sys.body(sys.root()).reference_radius();
    let body = frames[id.index()];
    let extent = f64::from(32u32 << cube.root_level());
    let centre = body.point_to_parent(DVec3::splat(-f64::from(cube.grid_offset)));
    let ray = sun.position - eye;
    if (centre - sun.position).dot(ray) <= (r + extent) * 3f64.sqrt() * ray.length() {
        return false;
    }
    let shape = Obb {
        centre,
        rotation: body.orientation,
        half_extent: DVec3::splat(extent),
    };
    let emitter = Obb {
        centre: sun.position,
        rotation: sun.orientation,
        half_extent: DVec3::splat(r),
    };
    cp_universe::sun_silhouette_visibility(eye, &shape, &[emitter]) == 0.0
}
#[test]
fn complementary_levels() {
    for i in 0..=16 {
        assert_eq!(fade(2.0 + f64::from(i) / 8.0), i)
    }
    assert_eq!(fade(0.0), 0);
    assert_eq!(fade(40.0), 16)
}
#[test]
fn far_weights_are_monotonic_and_reach_both_ends() {
    assert_eq!(far_cube_share(8.0), 1.0);
    assert_eq!(far_cube_share(10.0), 1.0);
    assert_eq!(far_cube_share(20.0), 0.0);
    assert_eq!(prefilter(43.0), 1.0);
    assert_eq!(prefilter(600.0), 0.0);
    let mut last = (1.0, 1.0);
    for i in 0..=1200 {
        let next = (far_cube_share(f64::from(i)), prefilter(f64::from(i)));
        assert!(next.0 <= last.0 && next.1 <= last.1);
        last = next;
    }
}
