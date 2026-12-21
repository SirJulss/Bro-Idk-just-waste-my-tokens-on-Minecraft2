// The G-buffer pass of the voxel pipeline (contract §5.3): indexed four-vertex quads pulled
// from the quad pool, one shader set for draw path A, path B and direct draws.
//
// Vertex buffer 0 is the bucket (draw item, first quad) of the draw, an instance-step
// Uint32x2 attribute addressed by the draw's first_instance. The shader never reads
// @builtin(instance_index) and never relies on a base vertex: vertex_index is the index from
// the static index buffer, 4 * quad + corner.
//
// Corners are placed on their lattice points exactly and then moved outward by a fraction of a
// pixel along the quad's edges (edge_push), so that the T-junctions of greedy meshes leave no
// cracks.
//
// Targets: albedo (Rgba8UnormSrgb, linear values in), normal and roughness (Rgb10a2Unorm,
// octahedral render-space normal in rg, roughness in b, 0 in a for natural ground and 1 for
// everything else), material (Rgba8Unorm: metallic in r, emissive e stored as e / (1 + e) in
// g, translucency in b, openness to the sky in a). Depth32Float, reversed Z, compare Greater.

#include "voxel/common.wgsl"
#include "common/material.wgsl"
#include "common/noise.wgsl"
#include "common/octahedral.wgsl"
#include "voxel/land.wgsl"
#include "common/debug_view.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> items: array<DrawItem>;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(0) @binding(3) var<storage, read> quads: array<vec2<u32>>;
@group(0) @binding(4) var<storage, read> materials: array<Material>;
// Begin painted layout
@group(0) @binding(5) var<storage, read> fringe: array<u32>;
// End painted layout
@group(1) @binding(0) var albedo_array: texture_2d_array<f32>;
@group(1) @binding(1) var albedo_sampler: sampler;
// The ground map (cp_render::voxel::GroundMap, one layer) or the face ground maps
// (cp_render::voxel::FaceGroundMaps, one layer per face): r dryness, g canopy, b alpine,
// a weight.
@group(1) @binding(2) var ground_map: texture_2d_array<f32>;
#include "universe/ground.wgsl"
@group(1) @binding(3) var ground_sampler: sampler;

// The vertex shader passes 11 geometry components, the object flags and three previous-clip
// components for moving grids. The far levels draw quads of a
// pixel or two, whose fragments cost little but their interpolants a lot (four more components
// made the G-buffer pass a sixth slower at 1.0 M triangles), so the per-quad values travel as
// few components as they can without losing a bit: the integers are packed into bit fields
// (read them with the accessors below), the distance from the eye comes from the fragment's
// depth, and what the material table holds (layers, tint class, variation, colour, roughness,
// metallic, emission) the fragment reads from the table itself by the quad's material id
// instead of an interpolant (its table is small and its entries are cached).
//
// Precision (docs/STREAMING.md §6.7): legacy items (up mode 0, the E2 scenes) interpolate their
// absolute grid position in f32, as in E2, bit for bit; every other item interpolates the
// offset from its quad's min cell corner (at most 32 cells, exact enough at any level) and
// passes that corner relative to its object's lattice centre as integers, so that every floor,
// cell hash, texel index and owner face is computed in integers wherever the item lies.
struct VoxelVertex {
    @builtin(position) position: vec4<f32>,
    // Texture coordinates in tiles (one tile per metre): x image right, y image down.
    @location(0) tex: vec2<f32>,
    // Legacy items: the position in the grid in metres (exact at the corners, which are those
    // before the edge push); other items: the offset from the quad's min cell corner (m, also
    // before the edge push).
    @location(1) grid: vec3<f32>,
    // The face's render-space normal, octahedrally encoded as the G-buffer stores it
    // ([`encoded_normal`]; once per quad here rather than in every fragment).
    @location(2) @interpolate(flat) normal: vec2<f32>,
    // Bit fields. x: the quad's material (bits 0-15), face index (bits 16-18), textured (bit 19),
    // two-sided (bit 20: foliage of the cutout layer), the grid axis along which the texture's
    // image up runs (bits 21-22), the item's fade level at the frame clock (bits 23-27), its
    // fade role (bit 28: parent), its up mode (bits 29-31); y: LOD level (bits 0-4), fading
    // (bit 5: a ramp or a static fade that does not keep every threshold), the debug colour
    // that replaces the material's (bits 6-7: 0 none, 1 the colour of the LOD level, 2 the
    // colour of the draw path, both exact as in E2, 3 the RGB8 colour of bits 8-31; tint class
    // and variation then count as 0).
    @location(3) @interpolate(flat) bits: vec2<u32>,
    // Items other than legacy ones: the quad's min cell corner relative to the object's lattice
    // centre (level-0 voxels), 21 bits per axis two's complement, x in bits 0-20 of the first
    // word, y in bits 21-31 of the first and 0-9 of the second, z in bits 10-30 of the second.
    // Zero for legacy items.
    @location(4) @interpolate(flat) place: vec2<u32>,
    @location(5) @interpolate(flat) object_flags: u32,
    // Previous unjittered clip xyw. Perspective interpolation followed by division
    // in the fragment projects the same local surface point in the previous pose.
    @location(6) previous_clip: vec3<f32>,
}

// The packed `place` of a corner relative to the lattice centre (|each axis| < 2^20).
fn pack_place(p: vec3<i32>) -> vec2<u32> {
    let x = bitcast<u32>(p.x) & 0x1fffffu;
    let y = bitcast<u32>(p.y) & 0x1fffffu;
    let z = bitcast<u32>(p.z) & 0x1fffffu;
    return vec2<u32>(x | (y << 21u), (y >> 11u) | (z << 10u));
}

fn unpack_place(w: vec2<u32>) -> vec3<i32> {
    let x = w.x & 0x1fffffu;
    let y = (w.x >> 21u) | ((w.y & 0x3ffu) << 11u);
    let z = (w.y >> 10u) & 0x1fffffu;
    // Sign-extend the 21-bit fields.
    return (bitcast<vec3<i32>>(vec3<u32>(x, y, z) << vec3<u32>(11u))) >> vec3<u32>(11u);
}

// The material of the fragment's quad. The fragment entry points read it once and hand it to
// the helpers below: one read per field instead cost the G-buffer pass 2-3.5 % in the
// calibration bench.
fn material_of(v: VoxelVertex) -> Material {
    return materials[v.bits.x & 0xffffu];
}

// Which debug colour replaces the material's: 0 none, 1 LOD level, 2 draw path, 3 RGB8.
fn debug_colour_kind(v: VoxelVertex) -> u32 {
    return (v.bits.y >> 6u) & 3u;
}

// Whether a debug view replaced the material's colour.
fn is_debug_coloured(v: VoxelVertex) -> bool {
    return debug_colour_kind(v) != 0u;
}

fn texture_layer(m: Material) -> u32 {
    return m.texture_layer & 0xffffu;
}

fn top_layer(m: Material) -> u32 {
    return m.top_layer & 0xffffu;
}

fn variant_layer(m: Material) -> u32 {
    return m.variant_layer & 0xffffu;
}

// The item's fade level at the frame clock, 0..16.
fn fade_level_of(v: VoxelVertex) -> u32 {
    return (v.bits.x >> 23u) & 31u;
}

// Whether the item's fade is a parent's (keeps the thresholds at or above its level).
fn fade_parent_of(v: VoxelVertex) -> bool {
    return ((v.bits.x >> 28u) & 1u) != 0u;
}

// The item's up mode: 0 legacy, 1-6 face index + 1, 7 per cell.
fn up_code_of(v: VoxelVertex) -> u32 {
    return v.bits.x >> 29u;
}

// Whether the item fades (a ramp, or a static fade that does not keep every threshold).
fn is_fading(v: VoxelVertex) -> bool {
    return ((v.bits.y >> 5u) & 1u) != 0u;
}

// The distance (m) from the eye along the view direction: clip w, which the fragment's depth
// d = near / w gives back (reversed Z, contract §2.4).
fn view_depth(v: VoxelVertex) -> f32 {
    return frame.light.w / v.position.z;
}

fn face_of(v: VoxelVertex) -> u32 {
    return (v.bits.x >> 16u) & 7u;
}

fn is_textured(v: VoxelVertex) -> bool {
    return ((v.bits.x >> 19u) & 1u) != 0u;
}

fn is_two_sided(v: VoxelVertex) -> bool {
    return ((v.bits.x >> 20u) & 1u) != 0u;
}

fn up_axis_of(v: VoxelVertex) -> u32 {
    return (v.bits.x >> 21u) & 3u;
}

// The material's variation bits (0 in the debug views that colour items).
fn variation_of(v: VoxelVertex, m: Material) -> u32 {
    // Begin painted layout
    if (m.variation & PAINTED) != 0u && fringe[3] == 0xffffffffu {
        return select(m.variation & VARIATION_FOLIAGE, 0u, is_debug_coloured(v));
    }
    // End painted layout
    return select(m.variation & 0xfffu, 0u, is_debug_coloured(v));
}

// The material's tint class (0 in the debug views that colour items).
fn tint_class_of(v: VoxelVertex, m: Material) -> u32 {
    return select(m.tint_class & 3u, 0u, is_debug_coloured(v));
}

fn level_of(v: VoxelVertex) -> u32 {
    return v.bits.y & 31u;
}

fn encoded_normal(v: VoxelVertex) -> vec2<f32> {
    return v.normal;
}

// The colour of the fragment's quad before the variation of the land: textured quads the tint
// of the material's class, untextured ones the material's average colour times it, or the
// colour of a debug view.
fn base_color(v: VoxelVertex, m: Material) -> vec3<f32> {
    switch debug_colour_kind(v) {
        case 1u: {
            return lod_color(level_of(v));
        }
        case 2u: {
            return draw_mode_color(frame.mode.y);
        }
        case 3u: {
            return unpack4x8unorm(v.bits.y).yzw;
        }
        default: {}
    }
    let tint = frame.tints[m.tint_class & 3u].rgb;
    return select(m.average_color * tint, tint, is_textured(v));
}

// The G-buffer's roughness and metallic of the fragment's material (each clamped to 0..1)
// and its emissive code e / (1 + e) of the material's emission e >= 0.
fn surface_terms(m: Material) -> vec3<f32> {
    let emissive = max(m.emissive, 0.0);
    return vec3<f32>(
        clamp(m.roughness, 0.0, 1.0),
        clamp(m.metallic, 0.0, 1.0),
        emissive / (1.0 + emissive),
    );
}

