enable wgpu_ray_query;
#include "voxel/common.wgsl"
#include "common/material.wgsl"
#include "common/octahedral.wgsl"

// LICHT §8.2, separate Vulkan-only query library. Diffuse radiance uses the
// voxel frame's pre-exposure P. Both visibility channels are dimensionless.
struct RayUniform {
    moon: vec4f,
    moon_emission: vec4f,
    sampling: vec4f,
    control: vec4u,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> rays: RayUniform;
@group(0) @binding(2) var scene: acceleration_structure;
@group(0) @binding(3) var depth: texture_depth_2d;
@group(0) @binding(4) var normal: texture_2d<f32>;
@group(0) @binding(5) var<storage, read> materials: array<Material>;
@group(0) @binding(6) var<storage, read> first_quad: array<u32>;
@group(0) @binding(7) var<storage, read> surfaces: array<vec2u>;
@group(0) @binding(8) var rt_shadows: texture_storage_2d<rgba16float,write>;
@group(0) @binding(9) var rt_diffuse: texture_storage_2d<rgba16float,write>;

struct Receiver {
    position: vec3f,
    n: vec3f,
    samples: u32,
}

fn random(seed: u32) -> f32 {
    var x = seed;
    x = (x^(x>>16u))*0x7feb352du;
    x = (x^(x>>15u))*0x846ca68bu;
    return f32((x^(x>>16u))>>8u) * (1.0/16777216.0);
}

fn ray_seed(pixel: vec2u) -> u32 {
    return pixel.x*1973u + pixel.y*9277u + rays.control.y*26699u;
}

fn receiver(pixel: vec2u, size: vec2u) -> Receiver {
    let source_size = textureDimensions(depth);
    let at = (vec2f(pixel)+0.5)/vec2f(size);
    let p = min(vec2u(at*vec2f(source_size)),source_size-vec2u(1u));
    let z = textureLoad(depth,vec2i(p),0);
    if z <= 0.0 { return Receiver(vec3f(0),vec3f(0),0u); }
    let uv = (vec2f(p)+0.5)/vec2f(source_size);
    let v = frame.clip_to_render*vec4f(uv*vec2f(2,-2)+vec2f(-1,1),z,1);
    let point = v.xyz/v.w;
    if length(point) >= rays.sampling.y { return Receiver(point,vec3f(0),0u); }
    let n = octahedral_decode(textureLoad(normal,vec2i(p),0).xy);
    // Rotate fractional samples through the temporal history. The same
    // schedule is used by both programs, including at a quarter ray/pixel.
    let phase = fract(random(pixel.x+pixel.y*65537u)+f32(rays.control.y & 65535u)*rays.sampling.x);
    return Receiver(point+n*0.002,n,u32(floor(rays.sampling.x+phase)));
}

// Limit every segment to the sphere represented by this frame's TLAS.
fn trace(origin: vec3f, direction: vec3f) -> RayIntersection {
    let b = dot(origin,direction);
    let c = dot(origin,origin)-rays.sampling.y*rays.sampling.y;
    let limit = max(0.002,sqrt(max(0.0,b*b-c))-b);
    var query: ray_query;
    rayQueryInitialize(&query,scene,RayDesc(0u,255u,0.001,limit,origin,direction));
    // All submitted triangles carry the OPAQUE geometry flag.
    while rayQueryProceed(&query) {}
    return rayQueryGetCommittedIntersection(&query);
}

fn around(axis: vec3f, cosine: f32, seed: u32) -> vec3f {
    let base = select(vec3f(1,0,0),vec3f(0,1,0),abs(axis.y)<0.9);
    let x = normalize(cross(axis,base));
    let phi = 6.28318530718*random(seed);
    let lateral = cos(phi)*x + sin(phi)*cross(axis,x);
    return normalize(axis*cosine + lateral*sqrt(max(0.0,1.0-cosine*cosine)));
}

fn area_visibility(origin: vec3f, n: vec3f, source: vec4f, seed: u32) -> f32 {
    if dot(source.xyz,source.xyz) < 0.5 { return 0.0; }
    let cosine = mix(1.0,cos(source.w),random(seed));
    let direction = around(normalize(source.xyz),cosine,seed+1u);
    if dot(direction,n)<=0.0 { return 0.0; }
    return f32(trace(origin,direction).kind == 0u);
}

fn direct_visibility(origin: vec3f, n: vec3f, seed: u32) -> vec2f {
    let sun = vec4f(frame.sun_direction.xyz,rays.sampling.z);
    let solar = area_visibility(origin,n,sun,seed);
    var lunar = 0.0;
    if any(rays.moon_emission.xyz>vec3f(0)) {
        lunar = area_visibility(origin,n,rays.moon,seed+2u);
    }
    return vec2f(solar,lunar);
}

@compute @workgroup_size(8,8,1)
fn cs_rt_shadows(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(rt_shadows);
    if any(id.xy>=size) { return; }
    let p = receiver(id.xy,size);
    var sum = vec2f(0.0);
    for (var i = 0u; i<p.samples; i+=1u) {
        sum += direct_visibility(p.position,p.n,ray_seed(id.xy)+17u*i);
    }
    let visibility = sum/max(1.0,f32(p.samples));
    textureStore(rt_shadows,vec2i(id.xy),vec4f(visibility,0.0,f32(p.samples)));
}

fn diffuse_path(point: Receiver, seed: u32) -> vec4f {
    var origin = point.position;
    var n = point.n;
    var radiance = vec3f(0.0);
    var throughput = vec3f(1.0);
    var sky = 0.0;
    for (var bounce = 0u; bounce <= min(rays.control.x,4u); bounce+=1u) {
        let start = seed+11u*bounce;
        let direction = around(n,sqrt(random(start)),start+1u);
        let hit = trace(origin,direction);
        if hit.kind == 0u {
            let zenith = saturate(dot(direction,frame.up.xyz));
            radiance += throughput * mix(frame.sky_horizon.rgb,frame.sky_zenith.rgb,zenith);
            sky = f32(bounce==0u);
            break;
        }
        let index = first_quad[hit.instance_custom_data] + hit.primitive_index/2u;
        let surface = surfaces[index];
        let m = materials[surface.x];
        radiance += throughput * m.average_color * m.emissive * rays.moon_emission.w;
        if bounce == rays.control.x { break; }
        let local = vec3f(axis_unit(surface.y>>1u)) * select(1.0,-1.0,(surface.y&1u)!=0u);
        n = normalize(hit.object_to_world * vec4f(local,0.0));
        if dot(n,direction)>0.0 { n = -n; }
        origin += direction*hit.t+n*0.002;
        throughput *= m.average_color*(1.0-m.metallic);
        let visibility = direct_visibility(origin,n,start+2u);
        let sun = frame.sun_color.rgb * saturate(dot(n,frame.sun_direction.xyz));
        let moon = rays.moon_emission.xyz * saturate(dot(n,rays.moon.xyz));
        radiance += throughput * (sun*visibility.x + moon*visibility.y) * 0.318309886;
    }
    return vec4f(radiance,sky);
}

@compute @workgroup_size(8,8,1)
fn cs_rt_diffuse(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(rt_diffuse);
    if any(id.xy>=size) { return; }
    let p = receiver(id.xy,size);
    var sum = vec4f(0.0);
    for (var i = 0u; i<p.samples; i+=1u) {
        sum += diffuse_path(p,ray_seed(id.xy)+79u*i+5u);
    }
    // A negative V indicates a missing sample, never a measured occlusion.
    let result = select(vec4f(0,0,0,-1),sum/max(1.0,f32(p.samples)),p.samples>0u);
    textureStore(rt_diffuse,vec2i(id.xy),result);
}
