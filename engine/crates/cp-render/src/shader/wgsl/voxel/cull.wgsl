// Draw path A: GPU culling of the draw items with deterministic compaction (contract §5.3), in
// one phase or, with the Hi-Z pyramid, in two (docs/STREAMING.md §6.6).
//
// Three dispatches per phase in one compute pass, separated by wgpu's storage barriers:
//
// 1. cull_count / cull_count_late, one thread per item: the fade test (items that keep no
//    dither threshold at the frame clock are culled), frustum and face tests give the visible
//    range slots and the number of draws (runs of visible slots); per block of 256 items and
//    per segment (draw class, LOD level) the draws are summed into scratch.
// 2. cull_scan, one workgroup per segment: exclusive prefix sum of the block sums over the
//    blocks, and the segment total.
// 3. cull_scatter / cull_scatter_late, one thread per item: the draw slot of the item's first
//    run is its class region + the totals of the earlier segments of its class (lower levels
//    first) + the block offset + the draws of the earlier items of its block in the same
//    segment. Each run becomes DrawIndexedIndirectArgs { 6 * quads, 1, 0, 0, slot } and
//    buckets[slot] = (item, first quad). Workgroup 0 writes the draw count of each class.
//
// With Hi-Z (frame.up.w = 1) the early phase draws the in-frustum items whose history says
// visible. The late phase, after the early G-buffer and the pyramid built from its depth,
// tests every in-frustum item against the pyramid, writes its history and draws those that
// are visible and were not drawn early. Its regions follow the early ones: draw slots from 2 *
// frame.cull.w, counts in counters[4..6], and its buckets carry bit 31 on the item index (the
// Occlusion view colours them).
//
// The order of the draws is therefore a pure function of the item order: class, then level
// (near to far), then item index, then range slot. Path B computes the same order on the CPU.

#include "voxel/common.wgsl"
#include "common/debug_view.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> items: array<DrawItem>;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
// [0, item count): item state, visible slots in bits 0-11, draws in 12-15, segment in 16-21.
// From frame.scratch.x: block sums, one row of frame.cull.z blocks per segment.
// From frame.scratch.y: one total per segment.
@group(0) @binding(3) var<storage, read_write> scratch: array<u32>;
// DrawIndexedIndirectArgs, five words each; class c of phase p owns slots
// [2p + c, 2p + c + 1) * frame.cull.w.
@group(0) @binding(4) var<storage, read_write> args: array<u32>;
// (draw item, first quad) per draw slot; the vertex shader reads it as an instance attribute.
@group(0) @binding(5) var<storage, read_write> buckets: array<vec2<u32>>;
// The counter words of cp_render::voxel::layout::COUNTER_WORDS.
@group(0) @binding(6) var<storage, read_write> counters: array<atomic<u32>>;
// One word per item index: 0 visible, 1 occluded at the last late phase.
@group(0) @binding(7) var<storage, read_write> history: array<u32>;
// The Hi-Z pyramid (late phase only).
@group(1) @binding(0) var hiz: texture_2d<f32>;

var<workgroup> group_draws: array<atomic<u32>, SEGMENTS>;
var<workgroup> group_quads: atomic<u32>;
var<workgroup> group_in_frustum: atomic<u32>;
var<workgroup> group_drawn: atomic<u32>;
var<workgroup> group_culled: atomic<u32>;
var<workgroup> group_keys: array<u32, CULL_GROUP>;
var<workgroup> group_bases: array<u32, SEGMENTS>;
var<workgroup> group_scan: array<u32, CULL_GROUP>;

// Whether this frame culls in two phases against the Hi-Z pyramid.
fn hiz_on() -> bool {
    return frame.up.w > 0.5;
}

// The Holes view treats every item as two-sided (docs/STREAMING.md §6.10).
fn holes_view() -> bool {
    return frame.mode.x == DEBUG_VIEW_HOLES;
}

fn clear_group_counts(local: u32) {
    if local < SEGMENTS {
        atomicStore(&group_draws[local], 0u);
    }
    if local == 0u {
        atomicStore(&group_quads, 0u);
        atomicStore(&group_in_frustum, 0u);
        atomicStore(&group_drawn, 0u);
        atomicStore(&group_culled, 0u);
    }
}