// The sides of grass cells (tint class grass, x and z faces, materials with
// VARIATION_TOP_LAYER) turn into grass with distance: from GRASS_SIDE_NEAR on more and more of
// their pixels show the block's top texture at the face's own coordinates instead of the side
// texture (an ordered dither that temporal anti-aliasing averages into a fade, so that each
// pixel samples one texture), GRASS_BANK_SHADE as bright and darker towards the foot of the
// face by up to GRASS_BANK_FOOT, and from GRASS_SIDE_FAR on the face shows that bank of grass
// alone. The one-metre steps of a hillside then read as grassy banks from a few metres on
// instead of drawing brown contour lines and orange shards, while the soil of the steps at
// one's feet stays. Not a squeeze of the texture: a squeeze that follows the depth moved the
// edge of the soil along a long face and cut it into triangles, and the fringe stretched over
// the face drew vertical stripes repeated in every block (beauty review E2, round 6). The far
// LOD levels draw these faces in the colour of the top (cp-app's material table).
const GRASS_SIDE_NEAR: f32 = 3.0;
const GRASS_SIDE_FAR: f32 = 18.0;
const GRASS_BANK_SHADE: f32 = 0.95;
const GRASS_BANK_FOOT: f32 = 0.12;
// The bank's shade fades out between these distances (m).
const GRASS_BANK_FLAT: vec2<f32> = vec2<f32>(30.0, 70.0);
// The most anisotropy foliage is sampled with (see surface_color).
const FOLIAGE_ANISOTROPY: f32 = 4.0;
// The same bound for painted ground, tighter: its tiles have broad
// columns of tone that a long footprint turns into stripes.
const PAINTED_ANISOTROPY: f32 = 2.0;

// Edge overlap, a recorded deviation from the exact lattice positions of contract §5.3.
// Greedy meshing leaves T-junctions everywhere: corners of one quad that lie on an edge of
// another, inside a chunk, across chunk borders (each chunk is meshed alone) and against LOD
// walls. After the f32 transform and the rasteriser's subpixel snapping such a corner sits a
// few thousandths of a pixel off that edge, and pixel centres in the sliver between the two
// belong to neither quad: the background shows through, and the holes flicker as the camera
// moves. Every corner therefore moves outward along both edges of its quad, far enough that
// each edge of the quad moves frame.raster.w pixels away from its old line on screen.
// Neighbouring quads overlap by that much instead, which the depth test hides (a common plane,
// or a face behind its neighbour), and silhouettes grow by the same fraction of a pixel.
//
// Returns the moves in metres along u and v of a corner at `clip`, where `u_dir` and `v_dir`
// are the clip-space images of the unit vectors of u and v. A move along u shifts the edges
// along v sideways by |s_u x s_v| / |s_v| pixels per metre (s: pixels per metre on screen),
// which is small for a quad seen at a grazing angle even where s_u is not, because all its
// directions then project onto nearly one screen line. Rates below 1 / OVERLAP_STRETCH_MAX of
// the rate across the view ray count as that much, which bounds a move to OVERLAP_STRETCH_MAX
// overlaps at the corner's depth (overlap * depth / focal length metres). On top of that a
// corner never slides more than OVERLAP_SLIDE_MAX_PX pixels along an edge on screen: the
// sides of terraces seen obliquely from far above would otherwise grow into flags and spikes.
fn edge_push(clip: vec4<f32>, u_dir: vec4<f32>, v_dir: vec4<f32>) -> vec2<f32> {
    // Depth in metres. Corners in front of the near plane are clipped away; they only need a
    // finite push.
    let depth = max(clip.w, frame.light.w);
    // Pixels per metre along u and v: the derivatives of the pixel position.
    let to_pixels = frame.viewport.xy * (0.5 / (depth * depth));
    let su = (u_dir.xy * depth - clip.xy * u_dir.w) * to_pixels;
    let sv = (v_dir.xy * depth - clip.xy * v_dir.w) * to_pixels;
    // Screen area per square metre of the quad's plane, over the length of the edge direction
    // that each move pushes sideways.
    let area = abs(su.x * sv.y - su.y * sv.x);
    let rates = area / max(vec2<f32>(length(sv), length(su)), vec2<f32>(1e-30));
    let least = max(frame.raster.z / (depth * OVERLAP_STRETCH_MAX), 1e-30);
    let push = frame.raster.w / max(rates, vec2<f32>(least));
    // The slide of the corner along u is |s_u| pixels per metre of the move along u.
    let slide = OVERLAP_SLIDE_MAX_PX / max(vec2<f32>(length(su), length(sv)), vec2<f32>(1e-30));
    return min(push, slide);
}

// Debug colours of the views that colour items (docs/STREAMING.md §6.10).
const FADE_CHILD_COLOR: vec3<f32> = vec3<f32>(0.2, 0.9, 0.25);
const FADE_PARENT_COLOR: vec3<f32> = vec3<f32>(0.9, 0.2, 0.85);
const WALL_COLOR: vec3<f32> = vec3<f32>(0.95, 0.55, 0.1);
const REGULAR_COLOR: vec3<f32> = vec3<f32>(0.5, 0.5, 0.5);
const LATE_COLOR: vec3<f32> = vec3<f32>(0.1, 0.9, 0.95);
const HOLE_COLOR: vec3<f32> = vec3<f32>(1.0, 0.0, 1.0);
// How far behind its plane a back face is drawn in the Holes view, relative to its distance
// from the eye (1 cm at 100 m).
const HOLES_BACK_BIAS: f32 = 1e-4;
// VoxelVertex.bits.y of a wall quad of a streamed chunk that carries no debug colour.
const WALL_BIT: u32 = 256u;

// The colour of an item in the LodLag view by its heat byte min(255, 64 e_eye): green up to 64,
// yellow up to 80, red from 96, orange between.
fn lag_color(heat: u32) -> vec3<f32> {
    if heat <= 64u {
        return vec3<f32>(0.2, 0.85, 0.25);
    }
    if heat <= 80u {
        return vec3<f32>(0.95, 0.85, 0.15);
    }
    if heat >= 96u {
        return vec3<f32>(0.95, 0.15, 0.1);
    }
    return vec3<f32>(0.95, 0.5, 0.1);
}

// The colour of an item in the Residency view by the milliseconds since its mesh became
// resident: red below 250, yellow below 1000, then the colour of its LOD level, dimmed.
fn residency_color(age_ms: u32, level: u32) -> vec3<f32> {
    if age_ms < 250u {
        return vec3<f32>(0.95, 0.15, 0.1);
    }
    if age_ms < 1000u {
        return vec3<f32>(0.95, 0.85, 0.15);
    }
    return lod_color(level) * 0.5;
}

// How far (m) a corner of coarse water `above` metres over the sea level of its face moves down
// to it (see vs_voxel). Below level 4 a water top lies at most half a cell above the sea level.
// From level 4 on (cp_worldgen's FAR_CANOPY_MIN_LEVEL) the render source fills the cell that
// holds the sea level with water (UNIVERSUM.md L29), so its top lies up to a whole cell above.
// Always less than a cell: the top stays over its cell's bottom as drawn (far_mirror) and so
// inside the item's box (item_bounds).
fn water_drop(above: f32, cell: i32, object_flags: u32) -> f32 {
    // frame.body.w is the sea level of the render frame's body, the grid that does not move in
    // that frame. Another body's water (bit 4) has nothing to do with it.
    if (object_flags & 16u) != 0u {
        return 0.0;
    }
    let reach = above <= 0.5 * f32(cell) || (cell >= 16i && above < f32(cell));
    return select(0.0, above, above > 0.0 && reach);
}

