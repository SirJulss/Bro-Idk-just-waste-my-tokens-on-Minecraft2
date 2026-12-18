//! C26 covers vertical crossings. This companion sweeps the grazing band
//! where the former single tangent plane could skip the entire shell.
use crate::{
    bodies::UniverseData,
    gpu::{GpuContext, GpuError, GpuOptions},
    shader::ShaderTarget,
};

const PROBE: &str = r#"
#include "atmosphere/clouds.wgsl"
@group(0) @binding(1) var<storage,read_write> paths: array<vec4f,64>;

@compute @workgroup_size(1)
fn cs_cloud_sky() {
    paths[0] = vec4f(e5_cloud_diffuse(vec3f(0.), vec3f(0.,0.,1.)),1.);
    paths[1] = vec4f(e5_cloud_diffuse(vec3f(0.), vec3f(0.,0.,-1.)),1.);
    paths[2] = vec4f(e5_cloud_diffuse(vec3f(0.), vec3f(0.6,0.,-0.8)),1.);
    paths[3] = vec4f(e5_cloud_irradiance(0.),1.);
    // Deliberately saturate every legacy palette entry. The dense core
    // on the dark side must still receive only physical airglow.
    var observer: Frame;
    observer.sky_zenith = vec4f(8192.);
    observer.sky_horizon = vec4f(8192.);
    observer.ground = vec4f(8192.);
    let sun = vec3f(0.,0.,1.);
    let tap = E5CloudTap(-sun,0.5,1.,0.5);
    paths[4] = vec4f(e5_cloud_light(observer,sun,-sun,tap,0.,vec3f(0.)),1.);
    let eye = vec3f(0.,0.,20580.);
    let end = eye + vec3f(0.,0.,1650.);
    // At -sin(e)=0.2 the entire foreground is in the body's shadow.
    // Move the column to the sunrise edge for a lit control.
    let edge = vec3f(20300.,0.,0.);
    paths[5] = vec4f(e5_cloud_front_source(eye,end,sun,vec3f(1.)),1.);
    paths[6] = vec4f(e5_cloud_front_source(eye+edge,end+edge,sun,vec3f(1.)),1.);
    paths[7] = vec4f(e5_cloud_front_source(eye,end,sun,vec3f(0.)),1.);
}

// At -4 degrees a penumbra crosses the last quarter of the foreground.
// Compare the actual sky source with dense integration of the solar slab.
@compute @workgroup_size(64)
fn cs_cloud_dusk(@builtin(local_invocation_index) i: u32) {
    let light = universe.lights[0];
    let sun = light.sun_angle.xyz;
    let up = vec3f(0.,0.,1.);
    var eye = -light.centre_radius.xyz;
    let ray = normalize(vec3f(5000.+12.5*f32(i),0.,1734.));
    var mark = eye + e5_cloud_hit(eye,ray,e5_cloud_layer())*ray;
    if i >= 32u {
        // A grazing segment can have two lit ends and a dark middle.
        // Slide across the corner where the two solar exits coincide.
        let r = light.centre_radius.w-light.shadow.inner_slab.y;
        let z = light.centre_radius.w+1750.;
        let corner = vec2f(r)-sun.xy*((r-z)/sun.z);
        let centre = corner + vec2f((f32(i)-48.)*10.);
        eye = vec3f(centre+vec2f(180.,-180.),z);
        mark = vec3f(centre-vec2f(180.,-180.),z);
    }
    let current = e5_cloud_front_source(eye,mark,up,vec3f(1.));
    let reverse = e5_cloud_front_source(mark,eye,up,vec3f(1.));
    var dense = 0.;
    for (var k = 0u; k<2048u; k++) {
        let p = mix(eye,mark,(f32(k)+0.5)/2048.);
        dense += universe_self_shadow(0u,p,sun)/2048.;
    }
    paths[i] = vec4f(current.r,reverse.r,dense,mark.x);
}

