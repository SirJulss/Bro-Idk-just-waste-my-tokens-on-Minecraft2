/// Edge-on angular size in pixels at the actual displayed focal length.
pub(super) fn pixels(edge: f64, d: f64, fov: f64, height: u32) -> f64 {
    edge / d.max(0.001) * (0.5 * f64::from(height) / (0.5 * fov).tan())
}
pub(super) fn fade(px: f64) -> u8 {
    ((px - 2.0) * 8.0).round().clamp(0.0, 16.0) as u8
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