@vertex
fn vs_voxel(@builtin(vertex_index) vertex: u32, @location(0) bucket: vec2<u32>) -> VoxelVertex {
    // Bit 31 of the item index marks the draws of the late phase of Hi-Z culling.
    let late = (bucket.x >> 31u) != 0u;
    let item = items[bucket.x & 0x7fffffffu];
    let object = objects[item.object];
    let quad_index = bucket.y + (vertex >> 2u);
    let quad = quads[quad_index];

    let q = decode_quad(quad, item);
    let face = q.face;
    let axis = face >> 1u;
    let negative = (face & 1u) == 1u;
    let coords = quad_uv(q, vertex);
    let du = coords.x;
    let dv = coords.y;
    let cell = q.cell;
    let normal_axis = axis_unit(axis);
    let u_axis = (axis + 1u) % 3u;
    let v_axis = (axis + 2u) % 3u;
    let lattice = quad_lattice(q, coords);

    // Position: integer offset from the anchor first, then the matrix with the fraction.
    let cell_size = q.size;
    let point = item.origin + lattice * cell_size;
    let mirrored = far_mirror(point, item_level(item), object);
    let local = (item.origin - object.anchor) + lattice * cell_size + mirrored;
    var clip = object.local_to_clip * vec4<f32>(vec3<f32>(local), 1.0);
    // How far the corner moves from its lattice place (object axes, m), see below.
    var moved = vec3<f32>(0.0);
    // The voxel data of a cube body's coarse sea misses the sea level, because a water top is a
    // lattice plane. Under the point rule (levels 1 to 3, and every level of E3) it is the top
    // of the last cell whose centre lies below the sea level, up to half a cell off it. From
    // level 4 on the render source covers level 0 (UNIVERSUM.md L29) and lifts land and sea
    // alike by half a cell: the cell that holds the sea level is water, and its top stands up
    // to a whole cell too high (Heimat's +Z at levels 4 to 9: 11, 11, 43, 43, 171, 171 m; -Z:
    // 5, 21, 21, 85 m, then 171 m twice where far_mirror draws them). Left there, every level
    // border is a step with a wall on open water (beauty review E3, round 2; U17, Kiesel's frame
    // 390). So each corner that stands too high (water_drop) moves down to the sea level of its
    // face along the face's axis. The land beside a lowered sea shows its side, which the mesher
    // emits against water.
    //
    // A sea that stands too low (the point rule's other half) is not raised: beside a raised
    // sea a coarse column of land whose top lies below the sea level (its surface lies above
    // it, its last cell centre below) left the sea open from the side, and raising those tops
    // as well opened the crests of the body's edges, whose cells reach above the neighbouring
    // face (the Holes view found both).
    if land_radius(item) != 0i {
        moved = plane_move(item, object, point) - vec3f(mirrored);
        clip = object.local_to_clip * vec4f(vec3f(local) + moved, 1.0);
    } else if frame.body.w > 0.0 && item_layer(item) == LAYER_FLUID && cell_size > 1i && item_up_mode(item) != UP_LEGACY {
        let centre = vec3<i32>(bitcast<i32>(object.reserved));
        let from_centre = vec3<f32>(item.origin + lattice * cell_size + mirrored - centre);
        let altitude = abs(from_centre) - vec3<f32>(frame.body.w);
        // The face is the owner of the quad's cell (the item's up mode; per cell: the dominant
        // axis of the cell's centre). Nothing moves within a cell of an edge of the body,
        // where the cells of the crest belong to one face and reach above the other's sea.
        var sea_face = item_up_mode(item) - 1u;
        if item_up_mode(item) == UP_PER_CELL {
            sea_face = dominant_face(2i * (item.origin + cell * cell_size - centre) + vec3<i32>(cell_size));
        }
        let sea_axis = sea_face >> 1u;
        let own = select(select(altitude.x, altitude.y, sea_axis == 1u), altitude.z, sea_axis == 2u);
        let others = select(select(altitude.yz, altitude.zx, sea_axis == 1u), altitude.xy, sea_axis == 2u);
        let inner = max(others.x, others.y) <= -f32(cell_size);
        let drop = water_drop(own, cell_size, object.flags);
        if inner && drop > 0.0 {
            let sea_sign = select(1.0, -1.0, (sea_face & 1u) == 1u);
            moved = -vec3<f32>(axis_unit(sea_axis)) * (drop * sea_sign);
        }
        clip += object.local_to_clip[0] * moved.x + object.local_to_clip[1] * moved.y
            + object.local_to_clip[2] * moved.z;
    }
    // Then outward along both edges by the edge overlap, in clip space so that no precision
    // of the integer position is lost: (outward sign along u, along v) * metres.
    let u_clip = axis_column(object.local_to_clip, u_axis);
    let v_clip = axis_column(object.local_to_clip, v_axis);
    let outward = vec2<f32>(select(-1.0, 1.0, du != 0u), select(-1.0, 1.0, dv != 0u));
    var push = outward * edge_push(clip, u_clip, v_clip);
    let normal = vec3<f32>(normal_axis) * select(1.0, -1.0, negative);
    let view = frame.mode.x;
    // In the Holes view back-facing quads shrink by the edge overlap instead of growing: what
    // shows through a crack must be the crack, not the edge of a back face. A back face shares
    // its edges with the front faces of its own cells (the riser of a water wall with the
    // water's top, both ending in one line), and on that line the depths of the two are equal:
    // where the line runs along a pixel row, the back face won the row and drew a magenta
    // line across a watertight sea (every one of the 7,500 magenta pixels of the flight was
    // such a row). Shrunk, it stays inside the front faces that cover it; a back face seen
    // through a real crack still shows all but that rim.
    let holes_back = view == DEBUG_VIEW_HOLES
        && dot(normal, object.camera_local - (vec3<f32>(local) + moved)) <= 0.0;
    if holes_back {
        // At most to half its size along each edge: shrunk further, a face seen edge-on
        // turned inside out and stuck out of the far side of its cells by the capped slide.
        // Its size as drawn: far_mirror squeezes the cells between the planes it moves and those
        // it leaves, and by half of their lattice size they turned inside out (U18, 19 December).
        let low = item.origin + quad_lattice(q, vec2u(0u)) * cell_size;
        let high = item.origin + quad_lattice(q, vec2u(q.width, q.height)) * cell_size;
        let drawn = vec3f(high - low) + plane_move(item, object, high) - plane_move(item, object, low);
        let half = 0.5 * vec2<f32>(axis_component(drawn, u_axis), axis_component(drawn, v_axis));
        push = -outward * min(abs(push), half);
    }
    var out: VoxelVertex;
    out.position = clip + u_clip * push.x + v_clip * push.y;
    out.previous_clip = vec3<f32>(0.0);
    if (object.flags & 16u) != 0u {
        let local_corner = vec3<f32>(local) + moved
            + vec3<f32>(axis_unit(u_axis)) * push.x + vec3<f32>(axis_unit(v_axis)) * push.y;
        out.previous_clip = (object.prev_local_to_clip * vec4<f32>(local_corner, 1.0)).xyw;
    }
    // And it loses every depth tie: where two seas meet on an edge of a cube body, the
    // collapsed sides of one lie in the plane of the other's top. HOLES_BACK_BIAS of the view
    // distance behind (reversed Z: a smaller depth), a back face is hidden only by a front
    // face at its own depth, never in a crack.
    if holes_back {
        out.position.z *= 1.0 - HOLES_BACK_BIAS;
    }

    // A wall quad on the side of a streamed chunk closes the step between two LOD levels of
    // one surface. It is lit like that surface, with the up normal of its place, not like a
    // cliff: lit by its own side normal, every level border drew a line across the land (a
    // riser glowing on a face turned away from the sun) and across the sea (a dark vertical
    // water face beside the mirror of the surface; beauty review E3, round 1). Items in the
    // legacy up mode (the E2 scenes) keep their own normals.
    var shading_normal = normal;
    var wall_quad = false;
    let wall_up_code = item_up_mode(item);
    if wall_up_code != UP_LEGACY {
        var regular = 0u;
        for (var slot = 0u; slot < 6u; slot += 1u) {
            regular += slot_quads(item.counts, slot);
        }
        if quad_index - item.quad_base >= regular {
            wall_quad = true;
            var wall_up = wall_up_code - 1u;
            if wall_up_code == UP_PER_CELL {
                let base = item.origin + cell * cell_size - vec3<i32>(bitcast<i32>(object.reserved));
                wall_up = dominant_face(2i * base + vec3<i32>(cell_size));
            }
            if (wall_up >> 1u) != axis {
                shading_normal = face_normal(wall_up);
            }
        }
    }
    let encoded = octahedral_encode(normalize((object.local_to_render * vec4<f32>(shading_normal, 0.0)).xyz));

    // Texturing frame (a, b) = (u, v) on positive faces, (v, u) on negative faces, rotated by
    // uv_rot (cp_core::face::Face::uv_to_tex); image y runs down, so it is -t. The coordinates
    // are those of the moved corner, so the texture stays fixed to the lattice.
    let u_metres = f32(du) * f32(cell_size) + push.x;
    let v_metres = f32(dv) * f32(cell_size) + push.y;
    let a = select(u_metres, v_metres, negative);
    let b = select(v_metres, u_metres, negative);
    // The grid axes of a and b, and the one along which the image's up (t) runs: b unrotated
    // and after a half turn, a after a quarter turn either way.
    let a_axis = select(u_axis, v_axis, negative);
    let b_axis = select(v_axis, u_axis, negative);
    let rotation = (quad.y >> 16u) & 3u;
    let up_axis = select(b_axis, a_axis, (rotation & 1u) == 1u);
    var st = vec2<f32>(a, b);
    switch rotation {
        case 1u: {
            st = vec2<f32>(b, -a);
        }
        case 2u: {
            st = vec2<f32>(-a, -b);
        }
        case 3u: {
            st = vec2<f32>(-b, a);
        }
        default: {}
    }
    out.tex = vec2<f32>(st.x, -st.y);

    let level = item_level(item);
    var textured = level < TEXTURED_LEVELS;
    // The fade: its level at the frame clock, once per vertex (docs/STREAMING.md §6.3).
    let fade_parent = fade_is_parent(item.fade);
    let fade_level = item_fade_level(item, frame.scratch.w);
    let fading = !fade_is_full(item.fade);
    // Debug views that colour items replace the albedo; the lighting pass lights it. The LOD
    // and draw-path colours the fragments compute themselves, the others travel as RGB8.
    var debug = vec3<f32>(-1.0);
    var debug_kind = 3u;
    switch view {
        case DEBUG_VIEW_LOD_LEVEL: {
            debug = vec3<f32>(0.0);
            debug_kind = 1u;
        }
        case DEBUG_VIEW_DRAW_PATH: {
            debug = vec3<f32>(0.0);
            debug_kind = 2u;
        }
        case DEBUG_VIEW_FADE: {
            let shade = f32(fade_level) / f32(FADE_LEVELS);
            debug = select(
                select(FADE_CHILD_COLOR, FADE_PARENT_COLOR, fade_parent) * shade,
                vec3<f32>(1.0),
                fade_ramp(item.fade) == 0u,
            );
        }
        case DEBUG_VIEW_RESIDENCY: {
            debug = residency_color(frame.scratch.w - item.reserved[1], level);
        }
        case DEBUG_VIEW_WALLS: {
            var regular = 0u;
            for (var slot = 0u; slot < 6u; slot += 1u) {
                regular += slot_quads(item.counts, slot);
            }
            debug = select(REGULAR_COLOR, WALL_COLOR, quad_index - item.quad_base >= regular);
        }
        case DEBUG_VIEW_OCCLUSION: {
            if late {
                debug = LATE_COLOR;
            }
        }
        case DEBUG_VIEW_LOD_LAG: {
            debug = lag_color((item.fade >> 8u) & 255u);
        }
        case DEBUG_VIEW_HOLES: {
            // Front or back is decided here, from the eye's side of the quad's plane, not by
            // the rasteriser: the sign of the screen area of a quad seen edge-on is noise,
            // and one fragment of a front-facing riser came out as a back face (flight,
            // frame 6720: the eye 0.16 m beside the riser's plane at 6.3 km). Foliage of the
            // cutout layer has two sides and no back.
            if holes_back && item_layer(item) != LAYER_CUTOUT {
                debug = HOLE_COLOR;
            }
        }
        default: {}
    }
    let debug_coloured = debug.x >= 0.0;
    var debug_bits = 0u;
    if debug_coloured {
        textured = false;
        debug_bits = (debug_kind << 6u) | (pack4x8unorm(vec4<f32>(0.0, debug)) & 0xffffff00u);
    } else if wall_quad {
        // Without a debug colour, bit 8 marks the wall quads of streamed chunks for the
        // lighting pass (see `gbuffer`).
        debug_bits = WALL_BIT;
    // Begin painted layout
    } else {
        // Bit 9 marks authored blocks. Only the L0 brush needs the grid slot.
        debug_bits = ((quad.y >> 9u) & 512u) | (item.object << 10u);
    }
    if level != 0u && !debug_coloured {
        // Reuse the slot for the full merged rectangle, including walls.
        // Each side spans 1..64 units on the locally refined grid.
        debug_bits = (debug_bits & 1023u) | ((q.width - 1u) << 10u) | ((q.height - 1u) << 16u);
    // End painted layout
    }
    out.normal = encoded;
    out.object_flags = object.flags;
    // The cutout layer is drawn from both sides (see fs_cutout).
    let two_sided = item_layer(item) == LAYER_CUTOUT;
    let up_code = item_up_mode(item);
    out.bits = vec2<u32>(
        (quad.y & 0xffffu)
            | (face << 16u)
            | (select(0u, 1u, textured) << 19u)
            | (select(0u, 1u, two_sided) << 20u)
            | (up_axis << 21u)
            | (fade_level << 23u)
            | (select(0u, 1u, fade_parent) << 28u)
            | (up_code << 29u),
        level | (select(0u, 1u, fading) << 5u) | debug_bits,
    );
    if up_code == UP_LEGACY {
        // Grid coordinates of the corner, exact in integers (f32 holds them exactly up to
        // 16,000 km), interpolated in f32: the E2 shading.
        let grid = item.origin + lattice * cell_size;
        out.grid = vec3<f32>(grid);
        out.place = vec2<u32>(0u);
    } else {
        // The quad's min cell corner relative to the object's lattice centre, and the corner's
        // offset from it (docs/STREAMING.md §6.7).
        let base = item.origin + cell * cell_size;
        out.place = pack_place(base - vec3<i32>(bitcast<i32>(object.reserved)));
        // The three 21-bit coordinates leave one bit for the emitting grid's spacing.
        // Keep the draw level for fades and diagnostics.
        out.place.y |= select(0u, 1u << 31u, cell_size != item_cell_size(item));
        out.grid = vec3<f32>((lattice - cell) * cell_size);
    }
    return out;
}

