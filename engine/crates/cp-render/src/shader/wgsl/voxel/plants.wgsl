// Rooted ribbons. The group and the tip of each blade share a wave, so that
// the two sections of a bent blade never separate, including in the previous pose.
#include "voxel/common.wgsl"
#include "voxel/land.wgsl"
#include "common/octahedral.wgsl"
#include "universe/ground.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(1) @binding(2) var ground_map: texture_2d_array<f32>;
@group(1) @binding(3) var ground_sampler: sampler;

struct Rect {
    root: vec4f,
    across: vec4f,
    along: vec4f,
    colour: vec4f,
    window: vec4f,
}
struct Wind {
    object_id: u32,
    radius: f32,
    now: f32,
    previous: f32,
}
@group(2) @binding(0) var<storage, read> shapes: array<Rect>;
@group(2) @binding(1) var<uniform> wind: Wind;
override stride: u32 = 1u;

struct Tip {
    @builtin(position) position: vec4f,
    @location(0) previous: vec3f,
    @location(1) uv: vec2f,
    @location(2) colour: vec4f,
    @location(3) @interpolate(flat) normal_chart: vec4f,
    @location(4) @interpolate(flat) flags: vec2u,
    @location(5) @interpolate(flat) field_dryness: f32,
}

const MEAN_LEAN: f32 = 0.52;

// A linear bend keeps a flower head and its stem together. The taller
// blades lean farther, with most of the curve above the lower section.
fn plant_bend(height: f32, blade: bool) -> f32 {
    return select(0.30, 0.28 + 1.55 * height, blade);
}

