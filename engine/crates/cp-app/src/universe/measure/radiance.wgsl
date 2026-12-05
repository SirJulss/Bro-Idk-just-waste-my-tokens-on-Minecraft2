@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var sky: texture_2d<f32>;

@vertex fn vertex(@builtin(vertex_index) v: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(vec2<f32>(f32((v << 1u) & 2u), f32(v & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}

// Two RGBA8 pixels preserve the IEEE bits of the two linear-light measurements.
@fragment fn fragment(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let coord = vec2<i32>(i32(p.x) / 2 + X_OFFSET, i32(p.y) + Y_OFFSET);
    let rgb = select(textureLoad(scene, coord, 0).rgb, textureLoad(sky, coord, 0).rgb, (u32(p.x) & 1u) != 0u);
    return unpack4x8unorm(bitcast<u32>(dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722))));
}
