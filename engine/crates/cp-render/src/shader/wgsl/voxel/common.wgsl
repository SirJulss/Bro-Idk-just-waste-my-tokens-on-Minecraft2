// Data and shared functions of the GPU-driven voxel pipeline (cp_render::voxel, contract §5.3).
//
// The Rust mirrors of the structs and constants live in cp_render::voxel::layout; tests hold
// both sides against each other. The functions only take values, so that every pass can
// include this file whatever it binds. cp_render::voxel::cull repeats the culling functions on
// the CPU operation for operation (draw path B and the direct path).

// One drawable layer of one chunk (64 bytes; docs/STREAMING.md §6.2).
struct DrawItem {
    // Min corner of the chunk in level-0 voxels of its grid.
    origin: vec3<i32>,
    // Bits 0-4 LOD level, 5-6 mesh layer, 8-13 wall mask in storage-slot order, 14-16 up mode
    // (0 legacy +Y, 1-6 face index + 1, 7 per cell). Bit 7 is fractional coverage,
    // bits 17-31 the low 15 bits of the Land radius in metres, zero for legacy grids.
    lod_flags: u32,
    // Inclusive cell bounds: min x, y, z in bits 0-4, 5-9, 10-14; max x, y, z in 15-29.
    cell_bounds: u32,
    // Pool index of the item's first quad; the twelve range slots follow without gaps.
    quad_base: u32,
    // Per slot: regular count in bits 0-15, wall count in 16-26. Radius high bits in words 0,1.
    counts: array<u32, 6>,
    // Index into the object table.
    object: u32,
    // The fade (cp_render::voxel::Fade): bits 0-4 start level s0 (0..16), 5 role (0 child, 1
    // parent), 6-7 ramp (0 static, 1 up, 2 down), 8-15 debug byte (LodLag heat), 16-31 ramp
    // duration (ms).
    fade: u32,
    // [0]: ramp start, [1]: the frame clock when the mesh became resident (ms, wrapping).
    reserved: array<u32, 2>,
}

// One grid that is drawn (224 bytes). Local space: grid axes, origin at the anchor voxel.
struct Object {
    local_to_clip: mat4x4<f32>,
    prev_local_to_clip: mat4x4<f32>,
    local_to_render: mat4x4<f32>,
    anchor: vec3<i32>,
    flags: u32,
    // Camera position in local space, metres.
    camera_local: vec3<f32>,
    // The object's lattice centre o (level-0 voxels, every axis) as the bits of an i32.
    reserved: u32,
}

// The per-frame uniform of every voxel pass (480 bytes).
struct Frame {
    render_to_clip: mat4x4<f32>,
    clip_to_render: mat4x4<f32>,
    // xyz direction to the sun, w cosine of its angular radius.
    sun_direction: vec4<f32>,
    // rgb: sun illuminance; w: opacity of the clouds (1 by default).
    sun_color: vec4<f32>,
    sky_zenith: vec4<f32>,
    sky_horizon: vec4<f32>,
    // rgb ground light. w is positive for the airless eye, negative for
    // other live painted views, zero for frozen and physical frames.
    ground: vec4<f32>,
    // xyz: the local up direction; w: 1 when path A culls in two phases against the Hi-Z
    // pyramid this frame.
    up: vec4<f32>,
    // Per tint class: none, grass, foliage, water.
    tints: array<vec4<f32>, 4>,
    // Width, height, 1 / width, 1 / height.
    viewport: vec4<f32>,
    // Exposure, ambient intensity, fog density (1/m), near plane (m).
    light: vec4<f32>,
    // Item count, block count, blocks per segment row, draw slots per class.
    cull: vec4<u32>,
    // Scratch offset of the block sums, scratch offset of the segment totals, frame index,
    // frame clock (ms) of the fades.
    scratch: vec4<u32>,
    // Debug view, draw mode (0 A, 1 B, 2 direct), output is sRGB, ground-map mode (0 plane,
    // 1 faces).
    mode: vec4<u32>,
    // Block texture width and height in texels, focal length in pixels (pixels per metre
    // across the view ray at 1 m depth), edge overlap of the quads in pixels.
    raster: vec4<f32>,
    // rgb: sky at the horizon below the sun; w: the space factor (0 on the ground, 1 in space).
    sky_sunset: vec4<f32>,
    // Fog falloff with height (1/m), camera altitude above the fog's reference level (m),
    // start and end of the fade into the sky (m).
    atmosphere: vec4<f32>,
    // xyz: camera position in its frame modulo the cloud anchor period (m); w: 0 when the
    // frame is not accumulated by temporal anti-aliasing, otherwise 1 plus the distance the
    // camera moved since the last frame (m).
    anchor: vec4<f32>,
    // Plane mode: the ground map's grid x and z (m) of its corner, 1 / extent (1/m), side in
    // texels. Face mode: the half edge R (m), 1 / (size * texel) (1/m), texel (m), side.
    ground_map: vec4<f32>,
    // rgb: the sky's light on a surface facing up, before the ambient intensity; w: the gain
    // of the sky's own brightness (sky, clouds, fog, mirrored sky) against the land's.
    sky_light: vec4<f32>,
    // The lighting pass's view of the ground map: render-space x and z (m) of its corner, 1
    // when it carries relief (0 otherwise), the uniform dither threshold plus one of the crack
    // checks (0: the ordered pattern).
    ground_view: vec4<f32>,
    // A cube body (VoxelRenderer::set_cube_body): xyz the camera's position in the body frame
    // (m, the render frame's axes), w the distance of the sea level from the centre along a
    // face axis, R + sea level (m). w = 0: a plane world, heights are measured along `up`.
    body: vec4<f32>,
}

