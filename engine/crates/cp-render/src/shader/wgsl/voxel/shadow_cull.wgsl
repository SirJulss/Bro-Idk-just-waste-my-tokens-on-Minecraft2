// LICHT §4.1. One deterministic indirect slot per resident item per
// updated cascade. The camera frustum and the Hi-Z history never enter.
#include "voxel/common.wgsl"
#include "voxel/shadow_sample.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> items: array<DrawItem>;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(0) @binding(3) var<uniform> shadow: ShadowFrame;
@group(0) @binding(4) var<storage, read_write> args: array<u32>;
@group(0) @binding(5) var<storage, read_write> buckets: array<vec2<u32>>;

fn casts(item: DrawItem, object: Object, layer: u32) -> bool {
    // At threshold 8 an appearing child and a disappearing parent are
    // complementary. The grid's own fade can also reject that threshold.
    let f = item_fade_level(item, frame.scratch.w);
    if object_fade_level(object.flags) <= 8u || (object.flags & 15u) != 0u
        || ((f > 8u) == fade_is_parent(item.fade)) {
        return false;
    }
    let bounds = item_bounds(item, object.anchor);
    let matrix = shadow.layers[layer].matrix * object.local_to_render;
    // bounds_in_frustum includes the four side planes and the near plane.
    // The light projection also has a finite far plane (reversed-Z zero).
    let far = vec4f(matrix[0].z,matrix[1].z,matrix[2].z,matrix[3].z);
    return bounds_in_frustum(matrix, bounds)
        && !outside_plane(far, (bounds.lo + bounds.hi) * 0.5, (bounds.hi - bounds.lo) * 0.5);
}

@compute @workgroup_size(64, 1, 1)
fn cs_shadow_cull(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= frame.cull.x || id.y >= shadow.control.y {
        return;
    }
    let index = id.y * shadow.control.z + id.x;
    let item = items[id.x];
    var count = 0u;
    if casts(item, objects[item.object], id.y) {
        let last = select(6u, 12u, item_walls(item) != 0u);
        for (var i = 0u; i < last; i += 1u) {
            count += slot_quads(item.counts, i);
        }
    }
    // DrawIndexedIndirectArgs. On devices without INDIRECT_FIRST_INSTANCE
    // the render pass binds a single bucket at a time instead.
    args[5u * index] = 6u * count;
    args[5u * index + 1u] = 1u;
    args[5u * index + 2u] = 0u;
    args[5u * index + 3u] = 0u;
    args[5u * index + 4u] = select(index, 0u, (shadow.control.w & 4u) != 0u);
    buckets[index] = vec2u(id.x | (id.y << 29u), item.quad_base);
}