// Writes the item state and adds its draws to the workgroup's counts.
fn record_item(index: u32, item: DrawItem, flags: u32, visible: u32, draws: u32) {
    let segment = item_segment(item, flags);
    scratch[index] = select(0u, visible, draws > 0u) | (draws << 12u) | (segment << 16u);
    if draws > 0u {
        atomicAdd(&group_draws[segment], draws);
        atomicAdd(&group_quads, visible_quads(item, visible));
        atomicAdd(&group_drawn, 1u);
    }
}

// Writes the workgroup's block sums and adds its counts to the counter words: quads of both
// phases; in-frustum and drawn items in the early phase; Hi-Z-culled items in the late one.
fn publish_group_counts(local: u32, group: u32, early: bool) {
    if local < SEGMENTS {
        let row = frame.scratch.x + local * frame.cull.z;
        scratch[row + group] = atomicLoad(&group_draws[local]);
    }
    if local == 0u {
        atomicAdd(&counters[COUNTER_QUADS], atomicLoad(&group_quads));
        if early {
            atomicAdd(&counters[COUNTER_IN_FRUSTUM], atomicLoad(&group_in_frustum));
            atomicAdd(&counters[COUNTER_EARLY_ITEMS], atomicLoad(&group_drawn));
        } else {
            atomicAdd(&counters[COUNTER_HIZ_CULLED], atomicLoad(&group_culled));
        }
    }
}

@compute @workgroup_size(CULL_GROUP)
fn cull_count(
    @builtin(global_invocation_id) global: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    clear_group_counts(local);
    workgroupBarrier();
    let index = global.x;
    if index < frame.cull.x {
        let item = items[index];
        var masks = vec3<u32>(0u);
        let object = objects[item.object];
        if item_keeps_any(item, object.flags, frame.scratch.w) {
            masks = slot_masks(item, object, holes_view());
        }
        var draws = count_runs(masks.x, masks.y);
        if masks.z == 1u {
            atomicAdd(&group_in_frustum, 1u);
            // With Hi-Z the early phase draws what was visible at the last late phase.
            if hiz_on() && history[index] != 0u {
                draws = 0u;
            }
        }
        record_item(index, item, object.flags, masks.x, draws);
    }
    workgroupBarrier();
    publish_group_counts(local, group.x, true);
}

// Whether the Hi-Z pyramid hides the item's box (docs/STREAMING.md §6.6): the 8 corners are
// projected with local_to_clip (a corner at or behind the near plane makes it visible); the
// screen rectangle of the corners, dilated by one pixel, selects the finest level at which it
// spans at most 2 texels per axis; the box is occluded when its nearest depth, brought nearer
// by the reach of the edge push and times 1 + 1e-4, is farther (smaller, reversed Z) than the
// farthest depth of those texels.
//
// The edge push (gbuffer.wgsl edge_push) moves every quad corner outward along the two edge
// directions of its quad, out of the box: on screen by at most OVERLAP_SLIDE_MAX_PX along each
// (pixel centres outside the dilated rectangle lie at least 1.5 px beyond it), but in depth by
// up to frame.raster.w * OVERLAP_STRETCH_MAX / frame.raster.z of the corner's depth along each,
// which brings it at most sqrt(2) times that much nearer (the view axis has components a, b
// with a^2 + b^2 <= 1 along two orthogonal directions). Every fragment of the item therefore
// lies at least w_min * (1 - PUSH_REACH) away along the view axis.
const PUSH_REACH: f32 = 1.4143;

