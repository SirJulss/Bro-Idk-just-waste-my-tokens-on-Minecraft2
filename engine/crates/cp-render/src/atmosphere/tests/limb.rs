//! Paired exterior integrals with the Home density profile and view 17 eye.
//! The fixed test sun isolates the rapid change of optical depth across the
//! rounded edge. These are quadrature checks, independent of the G1 masks.
use super::{home, probe};
use crate::{
    atmosphere::Weather,
    bodies::UniverseData,
    gpu::{GpuContext, GpuError, GpuOptions},
    shader::ShaderTarget,
};
use cp_core::{det, math::Vec3};

const PROBE: &str = r#"
#include "atmosphere/medium.wgsl"
@group(0) @binding(1) var<storage, read_write> paths: array<vec4f,64>;

// Independent node placement with the identical per-sample optical functions.
// The empty multiple-scattering table keeps this a direct-light comparison.
fn limb_reference(ray: vec3f, interval: vec2f, count: u32, legacy: bool) -> AirRay {
    let sun = universe.lights[0].sun_angle.xyz;
    let phase = air_phase(dot(ray,sun));
    var result = air_vacuum();
    var start = interval.x;
    for (var k = 1u; k <= count; k++) {
        let f = f32(k)/f32(count);
        let t = select(f,f*f*(3.-2.*f),legacy);
        let end = mix(interval.x,interval.y,t);
        let ds = end-start;
        let p = ray*(start+0.5*ds);
        start = end;
        let surface = universe_surface(0u,p);
        if surface.altitude >= air_medium.profile.x { continue; }
        let glow = air_glow(surface.altitude,ds,dot(ray,surface.up),dot(surface.up,sun));
        result = air_step(result,p,surface,ds,phase,vec2f(0.),AirSources(true,false),
                          false,vec2f(1.),0.,glow);
    }
    return result;
}

@compute @workgroup_size(16)
fn cs_limb_path(@builtin(local_invocation_index) i: u32) {
    let cr = universe.lights[0].centre_radius;
    let offset = vec4f(200.,1400.,2400.,3000.)[i%4u];
    let side = vec4f(0.,0.9,0.99,1.)[i/4u];
    let mark = vec3f(-1.,side,1.)*(cr.w+offset);
    let direction = mark+cr.xyz;
    let ray = normalize(direction);
    let interval = air_bounds(ray,1e15);
    let live = air_march(ray,interval,48u,true,false,AirSources(true,false));
    let dense = limb_reference(ray,interval,1024u,false);
    let old = limb_reference(ray,interval,48u,true);
    paths[4u*i] = vec4f(live.scatter,live.columns.x);
    paths[4u*i+1u] = vec4f(dense.scatter,dense.columns.x);
    paths[4u*i+2u] = vec4f(old.scatter,old.columns.x);
    let contact = air_contact_fraction(ray,interval);
    paths[4u*i+3u] = vec4f(mix(interval.x,interval.y,contact),length(direction),contact,0.);
}

// Two faces and the edge between them. The sun stands 30 degrees below the +Z face, above +X.
@compute @workgroup_size(1)
fn cs_face_light() {
    let r = universe.lights[0].centre_radius.w;
    let edge = e5_face_weights(vec3f(r+2.,0.,r+2.));
    let inner = e5_face_weights(vec3f(0.3*r,0.,r+2.));
    paths[0] = vec4f(edge,e5_between(edge));
    paths[1] = vec4f(inner,e5_between(inner));
    // Over the night face, 600 m from the edge and 150 m up: behind the body for the sun.
    let local = vec3f(r-600.,0.,r+150.);
    let light = air_faces(BodySurface(local,vec3f(0.,0.,1.),150.),e5_face_weights(local),vec3<bool>(false),150.,1.);
    paths[2] = vec4f(light.beam,0.);
    paths[3] = vec4f(light.lobe,0.);
}
"#;

#[test]
fn the_exterior_integrator_follows_the_rounded_edge() {
    let shader = probe::module(&ShaderTarget::baseline(), PROBE);
    let functions = &shader.module.functions;
    let (_, march) = functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("air_march"))
        .unwrap();
    for callee in ["air_contact_fraction", "air_contact_spacing"] {
        assert!(march.expressions.iter().any(|(_,expr)| {
            matches!(expr,wgpu::naga::Expression::CallResult(h) if functions[*h].name.as_deref()==Some(callee))
        }), "air_march needs {callee}");
    }
}

