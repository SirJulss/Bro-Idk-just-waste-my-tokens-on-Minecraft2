mod clouds;
mod limb;
mod probe;
mod twilight;
use super::medium::phases;
use super::*;

#[test]
fn the_atmosphere_shaders_validate_at_baseline_with_a_matching_uniform() {
    use crate::shader::{ShaderLibrary, ShaderTarget};
    let library = ShaderLibrary::builtin();
    for (path, entry, bindings) in [
        (
            "atmosphere/sky.wgsl",
            "cs_sky",
            &[0, 1, 2, 4, 5, 6, 8, 9, 11][..],
        ),
        ("atmosphere/sky.wgsl", "cs_moon", &[2, 4, 5, 9, 10][..]),
        ("atmosphere/sky.wgsl", "cs_tables", &[2, 5, 7][..]),
        (
            "atmosphere/aerial.wgsl",
            "cs_aerial",
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 15][..],
        ),
        (
            "atmosphere/froxel.wgsl",
            "cs_froxel",
            &[0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 13, 14][..],
        ),
    ] {
        let shader = library.validate(path, &ShaderTarget::baseline()).unwrap();
        let index = shader
            .module
            .entry_points
            .iter()
            .position(|e| e.name == entry)
            .unwrap();
        let info = shader.info.get_entry_point(index);
        let mut used = shader
            .module
            .global_variables
            .iter()
            .filter_map(|(handle, var)| {
                if info[handle].is_empty() {
                    return None;
                }
                let location = var.binding.as_ref()?;
                assert_eq!(location.group, 0);
                Some(location.binding)
            })
            .collect::<Vec<_>>();
        used.sort_unstable();
        assert_eq!(used, bindings, "{entry} must match AtmospherePass::bind");
        assert!(
            shader
                .module
                .entry_points
                .iter()
                .any(|e| e.name == entry && e.workgroup_size == [8, 8, 1])
        );
        let uniform = shader
            .module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("AirMedium"))
            .unwrap()
            .1;
        let wgpu::naga::TypeInner::Struct { members, span } = &uniform.inner else {
            panic!("expected AirMedium uniform")
        };
        assert_eq!(*span as usize, size_of::<Medium>());
        assert_eq!(
            members.iter().map(|m| m.offset).collect::<Vec<_>>(),
            [0, 16, 32, 48]
        );
    }
}

#[test]
fn sky_view_uses_an_independent_moon_table_and_shares_an_irradiance_lookup() {
    let shader = crate::shader::ShaderLibrary::builtin()
        .validate(
            "atmosphere/sky.wgsl",
            &crate::shader::ShaderTarget::baseline(),
        )
        .unwrap();
    assert!(
        shader
            .module
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("atmosphere_irradiance"))
    );
    assert_eq!(AtmospherePass::TABLE_BYTES, (64 * 48 + 2 * 192 * 108) * 8);
}

#[test]
fn the_volume_preserves_normal_motion_but_resets_across_cuts_profiles_and_resize() {
    let profile = home().medium().unwrap();
    let mut f = FroxelFrame {
        size: [160, 90, 64],
        previous_clip: cp_core::math::Mat4::IDENTITY.to_cols_array_2d(),
        eye_delta: [3., -0.1, 1.],
        cut: false,
    };
    assert_eq!(f.bytes(), Some(14_745_600));
    assert!(f.can_reproject(f.size, profile, Some(profile)));
    assert!(!f.can_reproject([80, 45, 32], profile, Some(profile)));
    assert!(!f.can_reproject(f.size, profile, None));
    assert!(!f.can_reproject(f.size, profile, Some(Medium::default())));
    f.cut = true;
    assert!(!f.can_reproject(f.size, profile, Some(profile)));
    f.cut = false;
    f.eye_delta[0] = f32::NAN;
    assert!(!f.can_reproject(f.size, profile, Some(profile)));
    f.size = [0, 32, 1];
    assert_eq!(f.bytes(), None);
    f.size = [u32::MAX; 3];
    assert_eq!(f.bytes(), None);
}

