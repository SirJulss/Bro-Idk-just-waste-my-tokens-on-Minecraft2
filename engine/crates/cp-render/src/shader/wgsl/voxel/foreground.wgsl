// LICHT §7.2. Both the scaled resolve and the diagnostic pass query the
// same jittered footprint. The native pass keeps the raster's own pixel.
fn e5_render_source(uv: vec2f, viewport: vec2f, jitter_ndc: vec2f) -> vec2f {
    let jitter = jitter_ndc * vec2f(0.5, -0.5);
    return (uv + jitter) * viewport;
}

// Max reversed-Z in the output pixel's footprint. Prefer the texel closest to
// the sample in a tie. The same texel supplies material, slot and object motion.
fn foreground(source: vec2f, scale: vec2f, scene_depth: texture_depth_2d) -> vec2i {
    let center = vec2i(floor(source));
    let last = vec2i(textureDimensions(scene_depth)) - 1;
    let radius = 0.5 * (1.0 + scale);
    var best = clamp(center, vec2i(0), last);
    var nearest = -1.0;
    var distance2 = 1e9;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let q = center + vec2i(x, y);
            let d = vec2f(q) + 0.5 - source;
            if all(abs(d) < radius) {
                let p = clamp(q, vec2i(0), last);
                let z = textureLoad(scene_depth, p, 0);
                let r2 = dot(d, d);
                if z > nearest || (z == nearest && r2 < distance2) {
                    nearest = z;
                    distance2 = r2;
                    best = p;
                }
            }
        }
    }
    return best;
}
