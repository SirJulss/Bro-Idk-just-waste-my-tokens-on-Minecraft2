#include "sky/common.wgsl"
#include "sky/solar_face.wgsl"

// LICHT C9. At full resolution the zero-mean cell term spans -4.97 to
// +3.78 percent. E4's local singular-value filter supplies its footprint.
const E5_CELL_CONTRAST: f32 = 0.0875;

// Bright, broken crescents just outside each penumbra, strongest towards
// the limb. Their orientation and extent are fixed in the emitting face.
fn solar_faculae(uv: vec2f, seed: u32) -> f32 {
    var light = 0.;
    for (var k = 0u; k < 3u; k++) {
        let spot = solar_spot(seed, k);
        let q = (uv - spot.xy) / spot.w;
        let r = length(q);
        if r > 0.98 && r < 1.65 {
            let outer = normalize(spot.xy);
            let across = dot(q, vec2f(-outer.y, outer.x));
            let outward = dot(q, outer);
            let centre = 1.24 + 0.12 * across - 0.08 * across * across;
            let arc = 1. - smoothstep(0.06, 0.26, abs(r - centre));
            let gap = smoothstep(0.05, 0.26, abs(across + 0.35));
            light += arc * gap * smoothstep(0.35, 1.05, outward);
        }
    }
    return light * (0.08 + 0.12 * dot(uv, uv));
}

fn e5_solar_profile(mu: f32, uv: vec2f, id: f32, texture: f32, granules: f32) -> f32 {
    let seed = u32(id);
    var value = solar_face_profile(mu, uv, id, texture, 0.);
    if granules > 0. {
        let cells = solar_granules(uv, seed) - SOLAR_GRANULE_MEAN;
        value *= 1. + E5_CELL_CONTRAST * granules * cells;
        value *= 1. + granules * solar_faculae(uv, seed);
    }
    return value;
}

fn solar_noise(p: vec2f, seed: u32) -> f32 {
    let cell = floor(p);
    let f = p - cell;
    let w = f * f * (3. - 2. * f);
    let a = mix(solar_hash(cell, seed).x, solar_hash(cell + vec2f(1., 0.), seed).x, w.x);
    let b = mix(solar_hash(cell + vec2f(0., 1.), seed).x, solar_hash(cell + vec2f(1., 1.), seed).x, w.x);
    return mix(a, b, w.y);
}

// Granulation for the surface view, about -0.5 to 0.5. Grains round one point in each square of a
// bent lattice, at the scales that span four to some twenty pixels: from afar it is a grain in
// the light, and near by no net of large cells stands out. `footprint` is a pixel in face UV.
fn solar_grain(uv: vec2f, seed: u32, footprint: f32) -> f32 {
    let bent = uv + 0.011 * sin(uv.yx * vec2f(23., 19.) + 1.7) + 0.0022 * sin(uv.yx * vec2f(67., 79.) + 0.4);
    var sum = 0.;
    var scale = 46.;
    for (var octave = 0u; octave < 4u; octave++) {
        let pixel = footprint * scale;
        let sharp = 1. - smoothstep(0.16, 0.42, pixel);
        if sharp <= 0. { break; }
        let share = sharp * mix(0.12, 1., smoothstep(0.015, 0.08, pixel));
        let p = bent * scale + 3.7;
        // The nearest of four squares. A missed neighbour is lost in the grain.
        let corner = floor(p - 0.5);
        var nearest = 2.;
        var light = 0.;
        for (var k = 0u; k < 4u; k++) {
            let cell = corner + vec2f(f32(k & 1u), f32(k >> 1u));
            let h = solar_hash(cell, seed + octave);
            let d = cell + 0.12 + 0.76 * h - p;
            let d2 = dot(d, d) * (0.75 + 0.6 * h.y);
            if d2 < nearest {
                nearest = d2;
                light = 0.55 + 0.45 * fract(h.x * 7.3);
            }
        }
        // Every grain has its own light, so that the grains show rather than the net between them.
        sum += share * (1.5 * light * (1. - smoothstep(0., 0.62, nearest)) - 0.62);
        scale *= 2.9;
    }
    return sum;
}