fn hiz_occluded(item: DrawItem, object: Object) -> bool {
    let bounds = item_bounds(item, object.anchor);
    var lo = vec2<f32>(1e30);
    var hi = vec2<f32>(-1e30);
    var w_min = 1e30;
    for (var corner = 0u; corner < 8u; corner += 1u) {
        let p = vec3<f32>(
            select(bounds.lo.x, bounds.hi.x, (corner & 1u) != 0u),
            select(bounds.lo.y, bounds.hi.y, (corner & 2u) != 0u),
            select(bounds.lo.z, bounds.hi.z, (corner & 4u) != 0u),
        );
        let clip = object.local_to_clip * vec4<f32>(p, 1.0);
        if clip.w <= frame.light.w {
            return false;
        }
        let ndc = clip.xy / clip.w;
        lo = min(lo, ndc);
        hi = max(hi, ndc);
        w_min = min(w_min, clip.w);
    }
    let size = frame.viewport.xy;
    // Pixels: x right from the left border, y down from the top.
    let left = (lo.x * 0.5 + 0.5) * size.x;
    let right = (hi.x * 0.5 + 0.5) * size.x;
    let top = (0.5 - hi.y * 0.5) * size.y;
    let bottom = (0.5 - lo.y * 0.5) * size.y;
    let last = vec2<i32>(size) - vec2<i32>(1);
    let p0 = clamp(vec2<i32>(floor(vec2<f32>(left, top))) - vec2<i32>(1), vec2<i32>(0), last);
    let p1 = clamp(vec2<i32>(floor(vec2<f32>(right, bottom))) + vec2<i32>(1), vec2<i32>(0), last);
    let q0 = vec2<u32>(p0);
    let q1 = vec2<u32>(p1);
    let levels = textureNumLevels(hiz);
    let span = max(q1.x - q0.x, q1.y - q0.y) + 1u;
    var level = 0u;
    if span > 2u {
        level = firstLeadingBit(span - 1u);
    }
    level = min(level, levels - 1u);
    var t0 = vec2<u32>(0u);
    var t1 = vec2<u32>(0u);
    loop {
        let texels = textureDimensions(hiz, level);
        t0 = min(q0 >> vec2<u32>(level + 1u), texels - vec2<u32>(1u));
        t1 = min(q1 >> vec2<u32>(level + 1u), texels - vec2<u32>(1u));
        if (t1.x - t0.x <= 1u && t1.y - t0.y <= 1u) || level + 1u >= levels {
            break;
        }
        level += 1u;
    }
    var farthest = 1.0;
    for (var y = t0.y; y <= t1.y; y += 1u) {
        for (var x = t0.x; x <= t1.x; x += 1u) {
            farthest = min(farthest, textureLoad(hiz, vec2<u32>(x, y), i32(level)).r);
        }
    }
    // The pushed corners reach this share of their depth towards the eye at most.
    let reach = PUSH_REACH * frame.raster.w * OVERLAP_STRETCH_MAX / max(frame.raster.z, 1e-30);
    if reach >= 1.0 {
        return false;
    }
    let nearest = frame.light.w / (w_min * (1.0 - reach));
    return nearest * (1.0 + 1e-4) < farthest;
}

@compute @workgroup_size(CULL_GROUP)
fn cull_count_late(
    @builtin(global_invocation_id) global: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    clear_group_counts(local);
    workgroupBarrier();
    let index = global.x;
    if index < frame.cull.x {
        let item = items[index];
        let object = objects[item.object];
        var masks = vec3<u32>(0u);
        if item_keeps_any(item, object.flags, frame.scratch.w) {
            masks = slot_masks(item, object, holes_view());
        }
        var draws = 0u;
        if masks.z == 1u {
            let drawn_early = history[index] == 0u;
            let occluded = hiz_occluded(item, object);
            history[index] = select(0u, 1u, occluded);
            if !occluded && !drawn_early {
                draws = count_runs(masks.x, masks.y);
            }
            if occluded && !drawn_early {
                atomicAdd(&group_culled, 1u);
            }
        }
        record_item(index, item, object.flags, masks.x, draws);
    }
    workgroupBarrier();
    publish_group_counts(local, group.x, false);
}

