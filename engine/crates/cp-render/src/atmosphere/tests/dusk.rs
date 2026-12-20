//! The indirect source and the visible interval of a real, rounded atmosphere.
//! These checks are independent of camera presets and display transforms.
use super::{
    GpuContext, GpuError, GpuOptions, RADIUS, ShaderTarget, UniverseData, columns, det, home, probe,
};

const PROBE: &str = r#"
#include "atmosphere/sky.wgsl"
@group(0) @binding(1) var<storage, read_write> samples: array<vec4f,64>;

@compute @workgroup_size(64)
fn cs_indirect(@builtin(local_invocation_index) i: u32) {
    let a = air_medium.profile.x * (f32(i/4u)/15.);
    let s = vec4f(-1., -0.34202014, -0.2, -0.06666667)[i%4u];
    let row = air_multiple_row(s);
    // The test texture is black. Its read keeps the same layout as the sky.
    samples[i] = vec4f(air_tabulate(a,s,false),row+air_multiple(a,s).x);
}

@compute @workgroup_size(16)
fn cs_dusk_sweep(@builtin(local_invocation_index) i: u32) {
    let z = 0.39 + 0.012*f32(i);
    let ray = vec3f(0.4,sqrt(0.84-z*z),z);
    let limits = air_bounds(ray,1e15);
    let path = air_march(ray,limits,32u,true,false,AirSources(true,false));
    let end = air_ceiling(ray,limits.y);
    let split = air_sun_split(ray,end);
    let body = universe.lights[0];
    let sun = body.sun_angle.xyz;
    let phase = air_phase(dot(ray,sun));
    var reference = air_vacuum();
    // Independent uniform midpoints including the empty end of the slab.
    let ds = limits.y/2048.;
    for (var j = 0u; j < 2048u; j++) {
        let p = ray*((f32(j)+0.5)*ds);
        let sample = universe_surface(0u,p);
        if sample.altitude >= air_medium.profile.x { continue; }
        let glow = air_glow(sample.altitude,ds,dot(ray,sample.up),dot(sample.up,sun));
        reference = air_step(reference,p,sample,ds,phase,vec2f(0.),AirSources(true,false),
                             false,vec2f(1.),0.,glow);
    }
    samples[4u*i] = vec4f(path.scatter,path.columns.x);
    samples[4u*i+1u] = vec4f(reference.scatter,reference.columns.x);
    samples[4u*i+2u] = vec4f(end,universe_surface(0u,ray*end).altitude,split,
                            universe_self_shadow(0u,universe_surface(0u,ray*split).local,sun));
    let night_ray = vec3f(0.,0.,1.);
    let zenith = air_march(night_ray,air_bounds(night_ray,1e15),32u,true,false,AirSources(true,false));
    samples[4u*i+3u] = vec4f(zenith.scatter,air_multiple_row(sun.z));
}
"#;

#[test]
fn dusk_source_and_chord_are_used_by_the_real_sky_march() {
    let shader = probe::module(&ShaderTarget::baseline(), PROBE);
    let functions = &shader.module.functions;
    for (caller, callee) in [
        ("air_multiple", "air_multiple_row"),
        ("air_march", "air_ceiling"),
        ("air_march", "air_sun_split"),
    ] {
        let (_, f) = functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(caller))
            .unwrap();
        assert!(
            f.expressions.iter().any(|(_, expr)| {
                matches!(expr, wgpu::naga::Expression::CallResult(h) if functions[*h].name.as_deref() == Some(callee))
            }),
            "{caller} needs {callee}"
        );
    }
}

