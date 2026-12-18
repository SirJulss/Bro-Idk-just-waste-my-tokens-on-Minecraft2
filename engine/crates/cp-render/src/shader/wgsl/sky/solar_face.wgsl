// Each column is one inward edge equation at the pixel centre: (dx, dy, d).
// Clip the unit pixel square in its own coordinates before integrating radiance.
struct SolarPixel {
    points: array<vec2f, 8>,
    count: u32,
    centroid: vec2f,
    coverage: f32,
}

fn solar_clip_pixel(edges: mat4x3f) -> SolarPixel {
    var pixel: SolarPixel;
    var interior = true;
    for (var i = 0u; i < 4u; i++) {
        let edge = edges[i];
        let span = 0.5 * (abs(edge.x) + abs(edge.y));
        if edge.z <= -span { return pixel; }
        interior = interior && edge.z >= span;
    }
    pixel.points[0] = vec2f(-0.5, -0.5);
    pixel.points[1] = vec2f(0.5, -0.5);
    pixel.points[2] = vec2f(0.5, 0.5);
    pixel.points[3] = vec2f(-0.5, 0.5);
    pixel.count = 4u;
    if interior {
        pixel.coverage = 1.;
        return pixel;
    }
    for (var i = 0u; i < 4u; i++) {
        let n = edges[i].xy;
        if edges[i].z >= 0.5 * (abs(n.x) + abs(n.y)) {
            continue;
        }
        var out: array<vec2f, 8>;
        var k = 0u;
        var a = pixel.points[pixel.count - 1u];
        var da = dot(n, a) + edges[i].z;
        for (var j = 0u; j < 8u; j++) {
            if j >= pixel.count { break; }
            let b = pixel.points[j];
            let db = dot(n, b) + edges[i].z;
            if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
                out[k] = mix(a, b, da / (da - db));
                k++;
            }
            if db >= 0. {
                out[k] = b;
                k++;
            }
            a = b;
            da = db;
        }
        if k < 3u {
            return pixel;
        }
        pixel.points = out;
        pixel.count = k;
    }
    var area = 0.;
    var centroid = vec2f(0);
    var a = pixel.points[pixel.count - 1u];
    for (var j = 0u; j < 8u; j++) {
        if j >= pixel.count { break; }
        let b = pixel.points[j];
        let cross_ab = a.x * b.y - a.y * b.x;
        area += cross_ab;
        centroid += (a + b) * cross_ab;
        a = b;
    }
    if area > 0. {
        pixel.centroid = centroid / (3. * area);
        pixel.coverage = 0.5 * area;
    }
    return pixel;
}

// The sun's surface pattern (beauty round 1, action 5), keyed by face (`seed`, 0..5) and face UV,
// so it turns with the cube. Three sunspots per face, a dark umbra in a grey penumbra, given as
// (u, v, umbra radius, penumbra radius); the first of each face is the spot of earlier versions.
// `solar.rs` keeps the same table.
fn solar_spot(seed: u32, k: u32) -> vec4f {
    var spots = array<vec4f, 18>(
        vec4f(-0.21, 0.04, 0.045, 0.085), vec4f(0.45, 0.52, 0.06, 0.11), vec4f(-0.55, -0.47, 0.035, 0.07),
        vec4f(-0.09, -0.015, 0.045, 0.085), vec4f(0.31, -0.58, 0.06, 0.11), vec4f(-0.42, 0.55, 0.035, 0.07),
        vec4f(0.03, -0.07, 0.045, 0.085), vec4f(-0.62, 0.21, 0.06, 0.11), vec4f(0.48, 0.61, 0.035, 0.07),
        vec4f(0.15, -0.125, 0.045, 0.085), vec4f(-0.38, -0.55, 0.06, 0.11), vec4f(0.6, 0.33, 0.035, 0.07),
        vec4f(0.27, -0.18, 0.045, 0.085), vec4f(-0.4, 0.46, 0.06, 0.11), vec4f(-0.52, -0.35, 0.035, 0.07),
        vec4f(0.39, -0.235, 0.045, 0.085), vec4f(-0.25, 0.58, 0.06, 0.11), vec4f(0.58, 0.47, 0.035, 0.07),
    );
    return spots[min(seed, 5u) * 3u + k];
}

fn solar_spot_shade(uv: vec2f, spot: vec4f) -> f32 {
    let d = length(uv - spot.xy);
    return mix(0.30, 1., smoothstep(0.55 * spot.z, spot.z, d)) * mix(0.78, 1., smoothstep(spot.z, spot.w, d));
}

// A sun too small to resolve the spots' parts (`texture` 0) shows each face's first spot as the
// soft spot of earlier versions, which its pixel quadrature integrates as the CPU normalisation
// does; with the pattern (`texture` 1) all three spots show umbra and penumbra.
fn solar_spots(uv: vec2f, seed: f32, texture: f32) -> f32 {
    let s = u32(seed);
    let first = solar_spot(s, 0u);
    let d = uv - first.xy;
    let soft = 1. - 0.32 * exp(-180. * dot(d, d));
    let shaded = solar_spot_shade(uv, first) * solar_spot_shade(uv, solar_spot(s, 1u))
        * solar_spot_shade(uv, solar_spot(s, 2u));
    return mix(soft, shaded, texture);
}

fn solar_hash(cell: vec2f, seed: u32) -> vec2f {
    let c = vec2i(cell);
    var h = (bitcast<u32>(c.x) * 0x8da6b343u) ^ (bitcast<u32>(c.y) * 0xd8163841u) ^ (seed * 0xcb1ab31fu);
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return vec2f(f32(h & 0xffffu), f32(h >> 16u)) / 65535.;
}

// Granulation: bright cells around one point anywhere in each square of a lattice, 40 across a
// face, parted by dark lanes where the nearest two points are about equally near (Worley
// F2 - F1). The full jitter leaves no trace of the lattice's period; anchored to the face; 0 in
// the lanes, 1 in the cells' middles, SOLAR_GRANULE_MEAN on average.
const SOLAR_GRANULE_MEAN: f32 = 0.5675;
fn solar_granules(uv: vec2f, seed: u32) -> f32 {
    let p = uv * 20.;
    let cell = floor(p);
    let f = p - cell;
    var d1 = 8.;
    var d2 = 8.;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let o = vec2f(f32(i), f32(j));
            let q = o + solar_hash(cell + o, seed) - f;
            let d = dot(q, q);
            if d < d1 {
                d2 = d1;
                d1 = d;
            } else if d < d2 {
                d2 = d;
            }
        }
    }
    return smoothstep(0., 0.4, sqrt(d2) - sqrt(d1));
}

// §6.4's face profile times the pattern: the spots (`solar_spots`), the granulation (mean-free,
// 28 % of the lane function) and a further darkening towards the face's edges, the last two only
// as far as `texture` (0..1) has them, which the sky fades in as the cells grow to several pixels
// (`solar.rs`) and mirror rays leave at 0. Granules additionally need a local
// projected footprint: a resolved sun can still have a foreshortened face.
fn solar_face_profile(mu: f32, uv: vec2f, seed: f32, texture: f32, granules: f32) -> f32 {
    let edge = max(abs(uv.x), abs(uv.y));
    var detail = solar_spots(uv, seed, texture) * (1. - 0.35 * texture * edge * edge);
    if granules > 0. {
        detail *= 1. + 0.28 * granules * (solar_granules(uv, u32(seed)) - SOLAR_GRANULE_MEAN);
    }
    return (0.4 + 0.6 * mu) * (1. - 0.2 * edge * edge) * detail;
}