@vertex
fn vs_plant(@builtin(vertex_index) vertex: u32, @location(0) cell: vec3i,
            @location(1) bits: vec2u) -> Tip {
    let object = objects[wind.object_id];
    let face = (bits.x >> 24u) & 7u;
    let axis = face >> 1u;
    let n = vec3f(axis_unit(axis));
    let up = select(n, -n, (face & 1u) != 0u);
    let u = n.zxy;
    let v = n.yzx;
    let placement = unpack4x8unorm(bits.x);
    let root = vec3f(cell - object.anchor) + (n + up) * 0.5 + u * placement.x + v * placement.y;
    let to_root = root - object.camera_local;
    let distance_m = length(to_root);
    let row = bits.x >> 27u;
    var coverage = 1.0 - smoothstep(0.625 * wind.radius, wind.radius, distance_m);
    var spread = 1.0;
    if row < 3u {
        // The CPU retains each clump through its whole fade. Thin in a stable order
        // and widen the survivors only after their neighbours start to sink.
        let rank = f32((bits.x * 0x9e3779b9u) >> 24u) / 256.0;
        let land = frame.ground.w < 0. && (object.flags & 64u) != 0u;
        if rank >= 0.08 {
            let start = select(20.0 + (0.30 - rank) * 36.0, 8.0 + (1.0 - rank) * 10.0, rank >= 0.30);
            if land {
                // Begin two metres earlier but finish at the same CPU cutoff.
                // The cubic onset holds coverage while adjacent tufts widen.
                let t = saturate((distance_m - start + 2.0) / 6.0);
                coverage *= 1.0 - t*t*t * (4.0 - 3.0*t);
            } else {
                coverage *= 1.0 - smoothstep(start, start + 4.0, distance_m);
            }
        }
        let lead = select(0.0, 1.5, land);
        spread += 0.85 * smoothstep(11.0 - lead, 19.0, distance_m)
                + 1.35 * smoothstep(23.0 - lead, 32.0, distance_m);
    }
    var out: Tip;
    // The CPU's five-metre safety margin can retain fully faded clumps.
    // Skip even the shape fetch for those vertices.
    if coverage <= 0.0 {
        out.position = vec4f(0.0, 0.0, -1.0, 1.0);
        return out;
    }
    let shape = shapes[row * stride + (vertex >> 2u)];
    let tint_size = unpack4x8unorm(bits.y) * (255.0 / 128.0);
    let scale = tint_size.w * coverage;
    // Reject whole ribbons before the wind and tint calculations. Bound the
    // width at both ends, then allow for the strongest gust at the highest tip.
    let span = max(abs(shape.root.xyz), abs(shape.root.xyz + shape.along.xyz))
        + abs(shape.across.xyz) * (0.5 * max(1.0, shape.root.w));
    let blade = shape.colour.w < 0.5;
    let swing = (MEAN_LEAN + shape.across.w) * plant_bend(span.y, blade);
    let extent = scale * (spread * (span.x + span.z) + span.y * (1.0 + swing));
    let clip = object.local_to_clip * vec4f(root, 1.0);
    let margin = extent * (1.01 + 2.0 * frame.raster.z * frame.viewport.zw);
    if any(abs(clip.xy) > clip.w + margin) {
        out.position = vec4f(0.0, 0.0, -1.0, 1.0);
        return out;
    }
    let t = placement.z * (6.2831853 * 255.0 / 256.0);
    let corner = vec2f(f32((vertex ^ (vertex >> 1u)) & 1u), f32((vertex >> 1u) & 1u));
    let width = mix(1.0, shape.root.w, corner.y);
    let p = shape.root.xyz + shape.along.xyz * corner.y + shape.across.xyz * ((corner.x - 0.5) * width);
    let x = cos(t) * u + sin(t) * v;
    let z = cos(t) * v - sin(t) * u;
    let local = root + scale * (up * p.y + spread * (x * p.x + z * p.z));
    // Both phases wrap by whole cycles at 256 m. The flow turns over 24 m,
    // with shorter gusts travelling through it irrespective of the tuft rotation.
    let cell_mod = vec3f(cell & vec3i(255));
    let field = (vec2f(dot(cell_mod, u), dot(cell_mod, v)) + placement.xy) * (6.2831853 / 256.0);
    let turn = 1.05 + 0.72 * sin(dot(field, vec2f(-7, 8)));
    let phase = dot(field, vec2f(32, 13)) + 0.55 * sin(turn);
    let wave = MEAN_LEAN + shape.across.w * sin(phase - vec2f(wind.now, wind.previous) * 2.25);
    let height = max(0.0, p.y);
    var flow = u * cos(turn) + v * sin(turn);
    if row < 3u && (object.flags & 64u) != 0u && (bits.x & 0x0101u) != 0u {
        // The two low placement bits mark exposed edges of a land tuft.
        // Turn the wind out over the lip, preserving a common bend at
        // both ends of a joint and the existing conservative swing bound.
        let edge = vec2f(vec2u(bits.x, bits.x >> 8u) & vec2u(1u));
        let reach = edge * (placement.xy * 2.0 - 1.0);
        let amount = max(abs(reach.x), abs(reach.y));
        flow = mix(flow, (u * reach.x + v * reach.y) * inverseSqrt(max(dot(reach, reach), 0.01)),
                   smoothstep(0.06, 0.94, amount));
    }
    let sway = scale * height * plant_bend(height, blade) * flow;
    let chart_cell = cell - vec3i(bitcast<i32>(object.reserved));
    let chart = vec2f(vec2i(dot(chart_cell, vec3i(u)), dot(chart_cell, vec3i(v)))) + placement.xy;
    // The map follows cyclic face axes. As on the blocks, tint noise uses
    // the two tangent axes in ascending order, so only Y swaps them.
    let plane = select(chart, chart.yx, axis == 1u);
    // At zero mapped dryness this is in [0.19, 0.81] before clamping.
    // Evaluate the noise here once per vertex instead of for every overdrawn pixel.
    out.field_dryness = meadow_dryness(plane, Land(0.0, 0.0, 0.0, 1.0));
    out.position = object.local_to_clip * vec4f(local + wave.x * sway, 1.0);
    out.previous = (object.prev_local_to_clip * vec4f(local + wave.y * sway, 1.0)).xyw;
    out.uv = mix(shape.window.xy, shape.window.zw, corner);
    let render_up = (object.local_to_render * vec4f(up, 0.0)).xyz;
    var normal = render_up;
    var rgb = shape.colour.rgb * tint_size.rgb;
    if blade {
        // The tint bytes of blades carry the linear mean of the local top.
        rgb = mix(tint_size.rgb, shape.colour.rgb, smoothstep(0.0, 0.8, out.uv.y));
        // Forward scattering is a warm gain on reflected light. This still
        // receives the shadows of trees and the colour of the setting sun.
        let ray = (object.local_to_render * vec4f(to_root, 0.0)).xyz / max(distance_m, 0.01);
        let sun_height = dot(render_up, frame.sun_direction.xyz);
        let low = smoothstep(-0.06, 0.04, sun_height) * (1.0 - 0.75 * smoothstep(0.06, 0.48, sun_height));
        let facing = max(0.0, dot(ray, frame.sun_direction.xyz));
        let through = low * (facing * facing) * (facing * facing);
        // Deepen the roots under high sun. Keep the warm low-sun response.
        let noon = smoothstep(0.10, 0.65, sun_height);
        let root_light = select(mix(0.80, 0.56, noon), 0.94, row == 8u && (object.flags & 64u) != 0u);
        rgb *= mix(root_light, 1.16, out.uv.y) + out.uv.y * through * vec3f(1.05, 0.77, 0.38);
        // Return to the root colour before the last blades vanish.
        let far = smoothstep(0.25 * wind.radius, 0.75 * wind.radius, distance_m);
        rgb = mix(rgb, tint_size.rgb, far);
        // Solid blades have no cutout. Carry the strength of the grazing
        // light in their spare U, leaving the full V for the tip profile.
        out.uv.x = 0.0;
        if frame.ground.w < 0. && (object.flags & 64u) != 0u {
            let gold = smoothstep(-0.31, -0.14, sun_height) * (1.0 - smoothstep(0.08, 0.35, sun_height));
            out.uv.x = gold * (0.50 + 0.50 * facing) * (1.0 - far);
        }
        if frame.ground.w < 0. && (object.flags & 64u) != 0u && sun_height < -0.16 {
            // Tilt the tuft into the wind to catch the moon on one side.
            // Both segments agree and meet the turf at the end of the fade.
            let dark = 1.0 - smoothstep(-0.34, -0.16, sun_height);
            let bend = 0.65 * dark * wave.x * (1.0 - far);
            normal = normalize(render_up - (object.local_to_render * vec4f(flow, 0.0)).xyz * bend);
        } else if frame.ground.w < 0. && (object.flags & 64u) != 0u && row < 3u && noon > 0.0 {
            // Daylight rolls over the meadow with the same gust that
            // bends the clumps. Both segments share a normal. The lower
            // canopy stays shaded as the exposed ends turn into the sun.
            let day = noon * (1.0 - far);
            let bend = day * (0.85 * wave.x);
            normal = normalize(render_up - (object.local_to_render * vec4f(flow, 0.0)).xyz * bend);
            rgb *= 1.0 - day * 0.30 * (1.0 - out.uv.y * out.uv.y);
        }
    }
    out.colour = vec4f(rgb, shape.colour.w);
    out.normal_chart = vec4f(octahedral_encode(normal), chart);
    out.flags = vec2u(object.flags, face | (u32(shape.along.w) << 3u));
    return out;
}

