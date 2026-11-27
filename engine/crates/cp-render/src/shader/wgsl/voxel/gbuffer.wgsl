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
@group(1) @binding(0) var albedo_array: texture_2d_array<f32>;
@group(1) @binding(1) var albedo_sampler: sampler;
// The ground map (cp_render::voxel::GroundMap): r dryness, g canopy, b alpine, a weight.
@group(1) @binding(2) var ground_map: texture_2d<f32>;
@group(1) @binding(3) var ground_sampler: sampler;

// What the vertex shader hands the fragments: 17 interpolated components. The far levels draw
// quads of a pixel or two, whose fragments cost little but their interpolants a lot (four more
// components made the G-buffer pass a sixth slower at 1.0 M triangles), so the per-quad values
// travel as few components as they can without losing a bit: the integers are packed into bit
// fields (read them with the accessors below), the floats are kept as they are.
struct VoxelVertex {
    @builtin(position) position: vec4<f32>,
    // Texture coordinates in tiles (one tile per metre): x image right, y image down.
    @location(0) tex: vec2<f32>,
    // xyz: position in the grid in metres (exact at the corners), for the tint variation and
    // the cell of a fragment; w: distance from the eye along the view direction (m), clip w of
    // the perspective projection.
    @location(1) grid: vec4<f32>,
    // rgb: textured quads: the tint; untextured ones: the material's average colour times the
    // tint. a: x of the face's render-space normal, octahedrally encoded as the G-buffer stores
    // it ([`encoded_normal`]; once per quad here rather than in every fragment).
    @location(2) @interpolate(flat) color: vec4<f32>,
    // x: y of the encoded normal; yzw: the G-buffer's roughness and metallic (each clamped to
    // 0..1) and its emissive code e / (1 + e) of the material's emission e >= 0.
    @location(3) @interpolate(flat) surface: vec4<f32>,
    // Bit fields. x: texture layer (bits 0-15), the material's top_layer (bits 16-31, see
    // VARIATION_TOP_LAYER); y: first variant layer (bits 0-15), the item's fade (bits 16-24),
    // face index (bits 25-27), textured (bit 28), two-sided (bit 29: foliage of the cutout
    // layer), the grid axis along which the texture's image up runs (bits 30-31); z: the
    // material's variation bits (bits 0-11), tint class (bits 12-13; 0 in the LOD and draw-path
    // views), LOD level (bits 14-18). Texture layers lie below the device's
    // max_texture_array_layers (at most 2048, cp_render::gpu::limits), the variation bits below
    // 2^12 (GpuMaterial::validate).
    @location(4) @interpolate(flat) bits: vec3<u32>,
}

fn texture_layer(v: VoxelVertex) -> u32 {
    return v.bits.x & 0xffffu;
}

fn top_layer(v: VoxelVertex) -> u32 {
    return v.bits.x >> 16u;
}

fn variant_layer(v: VoxelVertex) -> u32 {
    return v.bits.y & 0xffffu;
}

// The item's fade word: coverage in bits 0-7, complement in bit 8.
fn fade_of(v: VoxelVertex) -> u32 {
    return (v.bits.y >> 16u) & 0x1ffu;
}

fn face_of(v: VoxelVertex) -> u32 {
    return (v.bits.y >> 25u) & 7u;
}

fn is_textured(v: VoxelVertex) -> bool {
    return ((v.bits.y >> 28u) & 1u) != 0u;
}

fn is_two_sided(v: VoxelVertex) -> bool {
    return ((v.bits.y >> 29u) & 1u) != 0u;
}

fn up_axis_of(v: VoxelVertex) -> u32 {
    return v.bits.y >> 30u;
}

fn variation_of(v: VoxelVertex) -> u32 {
    return v.bits.z & 0xfffu;
}

fn tint_class_of(v: VoxelVertex) -> u32 {
    return (v.bits.z >> 12u) & 3u;
}

fn level_of(v: VoxelVertex) -> u32 {
    return (v.bits.z >> 14u) & 31u;
}

