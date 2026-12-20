#include "atmosphere/medium.wgsl"
#include "atmosphere/lookup.wgsl"
#include "atmosphere/clouds.wgsl"
#include "voxel/light_frame.wgsl"

@group(0) @binding(6) var air_sky_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var air_tables_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var air_moon: texture_2d<f32>;
@group(0) @binding(10) var air_moon_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(0) var<uniform> air_camera: Frame;
@group(0) @binding(1) var<uniform> air_light: LightFrame;
// The clouds as a sea mirrors them, over the directions of the sky view: premultiplied
// pre-exposed light and the layer's transmission.
@group(0) @binding(11) var air_mirror_out: texture_storage_2d<rgba16float, write>;

// Column above the shadow of a finite face. As in Medium::lit_column,
// average the centre-to-edge distance over azimuth, using the shrunken
// E4 occluder. rayleigh.w is the body's half edge in metres, zero for
// the reference plane. Use the true angle even below the air-mass clamp.
fn air_lit_column(sine: f32) -> f32 {
    if sine >= 0. { return 1.; }
    let radius = air_medium.rayleigh.w;
    if radius <= 0. || sine <= -1. { return 0.; }
    let slab = 0.00254 * radius;
    let edge = 1.1221997046783603 * (radius-slab);
    let height = edge * (-sine) / sqrt(1.-sine*sine) - slab;
    return universe_column(height,air_medium.profile.x);
}

// Static tables in unit incident irradiance. Horizontal homogeneity of a
// face reduces each path to remaining vertical column times the air mass.
// Directional integration retains the phase of the first scattering event.
// The higher orders use the isotropic response mean(L1)/(1 - mean(F)).
fn air_tabulate(altitude: f32, sun_height: f32, irradiance: bool) -> vec3f {
    let twilight = sun_height < 0.;
    if twilight && !irradiance && sun_height <= -air_twilight_span() { return vec3f(0.); }
    let fraction = universe_column(altitude,air_medium.profile.x);
    let lit = air_lit_column(sun_height);
    if twilight && lit <= 0. { return vec3f(0.); }
    let first = min(fraction,lit);
    // Keep the 64 x 16 irradiance field identical to Medium::sky_flux.
    // Its twilight meter integrates the first scattering of the upper sky.
    // The independent 32 x 32 source sees both incident hemispheres.
    let meter = twilight && irradiance;
    let tau = air_medium.extinction.rgb * air_medium.extinction.w;
    let scatter = (air_medium.rayleigh.rgb + air_medium.mie.rgb) * air_medium.extinction.w;
    let sun_mass = universe_air_mass(degrees(asin(clamp(sun_height,-1.,1.))));
    var mean_l = vec3f(0.);
    var mean_f = vec3f(0.);
    var sky_l = vec3f(0.);
    var sky_f = vec3f(0.);
    for (var i = 0u; i < 32u; i++) {
        let y = (f32(i)+0.5)/16. - 1.;
        if meter && y < 0. { continue; }
        let direction_dot = y*sun_height + cos(2.39996323*f32(i))
                          * sqrt(max(0.,(1.-y*y)*(1.-sun_height*sun_height)));
        let coefficients = air_source(air_phase(direction_dot),1.,0.) * air_medium.extinction.w;
        // A ray looking up crosses the shaded foreground first. A ray
        // looking down can see the illuminated layer above the shadow,
        // even at the top of the atmosphere where fraction is zero.
        let destination = select(lit,0.,y>0.);
        let distance = abs(destination-first) / abs(y);
        if twilight && !irradiance {
            // Optical depth is affine along the illuminated interval.
            // Integrate from its brighter end to keep both exponentials
            // bounded even where the solar and viewing slopes cancel.
            let front = (fraction-first) / abs(y);
            let near = min(first*sun_mass,destination*sun_mass+distance);
            let rate = tau * abs(1.-y*sun_mass);
            let weight = air_integral(rate,distance,exp(-rate*distance));
            mean_l += coefficients * exp(-tau*(front+near)) * weight;
            // Higher orders propagate through the entire medium, including
            // gas in the planet's shadow. Only L1 needs a direct solar beam.
            let path = abs(select(1.,0.,y>0.)-fraction) / abs(y);
            mean_f += scatter * air_integral(tau,path,exp(-tau*path));
            continue;
        }
        let ds = distance / 8.;
        let trans = exp(-tau*ds);
        let weight = air_integral(tau,ds,trans);
        // The unlit foreground attenuates the exposed column behind it.
        var remain = exp(-tau*((fraction-first)/abs(y)));
        var l = vec3f(0.);
        for (var j = 0u; j < 8u; j++) {
            let column = mix(first,destination,(f32(j)+0.5)/8.);
            let beam = exp(-tau*(column*sun_mass));
            l += remain * beam * coefficients * weight;
            remain *= trans;
        }
        sky_l += l * max(y,0.);
        if meter { continue; }
        let response = scatter * air_integral(tau,distance,remain);
        mean_l += l;
        mean_f += response;
        sky_f += response * max(y,0.);
    }
    let multiple = mean_l / max(vec3f(32.)-mean_f, vec3f(1e-4));
    let flux = (sky_l + multiple*sky_f)*(12.566370614359172/32.);
    return select(multiple,flux,irradiance);
}

