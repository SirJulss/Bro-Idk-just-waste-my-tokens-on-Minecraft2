#include "voxel/common.wgsl"
#include "voxel/light_frame.wgsl"
#include "voxel/shadow_sample.wgsl"
#include "atmosphere/medium.wgsl"
#include "atmosphere/clouds.wgsl"

struct FroxelHistory {
    previous_clip: mat4x4f,
    eye_delta: vec4f,
}

@group(0) @binding(0) var<uniform> air_camera: Frame;
@group(0) @binding(1) var<uniform> air_light: LightFrame;
@group(0) @binding(3) var air_depth: texture_depth_2d;
// The previous volume during integration and the new one during reconstruction.
@group(0) @binding(8) var froxel_source: texture_3d<u32>;
@group(0) @binding(10) var<uniform> froxel_history: FroxelHistory;
@group(0) @binding(11) var froxel_out: texture_storage_3d<rgba16uint,write>;
@group(0) @binding(12) var<uniform> air_shadows: ShadowFrame;
@group(0) @binding(13) var air_maps: texture_depth_2d_array;
@group(0) @binding(14) var air_foliage: texture_2d_array<f32>;

// Eight bytes per cell. Physical RGBE (independent of pre-exposure) plus
// two half-floats: density integral in km and height-fog optical depth.
// The two scalar columns reconstruct all three transmission channels.
struct Froxel {
    scatter: vec3f,
    columns: vec2f,
}

fn air_pack(value: Froxel) -> vec4u {
    let rgb = max(value.scatter,vec3f(0.));
    let peak = max(rgb.x,max(rgb.y,rgb.z));
    let e = clamp(ceil(log2(max(peak,1e-35))),-120.,120.);
    let mantissa = vec3u(round(saturate(rgb * exp2(-e))*255.));
    let columns = pack2x16float(value.columns * vec2f(0.001,1.));
    return vec4u(mantissa.x | (mantissa.y<<8u), mantissa.z | (u32(e+128.)<<8u),
                 columns & 65535u, columns>>16u);
}

fn air_unpack(raw: vec4u) -> Froxel {
    let scale = exp2(f32(raw.y>>8u)-128.)/255.;
    let rgb = vec3f(vec3u(raw.x & 255u,raw.x>>8u,raw.y & 255u))*scale;
    return Froxel(rgb,unpack2x16float(raw.z | (raw.w<<16u)) * vec2f(1000.,1.));
}

fn air_reconstruct(uv: vec2f, distance: f32) -> Froxel {
    let size = textureDimensions(froxel_source);
    let slice = log2(1. + min(distance,8000.)*(255./8000.)) * 0.125;
    // Values are stored at the far boundaries of the logarithmic slices.
    // The omitted z=-1 plane at the eye is exactly zero in both quantities.
    let p = vec3f(uv,slice)*vec3f(size) - vec3f(0.5,0.5,1.);
    let i = vec3i(floor(p));
    let f = fract(p);
    var result = Froxel(vec3f(0.),vec2f(0.));
    for (var k = 0u; k < 8u; k++) {
        let offset = vec3i(i32(k&1u),i32((k>>1u)&1u),i32(k>>2u));
        if i.z + offset.z < 0 { continue; }
        let tap = clamp(i+offset,vec3i(0),vec3i(size)-vec3i(1));
        let factors = select(vec3f(1.)-f,f,offset==vec3i(1));
        let weight = factors.x*factors.y*factors.z;
        let v = air_unpack(textureLoad(froxel_source,tap,0));
        result.scatter += v.scatter * weight;
        result.columns += v.columns * weight;
    }
    return result;
}

fn air_froxel_transport(uv: vec2f, distance: f32) -> AirRay {
    let v = air_reconstruct(uv,distance);
    let loss = air_medium.extinction.rgb * v.columns.x + vec3f(v.columns.y);
    return AirRay(v.scatter,exp(-loss),v.columns);
}

fn air_reproject(position: vec3f, value: Froxel) -> Froxel {
    let delta = froxel_history.eye_delta;
    if delta.w == 0. { return value; }
    let previous = position + delta.xyz;
    let clip = froxel_history.previous_clip * vec4f(previous,1.);
    let metres = length(previous);
    if clip.w <= 0. || any(abs(clip.xy)>vec2f(clip.w)) || metres > 8000. { return value; }
    let uv = clip.xy / clip.w * vec2f(0.5,-0.5) + vec2f(0.5);
    let old = air_reconstruct(uv,metres);
    // A reprojected endpoint can still represent a different length of air.
    // Suppress that history continuously, especially in the nearest cells.
    let distance_weight = saturate(1. - 4. * length(delta.xyz)/max(metres,1.));
    let relative = abs(old.columns - value.columns) / max(vec2f(0.5,0.001),value.columns);
    let weight = 0.8 * distance_weight * saturate(1. - 3. * max(relative.x,relative.y));
    let limited = clamp(old.scatter,0.5*value.scatter,1.5*value.scatter);
    return Froxel(mix(value.scatter,limited,weight), mix(value.columns,old.columns,weight));
}