@compute @workgroup_size(64)
fn cs_cloud_path(@builtin(local_invocation_index) i: u32) {
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
    let layer = e5_cloud_layer();
    if i < 61u {
        // Face centres, grazing edges and the diagonal leading to a corner.
        let a = radians(3.60 + 0.02*f32(i));
        let ray = vec3f(cos(a),0.,sin(a));
        let eye = vec3f(0.,0.,radius+100.);
        let span = e5_cloud_span(eye,ray,layer);
        let mid = e5_cloud_hit(eye,ray,layer);
        let bottom = body_level(eye+ray*span.x,radius,light.shadow)-radius;
        let centre = body_level(eye+ray*mid,radius,light.shadow)-radius;
        let top = body_level(eye+ray*span.y,radius,light.shadow)-radius;
        let diagonal = normalize(vec3f(1.,1.,tan(a)));
        let corner = e5_cloud_hit(eye,diagonal,layer);
        let height = body_level(eye+diagonal*corner,radius,light.shadow)-radius;
        paths[i] = vec4f(bottom,centre,top,height);
    } else if i == 61u {
        let eye = vec3f(0.,0.,radius+1700.);
        let up = e5_cloud_span(eye,vec3f(0.,0.,1.),layer);
        let down = e5_cloud_span(eye,vec3f(0.,0.,-1.),layer);
        paths[i] = vec4f(up.xy,down.xy);
    } else if i == 62u {
        let air = e5_cloud_air_t(100.,100.,100.,22000.);
        let nearby = e5_cloud_air_t(100.,925.,1750.,1650.);
        paths[i] = vec4f(air.r,nearby.r,nearby.b,e5_cloud_air_t(100.,100.,100.,0.).x);
    } else {
        let eye = vec3f(0.,0.,radius+2100.);
        let ray = vec3f(0.,0.,-1.);
        let down = e5_cloud_span(eye,ray,layer);
        let empty = e5_cloud_span(eye,-ray,layer);
        paths[i] = vec4f(down.xy,e5_cloud_hit(eye,ray,layer),empty.y-empty.x);
    }
}
// Very shallow exits from below a corner. Merely refining the raw box
// exit for four iterations left metres of residual error in both cases.
@compute @workgroup_size(2)
fn cs_cloud_corner(@builtin(local_invocation_index) i: u32) {
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
    let layer = e5_cloud_layer();
    let eye = vec3f(0.,0.,radius+select(800.,1230.,i==1u));
    let a = radians(select(1.565,0.773,i==1u));
    let ray = normalize(vec3f(1.,1.,sqrt(2.)*tan(a)));
    let span = e5_cloud_span(eye,ray,layer);
    let mid = e5_cloud_hit(eye,ray,layer);
    paths[i] = vec4f(body_level(eye+ray*span.x,radius,light.shadow)-radius,
                     body_level(eye+ray*mid,radius,light.shadow)-radius,
                     body_level(eye+ray*span.y,radius,light.shadow)-radius,
                     mid-span.z);
}
// Probe the split before any tonal or temporal operations. A chord may
// straddle the last froxel, start after it, or be hidden by a receiver.
@compute @workgroup_size(1)
fn cs_cloud_split() {
    paths[0] = vec4f(e5_cloud_front(false,64u,2000.,8000.),
                     e5_cloud_front(true,64u,2000.,3500.),
                     e5_cloud_front(false,64u,3600.,3500.),
                     e5_cloud_front(false,0u,2000.,8000.));
    let chord = vec3f(7900.,8300.,8050.);
    paths[1] = vec4f(e5_cloud_clip(chord,vec2f(8000.,8200.)),0.);
    paths[2] = vec4f(e5_cloud_clip(chord,vec2f(8000.,7900.)),0.);
    paths[3] = vec4f(e5_cloud_clip(chord,vec2f(8100.,8400.)),0.);
    let ray = vec3f(0.,0.,1.);
    let near = e5_surface_transmission(ray,20.,8000.);
    let far = e5_surface_transmission(ray,4000.,8000.);
    paths[4] = vec4f(near.r,far.r,far.b,e5_surface_transmission(ray,0.,0.).x);
}

