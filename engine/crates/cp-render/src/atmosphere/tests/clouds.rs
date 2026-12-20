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
    // The legacy palette cannot reach the layer. The dense core on the dark side receives only
    // physical airglow.
    let sun = vec3f(0.,0.,1.);
    let tap = E5CloudTap(-sun,0.5,1.,0.5,0.5);
    paths[4] = vec4f(e5_cloud_light(vec3f(0.),sun,-sun,tap,0.,vec3f(0.)),1.);
    let eye = vec3f(0.,0.,20580.);
    let end = eye + vec3f(0.,0.,1650.);
    // At -sin(e)=0.2 the entire foreground is in the body's shadow.
    // Move the column to the sunrise edge for a lit control.
    let edge = vec3f(20300.,0.,0.);
    paths[5] = vec4f(e5_cloud_front_source(eye,end,sun,vec3f(1.)),1.);
    paths[6] = vec4f(e5_cloud_front_source(eye+edge,end+edge,sun,vec3f(1.)),1.);
    paths[7] = vec4f(e5_cloud_front_source(eye,end,sun,vec3f(0.)),1.);
}

// A ray to the edge of the +Z face from mid-layer. On either side of the
// silhouette the same near column stands in front of two different receivers.
@compute @workgroup_size(1)
fn cs_cloud_live() {
    let eye = -universe.lights[0].centre_radius.xyz;
    let r = universe.lights[0].centre_radius.w;
    let ray = normalize(vec3f(r,0.,r-eye.z));
    let sky = vec3f(0.2,0.4,0.8)*universe.exposure_fill.x;
    let optics = vec4f(0.,0.,0.,935.);
    paths[0] = e5_clouds(optics,ray,0.,sky);
    paths[1] = e5_clouds_before_depth(optics,ray,0.,vec2f(0.,20000.),sky);
    let angle = radians(1.25);
    paths[2] = vec4f(e5_cloud_white(),e5_cloud_horizon(eye,ray,r),
                     e5_cloud_horizon(eye,vec3f(cos(angle),0.,sin(angle)),r),
                     e5_cloud_horizon(eye,vec3f(cos(2.*angle),0.,sin(2.*angle)),r));
    let up = vec3f(0.,0.,1.);
    paths[3] = vec4f(e5_cloud_silver(up,0.).x,
                     e5_cloud_silver(vec3f(sin(radians(12.)),0.,cos(radians(12.))),0.).x,
                     e5_cloud_silver(vec3f(0.6,0.,0.8),0.).x,e5_cloud_silver(up,1.).x);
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

// The field lives in space. X is its largest step across the turn from one face to the next, in
// points half a metre apart, Y the same over a flat face. Z is the share of the sky under cloud,
// W the mean weather.
fn even(p:vec3f) -> f32 {
    let layer = e5_cloud_layer();
    let weather = e5_weather_here();
    return e5_cloud_weather(p,layer,weather,e5_weather_region(p,weather,layer.z>=0.9),0.,5u).x;
}

@compute @workgroup_size(64)
fn cs_cloud_field(@builtin(local_invocation_index) i: u32) {
    let layer = e5_cloud_layer();
    let level = universe.lights[0].centre_radius.w+0.5*(layer.x+layer.y);
    var turn = 0.;
    var flat = 0.;
    var cover = 0.;
    var mean = 0.;
    for (var k = 0u; k<256u; k++) {
        let n = i*256u+k;
        let along = f32(n)*97.-level;
        let a = vec3f(level-1.,along,level);
        let b = vec3f(level,along,level-1.);
        turn = max(turn,abs(even(a)-even(b)));
        let c = vec3f(0.31*along,along,level);
        flat = max(flat,abs(even(c)-even(c+vec3f(1.,1.,0.))));
        let d = vec3f(fract(f32(n)*0.7548776662)-0.5,fract(f32(n)*0.5698402910)-0.5,0.)*2.*level+vec3f(0.,0.,level);
        cover += e5_cloud_cover(d,layer,0.,5u)/256.;
        mean += even(d)/256.;
    }
    paths[i] = vec4f(turn,flat,cover,mean);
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
    for (seed, layer, share) in [
        // Heimat's row keeps E4's convention: 0.54 is the clear share, less the thin edges.
        (0, [1600_f32, 1900., 0.54, 2400.], 0.15..0.40),
        (524_287, [420., 740., 0.94, 2200.], 0.88..0.98),
        (1103, [1150., 1750., 0.64, 3300.], 0.45..0.75),
    ] {
        scene.reserved_tail[1][3] = seed;
        scene.reserved_tail[0] = layer.map(f32::to_bits);
        let field = super::probe::read(&gpu, &scene, PROBE, "cs_cloud_field", None);
        let mut sum = [0.; 2];
        for &[turn, flat, cover, weather] in &field {
            assert!(turn < 0.02 && flat < 0.02, "seed {seed}: {turn} {flat}");
            sum[0] += cover / 64.;
            sum[1] += weather / 64.;
        }
        assert!(share.contains(&sum[0]), "seed {seed}: cover {}", sum[0]);
        assert!((sum[1] - 0.5).abs() < 0.03, "seed {seed}: mean {}", sum[1]);
    }
    scene.reserved_tail[1][3] = 0;
    scene.reserved_tail[0] = [1600_f32, 1900., 0.54, 2400.].map(f32::to_bits);
    check_cloud_sky(&gpu, &mut scene);
}

fn sky_moon(scene: &mut UniverseData, direction: [f32; 3], flux: f32) {
    let [x, y, z] = direction;
    scene.reserved_header[1] = [x, y, z, 0.].map(f32::to_bits);
    scene.reserved_header[2] = [flux; 4].map(f32::to_bits);
}

#[test]
fn live_cloud_horizon_exposure_and_lining_under_the_gpu_lock() {
    crate::gpu::testing::init_logging();
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("live_cloud_horizon", &error);
            return;
        }
        Err(error) => panic!("cloud adapter failed to start, {error}"),
    };
    let mut scene = UniverseData {
        exposure_fill: [1., 0., 1750., 0.],
        ..Default::default()
    };
    let light = &mut scene.lights[0];
    light.centre_radius = [0., 0., -22230., 20480.];
    light.rotation = [0., 0., 0., 1.];
    light.shadow.outer_shape = [240., 1024., 6656., 2560.];
    light.shadow.inner_slab = [12800., 5., 1., 0.];
    light.sun_angle = [0., 0., 1., 0.005];
    light.solar_rgb = [4.; 4];
    scene.air.up_column = [0., 0., 1., 0.];
    scene.reserved_tail[0] = [1600_f32, 1900., 0.54, 2400.].map(f32::to_bits);
    scene.reserved_tail[1] = [1_f32, 1., 1., 0.].map(f32::to_bits);
    sky_moon(&mut scene, [0., 0., 1.], 0.1);
    let read = |s: &UniverseData| super::probe::read(&gpu, s, PROBE, "cs_cloud_live", None);
    let fixed = read(&scene);
    assert!((fixed[2][0] - 0.95).abs() < 1e-6);
    scene.reserved_header[5][3] = 1;
    scene.reserved_tail[14][0] = super::Weather::fit(20480., 1750., 2400., 0.3, [1.; 3], 2).word();
    let day = read(&scene);
    assert_eq!(day[0], day[1]);
    assert!(day[0][3] > 0.999);
    let [white, rim, half, high] = day[2];
    assert!((white - std::f32::consts::FRAC_1_PI).abs() < 1e-6);
    assert!(rim > 0.999 && (half - 0.5).abs() < 0.001 && high < 1e-5);
    assert_eq!(day[3], [0.; 4]);
    scene.exposure_fill[0] = 8.;
    let bright = read(&scene);
    for (a, b) in day[0][..3].iter().zip(bright[0]) {
        assert!(*a > 0. && (8. * a - b).abs() < 1e-4);
    }
    scene.lights[0].sun_angle[2] = -1.;
    let [centre, side, far, core] = read(&scene)[3];
    assert!(centre > side && side > 0. && far == 0. && core == 0.);
}

