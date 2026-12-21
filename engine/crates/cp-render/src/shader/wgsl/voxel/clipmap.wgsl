// LICHT §5.2. All world positions below are camera-relative metres, all
// cells are addressed in a toroidal window centred at floor(eye).
#include "voxel/common.wgsl"
#include "voxel/coarse.wgsl"
#include "common/material.wgsl"
#include "voxel/ambient_sample.wgsl"
#include "voxel/shadow_sample.wgsl"
#include "voxel/tree_common.wgsl"
#include "universe/light.wgsl"

struct ClipmapUpdate {
    shift: array<vec4i,4>,
    up_emission: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<uniform> clip: ClipmapFrame;
@group(0) @binding(2) var<uniform> update: ClipmapUpdate;
@group(0) @binding(3) var<storage, read> items: array<DrawItem>;
@group(0) @binding(4) var<storage, read> objects: array<Object>;
// Binding 5 is UniverseData from universe/light.wgsl.
@group(0) @binding(6) var<storage, read> quads: array<vec2u>;
@group(0) @binding(7) var<storage, read> materials: array<Material>;
// Epoch of last fade change, any emissive cell, occupancy/opacity pairs, brick
// epochs, conservative sky masks, then one previous fade decision per item.
@group(0) @binding(8) var<storage, read_write> clip_flags: array<atomic<u32>>;
@group(0) @binding(9) var<storage, read_write> field: array<atomic<u32>>;
@group(0) @binding(10) var<storage, read_write> scratch: array<u32>;
@group(0) @binding(11) var destination: texture_storage_3d<rgba8unorm,write>;
@group(0) @binding(12) var<storage, read> crowns: array<TreeInstance>;

fn cell_count() -> u32 {
    let n = clip.shape.x;
    return n*n*n*clip.shape.y;
}

fn flatten(cell: vec3u, n: u32) -> u32 {
    return cell.x + n * (cell.y + n*cell.z);
}

fn brick_word(brick: vec3u) -> u32 {
    return 2u + cell_count()/16u + flatten(brick,clip.shape.x/8u);
}

fn sky_word(brick: vec3u) -> u32 {
    return brick_word(brick) + cell_count()/512u;
}

// Conservative reachability for the eight sky cones. One first writer
// per occupied brick marks the possible origins. Across a scroll, stale
// marks can only cost additional probes until the next complete rebuild.
fn mark_sky(brick: vec3u, level: u32) {
    if (atomicOr(&clip_flags[sky_word(brick)],64u) & 64u) != 0u { return; }
    let n = i32(clip.shape.x/8u);
    // A non-final level switches to the next coarser one at 8 cells.
    // The last level must cover all 64 m. One full wrap suffices.
    let radius = select(1,min(n,8i >> level),level+1u == clip.shape.y);
    for (var z = -radius; z <= radius; z += 1) {
        for (var y = -radius; y <= radius; y += 1) {
            for (var x = -radius; x <= radius; x += 1) {
                let b = (vec3i(brick)+vec3i(x,y,z)+vec3i(n))%vec3i(n);
                let slot = vec3u(b) + vec3u(0u,0u,level*u32(n));
                let bits = u32(x<=0) | (u32(x>=0)<<1u) | (u32(y<=0)<<2u)
                         | (u32(y>=0)<<3u) | (u32(z<=0)<<4u) | (u32(z>=0)<<5u);
                atomicOr(&clip_flags[sky_word(slot)],bits);
            }
        }
    }
}

fn may_occlude(position: vec3f, up: vec3f, level: u32) -> bool {
    let a = abs(up);
    let axis = select(select(2u,1u,a.y>a.z),0u,a.x>=max(a.y,a.z));
    // The lowest ray has cos(theta)=0.25. For the selected axis every
    // cone travels forward only if abs(up[axis]) > sqrt(1 - 0.25^2).
    let forward = 1u << (2u*axis + u32(up[axis]<0.0));
    let mask = select(63u,forward,a[axis]>0.969);
    for (var layer = level; layer < clip.shape.y; layer += 1u) {
        let eye = clip.eye[layer];
        let cell = vec3i(floor(eye.xyz + position/eye.w));
        let brick = vec3u(e5_cell(clip.shape.x,cell,layer))/8u;
        if (atomicLoad(&clip_flags[sky_word(brick)]) & mask) != 0u { return true; }
    }
    return false;
}

fn cell_index(cell: vec3i, level: u32) -> u32 {
    return flatten(vec3u(e5_cell(clip.shape.x,cell,level)),clip.shape.x);
}

// Low bit: any hit, high bit: at least one solid hit. The OR of a
// branch and leaves in the same cell must still stop the entire cone.
fn sky_hit(index: u32) -> u32 {
    let pair = atomicLoad(&clip_flags[2u + index/16u]) >> (index & 15u);
    return (pair & 1u) | ((pair >> 15u) & 2u);
}

fn occupied(index: u32) -> bool {
    return sky_hit(index) != 0u;
}

fn inside(relative: vec3i) -> bool {
    let half_side = vec3i(i32(clip.shape.x)/2);
    return all(relative >= -half_side) && all(relative < half_side);
}

fn logical_cell(slot: vec3u, level: u32) -> vec3i {
    let n = vec3i(i32(clip.shape.x));
    let lower = vec3i(floor(clip.eye[level].xyz)) - n/2;
    let local = vec3i(slot) - vec3i(0,0,i32(level)*n.x);
    return e5_wrap(local-lower,n) + lower;
}

fn full_update() -> bool {
    return (clip.shape.w & 5u) != 0u || atomicLoad(&clip_flags[0]) == clip.shape.z;
}

fn included(item: DrawItem, object: Object) -> bool {
    // The threshold matches shadow_cull, with complementary LOD roles.
    let fade = item_fade_level(item,frame.scratch.w);
    return object_fade_level(object.flags) > 8u && ((fade > 8u) != fade_is_parent(item.fade));
}

@compute @workgroup_size(64)
fn cs_mark(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= frame.cull.x { return; }
    let item = items[id.x];
    let word = 2u + cell_count()/16u + 2u*(cell_count()/512u) + id.x;
    let enabled = u32(included(item,objects[item.object]));
    if atomicExchange(&clip_flags[word],enabled) != enabled {
        atomicStore(&clip_flags[0],clip.shape.z);
    }
}

@compute @workgroup_size(8,8,1)
fn cs_clear(@builtin(global_invocation_id) id: vec3u) {
    let all_cells = full_update();
    if !all_cells && (clip.shape.w & 2u) == 0u { return; }
    let first = id * vec3u(1u,1u,8u);
    let level = first.z/clip.shape.x;
    let shift = update.shift[level].xyz;
    if !all_cells && all(shift == vec3i(0)) { return; }
    if all_cells {
        if all(first == vec3u(0u)) { atomicStore(&clip_flags[1],0u); }
        if all((first.xy & vec2u(7u)) == vec2u(0u)) {
            atomicStore(&clip_flags[brick_word(first/8u)],0u);
            atomicStore(&clip_flags[sky_word(first/8u)],0u);
        }
    }
    for (var k = 0u; k < 8u; k += 1u) {
        let slot = first + vec3u(0u,0u,k);
        let cell = logical_cell(slot,level);
        let old = cell - vec3i(floor(clip.eye[level].xyz)) + shift;
        let fresh = (clip.shape.w & 1u) != 0u || !inside(old);
        if !all_cells && !fresh { continue; }
        let index = flatten(slot,clip.shape.x);
        let word = 2u + index/16u;
        if all_cells {
            if (index & 15u) == 0u { atomicStore(&clip_flags[word],0u); }
        } else {
            atomicAnd(&clip_flags[word],~(0x10001u << (index & 15u)));
        }
        // Preserve the last visibility until this cell's next phase.
        let alpha = select(atomicLoad(&field[index]) & 0xff000000u,0xff000000u,fresh);
        atomicStore(&field[index],alpha);
        if level < 2u { scratch[index] = 0u; }
    }
}

// One brick of overlap covers all four Jacobi steps on the first level.
// Keeping the halo in physical (wrapped) space lets it survive a scroll.
fn wake(brick: vec3u, level: u32, epoch: u32) {
    let n = i32(clip.shape.x/8u);
    for (var z = -1; z <= 1; z += 1) {
        for (var y = -1; y <= 1; y += 1) {
            for (var x = -1; x <= 1; x += 1) {
                let b = (vec3i(brick)+vec3i(x,y,z)+vec3i(n))%vec3i(n);
                let slot = vec3u(b) + vec3u(0u,0u,level*u32(n));
                atomicStore(&clip_flags[brick_word(slot)],epoch);
            }
        }
    }
}

fn inject(cell: vec3i, level: u32, emission: vec3f, rebuild: bool, foliage: bool) {
    let eye_cell = vec3i(floor(clip.eye[level].xyz));
    if !rebuild && inside(cell-eye_cell+update.shift[level].xyz) { return; }
    let slot = vec3u(e5_cell(clip.shape.x,cell,level));
    let index = flatten(slot,clip.shape.x);
    let bits = select(0x10001u,1u,foliage);
    atomicOr(&clip_flags[2u + index/16u],bits << (index & 15u));
    mark_sky(slot/8u,level);
    if any(emission > vec3f(0.0)) {
        // Only lava emits. OR is idempotent on a shared edge of two faces
        // carrying the same material and leaves the visibility byte intact.
        let code = pack4x8unorm(vec4f(sqrt(0.25 * emission),0.0));
        let before = atomicOr(&field[index],code);
        if (before & 0xffffffu) == 0u {
            atomicStore(&clip_flags[1],1u);
            if level < 2u { wake(slot/8u,level,clip.shape.z); }
        }
    }
}

// Rasterise the quad on its largest projection. Loop bounds are clipped
// before iteration, even for an LOD cell larger than the entire clipmap.
fn voxelize_quad(item: DrawItem, object: Object, quad: vec2u, level: u32, rebuild: bool) {
    let q = decode_quad(quad, item);
    let axis = q.face >> 1u;
    let negative = (q.face & 1u) != 0u;
    var extent = vec2f(f32(q.width), f32(q.height));
    let lattice = quad_lattice(q, vec2u(0u));
    let point = item.origin + lattice * q.size;
    var local = vec3f(point - object.anchor);
    if land_radius(item) != 0i {
        let high = item.origin + quad_lattice(q, vec2u(q.width, q.height)) * q.size;
        let shift = plane_move(item, object, point);
        local += shift;
        let delta = plane_move(item, object, high) - shift;
        extent += vec2f(axis_component(delta, (axis+1u)%3u),
                        axis_component(delta, (axis+2u)%3u)) / f32(q.size);
    } else {
        let mirrored = far_mirror(point,item_level(item),object);
        local = vec3f((point-object.anchor) + mirrored)
            + sea_move(item,object,q.cell,lattice,mirrored,frame.body.w)*vec3f(axis_unit(axis));
    }
    let m = object.local_to_render;
    let eye = clip.eye[level];
    let scale = f32(q.size)/eye.w;
    let u = axis_column(m,(axis+1u)%3u).xyz;
    let v = axis_column(m,(axis+2u)%3u).xyz;
    let normal = axis_column(m,axis).xyz * select(1.0,-1.0,negative);
    let half_uv = 0.5*scale*extent;
    let centre = eye.xyz + (m*vec4f(local,1.0)).xyz/eye.w
               + u*half_uv.x + v*half_uv.y - normal*min(0.5,0.5*scale);
    let span = abs(u)*half_uv.x + abs(v)*half_uv.y;
    let magnitude = abs(normal);
    let plane = select(select(2u,1u,magnitude.y>magnitude.z),0u,magnitude.x>=max(magnitude.y,magnitude.z));
    let a = (plane+1u)%3u;
    let b = (plane+2u)%3u;
    let lower = vec3i(floor(eye.xyz)) - vec3i(i32(clip.shape.x)/2);
    let upper = lower + vec3i(i32(clip.shape.x));
    let minimum = max(lower,vec3i(floor(centre-span)));
    let maximum = min(upper,vec3i(ceil(centre+span)));
    let material = materials[quad.y & 0xffffu];
    let emission = material.average_color * material.emissive * update.up_emission.w;
    let foliage = (material.variation & VARIATION_FOLIAGE) != 0u
        || (material.tint_class & 3u) == TINT_FOLIAGE;
    for (var j = minimum[b]; j < maximum[b]; j += 1) {
        for (var i = minimum[a]; i < maximum[a]; i += 1) {
            let at = axis_unit(a)*i + axis_unit(b)*j;
            let d = vec3f(at)+vec3f(0.5)-centre;
            let h = centre[plane] - (normal[a]*d[a]+normal[b]*d[b])/normal[plane];
            let k = i32(floor(h));
            if k < lower[plane] || k >= upper[plane] { continue; }
            let cell = at + axis_unit(plane)*k;
            let offset = vec3f(cell)+vec3f(0.5)-centre;
            if any(abs(vec2f(dot(offset,u),dot(offset,v))) > half_uv+vec2f(0.5)) { continue; }
            inject(cell,level,emission,rebuild,foliage);
        }
    }
}

// Most lobes span only a few cells on the coarser levels. Share a group
// between four lobes. Each has independent lanes, including on a scroll.
const LOBES_PER_GROUP: u32 = 4u;
const LOBE_LANES: u32 = 64u / LOBES_PER_GROUP;

// Atomic occupancy unions the ellipsoids used to grow the surface. The
// sub-cell blend at the seams falls within the coverage margin below.
fn voxelize_lobe(index: u32, level: u32, rebuild: bool, lane: u32) {
    let tree = crowns[index];
    let object = objects[u32(update.shift[1].w)];
    if object_fade_level(object.flags) <= 8u ||
       tree_level(tree.words[1].w, frame.scratch.w) <= 8u { return; }
    let root = bitcast<vec3i>(tree.words[0].xyz);
    let chart = tree_chart(tree);
    let local = vec3f(root - object.anchor) + chart.origin + chart.axes * tree.words[1].xyz;
    let m = object.local_to_render;
    let eye = clip.eye[level];
    let centre = eye.xyz + (m * vec4f(local, 1.0)).xyz / eye.w;
    let u = (m * vec4f(chart.axes[0], 0.0)).xyz;
    let v = (m * vec4f(chart.axes[1], 0.0)).xyz;
    let w = (m * vec4f(chart.axes[2], 0.0)).xyz;
    let radius = tree.words[2].xyz / eye.w + vec3f(0.35);
    let span = abs(u)*radius.x + abs(v)*radius.y + abs(w)*radius.z;
    let lower = vec3i(floor(eye.xyz)) - vec3i(i32(clip.shape.x)/2);
    let upper = lower + vec3i(i32(clip.shape.x));
    let lo = max(lower, vec3i(floor(centre-span)));
    let hi = min(upper, vec3i(ceil(centre+span)));
    if any(hi <= lo) { return; }
    if !rebuild {
        // On a scroll only the entering slabs need new occupancy. Reject
        // fully resident bounds before visiting their individual cells.
        let shift = update.shift[level].xyz;
        if all(lo + shift >= lower) && all(hi + shift <= upper) { return; }
    }
    let extent = vec3u(hi-lo);
    for (var i = lane; i < extent.x*extent.y*extent.z; i += LOBE_LANES) {
        let cell = lo + vec3i(vec3u(i%extent.x, i/extent.x%extent.y, i/(extent.x*extent.y)));
        let d = vec3f(cell) + vec3f(0.5) - centre;
        let p = vec3f(dot(d,u), dot(d,v), dot(d,w)) / radius;
        if dot(p,p) <= 1.0 {
            inject(cell, level, vec3f(0.0), rebuild, true);
        }
    }
}

@compute @workgroup_size(64)
fn cs_voxelize(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
    let index = group.x + 32768u*group.y;
    let level = group.z;
    var caster = 0u;
    if index >= frame.cull.x {
        caster = (index - frame.cull.x) * LOBES_PER_GROUP + lane / LOBE_LANES;
        if caster >= u32(update.shift[0].w) { return; }
    }
    let rebuild = full_update();
    if !rebuild && all(update.shift[level].xyz == vec3i(0)) { return; }
    if index >= frame.cull.x {
        voxelize_lobe(caster, level, rebuild, lane % LOBE_LANES);
        return;
    }
    let item = items[index];
    let object = objects[item.object];
    if !included(item,object) { return; }
    let bounds = item_bounds(item,object);
    let radius = vec3f(f32(clip.shape.x)*clip.eye[level].w);
    if any(bounds.lo > object.camera_local+radius) || any(bounds.hi < object.camera_local-radius) { return; }
    var base = item.quad_base;
    for (var slot = 0u; slot < 12u; slot += 1u) {
        let count = slot_quads(item.counts,slot);
        if slot<6u || (item_walls(item) & (1u << (slot%6u))) != 0u {
            for (var k = lane; k < count; k += 64u) {
                voxelize_quad(item,object,quads[base+k],level,rebuild);
            }
        }
        base += count;
    }
}

// Each free cell receives one sixth of each neighbour's outgoing energy.
// Solid cells only contribute if they carry an emitter. Never wrap light
// across the logical boundary of the current level.
fn diffuse(id: vec3u, from_field: bool) {
    let first = id * vec3u(1u,1u,8u);
    if atomicLoad(&clip_flags[brick_word(first/8u)]) != clip.shape.z { return; }
    let level = first.z/clip.shape.x;
    let eye_cell = vec3i(floor(clip.eye[level].xyz));
    for (var k = 0u; k < 8u; k += 1u) {
        let slot = first + vec3u(0u,0u,k);
        let index = flatten(slot,clip.shape.x);
        let cell = logical_cell(slot,level);
        let old = atomicLoad(&field[index]);
        var packed = old;
        if !occupied(index) {
            var sum = vec3f(0.0);
            for (var i = 0u; i < 6u; i += 1u) {
                let neighbour = cell + axis_unit(i/2u)*select(-1,1,(i & 1u) != 0u);
                if !inside(neighbour-eye_cell) { continue; }
                let j = cell_index(neighbour,level);
                var value: u32;
                if from_field { value = atomicLoad(&field[j]); }
                else { value = scratch[j]; }
                let code = unpack4x8unorm(value).rgb;
                sum += code*code;
            }
            packed = (old & 0xff000000u) | pack4x8unorm(vec4f(sqrt(sum/6.0),0.0));
        }
        if from_field { scratch[index] = packed; }
        else { atomicStore(&field[index],packed); }
    }
}

@compute @workgroup_size(8,8,1)
fn cs_ping(@builtin(global_invocation_id) id: vec3u) {
    diffuse(id,true);
}

@compute @workgroup_size(8,8,1)
fn cs_pong(@builtin(global_invocation_id) id: vec3u) {
    diffuse(id,false);
}

// Eight equal solid angles, represented by two staggered rings around
// the local body's gravity gradient. Follow each cone in the finest
// available level covering its footprint, out to a distance of 64 m.
fn visible_sky(position: vec3f, level: u32) -> f32 {
    var up = update.up_emission.xyz;
    if universe.lights[0].centre_radius.w > 0.0 {
        up = universe_surface(0u,position).up;
    }
    if !may_occlude(position,up,level) { return 1.0; }
    let reference = select(vec3f(1,0,0),vec3f(0,1,0),abs(up.y)<0.9);
    let u = normalize(cross(up,reference));
    let v = cross(up,u);
    var open = 0.0;
    for (var ray = 0u; ray < 8u; ray += 1u) {
        let axis = select(u,v,(ray & 1u) != 0u);
        let other = select(v,-u,(ray & 1u) != 0u);
        let side = select(1.0,-1.0,(ray & 2u) != 0u);
        let direction = select(up*0.25 + axis*(side*0.96824586),
                               up*0.75 + (axis+other)*(side*0.4677072),ray>=4u);
        var distance = clip.eye[level].w;
        var layer = level;
        var transmission = 1.0;
        while distance <= 64.0 {
            let at = position + direction*distance;
            var cell = vec3i(0);
            loop {
                let eye = clip.eye[layer];
                cell = vec3i(floor(eye.xyz + at/eye.w));
                let available = inside(cell-vec3i(floor(eye.xyz)));
                if layer+1u >= clip.shape.y || (available && distance < 8.0*eye.w) { break; }
                layer += 1u;
            }
            if !inside(cell-vec3i(floor(clip.eye[layer].xyz))) { break; }
            let hit = sky_hit(cell_index(cell,layer));
            if hit >= 2u {
                transmission = 0.0;
                break;
            }
            // A crown is rasterised as a shell. Approximate the diffuse share
            // of a leaf-covered sky by §4.1's daylight transmission just once.
            // Trace on: a roof behind the crown must still close the sky.
            if hit == 1u { transmission = E5_FOLIAGE_LIGHT; }
            distance += clip.eye[layer].w;
        }
        open += transmission;
    }
    return open*0.125;
}

// Levels 2 and 3 both read the completed level 1 directly. No coarse
// level can observe a partially published neighbouring coarse level.
fn downsample(position: vec3f, level: u32) -> vec3f {
    let fine = clip.eye[1];
    let centre = fine.xyz + position/fine.w;
    let side = 1u << (level-1u);
    let start = vec3i(round(centre-vec3f(0.5*f32(side))));
    let eye_cell = vec3i(floor(fine.xyz));
    if !inside(start-eye_cell) || !inside(start+vec3i(i32(side)-1)-eye_cell) {
        return vec3f(0.0);
    }
    var sum = vec3f(0.0);
    for (var i = 0u; i < side*side*side; i += 1u) {
        let offset = vec3i(vec3u(i%side,(i/side)%side,i/(side*side)));
        let index = cell_index(start+offset,1u);
        let code = unpack4x8unorm(atomicLoad(&field[index])).rgb;
        sum += code*code;
    }
    return sqrt(sum/f32(side*side*side));
}

@compute @workgroup_size(8,8,1)
fn cs_publish(@builtin(global_invocation_id) id: vec3u) {
    let first = id * vec3u(1u,1u,8u);
    let level = first.z/clip.shape.x;
    let eye = clip.eye[level];
    let has_light = atomicLoad(&clip_flags[1]) != 0u;
    let changed = full_update() || any(update.shift[level].xyz != vec3i(0));
    // Phase by brick column so a static unlit volume skips 15 of 16
    // columns without even loading the previous radiance.
    let brick = first/8u;
    let phase = (brick.x + 5u*brick.y + 7u*brick.z) & 15u;
    // A whole cycle after the last scroll, upload or fade change every column repeats its result.
    let settled = (clip.shape.w >> 8u) > 16u && clip.shape.z-atomicLoad(&clip_flags[0]) > 16u;
    // Lighting reads the cells beside a visible surface, the meter those around the eye. mark_sky
    // has marked every brick with a surface in itself or a neighbour. Elsewhere, in the open air
    // and inside the ground, where the cones are longest, nobody sees the sky visibility.
    let near_surface = (atomicLoad(&clip_flags[sky_word(brick)]) & 63u) != 0u;
    let from_eye = abs(vec3f(logical_cell(first+vec3u(4u),level))-eye.xyz);
    let read = near_surface || (level == 0u && all(from_eye < vec3f(13.0)));
    let refresh = read && !settled && phase == (clip.shape.z & 15u);
    if !refresh && !changed {
        if !has_light { return; }
        if level < 2u {
            // A neighbouring invocation may already have published a
            // next-frame epoch. Include it conservatively in that case.
            if atomicLoad(&clip_flags[brick_word(brick)]) < clip.shape.z { return; }
        } else {
            // Coarse diffusion only changes where a level-1 footprint fits.
            let centre = logical_cell(first+vec3u(4u),level);
            let d = abs(vec3f(centre)-eye.xyz);
            let extent = f32(clip.shape.x)/eye.w + 5.0;
            if any(d > vec3f(extent)) { return; }
        }
    }
    var lit = false;
    for (var k = 0u; k < 8u; k += 1u) {
        let slot = first + vec3u(0u,0u,k);
        let index = flatten(slot,clip.shape.x);
        let cell = logical_cell(slot,level);
        let position = (vec3f(cell)+vec3f(0.5)-eye.xyz)*eye.w;
        var result = unpack4x8unorm(atomicLoad(&field[index]));
        // A cut must not leave the enclosure meter waiting for its phase.
        let near_eye = level == 0u && all(abs(position) < vec3f(8.0));
        if refresh || (changed && near_eye) {
            result.a = visible_sky(position,level);
        }
        if level >= 2u && has_light && !occupied(index) {
            result = vec4f(downsample(position,level),result.a);
        }
        lit = lit || any(result.rgb > vec3f(0.0));
        atomicStore(&field[index],pack4x8unorm(result));
        textureStore(destination,vec3i(slot),result);
    }
    if lit && level < 2u { wake(brick,level,clip.shape.z+1u); }
}
