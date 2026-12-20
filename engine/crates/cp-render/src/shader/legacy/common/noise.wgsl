// Value noise for shading: smooth pseudo-random values between the points of an integer
// lattice, from integer hashing alone (no textures), so every GPU computes the same values. It
// only shades surfaces and the sky; no simulation reads it.

// The two multipliers of a lattice point's coordinates in its hash.
const LATTICE_X: u32 = 0x8da6b343u;
const LATTICE_Y: u32 = 0xd8163841u;

// The value in 0..1 of the lattice point whose coordinates, each times its multiplier
// (LATTICE_X, LATTICE_Y, wrapping), are `hx` and `hy`.
fn lattice_hash(hx: u32, hy: u32) -> f32 {
    var h = hx ^ hy;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = h ^ (h >> 12u);
    // The low 16 bits as a float, exactly: the float with these bits as its mantissa is
    // 2^23 + (h & 0xffff). The same value as f32(h & 0xffffu), without a conversion
    // instruction (a quarter-rate operation on some GPUs).
    let low = bitcast<f32>(0x4b000000u | (h & 0xffffu)) - 8388608.0;
    return low * (1.0 / 65535.0);
}

// A value in 0..1 for the lattice point `p`.
fn lattice_value(p: vec2<i32>) -> f32 {
    return lattice_hash(bitcast<u32>(p.x) * LATTICE_X, bitcast<u32>(p.y) * LATTICE_Y);
}

// Smooth noise in 0..1 with one lattice cell per unit of `p`: the lattice values blended with
// the smoothstep of the position inside the cell. The hashes of the four corners share their
// products: (x + 1) * LATTICE_X = x * LATTICE_X + LATTICE_X in wrapping arithmetic, so every
// corner gets exactly the value of `lattice_value`.
fn value_noise(p: vec2<f32>) -> f32 {
    let cell = floor(p);
    let f = p - cell;
    let w = f * f * (3.0 - 2.0 * f);
    let i = vec2<i32>(cell);
    let x0 = bitcast<u32>(i.x) * LATTICE_X;
    let y0 = bitcast<u32>(i.y) * LATTICE_Y;
    let x1 = x0 + LATTICE_X;
    let y1 = y0 + LATTICE_Y;
    let a = lattice_hash(x0, y0);
    let b = lattice_hash(x1, y0);
    let c = lattice_hash(x0, y1);
    let d = lattice_hash(x1, y1);
    return mix(mix(a, b, w.x), mix(c, d, w.x), w.y);
}