// How much of a biome tint a texel takes: 1 for near-neutral texels, 0 for coloured ones, by
// the saturation of its linear colour (the convention of cp_proctex::tint_weight). Tinted
// textures paint their tintable parts in near-neutral tones and the rest (the soil under the
// grass fringe of grass_side) in its own colour, which must not take the tint.
fn tint_weight(color: vec3<f32>) -> f32 {
    let high = max(max(color.r, color.g), color.b);
    let low = min(min(color.r, color.g), color.b);
    if high <= 0.0 {
        return 1.0;
    }
    return 1.0 - smoothstep(0.45, 0.6, (high - low) / high);
}

// The land under a point of the grid plane (voxel/land.wgsl), from a plane ground map.
fn land_at(position: vec2<f32>) -> Land {
    let uv = (position - frame.ground_map.xy) * frame.ground_map.z;
    return land_from_texel(textureSampleLevel(ground_map, ground_sampler, uv, 0, 0.0));
}

// The land of a place without map data, as the empty plane map gives it everywhere
// (cp_render::voxel::GroundMap::NO_DATA: weight 0, so the shader keeps its defaults).
fn no_land() -> Land {
    return land_from_texel(vec4<f32>(128.0 / 255.0, 0.0, 0.0, 0.0));
}

// The land of the face ground map of `face` at the chart point `chart` (a = q_u, b = q_v in
// metres relative to the cube centre, contract §2.3), docs/STREAMING.md §6.8.
fn land_on_face(face: u32, chart: vec2<f32>, flags: u32) -> Land {
    let uv = (chart + vec2<f32>(frame.ground_map.x)) * frame.ground_map.y;
    let address = ground_address(ground_map, face, flags, chart, uv);
    return land_from_texel(textureSampleLevel(ground_map, ground_sampler, address.xy, u32(address.z), 0.0));
}

// The tint of grass (class 1) and foliage (class 2) varies across the land like the biomes of
// a real landscape, so that meadows and forests are not one flat colour: by the meadow's
// dryness ([`meadow_colour`] of voxel/land.wgsl), a grey sage near the snow line, a darker,
// bluer green on the forest floor (the ground map's canopy), and on top brightness patches of
// 23 m (18 percent either way), tufts of 6 m (about 15 percent, darker and bluer or lighter and
// yellower) and clumps of 2.5 m (12 percent). The large-scale variation of a meadow at one's
// feet is then about as strong as the grain of its texels (beauty review E2, round 5: the
// grain was ten times stronger and hid the patches); the heather of the driest heaths is a
// ground cover ([`ground_cover`]), the fine grain at mid distance the lighting pass's
// (voxel/land.wgsl). Foliage follows the
// hue of its meadow at a third of its strength and adds a field of its own at the size of a
// crown (7 m), so neighbouring trees differ. The tint classes are a global table (contract
// §5.3); the land comes from the ground map, the rest is the shader's, smooth at the scale of
// chunks and the same on every LOD level.
//
// The colour shift of untinted foliage (birch, spruce, cherry keep their own colour): a field
// at the size of a crown makes neighbouring trees of one species a little lighter or darker,
// warmer or cooler, so that a stand is not one colour repeated.
//
// `tint` is the factor on the tint of grass and tinted foliage, `shift` the factor on the
// colour of untinted foliage (`foliage`: the material is foliage), 1 where they do not apply.
// The noise fields of the three kinds share three slots, each lane taking the field of its own
// kind: a warp in which the kinds meet (tiny far quads of mixed materials, where most lanes
// are helpers for the derivatives) evaluates six fields instead of nine, every lane the same
// values as with one branch per kind.
struct LandTint {
    tint: vec3<f32>,
    shift: vec3<f32>,
}

fn land_tint(position: vec2<f32>, tint_class: u32, foliage: bool, land: Land) -> LandTint {
    var out = LandTint(vec3<f32>(1.0), vec3<f32>(1.0));
    let grass = tint_class == TINT_GRASS;
    let tinted_leaves = tint_class == TINT_FOLIAGE;
    let plain_leaves = foliage && tint_class == TINT_NONE;
    if !(grass || tinted_leaves || plain_leaves) {
        return out;
    }
    // Slot a: the brightness of a meadow (23 m), the crown of tinted (7 m) or untinted foliage
    // (7 m, another field); slot b: the tufts of a meadow (6 m), the tone of untinted foliage
    // (11 m); slot c: the clumps of a meadow (2.5 m).
    let scale_a = select(1.0 / 7.0, 1.0 / 23.0, grass);
    let offset_a = select(
        select(vec2<f32>(41.3, 8.9), vec2<f32>(3.3, 91.1), tinted_leaves),
        vec2<f32>(7.1, 3.9),
        grass,
    );
    let a = value_noise(position * scale_a + offset_a);
    var b = 0.0;
    if grass || plain_leaves {
        let scale_b = select(1.0 / 11.0, 1.0 / 6.0, grass);
        let offset_b = select(vec2<f32>(2.7, 63.1), vec2<f32>(53.1, 9.7), grass);
        b = value_noise(position * scale_b + offset_b);
    }
    if plain_leaves {
        let hue = mix(vec3<f32>(0.94, 0.99, 1.06), vec3<f32>(1.06, 1.01, 0.92), b);
        out.shift = hue * (0.88 + 0.24 * a);
        return out;
    }
    var c = 0.0;
    if grass {
        c = value_noise(position * (1.0 / 2.5) + vec2<f32>(19.3, 71.9));
    }
    let dryness = meadow_dryness(position, land);
    var meadow = meadow_colour(dryness);
    // Sage on the high pastures, a shaded, bluer green under the trees.
    meadow = mix(meadow, GRASS_SAGE, 0.8 * land.alpine * land.weight);
    let forest = smoothstep(0.45, 0.85, land.wood) * land.weight;
    if tinted_leaves {
        let crown = a;
        let own = mix(vec3<f32>(0.86, 0.98, 1.1), vec3<f32>(1.14, 1.03, 0.82), crown);
        let hue = meadow / max(meadow.g, 1e-3);
        out.tint = mix(vec3<f32>(1.0), hue, 0.35) * own * (0.9 + 0.2 * crown);
        return out;
    }
    meadow = mix(meadow, meadow * vec3<f32>(0.8, 0.86, 0.92), forest);
    let brightness = 0.82 + 0.36 * a;
    // Tufts of a few metres: darker, bluer ones and lighter, yellower ones, and smaller clumps
    // inside them, so that the meadow at one's feet is not an even carpet.
    let tuft = mix(vec3<f32>(0.82, 0.88, 1.04), vec3<f32>(1.14, 1.1, 0.86), b);
    let clump = 0.88 + 0.24 * c;
    out.tint = meadow * brightness * tuft * clump;
    return out;
}

// The ground cover of the grass top texel that contains `position` (grid x and z, m): 0 none,
// else COVER_*. Each texel compares a threshold, three fifths a 0.75 m noise and two fifths a
// hash of the texel, with the shares of the covers at the place, so that covers lie in ragged
// patches of a metre or less that cross the cells' borders, sharp to the texel: fallen leaves
// under the canopy (their share follows an 8 m noise); clumps of heather in the driest heaths
// ([`heather_share`] of voxel/land.wgsl); straw blades in the driest meadows (at most three
// tenths); and patches of 20 to 60 m of flowers on some meadows (about one in four), yellow
// and red ones or violet and pink ones by a field of a few hundred metres. `span` is the
// texels per pixel: where texels are smaller than a pixel the hash fades out (a pixel would
// pick a different texel's answer from frame to frame) and the patches follow the noise alone.
// Nothing without a ground map.
//
// `cell` is the index of the texel (`floor(16 · position)` in integers) and `p` the position
// of its centre in the plane (for the noise).
fn ground_cover(cell: vec2<i32>, p: vec2<f32>, land: Land, span: f32) -> u32 {
    if land.weight < 0.5 {
        return 0u;
    }
    let hash = f32(cell_hash(vec3<i32>(cell.x, 0, cell.y), 7u) & 1023u) / 1023.0;
    let grain = mix(hash, 0.5, smoothstep(0.5, 1.0, span));
    let pick = 0.6 * value_noise(p * (1.0 / 0.75) + vec2<f32>(13.7, 3.1)) + 0.4 * grain;
    let litter = smoothstep(0.45, 0.8, land.wood)
        * (0.3 + 0.6 * value_noise(p * (1.0 / 8.0) + vec2<f32>(17.9, 4.2)));
    if pick < litter {
        return COVER_LITTER;
    }
    let dryness = meadow_dryness(p, land);
    let heather = heather_share(p, dryness);
    if pick < litter + heather {
        return COVER_HEATHER;
    }
    let straw = smoothstep(0.8, 1.0, dryness)
        * (0.15 + 0.35 * value_noise(p * (1.0 / 30.0) + vec2<f32>(5.5, 61.3)));
    let covered = litter + heather + straw;
    if pick < covered {
        return COVER_STRAW;
    }
    let open = (1.0 - smoothstep(0.15, 0.4, land.wood)) * (1.0 - land.alpine)
        * (1.0 - smoothstep(0.8, 0.95, dryness));
    if open <= 0.0 {
        return 0u;
    }
    // Large flowery meadows, and tufts of two to four metres everywhere in the open (a 5.5 m
    // noise above 0.77: a few in the foreground of an eye-level view), so that the view has
    // something to rest on between its trees (beauty review E2, rounds 6 and 7: the tufts of a
    // square metre of round 6 vanished from ten metres on).
    let flowery = smoothstep(0.55, 0.7, value_noise(p * (1.0 / 40.0) + vec2<f32>(91.7, 33.1)));
    let tuft = smoothstep(0.77, 0.83, value_noise(p * (1.0 / 5.5) + vec2<f32>(23.9, 48.1)));
    if pick < covered + max(0.4 * flowery, 0.8 * tuft) * open {
        let kind = value_noise(p * (1.0 / 300.0) + vec2<f32>(2.9, 7.7))
            + 0.6 * (value_noise(p * (1.0 / 25.0) + vec2<f32>(8.3, 1.9)) - 0.5);
        return select(COVER_FLOWERS, COVER_BLOSSOMS, kind > 0.5);
    }
    return 0u;
}