#[test]
fn a_froxel_can_store_scattering_and_both_column_integrals_in_eight_bytes() {
    use cp_core::det;
    for exponent in -35..=16 {
        let scale = det::exp2(exponent as f64);
        let input = [0.28 * scale, 0.9 * scale, 0.65 * scale];
        let packed = rgb_exponent(input);
        let decoded = unpack_rgb(packed);
        for c in 0..3 {
            assert!((decoded[c] / input[c] - 1.).abs() < 0.01);
        }
    }
    assert_eq!(unpack_rgb(rgb_exponent([0.; 3])), [0.; 3]);
    for n in [32, 64, 128] {
        let mut last = 0.;
        for k in 1..=n {
            let metres = 8000. * (det::exp2(8. * f64::from(k) / f64::from(n)) - 1.) / 255.;
            assert!(metres > last);
            let restored = det::log2(1. + metres * 255. / 8000.) * f64::from(n) / 8.;
            assert!((restored - f64::from(k)).abs() < 1e-8);
            last = metres;
        }
        assert_eq!(last, 8000.);
    }
}
// Independent CPU reconstruction of the physical RGBE transport in froxel.wgsl.
fn rgb_exponent(rgb: [f64; 3]) -> [u8; 4] {
    use cp_core::det;
    let peak = rgb.into_iter().fold(0., det::max);
    if peak == 0. {
        return [0; 4];
    }
    let exponent = det::clamp(det::log2(peak).ceil(), -120., 120.);
    let [r, g, b] = rgb.map(|v| (v * det::exp2(-exponent) * 255. + 0.5) as u8);
    [r, g, b, (exponent as i32 + 128) as u8]
}

fn unpack_rgb([r, g, b, e]: [u8; 4]) -> [f64; 3] {
    [r, g, b].map(|v| f64::from(v) * cp_core::det::exp2(f64::from(e) - 128.) / 255.)
}
#[test]
fn e5_has_its_own_orbital_path_and_leaves_the_e4_entry_intact() {
    let source = crate::shader::ShaderLibrary::builtin()
        .validate(
            "universe/light.wgsl",
            &crate::shader::ShaderTarget::baseline(),
        )
        .unwrap();
    for (name, count) in [
        ("universe_far_pixel", 5),
        ("universe_far_pixel_e5", 6),
        ("e5_haze_colour", 2),
        ("e5_night_face", 5),
    ] {
        let (_, f) = source
            .module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(f.arguments.len(), count);
    }
}

#[test]
fn cloud_support_uses_only_the_universe_uniform_and_compiles_at_baseline() {
    let source = crate::shader::ShaderLibrary::builtin()
        .validate(
            "atmosphere/clouds.wgsl",
            &crate::shader::ShaderTarget::baseline(),
        )
        .unwrap();
    let names: Vec<_> = source
        .module
        .functions
        .iter()
        .filter_map(|(_, f)| f.name.as_deref())
        .collect();
    for name in [
        "e5_clouds",
        "e5_cloud_shadow",
        "e5_cloud_inside",
        "e5_cloud_span",
        "e5_cloud_weather",
        "e5_cloud_field",
    ] {
        assert!(names.contains(&name));
    }
    let bindings: Vec<_> = source
        .module
        .global_variables
        .iter()
        .filter_map(|(_, v)| v.binding.as_ref().map(|b| (b.group, b.binding)))
        .collect();
    assert_eq!(bindings, [(0, 5)]);
    // Keep coverage, dense core and unthresholded weather distinct. Using
    // coverage for all three loses the light rims of the legacy layer.
    for (_, f) in source.module.functions.iter() {
        if matches!(
            f.name.as_deref(),
            Some("e5_cloud_material" | "e5_cloud_projection")
        ) {
            let result = f.result.as_ref().unwrap();

            assert!(matches!(
                source.module.types[result.ty].inner,
                wgpu::naga::TypeInner::Vector {
                    size: wgpu::naga::VectorSize::Tri,
                    ..
                }
            ));
        }
    }
}

#[test]
fn the_irradiance_table_uses_the_local_sun_and_is_zero_in_vacuum() {
    let atmosphere = home().medium().unwrap();
    let columns = std::array::from_fn(|i| {
        let f = 1. - i as f64 / 15.;
        f * f
    });
    let lut = SkyIrradiance::new(atmosphere, columns);
    assert_eq!(SkyIrradiance::SIZE, [64, 16]);
    let sun = lut.sample(0., 1.);
    assert!(sun.iter().all(|v| (0.01..1.).contains(v)));
    assert!(sun[2] > sun[0]);
    assert!(sun[2] > lut.sample(0., 0.1)[2]);
    assert_eq!(sun, lut.sample(-40., 1.05));
    assert_eq!(lut.sample(0., -0.8), [0.; 3]);
    assert_eq!(lut.sample(8000., 1.), [0.; 3]);
    assert_eq!(
        SkyIrradiance::new(Medium::default(), columns).sample(0., 1.),
        [0.; 3]
    );
    let low = lut.sample(0., 0.8);
    let high = lut.sample(8000. / 63., 0.8);
    let halfway = lut.sample(4000. / 63., 0.8);
    for c in 0..3 {
        assert!((halfway[c] - (low[c] + high[c]) * 0.5).abs() < 1e-10);
    }
}

