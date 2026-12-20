// LICHT §7.2. Share E4's layouts, colour transforms and native history filter.
// The two E5 entries read the same render-sized G-buffer. History and fragment
// coordinates are always in output pixels.
#include "voxel/taa.wgsl"

@group(0) @binding(7) var albedo_texture: texture_2d<f32>;
@group(0) @binding(8) var material_texture: texture_2d<f32>;

const RAMP_WEIGHT: f32 = 1.0 / 3.0;
const HDR_LIMIT: vec3f = vec3f(60000.0);

fn light_slot(material: vec4f) -> u32 {
    // L10: the high nibble is transmission, the low nibble is transmission xor slot.
    let b = u32(round(material.b * 255.0));
    return (b >> 4u) ^ (b & 15u);
}

// For scaled rendering the native filter's frame.viewport is the wrong size.
// Use the same five Catmull-Rom taps, now spaced by one *history* texel.
fn scaled_history(uv: vec2f, size: vec2f) -> vec4f {
    let at = uv * size;
    let center = floor(at - 0.5) + 0.5;
    let t = at - center;
    let u = 1.0 - t;
    let a = -0.5 * t * u * u;
    let d = -0.5 * u * t * t;
    let c = t * t * (2.0 - 1.5 * t) + 0.5 * t;
    let bc = 1.0 - a - d;
    let mid = (center + c / bc) / size;
    let lo = (center - 1.0) / size;
    let hi = (center + 2.0) / size;
    let top = textureSampleLevel(history_texture, history_sampler, vec2f(mid.x, lo.y), 0.0);
    let bottom = textureSampleLevel(history_texture, history_sampler, vec2f(mid.x, hi.y), 0.0);
    let left = textureSampleLevel(history_texture, history_sampler, vec2f(lo.x, mid.y), 0.0);
    let right = textureSampleLevel(history_texture, history_sampler, vec2f(hi.x, mid.y), 0.0);
    let middle = textureSampleLevel(history_texture, history_sampler, mid, 0.0);
    let sum = bc.x * (top * a.y + middle * bc.y + bottom * d.y)
        + bc.y * (left * a.x + right * d.x);
    return max(sum / (1.0 - (a.x + d.x) * (a.y + d.y)), vec4f(0.0));
}

#include "voxel/foreground.wgsl"

// Velocity is in render pixels and already excludes projection jitter. A
// zero vector belongs to a moving grid too. Only +max-half means static.
fn previous_uv(uv: vec2f, p: vec2i, depth: f32, nearest: f32) -> vec2f {
    if frame_taa.exposure.y != 0.0 && depth > 0.0 {
        let velocity = textureLoad(velocity_texture, p, 0).rg;
        if velocity.x != 65504.0 {
            return uv + velocity * frame.viewport.zw;
        }
    }
    let ndc = uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0);
    // Leave the point homogeneous: reversed depth zero is a direction and
    // receives precisely the camera rotation, even on a long translation.
    let point = frame_taa.base.clip_to_render * vec4f(ndc, nearest, 1.0);
    let prev = frame_taa.base.render_to_prev_clip * point;
    if prev.w <= 0.0 { return vec2f(-1.0); }
    return (prev.xy / prev.w) * vec2f(0.5, -0.5) + 0.5;
}

