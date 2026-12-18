//! Camera-relative, world-anchored cascade fitting (LICHT §4.1).

use crate::settings::{Penumbra, RenderSettings};
use crate::voxel::{Camera, Lighting};
use bytemuck::{Pod, Zeroable};
use cp_core::math::{DMat4, DVec3, DVec4, Mat4, Vec3, Z_NEAR};

/// Scene inputs for all cascades of one universe frame.
#[derive(Clone, Copy, Debug)]
pub struct ShadowView<'a> {
    /// Camera in its current reference frame, in metres.
    pub camera: &'a Camera,
    /// The sun direction, angular radius and local up in render space.
    pub lighting: &'a Lighting,
    /// Planetshine direction xyz and angular radius in radians, if present.
    pub moon: Option<[f32; 4]>,
    /// Number of resident draw items, including offscreen casters.
    pub item_count: u32,
    /// Invalidate cached far cascades after a cut or a reference-frame change.
    pub reset: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub(super) struct Cascade {
    pub(super) matrix: [[f32; 4]; 4],
    pub(super) metrics: [f32; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub(super) struct ShadowFrame {
    pub(super) layers: [Cascade; 5],
    pub(super) source: [f32; 4],
    pub(super) control: [u32; 4],
}

#[derive(Clone, Copy, Debug)]
struct FarLayer {
    layer: Cascade,
    camera: DVec3,
    direction: Vec3,
    orientation: cp_core::math::DQuat,
    aspect: f32,
    fov_y: f32,
}

#[derive(Debug, Default)]
pub(super) struct CascadeCache {
    far: Option<FarLayer>,
}

impl CascadeCache {
    pub(super) fn prepare(
        &mut self,
        settings: RenderSettings,
        view: ShadowView<'_>,
        aspect: f32,
        index: u64,
        capacity: u32,
    ) -> Result<ShadowFrame, &'static str> {
        settings.validate()?;
        let camera = view.camera;
        if settings.cascades == 0
            || settings.shadow_size < 4
            || settings.shadow_range_m <= Z_NEAR
            || !aspect.is_finite()
            || aspect <= 0.
            || !camera.position.is_finite()
            || !camera.orientation.is_normalized()
            || !(0. ..std::f32::consts::PI).contains(&camera.fov_y)
            || camera.fov_y == 0.
            || view.item_count > capacity
        {
            return Err("invalid shadow frustum or draw capacity");
        }
        let light = view.lighting;
        let mut direction = light.sun_direction;
        let mut radius = light.sun_angular_radius;
        // A visible planetshine source replaces the sun below -2 degrees.
        if direction.dot(light.up) < -0.034_899_496
            && let Some([x, y, z, angular]) = view.moon
            && Vec3::new(x, y, z).dot(light.up) > 0.
        {
            direction = Vec3::new(x, y, z);
            radius = angular;
        }
        if !direction.is_normalized() || !radius.is_finite() || radius < 0. {
            return Err("invalid shadow light");
        }
        let count = settings.cascades;
        let range = settings.shadow_range_m;
        let far = self.far.filter(|old| {
            !view.reset
                && count >= 3
                && !index.is_multiple_of(u64::from(settings.far_cascade_period))
                && old.aspect == aspect
                && old.fov_y == camera.fov_y
                && old.layer.metrics[1] == range
                && old.direction.dot(direction) > 0.99999
                && old.orientation.dot(camera.orientation).abs() > 0.99999
                && old.camera.distance(camera.position) < f64::from(range) * 0.01
        });
        let updated = count - u32::from(far.is_some());
        let filter = match settings.penumbra {
            Penumbra::Fixed => 0,
            Penumbra::Blocker => 1,
            Penumbra::Pcss => 2,
        };
        let mut result = ShadowFrame {
            source: direction.extend(radius).to_array(),
            control: [count, updated, capacity, filter],
            ..Default::default()
        };
        let mut near = Z_NEAR;
        for i in 0..updated {
            // Geometric spacing gives 24, 96 and 384 m at High.
            let divisor = (1u32 << (2 * (count - 1 - i))) as f32;
            let split = range / divisor;
            if split <= near {
                return Err("shadow split falls before the near plane");
            }
            result.layers[i as usize] = fit(camera, aspect, direction, near, split, settings);
            near = split;
        }
        let last = (count - 1) as usize;
        if let Some(old) = far {
            // Sample the previous map in its original light projection. Only
            // the render-space origin changed. Never accumulate f32 drift.
            let offset = camera.position - old.camera;
            let mut layer = old.layer;
            let previous = Mat4::from_cols_array_2d(&layer.matrix);
            layer.matrix[3] = (previous * offset.as_vec3().extend(1.)).to_array();
            result.layers[last] = layer;
        } else {
            self.far = Some(FarLayer {
                layer: result.layers[last],
                camera: camera.position,
                direction,
                orientation: camera.orientation,
                aspect,
                fov_y: camera.fov_y,
            });
        }
        Ok(result)
    }
}

fn fit(
    camera: &Camera,
    aspect: f32,
    light: Vec3,
    near: f32,
    far: f32,
    settings: RenderSettings,
) -> Cascade {
    let projection = camera.projection(aspect);
    let dx = f64::from(projection.x_axis.x).recip();
    let dy = f64::from(projection.y_axis.y).recip();
    let slope2 = dx * dx + dy * dy;
    let (a, b) = (f64::from(near), f64::from(far));
    // Equate distances to the two rings of slice corners. A wide field of
    // view puts the optimum on the far plane. Radius never follows orientation.
    let middle = cp_core::det::min((a + b) * (1. + slope2) * 0.5, b);
    let radius = ((b - middle) * (b - middle) + b * b * slope2).sqrt();
    let texel = 2. * radius / (f64::from(settings.shadow_size) - 2.);
    let half = radius + texel;
    let z = light.as_dvec3().normalize();
    let axis = if z.y.abs() > 0.95 { DVec3::Z } else { DVec3::Y };
    let x = axis.cross(z).normalize();
    let y = z.cross(x);
    let centre = camera.orientation * DVec3::NEG_Z * middle;
    let snap = |axis: DVec3| {
        let eye = camera.position.dot(axis);
        let location = eye + centre.dot(axis);
        (location / texel).round() * texel - eye
    };
    let span = 2. * half + f64::from(settings.shadow_range_m);
    let matrix = DMat4::from_cols(
        (x / half).extend(-snap(x) / half),
        (y / half).extend(-snap(y) / half),
        (z / span).extend((half - centre.dot(z)) / span),
        DVec4::W,
    )
    .transpose();
    Cascade {
        matrix: matrix.as_mat4().to_cols_array_2d(),
        metrics: [near, far, texel as f32, span as f32],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Tier;
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use cp_core::math::{DQuat, DVec3, Mat4, Vec2, Vec3};

    fn high() -> RenderSettings {
        RenderSettings {
            tier: Some(Tier::High),
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            far_cascade_period: 2,
            ..Default::default()
        }
    }

    fn camera() -> Camera {
        Camera {
            position: DVec3::new(1.0e8, -3.0e6, 8.0e7),
            orientation: DQuat::IDENTITY,
            fov_y: 1.,
        }
    }

    fn view<'a>(camera: &'a Camera, lighting: &'a Lighting) -> ShadowView<'a> {
        ShadowView {
            camera,
            lighting,
            moon: None,
            item_count: 7,
            reset: false,
        }
    }

    #[test]
    fn cascades_cover_all_frustum_corners_and_keep_high_splits() {
        let camera = camera();
        let light = Lighting::default();
        let aspect = 16. / 9.;
        let item = CascadeCache::default()
            .prepare(high(), view(&camera, &light), aspect, 0, 100)
            .unwrap();
        assert_eq!(item.control[..3], [3, 3, 100]);
        let proj = camera.projection(aspect);
        for (c, split) in item.layers.iter().zip([24., 96., 384.]) {
            assert_eq!(c.metrics[1], split);
            assert!(c.metrics[2] > 0.);
            let m = Mat4::from_cols_array_2d(&c.matrix);
            for z in [c.metrics[0], split] {
                for x in [-1., 1.] {
                    for y in [-1., 1.] {
                        let corner = Vec3::new(x * z / proj.x_axis.x, y * z / proj.y_axis.y, -z);
                        let p = m.transform_point3(corner);
                        assert!(p.x.abs() <= 1. && p.y.abs() <= 1. && (0. ..=1.).contains(&p.z));
                    }
                }
            }
        }
    }

    #[test]
    fn cascades_snap_in_world_space_and_preserve_the_old_far_projection() {
        let mut cache = CascadeCache::default();
        let mut camera = camera();
        let light = Lighting {
            sun_direction: Vec3::Z,
            ..Default::default()
        };
        let a = cache
            .prepare(high(), view(&camera, &light), 1., 0, 16)
            .unwrap();
        let movement = Vec3::new(0.071, 0., 0.);
        camera.position += movement.as_dvec3();
        let b = cache
            .prepare(high(), view(&camera, &light), 1., 1, 16)
            .unwrap();
        assert_eq!(b.control[1], 2);
        for i in [0, 1, 2] {
            let p = Mat4::from_cols_array_2d(&a.layers[i].matrix).transform_point3(Vec3::ZERO);
            let q = Mat4::from_cols_array_2d(&b.layers[i].matrix).transform_point3(-movement);
            let shift = (p - q) * 1024.;
            for axis in [shift.x, shift.y] {
                assert!((axis - axis.round()).abs() < 0.001);
                if i == 2 {
                    assert!(axis.abs() < 0.001);
                }
            }
        }
        let reset = ShadowView {
            reset: true,
            ..view(&camera, &light)
        };
        assert_eq!(
            cache.prepare(high(), reset, 1., 3, 16).unwrap().control[1],
            3
        );
    }

    #[test]
    fn night_caster_requires_sun_below_minus_two_degrees_and_a_visible_moon() {
        let camera = camera();
        let mut light = Lighting::default();
        let mut cache = CascadeCache::default();
        for (sun, moon, expected) in [
            (0., 1., 0.),
            (-0.02, 1., -0.02),
            (-0.04, 1., 1.),
            (-0.1, -1., -0.1),
        ] {
            let y: f32 = sun;
            light.sun_direction = Vec3::new((1. - y * y).sqrt(), y, 0.);
            let mut input = view(&camera, &light);
            input.moon = Some([0., moon, 0., 0.04]);
            let out = cache.prepare(high(), input, 1., 0, 16).unwrap();
            assert!((out.source[1] - expected).abs() < 1e-6);
        }
    }

    // Independent reference. A texel centre defines an orthographic light ray.
    // Intersect it in f64 with a world-space plane, without any depth bias or
    // assumptions about the light's orientation or the snapped origin.
    fn plane_hit(inv: DMat4, uv: Vec2, point: Vec3, normal: Vec3) -> f64 {
        let ndc = DVec3::new(2. * f64::from(uv.x) - 1., 1. - 2. * f64::from(uv.y), 0.);
        let origin = inv.transform_point3(ndc);
        let ray = inv.transform_vector3(DVec3::Z);
        let n = normal.as_dvec3();
        (point.as_dvec3() - origin).dot(n) / ray.dot(n)
    }

    // f32 mirror of e5_receiver_gradient. The depth axis comes from this
    // layer's actual transform, including when a far layer was reused.
    fn plane_gradient(c: Cascade, normal: Vec3, size: f32) -> Vec2 {
        let d = Mat4::from_cols_array_2d(&c.matrix).transform_vector3(normal);
        let [_, _, texel, span] = c.metrics;
        let z = d.z * span;
        Vec2::new(-d.x, d.y)
            * (0.5 * size * texel)
            * (z / cp_core::det::max(z * z, 0.0625) * (texel / span))
    }

    #[test]
    fn shadow_plane_self_blocks_at_the_old_depth_but_keeps_real_blockers() {
        let camera = Camera {
            fov_y: std::f32::consts::FRAC_PI_3,
            ..camera()
        };
        let size = high().shadow_size as f32;
        let point = Vec3::new(0.13, -0.07, -12.);
        let normal = Vec3::Z;
        let taps = [
            Vec2::new(0.13, 0.12),
            Vec2::new(-0.74, 0.32),
            Vec2::new(0.56, -0.46),
            Vec2::new(-0.35, -0.52),
            Vec2::new(0.42, 0.65),
            Vec2::new(-0.22, 0.57),
            Vec2::new(-0.79, -0.22),
            Vec2::new(0.92, 0.17),
        ];
        for side in [Vec3::X, Vec3::Y] {
            let light = normal * 0.75f32.sqrt() + side * 0.5;
            let c = fit(&camera, 16. / 9., light, Z_NEAR, 24., high());
            let [_, far, texel, span] = c.metrics;
            let m = Mat4::from_cols_array_2d(&c.matrix);
            let inv = m.as_dmat4().inverse();
            let raised = point + normal * texel;
            let clip = m.transform_point3(raised);
            let centre = Vec2::new(1. + clip.x, 1. - clip.y) * (0.5 * size);
            let old = clip.z + 0.35 * texel / span;
            let slope = plane_gradient(c, normal, size);
            // Heimat at mean distance. Also exercise the eight-tap visibility
            // kernel with a broad penumbra cast by an elevated occluder.
            let search = cp_core::det::asin(70_000f32 / 8_192_000.) * far / texel;
            assert!((7.4..7.5).contains(&search));
            for (radius, count) in [(search, 4), (6., 8)] {
                let mut self_hits = 0;
                for tap in &taps[..count] {
                    let q = (centre + *tap * radius).floor() + Vec2::splat(0.5);
                    let uv = q / size;
                    let surface = plane_hit(inv, uv, point, normal);
                    let blocker = plane_hit(inv, uv, point + normal * 0.25, normal);
                    self_hits += usize::from(surface > f64::from(old));
                    let depth = f64::from(old + slope.dot(q - centre));
                    let expected =
                        plane_hit(inv, uv, raised, normal) + f64::from(0.35 * texel / span);
                    assert!((depth - expected).abs() * f64::from(span) < 0.0001);
                    assert!(surface < depth && depth < blocker);
                }
                assert!(
                    self_hits > 0,
                    "the old comparison must reproduce self-shadowing"
                );
            }
        }
    }

    fn shadow_disc() -> [Vec2; 16] {
        let source = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        let (_, definition) = source.split_once("const E5_DISC =").unwrap();
        let (disc, _) = definition.split_once(");").unwrap();
        let offsets: Vec<_> = disc
            .split("vec2f(")
            .skip(1)
            .map(|pair| {
                let (x, y) = pair.split_once(')').unwrap().0.split_once(',').unwrap();
                Vec2::new(x.trim().parse().unwrap(), y.trim().parse().unwrap())
            })
            .collect();
        offsets.try_into().unwrap()
    }

    #[test]
    fn shadow_poisson_prefixes_preserve_the_centroid_and_unit_disc_second_moments() {
        let offsets = shadow_disc();
        for n in [4, 8, 16] {
            let mut centre = Vec2::ZERO;
            let mut moments = Vec3::ZERO;
            let mut quadrants = 0u8;
            for (i, &v) in offsets[..n].iter().enumerate() {
                assert!(v.length_squared() < 1.);
                assert!(offsets[..i].iter().all(|&u| v.distance(u) > 0.35));
                quadrants |= 1 << (u8::from(v.x > 0.) + 2 * u8::from(v.y > 0.));
                centre += v;
                moments += Vec3::new(v.x * v.x, v.y * v.y, v.x * v.y);
            }
            assert_eq!(quadrants, 15);
            assert!(centre.length() < 1e-6, "{n} taps: {centre:?}");
            let expected = Vec3::new(0.25, 0.25, 0.);
            assert!((moments / n as f32 - expected).length() < 1e-6);
        }
        for k in [0, 8] {
            for i in k..k + 4 {
                assert_eq!(offsets[i], -offsets[i + 4]);
            }
        }
    }

    #[test]
    fn shadow_short_filter_never_needs_a_texel_outside_its_four_by_four_patch() {
        let offsets = shadow_disc();
        for phase in 0..16 {
            let (s, c) = cp_core::det::sin_cos(f64::from(phase) * std::f64::consts::TAU / 16.);
            let axis = Vec2::new(c as f32, s as f32);
            for &v in &offsets[..8] {
                let tap = Vec2::new(axis.x * v.x - axis.y * v.y, axis.y * v.x + axis.x * v.y);
                for f in [0., 0.001, 0.25, 0.5, 0.999] {
                    let centre = Vec2::new(100.5 + f, 201.5 - f);
                    let base = (centre - Vec2::splat(0.5)).floor() - Vec2::ONE;
                    for radius in [0.75, 0.95, 1.] {
                        let point = centre + radius * tap - Vec2::splat(0.5);
                        let q = point.floor() - base;
                        assert!(q.min_element() >= 0. && q.max_element() + 1. <= 3.);
                    }
                }
            }
        }
    }

    #[test]
    fn shadow_filter_uses_bilinear_visibility_for_both_pcf_paths() {
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow_sample.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let calls = |from: &str, to: &str| {
            let (_, function) = module
                .functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(from))
                .unwrap();
            function.expressions.iter().any(|(_, expr)| {
                matches!(expr, wgpu::naga::Expression::CallResult(h)
                    if module.functions[*h].name.as_deref() == Some(to))
            })
        };
        for path in ["e5_shadow_tap", "e5_shadow_patch_tap"] {
            assert!(calls("e5_shadow_one", path), "{path}");
            assert!(calls(path, "e5_shadow_bilinear"), "{path}");
        }
        assert!(calls("e5_shadow_texel", "e5_receiver_depth"));
    }

    #[test]
    fn shadow_plane_correction_is_bounded_at_grazing_and_used_by_both_kernels() {
        let size = high().shadow_size as f32;
        let c = fit(&camera(), 1., Vec3::Z, Z_NEAR, 24., high());
        for z in [-1f32, -0.25, -0.001, 0., 0.001, 0.25, 1.] {
            let normal = Vec3::new((1. - z * z).sqrt(), 0., z);
            let gradient = plane_gradient(c, normal, size);
            assert!(gradient.is_finite());
            assert!(gradient.length() * c.metrics[3] <= 4. * c.metrics[2]);
            if z == 0. || z.abs() == 1. {
                assert_eq!(gradient, Vec2::ZERO);
            }
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow_sample.wgsl", &ShaderTarget::baseline())
            .unwrap();
        for name in ["e5_receiver_gradient", "e5_receiver_depth"] {
            assert!(
                shader
                    .module
                    .functions
                    .iter()
                    .any(|(_, f)| f.name.as_deref() == Some(name))
            );
        }
        let source = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        assert_eq!(
            source
                .matches("e5_receiver_depth(depth_ref, gradient, centre, q)")
                .count(),
            2
        );
        assert!(source.contains("vec2f(q) + vec2f(0.5) - centre"));
    }

    #[test]
    fn shadow_cutout_uses_the_same_tiles_as_the_visible_crown() {
        let visible = include_str!("../../shader/wgsl/voxel/gbuffer.wgsl");
        let shadow = include_str!("../../shader/wgsl/voxel/shadow.wgsl");
        // These entry modules cannot include each other: their bindings are
        // distinct. A changed texture transform must not rotate only the sun's
        // view of the holes in a leaf tile.
        fn helper<'a>(shader: &'a str, name: &str) -> &'a str {
            let (_, function) = shader.split_once(name).unwrap();
            function.split_once("\n}").unwrap().0.trim()
        }
        for name in ["fn cell_hash(", "fn tile_transform(", "fn pixel_art_uv("] {
            assert!(
                helper(shadow, name)
                    .split_ascii_whitespace()
                    .eq(helper(visible, name).split_ascii_whitespace()),
                "{name}"
            );
        }
        let shader = ShaderLibrary::builtin()
            .validate("voxel/shadow.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("shadow_cutout_alpha"))
        );
    }

    #[test]
    fn shadow_compute_and_draw_shaders_validate_against_the_fitted_uniform() {
        let library = ShaderLibrary::builtin();
        for (name, entry) in [
            ("voxel/shadow_cull.wgsl", "cs_shadow_cull"),
            ("voxel/shadow.wgsl", "vs_shadow"),
        ] {
            let shader = library.validate(name, &ShaderTarget::baseline()).unwrap();
            assert!(shader.module.entry_points.iter().any(|e| e.name == entry));
            let (_, ty) = shader
                .module
                .types
                .iter()
                .find(|(_, ty)| ty.name.as_deref() == Some("ShadowFrame"))
                .unwrap();
            let wgpu::naga::TypeInner::Struct { span, members } = &ty.inner else {
                panic!("ShadowFrame")
            };
            assert_eq!(*span as usize, size_of::<ShadowFrame>());
            assert_eq!(
                members.iter().map(|m| m.offset).collect::<Vec<_>>(),
                [0, 400, 416]
            );
        }
    }
}
