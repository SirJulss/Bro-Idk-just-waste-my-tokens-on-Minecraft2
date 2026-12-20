// Where the G-buffer draws the corners of coarse meshes, for E5's passes over the same quads:
// shadow casters and the light clipmap. far_mirror is shared through voxel/common.wgsl. The sea's
// helpers are copied from gbuffer.wgsl, which decides and whose module has other bindings. The
// tests of voxel/coarse.rs compare the helper texts, and the whole rule with the one on the CPU
// that the ray-query geometry uses.
//
// Needs voxel/common.wgsl. Every call site has its own `frame`, so the sea level is a parameter.
#include "voxel/common.wgsl"

fn axis_component_i(v: vec3<i32>, axis: u32) -> i32 {
    return select(select(v.x, v.y, axis == 1u), v.z, axis == 2u);
}

fn dominant_face(q: vec3<i32>) -> u32 {
    let m = abs(q);
    var axis = 2u;
    if m.x >= m.y && m.x >= m.z {
        axis = 0u;
    } else if m.y >= m.z {
        axis = 1u;
    }
    return axis * 2u + select(0u, 1u, axis_component_i(q, axis) < 0i);
}

fn water_drop(above: f32, cell: i32, object_flags: u32) -> f32 {
    // frame.body.w is the sea level of the render frame's body, the grid that does not move in
    // that frame. Another body's water (bit 4) has nothing to do with it.
    if (object_flags & 16u) != 0u {
        return 0.0;
    }
    let reach = above <= 0.5 * f32(cell) || (cell >= 16i && above < f32(cell));
    return select(0.0, above, above > 0.0 && reach);
}

// How far (m, grid axes) the corner at `lattice` (chunk cells) of a quad on `cell` moves down to
// the sea level `sea` (frame.body.w), from its place after `mirrored` (far_mirror).
fn sea_move(item: DrawItem, object: Object, cell: vec3<i32>, lattice: vec3<i32>, mirrored: vec3<i32>, sea: f32) -> vec3<f32> {
    let cell_size = item_cell_size(item);
    if sea <= 0.0 || item_layer(item) != LAYER_FLUID || cell_size <= 1i || item_up_mode(item) == UP_LEGACY {
        return vec3<f32>(0.0);
    }
    let centre = vec3<i32>(bitcast<i32>(object.reserved));
    let altitude = abs(vec3<f32>(item.origin + lattice * cell_size + mirrored - centre)) - vec3<f32>(sea);
    var sea_face = item_up_mode(item) - 1u;
    if item_up_mode(item) == UP_PER_CELL {
        sea_face = dominant_face(2i * (item.origin + cell * cell_size - centre) + vec3<i32>(cell_size));
    }
    let sea_axis = sea_face >> 1u;
    let own = select(select(altitude.x, altitude.y, sea_axis == 1u), altitude.z, sea_axis == 2u);
    let others = select(select(altitude.yz, altitude.zx, sea_axis == 1u), altitude.xy, sea_axis == 2u);
    if max(others.x, others.y) > -f32(cell_size) {
        return vec3<f32>(0.0);
    }
    let drop = water_drop(own, cell_size, object.flags);
    return vec3<f32>(axis_unit(sea_axis)) * select(-drop, drop, (sea_face & 1u) == 1u);
}