// How open the place at `position` is to the sky, for surfaces other than leaves: 1 in the
// open, down to 1 - CANOPY_SHADE under the closed canopy of a forest (the ground map's canopy,
// see CANOPY_SHADE in voxel/common.wgsl), so that the floor of a wood lies in the shade of its
// crowns while the sun still falls through their gaps. Written to the G-buffer for the
// lighting pass, which also takes the sun's share under the canopy from it. The ramp starts
// late (0.6) so that the shade stays under the crowns, not in a halo around a wood.
fn sky_openness(land: Land) -> f32 {
    return 1.0 - CANOPY_SHADE * smoothstep(0.6, 0.95, land.wood) * land.weight;
}

// A 32-bit hash of an integer cell and a face, for the per-cell choices of the texture.
fn cell_hash(cell: vec3<i32>, face: u32) -> u32 {
    var h = bitcast<u32>(cell.x) * 0x8da6b343u ^ bitcast<u32>(cell.y) * 0xd8163841u
        ^ bitcast<u32>(cell.z) * 0xcb1ab31fu ^ face * 0x165667b1u;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    return h ^ (h >> 16u);
}

// The transform of a cell's texture as two columns of a 2x2 matrix acting on coordinates
// centred in the tile (x right, y down): quarter turns and mirror images, as many as `turn`
// allows, picked by `hash`.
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

// The unit normal of a face index in grid space.
fn face_normal(face: u32) -> vec3<f32> {
    return vec3<f32>(axis_unit(face >> 1u)) * select(1.0, -1.0, (face & 1u) == 1u);
}

// Pixel-art sampling coordinates of the tile coordinates `tex` (tiles, image y down) whose
// derivatives are `dx` and `dy`, on layers of `size` texels: the centre of the nearest texel,
// with an analytic edge ramp one pixel wide (no wider than the texel) at its borders.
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

// Albedo (linear) and alpha of the fragment. Pixel-art sampling: texel centres with an
// analytic edge ramp one pixel wide, sampled with the gradients of the unsnapped coordinates.
// The layers may be rectangular: x snaps to the texel columns, y to the texel rows. The tint
// (white for untinted materials; varied for grass and foliage) is multiplied in by each
// texel's tint weight.
//
// Each 1 m cell of a textured surface turns its tile by a transform its material allows and
// shows one of the material's texture variants, both picked by a hash of the cell, so that a
// meadow is not one tile repeated in one orientation. Textures that run on along their up axis
// (VARIATION_COLUMN: the bark of a log) hash the column of cells along that axis instead and
// shift the tile along it by a whole number of texels, so that a trunk keeps one bark from
// root to crown, its furrows unbroken, and neighbouring trunks do not line up. Untextured far
// levels vary the brightness of their cells a little instead, so that far meadows do not look
// like vinyl. Untinted foliage shifts its colour from crown to crown ([`land_tint`]).
//
// The same ground-map sample supplies the sky and sun fallback outside the cascades.
struct Surface {
    color: vec4<f32>,
    openness: f32,
}

// Where a fragment lies on the lattice: what the per-cell, per-texel and noise patterns of its
// surface read (docs/STREAMING.md §6.7, §6.8).
struct Place {
    // The level-0 voxel whose face the fragment shows (the textured levels hash it).
    voxel: vec3<i32>,
    // The cell of the item's level whose face the fragment shows: for legacy items its index,
    // for the others its min corner relative to the lattice centre (the untextured levels hash
    // it).
    cell: vec3<i32>,
    // The up face (face index): +Y for legacy items.
    up: u32,
    // The position in the up face's plane, its two tangent axes in ascending order (m): the
    // smooth noise of the tints and the ground cover.
    plane: vec2<f32>,
    // The ground-cover texel of the fragment in that plane, floor(16 · plane) in integers.
    texel: vec2<i32>,
    // True on a crest of the cube: the fragment's face is no top of its own cell, but the
    // cell beyond it belongs to the cube face it looks out of, so the fragment is ground of
    // that face (`up` is then that face).
    crest: bool,
    // The land under the fragment.
    land: Land,
    // Begin painted layout
    canopy_key: f32,
    // End painted layout
}

// The two tangent axes of normal axis `axis` in ascending order: (y, z) for x, (x, z) for y,
// (x, y) for z.
fn plane_axes(axis: u32) -> vec2<u32> {
    return vec2<u32>(select(0u, 1u, axis == 0u), select(2u, 1u, axis == 2u));
}

fn axis_component_i(v: vec3<i32>, axis: u32) -> i32 {
    return select(select(v.x, v.y, axis == 1u), v.z, axis == 2u);
}

// The face index of the dominant axis of `q`, ties to the smaller axis, a zero component
// positive (cp_core::face::Face::from_dominant_axis, contract §2.3), in integers.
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

// The place of a fragment on `face`. Legacy items compute it as E2 did, from their absolute
// grid position in f32 (and find no map while face maps are bound, whose uniforms and layer 0
// are no plane map); the others from the integer corner of their quad relative to the lattice
// centre plus the interpolated offset, the up face from their up mode (per cell: the owner of
// the item-level cell, the dominant axis of its centre relative to the lattice centre), the
// land from the face map of the up face (face mode) or the plane map at the plane position
// (plane mode).
fn place_of(v: VoxelVertex, face: u32) -> Place {
    var out: Place;
    let up_code = up_code_of(v);
    let inside = v.grid - face_normal(face) * 0.5;
    if up_code == UP_LEGACY {
        out.voxel = vec3<i32>(floor(inside));
        let cell_metres = f32(1u << level_of(v));
        out.cell = vec3<i32>(floor(inside / cell_metres));
        out.up = 2u;
        out.plane = v.grid.xz;
        out.texel = vec2<i32>(floor(v.grid.xz * 16.0));
        if frame.mode.w == 1u {
            out.land = no_land();
        } else {
            out.land = land_at(v.grid.xz);
        }
        return out;
    }
    let base = unpack_place(v.place);
    let size = 1i << (level_of(v) - (v.place.y >> 31u));
    out.voxel = base + vec3<i32>(floor(inside));
    out.cell = base + vec3<i32>(floor(inside / f32(size))) * size;
    var up = up_code - 1u;
    out.crest = false;
    if up_code == UP_PER_CELL {
        up = dominant_face(2i * out.cell + vec3<i32>(size));
        // Along an edge of the cube the cells on the diagonal between two faces belong to
        // one of them and show a side to the other face's sky: that side is the other
        // face's ground. (Drawn as a side it was a strip of soil one cell wide along the
        // whole crest of every edge; beauty review E3, round 4.)
        if up != face {
            let sign = select(1i, -1i, (face & 1u) == 1u);
            let beyond = 2i * out.cell + vec3<i32>(size) + axis_unit(face >> 1u) * (2i * size * sign);
            if dominant_face(beyond) == face {
                up = face;
                out.crest = true;
            }
        }
    }
    out.up = up;
    let position = vec3<f32>(base) + v.grid;
    let axes = plane_axes(up >> 1u);
    out.plane = vec2<f32>(axis_component(position, axes.x), axis_component(position, axes.y));
    let offset = vec2<f32>(axis_component(v.grid, axes.x), axis_component(v.grid, axes.y));
    out.texel = 16i * vec2<i32>(axis_component_i(base, axes.x), axis_component_i(base, axes.y))
        + vec2<i32>(floor(offset * 16.0));
    if frame.mode.w == 1u {
        let n = up >> 1u;
        let chart = vec2<f32>(
            axis_component(position, (n + 1u) % 3u),
            axis_component(position, (n + 2u) % 3u),
        );
        out.land = land_on_face(up, chart, v.object_flags);
        // Begin painted layout
        // Fully valid face maps can carry a woodland hue in their otherwise
        // unused alpha. Restore the weight before grass and climate shading.
        let key = 255.0 * out.land.weight;
        if key > 237.5 && key < 250.5 {
            out.canopy_key = key;
            out.land.weight = 1.0;
        }
        // End painted layout
    } else {
        out.land = land_at(out.plane);
    }
    return out;
}

// Begin painted layout
// The E5 material table appends six choices. A four-metre choice spans
// sixteen consecutive layers, one per metre. No extra texture binding.
const PAINTED: u32 = 65536u;
const FIELD: u32 = 131072u;
const WEAR: u32 = 262144u;
const THIN: u32 = 524288u;
const BIRCH_LOG: u32 = 1048576u;

fn contact_rank(m: Material) -> u32 {
    return (m.variation >> 13u) & 7u;
}

// Page addresses are word offsets. Missing, stale, placed or unexposed
// cells cannot contribute a rim. The header uses lattice-centred metres.
fn contact_at(cell: vec3<i32>) -> u32 {
    let q = vec3<u32>(cell - bitcast<vec3<i32>>(vec3<u32>(fringe[0], fringe[1], fringe[2])));
    if any(q >= vec3<u32>(160u)) { return 65535u; }
    let page = fringe[4u + (q.x >> 5u) + 5u * (q.z >> 5u) + 25u * (q.y >> 5u)];
    if page == 0u { return 65535u; }
    let j = (q.x & 31u) | ((q.z & 31u) << 5u) | ((q.y & 31u) << 10u);
    return (fringe[page + (j >> 1u)] >> (16u * (j & 1u))) & 65535u;
}