// Closed form for the 32 incident directions. The geometric series runs
// over the full optical paths, including the unilluminated foreground.
fn indirect(columns: &[f64; 16], height: usize, sine: f64) -> [f64; 3] {
    use std::f64::consts::{PI, SQRT_2};
    let inset = RADIUS * 0.00254;
    let edge = (RADIUS - inset) * (4. / PI) * det::ln(1. + SQRT_2);
    let shading = edge * -sine / (1. - sine * sine).sqrt() - inset;
    if shading >= home().top {
        return [0.; 3];
    }
    let h = det::clamp(shading / home().top, 0., 1.) * 15.;
    let i = h as usize;
    let lit = columns[i] + h.fract() * (columns[(i + 1).min(15)] - columns[i]);
    let at = columns[height];
    // As in the single-scattering reference, the test angles all exceed
    // the slant column's saturation angle. Only the beam uses this bound.
    let mass = 50.;
    let mie = 0.3 * home().extinction[0];
    let mut radiance = [0.; 3];
    let mut response = [0.; 3];
    for j in 0..32 {
        let v = (f64::from(j) + 0.5) / 16. - 1.;
        let mu = v * sine
            + det::cos(2.39996323 * f64::from(j)) * ((1. - v * v) * (1. - sine * sine)).sqrt();
        let [rayleigh, aerosol] = super::super::phases(mu, 0.8);
        let full = if v > 0. { 0. } else { 1. };
        let length = ((at - full) / v).abs();
        let start = if v > 0. { det::min(at, lit) } else { at };
        let end = if v > 0. { 0. } else { lit };
        let exposed = det::max((start - end) / v, 0.);
        for (c, tau) in home().extinction.into_iter().enumerate() {
            let coefficient = (tau - mie) * rayleigh + 0.9 * mie * aerosol;
            let rate = tau * (v * mass - 1.);
            let front = (at - start) / v.abs();
            radiance[c] +=
                coefficient * det::exp(-tau * (start * mass + front)) * det::exp_m1(rate * exposed)
                    / rate;
            response[c] -= (tau - 0.1 * mie) / tau * det::exp_m1(-tau * length);
        }
    }
    std::array::from_fn(|c| radiance[c] / (32. - response[c]))
}

#[test]
fn dusk_indirect_light_needs_an_exposed_column_and_survives_above_the_shadow() {
    let columns = columns();
    for h in 0..16 {
        assert_eq!(indirect(&columns, h, -0.342_020_14), [0.; 3]);
        let dusk = indirect(&columns, h, -0.2);
        // Even at the top, the downward half of the sky receives light.
        assert!(
            dusk.iter().all(|v| (1e-5..0.01).contains(v)),
            "{h}: {dusk:?}"
        );
    }
}

fn scene(sun: [f32; 3]) -> UniverseData {
    let mut scene = UniverseData {
        exposure_fill: [1., 0., 100., 0.],
        ..Default::default()
    };
    for (out, v) in scene.columns.as_flattened_mut().iter_mut().zip(columns()) {
        *out = v as f32;
    }
    scene.air.up_column = [0., 0., 1., 1.];
    let light = &mut scene.lights[0];
    light.centre_radius = [0., 0., -20580., 20480.];
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 20480. * 0.00254, 20480. * 0.00366, 0.];
    light.extinction_top = [0.075, 0.14, 0.30, 8000.];
    light.sun_angle = [sun[0], sun[1], sun[2], 0.005];
    light.solar_rgb = [1., 1., 1., 0.];
    scene
}

