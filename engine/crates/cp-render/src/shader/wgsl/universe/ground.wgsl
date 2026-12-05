// The per-body chart extent and texel scale; the single-set shader reads its frame uniform.
@group(1) @binding(5) var<uniform> ground_sets: array<array<vec4<f32>, 2>, 16>;

fn ground_address(map_texture: texture_2d_array<f32>, face: u32, flags: u32, chart: vec2f, uv: vec2f) -> vec3f {
    let count = u32(ground_sets[0][1].w);
    if count > 1u {
        let requested = (flags >> 16u) & 15u;
        let index = select(0u, requested, requested < count);
        let map = ground_sets[index][0];
        let origin = ground_sets[index][1];
        let texel = (chart + vec2f(map.x)) * map.y * map.w;
        let centre = clamp(texel, vec2f(0.5), vec2f(map.w - 0.5));
        return vec3f((origin.xy + centre) / vec2f(textureDimensions(map_texture)), origin.z + f32(face));
    }
    return vec3f(uv, f32(face));
}