// A higher-ranked neighbour reaches over the shared edge like a loaded
// brush, not as a band of even width. The width follows a smooth curve
// along the edge in world texels, so it runs on across block joins: it
// thins to gaps, swells into short tongues and leaves a few loose dabs
// beyond its rim. `along` is the texel along the edge, `d2` the squared
// distance in texels from the donor's nearest point, corners included.
fn brush(winner: u32, cell: vec3<i32>, face: u32, axis: u32, along: i32, d2: u32) -> u32 {
    let step = axis_unit(axis);
    let line = cell - step * axis_component_i(cell, axis);
    let k = along >> 2u;
    let a = f32(cell_hash(line + step * k, face) & 1023u);
    let b = f32(cell_hash(line + step * (k + 1i), face) & 1023u);
    let n = mix(a, b, smoothstep(0.0, 1.0, (f32(along & 3i) + 0.5) * 0.25)) / 1023.0;
    // At most five texels plus a dab: the rim stays under six texels.
    let width = 0.4 + 4.6 * n * n;
    let d = sqrt(f32(d2)) + 0.5;
    var reach = d < width;
    if !reach && d < width + 1.5 {
        let dab = cell_hash(line + step * along + vec3<i32>(0i, i32(d2), 0i), face ^ 9u) & 255u;
        reach = f32(dab) < 48.0 * (width + 1.5 - d);
    }
    if !reach { return winner; }
    let id = contact_at(cell);
    if id != 65535u && id != winner && contact_rank(materials[id]) > contact_rank(materials[winner]) {
        return id;
    }
    return winner;
}

fn painted_distance(v: VoxelVertex) -> f32 {
    let ray = (v.position.xy - frame.viewport.xy * 0.5) / frame.raster.z;
    return view_depth(v) * sqrt(1.0 + dot(ray, ray));
}

// A rim reaches less than half the block. Only one neighbour on each
// axis and their common diagonal can reach this texel, for all eight
// directions around the face. A riser takes the lip of the cap above it.
fn painted_owner(v: VoxelVertex, place: Place, face: u32, p: vec2<u32>) -> u32 {
    var id = v.bits.x & 65535u;
    if level_of(v) != 0u || (v.bits.y & (WALL_BIT | 512u)) != 0u ||
        (v.bits.y >> 10u) != fringe[3] { return id; }
    let d = min(p, vec2<u32>(15u) - p);
    if min(d.x, d.y) >= 6u { return id; }
    let distance = painted_distance(v);
    // Dither only the colour choice. The geometric fade and depth are untouched.
    if distance >= 60.0 || (distance > 42.0 &&
        smoothstep(42.0, 60.0, distance) * 16.0 > f32(dither_threshold(v.position.xy)) + 0.5) { return id; }
    let c = place.voxel;
    if face == place.up {
        let axes = plane_axes(face >> 1u);
        let u = axis_unit(axes.x) * select(-1i, 1i, p.x >= 8u);
        let w = axis_unit(axes.y) * select(-1i, 1i, p.y >= 8u);
        let at = 16i * vec2<i32>(c[axes.x], c[axes.y]) + vec2<i32>(p);
        if d.x < 6u { id = brush(id, c + u, face, axes.y, at.y, d.x*d.x); }
        if d.y < 6u { id = brush(id, c + w, face, axes.x, at.x, d.y*d.y); }
        if d.x*d.x + d.y*d.y < 36u {
            id = brush(id, c + u + w, face, axes.y, at.y, d.x*d.x + d.y*d.y);
        }
    } else if (face >> 1u) != (place.up >> 1u) && p.y < 6u {
        let across = 3u - (face >> 1u) - (place.up >> 1u);
        let at = 16i * c[across] + i32(p.x);
        id = brush(id, c, face, across, at, p.y*p.y);
        let above = brush(id, c + vec3<i32>(face_normal(place.up)), face, across, at, p.y*p.y);
        if above != id && (materials[above].variation & THIN) == 0u {
            id = above;
        }
    }
    return id;
}

fn paint_gain(p: vec2<f32>) -> vec3<f32> {
    let dab = value_noise(p / 2.5) - 0.5;
    let drift = value_noise(p / 11.0 + vec2<f32>(9.0, -19.0))
        + value_noise(p / 43.0 + vec2<f32>(-7.0, 23.0)) - 1.0;
    return vec3<f32>(1.0 + 0.072 * dab) + drift * vec3<f32>(0.06, -0.007, -0.045);
}

// Shift only the choice of four-metre field, never the sampling grid.
// A metre of edge shares the first three bits. Each stroke uses three more.
fn field_cell(along: i32, across: i32, depth: i32, face: u32) -> i32 {
    let a = along >> 6u;
    if (along & 63i) < 50i { return a; }
    let w = cell_hash(vec3<i32>(a, across >> 4u, depth), face);
    let offset = (w & 7u) + ((w >> (8u + ((u32(across) & 15u) / 3u) * 3u)) & 7u);
    return (along + i32(offset)) >> 6u;
}

// Use the two lattice axes of this face. On a bank the image points down
// the local vertical. Keep the integer metre and fractional part separate
// even at the edge of a large planet. See the CPU repetition tests.
fn painted_color(v: VoxelVertex, base: Material, place: Place,
    gx: vec3<f32>, gy: vec3<f32>, tint: LandTint) -> vec4<f32> {
    let face = face_of(v);
    let axis = face >> 1u;
    var axes = plane_axes(axis);
    var sign = 1.0;
    if axis != (place.up >> 1u) {
        let up = place.up >> 1u;
        axes = vec2<u32>(3u - axis - up, up);
        sign = select(-1.0, 1.0, (place.up & 1u) == 1u);
    }
    let size = vec2<f32>(16.0);
    var cell = vec2<i32>(place.voxel[axes.x], place.voxel[axes.y]);
    var f = fract(vec2<f32>(v.grid[axes.x], v.grid[axes.y]));
    if sign < 0.0 {
        cell.y = -1i - cell.y;
        f.y = 1.0 - f.y;
    }
    var m = base;
    var dye = tint;
    if contact_rank(base) != 0u {
        let id = painted_owner(v, place, face, min(vec2<u32>(f * size), vec2<u32>(15u)));
        if id != (v.bits.x & 65535u) {
            m = materials[id];
            if m.tint_class != base.tint_class {
                dye = land_tint(place.plane, m.tint_class, false, place.land);
            }
        }
    }
    let field = (m.variation & FIELD) != 0u;
    let depth = place.voxel[axis];
    var block = cell;
    if field {
        let px = cell * 16i + min(vec2<i32>(f * size), vec2<i32>(15i));
        block = vec2<i32>(field_cell(px.x, px.y, depth, face), field_cell(px.y, px.x, depth, face));
    }
    let h = cell_hash(vec3<i32>(block, depth), face);
    // Opposite parities choose from disjoint sets of three variants.
    let pick = (u32(block.x ^ block.y ^ depth) & 1u) * 3u + (h >> 8u) % 3u;
    let turn = tile_transform(m.variation & 3u, h);
    let roll = vec2<f32>(vec2<u32>(h >> 12u, h >> 20u) & vec2<u32>(63u)) / size;
    let tex = turn * (vec2<f32>(cell & vec2<i32>(3i)) + f) + roll;
    let sub = vec2<u32>(vec2<i32>(floor(tex))) & vec2<u32>(3u);
    let layer = variant_layer(m) + select(pick, pick * 16u + sub.x + 4u * sub.y, field);
    var dx = turn * vec2<f32>(gx[axes.x], sign * gx[axes.y]);
    var dy = turn * vec2<f32>(gy[axes.x], sign * gy[axes.y]);
    // A riser seen from above, or a tread at a grazing angle, squeezes
    // one axis of the tile. The anisotropic filter then averages every
    // texel column on its own and draws fine stripes across the face.
    // Hold the long gradient to twice the short one: the face softens
    // evenly instead.
    let lengths = vec2<f32>(length(dx), length(dy));
    let cap = PAINTED_ANISOTROPY * min(lengths.x, lengths.y);
    dx *= min(1.0, cap / max(lengths.x, 1e-12));
    dy *= min(1.0, cap / max(lengths.y, 1e-12));
    let uv = clamp(pixel_art_uv(fract(tex), dx, dy, size), vec2<f32>(0.5) / size, vec2<f32>(1.0) - vec2<f32>(0.5) / size);
    let sample = textureSampleGrad(albedo_array, albedo_sampler, uv, layer, dx, dy);
    let far = smoothstep(26.0, 60.0, view_depth(v));
    let albedo = mix(sample.rgb * paint_gain(vec2<f32>(cell) + f), m.average_color, far);
    let colour = frame.tints[m.tint_class].rgb * dye.tint;
    return vec4<f32>(albedo * dye.shift * mix(vec3<f32>(1.0), colour, tint_weight(albedo)), sample.a);
}

// Per fragment, initialised by surface_color for all three G-buffer entries.
// The painted layout can round a distant crown without another interpolant.
var<private> painted_normal: vec2f;

// The closed cover prevents sky leaks under distant trees. A side can
// span several rows, so measure down from its upper edge in chart metres
// once across the whole quad. Grid is relative to the minimum corner.
// The fourth channel is the vertical component added to the flank normal.
fn crown_side(grid: vec3f, axis: u32, up: u32, bits: u32, pitch: f32, green: vec3f) -> vec4f {
    let vertical = up >> 1u;
    let u = (axis + 1u) % 3u;
    let span_u = f32(1u + ((bits >> 10u) & 63u)) * pitch;
    let span_v = f32(1u + ((bits >> 16u) & 63u)) * pitch;
    let h = select(span_v, span_u, vertical == u);
    let w = select(span_u, span_v, vertical == u);
    let down = select(h - grid[vertical], grid[vertical], (up & 1u) != 0u);
    let x = 2.0 * grid[3u - axis - vertical] / w - 1.0;
    let shoulder = x * x;
    // Narrow spires reach 34 m. Carry their skirts lower without
    // stretching a broad merged stand or the cliffs of the last levels.
    let spire = saturate((h - 16.0) * 0.125) * saturate((16.0 - w) * 0.125);
    let depth = down / min(h, 16.0 + 10.0 * spire);
    // Let adjacent crowns merge. The shoulders of the exposed flank
    // turn into shade first and its underside rounds up towards them.
    let shade = saturate(depth + (0.39 + 0.35 * spire * saturate(1.0 - 2.0 * depth)) * shoulder);
    let leaf = green * (1.0 - 0.79 * shade);
    // In a single row of L1 the real logs are still visible below.
    // From L5 onwards the top cell also stands in for the cliff itself.
    let foot = saturate((depth + 0.20 * shoulder - 0.56) * 2.8);
    let wood = vec3f(0.038, 0.026, 0.018) + vec3f(0.12, 0.11, 0.10)
        * select(0.0, saturate((down - 16.0) * 0.125), pitch >= 32.0);
    let band = foot * foot * (3.0 - 2.0 * foot) * saturate((h - 2.0) * 0.5);
    // Turn the cap towards the sky and fold the skirt back under it.
    // The trunk below the last tier retains its vertical sides.
    let tip = saturate(1.0 - 3.0 * shade);
    let skirt = saturate((shade - 0.40) * 6.0);
    let tilt = (1.8 * tip - 0.56 * skirt) * (1.0 - band);
    return vec4f(leaf + (wood - leaf) * band, tilt);
}

