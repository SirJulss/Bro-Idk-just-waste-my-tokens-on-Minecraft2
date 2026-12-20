// LICHT §4.1 depth and nearest-caster foliage, using the voxel renderer's
// original geometry and texture bind groups.
#include "voxel/common.wgsl"
#include "voxel/coarse.wgsl"
#include "common/material.wgsl"
#include "voxel/shadow_sample.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> items: array<DrawItem>;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(0) @binding(3) var<storage, read> quads: array<vec2u>;
@group(0) @binding(4) var<storage, read> materials: array<Material>;
@group(1) @binding(0) var albedo_array: texture_2d_array<f32>;
@group(1) @binding(1) var albedo_sampler: sampler;
@group(2) @binding(0) var<uniform> shadow: ShadowFrame;

struct ShadowVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) material: u32,
    @location(2) @interpolate(flat) cutout: u32,
    @location(3) @interpolate(flat) base: vec3i,
    @location(4) grid: vec3f,
    @location(5) @interpolate(flat) face: u32,
    @location(6) @interpolate(flat) up_axis: u32,
}

// Walls come after the six regular ranges. A masked wall never casts.
fn wall_enabled(item: DrawItem, offset: u32) -> bool {
    if item_walls(item) == 0u {
        return true;
    }
    var end = 0u;
    for (var i = 0u; i < 12u; i += 1u) {
        end += slot_quads(item.counts, i);
        if offset < end {
            if i < 6u {
                return true;
            }
            return (item_walls(item) & (1u << (i - 6u))) != 0u;
        }
    }
    return false;
}

@vertex
fn vs_shadow(@builtin(vertex_index) vertex: u32, @location(0) bucket: vec2u) -> ShadowVertex {
    let item = items[bucket.x & 0x1fffffffu];
    let layer = bucket.x >> 29u;
    let offset = vertex >> 2u;
    if !wall_enabled(item, offset) {
        var empty: ShadowVertex;
        empty.position = vec4f(2.0,2.0,0.0,1.0);
        return empty;
    }
    let object = objects[item.object];
    let quad = quads[bucket.y + offset];
    let face = (quad.x >> 25u) & 7u;
    let axis = face >> 1u;
    let negative = (face & 1u) != 0u;
    let k = vertex & 3u;
    let corner = select(k, (4u - k) & 3u, negative);
    let du = select(0u, ((quad.x >> 15u) & 31u) + 1u, corner == 1u || corner == 2u);
    let dv = select(0u, ((quad.x >> 20u) & 31u) + 1u, corner >= 2u);
    let cell = vec3i(vec3u(quad.x & 31u, (quad.x >> 5u) & 31u, (quad.x >> 10u) & 31u));
    let plane = select(axis_unit(axis), vec3i(0), negative);
    let lattice = cell + plane + axis_unit((axis + 1u) % 3u) * i32(du)
        + axis_unit((axis + 2u) % 3u) * i32(dv);
    // The caster stands where the G-buffer draws the surface: a coarse sea on its lattice plane
    // would shade the sea level below it.
    let mirrored = far_mirror(item.origin + lattice*item_cell_size(item), item_level(item), object);
    let local = vec3f((item.origin - object.anchor) + lattice*item_cell_size(item) + mirrored)
        + sea_move(item,object,cell,lattice,mirrored,frame.body.w);
    let world = object.local_to_render * vec4f(local,1.0);
    let position = shadow.layers[layer].matrix * world;

    let a = f32(select(du,dv,negative)) * f32(item_cell_size(item));
    let b = f32(select(dv,du,negative)) * f32(item_cell_size(item));
    var uv = vec2f(a,-b);
    switch (quad.y >> 16u) & 3u {
        case 1u: { uv = vec2f(b,a); }
        case 2u: { uv = vec2f(-a,b); }
        case 3u: { uv = vec2f(-b,-a); }
        default: {}
    }
    // Match place_of in the G-buffer. Interpolate only the local offset
    // on a merged quad to keep the hash stable far from the grid origin.
    let size = item_cell_size(item);
    let base = item.origin + cell*size
        - vec3i(select(bitcast<i32>(object.reserved),0i,item_up_mode(item) == UP_LEGACY));
    let grid = vec3f((lattice-cell)*size)
        - vec3f(axis_unit(axis))*select(0.5,-0.5,negative);
    let u_axis = (axis+1u)%3u;
    let v_axis = (axis+2u)%3u;
    let odd = ((quad.y >> 16u) & 1u) != 0u;
    let up_axis = select(v_axis,u_axis,odd != negative);
    let cutout = item_layer(item) == LAYER_CUTOUT && item_level(item) < TEXTURED_LEVELS;
    return ShadowVertex(position,uv,quad.y & 0xffffu,u32(cutout),base,grid,face,up_axis);
}

