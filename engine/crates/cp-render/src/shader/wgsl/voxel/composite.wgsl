// The last full-screen pass of the voxel pipeline: tone mapping of the HDR target with AgX into
// the output, or one of the G-buffer debug views (cp_render::debug_view).
//
// The output is display-linear; an sRGB target encodes it, for a unorm target the shader
// applies the sRGB transfer function itself (frame.mode.z). Debug values that are meant as
// image bytes (normals, depth ramp, overdraw heat) are decoded first so that the stored bytes
// equal them.

#include "voxel/common.wgsl"
#include "common/color.wgsl"
#include "common/agx.wgsl"
#include "common/octahedral.wgsl"
#include "common/debug_view.wgsl"
#include "common/fullscreen.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var hdr_texture: texture_2d<f32>;
@group(0) @binding(2) var albedo_texture: texture_2d<f32>;
@group(0) @binding(3) var normal_texture: texture_2d<f32>;
@group(0) @binding(4) var depth_texture: texture_depth_2d;
@group(0) @binding(5) var overdraw_texture: texture_2d<f32>;
@group(1) @binding(0) var sky_texture: texture_2d<f32>;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex: u32) -> FullscreenVertex {
    return FullscreenVertex(fullscreen_position(vertex));
}

// Heat ramp of a fragment count: 0 black, 1 blue, 2 cyan, 4 green, 8 yellow, 16 red, 32 white.
fn heat(count: f32) -> vec3<f32> {
    if count < 0.5 {
        return vec3<f32>(0.0);
    }
    var stops = array<vec3<f32>, 6>(
        vec3<f32>(0.10, 0.15, 0.85),
        vec3<f32>(0.10, 0.75, 0.90),
        vec3<f32>(0.15, 0.85, 0.20),
        vec3<f32>(0.95, 0.90, 0.15),
        vec3<f32>(0.95, 0.20, 0.10),
        vec3<f32>(1.00, 1.00, 1.00),
    );
    let position = clamp(log2(count), 0.0, 4.999);
    let index = u32(position);
    return mix(stops[index], stops[index + 1u], position - f32(index));
}

// Output dither of the lit image: triangular noise of up to one 8-bit step either way, added in
// the display encoding before the target quantises it, so that smooth gradients (the sky of a
// dusk scene) do not break into rings one step apart (beauty review E2, round 7); the debug
// views stay exact, and so do single frames that are not accumulated by temporal
// anti-aliasing (the probes of the renderer's tests read their pixels one by one). Fixed per
// pixel: a pattern that changed from frame to frame would shimmer, and every draw path and
// every frame of a still camera gives the same image.
fn output_dither(pixel: vec2<i32>) -> f32 {
    var h = bitcast<u32>(pixel.x) * 0x8da6b343u ^ bitcast<u32>(pixel.y) * 0xd8163841u;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    let a = f32(h & 0xffffu) * (1.0 / 65535.0);
    let b = f32(h >> 16u) * (1.0 / 65535.0);
    return (a + b - 1.0) * (1.0 / 255.0);
}

@fragment
fn fs_composite(v: FullscreenVertex) -> @location(0) vec4<f32> {
    return composite(v, vec3<f32>(0.0));
}

@fragment
fn fs_composite_sky(v: FullscreenVertex) -> @location(0) vec4<f32> {
    return composite(v, textureLoad(sky_texture, vec2<i32>(v.position.xy), 0).rgb);
}

fn composite(v: FullscreenVertex, sky: vec3<f32>) -> vec4<f32> {
    let pixel = vec2<i32>(v.position.xy);
    var color = vec3<f32>(0.0);
    var encoded = false;
    var lit = false;
    switch frame.mode.x {
        // The Holes view shows the unlit albedo, magenta where a back face shows through
        // (docs/STREAMING.md §6.10).
        case DEBUG_VIEW_ALBEDO, DEBUG_VIEW_HOLES: {
            color = textureLoad(albedo_texture, pixel, 0).rgb;
        }
        case DEBUG_VIEW_NORMAL: {
            let depth = textureLoad(depth_texture, pixel, 0);
            if depth > 0.0 {
                let normal = octahedral_decode(textureLoad(normal_texture, pixel, 0).xy);
                color = normal * 0.5 + vec3<f32>(0.5);
            }
            encoded = true;
        }
        case DEBUG_VIEW_DEPTH: {
            let depth = textureLoad(depth_texture, pixel, 0);
            if depth > 0.0 {
                // Distance on a log scale: white at the near plane, black at 2^17 m.
                let distance = frame.light.w / depth;
                color = vec3<f32>(1.0 - clamp(log2(distance) / 17.0, 0.0, 1.0));
            }
            encoded = true;
        }
        case DEBUG_VIEW_OVERDRAW: {
            color = heat(textureLoad(overdraw_texture, pixel, 0).r);
            encoded = true;
        }
        default: {
            // Off, LOD level, draw path, chunk bounds and the streaming views (fade, residency,
            // walls, occlusion, LOD lag) show the lit image (the G-buffer pass replaced the
            // albedo for the views that colour items).
            // The grade of golden hour while the sun stands low (less than about 15 degrees
            // above the horizon, gone a few degrees below it).
            let height = dot(frame.sun_direction.xyz, frame.up.xyz);
            // ground.w marks a live airless view. A low sun over one face would otherwise
            // turn even the night side across the edge pink.
            let warmth = select((1.0 - smoothstep(0.08, 0.3, height)) * smoothstep(-0.1, 0.0, height),
                                0.0, frame.ground.w > 0.0);
            color = agx_tonemap(textureLoad(hdr_texture, pixel, 0).rgb * frame.light.x + sky, warmth);
            lit = frame.mode.x == DEBUG_VIEW_OFF;
        }
    }
    if encoded {
        color = srgb_to_linear(color);
    }
    let dither = select(0.0, output_dither(pixel), lit && frame.anchor.w > 0.5);
    if frame.mode.z == 0u {
        color = linear_to_srgb(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0))) + dither;
    } else if lit {
        let display = linear_to_srgb(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)));
        color = srgb_to_linear(clamp(display + dither, vec3<f32>(0.0), vec3<f32>(1.0)));
    }
    return vec4<f32>(color, 1.0);
}
