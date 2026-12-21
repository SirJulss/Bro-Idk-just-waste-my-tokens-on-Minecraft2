// Near contacts (LICHT §4.2). The map carries casters outside the image.
#include "voxel/common.wgsl"
#include "voxel/light_frame.wgsl"
#include "common/octahedral.wgsl"
#include "voxel/shadow_sample.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> light: LightFrame;
@group(0) @binding(2) var normal: texture_2d<f32>;
@group(0) @binding(3) var material: texture_2d<f32>;
@group(0) @binding(4) var depth: texture_depth_2d;
@group(0) @binding(5) var contact_mask: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(6) var<uniform> caster: ShadowFrame;

fn active_receiver(packed: u32) -> bool {
    return (packed & 15u) == (packed >> 4u);
}

// Both endpoints use the jittered projection and the centre of the texel
// whose depth was rasterised. A probe generally falls between centres.
fn contact_position(pixel: vec2i, z: f32, size: vec2u) -> vec3f {
    let uv = (vec2f(pixel) + vec2f(0.5)) / vec2f(size);
    let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let homogeneous = frame.clip_to_render * vec4f(ndc, z, 1.0);
    return homogeneous.xyz / homogeneous.w;
}

// Reduce the screen-space contribution before reaching the end of the
// march or the frame. The cascade still carries the actual shadow there.
// The projected foreground sample can be several metres in front of the
// ray. A crown's generous depth tolerance must not extend its 1.5 m reach.
fn contact_weight(hit: vec3f, fraction: f32,
                  distance: f32, xy: vec2f, size: vec2u) -> f32 {
    let reach = max(dot(hit,hit)/2.25,fraction*fraction);
    let edge = min(xy,vec2f(1.)-xy) * vec2f(size);
    return (1. - smoothstep(0.25,1.,reach))
        * (1. - smoothstep(0.9*light.ranges.y,light.ranges.y,distance))
        * smoothstep(0.,2.,min(edge.x,edge.y));
}

// A foreground riser can pass the thickness test while lying entirely
// beside the light ray. On regular body terrain the exposed face contains
// a whole metre tile, including on merged quads and coarser integral LODs.
// Only that tile supports this contact. Other casters remain in the maps.
fn contact_terrain_support(q: vec2i, start: vec3f, hit: vec3f, sun: vec3f, sample_z: f32) -> bool {
    if frame.body.w <= 0.0 { return true; }
    let geometry = textureLoad(normal, q, 0);
    // LOD walls have replacement normals. Leave them and non-terrain
    // surfaces on the original march. Allow for RGB10A2 octahedral rounding.
    if geometry.w != 0.0 { return true; }
    let n = octahedral_decode(geometry.xy);
    let axis = round(n);
    if any(abs(n - axis) > vec3f(2.0 / 1023.0)) { return true; }

    // Body and lattice differ by whole metres. Keep the arithmetic local
    // and account for f32 eye precision and depth reconstruction.
    let origin = fract(frame.body.xyz) + start;
    let point = origin + hit;
    let tolerance = vec3f(0.001) + abs(frame.body.xyz) * (1.0 / 8388608.0);
    let edge = abs(point - round(point));
    if any(tolerance >= vec3f(0.5)) || dot(abs(axis), edge) > dot(abs(axis), tolerance) { return true; }

    // Even at an expanded raster edge require the finite [0,1.5 m] light
    // segment to intersect the sampled tile. The worst-case corner stretch
    // is not blocker thickness. Accepting that whole strip casts a copy of
    // the silhouette at each march step. The maps cover unobserved tiles.
    // A parallel component's surrogate displacement is below the padding.
    let lower = floor(point - axis * 0.5) - origin;
    let inv = select(vec3f(-1.), vec3f(1.), sun >= vec3f(0.)) / max(abs(sun), vec3f(1e-8));
    let a = (lower - tolerance) * inv;
    let b = (lower + 1.0 + tolerance) * inv;
    let lo = min(a, b);
    let hi = max(a, b);
    return max(0., max(lo.x, max(lo.y, lo.z))) <= min(1.5, min(hi.x, min(hi.y, hi.z)));
}

