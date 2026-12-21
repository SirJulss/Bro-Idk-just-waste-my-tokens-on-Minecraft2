// Fixed-camera isolation only. Zero in all regular pipelines.
override wall_probe: u32 = 0u;

// Read one full-resolution visibility value from a packed RGBA8 tile.
fn e5_contact_visibility(mask: texture_2d<f32>, pixel: vec2<u32>) -> f32 {
    let channel = (pixel.x & 1u) + 2u * (pixel.y & 1u);
    let four = textureLoad(mask, vec2<i32>(pixel / 2u), 0);
    let pair = select(four.xy, four.zw, channel >= 2u);
    return select(pair.x, pair.y, (channel & 1u) == 1u);
}

// Daylight transmission of a leaf shell, also used by the diffuse sky cones.
const E5_FOLIAGE_LIGHT: f32 = 0.2;

// Same foliage response for map and screen hits. Combine masks with min().
fn e5_foliage_visibility(sine_elevation: f32) -> f32 {
    return mix(0.04, E5_FOLIAGE_LIGHT, smoothstep(0.05, 0.4, sine_elevation));
}

// The depth projection is orthographic reversed Z. The larger value
// belongs to the caster nearer the light. The Z span converts it to metres.
struct ShadowCascade {
    matrix: mat4x4<f32>,
    // Near and far splits, world metres per texel and depth span in metres.
    metrics: vec4<f32>,
}

struct ShadowFrame {
    layers: array<ShadowCascade, 5>,
    // Direction to the active caster light, angular radius in radians.
    source: vec4<f32>,
    // Layer count, updated layer count, item capacity, filter and draw flags.
    control: vec4<u32>,
}

// Select and blend cascades by the distance from the eye (render space has
// its origin there). Turning the camera keeps that distance, while the
// depth along its axis would move a ground point between two resolutions.
fn e5_shadow_distance(position: vec3f) -> f32 {
    return length(position);
}

// ranges: where the first four layers end. A fifth one, if any, is the last.
fn e5_shadow_layer(ranges: vec4f, last: f32, count: u32, position: vec3f) -> u32 {
    let distance = e5_shadow_distance(position);
    for (var i = 0u; i < min(count, 4u); i += 1u) {
        if distance <= ranges[i] {
            return i;
        }
    }
    return select(count, 4u, count > 4u && distance <= last);
}

// Poisson disc with balanced 4/8/16 prefixes. Centre each group and
// transform its covariance to I/4 (a uniform unit disc), keeping the
// points at least 0.38 apart. Antipodal pairs in both octets cancel odd
// moments. Rotating the kernel moves neither its centre nor its axes.
const E5_DISC = array<vec2<f32>, 16>(
    vec2f( 0.7072566, 0.4997603), vec2f(-0.6631229, 0.4417821),
    vec2f(-0.1939423,-0.2343212), vec2f( 0.1498085,-0.7072212),
    vec2f(-0.7072566,-0.4997603), vec2f( 0.6631229,-0.4417821),
    vec2f( 0.1939423, 0.2343212), vec2f(-0.1498085, 0.7072212),
    vec2f( 0.8511910,-0.0835567), vec2f( 0.1610882, 0.9428371),
    vec2f(-0.1858754, 0.3192872), vec2f(-0.4636538, 0.0461759),
    vec2f(-0.8511910, 0.0835567), vec2f(-0.1610882,-0.9428371),
    vec2f( 0.1858754,-0.3192872), vec2f( 0.4636538,-0.0461759)
);

// Orthographic light basis from fit.rs, including a reused far cascade.
// Undo the matrix scales to express the normal in the layer's axes. One
// texel along texture X or Y moves by +X or -Y in light space. Keeping the
// displaced point on the receiver plane gives dz = (-nx*dx + ny*dy)/nz.
fn e5_receiver_gradient(c: ShadowCascade, normal: vec3f, size: vec2f) -> vec2f {
    let d = (c.matrix * vec4f(normal, 0.)).xyz;
    let texel = c.metrics.z;
    let span = c.metrics.w;
    let slope = vec2f(-d.x, d.y) * (0.5 * size * texel);
    let z = d.z * span;
    // At grazing incidence the plane is no longer a depth function. Bound
    // the reciprocal at four and taper continuously to zero at tangency.
    return slope * (z / max(z*z, 0.0625) * (texel / span));
}

fn e5_receiver_depth(depth_ref: f32, gradient: vec2f, centre: vec2f, q: vec2i) -> f32 {
    // Compare at the actual texel centre. Clamping keeps clear depth zero
    // from becoming an occluder near a layer's far plane.
    return saturate(depth_ref + dot(gradient, vec2f(q) + vec2f(0.5) - centre));
}

// The same for four texels with integer coordinates x and y.
fn e5_receiver_depths(depth_ref: f32, gradient: vec2f, centre: vec2f, x: vec4f, y: vec4f) -> vec4f {
    return saturate(depth_ref + (gradient.x * (x + 0.5 - centre.x) + gradient.y * (y + 0.5 - centre.y)));
}

