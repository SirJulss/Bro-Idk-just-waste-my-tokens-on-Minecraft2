// Energy-conserving bloom. The sampled view is the resolved scene or one
// completed mip. The storage view contains just the next mip.
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var target_level: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_bloom(@builtin(global_invocation_id) id: vec3<u32>) {
    let dst = textureDimensions(target_level);
    if any(id.xy >= dst) {
        return;
    }
    let src = textureDimensions(source);
    // Area average in integer units of 1/dst texel. In particular the odd
    // last row/column contributes its true share, even for the first ceil mip.
    let lo = id.xy * src;
    let hi = lo + src;
    let first = lo / dst;
    let end = (hi + dst - vec2<u32>(1u)) / dst;
    var sum = vec3<f32>(0.0);
    for (var y = first.y; y < end.y; y += 1u) {
        let wy = min(hi.y, (y + 1u) * dst.y) - max(lo.y, y * dst.y);
        for (var x = first.x; x < end.x; x += 1u) {
            let wx = min(hi.x, (x + 1u) * dst.x) - max(lo.x, x * dst.x);
            let tap = textureLoad(source, vec2<i32>(i32(x), i32(y)), 0);
            sum += f32(wx * wy) * tap.rgb;
        }
    }
    let average = sum / f32(src.x * src.y);
    textureStore(target_level, vec2<i32>(id.xy), vec4<f32>(average, 0.0));
}