struct GBuffer {
    @location(0) albedo: vec4f,
    @location(1) normal: vec4f,
    @location(2) material: vec4f,
    @location(3) velocity: vec2f,
}

@fragment
fn fs_plant(in: Tip) -> GBuffer {
    let chart = in.normal_chart.zw;
    let uv = (chart + vec2f(frame.ground_map.x)) * frame.ground_map.y;
    let addr = ground_address(ground_map, in.flags.y & 7u, in.flags.x, chart, uv);
    var land = land_from_texel(textureSampleLevel(ground_map, ground_sampler, addr.xy, u32(addr.z), 0.0));
    // Woodland face maps use otherwise full alpha for the canopy palette.
    let key = 255.0 * land.weight;
    if key > 237.5 && key < 250.5 { land.weight = 1.0; }
    let wood = smoothstep(0.45, 0.85, land.wood) * land.weight;
    var dryness = saturate(in.field_dryness + 0.55 * land.dryness);
    if land.weight < 1.0 {
        let plane = select(chart, chart.yx, (in.flags.y & 6u) == 2u);
        dryness = meadow_dryness(plane, land);
    }
    let meadow = mix(meadow_colour(dryness), GRASS_SAGE, 0.8 * land.alpine * land.weight);
    let turf = frame.tints[1].rgb * meadow * mix(vec3f(1.0), vec3f(0.8, 0.86, 0.92), wood);
    var rgb = in.colour.rgb * mix(vec3f(1.0), turf, f32(in.flags.y >> 3u));
    // The grass is solid geometry. Only flower heads and ferns need cutouts.
    let kind = u32(round(in.colour.w));
    if kind == 0u {
        // The joint is at V = 0.71. Interpolating a vertex tint through
        // it used to turn most of the meadow gold even after sunset.
        let tip = in.uv.x * smoothstep(0.77, 1.0, in.uv.y);
        rgb *= vec3f(1.0) + tip * vec3f(0.80, 0.36, 0.08);
    } else if kind < 6u {
        let q = in.uv * 2.0 - 1.0;
        if kind == 5u {
            // Alternating leaflets on a narrow spine, continuous across the arch.
            let offset = in.uv.y * 8.0 - 0.78 * abs(q.x) + select(0.0, 0.5, q.x > 0.0);
            let gap = 2.65 * (fract(offset) - 0.5);
            if abs(q.x) > 0.055 && dot(q, q) + gap * gap > 1.0 { discard; }
            rgb *= 0.92 + 0.24 * in.uv.y;
        } else if kind == 2u {
            // An open lower lip and a rounded hood.
            if q.y > 0.0 && dot(q,q) > 1.0 { discard; }
            rgb *= select(1.0, 0.51, q.y < -0.51 + 0.38 * q.x * q.x);
        } else {
            let r = length(q);
            let clover = kind == 4u;
            if r < 0.35 {
                rgb = select(vec3f(0.98, 0.52, 0.055), rgb * 1.15, clover);
            } else {
                let petals = select(9.0, 6.0, kind == 3u);
                let lobe = cos(petals * atan2(q.y, q.x));
                if r > 0.93 + 0.07 * lobe { discard; }
                rgb *= select(1.0, 0.73, lobe < -0.82 && r > 0.47);
            }
        }
    }
    var out: GBuffer;
    out.albedo = vec4f(rgb, 1.0);
    out.normal = vec4f(in.normal_chart.xy, 0.86, 1.0);
    // Class 10 receives the same wrapped diffuse light as grass blocks on
    // both sides. Contact and GTAO recognise its negligible thickness.
    let transmission = (10u << 4u) | (10u ^ (in.flags.x & 15u));
    out.material = vec4f(0.0, 0.0, f32(transmission) / 255.0, 1.0 - CANOPY_SHADE * smoothstep(0.6, 0.95, land.wood) * land.weight);
    out.velocity = vec2f(-32768.0);
    if in.previous.z > 0.0 {
        let pixel_scale = vec2f(0.5, -0.5) * frame.viewport.xy;
        let jitter = vec2f(frame.sky_zenith.w, frame.sky_horizon.w);
        let previous = 0.5 * frame.viewport.xy + (in.previous.xy / in.previous.z + jitter) * pixel_scale;
        out.velocity = clamp(previous - in.position.xy, vec2f(-32768.0), vec2f(32768.0));
    }
    return out;
}