// Compare first, interpolate visibility afterwards. Each of the four texels from `base` has its
// own receiver plane depth and the transmission of its own nearest caster: (0,0), (1,0), (0,1),
// (1,1). One gather reads what would be four bounds-checked loads, with the same values.
// Uncovered neighbours see the light. Never extend the last caster past the map boundary or wrap
// around to the opposite edge.
fn e5_shadow_quad(
    maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, texels: sampler, layer: u32,
    centre: vec2f, depth_ref: f32, gradient: vec2f, base: vec2i, through: f32,
) -> vec4f {
    let size = vec2f(textureDimensions(maps));
    let uv = (vec2f(base) + vec2f(1.)) / size;
    let d = textureGather(maps, texels, uv, i32(layer)).wzxy;
    let x = vec4f(0.,1.,0.,1.) + f32(base.x);
    let y = vec4f(0.,0.,1.,1.) + f32(base.y);
    let covered = (x >= vec4f(0.)) & (y >= vec4f(0.)) & (x < vec4f(size.x)) & (y < vec4f(size.y));
    let blocked = covered & (d > e5_receiver_depths(depth_ref, gradient, centre, x, y));
    if !any(blocked) { return vec4f(1.); }
    let leaf = textureGather(0, foliage, texels, uv, i32(layer)).wzxy > vec4f(0.5);
    return select(vec4f(1.), select(vec4f(0.), vec4f(through), leaf), blocked);
}

fn e5_shadow_bilinear(corners: vec4f, t: vec2f) -> f32 {
    // Interpolate differences to preserve a constant leaf code exactly.
    let rows = corners.xz + t.x * (corners.yw - corners.xz);
    return rows.x + t.y * (rows.y - rows.x);
}

fn e5_shadow_tap(
    maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, texels: sampler, layer: u32,
    centre: vec2f, depth_ref: f32, gradient: vec2f, p: vec2f, through: f32,
) -> f32 {
    let tex = p - vec2f(0.5);
    let corners = e5_shadow_quad(maps, foliage, texels, layer, centre, depth_ref, gradient, vec2i(floor(tex)), through);
    return e5_shadow_bilinear(corners, fract(tex));
}

// The taps come as values. An index that is only known while the shader runs makes the driver copy
// the whole table into slow memory for every pixel, which cost more than the taps themselves.

fn e5_shadow_lead(maps: texture_depth_2d_array, layer: u32, centre: vec2f, offset: vec2f,
                  depth_ref: f32, gradient: vec2f) -> f32 {
    let q = vec2i(floor(centre + offset));
    return textureLoad(maps, q, i32(layer), 0) - e5_receiver_depth(depth_ref, gradient, centre, q);
}

// Keep the normal offset, receiver plane, transmission and cascade blend.
// One nearest depth comparison replaces both the blocker search and PCF.
fn e5_shadow_raw(maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, layer: u32,
                 centre: vec2f, depth_ref: f32, gradient: vec2f, through: f32) -> f32 {
    if e5_shadow_lead(maps, layer, centre, vec2f(0.), depth_ref, gradient) <= 0. { return 1.; }
    return select(0., through, textureLoad(foliage, vec2i(floor(centre)), i32(layer), 0).r > 0.5);
}

// Four taps of the blocker search, read together: the sum of the distances by which casters lie in
// front of the receiver's plane, in depth, and their number. Outside the map a load yields the
// clear depth zero, which blocks nothing.
fn e5_shadow_search(maps: texture_depth_2d_array, layer: u32, centre: vec2f, rotation: mat2x2<f32>,
                    reach: f32, depth_ref: f32, gradient: vec2f, a: vec2f, b: vec2f, c: vec2f, d: vec2f) -> vec2f {
    let ahead = max(vec4f(0.), vec4f(
        e5_shadow_lead(maps, layer, centre, rotation * a * reach, depth_ref, gradient),
        e5_shadow_lead(maps, layer, centre, rotation * b * reach, depth_ref, gradient),
        e5_shadow_lead(maps, layer, centre, rotation * c * reach, depth_ref, gradient),
        e5_shadow_lead(maps, layer, centre, rotation * d * reach, depth_ref, gradient)));
    return vec2f(dot(ahead, vec4f(1.)), dot(select(vec4f(0.), vec4f(1.), ahead > vec4f(0.)), vec4f(1.)));
}

// The sum of four taps of the filter.
fn e5_shadow_four(
    maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, texels: sampler, layer: u32,
    centre: vec2f, depth_ref: f32, gradient: vec2f, rotation: mat2x2<f32>, radius: f32, through: f32,
    a: vec2f, b: vec2f, c: vec2f, d: vec2f,
) -> f32 {
    return e5_shadow_tap(maps, foliage, texels, layer, centre, depth_ref, gradient, centre + rotation * a * radius, through)
        + e5_shadow_tap(maps, foliage, texels, layer, centre, depth_ref, gradient, centre + rotation * b * radius, through)
        + e5_shadow_tap(maps, foliage, texels, layer, centre, depth_ref, gradient, centre + rotation * c * radius, through)
        + e5_shadow_tap(maps, foliage, texels, layer, centre, depth_ref, gradient, centre + rotation * d * radius, through);
}

