#include "sky/splat.wgsl"

// Four ordered dispatches in one map-only graph pass. Phase zero projects
// the whole catalogue once. Integer sums make the following scatter order free.
struct Projected {
    flux: vec3f,
    glare: f32,
    centre: vec2f,
    core_scale: f32,
    score: u32,
}
struct Ranking {
    cutoff: u32,
    last: u32,
    count: atomic<u32>,
    pad: u32,
    winners: array<u32, 256>,
}
@group(1) @binding(0) var<uniform> control: vec4u; // phase, catalogue count, pixel count
// StarVertex has a 24-byte stride. Avoid alignment padding around vec3 fields.
@group(1) @binding(1) var<storage, read> catalogue: array<f32>;
@group(1) @binding(2) var<storage, read_write> projected: array<Projected>;
@group(1) @binding(3) var<storage, read_write> ranking: Ranking;
@group(1) @binding(4) var<storage, read_write> bins: array<atomic<u32>>;

fn project_star(index: u32) -> Projected {
    let i = index * 6u;
    let offset = vec3f(catalogue[i], catalogue[i+1u], catalogue[i+2u]);
    let home_flux = vec3f(catalogue[i+3u], catalogue[i+4u], catalogue[i+5u]);
    let relative = (offset - sky.eye_hi.xyz) - sky.eye_lo.xyz;
    let distance2 = dot(relative, relative);
    if distance2 <= 0. { return Projected(); }
    let flux = home_flux * (dot(offset, offset) / distance2);
    if max_rgb(flux) < sky.stars.x { return Projected(); }
    let dir = (sky.galaxy_to_render * vec4f(relative * inverseSqrt(distance2), 0.)).xyz;
    let exposed = flux * extinction(dir) * (sky.viewport.w * sky.stars.y * (1. - sky.stars.z));
    let s = project(0u, dir, exposed, 0., true, false, 0.);
    let score = select(0u, bitcast<u32>(max_rgb(s.flux)), s.glare > 0.);
    return Projected(s.flux, s.glare, s.centre, s.core_scale, score);
}

// Radix selection of the 256th largest positive float, using the monotonic
// bit representation. One workgroup, no global barriers during selection.
var<workgroup> histogram: array<atomic<u32>, 256>;
var<workgroup> prefix: u32;
var<workgroup> remaining: u32;
var<workgroup> ties: u32;
var<workgroup> exhausted: u32;

fn select_glare(lane: u32) {
    if lane == 0u {
        remaining = 256u;
        prefix = 0u;
        exhausted = 0u;
    }
    workgroupBarrier();
    for (var level = 0u; level < 4u; level++) {
        atomicStore(&histogram[lane], 0u);
        workgroupBarrier();
        let shift = 24u - 8u * level;
        let mask = ~(0xffffffffu >> (8u * level));
        if exhausted == 0u {
            for (var i = lane; i < control.y; i += 256u) {
                let key = projected[i].score;
                if key > 0u && (key & mask) == prefix {
                    atomicAdd(&histogram[(key >> shift) & 255u], 1u);
                }
            }
        }
        workgroupBarrier();
        if lane == 0u && exhausted == 0u {
            exhausted = 1u;
            for (var n = 256u; n > 0u; n--) {
                let k = n - 1u;
                let count = atomicLoad(&histogram[k]);
                if count >= remaining {
                    prefix |= k << shift;
                    ties = count;
                    exhausted = 0u;
                    break;
                }
                remaining -= count;
            }
        }
        workgroupBarrier();
    }
    if lane == 0u {
        ranking.cutoff = prefix;
        ranking.last = 0xffffffffu;
        // Exact ties at the cutoff go to the earlier catalogue indices.
        if prefix > 0u && ties > remaining {
            var needed = remaining;
            for (var i = 0u; i < control.y; i++) {
                if projected[i].score == prefix {
                    needed--;
                    if needed == 0u {
                        ranking.last = i;
                        break;
                    }
                }
            }
        }
    }
}