fn encoded_normal(v: VoxelVertex) -> vec2<f32> {
    return vec2<f32>(v.color.a, v.surface.x);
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

@vertex
fn vs_voxel(@builtin(vertex_index) vertex: u32, @location(0) bucket: vec2<u32>) -> VoxelVertex {
    let item = items[bucket.x];
    let object = objects[item.object];
    let quad = quads[bucket.y + (vertex >> 2u)];

    // Corner of the quad: vertex k is corner CORNER_MAP[negative][k], [0,1,2,3] or [0,3,2,1].
    let face = (quad.x >> 25u) & 7u;
    let axis = face >> 1u;
    let negative = (face & 1u) == 1u;
    let k = vertex & 3u;
    let corner = select(k, (4u - k) & 3u, negative);
    let width = ((quad.x >> 15u) & 31u) + 1u;
    let height = ((quad.x >> 20u) & 31u) + 1u;
    let du = select(0u, width, corner == 1u || corner == 2u);
    let dv = select(0u, height, corner >= 2u);
    let cell = vec3<i32>(vec3<u32>(quad.x & 31u, (quad.x >> 5u) & 31u, (quad.x >> 10u) & 31u));
    let normal_axis = axis_unit(axis);
    let u_axis = (axis + 1u) % 3u;
    let v_axis = (axis + 2u) % 3u;
    let plane = select(normal_axis, vec3<i32>(0i), negative);
    let lattice = cell + plane + axis_unit(u_axis) * i32(du) + axis_unit(v_axis) * i32(dv);

    // Position: integer offset from the anchor first, then the matrix with the fraction.
    let cell_size = item_cell_size(item);
    let local = (item.origin - object.anchor) + lattice * cell_size;
    let clip = object.local_to_clip * vec4<f32>(vec3<f32>(local), 1.0);
    // Then outward along both edges by the edge overlap, in clip space so that no precision
    // of the integer position is lost: (outward sign along u, along v) * metres.
    let u_clip = axis_column(object.local_to_clip, u_axis);
    let v_clip = axis_column(object.local_to_clip, v_axis);
    let outward = vec2<f32>(select(-1.0, 1.0, du != 0u), select(-1.0, 1.0, dv != 0u));
    let push = outward * edge_push(clip, u_clip, v_clip);
    var out: VoxelVertex;
    out.position = clip + u_clip * push.x + v_clip * push.y;

    let normal = vec3<f32>(normal_axis) * select(1.0, -1.0, negative);
    let encoded = octahedral_encode(normalize((object.local_to_render * vec4<f32>(normal, 0.0)).xyz));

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

    let material = materials[quad.y & 0xffffu];
    var tint_class = material.tint_class & 3u;
    let tint = frame.tints[tint_class].rgb;
    let level = item_level(item);
    var textured = level < TEXTURED_LEVELS;
    var color = select(material.average_color * tint, tint, textured);
    var variation = material.variation;
    let view = frame.mode.x;
    if view == DEBUG_VIEW_LOD_LEVEL {
        color = lod_color(level);
        textured = false;
        tint_class = 0u;
        variation = 0u;
    } else if view == DEBUG_VIEW_DRAW_PATH {
        color = draw_mode_color(frame.mode.y);
        textured = false;
        tint_class = 0u;
        variation = 0u;
    }
    out.color = vec4<f32>(color, encoded.x);
    let emissive = max(material.emissive, 0.0);
    out.surface = vec4<f32>(
        encoded.y,
        clamp(material.roughness, 0.0, 1.0),
        clamp(material.metallic, 0.0, 1.0),
        emissive / (1.0 + emissive),
    );
    // The cutout layer is drawn from both sides (see fs_cutout).
    let two_sided = item_layer(item) == LAYER_CUTOUT;
    out.bits = vec3<u32>(
        (material.texture_layer & 0xffffu) | (material.top_layer << 16u),
        (material.variant_layer & 0xffffu)
            | ((item.fade & 0x1ffu) << 16u)
            | (face << 25u)
            | (select(0u, 1u, textured) << 28u)
            | (select(0u, 1u, two_sided) << 29u)
            | (up_axis << 30u),
        (variation & 0xfffu) | (tint_class << 12u) | (level << 14u),
    );
    // Grid coordinates of the corner, exact in integers (f32 holds them exactly up to 16,000 km).
    let grid = item.origin + lattice * cell_size;
    out.grid = vec4<f32>(vec3<f32>(grid), out.position.w);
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

// The land under a point of the grid plane (voxel/land.wgsl).
fn land_at(position: vec2<f32>) -> Land {
    let uv = (position - frame.ground_map.xy) * frame.ground_map.z;
    return land_from_texel(textureSampleLevel(ground_map, ground_sampler, uv, 0.0));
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
fn ground_cover(position: vec2<f32>, land: Land, span: f32) -> u32 {
    if land.weight < 0.5 {
        return 0u;
    }
    let texel = floor(position * 16.0);
    let p = (texel + vec2<f32>(0.5)) * (1.0 / 16.0);
    let cell = vec2<i32>(texel);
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
// Also returns the openness of the place to the sky ([`sky_openness`], 1 for foliage), from
// the same sample of the ground map.
struct Surface {
    color: vec4<f32>,
    openness: f32,
}

fn surface_color(v: VoxelVertex) -> Surface {
    // Derivatives first, in uniform control flow.
    let size = frame.raster.xy;
    let raw_dx = dpdx(v.tex);
    let raw_dy = dpdy(v.tex);
    let face = face_of(v);
    let variation = variation_of(v);
    let inside = v.grid.xyz - face_normal(face) * 0.5;
    let land = land_at(v.grid.xz);
    let tint_class = tint_class_of(v);
    let varied = land_tint(v.grid.xz, tint_class, (variation & VARIATION_FOLIAGE) != 0u, land);
    let tint = v.color.rgb * varied.tint;
    let shift = varied.shift;
    var color = vec4<f32>(tint, 1.0);
    if is_textured(v) {
        var cell = vec3<i32>(floor(inside));
        let column = (variation & VARIATION_COLUMN) != 0u;
        if column {
            // The whole column of cells along the texture's up axis shares one hash.
            cell *= vec3<i32>(1i) - axis_unit(up_axis_of(v));
        }
        let hash = cell_hash(cell, face);
        let turn = tile_transform(variation & 3u, hash);
        let tile = floor(v.tex);
        var tex = tile + vec2<f32>(0.5) + turn * (v.tex - tile - vec2<f32>(0.5));
        if column {
            // Down the tile by a whole number of texels: the tile repeats along its up axis.
            tex.y += floor(f32((hash >> 12u) & 255u) * (1.0 / 256.0) * size.y) / size.y;
        }
        let dx = turn * raw_dx;
        let dy = turn * raw_dy;
        let uv = pixel_art_uv(tex, dx, dy, size);
        let span = (abs(dx) + abs(dy)) * size;
        let variants = (variation >> VARIANT_SHIFT) & 15u;
        var layer = texture_layer(v);
        if variants > 0u {
            let pick = (hash >> 8u) % (variants + 1u);
            layer = select(layer, variant_layer(v) + pick - 1u, pick > 0u);
        }
        // Ground cover on the tops of covered ground (+Y faces), texel by texel: its layers
        // follow the variants.
        if (variation & VARIATION_GROUND_COVER) != 0u && face == 2u {
            let cover = ground_cover(v.grid.xz, land, max(span.x, span.y));
            if cover > 0u {
                layer = variant_layer(v) + variants + cover - 1u;
            }
        }
        // The side of a grass cell shows its top's grass with distance (GRASS_SIDE_NEAR) on
        // more and more of its pixels, darker towards its foot: image y runs down from the top
        // of the tile (grass_side turns by mirror images only, which keep it). The shade of the
        // bank fades out farther away, where the lighting pass shades a hillside as one slope
        // and the bank would draw a line along every step.
        let grass_side = tint_class == TINT_GRASS && (face >> 1u) != 1u
            && (variation & VARIATION_TOP_LAYER) != 0u;
        let far = select(0.0, smoothstep(GRASS_SIDE_NEAR, GRASS_SIDE_FAR, v.grid.w), grass_side);
        let top = far > 0.0 && (f32(dither_threshold(v.position.xy)) + 0.5) / 16.0 < far;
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
            select(layer, top_layer(v), top),
            grad_x,
            grad_y,
        );
        var rgb = texel.rgb * mix(vec3<f32>(1.0), tint, tint_weight(texel.rgb));
        if top {
            let foot = clamp(tex.y - tile.y, 0.0, 1.0);
            rgb *= mix(
                GRASS_BANK_SHADE * (1.0 - GRASS_BANK_FOOT * foot),
                1.0,
                smoothstep(GRASS_BANK_FLAT.x, GRASS_BANK_FLAT.y, v.grid.w),
            );
        }
        let alpha = texel.a;
        color = vec4<f32>(rgb * shift, alpha);
    } else if variation != 0u {
        // One brightness per cell of the level, within 3 percent (5 percent drew a patchwork
        // of 8 m squares on the coarse levels; beauty review E2, round 5).
        let cell_metres = f32(1u << level_of(v));
        let cell = vec3<i32>(floor(inside / cell_metres));
        let shade = f32(cell_hash(cell, face) & 255u) / 255.0;
        color = vec4<f32>(tint * shift * (0.97 + 0.06 * shade), 1.0);
    }
    let openness = select(1.0, sky_openness(land), translucency(v) < 0.9);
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
    return ((a & 1u) << 3u) | ((p.y & 1u) << 2u) | (a & 2u) | ((p.y >> 1u) & 1u);
}

// Whether a fading item keeps the pixel: the item keeps threshold t < coverage, its
// complement keeps t >= 1 - coverage, with t = (bayer + 0.5) / 16.
fn fade_keeps(fade: u32, pixel: vec2<f32>) -> bool {
    let coverage = f32(fade & 255u) / 255.0;
    if (fade & 255u) == FADE_FULL {
        return true;
    }
    let t = (f32(dither_threshold(pixel)) + 0.5) / 16.0;
    if (fade & 256u) != 0u {
        return t >= 1.0 - coverage;
    }
    return t < coverage;
}

struct GBuffer {
    @location(0) albedo: vec4<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) material: vec4<f32>,
}

// The G-buffer texels of a fragment. `inside` marks a back face of foliage: the inside of a
// crown seen through a gap in its near side; its normal is turned towards the eye and the
// material's alpha (0) tells the lighting pass that the sun and most of the sky do not reach
// it. Every other fragment stores its openness to the sky there (`openness`, see
// [`sky_openness`]: 1 for leaves, at least 1 - CANOPY_SHADE otherwise). The alpha of the
// normal target is 0 for natural ground (VARIATION_TERRAIN), 1 for everything else.
fn gbuffer(v: VoxelVertex, albedo: vec3<f32>, inside: bool, openness: f32) -> GBuffer {
    var out: GBuffer;
    out.albedo = vec4<f32>(albedo, 1.0);
    // The vertex shader encoded the front face's normal; a back face turns it round.
    var normal = encoded_normal(v);
    if inside {
        normal = octahedral_encode(-octahedral_decode(normal));
    }
    let terrain = (variation_of(v) & VARIATION_TERRAIN) != 0u;
    out.normal = vec4<f32>(normal, v.surface.y, select(1.0, 0.0, terrain));
    out.material = vec4<f32>(
        v.surface.z,
        v.surface.w,
        translucency(v),
        select(openness, 0.0, inside),
    );
    return out;
}

// How much light passes through the surface, 0..1 (material.b of the G-buffer; the lighting
// pass wraps the sun's light around such surfaces and gives them no sky reflection): 1 for
// foliage (leaves, opaque leaf blocks of the far levels included, everything tinted like
// foliage), 0.6 for grass (its blades stand up, so a low sun still lights a meadow), 0 for
// the rest.
fn translucency(v: VoxelVertex) -> f32 {
    let tint_class = tint_class_of(v);
    if (variation_of(v) & VARIATION_FOLIAGE) != 0u || tint_class == TINT_FOLIAGE {
        return 1.0;
    }
    return select(0.0, 0.6, tint_class == TINT_GRASS);
}

@fragment
fn fs_opaque(v: VoxelVertex) -> GBuffer {
    let surface = surface_color(v);
    return gbuffer(v, surface.color.rgb, false, surface.openness);
}

// The cutout pipeline rasterises both sides of its quads (a recorded deviation from "back
// faces are culled", contract §2.3). Leaves of one crown share a cull group, so a crown is a
// single shell of faces (contract §5.2); seen from one side only, every gap in its leaves
// showed the sky through the whole crown. Drawn from both sides, a gap in the near side shows
// the far side's leaves from within, which the lighting pass shades as the dark inside of the
// crown. Back faces of everything else the pipeline draws (fading opaque items) are discarded.
@fragment
fn fs_cutout(v: VoxelVertex, @builtin(front_facing) front: bool) -> GBuffer {
    if !front && !is_two_sided(v) {
        discard;
    }
    let surface = surface_color(v);
    if surface.color.a < 0.5 || !fade_keeps(fade_of(v), v.position.xy) {
        discard;
    }
    return gbuffer(v, surface.color.rgb, !front, surface.openness);
}

// Overdraw debug view: every fragment adds one (additive blending, no depth test).
@fragment
fn fs_overdraw(v: VoxelVertex) -> @location(0) vec4<f32> {
    return vec4<f32>(1.0, 0.0, 0.0, 1.0);
}
