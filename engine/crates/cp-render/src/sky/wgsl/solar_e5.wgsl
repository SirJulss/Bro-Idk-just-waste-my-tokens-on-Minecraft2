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

// C19. Project onto the plane through the directed edge chord. The normal
// pointing away from the solar centre selects its exterior. Chords too
// short for one resolved loop fade out before their strands alias.
fn solar_prominences(ray: vec3f) -> vec3f {
    var light = 0.;
    for (var i = 0u; i < u32(sky.solar.params.y); i++) {
        let a = sky.solar.arcs[2u * i];
        let b = sky.solar.arcs[2u * i + 1u];
        let chord = b.xyz - a.xyz;
        let span = length(chord);
        let radius = b.w * span;
        let pixels = radius * sky.viewport.z;
        if pixels <= 4. { continue; }
        let bisector = a.xyz + b.xyz;
        let denom = dot(ray, bisector);
        if denom <= 0.00001 { continue; }
        let local = ray * (dot(a.xyz, bisector) / denom) - a.xyz;
        let x = (dot(local, chord) / (span * span) - a.w) / b.w;
        if abs(x) > 1.4 { continue; }
        var normal = normalize(cross(a.xyz, chord));
        if dot(sky.solar.source.xyz, normal) > 0. { normal = -normal; }
        let height = dot(local, normal) / radius;
        if height <= 0. || height > 2. { continue; }
        let y = height / 1.32;
        let shear = x + 0.16 * y * y;
        let d = length(vec2f(shear, y));
        let inner = length(vec2f(shear - 0.09 * y, y * 1.08));
        let aa = 0.64 / pixels;
        let outer = 1. - smoothstep(0.025, 0.068 + aa, abs(d - 1.));
        let return_arc = 1. - smoothstep(0.014, 0.042 + aa, abs(inner - 0.82));
        let veil = 1. - smoothstep(0.05, 0.29, abs(d - 0.92));
        let filaments = 0.13 * outer + 0.07 * return_arc + 0.018 * veil;
        light += smoothstep(4., 12., pixels) * filaments * (0.76 + 0.24 * x * x);
    }
    return vec3f(1., 0.29, 0.085) * (light * sky.solar.texture.x);
}