@compute @workgroup_size(CULL_GROUP)
fn cull_scan(
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    let segment = group.x;
    let blocks = frame.cull.y;
    let row = frame.scratch.x + segment * frame.cull.z;
    var carry = 0u;
    for (var start = 0u; start < blocks; start += CULL_GROUP) {
        let block = start + local;
        var value = 0u;
        if block < blocks {
            value = scratch[row + block];
        }
        group_scan[local] = value;
        workgroupBarrier();
        // Hillis-Steele inclusive scan over the 256 entries.
        for (var offset = 1u; offset < CULL_GROUP; offset <<= 1u) {
            var add = 0u;
            if local >= offset {
                add = group_scan[local - offset];
            }
            workgroupBarrier();
            group_scan[local] += add;
            workgroupBarrier();
        }
        if block < blocks {
            scratch[row + block] = carry + group_scan[local] - value;
        }
        carry += group_scan[CULL_GROUP - 1u];
        workgroupBarrier();
    }
    if local == 0u {
        scratch[frame.scratch.y + segment] = carry;
    }
}

// Writes one draw: `quads` quads from pool index `first_quad` of the item `item` (with the
// phase bit) into slot `position`.
fn write_draw(position: u32, item: u32, first_quad: u32, quads: u32) {
    let word = position * 5u;
    args[word] = quads * 6u;
    args[word + 1u] = 1u;
    args[word + 2u] = 0u;
    args[word + 3u] = 0u;
    args[word + 4u] = position;
    buckets[position] = vec2<u32>(item, first_quad);
}

// Writes the runs of `visible` slots of item `index` into consecutive slots from `first`.
fn write_runs(index: u32, item: DrawItem, visible: u32, first: u32) {
    var position = first;
    var offset = 0u;
    var start = 0u;
    var quads = 0u;
    var open = false;
    for (var slot = 0u; slot < SLOTS; slot += 1u) {
        let count = slot_quads(item.counts, slot);
        if ((visible >> slot) & 1u) == 1u {
            if !open {
                open = true;
                start = offset;
                quads = 0u;
            }
            quads += count;
        } else if count > 0u && open {
            write_draw(position, index, item.quad_base + start, quads);
            position += 1u;
            open = false;
        }
        offset += count;
    }
    if open {
        write_draw(position, index, item.quad_base + start, quads);
    }
}

// The scatter of phase `phase` (0 early, 1 late).
fn scatter(phase: u32, global: vec3<u32>, local: u32, group: vec3<u32>) {
    let totals = frame.scratch.y;
    if local < SEGMENTS {
        let draw_class = local / LOD_LEVELS;
        var base = (phase * DRAW_CLASSES + draw_class) * frame.cull.w;
        for (var segment = draw_class * LOD_LEVELS; segment < local; segment += 1u) {
            base += scratch[totals + segment];
        }
        group_bases[local] = base;
    }
    let index = global.x;
    let in_range = index < frame.cull.x;
    var state = 0u;
    if in_range {
        state = scratch[index];
    }
    let draws = (state >> 12u) & 15u;
    let segment = state >> 16u;
    group_keys[local] = (segment << 8u) | draws;
    workgroupBarrier();
    if group.x == 0u && local < DRAW_CLASSES {
        var total = 0u;
        for (var level = 0u; level < LOD_LEVELS; level += 1u) {
            total += scratch[totals + local * LOD_LEVELS + level];
        }
        atomicStore(&counters[phase * COUNTER_LATE_DRAWS + local], total);
    }
    if !in_range || draws == 0u {
        return;
    }
    let row = frame.scratch.x + segment * frame.cull.z;
    var position = group_bases[segment] + scratch[row + group.x];
    for (var other = 0u; other < local; other += 1u) {
        let key = group_keys[other];
        if (key >> 8u) == segment {
            position += key & 255u;
        }
    }
    write_runs(index | (phase << 31u), items[index], state & 0xfffu, position);
}

@compute @workgroup_size(CULL_GROUP)
fn cull_scatter(
    @builtin(global_invocation_id) global: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    scatter(0u, global, local, group);
}

@compute @workgroup_size(CULL_GROUP)
fn cull_scatter_late(
    @builtin(global_invocation_id) global: vec3<u32>,
    @builtin(local_invocation_index) local: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    scatter(1u, global, local, group);
}