// The closed cover rises with stocking from 0.35 to 0.80 (far_crown).
// Its upper surface averages sunlit leaves and gaps in shade. Fit the
// near crown's mean sky and direct shares (~0.81 and ~0.83) to the one
// channel available: 0.86 sky gives 0.79 sun via sun_openness. Ground
// seen through a gap keeps the stronger shade of the forest floor.
// Only the last cascade blends to these values. No shade is baked into
// the regional palette shared with the last leaf meshes and orbit maps.
fn woodland_openness(wood: f32, leaves: bool) -> f32 {
    let t = saturate((wood - 0.35) / 0.45);
    let cover = t * t * (3.0 - 2.0 * t);
    return 1.0 - select(CANOPY_SHADE, 0.14, leaves) * cover;
}

// Apply after local tint and texture selection on every LOD. At 150 m each
// pair of crowns (or trunks) retains one sixth of its linear RGB difference.
// Allow headroom for the larger contrast after display encoding.
fn forest_colour(v: VoxelVertex, color: vec4<f32>, leaves: bool, place: Place) -> vec4<f32> {
    let key = place.canopy_key;
    if leaves && key > 0.0 {
        // Same regional endpoints as the last crown instances and D19.
        // Interpolate the filtered face map before converting to linear light.
        let green = mix(vec3f(56,103,75), vec3f(88,126,69), saturate((key - 238.0) / 8.0));
        let birch = mix(green, vec3f(136,161,79), saturate((key - 246.0) * 0.5));
        let rgb = mix(birch, vec3f(191,137,48), saturate((key - 248.0) * 0.5));
        let fade = smoothstep(90.0, 240.0, painted_distance(v));
        var crown = pow(rgb / 255.0, vec3f(2.2));
        // A sparse shrub shares its footprint with the surrounding meadow.
        // Use the same stocking at every level, including across L2/L3.
        // Above 0.38 the coarse cover starts carrying crowns of its own.
        if place.land.wood < 0.38 {
            let dry = saturate(0.5 + 0.55 * place.land.dryness);
            let meadow = mix(meadow_colour(dry), GRASS_SAGE, 0.8 * place.land.alpine);
            let turf = frame.tints[TINT_GRASS].rgb * 0.5 * meadow;
            crown = mix(crown, turf, 0.78 * (1. - smoothstep(0.06, 0.38, place.land.wood)));
        }
        var rgb_lit = mix(color.rgb, crown, fade);
        // Keep top faces at the same regional colour as the leaf layer
        // and the orbital first-hit maps. Preserve coverage during fades.
        let face = face_of(v);
        if level_of(v) != 0u && face != place.up {
            if (face >> 1u) == (place.up >> 1u) {
                rgb_lit *= 0.32;
            } else {
                let pitch = f32(1u << (level_of(v) - (v.place.y >> 31u)));
                let side = crown_side(v.grid, face >> 1u, place.up, v.bits.y, pitch, rgb_lit);
                rgb_lit = side.rgb;
                // Only the environment body's axes coincide with render
                // space. A wall closes a step and keeps its top normal.
                if (v.object_flags & 15u) == 0u && (v.bits.y & WALL_BIT) == 0u {
                    let n = face_normal(face) + side.w * face_normal(place.up);
                    painted_normal = octahedral_encode(normalize(n));
                }
            }
        }
        return vec4f(rgb_lit, color.a);
    }
    let forest_tint = select(vec3<f32>(0.12, 0.075, 0.045), 0.4 * frame.tints[TINT_FOLIAGE].rgb, leaves);
    let fade = (5.0 / 6.0) * smoothstep(75.0, 150.0, painted_distance(v));
    return vec4<f32>(mix(color.rgb, forest_tint, fade), color.a);
}

// End painted layout
fn surface_color(v: VoxelVertex, m: Material) -> Surface {
    // Derivatives first, in uniform control flow.
    let size = frame.raster.xy;
    let raw_dx = dpdx(v.tex);
    let raw_dy = dpdy(v.tex);
    // Begin painted layout
    painted_normal = encoded_normal(v);
    let gx = dpdx(v.grid);
    let gy = dpdy(v.grid);
    // End painted layout
    let face = face_of(v);
    let variation = variation_of(v, m);
    let place = place_of(v, face);
    let land = place.land;
    let tint_class = tint_class_of(v, m);
    let varied = land_tint(place.plane, tint_class, (variation & VARIATION_FOLIAGE) != 0u, land);
    let tint = base_color(v, m) * varied.tint;
    let shift = varied.shift;
    var color = vec4<f32>(tint, 1.0);
    // Begin painted layout
    if is_textured(v) && !is_debug_coloured(v) && (m.variation & PAINTED) != 0u && fringe[3] != 0xffffffffu {
        color = painted_color(v, m, place, gx, gy, varied);
    } else
    // End painted layout
    if is_textured(v) {
        var cell = place.voxel;
        let column = (variation & VARIATION_COLUMN) != 0u;
        if column {
            // The whole column of cells along the texture's up axis shares one hash.
            cell *= vec3<i32>(1i) - axis_unit(up_axis_of(v));
        }
        let hash = cell_hash(cell, face);
        let turn = tile_transform(variation & 3u, hash);
        let tile = floor(v.tex);
        var tex = tile + vec2<f32>(0.5) + turn * (v.tex - tile - vec2<f32>(0.5));
        // Begin painted layout
        let wear = !is_debug_coloured(v) && (m.variation & WEAR) != 0u && fringe[3] != 0xffffffffu;
        if wear {
            tex.x += f32((hash >> 12u) & 15u) / 16.0;
        }
        // End painted layout
        if column {
            // Down the tile by a whole number of texels: the tile repeats along its up axis.
            tex.y += floor(f32((hash >> 12u) & 255u) * (1.0 / 256.0) * size.y) / size.y;
        }
        let dx = turn * raw_dx;
        let dy = turn * raw_dy;
        let uv = pixel_art_uv(tex, dx, dy, size);
        let span = (abs(dx) + abs(dy)) * size;
        let variants = (variation >> VARIANT_SHIFT) & 15u;
        var layer = texture_layer(m);
        if variants > 0u {
            let pick = (hash >> 8u) % (variants + 1u);
            layer = select(layer, variant_layer(m) + pick - 1u, pick > 0u);
        }
        // Ground cover on the tops of covered ground (faces equal to the up face), texel by
        // texel: its layers follow the variants.
        if (variation & VARIATION_GROUND_COVER) != 0u && face == place.up {
            let p = (vec2<f32>(place.texel) + vec2<f32>(0.5)) * (1.0 / 16.0);
            let cover = ground_cover(place.texel, p, land, max(span.x, span.y));
            if cover > 0u {
                layer = variant_layer(m) + variants + cover - 1u;
            }
        }
        // The side of a grass cell shows its top's grass with distance (GRASS_SIDE_NEAR) on
        // more and more of its pixels, darker towards its foot: image y runs down from the top
        // of the tile (grass_side turns by mirror images only, which keep it). The shade of the
        // bank fades out farther away, where the lighting pass shades a hillside as one slope
        // and the bank would draw a line along every step.
        let grass_side = tint_class == TINT_GRASS && (face >> 1u) != (place.up >> 1u)
            && (variation & VARIATION_TOP_LAYER) != 0u;
        let distance = view_depth(v);
        let far = select(0.0, smoothstep(GRASS_SIDE_NEAR, GRASS_SIDE_FAR, distance), grass_side);
        let banked = far > 0.0 && (f32(dither_threshold(v.position.xy)) + 0.5) / 16.0 < far;
        // The side of a crest cell is the ground of the face it looks out of: its top's
        // layer (or ground cover), without the bank's shade.
        let crest_top = place.crest && tint_class == TINT_GRASS
            && (variation & VARIATION_TOP_LAYER) != 0u;
        if crest_top {
            layer = top_layer(m);
        }
        let top = banked && !crest_top;
        // Foliage seen at a grazing angle (the underside of a canopy from below): the
        // anisotropic filter averaged the coverage of the leaves along the long axis of the
        // footprint, and the alpha test cut that average into streaks like brushed paint
        // (beauty review E2, round 7). The long gradient is held to FOLIAGE_ANISOTROPY times
        // the short one: the texels stay sharp and blocky, and temporal anti-aliasing
        // averages the cut coverage over the frames' jitter instead.
        var grad_x = dx;
        var grad_y = dy;
        if (variation & VARIATION_FOLIAGE) != 0u {
            let lengths = vec2<f32>(length(dx), length(dy));
            let cap = FOLIAGE_ANISOTROPY * min(lengths.x, lengths.y);
            grad_x *= min(1.0, cap / max(lengths.x, 1e-12));
            grad_y *= min(1.0, cap / max(lengths.y, 1e-12));
        }
        let texel = textureSampleGrad(
            albedo_array,
            albedo_sampler,
            uv,
            select(layer, top_layer(m), top),
            grad_x,
            grad_y,
        );
        var rgb = texel.rgb * mix(vec3<f32>(1.0), tint, tint_weight(texel.rgb));
        if top {
            let foot = clamp(tex.y - tile.y, 0.0, 1.0);
            rgb *= mix(
                GRASS_BANK_SHADE * (1.0 - GRASS_BANK_FOOT * foot),
                1.0,
                smoothstep(GRASS_BANK_FLAT.x, GRASS_BANK_FLAT.y, distance),
            );
        }
        let alpha = texel.a;
        color = vec4<f32>(rgb * shift, alpha);
        // Begin painted layout
        if wear {
            // Keep the board joints aligned. Weathering crosses them.
            let axes = plane_axes(face >> 1u);
            let p = vec2<f32>(vec2<i32>(place.voxel[axes.x], place.voxel[axes.y]))
                + fract(vec2<f32>(v.grid[axes.x], v.grid[axes.y]));
            let stain = smoothstep(0.53, 0.78, value_noise(p * vec2<f32>(1.2, 4.0)));
            color = vec4<f32>(color.rgb * paint_gain(p) * (1.0 - 0.12 * stain), alpha);
        }
        // End painted layout
    } else if variation != 0u {
        // One brightness per cell of the level, within 3 percent (5 percent drew a patchwork
        // of 8 m squares on the coarse levels; beauty review E2, round 5).
        let shade = f32(cell_hash(place.cell, face) & 255u) / 255.0;
        color = vec4<f32>(tint * shift * (0.97 + 0.06 * shade), 1.0);
    }
    var openness = select(1.0, sky_openness(land), translucency(v, m) < 0.9);
    // Begin painted layout
    // Land grids use bit 6. Player blocks retain their chosen species colours.
    let tree = m.variation & (VARIATION_FOLIAGE | VARIATION_COLUMN);
    if (v.object_flags & 64u) != 0u && (m.variation & PAINTED) != 0u &&
        (v.bits.y & 512u) == 0u && !is_debug_coloured(v) {
        let leaves = (tree & VARIATION_FOLIAGE) != 0u;
        if tree != 0u {
            color = forest_colour(v, color, leaves, place);
        }
        if place.canopy_key > 0.0 && (leaves || tint_class == TINT_GRASS) {
            openness = woodland_openness(land.wood, leaves);
        }
    }
    // End painted layout
    return Surface(color, openness);
}

