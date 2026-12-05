#include "universe/body_shape.wgsl"

struct OccluderRecord {
    centre: vec4f,
    rotation: vec4f,
    half_extents: vec4f,
    glow: vec4f,
}

fn eclipse_cross(a: vec2f, b: vec2f) -> f32 {
    return a.x * b.y - a.y * b.x;
}

// Ordered perspective outline of the visible box faces. A single visible face
// degenerates two edges of the hexagon, without a separate corner index table.
struct EclipseHull { a: vec2f, b: vec2f, c: vec2f, d: vec2f, e: vec2f, f: vec2f }

fn eclipse_uv(p: vec3f) -> vec2f { return p.xy / p.z; }

fn eclipse_hull(centre: vec3f, axes: mat3x3f, eye: vec3f, half_size: vec3f) -> EclipseHull {
    let side = select(vec3f(-1), vec3f(1), eye >= vec3f(0));
    let x = axes[0] * side.x;
    let y = axes[1] * side.y;
    let z = axes[2] * side.z;
    let xp = centre + x;
    let xm = centre - x;
    let near = xp + y + z;
    let visible = abs(eye) > half_size;
    let a = select(near, xm + y + z, visible.y || visible.z);
    let b = select(near, xm - y + z, visible.z);
    let c = select(near, xp - y + z, visible.x || visible.z);
    let d = select(near, xp - y - z, visible.x);
    let e = select(near, xp + y - z, visible.x || visible.y);
    let f = select(near, xm + y - z, visible.y);
    return EclipseHull(eclipse_uv(a), eclipse_uv(b), eclipse_uv(c),
                      eclipse_uv(d), eclipse_uv(e), eclipse_uv(f));
}

fn eclipse_signed_area(h: EclipseHull) -> f32 {
    // Triangle fan about a hull vertex also works for a small off-centre box.
    return eclipse_cross(h.b - h.a, h.c - h.a) + eclipse_cross(h.c - h.a, h.d - h.a)
         + eclipse_cross(h.d - h.a, h.e - h.a) + eclipse_cross(h.e - h.a, h.f - h.a);
}

// Separating axes of two convex outlines. Positive means wholly inside
// all edges, negative means outside one edge, zero means crossing.
fn eclipse_halfplanes(h: EclipseHull, boundary: EclipseHull) -> i32 {
    let winding = sign(eclipse_signed_area(boundary));
    let points = array<vec2f,6>(boundary.a,boundary.b,boundary.c,boundary.d,boundary.e,boundary.f);
    var prev = boundary.f;
    var result = 1;
    for (var i = 0u; i < 6u; i++) {
        let next = points[i];
        let n = vec2f(prev.y-next.y,next.x-prev.x)*winding;
        let offset = dot(n,prev);
        prev = next;
        let d0 = vec3f(dot(n,h.a),dot(n,h.b),dot(n,h.c));
        let d1 = vec3f(dot(n,h.d),dot(n,h.e),dot(n,h.f));
        if all(max(d0,d1) < vec3f(offset)) { return -1; }
        if any(min(d0,d1) < vec3f(offset)) { result = 0; }
    }
    return result;
}