fn resolve_e5(
    uv: vec2f, size: vec2f, source: vec2f, surface: vec2i,
    depth: f32, slot: u32, scaled: bool,
) -> vec4f {
    let center = vec2i(floor(source));
    let last = vec2i(frame.viewport.xy) - 1;
    let radius = max(vec2f(1.0), 0.5 * (1.0 + frame.viewport.xy / size));
    var nearest = depth;
    var sum = vec3f(0.0);
    var squares = vec3f(0.0);
    var count = 0.0;
    var lo = vec4f(1e9);
    var hi = vec4f(-1e9);
    var ramp = false;
    var current = vec4f(0.0);
    var coverage = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let q = center + vec2i(dx, dy);
            let p = clamp(q, vec2i(0), last);
            let code = fade_code_of(textureLoad(albedo_texture, p, 0).a);
            ramp = ramp || fade_code_fading(code);
            if light_slot(textureLoad(material_texture, p, 0)) != slot { continue; }
            let rgba = textureLoad(current_texture, p, 0);
            let c = vec4f(to_ycocg(compress(clamp(rgba.rgb, vec3f(0.0), HDR_LIMIT))), rgba.a);
            sum += c.rgb;
            squares += c.rgb * c.rgb;
            count += 1.0;
            lo = min(lo, c);
            hi = max(hi, c);
            if scaled {
                // Bilinear reconstruction below native size. Above it, the
                // separable weights integrate the pixel box over source texels.
                let w = clamp(radius - abs(vec2f(q) + 0.5 - source), vec2f(0.0), vec2f(1.0));
                current += (w.x * w.y) * c;
                coverage += w.x * w.y;
            } else {
                nearest = max(nearest, textureLoad(depth_texture, p, 0));
                if dx == 0 && dy == 0 { current = c; }
            }
        }
    }
    // The chosen surface lies in the filter footprint and has its own slot,
    // hence at least one positive weight even at a hull or a clamped border.
    if scaled { current /= max(coverage, 1e-12); }
    let params = frame_taa.base.params;
    if frame.anchor.w >= 0.5 && params.y >= 0.5 {
        let prev_uv = previous_uv(uv, surface, depth, nearest);
        if all(prev_uv >= vec2f(0.0)) && all(prev_uv <= vec2f(1.0)) {
            var old: vec4f;
            if scaled {
                old = scaled_history(prev_uv, size);
            } else {
                old = sample_history(prev_uv);
            }
            let history = to_ycocg(compress(min(old.rgb * frame_taa.exposure.x, HDR_LIMIT)));
            let motion = length((prev_uv - uv) * size);
            let least = mix(params.w, params.x, smoothstep(0.02, 0.25, motion));
            let warmup = 1.0 / (params.z + 1.0);
            var weight = max(warmup, mix(least, 0.25, min(motion / 16.0, 1.0)));
            var clipped: vec3f;
            if ramp {
                // K6: a collapsing variance box and anti-flicker together
                // used to defer much of the dissolve to its last frame.
                clipped = clamp(clip_to_box(history, lo.rgb, hi.rgb), lo.rgb, hi.rgb);
                weight = max(weight, RAMP_WEIGHT);
            } else {
                let mean = sum / count;
                let sigma = sqrt(max(squares / count - mean * mean, vec3f(0.0)));
                let gamma = mix(GAMMA_STILL, GAMMA_FAST, clamp((motion - 1.0) / 7.0, 0.0, 1.0));
                clipped = clip_to_box(history, mean - gamma * sigma, mean + gamma * sigma);
                if count < 9.0 { clipped = clamp(clipped, lo.rgb, hi.rgb); }
                let flicker = abs(clipped.x - current.x) / max(hi.x - lo.x, 0.02);
                weight = max(weight / (1.0 + 4.0 * flicker), min(least, 0.05));
            }
            current = mix(vec4f(clipped, clamp(old.a, lo.a, hi.a)), current, weight);
        }
    }
    let color = from_ycocg(current.rgb);
    let linear = color / max(1.0 - luma(color), 1.0 / 65504.0);
    return vec4f(clamp(linear, vec3f(0.0), HDR_LIMIT), current.a);
}

@fragment
fn fs_taa_e5(v: FullscreenVertex) -> @location(0) vec4f {
    let p = vec2i(v.position.xy);
    if frame.anchor.w < 0.5 { return textureLoad(current_texture, p, 0); }
    let depth = textureLoad(depth_texture, p, 0);
    let slot = light_slot(textureLoad(material_texture, p, 0));
    return resolve_e5(v.position.xy * frame.viewport.zw, frame.viewport.xy,
        v.position.xy, p, depth, slot, false);
}

struct ScaledOutput {
    @location(0) scene: vec4f,
    @location(1) material: vec4f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn fs_taa_scaled(v: FullscreenVertex) -> ScaledOutput {
    let size = vec2f(textureDimensions(history_texture));
    let uv = v.position.xy / size;
    let jitter = vec2f(frame.sky_zenith.w, frame.sky_horizon.w);
    let source = e5_render_source(uv, frame.viewport.xy, jitter);
    let p = foreground(source, frame.viewport.xy / size, depth_texture);
    let depth = textureLoad(depth_texture, p, 0);
    let material = textureLoad(material_texture, p, 0);
    let scene = resolve_e5(uv, size, source, p, depth, light_slot(material), true);
    return ScaledOutput(scene, material, depth);
}