#[test]
fn dusk_transport_and_night_zenith_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("dusk_transport_and_night_zenith_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("dusk adapter failed to start, {error}"),
    };
    let air = home().medium().unwrap().with_reference_radius(RADIUS);
    let dusk = scene([-0.979_795_9, 0., -0.2]);
    let columns = columns();
    let data = probe::read(&gpu, &dusk, PROBE, "cs_indirect", Some(air));
    for (i, sample) in data.into_iter().enumerate() {
        if i % 4 < 2 {
            // The first row itself and its lookup both reach zero. A
            // neighbouring sunlit row cannot leak into a fully dark sky.
            assert_eq!(sample, [0.; 4], "night {i}");
            continue;
        }
        let sine = if i % 4 == 2 { -0.2 } else { -1. / 15. };
        let expected = indirect(&columns, i / 4, sine);
        for (c, value) in expected.into_iter().enumerate() {
            let actual = f64::from(sample[c]);
            assert!(
                (actual / value - 1.).abs() < 0.003,
                "{i} {c}: {actual} vs {value}"
            );
        }
    }
    let sweep = probe::read(&gpu, &dusk, PROBE, "cs_dusk_sweep", Some(air));
    for (i, [live, dense, limits, _]) in sweep.as_chunks::<4>().0.iter().enumerate() {
        let [end, altitude, split, visible] = *limits;
        assert!((altitude - 8000.).abs() < 1., "{i}: {limits:?}");
        assert!(
            (0. ..end).contains(&split) && (visible - 0.5).abs() < 0.1,
            "{i}: {limits:?}"
        );
        for c in 0..4 {
            assert!(
                dense[c] > 0. && (live[c] / dense[c] - 1.).abs() < 0.035,
                "{i} {c}: {live:?} vs {dense:?}"
            );
        }
    }
    let night = scene([0., 0., -1.]);
    let zenith = probe::read(&gpu, &night, PROBE, "cs_dusk_sweep", Some(air))[3];
    assert_eq!(zenith[3], 0.);
    for &v in &zenith[..3] {
        assert!((v / 6e-9 - 1.).abs() < 0.03, "{zenith:?}");
    }
}

const NIGHT: &str = r#"
#include "atmosphere/sky.wgsl"
@group(0) @binding(1) var<storage, read_write> samples: array<vec4f,64>;

// 0: zenith. 1: ten degrees above the horizon towards the sun. 2: away from it.
// Four lanes per ray, sunlit air and airglow, then reflected light.
@compute @workgroup_size(3)
fn cs_night(@builtin(local_invocation_index) i: u32) {
    let ray = array<vec3f,3>(vec3f(0.,0.,1.),vec3f(0.98480775,0.,0.17364818),
                             vec3f(-0.98480775,0.,0.17364818))[i];
    let bounds = air_bounds(ray,1e15);
    samples[2u*i] = vec4f(air_march(ray,bounds,32u,true,false,AirSources(true,false)).scatter,0.);
    samples[2u*i+1u] = vec4f(
        air_march(ray,bounds,32u,true,false,AirSources(false,true)).scatter,f32(air_moon_up()));
}
"#;

#[test]
fn night_sky_ends_with_twilight_and_takes_its_moonlight_from_the_moon_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "night_sky_ends_with_twilight_and_takes_its_moonlight_from_the_moon_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("night adapter failed to start, {error}"),
    };
    let air = home().medium().unwrap().with_reference_radius(RADIUS);
    let luma = |v: [f32; 4]| 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
    // U16's crossing. The sun is 20 degrees down, the shadow leaves the air
    // below its top and a planet stands above the horizon.
    let mut night = scene([0.939_692_6, 0., -0.342_020_14]);
    night.lights[0].solar_rgb = [4., 4., 4., 0.];
    night.lights[0].shine_dir = [0.5, 0., 0.866_025_4, 0.];
    night.lights[0].shine_rgb = [1e-5, 1e-5, 1e-5, 0.];
    let lit = probe::read(&gpu, &night, NIGHT, "cs_night", Some(air));
    // The cause: sunlit air above the shadow, far over U16's 1e-8.
    assert!(luma(lit[0]) > 1e-6, "{:?}", lit[0]);
    assert!(luma(lit[2]) > 1e-4, "{:?}", lit[2]);
    for i in [1, 3, 5] {
        assert_eq!(lit[i], [0.; 4], "a planet lights the air along ray {i}");
    }
    night.reserved_header[0][1] = 0.5f32.to_bits();
    let half = probe::read(&gpu, &night, NIGHT, "cs_night", Some(air));
    for i in [0, 2] {
        let solar = luma(lit[i]) - 6e-9;
        assert!(((luma(half[i]) - 6e-9) / solar - 0.5).abs() < 0.01);
    }
    night.reserved_header[0][1] = 1f32.to_bits();
    let dark = probe::read(&gpu, &night, NIGHT, "cs_night", Some(air));
    for &v in &dark[0][..3] {
        assert!((v / 6e-9 - 1.).abs() < 0.03, "{:?}", dark[0]);
    }
    // Only the airglow is left. It thins out where the sun is up over the
    // far edge, so the side towards the sun is never the brighter one.
    assert!(
        luma(dark[4]) > 6e-9 && luma(dark[4]) < 1e-7,
        "{:?}",
        dark[4]
    );
    assert!(luma(dark[2]) <= luma(dark[4]), "{:?}", dark[2]);
    night.reserved_header[1] = [0.5, 0., 0.866_025_4, 0.].map(f32::to_bits);
    night.reserved_header[2] = [1e-3_f32; 4].map(f32::to_bits);
    let moon = probe::read(&gpu, &night, NIGHT, "cs_night", Some(air));
    assert!(moon[1][3] == 1. && luma(moon[1]) > 1e-6, "{:?}", moon[1]);
    assert_eq!(moon[0], dark[0]);
}