#[test]
fn airglow_layer_has_a_stable_night_zenith_and_a_brighter_limb() {
    let medium = home().medium().unwrap();
    let top = home().top;
    for n in [8, 32, 512] {
        let ds = top / f64::from(n);
        let mut t = [1.; 3];
        let mut zenith = [0.; 3];
        for i in 0..n {
            let altitude = (f64::from(i) + 0.5) * ds;
            let glow = medium.airglow(altitude, ds, 1., -1.);
            let segment = medium.segment(altitude, ds, 0., [0.; 3], false);
            for c in 0..3 {
                zenith[c] += glow[c] * t[c] * segment.transmission[c].sqrt();
                t[c] *= segment.transmission[c];
            }
        }
        for z in zenith {
            assert!((z / 6e-9 - 1.).abs() < 0.03, "{z}");
        }
    }
    let layer = 0.85 * top;
    assert!(medium.airglow(layer, top, 0., -1.)[1] > 6e-8);
    assert_eq!(medium.airglow(layer, top, 0., 0.5), [0.; 3]);
    assert_eq!(medium.airglow(0., 100., 1., -1.), [0.; 3]);
    assert_eq!(Medium::default().airglow(layer, top, 0., -1.), [0.; 3]);
    let source = crate::shader::ShaderLibrary::builtin()
        .validate(
            "atmosphere/sky.wgsl",
            &crate::shader::ShaderTarget::baseline(),
        )
        .unwrap();
    assert!(
        source
            .module
            .functions
            .iter()
            .any(|(_, f)| f.name.as_deref() == Some("air_glow"))
    );
}
fn home() -> Profile {
    Profile {
        top: 8000.,
        scale_height: 2500.,
        taper: 2000.,
        extinction: [0.075, 0.14, 0.30],
        rayleigh: None,
        mie: None,
        mie_g: None,
        absorption: None,
        tint: None,
    }
}

#[test]
fn fallback_and_explicit_optics_share_e4s_zenith_transmission() {
    let source = home();
    let m = source.medium().unwrap();
    // Independent midpoint quadrature of the E4 exponential and tapered ceiling.
    let mut integral = 0.;
    for i in 0..8000 {
        let a = i as f64 + 0.5;
        let x = cp_core::det::clamp((source.top - a) / source.taper, 0., 1.);
        integral += cp_core::det::exp(-a / source.scale_height) * x * x * (3. - 2. * x);
    }
    assert!((m.column_m() - integral).abs() < 0.001);
    for c in 0..3 {
        assert!((m.extinction_per_m()[c] * integral - source.extinction[c]).abs() < 1e-6);
        assert!((m.rayleigh_per_m()[c] * integral - (source.extinction[c] - 0.0225)).abs() < 1e-6);
    }
    let explicit = Profile {
        rayleigh: Some(source.extinction.map(|v| (v - 0.03) / integral)),
        mie: Some(0.018 / integral),
        absorption: Some([0.01 / integral; 3]),
        mie_g: Some(0.7),
        tint: Some([1., 0.9, 0.8]),
        ..source
    };
    assert!(explicit.medium().is_ok());
    assert!(
        Profile {
            mie: Some(0.2 / integral),
            ..explicit
        }
        .medium()
        .is_err()
    );
    assert!(
        Profile {
            mie_g: Some(1.),
            ..explicit
        }
        .medium()
        .is_err()
    );
    assert!(
        Profile {
            top: f64::NAN,
            ..source
        }
        .medium()
        .is_err()
    );
    assert_eq!(size_of::<Medium>(), 64);
}

#[test]
fn vacuum_is_the_identity_and_distinct_segments_compose_front_to_back() {
    let vacuum = Medium::default();
    let unit = Transport::default();
    assert_eq!(vacuum.segment(0., 8_000., 0.7, [1.; 3], true), unit);
    let m = home().medium().unwrap();
    assert_eq!(m.segment(8000., 10., 0.7, [1.; 3], true), unit);
    let short = m.segment(300., 100., 0.7, [1.; 3], true);
    let long = m.segment(300., 200., 0.7, [1.; 3], true);
    let twice = short.then(short);
    for c in 0..3 {
        assert!((long.scatter[c] - twice.scatter[c]).abs() < 1e-10);
        assert!((long.transmission[c] - twice.transmission[c]).abs() < 1e-10);
        assert!(short.transmission[c] > 0. && short.transmission[c] < 1.);
        assert!(short.scatter[c] > 0.);
    }
    assert!(short.transmission[0] > short.transmission[2]);
    assert!(m.segment(300., 100., 0.7, [1.; 3], false).transmission[0] > short.transmission[0]);
    assert!(m.segment(300., 100., 1., [1.; 3], true).scatter[0] > short.scatter[0]);
}