// The surface as a live eye near the sun sees it, in display-referred light: deep orange in the
// spots, gold towards the edges, a warm white in the middle and never the display's own white.
fn e5_sun_surface(mu: f32, uv: vec2f, id: f32, footprint: f32) -> vec3f {
    let seed = u32(id);
    let edge = max(abs(uv.x), abs(uv.y));
    // The same limb darkening as the face profile at its full pattern.
    var v = (0.4 + 0.6 * mu) * (1. - 0.2 * edge * edge) * (1. - 0.35 * edge * edge);
    for (var k = 0u; k < 3u; k++) {
        let spot = solar_spot(seed, k);
        let d = length(uv - spot.xy);
        if d > 2.4 * spot.w { continue; }
        v *= mix(0.30, 1., smoothstep(0.55 * spot.z, spot.z, d)) * mix(0.78, 1., smoothstep(spot.z, spot.w, d));
        // A bright field around every spot.
        v *= 1. + 0.1 * smoothstep(0.9 * spot.w, 1.2 * spot.w, d) * (1. - smoothstep(1.3 * spot.w, 2.4 * spot.w, d));
    }
    // Wide fields and their finer clouds. Turned octaves, or the lattice shows as squares.
    let turned = vec2f(0.8 * uv.x + 0.6 * uv.y, 0.8 * uv.y - 0.6 * uv.x);
    let field = 0.62 * solar_noise(uv * 3.1 + 13., seed) + 0.38 * solar_noise(turned * 8.3 + 29., seed);
    v *= 0.95 + 0.17 * smoothstep(0.3, 0.75, field);
    v *= 1. + 0.2 * solar_grain(uv, seed, footprint);
    let low = mix(vec3f(0.30, 0.055, 0.008), vec3f(1.05, 0.44, 0.10), smoothstep(0.08, 0.55, v));
    return mix(low, vec3f(1.75, 1.35, 0.88), smoothstep(0.40, 0.92, v));
}

// A soft glow that follows the silhouette and ends before the corona's own cut.
fn e5_sun_glow(distance: f32) -> vec3f {
    let g = distance / sky.solar.flux_width.w;
    let light = 0.12 * exp(-g / 0.035) + 0.05 * exp(-g / 0.16) + 0.012 * exp(-g / 0.5);
    return mix(vec3f(1., 0.40, 0.12), vec3f(1., 0.62, 0.32), exp(-g / 0.06)) * (light * (1. - smoothstep(1., 2.4, g)));
}

// The halo around a blazing sun, the cube's and the point's alike (splat.wgsl): below white, and
// its height and width fall steadily with the flux before exposure. `gap` is the distance from
// the silhouette or the point in pixels, `cube` the projected edge, `end` where it has to vanish.
// The flux scale is about 1.1 from Heimat and 0 at two thousand times that distance (A).
fn solar_flux_scale(flux: f32) -> f32 {
    return clamp(0.05 * log2(max(flux, 1e-30)), 0., 1.2);
}
fn solar_halo(near: f32, gap: f32, cube: f32, end: f32) -> vec3f {
    let wide = 0.6 + 3.2 * near * near + 0.1 * cube;
    let taper = max(0., 1. - gap * gap / (end * end));
    let light = pow(1. + gap * gap / (wide * wide), -1.5);
    return mix(vec3f(1., 0.62, 0.34), vec3f(1., 0.90, 0.74), light) * (0.42 * min(1., near) * light * taper * taper);
}