// One depth tap per sample. A surface PCSS kernel would bias a volumetric
// receiver. Spatial integration and temporal reprojection filter the shafts.
fn air_shafts(p: vec3f, up: vec3f) -> vec2f {
    if air_shadows.control.x == 0u || dot(p,p) > 384.*384. { return vec2f(1.); }
    let index = e5_shadow_layer(
        vec4f(air_shadows.layers[0].metrics.y,air_shadows.layers[1].metrics.y,
              air_shadows.layers[2].metrics.y,air_shadows.layers[3].metrics.y),
        air_shadows.layers[4].metrics.y,air_shadows.control.x,p);
    if index == air_shadows.control.x { return vec2f(1.); }
    let cascade = air_shadows.layers[index];
    let clip = cascade.matrix * vec4f(p,1.);
    let uv = clip.xy*vec2f(0.5,-0.5)+vec2f(0.5);
    if any(uv < vec2f(0.)) || any(uv >= vec2f(1.)) || clip.z < 0. || clip.z > 1. {
        return vec2f(1.);
    }
    let tap = vec2i(uv*vec2f(textureDimensions(air_maps)));
    let depth = textureLoad(air_maps,tap,i32(index),0);
    if depth <= clip.z + 0.35*cascade.metrics.z/cascade.metrics.w { return vec2f(1.); }
    let leaf = textureLoad(air_foliage,tap,i32(index),0).r > 0.5;
    let t = select(0.,e5_foliage_visibility(dot(up,air_shadows.source.xyz)),leaf);
    let source = dot(air_shadows.source.xyz,universe.lights[0].sun_angle.xyz);
    // A planet can cast the night shadows while the moon alone lights the air.
    // The caster's direction leaves the body's centre, up to 10 degrees from
    // the moon the observer sees.
    let moon = dot(air_shadows.source.xyz,e5_sky_moon_dir());
    return select(vec2f(1.,select(1.,t,moon>0.97)),vec2f(t,1.),source>0.999);
}

// How far the receivers of a froxel column lie from the eye, in metres. A pixel interpolates
// between the columns around it, so the search covers half a column more on every side. One pixel
// in three per axis is enough: a thin receiver between them reads the continued air.
fn air_column_reach(id: vec2u, size: vec2u, ndc: vec2f) -> f32 {
    let full = vec2f(textureDimensions(air_depth));
    let first = (vec2f(id)-vec2f(0.5))/vec2f(size)*full;
    let span = 2.*full/vec2f(size);
    let taps = vec2u(clamp(ceil(span/3.),vec2f(1.),vec2f(12.)));
    var farthest = 1e30;
    var sky = false;
    for (var y = 0u; y < taps.y; y++) {
        for (var x = 0u; x < taps.x; x++) {
            let at = first+(vec2f(f32(x),f32(y))+vec2f(0.5))/vec2f(taps)*span;
            let z = textureLoad(air_depth,vec2i(clamp(at,vec2f(0.),full-vec2f(1.))),0);
            if z > 0. { farthest = min(farthest,z); } else { sky = true; }
        }
    }
    // Low in the air the directional table serves the sky, and no ray reads this far.
    if sky && universe.exposure_fill.z >= 0.5*air_medium.profile.x { return 1e15; }
    if farthest >= 1e30 { return 0.; }
    let point = air_camera.clip_to_render * vec4f(ndc,farthest,1.);
    return 1.15*length(point.xyz)/max(point.w,1e-20);
}

// A mountain can stand behind the last shadow map. Project the solar disc
// into the current reversed-Z buffer once per column. Near foliage still
// casts local shafts, and other bodies have their own eclipse calculation.
// Only the forward cone of the daylight beam uses this visibility.
fn air_ridge_visibility(mu: f32) -> f32 {
    if air_camera.ground.w >= 0. || mu <= 0.9 { return 1.; }
    let sun = universe.lights[0].sun_angle;
    let clip = air_camera.render_to_clip * vec4f(sun.xyz,0.);
    if clip.w <= 0. || any(abs(clip.xy)>=vec2f(clip.w)) { return 1.; }
    let size = vec2f(textureDimensions(air_depth));
    let at = (clip.xy/clip.w*vec2f(0.5,-0.5)+0.5)*size;
    let radius = max(1.,sun.w*air_camera.raster.z/clip.w);
    let fade = smoothstep(0.,2.*radius,min(min(at.x,size.x-at.x),min(at.y,size.y-at.y)));
    let limit = 2.*universe.lights[0].centre_radius.w;
    var blocked = 0.;
    for (var i = 0; i < 9; i++) {
        let offset = vec2f(f32(i%3-1),f32(i/3-1))*0.65*radius;
        let q = vec2i(clamp(at+offset,vec2f(0.),size-1.));
        let z = textureLoad(air_depth,q,0);
        let metres = air_camera.light.w/(max(z,1e-12)*clip.w);
        blocked += smoothstep(32.,96.,metres)*(1.-smoothstep(0.75*limit,limit,metres));
    }
    return 1.-(blocked/9.)*fade*smoothstep(0.9,0.995,mu);
}