#[test]
fn numerical_phases_integrate_to_one_and_irradiance_tracks_the_sun() {
    let m = home().medium().unwrap();
    let mut phase = [0.; 2];
    let count = 16384;
    for i in 0..count {
        let mu = -1. + 2. * (f64::from(i) + 0.5) / f64::from(count);
        for (sum, p) in phase.iter_mut().zip(phases(mu, 0.8)) {
            *sum += p * 4. * std::f64::consts::PI / f64::from(count);
        }
    }
    for p in phase {
        assert!((p - 1.).abs() < 1e-5);
    }
    let far = m.far_haze();
    assert!(far[15][2] > far[15][0]);
    assert!(far[15][0] > far[0][0]);
    assert_eq!(Medium::default().far_haze(), [[0.; 3]; 16]);
}

#[test]
fn the_live_lighting_path_uses_the_physical_sky_without_new_legacy_bindings() {
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use wgpu::naga::Expression;
    let library = ShaderLibrary::builtin();
    let shader = library
        .validate("voxel/lighting_e5.wgsl", &ShaderTarget::baseline())
        .unwrap();
    let module = &shader.module;
    for (caller, callee) in [
        ("shade_voxel", "e5_mirror_air"),
        ("e5_mirror_air", "atmosphere_sky_uv"),
        ("sample_air", "e5_uses_sky_view"),
        ("e5_receiver", "e5_sky_diffuse"),
        ("e5_receiver", "e5_cloud_view"),
    ] {
        let (_, f) = module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(caller))
            .unwrap();
        assert!(f.expressions.iter().any(|(_, expr)| {
            matches!(expr, Expression::CallResult(h) if module.functions[*h].name.as_deref() == Some(callee))
        }), "{caller} must consume {callee}");
    }
    for (i, entry) in module.entry_points.iter().enumerate() {
        let info = shader.info.get_entry_point(i);
        let uses_sky = module
            .global_variables
            .iter()
            .any(|(h, var)| var.name.as_deref() == Some("sky_view") && !info[h].is_empty());
        match entry.name.as_str() {
            "fs_e5" | "fs_e5_eclipse" => assert!(uses_sky),
            "fs_lighting" | "fs_universe" | "fs_eclipse" => {
                assert!(!uses_sky);
                assert!(module.global_variables.iter().all(|(h, var)| {
                    info[h].is_empty() || var.binding.as_ref().is_none_or(|b| b.group < 3)
                }));
            }
            _ => {}
        }
    }
}

