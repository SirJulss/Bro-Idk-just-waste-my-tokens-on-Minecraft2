#include "voxel/common.wgsl"
#include "voxel/shadow_sample.wgsl"
#include "voxel/tree_common.wgsl"

@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(2) @binding(0) var<storage, read> instances: array<TreeInstance>;
@group(2) @binding(1) var<uniform> wind: Wind;
@group(2) @binding(2) var<uniform> shadow: ShadowFrame;

// Draw the contracted surface for every caster, including off-screen trees.
// Its retained vertices are exactly the targets of the colour pass morph.
@vertex
fn vs_tree_shadow(@builtin(instance_index) packed: u32,
                  @location(0) p: vec4f, @location(1) normal: vec4f) -> @builtin(position) vec4f {
    let tree = instances[packed & 0x00ffffffu];
    let object = objects[wind.object_id];
    let root = bitcast<vec3i>(tree.words[0].xyz);
    let chart = tree_chart(tree);
    // Let sun through the outer handspan of each thin birch spray.
    // This also keeps its contracted caster behind the lit skin.
    var point = p.xyz;
    if tree.words[1].w == 7.0 { point -= 0.16 * normal.xyz; }
    let local = vec3f(root - object.anchor) + chart.origin + chart.axes * crown_offset(tree, point);
    let world = object.local_to_render * vec4f(local, 1.0);
    return shadow.layers[packed >> 24u].matrix * world;
}

@fragment
fn fs_tree_shadow() -> @location(0) f32 {
    return 1.0;
}