// Upper left 32 x 32 multiple scattering. Lower 64 x 16 sky irradiance.
// The renderer dispatches this only when the optical profile changes.
@compute @workgroup_size(8,8,1)
fn cs_tables(@builtin(global_invocation_id) id: vec3u) {
    let irradiance = id.y >= 32u;
    if id.x >= 64u || id.y >= 48u || (!irradiance && id.x >= 32u) { return; }
    var value = vec3f(0.);
    if air_medium.profile.x > 0. {
        let uv = select(vec2f(id.xy)/31.,(vec2f(id.xy)-vec2f(0,32))/vec2f(63,15),irradiance);
        var sine = 2.*uv.y-1.;
        if !irradiance && sine<0. { sine *= air_twilight_span(); }
        value = air_tabulate(uv.x*air_medium.profile.x,sine,irradiance);
    }
    textureStore(air_tables_out,vec2i(id.xy),vec4f(min(value,vec3f(60000.)),1.));
}

// The two tables share directions. Daylight does no lunar integration and
// never reads a previous night's texture. RGB is pre-exposed before f16.
@compute @workgroup_size(8,8,1)
fn cs_moon(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(air_moon_out);
    if any(id.xy >= size) || !air_active() || !air_moon_up() { return; }
    let uv = (vec2f(id.xy)+vec2f(0.5))/vec2f(size);
    let ray = atmosphere_sky_ray(uv, universe.air.up_column.xyz);
    let result = air_march(ray,air_bounds(ray,1e15),32u,true,false,AirSources(false,true));
    textureStore(air_moon_out,vec2i(id.xy),vec4f(air_pre_expose(result.scatter),0.));
}

// A night sky texel can straddle the last sunlit sliver at the top of
// the atmosphere. Sampling only its centre then moves a bright edge by
// a whole row or column as the body turns. Estimate the texel's radius in
// level-set metres where the centre ray leaves the body's solar shadow.
fn air_shadow_footprint(ray: vec3f, uv: vec2f, size: vec2f, far: f32) -> f32 {
    let up = universe.air.up_column.xyz;
    let top = air_medium.profile.x;
    if uv.y >= 0.5 || universe.exposure_fill.z >= top || dot(up,universe.lights[0].sun_angle.xyz) >= 0. {
        return 0.;
    }
    let exit = air_sun_split(ray,far);
    if exit <= 0. || exit >= far { return 0.; }
    let cr = universe.lights[0].centre_radius;
    let local = body_unrotate(universe.lights[0].rotation,exit*ray-cr.xyz);
    let surface = body_level_gradient(local,cr.w,universe.lights[0].shadow);
    // Half a texel in azimuth and signed quadratic elevation (§6.2).
    let sine = dot(ray,up);
    let angle = 3.14159265*length(vec2f(sqrt(max(0.,1.-sine*sine)),1.-2.*uv.y)/size);
    let radius = max(1e-5,exit*angle*length(surface.xyz));
    // Contract the filter continuously to the centre outside the crossing.
    return 1.-smoothstep(radius,2.*radius,abs(surface.w-cr.w-top));
}