// All six face orientations and all four tangent quadrants. Derive the
// reference from the original E4 basis and its positive camera remainder.
@compute @workgroup_size(64)
fn cs_cloud_phase(@builtin(local_invocation_index) i: u32) {
    let layer = e5_cloud_layer();
    if i < 24u {
        let axis = i % 3u;
        var up = vec3f(0.);
        up[axis] = select(1.,-1.,(i/3u)%2u != 0u);
        let side = select(vec3f(1.,0.,0.),vec3f(0.,0.,1.),axis == 0u);
        let across = cross(side,up);
        let along = cross(up,across);
        let p = up*22230. + along*select(-3170.,3170.,(i/6u)%2u != 0u)
                            + across*select(-1390.,1390.,i >= 12u);
        let seed = universe.reserved_tail[1].w;
        let anchor = select(p,p-floor(p/153600.)*153600.,seed==0u);
        let uv = vec2f(dot(anchor,along),dot(anchor,across))/layer.w
               + vec2f(f32(seed & 65535u),f32(seed>>16u))*0.013;
        paths[i] = vec4f(e5_cloud_projection(p,up,layer,0.,5u).z,e5_cloud_weather(uv,0.,5u),
                         e5_cloud_projection(p,up,layer,0.,3u).z,e5_cloud_weather(uv,0.,3u));
        return;
    }

    // Both sides of the wrap, the blend endpoints and a two-axis crossing.
    let n = i-24u;
    let span = layer.w/16.;
    let seam = array<f32,5>(-153600.,-span,0.,span,153600.)[n%5u];
    let axis = (n/5u)%4u;
    let d = array<vec2f,4>(vec2f(1.,0.),vec2f(0.,1.),vec2f(1.),vec2f(1.,-1.))[axis];
    let p = select(vec2f(3210.),vec2f(seam),abs(d)>vec2f(0.));
    let taps = select(3u,5u,n>=20u);
    let a = e5_cloud_material(p-0.03125*d,-1.,layer,0.,taps);
    let b = e5_cloud_material(p,-1.,layer,0.,taps);
    let c = e5_cloud_material(p+0.03125*d,-1.,layer,0.,taps);
    paths[i] = vec4f(max(abs(a-b),abs(c-b)),abs(c.z-a.z));
}

// Independent unrolled reference for the old x-then-y mix order. Exercise
// all four branch combinations, signs, bases and both weather bandwidths.
@compute @workgroup_size(64)
fn cs_cloud_neighbours(@builtin(local_invocation_index) i: u32) {
    let width = e5_cloud_layer().w;
    let span = width/16.;
    let seam = (vec2u(i) & vec2u(1u,2u)) != vec2u(0u);
    let signs = select(vec2f(1.),vec2f(-1.),(vec2u(i) & vec2u(4u,8u)) != vec2u(0u));
    let basis = vec2f(1.,select(1.,-1.,(i&16u)!=0u));
    let p = select(vec2f(4.5,2.1),vec2f(0.37,0.64),seam)*span*signs;
    let taps = select(3u,5u,(i&32u)!=0u);
    let here = select(p,p+vec2f(153600.),p<vec2f(0.))*basis/width;
    let other = select(p+vec2f(153600.),p,p<vec2f(0.))*basis/width;
    let w = vec2f(1.)-smoothstep(vec2f(-span),vec2f(span),abs(p));
    let a = e5_cloud_weather(here,0.02,taps);
    let b = e5_cloud_weather(vec2f(other.x,here.y),0.02,taps);
    let c = e5_cloud_weather(vec2f(here.x,other.y),0.02,taps);
    let d = e5_cloud_weather(other,0.02,taps);
    let expected = mix(mix(a,b,w.x),mix(c,d,w.x),w.y);
    paths[i] = vec4f(e5_cloud_phase(p,basis,width,0.02,taps),expected,0.,0.);
}
"#;