fn eclipse_outline_visibility(star: EclipseHull, box: EclipseHull) -> f32 {
    let area = abs(eclipse_signed_area(star));
    let winding = sign(eclipse_signed_area(box));
    if area == 0. || winding == 0. { return -1.; }
    let edges = array<vec2f, 6>(box.a, box.b, box.c, box.d, box.e, box.f);
    var points: array<vec2f, 12>;
    points[0] = star.a;
    points[1] = star.b;
    points[2] = star.c;
    points[3] = star.d;
    points[4] = star.e;
    points[5] = star.f;
    var count = 6u;
    var corner = box.f;
    var partial = false;
    for (var k = 0u; k < 6u; k++) {
        let next = edges[k];
        let normal = vec2f(corner.y - next.y, next.x - corner.x) * winding;
        let offset = -dot(normal, corner);
        corner = next;
        let first = vec3f(dot(normal, star.a), dot(normal, star.b), dot(normal, star.c)) + offset;
        let last = vec3f(dot(normal, star.d), dot(normal, star.e), dot(normal, star.f)) + offset;
        if all(min(first, last) >= vec3f(0)) { continue; }
        if all(max(first, last) <= vec3f(0)) { return 1.; }
        partial = true;
        var written = 0u;
        var prev = points[count - 1u];
        var prev_distance = dot(normal, prev) + offset;
        var p = points[0];
        // At most one extra vertex per clipping plane. Hold the next input
        // before writing, as the output cursor can overtake it by one vertex.
        for (var j = 0u; j < 12u; j++) {
            if j >= count { break; }
            let after = points[min(j + 1u, count - 1u)];
            let distance = dot(normal, p) + offset;
            if (prev_distance < 0. && distance > 0.) || (prev_distance > 0. && distance < 0.) {
                points[written] = mix(prev, p, prev_distance / (prev_distance - distance));
                written++;
            }
            if distance >= 0. {
                points[written] = p;
                written++;
            }
            prev = p;
            prev_distance = distance;
            p = after;
        }
        count = written;
        if count < 3u { return 1.; }
    }
    if !partial { return 0.; }
    var covered = 0.;
    let origin = points[0];
    var prev = points[1] - origin;
    for (var j = 2u; j < 12u; j++) {
        if j >= count { break; }
        let next = points[j] - origin;
        covered += eclipse_cross(prev, next);
        prev = next;
    }
    let remaining = area - abs(covered);
    if remaining >= area { return 1.; }
    if remaining <= 4. * 1.1920929e-7 * area { return 0.; }
    return remaining / area;
}

fn eclipse_axes(q: vec4f, h: vec3f) -> mat3x3f {
    return mat3x3f(body_rotate(q, vec3f(h.x, 0, 0)), body_rotate(q, vec3f(0, h.y, 0)),
                   body_rotate(q, vec3f(0, 0, h.z)));
}

// A depth-separated foreground box shadows exactly the intersection of its
// projected outline with the stellar outline. Intersecting depth ranges use
// the face/entry-plane algorithm below, as do overlapping candidate shadows.
fn eclipse_foreground_test(observer: vec3f, star: vec4f, rotation: vec4f, box: OccluderRecord, classify: bool) -> f32 {
    let delta = star.xyz - observer;
    let distance = length(delta);
    let z = delta / distance;
    let c = box.centre.xyz - observer;
    let depth = dot(z, c);
    let radius = length(box.half_extents.xyz);
    let source_bound = sqrt(3.) * star.w;
    if depth <= radius || depth + radius >= distance - source_bound { return -1.; }

    let eye = body_unrotate(box.rotation, -c);
    let dir = body_unrotate(box.rotation, delta);
    let axis = abs(dir);
    var ax = select(0u, 1u, axis.y > axis.x);
    if axis.z > axis[ax] { ax = 2u; }
    let u = (ax + 1u) % 3u;
    let v = (ax + 2u) % 3u;
    // At the central slab, enclose all stellar rays in a rectangle. Extend it
    // by their maximum slope through the front/back slabs to prove a miss.
    if axis[ax] > source_bound && -eye[ax] / dir[ax] > 0. &&
       abs(eye[ax]) + box.half_extents[ax] < axis[ax] - source_bound {
        let slope = vec2f(dir[u], dir[v]) / dir[ax];
        let spread = (1. + abs(slope)) * source_bound / (axis[ax] - source_bound);
        let lateral = vec2f(eye[u], eye[v]);
        let centre = abs(lateral - eye[ax] * slope);
        let roundoff = 8. * 1.1920929e-7 * (abs(lateral) + abs(eye[ax] * slope) + box.half_extents[ax]);
        let width = abs(eye[ax]) * spread + roundoff;
        let h = vec2f(box.half_extents[u], box.half_extents[v]);
        if all(centre + width < h) { return 0.; }
        if any(centre > h + width + box.half_extents[ax] * (abs(slope) + spread)) { return 1.; }
    }

    let x = normalize(cross(z, select(vec3f(1, 0, 0), vec3f(0, 1, 0), abs(z.x) > 0.8)));
    let basis = transpose(mat3x3f(x, cross(z, x), z));
    let sun = eclipse_hull(vec3f(0, 0, distance), basis * eclipse_axes(rotation, vec3f(star.w)),
                           body_unrotate(rotation, -delta), vec3f(star.w));
    let relative = box.centre.xyz - star.xyz;
    let offset = select(c, relative, dot(relative, relative) < dot(c, c));
    let blocker = eclipse_hull(vec3f((basis * offset).xy, depth),
                              basis * eclipse_axes(box.rotation, box.half_extents.xyz), eye, box.half_extents.xyz);
    if classify {
        if eclipse_signed_area(blocker) == 0. || eclipse_signed_area(sun) == 0. { return -1.; }
        let side = eclipse_halfplanes(sun,blocker);
        if side > 0 { return 0.; }
        if side < 0 || eclipse_halfplanes(blocker,sun) < 0 { return 1.; }
        return 0.5;
    }
    return eclipse_outline_visibility(sun, blocker);
}

