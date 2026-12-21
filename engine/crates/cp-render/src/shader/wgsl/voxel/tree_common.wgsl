#include "voxel/common.wgsl"
// The root stays integral until we subtract the object's anchor. Local
// offsets use the study mesh axes, (-v,-u,height) in metres.
struct TreeInstance {
    words: array<vec4f,4>,
}
struct Wind {
    object_id: u32,
    radius: f32,
    now: f32,
    previous: f32,
}

// Zero keeps the fixed forest's body-space convention. A land tree is
// rooted at the centre of its lattice column, on the inner plane of the
// first log. A negative face therefore starts a metre above the cell min.
struct TreeChart {
    axes: mat3x3f,
    origin: vec3f,
    u: vec3f,
    v: vec3f,
}

fn tree_chart(tree: TreeInstance) -> TreeChart {
    let tag = bitcast<u32>(tree.words[0].w) >> 24u;
    let x = vec3f(1,0,0);
    let y = vec3f(0,1,0);
    if tag == 0u {
        return TreeChart(mat3x3f(x, y, vec3f(0,0,1)), vec3f(0), x, y);
    }
    let face = tag - 1u;
    let axis = select(vec3f(0), vec3f(1), vec3u(face >> 1u) == vec3u(0,1,2));
    let up = select(axis, -axis, (face & 1u) != 0u);
    let u = axis.zxy;
    let v = axis.yzx;
    return TreeChart(mat3x3f(-v, -u, up), vec3f(0.5) - 0.5*up, u, v);
}

// Mirror the supporting block's child ramp in both the light volume and colour.
fn tree_level(word: f32, now_ms: u32) -> u32 {
    if word >= 0.0 { return FADE_LEVELS; }
    let bits = bitcast<u32>(word);
    let elapsed = (now_ms - (bits >> 15u)) & 8191u;
    let ramp = 1u + ((bits >> 1u) & 1u);
    let duration = (bits >> 7u) & 255u;
    let fade = ((bits >> 2u) & 31u) | (ramp << 6u) | (duration << 16u);
    return fade_level_at(fade, 0u, elapsed);
}

// A site's two signed horizontal basis vectors include its reflection.
// Input is (u, height, v), output follows the chart's (-v,-u,height).
fn crown_direction(tree: TreeInstance, p: vec3f) -> vec3f {
    let axes = tree.words[2];
    return vec3f(axes.xy*p.x + axes.zw*p.z, p.y);
}

fn crown_offset(tree: TreeInstance, p: vec3f) -> vec3f {
    return tree.words[1].xyz + crown_direction(tree, p);
}
