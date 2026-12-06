// The Hi-Z pyramid of two-phase occlusion culling (contract §5.3; docs/STREAMING.md §6.6):
// R32Float, mip 0 of ceil(W/2) x ceil(H/2), each texel the minimum (the farthest depth,
// reversed Z) of the texels of the finer level it covers. Texel i of a level covers texels 2i
// and 2i + 1 of the finer one; the last texel of a level also every finer texel beyond them.
// One dispatch per level, each writing through a single-mip storage view; the rule is
// cp_render::voxel::hiz::hiz_cover, the CPU reference hiz_reference.

// hiz_depth: the depth buffer.
@group(0) @binding(0) var depth_texture: texture_depth_2d;
// hiz_reduce: the finer level.
@group(0) @binding(1) var finer: texture_2d<f32>;
// The level written.
@group(0) @binding(2) var level: texture_storage_2d<r32float, write>;

const HIZ_GROUP: u32 = 8u;

// The finer texels [first, end) that texel `index` of a level of `count` texels covers, on an
// axis where the finer level has `source` texels.
fn cover(index: u32, count: u32, source: u32) -> vec2<u32> {
    let first = 2u * index;
    let end = select(min(first + 2u, source), source, index + 1u == count);
    return vec2<u32>(first, end);
}

@compute @workgroup_size(HIZ_GROUP, HIZ_GROUP)
fn hiz_depth(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(level);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let source = textureDimensions(depth_texture);
    let xs = cover(id.x, size.x, source.x);
    let ys = cover(id.y, size.y, source.y);
    var least = 1.0;
    for (var y = ys.x; y < ys.y; y += 1u) {
        for (var x = xs.x; x < xs.y; x += 1u) {
            least = min(least, textureLoad(depth_texture, vec2<u32>(x, y), 0));
        }
    }
    textureStore(level, id.xy, vec4<f32>(least, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(HIZ_GROUP, HIZ_GROUP)
fn hiz_reduce(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(level);
    if id.x >= size.x || id.y >= size.y {
        return;
    }
    let source = textureDimensions(finer);
    let xs = cover(id.x, size.x, source.x);
    let ys = cover(id.y, size.y, source.y);
    var least = 1.0;
    for (var y = ys.x; y < ys.y; y += 1u) {
        for (var x = xs.x; x < xs.y; x += 1u) {
            least = min(least, textureLoad(finer, vec2<u32>(x, y), 0).r);
        }
    }
    textureStore(level, id.xy, vec4<f32>(least, 0.0, 0.0, 0.0));
}