fn contact_visibility(pixel: vec2<u32>, size: vec2<u32>) -> f32 {
    let count = min(light.ambient.x, 32u);
    if any(pixel >= size) || count == 0u {
        return 1.0;
    }
    let p = vec2<i32>(pixel);
    let z = textureLoad(depth, p, 0);
    if z <= 0.0 || frame.light.w > z * light.ranges.y {
        return 1.0;
    }
    let receiver_code = u32(round(textureLoad(material, p, 0).b * 255.0));
    if !active_receiver(receiver_code) || (light.frame.w != 0u && (receiver_code >> 4u) == 10u) {
        return 1.0;
    }
    let surface = contact_position(p, z, size);
    let distance = length(surface);
    if distance > light.ranges.y {
        return 1.0;
    }
    let n = octahedral_decode(textureLoad(normal, p, 0).xy);
    let sun = select(frame.sun_direction.xyz, caster.source.xyz, caster.control.x > 0u);
    if dot(sun, n) <= 0.0 {
        return 1.0;
    }
    // Project the offset point and direction just once. The offset, depth
    // tolerance and foliage thickness follow E4's contact march.
    let start = surface + n * (0.02 + 0.001 * distance);
    let origin = frame.render_to_clip * vec4<f32>(start, 1.0);
    let delta = frame.render_to_clip * vec4<f32>(sun * 1.5, 0.0);
    var last_depth = origin.w;
    for (var i = 1u; i <= count; i += 1u) {
        let t = f32(i) / f32(count);
        let clip = origin + (t * t) * delta;
        if clip.w <= frame.light.w {
            return 1.0;
        }
        let xy = clip.xy / clip.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
        if any(xy < vec2<f32>(0.0)) || any(xy >= vec2<f32>(1.0)) {
            return 1.0;
        }
        let q = vec2<i32>(xy * vec2<f32>(size));
        let sample_z = textureLoad(depth, q, 0);
        if sample_z * clip.w > clip.z && any(q != p) {
            let packed = u32(round(textureLoad(material, q, 0).b * 255.0));
            let transmission_class = packed >> 4u;
            let foliage = transmission_class >= 14u;
            let thickness = max(0.6 + 0.004 * clip.w, abs(clip.w - last_depth));
            let behind = clip.w - frame.light.w / sample_z;
            // Class 10 marks a thin plant ribbon. It receives map shadows, but
            // treating it as a 60 cm caster paints a streak beside the stem.
            if (light.frame.w == 0u || transmission_class != 10u) && active_receiver(packed)
                && behind < select(thickness, max(thickness, 3.5), foliage) {
                // A sloping receiver can pass the depth test against
                // itself. Keep only samples above the offset plane and
                // forward along the selected sun or moon ray.
                let hit = contact_position(q, sample_z, size) - start;
                if dot(hit, n) > 0.0 && dot(hit, sun) > 0.0 {
                    let weight = contact_weight(hit, t*t, distance, xy, size);
                    if weight > 0.0 && (foliage || contact_terrain_support(q, start, hit, sun, sample_z)) {
                        let transmission = select(0.0, e5_foliage_visibility(dot(sun, frame.up.xyz)), foliage);
                        return mix(1.,transmission,weight);
                    }
                }
            }
        }
        last_depth = clip.w;
    }
    return 1.0;
}

@compute @workgroup_size(8, 8, 1)
fn cs_contact(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(contact_mask)) {
        return;
    }
    let p = 2u * id.xy;
    let size = textureDimensions(depth);
    let mask = vec4<f32>(
        contact_visibility(p, size),
        contact_visibility(p + vec2<u32>(1u, 0u), size),
        contact_visibility(p + vec2<u32>(0u, 1u), size),
        contact_visibility(p + vec2<u32>(1u), size)
    );
    textureStore(contact_mask, vec2<i32>(id.xy), mask);
}
