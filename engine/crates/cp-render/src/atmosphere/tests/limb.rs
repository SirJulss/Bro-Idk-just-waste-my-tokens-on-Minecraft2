//! Paired exterior integrals with the Home density profile and view 17 eye.
//! The fixed test sun isolates the rapid change of optical depth across the
//! rounded edge. These are quadrature checks, independent of the G1 masks.
use super::{home, probe};
use crate::{
    bodies::UniverseData,
    gpu::{GpuContext, GpuError, GpuOptions},
    shader::ShaderTarget,
};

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