const CLOUD: &str = r#"
#include "atmosphere/clouds.wgsl"
@group(0) @binding(1) var<storage, read_write> samples: array<vec4f,64>;
@compute @workgroup_size(1)
fn cs_dusk_cloud() {
    let up = vec3f(0.,0.,1.);
    let p = vec3f(0.,0.,1650.);
    let sky = vec3f(0.1,0.5,1.);
    samples[0] = vec4f(e5_cloud_indirect(p,up,sky),1.);
    samples[1] = vec4f(e5_cloud_indirect(p,-up,sky),1.);
    samples[2] = vec4f(e5_cloud_indirect(p,up,vec3f(0.)),1.);
}
"#;

#[test]
fn dusk_cloud_reserves_the_indirect_source_before_slab_shadow() {
    use wgpu::naga::{TypeInner, VectorSize};
    let shader = probe::module(&ShaderTarget::baseline(), CLOUD);
    let functions = &shader.module.functions;
    let (_, f) = functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("e5_clouds_before_depth"))
        .unwrap();
    assert!(f.expressions.iter().any(|(_, expr)| {
        matches!(expr, wgpu::naga::Expression::CallResult(h) if functions[*h].name.as_deref() == Some("e5_cloud_indirect"))
    }));
    // The local phase must use the same body-centred sunlight as the
    // shadow interval and the sky. A moving eye has a different parallax.
    // The layer's first argument holds the sun's colour and the focal length, no direction.
    assert!(matches!(
        shader.module.types[f.arguments[0].ty].inner,
        TypeInner::Vector {
            size: VectorSize::Quad,
            ..
        }
    ));
}

#[test]
fn dusk_cloud_indirect_is_bounded_by_the_measured_sky_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "dusk_cloud_indirect_is_bounded_by_the_measured_sky_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("dusk cloud adapter failed to start, {error}"),
    };
    let mut scene = scene([-0.979_795_9, 0., -0.2]);
    scene.exposure_fill[0] = 4.;
    scene.reserved_header[0][0] = 0.75f32.to_bits();
    scene.lights[0].solar_rgb = [std::f32::consts::PI; 4];
    for tail in &mut scene.reserved_tail[2..14] {
        *tail = [0.4f32.to_bits(); 4];
    }
    let data = probe::read(&gpu, &scene, CLOUD, "cs_dusk_cloud", None);
    for (&actual, expected) in data[0].iter().zip([0.1, 0.2, 0.2, 1.]) {
        assert!((actual - expected).abs() < 1e-6);
    }
    assert_eq!(data[1], [0., 0., 0., 1.]);
    assert_eq!(data[2], [0., 0., 0., 1.]);
    scene.lights[0].extinction_top[3] = 0.;
    let disabled = probe::read(&gpu, &scene, CLOUD, "cs_dusk_cloud", None);
    assert_eq!(disabled[0], [0., 0., 0., 1.]);
}