const LOD_LEVELS: u32 = 21u;
const DRAW_CLASSES: u32 = 2u;
const SEGMENTS: u32 = 42u;
const SLOTS: u32 = 12u;
const LAYER_CUTOUT: u32 = 1u;
const LAYER_FLUID: u32 = 2u;
const TEXTURED_LEVELS: u32 = 2u;
const CULL_GROUP: u32 = 256u;
const COUNTER_QUADS: u32 = 2u;
const COUNTER_IN_FRUSTUM: u32 = 3u;
const COUNTER_LATE_DRAWS: u32 = 4u;
const COUNTER_HIZ_CULLED: u32 = 6u;
const COUNTER_EARLY_ITEMS: u32 = 7u;
const CULL_MARGIN: f32 = 1e-4;
const FADE_LEVELS: u32 = 16u;
const UP_LEGACY: u32 = 0u;
const UP_PER_CELL: u32 = 7u;
const OVERLAP_STRETCH_MAX: f32 = 256.0;
const OVERLAP_SLIDE_MAX_PX: f32 = 0.75;

// The shade of a closed canopy (the ground map's canopy, `canopy` = smoothstep(0.6, 0.95,
// canopy) times the map's weight, 0 in the open and 1 under a closed canopy): the G-buffer pass
// stores the openness of a place to the sky, 1 - CANOPY_SHADE * canopy, and the lighting pass
// takes the canopy back from it. The sky light keeps 1 - CANOPY_SHADE under a closed canopy;
// the sun, where the screen-space shadow march cannot tell (its march leaves the image, as it
// does at noon under crowns above the frame), 1 - SUN_CANOPY_SHADE.
const CANOPY_SHADE: f32 = 0.5;
const SUN_CANOPY_SHADE: f32 = 0.75;

fn item_level(item: DrawItem) -> u32 {
    return item.lod_flags & 31u;
}

fn item_layer(item: DrawItem) -> u32 {
    return (item.lod_flags >> 5u) & 3u;
}

fn item_walls(item: DrawItem) -> u32 {
    return (item.lod_flags >> 8u) & 63u;
}

fn item_cell_size(item: DrawItem) -> i32 {
    return 1i << item_level(item);
}

// The up mode: 0 legacy (+Y, the E2 shading), 1-6 the face of index mode - 1, 7 per cell.
fn item_up_mode(item: DrawItem) -> u32 {
    return (item.lod_flags >> 14u) & 7u;
}

// The start level of a fade word, 0..16 (larger values count as 16).
fn fade_start_level(fade: u32) -> u32 {
    return min(fade & 31u, FADE_LEVELS);
}

// Whether a fade word is a parent's (keeps the thresholds at or above its level).
fn fade_is_parent(fade: u32) -> bool {
    return ((fade >> 5u) & 1u) == 1u;
}

// The ramp of a fade word: 0 static, 1 up, 2 down (a code of 3 counts as static).
fn fade_ramp(fade: u32) -> u32 {
    let ramp = (fade >> 6u) & 3u;
    return select(ramp, 0u, ramp == 3u);
}