#[test]
fn cloud_optics_keep_the_sky_colour_and_stellar_transmission_separate() {
    let shader = super::probe::module(&ShaderTarget::baseline(), PROBE);
    let functions = &shader.module.functions;
    for (name, args) in [
        ("e5_clouds", 4),
        ("e5_clouds_before_depth", 5),
        ("e5_cloud_span", 3),
        ("e5_cloud_diffuse", 2),
    ] {
        let (_, f) = functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some(name))
            .unwrap();
        assert_eq!(f.arguments.len(), args);
    }
    let (_, view) = functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("e5_clouds_before_depth"))
        .unwrap();
    for (callee, n) in [
        ("e5_cloud_span", 1),
        ("e5_cloud_sample", 2),
        ("e5_cloud_air_t", 1),
        ("e5_cloud_front_source", 1),
    ] {
        let actual=view.expressions.iter().filter(|(_,expr)| {
            matches!(expr,wgpu::naga::Expression::CallResult(h) if functions[*h].name.as_deref()==Some(callee))
        }).count();
        assert_eq!(actual, n, "unexpected number of {callee} calls");
    }
    let (_, phase) = functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("e5_cloud_phase"))
        .unwrap();
    let weather = phase
        .expressions
        .iter()
        .filter(|(_, expr)| {
            matches!(expr, wgpu::naga::Expression::CallResult(h) if functions[*h].name.as_deref() == Some("e5_cloud_weather"))
        })
        .count();
    assert_eq!(weather, 1, "one weather call site inside the dynamic loop");
}

#[test]
fn the_air_path_assigns_one_cloud_interval_and_recovers_thin_receivers() {
    use wgpu::naga::Expression;
    let library = crate::shader::ShaderLibrary::builtin();
    let check = |name: &str, edges: &[(&str, &str)]| {
        let shader = library.validate(name, &ShaderTarget::baseline()).unwrap();
        let functions = &shader.module.functions;
        for &(caller, expected) in edges {
            let (_, f) = functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(caller))
                .unwrap();
            let called = f
                .expressions
                .iter()
                .any(|(_, expression)| match expression {
                    Expression::CallResult(h) => functions[*h].name.as_deref() == Some(expected),
                    _ => false,
                });
            assert!(called, "{caller} must call {expected}");
        }
    };
    check(
        "voxel/lighting_e5.wgsl",
        &[
            ("sample_air", "e5_surface_air"),
            ("e5_surface_air", "e5_surface_transmission"),
            ("e5_receiver", "e5_cloud_front"),
        ],
    );
    check("atmosphere/aerial.wgsl", &[("air_path", "e5_cloud_front")]);
    check(
        "atmosphere/clouds.wgsl",
        &[("e5_clouds_before_depth", "e5_cloud_clip")],
    );
}

#[test]
fn rounded_shell_paths_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("rounded_shell_paths_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("cloud path adapter failed to start, {error}"),
    };
    let mut scene = UniverseData::default();
    let light = &mut scene.lights[0];
    light.centre_radius = [0., 0., -20580., 20480.];
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 5., 1., 0.];
    light.extinction_top = [0.075, 0.14, 0.30, 8000.];
    scene.reserved_tail[0] = [1600_f32, 1900., 0.54, 2400.].map(f32::to_bits);
    for i in 0..16 {
        let x = 1. - i as f32 / 15.;
        scene.columns[i / 4][i % 4] = x * x;
    }
    let result = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_path", None);
    for (i, sample) in result[..61].iter().enumerate() {
        for (&actual, expected) in sample.iter().zip([1600., 1750., 1900., 1750.]) {
            assert!(
                (actual - expected).abs() <= 1.,
                "grazing index {i}: {sample:?}"
            );
        }
    }
    for (i, expected) in [(61, [0., 200., 0., 100.]), (63, [200., 500., 350., 0.])] {
        for (&actual, wanted) in result[i].iter().zip(expected) {
            assert!(
                (actual - wanted).abs() < 0.1,
                "cloud crossing {i}: {:?}",
                result[i]
            );
        }
    }
    let corners = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_corner", None);
    for sample in &corners[..2] {
        for (&actual, expected) in sample.iter().zip([1600., 1750., 1900., 0.]) {
            assert!((actual - expected).abs() <= 1., "shallow corner {sample:?}");
        }
    }
    let split = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_split", None);
    assert_eq!(split[0], [8000., 0., 0., 0.]);
    assert_eq!(split[1], [8000., 8200., 8050., 0.]);
    assert_eq!(split[2], [0.; 4]);
    assert_eq!(split[3], [8100., 8300., 8200., 0.]);
    let [near, far_red, far_blue, vacuum] = split[4];
    assert!(near < 1. && near > far_red && far_red > far_blue && far_blue > 0. && vacuum == 1.);
    let [far, red, blue, eye] = result[62];
    assert!(
        far > 0. && far < 0.05 && red > blue && blue > 0.6 && red < 1. && eye == 1.,
        "air {:?}",
        result[62]
    );
    let neighbours = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_neighbours", None);
    for (i, &[actual, expected, ..]) in neighbours.iter().enumerate() {
        assert!((actual - expected).abs() < 1e-6, "weather neighbours {i}");
    }
    for seed in [0, 524_287] {
        scene.reserved_tail[1][3] = seed;
        if seed != 0 {
            scene.reserved_tail[0] = [420_f32, 740., 0.94, 2200.].map(f32::to_bits);
        }
        let phases = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_phase", None);
        for &[view, reference, shadow, shadow_reference] in &phases[..24] {
            assert!((view - reference).abs() < 0.0001, "view phase, seed {seed}");
            assert!(
                (shadow - shadow_reference).abs() < 0.0001,
                "shadow phase, seed {seed}"
            );
        }
        if seed == 0 {
            for (i, delta) in phases[24..].iter().enumerate() {
                assert!(
                    delta.iter().all(|d| d.abs() < 0.005),
                    "cloud seam {i}: {delta:?}"
                );
            }
        }
    }
    check_cloud_sky(&gpu, &mut scene);
}