fn scene() -> UniverseData {
    let mut scene = UniverseData {
        exposure_fill: [1., 0., 300000., 0.],
        ..Default::default()
    };
    let light = &mut scene.lights[0];
    let eye = cp_core::math::DVec3::new(0.7, 0.55, 0.8).normalize() * 320480.;
    light.centre_radius = (-eye).as_vec3().extend(20480.).to_array();
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 5., 1., 0.];
    light.extinction_top = [0.075, 0.14, 0.30, 8000.];
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    light.sun_angle = [diagonal, 0., diagonal, 0.005];
    light.solar_rgb = [1., 1., 1., 0.];
    let profile = home();
    let ds = profile.top / 1500.;
    let mut column = 0.;
    for i in (0_usize..1500).rev() {
        let a = (i as f64 + 0.5) * ds;
        let w = cp_core::det::clamp((profile.top - a) / profile.taper, 0., 1.);
        column += ds * cp_core::det::exp(-a / profile.scale_height) * w * w * (3. - 2. * w);
        if i.is_multiple_of(100) {
            let j = i / 100;
            scene.columns[j / 4][j % 4] = column as f32;
        }
    }
    for value in scene.columns.as_flattened_mut() {
        *value /= column as f32;
    }
    scene
}

#[test]
fn orbital_limb_quadrature_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("orbital_limb_quadrature_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("limb adapter failed to start, {error}"),
    };
    let data = probe::read(
        &gpu,
        &scene(),
        PROBE,
        "cs_limb_path",
        Some(home().medium().unwrap()),
    );
    let mut current = 0_f32;
    let mut previous = 0_f32;
    for (i, [live, dense, old, focus]) in data.as_chunks::<4>().0.iter().enumerate() {
        assert!(
            (focus[0] - focus[1]).abs() < 0.25 && (0. ..1.).contains(&focus[2]),
            "ray {i} contact {focus:?}"
        );
        for c in 0..4 {
            assert!(dense[c] > 0. && dense[c].is_finite());
            let error = (live[c] / dense[c] - 1.).abs();
            let legacy = (old[c] / dense[c] - 1.).abs();
            assert!(
                error < 0.02 && legacy.is_finite(),
                "ray {i} channel {c} relative error {error}, old {legacy}, live {live:?}, reference {dense:?}"
            );
            if c < 3 {
                current = cp_core::det::max(current, error);
                previous = cp_core::det::max(previous, legacy);
            }
        }
    }
    assert!(
        2. * current < previous,
        "worst relative RGB error {current}, old {previous}"
    );
}

const ORBIT: &str = r#"
#include "universe/orbit.wgsl"
@group(0) @binding(1) var<storage, read_write> paths: array<vec4f,64>;

// Rays past the silhouette of a body seen square on: over the middle of an edge, over a corner,
// farther out and beyond the air. Then the cover of its sunlit face from two light slots.
@compute @workgroup_size(1)
fn cs_orbit() {
    let cr = universe.lights[0].centre_radius;
    let r = cr.w;
    let d = 300.*0.70710678;
    let marks = array<vec3f,5>(vec3f(0.,0.,r+300.),vec3f(0.,r+d,r+d),vec3f(0.,0.,r+900.),
                               vec3f(0.,0.,3.*r),vec3f(0.,0.,-r-300.));
    for (var i = 0u; i < 5u; i++) {
        let ray = normalize(cr.xyz+vec3f(-r,0.,0.)+marks[i]);
        paths[i] = vec4f(e5_orbit_rim(0u,ray,1e-4),0.);
    }
    for (var i = 0u; i < 49u; i++) {
        let at = vec2f(f32(i%7u),f32(i/7u))*0.3-0.9;
        let point = cr.xyz+r*vec3f(-1.,at);
        paths[8u+i] = e5_orbit_clouds(1u+2u*(i%2u),normalize(point),length(point),1e-4);
        let twin = e5_orbit_clouds(1u+2u*((i+1u)%2u),normalize(point),length(point),1e-4);
        paths[5] = max(paths[5],abs(twin-paths[8u+i]));
    }
    let front = cr.xyz+vec3f(-1.2*r,0.,0.);
    paths[6] = e5_orbit_clouds(1u,normalize(front),length(front),1e-4);
    paths[7] = e5_orbit_clouds(2u,normalize(front),1e9,1e-4);
    // The dusk on the dark faces of a body whose sun stands behind its edge: beside the edge, in
    // the middle of the face, and on the sunlit face. Slot 4 has the sun at the back.
    let dark = array<vec3f,3>(vec3f(-r,0.,0.98*r),vec3f(-r,0.,0.),vec3f(-r,0.,0.5*r));
    for (var i = 0u; i < 3u; i++) {
        let point = cr.xyz+dark[i];
        paths[57u+i] = vec4f(e5_orbit_dusk(4u,normalize(point),length(point)),0.);
    }
    let day = cr.xyz+dark[0];
    paths[60] = vec4f(e5_orbit_dusk(0u,normalize(day),length(day)),0.);
    paths[61] = vec4f(e5_orbit_rim(4u,normalize(cr.xyz+vec3f(-r,0.,r+60.)),1e-6),0.);
}
"#;