// The level (0..16) at the frame clock `clock` (ms) of the fade word `fade` whose ramp started
// at `start` (ms): cp_render::voxel::Fade::level_at, operation for operation.
fn fade_level_at(fade: u32, start: u32, clock: u32) -> u32 {
    let s0 = fade_start_level(fade);
    let ramp = fade_ramp(fade);
    if ramp == 0u {
        return s0;
    }
    var elapsed = clock - start;
    if elapsed >= 0x80000000u {
        elapsed = 0u;
    }
    let duration = fade >> 16u;
    var steps = FADE_LEVELS;
    if duration > 0u {
        steps = min(FADE_LEVELS, FADE_LEVELS * min(elapsed, duration) / duration);
    }
    if ramp == 1u {
        return min(FADE_LEVELS, s0 + steps);
    }
    return s0 - min(s0, steps);
}

// Whether a fade of role `parent` at `level` keeps at least one threshold.
fn fade_keeps_any(parent: bool, level: u32) -> bool {
    return select((level > 0u), (level < FADE_LEVELS), parent);
}

// The fade code of a G-buffer pixel (the albedo's alpha in 255ths): FADE_CODE_FULL for an item that keeps every threshold,
// 1 + level for a fading child, 1 + FADE_CODE_ROLE + level for a fading parent (level 0..16 at
// the frame clock), 0 without geometry.
const FADE_CODE_FULL: u32 = 255u;
const FADE_CODE_ROLE: u32 = 17u;

// The fade code stored in the alpha `alpha`.
fn fade_code_of(alpha: f32) -> u32 {
    return u32(clamp(alpha, 0.0, 1.0) * 255.0 + 0.5);
}

// Whether a fade code is a fading item's.
fn fade_code_fading(code: u32) -> bool {
    return code >= 1u && code <= 2u * FADE_CODE_ROLE;
}

// Whether a fading item's code is a parent's.
fn fade_code_parent(code: u32) -> bool {
    return code > FADE_CODE_ROLE;
}

// The fade level (0..16) of a fading item's code.
fn fade_code_level(code: u32) -> u32 {
    return (code - 1u) % FADE_CODE_ROLE;
}

// Whether a fade word is full: static and keeping every threshold.
fn fade_is_full(fade: u32) -> bool {
    let level = fade_start_level(fade);
    let keeps_all = select(level == FADE_LEVELS, level == 0u, fade_is_parent(fade));
    return fade_ramp(fade) == 0u && keeps_all;
}

// The level of the item's fade at the frame clock `clock` (ms).
fn item_fade_level(item: DrawItem, clock: u32) -> u32 {
    return fade_level_at(item.fade, item.reserved[0], clock);
}

// Zero object flags give full object coverage.
fn object_fade_level(flags: u32) -> u32 {
    return FADE_LEVELS - ((flags >> 8u) & 31u);
}

fn item_keeps_any(item: DrawItem, flags: u32, clock: u32) -> bool {
    let object_level = object_fade_level(flags);
    let item_level = item_fade_level(item, clock);
    return object_level > 0u && select(item_level > 0u, item_level < object_level, fade_is_parent(item.fade));
}

// 1 for the cutout pipeline (cutout layer, and every item that is not full: a ramp or a static
// level that does not keep every threshold), 0 for the opaque one.
fn item_class(item: DrawItem) -> u32 {
    return select(0u, 1u, item_layer(item) == LAYER_CUTOUT || !fade_is_full(item.fade));
}

fn item_segment(item: DrawItem, flags: u32) -> u32 {
    return select(item_class(item), 1u, object_fade_level(flags) < FADE_LEVELS) * LOD_LEVELS + item_level(item);
}

// Quads of range slot `slot` (0-5 regular, 6-11 walls) from the item's count words.
fn slot_quads(counts: array<u32, 6>, slot: u32) -> u32 {
    var words = counts;
    let word = words[slot % 6u];
    return select(word & 0xffffu, (word >> 16u) & 0x7ffu, slot >= 6u);
}

fn land_radius(item: DrawItem) -> i32 {
    return i32((item.lod_flags >> 17u) | ((item.counts[0] >> 27u) << 15u)
                                      | ((item.counts[1] >> 27u) << 20u));
}

// An axis-aligned box in local space, metres.
struct LocalBounds {
    lo: vec3<f32>,
    hi: vec3<f32>,
}

// Whether the object's distant water is covered (VoxelScene::set_object_covered_sea).
fn covered_sea(object_flags: u32) -> bool {
    return (object_flags & 32u) != 0u;
}