fn check_cloud_sky(gpu: &GpuContext, scene: &mut UniverseData) {
    use std::f32::consts::{FRAC_PI_2, PI};
    scene.exposure_fill[0] = 4.;
    scene.lights[0].sun_angle = [0., 0., 1., 0.];
    scene.lights[0].solar_rgb = [PI; 4];
    scene.lights[0].shine_dir = [1., 0., 0., 0.];
    scene.lights[0].shine_rgb = [FRAC_PI_2; 4];
    for (channel, scale) in [1_f32, 0.5, 0.25].into_iter().enumerate() {
        for i in 0..16 {
            let value = scale * i as f32 / 15.;
            scene.reserved_tail[2 + 4 * channel + i / 4][i % 4] = value.to_bits();
        }
    }
    let rows = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    for (i, scale) in [1_f32, 0.5, 0.25].into_iter().enumerate() {
        assert!((rows[0][i] - 4. * scale).abs() < 1e-5);
        assert!((rows[1][i] - 4. * 6e-9).abs() < 1e-12);
        assert!((rows[2][i] - 2. * 0.8 * scale - 4. * 0.1 * scale).abs() < 1e-5);
        assert!((rows[3][i] - 0.5 * scale).abs() < 1e-5);
        // E4 dusk response with core=0.5 gives mix(0.6, 0.7, 0.375).
        assert!((rows[4][i] - 0.6375 * 4. * 6e-9).abs() < 1e-12);
    }
    // Holding back visible sunlight changes neither the ambient meter nor
    // the moon and night sources. Row 2 has both solar and reflected flux.
    scene.reserved_header[0][0] = 0.75f32.to_bits();
    let held = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    for (i, scale) in [1_f32, 0.5, 0.25].into_iter().enumerate() {
        assert!((held[0][i] - scale).abs() < 1e-5);
        assert!((held[2][i] - 2. * 0.8 * scale - 0.1 * scale).abs() < 1e-5);
    }
    for i in [1, 3, 4] {
        assert_eq!(held[i], rows[i]);
    }
    scene.reserved_header[0][0] = 0;
    scene.lights[0].sun_angle = [0.979_795_9, 0., -0.2, 0.];
    scene.lights[0].shine_rgb = [0.; 4];
    let shadow = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    assert!(shadow[5][..3].iter().all(|&v| (0.0..1e-5).contains(&v)));
    assert_eq!(shadow[6], [1.; 4]);
    assert_eq!(shadow[7], [0., 0., 0., 1.]);
    scene.lights[0].shine_dir = [0., 0., 1., 0.];
    scene.lights[0].shine_rgb = [FRAC_PI_2; 4];
    let moon = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    // Solar fraction 0.4, reflected fraction 0.5 in the same flux units.
    for &v in &moon[5][..3] {
        assert!((v - 0.5 / 0.9).abs() < 1e-5);
    }
    scene.lights[0].sun_angle = [0., 0., -1., 0.];
    let night = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    assert_eq!(night[5], [1.; 4]);
}

