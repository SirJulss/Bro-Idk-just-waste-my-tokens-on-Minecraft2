#include "voxel/common.wgsl"
#include "common/octahedral.wgsl"

// Two non-overlapping history pairs. Shadow RG stores solar/lunar
// visibility, B reversed depth and A sample count. Diffuse A stores V.
struct RayUniform {
    moon: vec4f,
    moon_emission: vec4f,
    sampling: vec4f,
    control: vec4u,
}

struct Reprojection {
    clip_to_render: mat4x4f,
    render_to_prev_clip: mat4x4f,
    params: vec4f,
    exposure: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> rays: RayUniform;
@group(0) @binding(2) var<uniform> taa: Reprojection;
@group(0) @binding(3) var depth: texture_depth_2d;
@group(0) @binding(4) var normal: texture_2d<f32>;
@group(0) @binding(5) var velocity: texture_2d<f32>;
@group(0) @binding(6) var raw_shadow: texture_2d<f32>;
@group(0) @binding(7) var raw_diffuse: texture_2d<f32>;
@group(0) @binding(8) var old_shadow: texture_2d<f32>;
@group(0) @binding(9) var old_diffuse: texture_2d<f32>;
@group(0) @binding(10) var next_shadow: texture_storage_2d<rgba16float,write>;
@group(0) @binding(11) var next_diffuse: texture_storage_2d<rgba16float,write>;

struct Sum {
    light: vec4f,
    shadow: vec2f,
    weight: f32,
}

fn geometry_pixel(p: vec2i, size: vec2u) -> vec2i {
    let source = textureDimensions(depth);
    return min(vec2i((vec2f(p)+0.5)*vec2f(source)/vec2f(size)),vec2i(source)-1);
}

fn reproject(p: vec2i, size: vec2u, z: f32, position: vec3f) -> Sum {
    let empty = Sum(vec4f(0),vec2f(0),0.0);
    if rays.control.w != 0u || taa.params.y<0.5 { return empty; }
    let full_size = vec2f(textureDimensions(depth));
    let motion = textureLoad(velocity,p,0).xy;
    var expected = z;
    var uv = (vec2f(p)+0.5+motion)/full_size;
    if motion.x == 65504.0 {
        let clip = taa.render_to_prev_clip * vec4f(position,1.0);
        if clip.w<=0.0 { return empty; }
        uv = clip.xy/clip.w*vec2f(0.5,-0.5)+0.5;
        expected = clip.z/clip.w;
    } else if any(abs(motion)>=vec2f(32768.0)) {
        return empty;
    }
    if any(uv<vec2f(0)) || any(uv>=vec2f(1)) { return empty; }
    let q = vec2i(uv*vec2f(size));
    let old = textureLoad(old_shadow,q,0);
    if old.a<=0.0 || expected<=0.0 || abs(old.b-expected)>expected*0.02 { return empty; }
    let w = min(old.a,15.0);
    // Use the resolve's exposure ratio and half-float guard on radiance
    // alone. The alpha channel represents dimensionless sky visibility.
    let prior = textureLoad(old_diffuse,q,0);
    let normalized = min(prior.rgb*taa.exposure.x,vec3f(60000.0));
    return Sum(vec4f(normalized,prior.a)*w,old.rg*w,w);
}

@compute @workgroup_size(8,8,1)
fn cs_denoise(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(next_shadow);
    if any(id.xy>=size) { return; }
    let pixel = vec2i(id.xy);
    let at = geometry_pixel(pixel,size);
    let z = textureLoad(depth,at,0);
    let uv = (vec2f(at)+0.5)/vec2f(textureDimensions(depth));
    let v = frame.clip_to_render*vec4f(uv*vec2f(2,-2)+vec2f(-1,1),z,1);
    let position = v.xyz/max(v.w,1e-8);
    if z<=0.0 || length(position)>=rays.sampling.y {
        textureStore(next_shadow,pixel,vec4f(0));
        textureStore(next_diffuse,pixel,vec4f(0,0,0,-1));
        return;
    }
    var sum = reproject(at,size,z,position);
    let n = octahedral_decode(textureLoad(normal,at,0).xy);
    let radius = select(0,1,rays.control.z==2u);
    for (var y = -radius; y<=radius; y+=1) {
        for (var x = -radius; x<=radius; x+=1) {
            let q = pixel+vec2i(x,y);
            if any(q<vec2i(0)) || any(q>=vec2i(size)) { continue; }
            let hit = textureLoad(raw_shadow,q,0);
            if hit.a<=0.0 { continue; }
            var w = hit.a;
            if x!=0 || y!=0 {
                let g = geometry_pixel(q,size);
                let d = textureLoad(depth,g,0);
                let other = octahedral_decode(textureLoad(normal,g,0).xy);
                let same = smoothstep(0.9,1.0,dot(n,other));
                w *= same * saturate(1.0-50.0*abs(z-d)/z) * select(0.25,0.5,x*y==0);
            }
            sum.shadow += hit.rg*w;
            sum.light += textureLoad(raw_diffuse,q,0)*w;
            sum.weight += w;
        }
    }
    let scale = 1.0/max(sum.weight,1e-6);
    let diffuse = select(vec4f(0,0,0,-1),sum.light*scale,sum.weight>0.0);
    textureStore(next_shadow,pixel,vec4f(sum.shadow*scale,z,min(16.0,sum.weight)));
    textureStore(next_diffuse,pixel,diffuse);
}