fn eclipse_foreground(observer: vec3f, star: vec4f, rotation: vec4f, box: OccluderRecord) -> f32 {
    return eclipse_foreground_test(observer, star, rotation, box, false);
}

fn eclipse_candidate(star: vec4f, observer: vec3f, b: OccluderRecord) -> bool {
    let delta = star.xyz - observer;
    let r = sqrt(3.) * star.w;
    let d = length(delta);
    if d <= r { return true; }
    let z = delta / d;
    let c = b.centre.xyz - observer;
    let depth = dot(c, z);
    let bound = length(b.half_extents.xyz);
    let relative = b.centre.xyz - star.xyz;
    let offset = select(c, relative, dot(relative, relative) < dot(c, c));
    return depth + bound >= 0. && dot(relative, z) <= r + bound &&
        length(cross(offset, z)) <= bound + (depth + bound) * r / sqrt((d - r) * (d + r));
}

// Up to three entry planes and six silhouette planes per box. Coordinates
// are in stellar half-edges; each offset is measured from the star centre.
fn eclipse_box_basis(star: vec4f, rotation: vec4f, box: OccluderRecord) -> mat3x4f {
    let source = body_unrotate(box.rotation, star.xyz - box.centre.xyz);
    let rows = transpose(mat3x3f(
        body_unrotate(box.rotation, body_rotate(rotation, vec3f(star.w, 0, 0))),
        body_unrotate(box.rotation, body_rotate(rotation, vec3f(0, star.w, 0))),
        body_unrotate(box.rotation, body_rotate(rotation, vec3f(0, 0, star.w)))));
    return mat3x4f(vec4f(rows[0], source.x), vec4f(rows[1], source.y), vec4f(rows[2], source.z));
}

fn eclipse_edge(ru: vec4f, rv: vec4f, eye: vec2f, corner: vec2f) -> vec4f {
    let n = vec2f(corner.y - eye.y, eye.x - corner.x);
    let plane = vec4f(ru.xyz * n.x + rv.xyz * n.y, dot(n, vec2f(ru.w, rv.w) - corner));
    return select(plane, -plane, dot(n, corner) > 0.);
}

fn eclipse_project(transform: mat3x3f, uv: vec2f) -> vec2f {
    let p = transform * vec3f(uv, 1.);
    return p.xy / p.z;
}

// For one cutting plane, the clipped part of a triangle (or its complement)
// is similar along both edges at the lone vertex. Distances are affine in
// the reference image plane after division by the homogeneous depth.
fn eclipse_triangle_fraction(h: vec3f) -> f32 {
    let keep = h >= vec3f(0);
    if all(keep) { return 1.; }
    if !any(keep) { return 0.; }
    var d = h;
    if keep.x == keep.y { d = h.zxy; }
    else if keep.x == keep.z { d = h.yzx; }
    let fraction = (d.x / (d.x - d.y)) * (d.x / (d.x - d.z));
    return select(1. - fraction, fraction, d.x >= 0.);
}