#[test]
fn a_body_in_space_has_an_even_rim_and_the_same_clouds_in_every_slot_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("a_body_in_space_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("orbit adapter failed to start, {error}"),
    };
    let mut scene = scene();
    let light = &mut scene.lights[0];
    // Seen square on from ten half edges, the sun half behind the eye and half overhead.
    light.centre_radius = [204_800., 0., 0., 20480.];
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    light.sun_angle = [-diagonal, 0., diagonal, 0.005];
    light.rim[3] = 2500.;
    for (channel, value) in [100_u8, 150, 230].into_iter().enumerate() {
        light.reserved[channel] = [
            0,
            0,
            u32::from_le_bytes([value; 4]),
            u32::from_le_bytes([value; 4]),
        ];
    }
    scene.lights[1] = scene.lights[0];
    scene.lights[2] = scene.lights[0];
    // One broken white layer in slots 1 and 3, a clear sky in slots 0 and 2.
    scene.lights[3] = scene.lights[0];
    scene.lights[4] = scene.lights[0];
    scene.lights[4].sun_angle = [diagonal, 0., diagonal, 0.005];
    let weather = Weather::fit(20_480., 1750., 2400., 0.46, [1.; 3], 0);
    scene.reserved_header[5][3] = 0b1010;
    scene.reserved_tail[14][..2].fill(weather.word());
    let data = probe::read(&gpu, &scene, ORBIT, "cs_orbit", None);
    let [edge, corner, outer, miss, night] = [data[0], data[1], data[2], data[3], data[4]];
    assert!(edge[2] > edge[0] && edge[0] > 0.001, "{edge:?}");
    // The sun stands over the edge, and beside the corner half of the way out.
    let even = corner[2] / edge[2];
    assert!((0.4..=1.1).contains(&even), "corner {even} of the edge");
    assert!(outer[2] < 0.7 * edge[2] && outer[2] > 0., "{outer:?}");
    assert_eq!(miss, [0.; 4]);
    // The far face lies in the night, but the one in view stands in the sun, and so does its air.
    assert!(
        (0.12..0.95).contains(&(night[2] / edge[2])),
        "{night:?} {edge:?}"
    );
    assert!(
        data[5].iter().all(|&v| v < 1e-5),
        "slots differ by {:?}",
        data[5]
    );
    assert_eq!([data[6], data[7]], [[0.; 4]; 2]);
    let cover = data[8..57].iter().map(|c| c[3]).sum::<f32>() / 49.;
    assert!((0.15..=0.75).contains(&cover), "mean cover {cover}");
    // Dusk is warm, fades into the dark face and leaves the sunlit one alone.
    let [near, middle, half, day, low] = [57, 58, 59, 60, 61].map(|i| data[i]);
    assert!(near[0] > 2. * near[2] && near[0] > 0.005, "{near:?}");
    assert!(
        half[0] < 0.3 * near[0] && middle[0] < 0.05 * near[0],
        "{half:?}"
    );
    assert_eq!(day, [0.; 4]);
    assert!(low[0] > low[2], "the low rim over a dark face {low:?}");
}

const WEATHER: &str = r#"
#include "universe/orbit.wgsl"
@group(0) @binding(1) var<storage, read_write> paths: array<vec4f,64>;