@compute @workgroup_size(8,8,1)
fn cs_sky(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(air_sky_out);
    if any(id.xy >= size) { return; }
    var result = air_vacuum();
    if air_active() {
        let uv = (vec2f(id.xy)+vec2f(0.5))/vec2f(size);
        let centre = atmosphere_sky_ray(uv, universe.air.up_column.xyz);
        let bounds = air_bounds(centre,1e15);
        let span = air_shadow_footprint(centre,uv,vec2f(size),bounds.y);
        let taps = select(1u,4u,span>0.);
        // At dusk a low ray crosses the planet's shadow and the lit air behind it in long steps.
        // With 32 of them the rows of the table differ, and the sky shows level stripes.
        let sunk = dot(universe.air.up_column.xyz,universe.lights[0].sun_angle.xyz);
        // Near an edge every ray ends at the top of the air (air_ceiling), not at the box around
        // it. Fewer steps cover the shorter way.
        let steps = select(select(32u,24u,e5_eye_between()),96u,sunk<0. && sunk>-air_twilight_span() && abs(uv.y-0.45)<0.15);
        // Two-point Gauss quadrature per axis. Each direction keeps the
        // full 32 steps and its own shadow interval. Average in linear light.
        var scatter = vec3f(0.);
        var transmission = vec3f(0.);
        for (var i = 0u; i < taps; i++) {
            var ray = centre;
            var interval = bounds;
            if taps > 1u {
                let side = select(vec2f(-1.),vec2f(1.),(vec2u(i)&vec2u(1,2))!=vec2u(0));
                let offset = side*(0.288675135*span)/vec2f(size);
                ray = atmosphere_sky_ray(uv+offset,universe.air.up_column.xyz);
                interval = air_bounds(ray,1e15);
            }
            let path = air_march(ray,interval,steps,true,false,AirSources(true,false));
            scatter += path.scatter;
            transmission += path.transmission;
        }
        result.scatter = scatter/f32(taps);
        result.transmission = transmission/f32(taps);
    }
    let opacity_left = dot(result.transmission,vec3f(0.2126,0.7152,0.0722));
    var rgb = air_pre_expose(result.scatter);
    if air_active() && air_moon_up() {
        rgb = min(vec3f(60000.),rgb + textureLoad(air_moon,vec2i(id.xy),0).rgb);
    }
    textureStore(air_sky_out,vec2i(id.xy),vec4f(rgb,opacity_left));
    if air_light.features.y != 0u && e5_clouds_visible() {
        let up = universe.air.up_column.xyz;
        let ray = atmosphere_sky_ray((vec2f(id.xy)+vec2f(0.5))/vec2f(size),up);
        // On a level sea the mirrored ray climbs as steeply as the view falls.
        let grazing = 1.-smoothstep(SEA_GRAZING.x,SEA_GRAZING.y,abs(dot(ray,atmosphere_up(up))));
        let cloud = e5_clouds(vec4f(air_camera.sun_color.rgb,air_camera.raster.z),ray,RIPPLE_RMS+SEA_SMEAR*grazing,rgb);
        textureStore(air_mirror_out,vec2i(id.xy),vec4f(e5_cloud_store(cloud.rgb*cloud.a),1.-cloud.a));
    }
}