// Clip in face coordinates, then measure in the CPU reference projection.
// Four initial corners plus at most one vertex per intersecting plane.
fn eclipse_clipped_area(planes: array<vec4f, 18>, transform: mat3x3f,
                        axis: u32, side: f32, start: u32, end: u32) -> f32 {
    var points: array<vec2f, 22>;
    points[0] = vec2f(-1, -1);
    points[1] = vec2f( 1, -1);
    points[2] = vec2f( 1,  1);
    points[3] = vec2f(-1,  1);
    var count = 4u;
    for (var k = start; k < 18u; k++) {
        if k >= end { break; }
        let p = planes[k];
        let n = vec2f(p[(axis + 1u) % 3u], p[(axis + 2u) % 3u]);
        let offset = p.w + side * p[axis];
        let span = abs(n.x) + abs(n.y);
        if offset <= -span { return 0.; }
        if offset >= span { continue; }
        var size = 0u;
        var a = points[count - 1u];
        var da = dot(n, a) + offset;
        var b = points[0];
        for (var j = 0u; j < 22u; j++) {
            if j >= count { break; }
            // A convex polygon enters a half-plane only once: the write cursor
            // can overtake the read cursor by at most one vertex.
            let next = points[min(j + 1u, count - 1u)];
            let db = dot(n, b) + offset;
            if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
                points[size] = mix(a, b, da / (da - db));
                size++;
            }
            if db >= 0. {
                points[size] = b;
                size++;
            }
            a = b;
            da = db;
            b = next;
        }
        if size < 3u { return 0.; }
        count = size;
    }
    let origin = eclipse_project(transform, points[0]);
    var prev = eclipse_project(transform, points[1]) - origin;
    var sum = 0.;
    for (var j = 2u; j < 22u; j++) {
        if j >= count { break; }
        let next = eclipse_project(transform, points[j]) - origin;
        sum += eclipse_cross(prev, next);
        prev = next;
    }
    return abs(sum);
}

