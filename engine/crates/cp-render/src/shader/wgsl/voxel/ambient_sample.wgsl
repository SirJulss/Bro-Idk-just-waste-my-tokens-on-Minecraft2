// LICHT §5.1. Packed RGBA stores a 2 × 2 tile of AO samples.
fn e5_ao_texel(mask: texture_2d<f32>, pixel: vec2u) -> f32 {
    let channel = (pixel.x & 1u) + 2u * (pixel.y & 1u);
    return textureLoad(mask,vec2i(pixel / 2u),0)[channel];
}

fn e5_gtao_visibility(mask: texture_2d<f32>, depth: texture_depth_2d,
                      pixel: vec2u, divisor: u32) -> f32 {
    if divisor <= 1u {
        return e5_ao_texel(mask,pixel);
    }
    let z = textureLoad(depth,vec2i(pixel),0);
    if z <= 0.0 { return 1.0; }
    let last = textureDimensions(depth) - vec2u(1u);
    let uv = (vec2f(pixel) - vec2f(1.0)) * 0.5;
    let base = vec2i(floor(uv));
    let f = fract(uv);
    var total = 0.0;
    var sum = 0.0;
    for (var i = 0u; i < 4u; i += 1u) {
        let offset = vec2i(i32(i & 1u),i32(i >> 1u));
        let p = vec2u(clamp(base + offset, vec2i(0), vec2i(last/2u)));
        let q = min(2u * p + vec2u(1u),last);
        let sample_z = textureLoad(depth,vec2i(q),0);
        let bilinear = select(vec2f(1.0)-f,f,offset != vec2i(0));
        let weight = bilinear.x * bilinear.y * saturate(1.0 - 20.0 * abs(z-sample_z) / z);
        sum += e5_ao_texel(mask,p) * weight;
        total += weight;
    }
    return select(1.0,sum/max(total,1e-5),total > 1e-5);
}

// GTAO multi-bounce approximation in linear albedo.
fn e5_multi_bounce(visibility: f32, albedo: vec3f) -> vec3f {
    let a = 2.0404 * albedo - vec3f(0.3324);
    let b = -4.7951 * albedo + vec3f(0.6417);
    let c = 2.7552 * albedo + vec3f(0.6903);
    return saturate(max(vec3f(visibility), ((visibility*a + b)*visibility + c)*visibility));
}

// LICHT §5.2. The camera's cell coordinate modulo each toroidal level
// including its fractional part, then the cell size in metres.
struct ClipmapFrame {
    eye: array<vec4f,4>,
    // Side in cells, level count, frame number, update flags.
    shape: vec4u,
}

// Coordinates in the current window and offsets from its origin are
// always in [-n/2, 3n/2). One correction avoids two vector remainders.
fn e5_wrap(cell: vec3i, n: vec3i) -> vec3i {
    let positive = select(cell,cell+n,cell<vec3i(0));
    return select(positive,positive-n,positive>=n);
}

fn e5_cell(state: ClipmapFrame, cell: vec3i, level: u32) -> vec3i {
    let n = i32(state.shape.x);
    let wrapped = e5_wrap(cell,vec3i(n));
    return wrapped + vec3i(0,0,i32(level)*n);
}

fn e5_eye_visibility(state: ClipmapFrame, volume: texture_3d<f32>) -> f32 {
    if state.shape.y == 0u { return 1.0; }
    let base = vec3i(floor(state.eye[0].xyz - vec3f(0.5)));
    var visibility = 0.0;
    for (var i = 0u; i < 8u; i += 1u) {
        let offset = vec3i(i32(i & 1u),i32((i >> 1u) & 1u),i32(i >> 2u));
        visibility += textureLoad(volume,e5_cell(state,base+offset,0u),0).a;
    }
    return visibility * 0.125;
}

// RGB is stored as sqrt(radiance / 4). Decode before filtering, including
// at the wrap seam and at a level boundary. Alpha is already linear.
fn e5_block_radiance(code: vec3f) -> vec3f {
    return 4.0 * code * code;
}

fn e5_clip_linear(state: ClipmapFrame, volume: texture_3d<f32>,
                  point: vec3f, level: u32) -> vec4f {
    let p = point - vec3f(0.5);
    let base = vec3i(floor(p));
    let fraction = fract(p);
    let lower = vec3i(floor(state.eye[level].xyz)) - vec3i(i32(state.shape.x)/2);
    let upper = lower + vec3i(i32(state.shape.x)-1);
    var value = vec4f(0.0);
    for (var i = 0u; i < 8u; i += 1u) {
        let offset = vec3i(i32(i & 1u),i32((i >> 1u) & 1u),i32(i >> 2u));
        let weight = select(vec3f(1.0)-fraction,fraction,offset != vec3i(0));
        let cell = clamp(base+offset,lower,upper);
        let rgba = textureLoad(volume,e5_cell(state,cell,level),0);
        value += vec4f(e5_block_radiance(rgba.rgb),rgba.a) * (weight.x*weight.y*weight.z);
    }
    return value;
}

// The position is camera-relative in metres. Outside the last level the
// local light field vanishes and sky visibility tends to one.
fn e5_clipmap_sample(state: ClipmapFrame, volume: texture_3d<f32>,
                     position: vec3f, normal: vec3f) -> vec4f {
    var value = vec4f(0.0);
    var remaining = 1.0;
    for (var level = 0u; level < state.shape.y; level += 1u) {
        let eye = state.eye[level];
        let point = eye.xyz + position / eye.w + 0.5 * normal;
        let reach = abs(point - floor(eye.xyz));
        let edge = 0.5 * f32(state.shape.x) - max(reach.x,max(reach.y,reach.z));
        if edge > 0.0 {
            let weight = remaining * saturate(edge * 0.125);
            value += weight * e5_clip_linear(state,volume,point,level);
            remaining -= weight;
            if remaining <= 0.0 { break; }
        }
    }
    return value + vec4f(0.0,0.0,0.0,remaining);
}