#[test]
fn dusk_cloud_foreground_tracks_the_solar_shadow_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(
                "dusk_cloud_foreground_tracks_the_solar_shadow_under_the_gpu_lock",
                &error,
            );
            return;
        }
        Err(error) => panic!("dusk cloud adapter failed to start, {error}"),
    };
    let mut scene = UniverseData::default();
    let light = &mut scene.lights[0];
    light.centre_radius = [0., 0., -20490., 20480.];
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 20480. * 0.00254, 20480. * 0.00366, 0.];
    light.extinction_top = [0.075, 0.14, 0.30, 8000.];
    // Elevation -4 degrees, azimuth 32 degrees from +X on the +Z face.
    light.sun_angle = [0.845_982_3, 0.528_628_4, -0.069_756_47, 0.];
    light.solar_rgb = [1.; 4];
    scene.reserved_tail[0] = [1600_f32, 1900., 0.54, 2400.].map(f32::to_bits);
    scene.reserved_tail[2..14].fill([1_f32.to_bits(); 4]);
    let paths = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_dusk", None);
    for (i, &[forward, reverse, reference, x]) in paths.iter().enumerate() {
        for value in [forward, reverse] {
            assert!(
                (value - reference).abs() < 0.001,
                "dusk ray {i} to x={x}: {value} vs {reference}"
            );
        }
    }
}

// The density field in a froxel and in a resolved sight line has the same
// 15% smoothstep shoulders. Only the two weather values are quadrature taps.
const ENVELOPE: &str = r#"
#include "atmosphere/clouds.wgsl"
@group(0) @binding(1) var<storage, read_write> measured: array<vec4f,64>;

@compute @workgroup_size(64)
fn cs_envelope_chord(@builtin(local_invocation_index) id: u32) {
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
    var layer = e5_cloud_layer();
    let i = id % 32u;
    var origin = vec3f(0.,0.,radius+100.);
    var ray = vec3f(0.,0.,1.);
    var limits = vec2f(0.,1e10);
    if i < 24u {
        // The chord exits first on the side face, then on the original
        // face. Include the rounded grazing band where the slope changes.
        let angle = radians(3.55+f32(i)*0.04);
        ray = vec3f(cos(angle),0.,sin(angle));
    } else if i < 26u {
        origin.z = radius + select(800.,1230.,i==25u);
        let angle = radians(select(1.565,0.773,i==25u));
        ray = normalize(vec3f(1.,1.,sqrt(2.)*tan(angle)));
    } else if i < 28u {
        limits = select(vec2f(1515.,1690.),vec2f(1510.,1520.),i==27u);
    } else {
        // A truly horizontal ray, first on the lower boundary, then
        // inside either shoulder or the plateau, on a planar level set.
        layer.x = 420.;
        layer.y = 740.;
        origin.z = radius + vec4f(420.,444.,580.,716.)[i-28u];
        ray = vec3f(1.,0.,0.);
        limits = vec2f(0.,80.);
    }
    let cut = e5_cloud_clip(e5_cloud_span(origin,ray,layer),limits);
    if cut.y <= cut.x { measured[id] = vec4f(-1.); return; }
    let length_m = cut.y-cut.x;
    let back = id >= 32u;
    let start = origin+select(cut.x,cut.y,back)*ray;
    let step = ray * select(length_m,-length_m,back);
    let at = e5_cloud_sample(start+0.25*step,layer,0.);
    let bt = e5_cloud_sample(start+0.75*step,layer,0.);
    let approx = e5_cloud_envelope(start,step,layer,vec2f(at.height,bt.height));
    var reference = vec2f(0.);
    for (var k = 0u; k<1024u; k++) {
        let local = start + step*((f32(k)+0.5)/1024.);
        let h = (body_level(local,radius,light.shadow)-radius-layer.x)/(layer.y-layer.x);
        reference[k/512u] += smoothstep(0.,0.15,min(h,1.-h))/512.;
    }
    measured[id] = vec4f(approx,reference);
}