fn eclipse_visibility(observer: vec3f, star: vec4f, rotation: vec4f,
                      boxes: array<OccluderRecord, 2>, candidates: vec2<bool>) -> f32 {
    if !any(candidates) || star.w <= 0. { return 1.; }
    if candidates.x != candidates.y {
        let box = boxes[select(0u, 1u, candidates.y)];
        let fraction = eclipse_foreground(observer, star, rotation, box);
        if fraction >= 0. { return fraction; }
    }
    let delta = star.xyz - observer;
    let eye = body_unrotate(rotation, -delta);
    let sep = abs(eye) - vec3f(star.w);
    if all(sep <= vec3f(0)) { return 1.; }
    // Build the cut list only here, after the broad phase. Keeping it local
    // also avoids initialising a private array for every inactive fragment.
    var planes: array<vec4f, 18>;
    var end = 0u;
    var split = 0u;
    for (var i = 0u; i < 2u; i++) {
        if i == 1u { split = end; }
        if !candidates[i] { continue; }
        let box = boxes[i];
        let h = box.half_extents.xyz;
        let local = body_unrotate(box.rotation, observer - box.centre.xyz);
        let basis = eclipse_box_basis(star, rotation, box);
        let outside = abs(local) > h;
        let nearest = select(-h, h, local >= vec3f(0));
        let start = end;
        var disjoint = false;
        for (var axis = 0u; axis < 3u; axis++) {
            // Absent planes keep the entire star. Of the four edges parallel
            // to this axis at most two separate visible and hidden box faces.
            var cap = vec4f(0, 0, 0, 1);
            var first = cap;
            var second = cap;
            if abs(local[axis]) >= h[axis] {
                cap = basis[axis] * -sign(local[axis]) + vec4f(0, 0, 0, h[axis]);
            }
            let u = (axis + 1u) % 3u;
            let v = (axis + 2u) % 3u;
            if outside[u] || outside[v] {
                let eye_uv = vec2f(local[u], local[v]);
                first = eclipse_edge(basis[u], basis[v], eye_uv,
                    vec2f(nearest[u], select(nearest[v], -nearest[v], outside[u])));
                second = eclipse_edge(basis[u], basis[v], eye_uv,
                    vec2f(select(nearest[u], -nearest[u], outside[v]), nearest[v]));
            }
            let cuts = mat3x4f(cap, first, second);
            for (var j = 0u; j < 3u; j++) {
                let plane = cuts[j];
                let span = dot(abs(plane.xyz), vec3f(1));
                if plane.w <= -span {
                    disjoint = true;
                    break;
                }
                if plane.w <= span {
                    planes[end] = plane;
                    end++;
                }
            }
            if disjoint { break; }
        }
        if disjoint { end = start; }
        else if end == start { return 0.; }
    }
    if end == 0u { return 1.; }

    var a = select(0u, 1u, sep.y > sep.x);
    if sep.z > sep[a] { a = 2u; }
    let axes = mat3x3f(body_rotate(rotation, vec3f(star.w, 0, 0)),
                       body_rotate(rotation, vec3f(0, star.w, 0)),
                       body_rotate(rotation, vec3f(0, 0, star.w)));
    let distance = length(delta);
    var z = delta / distance;
    let near = distance <= dot(abs(transpose(axes) * z), vec3f(1));
    if near {
        z = axes[a] * (-sign(eye[a]) / star.w);
    }
    let x = normalize(cross(z, select(vec3f(1, 0, 0), vec3f(0, 1, 0), abs(z.x) > 0.8)));
    let projection = transpose(mat3x3f(x, cross(z, x), z));
    // In the centre-facing basis the transverse centre is exactly zero. Add
    // projected offsets afterwards so distant corners stay distinguishable.
    let centre = select(vec3f(0, 0, distance), projection * delta, near);
    let projected_axes = projection * axes;
    var total = 0.;
    var visible = 0.;
    for (var axis = 0u; axis < 3u; axis++) {
        if sep[axis] <= 0. { continue; }
        let side = sign(eye[axis]);
        let transform = mat3x3f(projected_axes[(axis + 1u) % 3u], projected_axes[(axis + 2u) % 3u],
                                centre + side * projected_axes[axis]);
        let xw = transform[0];
        let yw = transform[1];
        let cw = transform[2];
        let p0 = cw - xw - yw;
        let p1 = cw + xw - yw;
        let p2 = cw + xw + yw;
        let p3 = cw - xw + yw;
        let q0 = p0.xy / p0.z;
        let q1 = p1.xy / p1.z;
        let q2 = p2.xy / p2.z;
        let q3 = p3.xy / p3.z;
        let diagonal = q2 - q0;
        let other = q3 - q1;
        let area = abs(eclipse_cross(diagonal, other));
        var left: f32;
        if end == 1u {
            let plane = planes[0];
            let d = -(plane.w + side * plane[axis]);
            let u = plane[(axis + 1u) % 3u];
            let v = plane[(axis + 2u) % 3u];
            let h = vec4f(d+u+v, d-u+v, d-u-v, d+u-v) / vec4f(p0.z, p1.z, p2.z, p3.z);
            if all(h >= vec4f(0)) {
                left = area;
            } else {
                left = abs(eclipse_cross(q1-q0, diagonal)) * eclipse_triangle_fraction(h.xyz)
                     + abs(eclipse_cross(diagonal, q3-q0)) * eclipse_triangle_fraction(h.xzw);
            }
        } else {
            let intersection = eclipse_clipped_area(planes, transform, axis, side, 0u, end);
            left = area - intersection;
            if split > 0u && split < end {
                // Add back the common area after subtracting the two shadows.
                left = area - eclipse_clipped_area(planes, transform, axis, side, 0u, split)
                            - eclipse_clipped_area(planes, transform, axis, side, split, end) + intersection;
            }
        }
        total += area;
        if left > 4. * 1.1920929e-7 * area { visible += left; }
    }
    if visible >= total { return 1.; }
    if visible <= 0. { return 0.; }
    return visible / total;
}

fn sun_silhouette_visibility(observer: vec3f, star: vec4f, rotation: vec4f,
                            boxes: array<OccluderRecord, 2>, count: u32) -> f32 {
    return eclipse_visibility(observer, star, rotation, boxes, vec2<bool>(
        count >= 1u && eclipse_candidate(star, observer, boxes[0]),
        count >= 2u && eclipse_candidate(star, observer, boxes[1])));
}
