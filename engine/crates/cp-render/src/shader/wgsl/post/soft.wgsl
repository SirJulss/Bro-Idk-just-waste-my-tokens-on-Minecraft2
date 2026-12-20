// LICHT §7.3–4 post-TAA perception and soft transitions.
#include "voxel/common.wgsl"
#include "voxel/light_frame.wgsl"

struct Soft {
    night_weight: f32,
    band: u32,
    haze: u32,
    effects: u32,
}

@group(0) @binding(0) var<uniform> light: LightFrame;
@group(0) @binding(1) var<uniform> soft: Soft;
@group(0) @binding(2) var scene: texture_2d<f32>;
@group(0) @binding(3) var albedo: texture_2d<f32>;
@group(0) @binding(4) var material: texture_2d<f32>;
@group(0) @binding(5) var depth: texture_depth_2d;
@group(0) @binding(6) var aerial: texture_2d<f32>;
@group(0) @binding(7) var post: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var bloom: texture_2d<f32>;
@group(0) @binding(9) var bloom_sampler: sampler;

const SOFT_LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const ROD_JOIN: f32 = 0.18 / 4.;

// See post::rod_response. Keep zero signal black. There is no exposure
// feedback, and the physical probes, sky and other bodies skip this path.
fn rod_response(y: f32, surround: f32, weight: f32) -> f32 {
    let signal = max(y, 0.);
    let response = signal / (signal + 0.18 / 512.);
    let adaptation = max(signal, surround);
    return 0.5 * ROD_JOIN * weight * response * (1. - smoothstep(0., ROD_JOIN, adaptation));
}

struct Receiver {
    rgba: vec4<f32>,
    z: f32,
    slot: u32,
    fade: u32,
}

// Each 8 × 8 workgroup shares its tile and a one-pixel apron, so a 3 × 3
// kernel loads at most 100 geometry samples for 64 output pixels.
var<workgroup> tile: array<Receiver, 100>;

fn nearest_pixel(p: vec2<u32>, extent: vec2<u32>) -> vec2<i32> {
    // Map pixel centres. Filtering material bytes or reversed depth here would
    // mix light slots and invent surfaces between foreground and background.
    return vec2<i32>((2u * p + vec2<u32>(1u)) * extent / (2u * light.sizes.zw));
}

fn load_receiver(pixel: vec2<i32>) -> Receiver {
    let p = clamp(pixel, vec2<i32>(0), vec2<i32>(light.sizes.zw) - vec2<i32>(1));
    let m = nearest_pixel(vec2<u32>(p), textureDimensions(material));
    let a = nearest_pixel(vec2<u32>(p), textureDimensions(albedo));
    let d = nearest_pixel(vec2<u32>(p), textureDimensions(depth));
    let packed = u32(round(textureLoad(material, m, 0).b * 255.0));
    let slot = (packed & 15u) ^ (packed >> 4u);
    let fade = fade_code_of(textureLoad(albedo, a, 0).a);
    return Receiver(textureLoad(scene, p, 0), textureLoad(depth, d, 0), slot, fade);
}

fn tap_weight(c: Receiver, tap: Receiver) -> f32 {
    if tap.z <= 0.0 || c.slot != tap.slot {
        return 0.0;
    }
    if c.fade != tap.fade {
        if !fade_code_fading(c.fade) || !fade_code_fading(tap.fade)
            || fade_code_level(c.fade) != fade_code_level(tap.fade) {
            return 0.0;
        }
    }
    // Fade linearly to zero at a 5% relative discontinuity. Reversed-Z has
    // the same min/max ratio as distance along the view axis.
    return max(0.0, 1.0 - 20.0 * abs(c.z - tap.z) / max(c.z, tap.z));
}

struct Filtered {
    rgb: vec3<f32>,
    local_rod: f32,
}

