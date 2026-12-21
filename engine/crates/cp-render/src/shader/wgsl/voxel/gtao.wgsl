// Ground-truth ambient occlusion (LICHT §5.1).
#include "voxel/common.wgsl"
#include "voxel/light_frame.wgsl"
#include "common/octahedral.wgsl"

struct AoReprojection {
    clip_to_render: mat4x4f,
    render_to_prev_clip: mat4x4f,
    params: vec4f,
    exposure: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> light: LightFrame;
@group(0) @binding(2) var<uniform> taa: AoReprojection;
@group(0) @binding(3) var normal: texture_2d<f32>;
@group(0) @binding(4) var depth: texture_depth_2d;
@group(0) @binding(5) var velocity: texture_2d<f32>;
@group(0) @binding(6) var previous_ao: texture_2d<u32>;
@group(0) @binding(7) var next_ao: texture_storage_2d<r32uint, write>;
@group(0) @binding(8) var ao_mask: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(9) var material: texture_2d<f32>;

fn surface_at(p: vec2i, z: f32, size: vec2u) -> vec3f {
    let uv = (vec2f(p) + vec2f(0.5)) / vec2f(size);
    let xy = uv * vec2f(2.0,-2.0) + vec2f(-1.0,1.0);
    let point = frame.clip_to_render * vec4f(xy,z,1.0);
    return point.xyz / point.w;
}

// Largest cosine against the eye direction in this half-slice. Distances
// fade out over the outer half of the 1.5 m search radius.
fn horizon(origin: vec3f, view: vec3f, pixel: vec2i, ray: vec2f, size: vec2u) -> f32 {
    var cosine = -1.0;
    for (var step = 1u; step <= 6u; step += 1u) {
        let q = pixel + vec2i(round(ray * (f32(step) / 6.0)));
        if any(q < vec2i(0)) || any(q >= vec2i(size)) || all(q == pixel) {
            continue;
        }
        let z = textureLoad(depth,q,0);
        if z <= 0.0 { continue; }
        let delta = surface_at(q,z,size) - origin;
        let distance = length(delta);
        let fade = saturate((1.5 - distance) / 0.75);
        let value = dot(delta, view) / max(distance,1e-6);
        // A plant ribbon (transmission class 10) cannot hold up an entire
        // horizon. Only live taps that could raise it need a material read.
        let candidate = mix(-1.0, value, fade);
        if light.frame.w != 0u && candidate > cosine {
            let transmission_class = u32(round(textureLoad(material,q,0).b * 255.0)) >> 4u;
            if transmission_class == 10u { continue; }
        }
        cosine = max(cosine,candidate);
    }
    return min(cosine,1.0);
}

// Integrate cos(theta - angle) * sin(theta) from the view ray to
// the visible horizon, clipped to the hemisphere of the projected normal.
fn arc(cosine: f32, angle: f32) -> f32 {
    let theta = min(acos(cosine), 1.57079633 + angle);
    let s = sin(theta);
    return 0.5 * (cos(angle) * s*s + sin(angle) * (theta - s*cos(theta)));
}

fn gtao(pixel: vec2i, origin: vec3f, z: f32, size: vec2u) -> f32 {
    let n = octahedral_decode(textureLoad(normal,pixel,0).xy);
    let view = normalize(-origin);
    let radius = min(64.0,1.5 * frame.raster.z * z / frame.light.w);
    let directions = min(light.ambient.y, 8u);
    let phase = f32(light.frame.x & 15u) / 16.0;
    var visible = 0.0;
    var total = 0.0;
    for (var i = 0u; i < directions; i += 1u) {
        let phi = 3.14159265 * (f32(i) + phase) / f32(directions);
        let direction = vec2f(cos(phi), sin(phi));
        let axis = (frame.clip_to_render * vec4f(direction * vec2f(1.0,-1.0) / vec2f(size),0.0,0.0)).xyz;
        let tangent = normalize(axis - view * dot(view,axis));
        let projected = vec2f(max(0.0,dot(n,view)),dot(n,tangent));
        let weight = length(projected);
        if weight < 1e-5 { continue; }
        let angle = atan2(projected.y,projected.x);
        let left = horizon(origin,view,pixel,-direction * radius,size);
        let right = horizon(origin,view,pixel,direction * radius,size);
        visible += weight * (arc(left,-angle) + arc(right,angle));
        total += weight * (arc(-1.0,-angle) + arc(-1.0,angle));
    }
    return select(1.0,saturate(visible / max(total,1e-5)),total > 1e-5);
}

fn temporal_visibility(pixel: vec2i, origin: vec3f, size: vec2u, divisor: u32,
                       z: f32, current: f32) -> f32 {
    if taa.params.y < 0.5 || any(textureDimensions(previous_ao) != textureDimensions(next_ao)) {
        return current;
    }
    let motion = textureLoad(velocity,pixel,0).rg;
    var expected = z;
    var old = vec2f(pixel) + vec2f(0.5) + motion;
    // The G-buffer writes max-half for static geometry. Its motion comes
    // from camera reprojection. A negative large sentinel means no history.
    if motion.x == 65504.0 {
        let clip = taa.render_to_prev_clip * vec4f(origin,1.0);
        if clip.w <= frame.light.w { return current; }
        old = (clip.xy / clip.w * vec2f(0.5,-0.5) + vec2f(0.5)) * vec2f(size);
        expected = clip.z / clip.w;
    } else if any(abs(motion) >= vec2f(32768.0)) {
        return current;
    }
    if any(old < vec2f(0.0)) || any(old >= vec2f(size)) { return current; }
    let q = vec2i(old / f32(divisor));
    let last = unpack2x16float(textureLoad(previous_ao,q,0).r);
    if last.y <= 0.0 || abs(last.y - expected) > 0.02 * expected {
        return current;
    }
    return mix(current,last.x,0.8);
}

fn evaluate_ao(tile_pixel: vec2u) -> f32 {
    let size = textureDimensions(depth);
    let divisor = max(1u,light.ambient.z);
    let base = tile_pixel * divisor;
    var ao = 1.0;
    var z = 0.0;
    if all(base < size) {
        let pixel = vec2i(min(base + vec2u(divisor / 2u),size - vec2u(1u)));
        let depth_value = textureLoad(depth,pixel,0);
        // A ribbon leaves neutral visibility and zero history depth on reveal.
        if depth_value > 0.0 && depth_value * 240.0 >= frame.light.w
            && (light.frame.w == 0u || (u32(round(textureLoad(material,pixel,0).b * 255.0)) >> 4u) != 10u) {
            let origin = surface_at(pixel,depth_value,size);
            if dot(origin,origin) <= 57600.0 {
                z = depth_value;
                let current = gtao(pixel,origin,z,size);
                ao = temporal_visibility(pixel,origin,size,divisor,z,current);
            }
        }
    }
    textureStore(next_ao,vec2i(tile_pixel),vec4u(pack2x16float(vec2f(ao,z)),0u,0u,0u));
    return ao;
}

@compute @workgroup_size(8,8,1)
fn cs_gtao(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= textureDimensions(ao_mask)) { return; }
    let p = 2u * id.xy;
    let values = vec4f(evaluate_ao(p),evaluate_ao(p + vec2u(1u,0u)),
                       evaluate_ao(p + vec2u(0u,1u)),evaluate_ao(p + vec2u(1u)));
    textureStore(ao_mask,vec2i(id.xy),values);
}