fn check_cloud_sky(gpu: &GpuContext, scene: &mut UniverseData) {
    use std::f32::consts::{FRAC_PI_2, PI};
    // A white layer. Its light takes the colour of the row.
    let one = 1_f32.to_bits();
    scene.reserved_tail[1] = [one, one, one, 0];
    scene.exposure_fill[0] = 4.;
    scene.lights[0].sun_angle = [0., 0., 1., 0.];
    scene.lights[0].solar_rgb = [PI; 4];
    // The brightest reflector is a planet. Only the moon may light a cloud.
    scene.lights[0].shine_dir = [0., 0., 1., 0.];
    scene.lights[0].shine_rgb = [100.; 4];
    sky_moon(scene, [1., 0., 0.], FRAC_PI_2);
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
        // Half way up the layer the sky's share is 0.875. The ground is black here.
        assert!((rows[4][i] - 0.875 * 4. * 6e-9).abs() < 1e-12);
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
    // The end of twilight acts on the same solar terms and combines with it.
    scene.reserved_header[0][1] = 1f32.to_bits();
    let dark = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    for (i, scale) in [1_f32, 0.5, 0.25].into_iter().enumerate() {
        assert!((dark[0][i] - 4. * 6e-9).abs() < 1e-12);
        assert!((dark[2][i] - 2. * 0.8 * scale).abs() < 1e-5);
    }
    scene.reserved_header[0][1] = 0;
    scene.reserved_header[0][0] = 0;
    scene.lights[0].sun_angle = [0.979_795_9, 0., -0.2, 0.];
    sky_moon(scene, [1., 0., 0.], 0.);
    let shadow = super::probe::read(gpu, scene, PROBE, "cs_cloud_sky", None);
    assert!(shadow[5][..3].iter().all(|&v| (0.0..1e-5).contains(&v)));
    assert_eq!(shadow[6], [1.; 4]);
    assert_eq!(shadow[7], [0., 0., 0., 1.]);
    sky_moon(scene, [0., 0., 1.], FRAC_PI_2);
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
    let at = e5_cloud_sample(start+0.25*step,layer,e5_weather_here(),0.,0.);
    let bt = e5_cloud_sample(start+0.75*step,layer,e5_weather_here(),0.,0.);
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
    let camera = vec4f(0.,0.,0.,935.);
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