// 4x4 ordered dither threshold in 0..16 at `pixel`. Rotated by the frame index while temporal
// anti-aliasing accumulates the frames (the pattern then averages out); fixed otherwise, so
// that a cross-fade does not crawl.
// The matrix (0 8 2 10 / 12 4 14 6 / 3 11 1 9 / 15 7 13 5) is computed from the bits of x ^ y
// and y instead of read from a local array, which cost the G-buffer pass registers.
fn dither_threshold(pixel: vec2<f32>) -> u32 {
    let shift = select(0u, frame.scratch.z, frame.anchor.w > 0.5);
    let p = (vec2<u32>(pixel) + vec2<u32>(shift, shift >> 2u)) & vec2<u32>(3u);
    let a = p.x ^ p.y;
    let pattern = ((a & 1u) << 3u) | ((p.y & 1u) << 2u) | (a & 2u) | ((p.y >> 1u) & 1u);
    // The crack checks' switch (VoxelRenderer::set_uniform_dither): one threshold for every
    // pixel, stored plus one.
    let uniform_threshold = u32(frame.ground_view.w);
    return select(pattern, uniform_threshold - 1u, uniform_threshold > 0u);
}

// Whether the fade of the fragment's item keeps the pixel (docs/STREAMING.md §6.3): a child
// keeps the thresholds below its level, a parent those at or above it, in integers, so that
// the members of a family keep every threshold exactly once.
fn fade_keeps(v: VoxelVertex, pixel: vec2<f32>) -> bool {
    let threshold = dither_threshold(pixel);
    let level = fade_level_of(v);
    return threshold < object_fade_level(v.object_flags)
        && select((threshold < level), (threshold >= level), fade_parent_of(v));
}

struct GBuffer {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) material: vec4<f32>,
    @location(3) velocity: vec2<f32>,
}

// The G-buffer texels of a fragment. `inside` marks a back face of foliage: the inside of a
// crown seen through a gap in its near side; its normal is turned towards the eye and the
// material's alpha (0) tells the lighting pass that the sun and most of the sky do not reach
// it. Every other fragment stores its openness to the sky there (`openness`, see
// [`sky_openness`], [`woodland_openness`]: at least 1 - CANOPY_SHADE). The alpha of the
// normal target is 0 for natural ground (VARIATION_TERRAIN), 1 for everything else.
fn gbuffer(
    v: VoxelVertex,
    m: Material,
    albedo: vec3<f32>,
    inside: bool,
    openness: f32,
) -> GBuffer {
    var out: GBuffer;
    // Positive max-half marks static geometry; zero is a valid moving-grid velocity.
    out.velocity = vec2<f32>(65504.0);
    if (v.object_flags & 16u) != 0u {
        out.velocity = vec2<f32>(-32768.0);
        if v.previous_clip.z > 0.0 {
            let pixel_scale = vec2<f32>(0.5,-0.5) * frame.viewport.xy;
            let previous_pixel = 0.5 * frame.viewport.xy + (v.previous_clip.xy / v.previous_clip.z) * pixel_scale;
            let jitter = vec2<f32>(frame.sky_zenith.w, frame.sky_horizon.w) * pixel_scale;
            out.velocity = clamp(previous_pixel - v.position.xy + jitter, vec2<f32>(-32768.0), vec2<f32>(32768.0));
        }
    }
    // The albedo's alpha is the pixel's fade code for the lighting pass, in 255ths
    // (FADE_CODE_FULL and fade_code_* in voxel/common.wgsl): 255 an item that keeps every
    // threshold, 1 + level for a fading child and 18 + level for a fading parent (level
    // 0..16 at the frame clock), 0 no geometry. The members of a fading family lie
    // interleaved pixel by pixel at different heights (up to half a coarse cell apart, 21 m
    // between the seas of levels 5 and 6): the screen-space marches must not take the other
    // member's pixels for occluders (`fade_foreign` in lighting.wgsl).
    var fade_code = FADE_CODE_FULL;
    if is_fading(v) {
        fade_code = 1u + fade_level_of(v) + select(0u, FADE_CODE_ROLE, fade_parent_of(v));
    }
    out.albedo = vec4<f32>(albedo, f32(fade_code) / 255.0);
    // The vertex shader encoded the front face's normal; a back face turns it round.
    var normal = encoded_normal(v);
    // Begin painted layout
    normal = painted_normal;
    // End painted layout
    if inside {
        normal = octahedral_encode(-octahedral_decode(normal));
    }
    let terrain = (variation_of(v, m) & VARIATION_TERRAIN) != 0u;
    let terms = surface_terms(m);
    // The two bits of the normal target's alpha: 0 natural ground, 1 everything else, 1/3 and
    // 2/3 the same for the wall quads of streamed chunks. A wall stands in for the top it
    // closes a step of, and the lighting pass must not start the sun's march at its foot
    // below the lip of the higher level nor darken the crease it stands in: both drew every
    // level border as a dark line across the land (beauty review E3, round 2).
    let wall = debug_colour_kind(v) == 0u && (v.bits.y & WALL_BIT) != 0u;
    let flag = select(select(1.0, 0.0, terrain), select(2.0 / 3.0, 1.0 / 3.0, terrain), wall);
    out.normal = vec4<f32>(normal, terms.x, flag);
    var transmission = translucency(v, m);
    let slot = v.object_flags & 15u;
    if slot != 0u {
        let c = u32(round(transmission * 15.0));
        transmission = f32((c << 4u) | (c ^ slot)) / 255.0;
    }
    out.material = vec4<f32>(terms.y, terms.z, transmission, select(openness, 0.0, inside));
    // Begin painted layout
    if (m.variation & BIRCH_LOG) != 0u && frame.ground.w < 0. &&
        slot == 0u && !is_debug_coloured(v) {
        // A little scattered daylight on the paper bark, strongest on
        // vertical faces under high sun. Keep a softer return on exposed
        // step undersides. The lighting pass multiplies it by the painted
        // albedo, including the dark marks, at the usual exposure.
        let n = octahedral_decode(normal);
        let sun = frame.sun_direction.xyz;
        let day = smoothstep(0.,0.55,dot(frame.up.xyz,sun)) * smoothstep(0.,0.4,frame.sun_color.g);
        let side = 1. - 0.44 * saturate(-dot(n,frame.up.xyz));
        let paper = 0.125 * day * side * openness * (1. - saturate(dot(n,sun)));
        let e = max(m.emissive,0.) + paper;
        out.material.g = e / (1. + e);
    }
    // End painted layout
    return out;
}

// How much light passes through the surface, 0..1 (material.b of the G-buffer; the lighting
// pass wraps the sun's light around such surfaces and gives them no sky reflection): 1 for
// foliage (leaves, opaque leaf blocks of the far levels included, everything tinted like
// foliage), 0.6 for grass (its blades stand up, so a low sun still lights a meadow), 0 for
// the rest.
fn translucency(v: VoxelVertex, m: Material) -> f32 {
    let tint_class = tint_class_of(v, m);
    if (variation_of(v, m) & VARIATION_FOLIAGE) != 0u || tint_class == TINT_FOLIAGE {
        return 1.0;
    }
    return select(0.0, 0.6, tint_class == TINT_GRASS);
}

@fragment
fn fs_opaque(v: VoxelVertex) -> GBuffer {
    let m = material_of(v);
    let surface = surface_color(v, m);
    return gbuffer(v, m, surface.color.rgb, false, surface.openness);
}

// The cutout pipeline rasterises both sides of its quads (a recorded deviation from "back
// faces are culled", contract §2.3). Leaves of one crown share a cull group, so a crown is a
// single shell of faces (contract §5.2); seen from one side only, every gap in its leaves
// showed the sky through the whole crown. Drawn from both sides, a gap in the near side shows
// the far side's leaves from within, which the lighting pass shades as the dark inside of the
// crown. Back faces of everything else the pipeline draws (fading opaque items) are discarded,
// except in the Holes view, which writes them magenta (docs/STREAMING.md §6.10).
@fragment
fn fs_cutout(v: VoxelVertex, @builtin(front_facing) front: bool) -> GBuffer {
    let hole = !front && !is_two_sided(v);
    if hole && frame.mode.x != DEBUG_VIEW_HOLES {
        discard;
    }
    let m = material_of(v);
    let surface = surface_color(v, m);
    if surface.color.a < 0.5 || !fade_keeps(v, v.position.xy) {
        discard;
    }
    if frame.mode.x == DEBUG_VIEW_HOLES && !is_two_sided(v) {
        // The vertex stage coloured the back faces (see vs_voxel).
        return gbuffer(v, m, surface.color.rgb, false, 1.0);
    }
    var albedo = surface.color.rgb;
    // The LOD view hatches fading items with diagonal stripes.
    if frame.mode.x == DEBUG_VIEW_LOD_LEVEL && is_fading(v) {
        let p = vec2<u32>(v.position.xy);
        albedo *= select(1.0, 0.35, ((p.x + p.y) >> 2u) % 2u == 0u);
    }
    return gbuffer(v, m, albedo, !front, surface.openness);
}

// The Holes view's pipeline for opaque and fluid items (docs/STREAMING.md §6.10): both sides
// are rasterised; a back face that wins the depth test is written pure magenta (the vertex
// stage gave it that colour, see vs_voxel), a front face as its unlit albedo (the composite
// pass shows the albedo), so that every pixel where the inside of a surface shows through a
// crack is magenta.
@fragment
fn fs_holes(v: VoxelVertex) -> GBuffer {
    // The surface first: its derivatives need uniform control flow.
    let m = material_of(v);
    let surface = surface_color(v, m);
    return gbuffer(v, m, surface.color.rgb, false, surface.openness);
}

// Overdraw debug view: every fragment the fade of its item keeps adds one (additive blending,
// no depth test), so a parent and a child of one family add up to exactly one everywhere.
@fragment
fn fs_overdraw(v: VoxelVertex) -> @location(0) vec4<f32> {
    if !fade_keeps(v, v.position.xy) {
        discard;
    }
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