// `half`: which four of the eight taps to take, 2 for all of them.
fn e5_shadow_one(
    c: ShadowCascade, radius: f32, filter_mode: u32,
    maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, texels: sampler,
    layer: u32, position: vec3<f32>, normal: vec3<f32>, rotation: mat2x2<f32>, through: f32, half: u32,
) -> f32 {
    let texel = c.metrics.z;
    let receiver = position + normal * texel;
    let clip = c.matrix * vec4f(receiver, 1.0);
    let uv = clip.xy * vec2f(0.5,-0.5) + vec2f(0.5);
    if any(uv < vec2f(0.0)) || any(uv >= vec2f(1.0)) || clip.z < 0.0 || clip.z > 1.0 {
        return 1.0;
    }
    let size = vec2f(textureDimensions(maps));
    let centre = uv * size;
    let depth_ref = clip.z + 0.35 * texel / c.metrics.w;
    let gradient = e5_receiver_gradient(c, normal, size);
    if wall_probe == 1u {
        return e5_shadow_raw(maps, foliage, layer, centre, depth_ref, gradient, through);
    }
    var penumbra = 1.25;
    if filter_mode > 0u {
        var found = e5_shadow_search(maps, layer, centre, rotation, clamp(radius * c.metrics.y / texel, 1.5, 16.0),
            depth_ref, gradient, E5_DISC[0], E5_DISC[1], E5_DISC[2], E5_DISC[3]);
        if filter_mode == 2u {
            let search = clamp(radius * c.metrics.y / texel, 1.5, 16.0);
            found += e5_shadow_search(maps, layer, centre, rotation, search, depth_ref, gradient,
                E5_DISC[4], E5_DISC[5], E5_DISC[6], E5_DISC[7]);
            found += e5_shadow_search(maps, layer, centre, rotation, search, depth_ref, gradient,
                E5_DISC[8], E5_DISC[9], E5_DISC[10], E5_DISC[11]);
            found += e5_shadow_search(maps, layer, centre, rotation, search, depth_ref, gradient,
                E5_DISC[12], E5_DISC[13], E5_DISC[14], E5_DISC[15]);
        }
        let distance_sum = found.x * c.metrics.w;
        let blockers = found.y;
        let metres = distance_sum / max(blockers, 1.0);
        penumbra = clamp(metres * radius / texel, 0.75, 16.0);
    }
    // Each half of the eight taps is a disc of its own.
    let second = half == 1u;
    var visibility = e5_shadow_four(maps, foliage, texels, layer, centre, depth_ref, gradient, rotation, penumbra, through,
        select(E5_DISC[0], E5_DISC[4], second), select(E5_DISC[1], E5_DISC[5], second),
        select(E5_DISC[2], E5_DISC[6], second), select(E5_DISC[3], E5_DISC[7], second));
    if half < 2u { return saturate(0.25 * visibility); }
    visibility = 0.125 * (visibility + e5_shadow_four(maps, foliage, texels, layer, centre, depth_ref, gradient,
        rotation, penumbra, through, E5_DISC[4], E5_DISC[5], E5_DISC[6], E5_DISC[7]));
    return saturate(visibility);
}

// own and following: the cascades of the layer and the one after it.
// x is visibility, y is the share of the far canopy model. The same
// interval controls the sunlight transition and the diffuse sky term.
// accumulated: the image gathers several frames. Neighbours and successive frames then take turns
// with the two halves of the filter.
fn e5_shadow_visibility(
    own: ShadowCascade, following: ShadowCascade, source: vec4f, control: vec4u,
    maps: texture_depth_2d_array, foliage: texture_2d_array<f32>, texels: sampler,
    position: vec3<f32>, normal: vec3<f32>,
    pixel: vec2<u32>, frame_index: u32, up: vec3<f32>, layer: u32, far_sun: f32,
    accumulated: bool,
) -> vec2f {
    if layer == control.x {
        return vec2f(far_sun, 1.);
    }
    let noise = fract(52.982 * fract(dot(vec2f(pixel), vec2f(0.06711,0.00584))));
    let angle = 6.2831853 * (noise + f32(frame_index & 15u) / 16.0);
    let axis = vec2f(cos(angle),sin(angle));
    let rotation = mat2x2f(axis,vec2f(-axis.y,axis.x));
    let through = e5_foliage_visibility(dot(source.xyz, up));
    let half = select(2u, (pixel.x + pixel.y + frame_index) & 1u, accumulated);
    let current = e5_shadow_one(own, source.w, control.w & 3u, maps, foliage, texels, layer, position, normal, rotation, through, half);
    let interval = own.metrics.xy;
    let weight = smoothstep(mix(interval.x,interval.y,0.9),interval.y,e5_shadow_distance(position));
    if weight == 0.0 {
        return vec2f(current, 0.);
    }
    if layer + 1u == control.x {
        return vec2f(mix(current, far_sun, weight), weight);
    }
    let next = e5_shadow_one(following, source.w, control.w & 3u, maps, foliage, texels, layer + 1u, position, normal, rotation, through, half);
    return vec2f(mix(current, next, weight), 0.);
}