// Whether the object draws planes of `level` further in (far_mirror).
fn far_mirrored(level: u32, object_flags: u32) -> bool {
    return ((object_flags >> 20u) & 255u) != 0u && level >= 8u && level <= (object_flags >> 28u);
}

// How far (m, grid axes) the far levels draw the lattice point `point` of a body further in
// (UNIVERSUM.md L29; cp_worldgen::FarMirror). A lattice whose centre is no multiple of the cell
// has its first plane above a negative face at another height than above a positive one, and a
// body seen as a whole hangs over to one side. Bits 20-27 of the object's flags give the first
// plane above its negative faces in cells of 256 m (0: no move), bits 28-31 the coarsest level
// that moves. Every plane from there outwards moves by the same distance, so cells stay boxes.
fn far_mirror(point: vec3<i32>, level: u32, object: Object) -> vec3<i32> {
    if !far_mirrored(level, object.flags) {
        return vec3<i32>(0i);
    }
    let limit = i32((object.flags >> 20u) & 255u) * 256i;
    // Two's complement: the mask is the remainder of a negative centre as well.
    let shift = (2i * bitcast<i32>(object.reserved)) & ((1i << level) - 1i);
    return select(vec3<i32>(0i), vec3<i32>(shift), point <= vec3<i32>(-limit));
}

// PackedQuad in the finest units used by this rectangle. Zero extension bits use the
// original cell and size. The fractional bits describe the plane and both insets.
struct QuadGeometry {
    cell: vec3i,
    size: i32,
    face: u32,
    width: u32,
    height: u32,
}

fn decode_quad(quad: vec2u, item: DrawItem) -> QuadGeometry {
    let face = (quad.x >> 25u) & 7u;
    let cell = vec3i(vec3u(quad.x & 31u, (quad.x >> 5u) & 31u, (quad.x >> 10u) & 31u));
    let width = ((quad.x >> 15u) & 31u) + 1u;
    let height = ((quad.x >> 20u) & 31u) + 1u;
    let size = item_cell_size(item);
    if (quad.x >> 28u) == 0u && (quad.y >> 31u) == 0u {
        return QuadGeometry(cell, size, face, width, height);
    }
    let axis = face >> 1u;
    let bits = (quad.x >> 28u) ^ ((1u - (face & 1u)) << axis);
    let sub = vec3i(vec3u(bits & 1u, (bits >> 1u) & 1u, (bits >> 2u) & 1u));
    let u = (axis + 1u) % 3u;
    let v = (axis + 2u) % 3u;
    return QuadGeometry(cell * 2i + sub, size / 2i, face,
        width * 2u - ((bits >> u) & 1u) - (quad.x >> 31u),
        height * 2u - ((bits >> v) & 1u) - (quad.y >> 31u));
}

fn quad_uv(q: QuadGeometry, vertex: u32) -> vec2u {
    let k = vertex & 3u;
    let corner = select(k, (4u - k) & 3u, (q.face & 1u) != 0u);
    return vec2u(select(0u, q.width, corner == 1u || corner == 2u),
                 select(0u, q.height, corner >= 2u));
}

fn quad_lattice(q: QuadGeometry, uv: vec2u) -> vec3i {
    let axis = q.face >> 1u;
    let plane = select(axis_unit(axis), vec3i(0), (q.face & 1u) != 0u);
    return q.cell + plane + axis_unit((axis + 1u) % 3u) * i32(uv.x)
        + axis_unit((axis + 2u) % 3u) * i32(uv.y);
}

// The signed shift of each plane to Land's sea joint. This applies to every layer,
// including the sides of walls. It uses the grid's own radius even on a moving body.
fn land_shift(x: vec3i, radius: i32, size: i32, mirrored: vec3i) -> vec3i {
    let delta = abs(x) - vec3i(radius);
    let near = (delta >= vec3i(-(size / 2i))) & (delta < vec3i((size + 1i) / 2i));
    return select(mirrored, select(delta, -delta, x >= vec3i(0)), near);
}

fn plane_move(item: DrawItem, object: Object, point: vec3i) -> vec3f {
    let mirrored = far_mirror(point, item_level(item), object);
    let radius = land_radius(item);
    if radius == 0i { return vec3f(mirrored); }
    let x = point - vec3i(bitcast<i32>(object.reserved));
    let size = item_cell_size(item);
    if size == 16i && (item.lod_flags & 128u) != 0u {
        // A half plane follows the midpoint between its two moved neighbours.
        let part = point & vec3i(8);
        return 0.5 * vec3f(land_shift(x - part, radius, size, mirrored)
                         + land_shift(x + part, radius, size, mirrored));
    }
    return vec3f(land_shift(x, radius, size, mirrored));
}