/// LICHT §3.2: the cloud layer costs some ten lookups of noise and several searches along the
/// ray. It runs once per half-resolution texel (aerial) and per direction of the mirrored table
/// (sky), never in a fragment of the full-screen lighting, except for the sharp mirror of ice.
#[test]
fn the_full_screen_lighting_never_evaluates_the_cloud_layer() {
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use wgpu::naga::{Expression, Function, Module};
    fn calls(module: &Module, from: &Function, target: &str) -> bool {
        from.expressions.iter().any(|(_, expr)| match expr {
            Expression::CallResult(h) => {
                let f = &module.functions[*h];
                f.name.as_deref() != Some("e5_still_clouds")
                    && (f.name.as_deref() == Some(target) || calls(module, f, target))
            }
            _ => false,
        })
    }
    let library = ShaderLibrary::builtin();
    let reaches = |program: &str, entry: &str| {
        let shader = library
            .validate(program, &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let entry = module
            .entry_points
            .iter()
            .find(|e| e.name == entry)
            .unwrap();
        calls(module, &entry.function, "e5_clouds_before_depth")
    };
    for entry in ["fs_e5", "fs_e5_eclipse", "fs_e5_inspect"] {
        assert!(!reaches("voxel/lighting_e5.wgsl", entry), "{entry}");
    }
    assert!(reaches("atmosphere/aerial.wgsl", "cs_aerial"));
    assert!(reaches("atmosphere/sky.wgsl", "cs_sky"));
}

/// UNIVERSUM §6.5: Kiesel alone colours the air and the clouds at night, as the observer sees it.
/// lights[0].shine is the brightest reflector of any kind, seen from the body's centre, and only
/// lights the terrain. No pass that evaluates air or clouds may read it.
#[test]
fn air_and_clouds_take_their_moonlight_from_the_sky_s_own_record() {
    for (name, source) in [
        (
            "medium",
            include_str!("../shader/wgsl/atmosphere/medium.wgsl"),
        ),
        (
            "clouds",
            include_str!("../shader/wgsl/atmosphere/clouds.wgsl"),
        ),
        (
            "froxel",
            include_str!("../shader/wgsl/atmosphere/froxel.wgsl"),
        ),
        (
            "aerial",
            include_str!("../shader/wgsl/atmosphere/aerial.wgsl"),
        ),
        ("sky", include_str!("../shader/wgsl/atmosphere/sky.wgsl")),
    ] {
        assert!(!source.contains(".shine_"), "{name}");
    }
}

/// A uniform record loaded whole (a light, the frame, all cascades) costs a copy per call, and one
/// indexed afterwards stays in scratch memory. Only small ones may travel by value.
#[test]
fn the_e5_shaders_read_uniform_records_member_by_member() {
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use wgpu::naga::{Expression, Function, Module, TypeInner};
    const LIMIT: u32 = 128;
    let bytes = |inner: &TypeInner| match inner {
        TypeInner::Struct { span, .. } => *span,
        _ => 0,
    };
    let check = |program: &str, module: &Module, name: &str, f: &Function| {
        for argument in &f.arguments {
            let size = bytes(&module.types[argument.ty].inner);
            assert!(size <= LIMIT, "{program}: {name} takes {size} bytes");
        }
        for (_, expr) in f.expressions.iter() {
            let Expression::Load { pointer } = expr else {
                continue;
            };
            // Follow the access chain down to a record of a global array or a whole global.
            let size = match &f.expressions[*pointer] {
                Expression::GlobalVariable(h) => {
                    let var = &module.global_variables[*h];
                    if var.binding.is_none() {
                        continue;
                    }
                    bytes(&module.types[var.ty].inner)
                }
                Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
                    let Expression::AccessIndex { base, index } = &f.expressions[*base] else {
                        continue;
                    };
                    let Expression::GlobalVariable(h) = &f.expressions[*base] else {
                        continue;
                    };
                    let var = &module.global_variables[*h];
                    let TypeInner::Struct { members, .. } = &module.types[var.ty].inner else {
                        continue;
                    };
                    let TypeInner::Array { base, .. } =
                        &module.types[members[*index as usize].ty].inner
                    else {
                        continue;
                    };
                    bytes(&module.types[*base].inner)
                }
                _ => continue,
            };
            assert!(size <= LIMIT, "{program}: {name} loads {size} bytes");
        }
    };
    let library = ShaderLibrary::builtin();
    for program in [
        "voxel/lighting_e5.wgsl",
        "voxel/clipmap.wgsl",
        "atmosphere/aerial.wgsl",
        "atmosphere/sky.wgsl",
        "atmosphere/froxel.wgsl",
        "post/exposure.wgsl",
    ] {
        let shader = library
            .validate(program, &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        for (_, f) in module.functions.iter() {
            let name = f.name.as_deref().unwrap_or_default();
            // The functions shared with the frozen E4 path keep their text.
            if ["e5_", "air_", "sample_air"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                check(program, module, name, f);
            }
        }
        for entry in &module.entry_points {
            if entry.name.starts_with("cs_") || entry.name.starts_with("fs_e5") {
                check(program, module, &entry.name, &entry.function);
            }
        }
    }
}

/// All three writes of cloud light into Rgba16Float targets go through one bound.
#[test]
fn cloud_light_is_bounded_before_every_half_float_target() {
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use wgpu::naga::Expression;
    for (program, entry, writes) in [
        ("atmosphere/aerial.wgsl", "cs_aerial", 3),
        ("atmosphere/sky.wgsl", "cs_sky", 1),
    ] {
        let shader = ShaderLibrary::builtin()
            .validate(program, &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        let entry = module
            .entry_points
            .iter()
            .find(|e| e.name == entry)
            .unwrap();
        let bounds = entry
            .function
            .expressions
            .iter()
            .filter(|(_, e)| {
                matches!(e, Expression::CallResult(h)
                    if module.functions[*h].name.as_deref() == Some("e5_cloud_store"))
            })
            .count();
        assert_eq!(bounds, writes, "{program}");
    }
}