// The same places read from the ground's side (slot 0, X region, Y weather, Z cover). W is what
// this cover hides from an eye above, less what the view from space hides there, straight down
// onto them (slot 1, which holds the same body).
@compute @workgroup_size(64)
fn cs_weather(@builtin(local_invocation_index) i: u32) {
    let layer = e5_cloud_layer();
    let weather = e5_weather_here();
    let cr = universe.lights[1].centre_radius;
    let level = cr.w*(1.+f32((e5_weather_code(0u)>>25u)&15u)/96.);
    let at = (vec2f(f32(i%8u),f32(i/8u))-3.5)*0.23*cr.w;
    let p = vec3f(-level,at);
    let region = e5_weather_region(p,weather,layer.z>=0.9);
    let field = e5_cloud_field(p,layer,weather,region,0.,5u,0.35);
    let point = cr.xyz+vec3f(-cr.w,at);
    let space = e5_orbit_clouds(1u,normalize(cr.xyz+p),length(point),1e-9).a;
    paths[i] = vec4f(region,field.z,field.x,e5_cloud_hide(field)-space);
}
"#;

#[test]
fn the_clouds_over_the_ground_and_from_space_are_one_weather_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("one_weather_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("weather adapter failed to start, {error}"),
    };
    for (cover, width, middle, seed) in [(0.46, 2400., 1750., 0), (0.94, 1500., 580., 524_287)] {
        let weather = Weather::fit(20_480., middle, width, cover, [1.; 3], seed);
        let mut scene = scene();
        scene.lights[0].centre_radius = [204_800., 0., 0., 20_480.];
        scene.lights[1] = scene.lights[0];
        scene.reserved_tail[0] = [middle - 150., middle + 150., cover, width].map(f32::to_bits);
        scene.reserved_header[5][3] = 0b11;
        scene.reserved_tail[14][..2].fill(weather.word());
        let data = probe::read(&gpu, &scene, WEATHER, "cs_weather", None);
        let level = 20_480. + weather.sheet();
        let mut spread = [1_f32, 0.];
        for (i, &[region, value, ground, apart]) in data.iter().enumerate() {
            let at = |k: usize| (k as f32 - 3.5) * 0.23 * 20_480.;
            let p = Vec3::new(-level, at(i % 8), at(i / 8));
            assert!((region - weather.region(p)).abs() < 2e-3, "region {i}");
            assert!((value - weather.weather(p)).abs() < 4e-3, "weather {i}");
            assert!((ground - weather.cover(p)).abs() < 0.04, "cover {i}");
            assert!(apart.abs() < 0.04, "{i}: {apart} between the two ways");
            spread = [det::min(spread[0], ground), det::max(spread[1], ground)];
        }
        assert!(spread[0] < 0.2 && spread[1] > 0.8, "{spread:?}");
    }
}

#[test]
fn the_sun_never_shines_through_the_ground_at_an_edge_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "the_sun_never_shines_through_the_ground_at_an_edge_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("face light adapter failed to start, {error}"),
    };
    let mut scene = scene();
    scene.lights[0].sun_angle = [0.866_025_4, 0., -0.5, 0.005];
    let medium = Some(home().medium().unwrap());
    // Without a width every point has the light of one face.
    let hard = probe::read(&gpu, &scene, PROBE, "cs_face_light", medium);
    assert_eq!(hard[1], [0., 0., 1., 0.]);
    scene.reserved_header[0][3] = 3072_f32.to_bits();
    // The shared lanes: air masses over +X, +Y and +Z, then the sun in body axes.
    for (lane, value) in [1.15, 38., 38., 0.866_025_4, 0., -0.5]
        .into_iter()
        .enumerate()
    {
        scene.lights[9 + lane].solar_rgb[3] = value;
    }
    let soft = probe::read(&gpu, &scene, PROBE, "cs_face_light", medium);
    assert_eq!(soft[0], [0.5, 0., 0.5, 1.]);
    assert_eq!(soft[1], [0., 0., 1., 0.]);
    // Evenly scattered light reaches over the edge. The forward lobe needs the sun itself.
    assert!(soft[2][..3].iter().all(|&v| v > 0.01), "{:?}", soft[2]);
    assert_eq!(soft[3], [0.; 4]);
}