// The box of the item's cells relative to the object's anchor, as they are drawn: where the far
// levels draw planes further in, the upper corner moves with its planes. The lower one stays, so
// the box holds the lattice cells as well. Exact while every coordinate stays below 2^24 m.
fn item_bounds(item: DrawItem, object: Object) -> LocalBounds {
    let b = item.cell_bounds;
    let lo_cells = vec3<i32>(vec3<u32>(b & 31u, (b >> 5u) & 31u, (b >> 10u) & 31u));
    let hi_cells = vec3<i32>(vec3<u32>((b >> 15u) & 31u, (b >> 20u) & 31u, (b >> 25u) & 31u));
    let size = item_cell_size(item);
    let base = item.origin - object.anchor;
    let hi = (hi_cells + vec3<i32>(1i)) * size;
    if land_radius(item) != 0i {
        let lo = lo_cells * size;
        return LocalBounds(vec3f(base + lo) + plane_move(item, object, item.origin + lo),
                           vec3f(base + hi) + plane_move(item, object, item.origin + hi));
    }
    let moved = far_mirror(item.origin + hi, item_level(item), object);
    return LocalBounds(vec3<f32>(base + lo_cells * size), vec3<f32>(base + hi + moved));
}

// True when the box lies outside `plane` (inside: dot(plane.xyz, p) + plane.w >= 0) by more
// than the margin.
fn outside_plane(plane: vec4<f32>, center: vec3<f32>, extent: vec3<f32>) -> bool {
    let distance = dot(plane.xyz, center) + plane.w;
    let radius = dot(abs(plane.xyz), extent);
    let scale = abs(plane.w) + dot(abs(plane.xyz), abs(center)) + radius;
    return distance + radius < -CULL_MARGIN * scale;
}

// Conservative frustum test of a local box against the planes of `local_to_clip`: left,
// right, bottom, top and near (the far plane is at infinity).
fn bounds_in_frustum(m: mat4x4<f32>, bounds: LocalBounds) -> bool {
    let center = (bounds.lo + bounds.hi) * 0.5;
    let extent = (bounds.hi - bounds.lo) * 0.5;
    let r0 = vec4<f32>(m[0].x, m[1].x, m[2].x, m[3].x);
    let r1 = vec4<f32>(m[0].y, m[1].y, m[2].y, m[3].y);
    let r2 = vec4<f32>(m[0].z, m[1].z, m[2].z, m[3].z);
    let r3 = vec4<f32>(m[0].w, m[1].w, m[2].w, m[3].w);
    let outside = outside_plane(r3 + r0, center, extent) || outside_plane(r3 - r0, center, extent)
        || outside_plane(r3 + r1, center, extent) || outside_plane(r3 - r1, center, extent)
        || outside_plane(r3 - r2, center, extent);
    return !outside;
}

fn axis_component(v: vec3<f32>, axis: u32) -> f32 {
    return select(select(v.x, v.y, axis == 1u), v.z, axis == 2u);
}

// The unit vector of `axis` (0-2). Shaders build vectors from it instead of writing a
// component through a dynamic index, which FXC (DX12) cannot compile.
fn axis_unit(axis: u32) -> vec3<i32> {
    return vec3<i32>(select(0i, 1i, axis == 0u), select(0i, 1i, axis == 1u), select(0i, 1i, axis == 2u));
}

// Column `axis` (0-2) of `m`: the image of that axis's unit vector, `m * vec4(axis_unit, 0)`.
fn axis_column(m: mat4x4<f32>, axis: u32) -> vec4<f32> {
    return select(select(m[0], m[1], axis == 1u), m[2], axis == 2u);
}

// Whether a face of storage slot `face_slot` (0-5) in `bounds` can face the camera: positive
// faces lie at cell max planes (the smallest is lo + cell size), negative faces at cell min
// planes (the largest is hi - cell size). `inset` is the cell size, or 0 for faces that the
// vertex shader may move by up to a cell.
fn faces_camera(face_slot: u32, bounds: LocalBounds, inset: f32, eye: vec3<f32>) -> bool {
    let axis = face_slot % 3u;
    let camera = axis_component(eye, axis);
    if face_slot < 3u {
        return camera > axis_component(bounds.lo, axis) + inset;
    }
    return camera < axis_component(bounds.hi, axis) - inset;
}