// Shared tile rules of gbuffer.wgsl. The CPU test keeps these helpers in
// sync across the two separately bound entry modules.
fn cell_hash(cell: vec3<i32>, face: u32) -> u32 {
    var h = bitcast<u32>(cell.x) * 0x8da6b343u ^ bitcast<u32>(cell.y) * 0xd8163841u
        ^ bitcast<u32>(cell.z) * 0xcb1ab31fu ^ face * 0x165667b1u;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return h ^ (h >> 16u);
}

fn tile_transform(turn: u32, hash: u32) -> mat2x2<f32> {
    // TURN_FREE: any of the eight; TURN_AXIAL: identity, mirror x (1), a half turn (4) and
    // mirror y (mirror x, then a half turn: 5), from the two low bits of the hash; TURN_UPRIGHT:
    // identity or mirror x. Selects instead of branches: materials of every kind meet in one
    // warp where far quads are tiny.
    let axial = (hash & 1u) | ((hash & 2u) << 1u);
    let pick = select(
        select(select(0u, hash & 1u, turn == TURN_UPRIGHT), axial, turn == TURN_AXIAL),
        hash & 7u,
        turn == TURN_FREE,
    );
    // Bit 0 mirrors x first, bits 1-2 then turn by quarter turns: the turn maps x to (c, s) and
    // y to (-s, c).
    let mirror = select(1.0, -1.0, (pick & 1u) == 1u);
    let quarter = (pick >> 1u) & 3u;
    let c = select(select(0.0, -1.0, quarter == 2u), 1.0, quarter == 0u);
    let s = select(select(0.0, -1.0, quarter == 3u), 1.0, quarter == 1u);
    let minus_s = select(select(0.0, 1.0, quarter == 3u), -1.0, quarter == 1u);
    return mat2x2<f32>(vec2<f32>(mirror * c, mirror * s), vec2<f32>(minus_s, c));
}

fn pixel_art_uv(tex: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, size: vec2<f32>) -> vec2<f32> {
    let texels = tex * size;
    let footprint = min((abs(dx) + abs(dy)) * size, vec2<f32>(1.0));
    let seam = floor(texels + 0.5);
    let ramp = clamp(
        (texels - seam) / max(footprint, vec2<f32>(1e-6)),
        vec2<f32>(-0.5),
        vec2<f32>(0.5),
    );
    return (seam + ramp) / size;
}

fn shadow_cutout_alpha(v: ShadowVertex, m: Material, raw_dx: vec2f, raw_dy: vec2f) -> f32 {
    let column = (m.variation & VARIATION_COLUMN) != 0u;
    var cell = v.base + vec3i(floor(v.grid));
    if column { cell *= vec3i(1) - axis_unit(v.up_axis); }
    let hash = cell_hash(cell, v.face);
    let turn = tile_transform(m.variation & 3u, hash);
    let tile = floor(v.uv);
    var tex = tile + vec2f(0.5) + turn * (v.uv - tile - vec2f(0.5));
    let size = vec2f(textureDimensions(albedo_array));
    if column {
        tex.y += floor(f32((hash >> 12u) & 255u) * (1.0 / 256.0) * size.y) / size.y;
    }
    let variants = (m.variation >> VARIANT_SHIFT) & 15u;
    var layer = m.texture_layer & 0xffffu;
    if variants != 0u {
        let pick = (hash >> 8u) % (variants + 1u);
        if pick != 0u { layer = (m.variant_layer & 0xffffu) + pick - 1u; }
    }
    var dx = turn * raw_dx;
    var dy = turn * raw_dy;
    let uv = pixel_art_uv(tex,dx,dy,size);
    if (m.variation & VARIATION_FOLIAGE) != 0u {
        let lengths = vec2f(length(dx),length(dy));
        let cap = 4.0 * min(lengths.x,lengths.y);
        dx *= min(1.0, cap / max(lengths.x,1e-12));
        dy *= min(1.0, cap / max(lengths.y,1e-12));
    }
    return textureSampleGrad(albedo_array,albedo_sampler,uv,i32(layer),dx,dy).a;
}

@fragment
fn fs_shadow(v: ShadowVertex) -> @location(0) f32 {
    let dx = dpdx(v.uv);
    let dy = dpdy(v.uv);
    let m = materials[v.material];
    if v.cutout != 0u {
        if shadow_cutout_alpha(v,m,dx,dy) < 0.5 {
            discard;
        }
    }
    let foliage = (m.variation & VARIATION_FOLIAGE) != 0u
        || (m.tint_class & 3u) == TINT_FOLIAGE;
    return select(0.0,1.0,foliage);
}