// The fire along one cube edge. X runs along it and Y away from the body, both in half edges.
// `pixel` is the size of a pixel there. X light, Y heat.
fn solar_edge_fire(x: f32, y: f32, edge: u32, pixel: f32) -> vec2f {
    // Short flames stand along the whole edge, in tufts.
    let tuft = solar_noise(vec2f(x * 11., 0.5), edge + 40u);
    let blade = solar_noise(vec2f(x * 95. + 14. * y, y * 60.), edge + 41u);
    let tall = 0.004 + 0.022 * tuft * blade;
    var light = 0.8 * (1. - smoothstep(0.25 * tall, tall + pixel, y));
    for (var k = 0u; k < 5u; k++) {
        let a = solar_hash(vec2f(f32(k), 3.), edge + 50u);
        let b = solar_hash(vec2f(f32(k), 8.), edge + 50u);
        let size = 0.03 + 0.13 * a.y * a.y;
        let q = vec2f(x - (f32(k) + 0.15 + 0.7 * a.x) * 0.4, y) / size;
        if abs(q.x) > 1.9 || q.y > 2.2 || b.x < 0.18 { continue; }
        let seed = 16u * edge + k + 60u;
        let warp = vec2f(solar_noise(q * 2.1 + 7., seed), solar_noise(q * 2.1 + 31., seed)) - 0.5;
        let p = q + 0.42 * warp + vec2f(0.7 * (b.y - 0.5) * q.y, 0.);
        var fire = 0.;
        if b.x < 0.72 {
            // An arch of separate threads. One leg is bright, the other one dissolves.
            let d = length(vec2f(p.x, p.y / (0.75 + b.x)));
            let turn = atan2(p.y, p.x);
            let thread = smoothstep(0.35, 0.75, solar_noise(vec2f(d * 17., turn * 2.6), seed + 1u));
            let wide = 0.07 + 0.2 * solar_noise(vec2f(turn * 2.2, 4.), seed + 2u);
            let arch = 1. - smoothstep(0.2 * wide, wide + pixel / size, abs(d - 0.9));
            let veil = 0.16 * (1. - smoothstep(0.1, 0.6, abs(d - 0.65))) * solar_noise(p * vec2f(7., 2.5), seed + 3u);
            let leg = mix(1., 0.1, smoothstep(-0.5, 0.9, select(-p.x, p.x, b.y > 0.5)));
            fire = (arch * (0.12 + 0.95 * thread) + veil) * leg;
        } else {
            // A surge that leans over and frays.
            let across = abs(p.x - 0.35 * (b.y - 0.5) * q.y * q.y) / (0.16 + 0.24 * q.y);
            let thread = smoothstep(0.25, 0.8, solar_noise(vec2f(p.x * 9., p.y * 1.7), seed + 4u));
            fire = (1. - smoothstep(0.2, 1., across)) * (0.15 + 0.85 * thread);
        }
        let rise = exp(-1.3 * q.y) + 0.16;
        light += 1.25 * fire * rise * (1. - smoothstep(1., 2.1, q.y)) * smoothstep(3., 10., size / pixel);
    }
    return vec2f(light, saturate(light * exp(-5. * y)));
}

// C19. Project onto the plane through the directed edge chord. The normal pointing away from the
// solar centre selects its exterior. The distances of the two ends undo the perspective, so the
// flames stay at their places on the cube's edge from every side.
fn solar_prominences(ray: vec3f) -> vec3f {
    var colour = vec3f(0.);
    for (var i = 0u; i < u32(sky.solar.params.y); i++) {
        let a = sky.solar.arcs[2u * i];
        let b = sky.solar.arcs[2u * i + 1u];
        let chord = b.xyz - a.xyz;
        let bisector = a.xyz + b.xyz;
        let denom = dot(ray, bisector);
        if denom <= 0.00001 { continue; }
        let local = ray * (dot(a.xyz, bisector) / denom) - a.xyz;
        let t = dot(local, chord) / max(dot(chord, chord), 1e-12);
        if t <= 0. || t >= 1. { continue; }
        var normal = normalize(cross(a.xyz, chord));
        if dot(sky.solar.source.xyz, normal) > 0. { normal = -normal; }
        let along = t * a.w / (t * a.w + (1. - t) * b.w);
        let distance = length(mix(a.xyz * a.w, b.xyz * b.w, along));
        let y = dot(local, normal) * distance;
        let pixel = distance / sky.viewport.z;
        if y <= 0. || y > 0.36 || pixel > 0.03 { continue; }
        let code = (bitcast<u32>(sky.solar.texture.w) >> (5u * i)) & 31u;
        let x = 2. * select(along, 1. - along, code >= 16u);
        let fire = solar_edge_fire(x, y, code & 15u, pixel);
        colour += mix(vec3f(0.95, 0.10, 0.015), vec3f(1.25, 0.42, 0.09), fire.y) * fire.x;
    }
    return colour;
}