// x: slots that hold quads facing the camera, of an item in the frustum (and, for wall slots,
// with the face in the wall mask); y: slots that hold quads at all; z: 1 when the item's box
// meets the frustum. Items of the cutout layer are drawn from both sides (foliage), so all
// their slots count as facing the camera; with `two_sided_all` (the Holes view) every item's
// do.
fn slot_masks(item: DrawItem, object: Object, two_sided_all: bool) -> vec3<u32> {
    var nonempty = 0u;
    for (var slot = 0u; slot < SLOTS; slot += 1u) {
        if slot_quads(item.counts, slot) > 0u {
            nonempty |= 1u << slot;
        }
    }
    let bounds = item_bounds(item, object);
    if !bounds_in_frustum(object.local_to_clip, bounds) {
        return vec3<u32>(0u, nonempty, 0u);
    }
    // The vertex shader lowers the tops of a cube body's coarse water by up to a cell
    // (gbuffer.wgsl water_drop), so one can face a camera below its lattice plane. Without the
    // covered sea of the universe the cull goes by the plane, as the frozen E3 images do. The
    // rasteriser drops the quads that still face away. The same holds for a plane that the far
    // levels draw further in (far_mirror).
    let lowered = covered_sea(object.flags) && item_layer(item) == LAYER_FLUID && item_cell_size(item) > 1i
        && item_up_mode(item) != UP_LEGACY;
    let inset = select(f32(item_cell_size(item)), 0.0,
        lowered || far_mirrored(item_level(item), object.flags)
            || (item.lod_flags & 128u) != 0u || land_radius(item) != 0i);
    let walls = item_walls(item);
    let two_sided = item_layer(item) == LAYER_CUTOUT || two_sided_all;
    var visible = 0u;
    for (var slot = 0u; slot < SLOTS; slot += 1u) {
        let face_slot = slot % 6u;
        let enabled = slot < 6u || ((walls >> face_slot) & 1u) == 1u;
        let filled = ((nonempty >> slot) & 1u) == 1u;
        let facing = two_sided || faces_camera(face_slot, bounds, inset, object.camera_local);
        if filled && enabled && facing {
            visible |= 1u << slot;
        }
    }
    return vec3<u32>(visible, nonempty, 1u);
}

// Draws of an item: maximal runs of visible slots that no non-empty invisible slot interrupts
// (empty slots hold no quads and join their neighbours).
fn count_runs(visible: u32, nonempty: u32) -> u32 {
    var runs = 0u;
    var open = false;
    for (var slot = 0u; slot < SLOTS; slot += 1u) {
        if ((visible >> slot) & 1u) == 1u {
            if !open {
                runs += 1u;
                open = true;
            }
        } else if ((nonempty >> slot) & 1u) == 1u {
            open = false;
        }
    }
    return runs;
}

// Quads in the visible slots.
fn visible_quads(item: DrawItem, visible: u32) -> u32 {
    var quads = 0u;
    for (var slot = 0u; slot < SLOTS; slot += 1u) {
        if ((visible >> slot) & 1u) == 1u {
            quads += slot_quads(item.counts, slot);
        }
    }
    return quads;
}

// Debug colour of a LOD level (cycles after eight levels).
fn lod_color(level: u32) -> vec3<f32> {
    var palette = array<vec3<f32>, 8>(
        vec3<f32>(0.90, 0.25, 0.20),
        vec3<f32>(0.95, 0.60, 0.15),
        vec3<f32>(0.90, 0.85, 0.20),
        vec3<f32>(0.35, 0.80, 0.30),
        vec3<f32>(0.20, 0.75, 0.80),
        vec3<f32>(0.25, 0.40, 0.90),
        vec3<f32>(0.60, 0.35, 0.85),
        vec3<f32>(0.85, 0.40, 0.65),
    );
    return palette[level % 8u];
}

// Debug colour of a draw mode: path A green, path B blue, direct draws orange.
fn draw_mode_color(mode: u32) -> vec3<f32> {
    if mode == 0u {
        return vec3<f32>(0.25, 0.80, 0.35);
    }
    if mode == 1u {
        return vec3<f32>(0.25, 0.45, 0.90);
    }
    return vec3<f32>(0.95, 0.55, 0.15);
}