// Uniform weather removes the noise field. Read the actual view path's
// alpha at a full crossing, clipped halves, and two short edge intervals.
@compute @workgroup_size(1)
fn cs_envelope_alpha() {
    var camera: Frame;
    camera.raster.z = 935.;
    let ray = vec3f(0.,0.,1.);
    let s = vec3f(0.);
    let full = e5_clouds(camera,ray,0.,s);
    let a = e5_clouds_before_depth(camera,ray,0.,vec2f(0.,1650.),s);
    let b = e5_clouds_before_depth(camera,ray,0.,vec2f(1650.,2500.),s);
    let bottom = e5_clouds_before_depth(camera,ray,0.,vec2f(1500.,1515.),s);
    let top = e5_clouds_before_depth(camera,ray,0.,vec2f(1785.,1800.),s);
    measured[0] = vec4f(full.a,a.a,b.a,a.a+(1.-a.a)*b.a);
    measured[1] = vec4f(bottom.a,top.a,full.r,1.);
}
"#;

#[test]
fn cloud_envelope_is_integrated_on_the_view_path_without_more_weather_samples() {
    use wgpu::naga::Expression;
    let shader = super::probe::module(&ShaderTarget::baseline(), ENVELOPE);
    let functions = &shader.module.functions;
    let (_, view) = functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("e5_clouds_before_depth"))
        .unwrap();
    for (name, count) in [("e5_cloud_sample", 2), ("e5_cloud_envelope", 1)] {
        let calls = view.expressions.iter().filter(|(_, e)| {
            matches!(e, Expression::CallResult(h) if functions[*h].name.as_deref() == Some(name))
        }).count();
        assert_eq!(calls, count, "{name}");
    }
}

#[test]
fn cloud_envelope_on_real_chords_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("cloud_envelope_on_real_chords_under_the_gpu_lock", &error);
            return;
        }
        Err(error) => panic!("cloud integration adapter failed to start, {error}"),
    };
    let mut scene = UniverseData {
        exposure_fill: [1., 0., 100., 0.],
        ..Default::default()
    };
    let light = &mut scene.lights[0];
    light.centre_radius = [0., 0., -20580., 20480.];
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 5., 1., 0.];
    light.sun_angle = [0., 0., 1., 0.005];
    scene.reserved_tail[0] = [1600_f32, 1900., 1., 2400.].map(f32::to_bits);
    let paths = super::probe::read(&gpu, &scene, ENVELOPE, "cs_envelope_chord", None);
    for (i, &[a, b, dense_a, dense_b]) in paths.iter().enumerate() {
        let tol = if i % 32 < 26 { 0.03 } else { 0.001 };
        for (estimate, reference) in [(a, dense_a), (b, dense_b)] {
            assert!((0. ..=1.).contains(&estimate));
            assert!(
                (estimate - reference).abs() < tol,
                "chord {i}: {:?}",
                paths[i]
            );
        }
        if i >= 32 {
            assert!((a - paths[i - 32][1]).abs() < 0.001, "reverse {i}");
            assert!((b - paths[i - 32][0]).abs() < 0.001, "reverse {i}");
        }
    }
    let alpha = super::probe::read(&gpu, &scene, ENVELOPE, "cs_envelope_alpha", None);
    // Each smoothstep shoulder contributes half of its thickness.
    let full = 1. - cp_core::det::exp(-3. * 0.85);
    let half = 1. - cp_core::det::exp(-1.5 * 0.85);
    let t = 1. / 3.;
    let edge = 1. - cp_core::det::exp(-3. * 0.15 * t * t * t * (1. - 0.5 * t));
    for (got, want) in alpha[0].into_iter().zip([full, half, half, full]) {
        assert!((f64::from(got) - want).abs() < 1e-4, "{alpha:?}");
    }
    for &got in &alpha[1][..2] {
        assert!((f64::from(got) - edge).abs() < 1e-4, "{alpha:?}");
    }
}