@compute @workgroup_size(8,8,1)
fn cs_froxel(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(froxel_out);
    if any(id.xy>=size.xy) { return; }
    if !air_active() || universe.exposure_fill.z >= air_medium.profile.x {
        // Also clear history when crossing the shell from orbit into air.
        for (var z = 0u; z < size.z; z++) {
            textureStore(froxel_out,vec3i(vec3u(id.xy,z)),vec4u(0));
        }
        return;
    }
    let uv = (vec2f(id.xy)+vec2f(0.5))/vec2f(size.xy);
    let ndc = uv * vec2f(2,-2) + vec2f(-1,1);
    let ray = normalize((air_camera.clip_to_render * vec4f(ndc,0.,1.)).xyz);
    let sources = AirSources(true,air_moon_up());
    let mu = dot(ray,universe.lights[0].sun_angle.xyz);
    let sun_phase = air_phase(mu);
    let ridge = air_ridge_visibility(mu);
    let fog = e5_ground_fog_share();
    let moon_phase = air_phase(dot(ray,e5_sky_moon_dir()));
    let phase = (f32((air_light.frame.x*7u)&15u)+0.5)/16.;
    let jitter = select(0.5,0.25+0.5*phase,froxel_history.eye_delta.w>0.);
    var result = air_vacuum();
    var start = 0.;
    var cloud_visibility = 1.;
    var next_sample = 0.;
    let reach = air_column_reach(id.xy,size.xy,ndc);
    // Light and density per metre of the last slice in front of the ground.
    var rate = vec3f(0.);
    var density = vec2f(0.);
    for (var z = 0u; z < size.z; z++) {
        let end = (8000./255.)*(exp2(8.*f32(z+1u)/f32(size.z))-1.);
        if z >= 4u && start > reach {
            // Nothing shows the air behind the ground. Continue the column evenly for the next
            // frame's reprojection, without the shadow, the weather and the sun's way to it.
            let loss = air_medium.extinction.rgb*density.x + vec3f(density.y);
            let trans = exp(-loss*(end-start));
            result.scatter += result.transmission*rate*air_integral(loss,end-start,trans);
            result.transmission *= trans;
            result.columns += density*(end-start);
            textureStore(froxel_out,vec3i(vec3u(id.xy,z)),air_pack(Froxel(result.scatter,result.columns)));
            start = end;
            continue;
        }
        let before = result;
        let p = ray * mix(start,end,jitter);
        let surface = universe_surface(0u,p);
        if surface.altitude < air_medium.profile.x {
            // A shadow changes slowly in the first few metres. Reuse its
            // sample over at most 1/32 of the weather pattern's length.
            if start >= next_sample {
                cloud_visibility = e5_cloud_shadow(p,universe.lights[0].sun_angle.xyz);
                next_sample = start + e5_cloud_layer().w/32.;
            }
            let ray_up = dot(ray,surface.up);
            let centre = surface.altitude + (0.5-jitter)*(end-start)*ray_up;
            let glow = air_glow(centre,end-start,ray_up,dot(surface.up,universe.lights[0].sun_angle.xyz));
            var local_density = e5_cloud_inside(surface);
            if fog < 1. { local_density += 2.5e-4*fog*exp(-max(0.,surface.altitude)/300.); }
            result = air_step(result,p,surface,end-start,sun_phase,moon_phase,sources,fog>=1.,
                              air_shafts(p,surface.up)*vec2f(cloud_visibility*ridge,1.),
                              local_density,glow);
        }
        let metres = max(end-start,1e-6);
        density = (result.columns-before.columns)/metres;
        rate = (result.scatter-before.scatter)/(metres*max(before.transmission,vec3f(1e-6)));
        let integrated = Froxel(result.scatter,result.columns);
        let filtered = air_reproject(ray*end,integrated);
        textureStore(froxel_out,vec3i(vec3u(id.xy,z)),air_pack(filtered));
        // Never feed history from a shorter path into this frame's next slice.
        start = end;
    }
}