fn filter_geometry(c: Receiver, pixel: vec2<u32>, index: u32) -> Filtered {
    let rgb = c.rgba.rgb;
    if c.z <= 0.0 || c.fade == 0u {
        return Filtered(rgb, 0.);
    }
    let local_weight = select(0., f32(soft.effects >> 16u) / 65535.,
        light.frame.w != 0u && c.slot == 0u);
    let band = soft.band != 0u && fade_code_fading(c.fade);
    var radius = 0.0;
    if soft.haze != 0u && light.features.w != 0u && c.slot == 0u {
        let p = nearest_pixel(pixel, textureDimensions(aerial));
        // A texel of the sky holds the clouds instead of air (negative alpha).
        let item = textureLoad(aerial, p, 0);
        let opacity = select(saturate(1.0 - dot(item.rgb, SOFT_LUMA)), 0., item.a < 0.);
        radius = 1.5 * opacity * sqrt(opacity);
    }
    // The full ramp kernel takes precedence. Do not sharpen a deliberately
    // blurred result or store either effect in TAA history.
    let axial = !band && radius == 0.0;
    let sharpen = axial && (soft.effects & 1u) != 0u;
    if axial && !sharpen && local_weight == 0. {
        return Filtered(rgb, 0.);
    }
    // Reuse the filter's footprint and geometry tests. Bound each contribution
    // before averaging so one hot texel cannot veto the whole surround.
    let centre = dot(rgb, SOFT_LUMA);
    var surround = clamp(centre, 0., ROD_JOIN);
    var sum = rgb;
    var total = 1.0;
    var lo = rgb;
    var hi = rgb;
    for (var dy = -1; dy <= 1; dy += 1) {
        for (var dx = -1; dx <= 1; dx += 1) {
            let diagonal = dx != 0 && dy != 0;
            if (dx == 0 && dy == 0) || (axial && diagonal) {
                continue;
            }
            let tap = tile[u32(i32(index) + 10 * dy + dx)];
            var weight = tap_weight(c, tap);
            if band {
                weight *= select(0.5, 0.25, diagonal);
            } else if radius > 0.0 {
                weight *= saturate(1.0 + radius - select(1.0, 1.41421356, diagonal));
            }
            if weight <= 0.0 {
                continue;
            }
            if local_weight > 0. {
                surround += weight * clamp(dot(tap.rgba.rgb, SOFT_LUMA), 0., ROD_JOIN);
            }
            sum += weight * tap.rgba.rgb;
            total += weight;
            lo = min(lo, tap.rgba.rgb);
            hi = max(hi, tap.rgba.rgb);
        }
    }
    let mean = sum / total;
    var filtered = select(mean, rgb, axial);
    if sharpen {
        let amount = clamp(1.2 - light.ranges.z, 0.2, 0.5);
        filtered = clamp(rgb + amount * (rgb - mean), lo, hi);
    }
    if local_weight == 0. {
        return Filtered(filtered, 0.);
    }
    // Light introduced by filtering or bloom supplies no local rod signal.
    // Both the original and the filtered pixel must contain real radiance.
    let y = dot(filtered, SOFT_LUMA);
    let adaptation = max(max(centre, y), surround / total);
    return Filtered(filtered, rod_response(min(centre, y), adaptation, local_weight));
}

fn bloom_colour(pixel: vec2<u32>) -> vec3<f32> {
    let count = textureNumLevels(bloom);
    let centre = vec2<f32>(pixel) + vec2<f32>(0.5);
    var radiance = vec3<f32>(0.0);
    for (var level = 0u; level < count; level += 1u) {
        let size = vec2<f32>(textureDimensions(bloom, level));
        let ratio = vec2<f32>(light.sizes.zw) / size;
        // A linear ramp of *integer* width between adjacent texels keeps
        // its integrated weight as the boundary moves past pixel centres.
        // For even reductions this is ordinary bilinear reconstruction.
        let boundary = floor(centre / ratio + vec2<f32>(0.5));
        let blend = saturate((centre - boundary * ratio) / floor(ratio) + vec2<f32>(0.5));
        let uv = (boundary - vec2<f32>(0.5) + blend) / size;
        radiance += textureSampleLevel(bloom, bloom_sampler, uv, f32(level)).rgb;
    }
    return radiance / f32(count);
}

@compute @workgroup_size(8, 8, 1)
fn cs_soft(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_id) local: vec3<u32>,
    @builtin(local_invocation_index) lane: u32,
) {
    let corner = vec2<i32>(id.xy - local.xy) - vec2<i32>(1);
    for (var i = lane; i < 100u; i += 64u) {
        tile[i] = load_receiver(corner + vec2<i32>(i32(i % 10u), i32(i / 10u)));
    }
    // Even the padded lanes of a partial workgroup must reach this barrier.
    workgroupBarrier();
    if any(id.xy >= light.sizes.zw) {
        return;
    }
    let index = 11u + local.x + 10u * local.y;
    let c = tile[index];
    if light.features.x == 0u || light.frame.z != 0u {
        textureStore(post, vec2<i32>(id.xy), c.rgba);
        return;
    }
    let filtered = filter_geometry(c, id.xy, index);
    var rgb = filtered.rgb;
    if light.features.z != 0u && (soft.effects & 2u) != 0u {
        rgb = mix(rgb, bloom_colour(id.xy), 0.04);
    }
    if light.frame.w != 0u && (soft.night_weight > 0.0 || filtered.local_rod > 0.) {
        let y = dot(rgb, SOFT_LUMA);
        let tint = vec3<f32>(0.92, 0.97, 1.10);
        rgb = mix(rgb, tint * y, soft.night_weight);
        if c.z > 0. && c.fade != 0u && c.slot == 0u {
            // A single response at the stronger of global and local adaptation.
            let global_rod = rod_response(y, 0., smoothstep(0., 0.12, soft.night_weight));
            rgb += tint * max(global_rod, filtered.local_rod);
        }
    }
    let limited = clamp(rgb, vec3<f32>(0.0), vec3<f32>(60000.0));
    textureStore(post, vec2<i32>(id.xy), vec4<f32>(limited, c.rgba.a));
}