// One Q26 low word per colour, plus three independent ten-bit carries.
// The low word wraps at 64. ceil(60000 / 64) = 938 fits in ten bits and
// already exceeds the final HDR clamp. A carry update is at most 938 more,
// so the per-channel intermediate cannot overflow u32 or spill to a neighbour.
fn add_carries(word: u32, increment: vec3u) {
    loop {
        let old = atomicLoad(&bins[word]);
        let upper = (vec3u(old) >> vec3u(0, 10, 20)) & vec3u(1023);
        let next = min(vec3u(938), upper + increment);
        let packed = next.x | (next.y << 10u) | (next.z << 20u);
        if packed == old || atomicCompareExchangeWeak(&bins[word], old, packed).exchanged {
            break;
        }
    }
}

fn deposit(pixel: vec2i, value: vec3f, residual: vec3f) -> vec3f {
    if any(pixel < vec2i(0)) || any(pixel >= vec2i(sky.viewport.xy)) { return residual; }
    let t = transmittance(pixel);
    if t <= 0. { return residual; }
    let visible = t * solar_mask(vec2f(pixel) + 0.5, 0.);
    let rgb = clamp(value * visible, vec3f(0.), vec3f(60000.));
    let upper = vec3u(rgb * (1. / 64.));
    let scaled = (rgb - vec3f(upper) * 64.) * 67108864. + residual;
    let low = vec3u(round(scaled));
    let word = (u32(pixel.y) * u32(sky.viewport.x) + u32(pixel.x)) * 4u;
    let old = vec3u(atomicAdd(&bins[word], low.x),
                    atomicAdd(&bins[word+1u], low.y),
                    atomicAdd(&bins[word+2u], low.z));
    let carry = upper + select(vec3u(0), vec3u(1), old > (vec3u(0xffffffffu) - low));
    if any(carry > vec3u(0)) { add_carries(word + 3u, carry); }
    return scaled - vec3f(low);
}

fn scatter_core(index: u32) {
    let s = projected[index];
    if s.core_scale <= 0. { return; }
    var scale = s.core_scale;
    if s.score > 0u {
        if s.score > ranking.cutoff || (s.score == ranking.cutoff && index <= ranking.last) {
            let slot = atomicAdd(&ranking.count, 1u);
            if slot < 256u { ranking.winners[slot] = index; }
        } else {
            // Return the unspent glare share to the integrated core.
            scale /= 1. - s.glare;
        }
    }
    let origin = floor(s.centre) - 2.;
    let start = origin - s.centre;
    var taps: array<vec2f, 5>;
    var prior = cdf(start);
    for (var k = 0u; k < 5u; k++) {
        let next = cdf(start + f32(k + 1u));
        taps[k] = next - prior;
        prior = next;
    }
    for (var y = 0u; y < 5u; y++) {
        for (var x = 0u; x < 5u; x++) {
            let p = vec2i(origin) + vec2i(i32(x), i32(y));
            _ = deposit(p, s.flux * (scale * taps[x].x * taps[y].y), vec3f(0.));
        }
    }
}

// Carry rounding error along each row. This bounds total quantisation error
// to (33 + 25) half LSBs per channel including the 25 independent core taps.
fn scatter_glare(job: u32) {
    let slot = job / 33u;
    if slot >= atomicLoad(&ranking.count) { return; }
    let s = projected[ranking.winners[slot]];
    let origin = vec2i(floor(s.centre)) - vec2i(16);
    var residual = vec3f(0.);
    for (var x = 0; x < 33; x++) {
        let p = origin + vec2i(x, i32(job % 33u));
        let delta = vec2f(p) + 0.5 - s.centre;
        let r2 = dot(delta, delta);
        if r2 <= 256. {
            let weight = s.glare * 0.11959442 * pow(1. + r2 * 0.25, -2.5);
            residual = deposit(p, s.flux * weight, residual);
        }
    }
}

@compute @workgroup_size(256)
fn cs_bins(@builtin(global_invocation_id) id: vec3u) {
    let i = id.x;
    switch control.x {
        case 0u: {
            if i == 0u { atomicStore(&ranking.count, 0u); }
            if i < control.z {
                atomicStore(&bins[i], 0u);
                atomicStore(&bins[i + control.z], 0u);
                atomicStore(&bins[i + 2u * control.z], 0u);
                atomicStore(&bins[i + 3u * control.z], 0u);
            }
            if i < control.y { projected[i] = project_star(i); }
        }
        case 1u: { select_glare(i); }
        case 2u: { if i < control.y { scatter_core(i); } }
        default: { scatter_glare(i); }
    }
}
