// The analytic far body of UNIVERSUM L17: one projected face of a body's reference
// cube per instance, drawn unjittered into the post-TAA sky layer. Each pixel receives
// the face radiance times the exact area of the face inside that pixel, so the sum
// over the footprint is the face's flux at every size and sub-pixel position.

#include "voxel/lighting_e5.wgsl"
struct FaceVertex {
    @builtin(position) position: vec4<f32>,
    // Corners in output pixels, in perimeter order.
    @location(0) @interpolate(flat) first: vec4<f32>,
    @location(1) @interpolate(flat) second: vec4<f32>,
    // Pre-exposed radiance; reversed depth of the front of the body's bound.
    @location(2) @interpolate(flat) radiance_depth: vec4<f32>,
    // Slot and primitive kind. Lights also carry their unjittered centre in pixels.
    @location(3) @interpolate(flat) body: vec4f,
}

@group(0) @binding(1) var resolved: texture_2d<f32>;
@group(0) @binding(7) var native_depth: texture_depth_2d;
// Six outline points in output pixels by light slot. body: the geometry weight that
// scales the hull's coverage, the weight with which the body counts as a terrain
// disc behind a nearer rim, the reversed depth of the front of its bound (0: no
// hull), and w_k, the weight with which the hull replaces the terrain. region: the
// hulls' box, 2 px wider. reach by light slot: where the terrain of a body that
// far_terrain hands over (far.x or rim.x above 0) can lie within reach of the 3x3
// search, that is its hull 2 px wider and its grid bounds (which hold its relief)
// widened by the jitter and the search radius; empty for the other slots. search: the
// bounds of the reach rectangles on the screen. All are left, top, right, bottom in
// output pixels.
struct Hull { ab: vec4f, cd: vec4f, ef: vec4f, body: vec4f }
struct Footprints { hulls: array<Hull,16>, region: vec4f, search: vec4f, reach: array<vec4f,16> }
@group(0) @binding(8) var<uniform> footprints: Footprints;
fn inside(position: vec2f, box: vec4f) -> bool {
    return all(position >= box.xy) && all(position <= box.zw);
}
// Whether terrain that far_terrain hands over can lie within one pixel of `position`.
fn in_reach(position: vec2f) -> bool {
    if !inside(position, footprints.search) { return false; }
    for (var k=0u; k<16u; k++) {
        if inside(position, footprints.reach[k]) { return true; }
    }
    return false;
}
@group(0) @binding(9) var terrain_history: texture_2d<f32>;

@vertex
fn far_face_vertex(
    @builtin(vertex_index) vertex: u32,
    @location(0) first: vec4<f32>,
    @location(1) second: vec4<f32>,
    @location(2) radiance_depth: vec4<f32>,
    @location(3) bounds: vec4<f32>,
    @location(4) cover: vec4<f32>,
) -> FaceVertex {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u));
    let ndc = mix(bounds.xy, bounds.zw, corner);
    return FaceVertex(vec4<f32>(ndc, 0.0, 1.0), first, second, radiance_depth, cover);
}

// Antiderivative of clamp(u, 0, 1).
fn ramp_integral(u: f32) -> f32 {
    let c = clamp(u, 0.0, 1.0);
    return 0.5 * c * c + max(u - 1.0, 0.0);
}

// The integral of clamp(x, 0, 1) d clamp(y, 0, 1) along the segment a -> b. Summed
// over a closed outline this is the signed area of the outline inside the unit square.
fn edge_area(a: vec2<f32>, b: vec2<f32>) -> f32 {
    let dy = b.y - a.y;
    if abs(dy) < 1e-7 {
        return 0.0;
    }
    let ta = clamp(-a.y / dy, 0.0, 1.0);
    let tb = clamp((1.0 - a.y) / dy, 0.0, 1.0);
    let lo = min(ta, tb);
    let hi = max(ta, tb);
    if hi <= lo {
        return 0.0;
    }
    let dx = b.x - a.x;
    let xa = a.x + dx * lo;
    let xb = a.x + dx * hi;
    // A segment spanning the entire pixel has a signed height of exactly ±1.
    // Reconstructing it from the two intersection parameters can lose an ULP
    // before conversion to the half-float HDR target.
    let height = clamp(b.y, 0., 1.) - clamp(a.y, 0., 1.);
    if min(xa, xb) >= 1. { return height; }
    if max(xa, xb) <= 0. { return 0.; }
    var mean = clamp(0.5 * (xa + xb), 0.0, 1.0);
    if abs(xb - xa) > 1e-4 {
        mean = (ramp_integral(xb) - ramp_integral(xa)) / (xb - xa);
    }
    return mean * height;
}

fn coverage(in: FaceVertex) -> f32 {
    let origin = floor(in.position.xy);
    let a = in.first.xy - origin;
    let b = in.first.zw - origin;
    let c = in.second.xy - origin;
    let d = in.second.zw - origin;
    return min(abs(edge_area(a, b) + edge_area(b, c) + edge_area(c, d) + edge_area(d, a)), 1.0);
}

fn body_slot(pixel: vec2i) -> u32 {
    let b = u32(round(textureLoad(material_texture,pixel,0).b*255.));
    return (b & 15u) ^ (b >> 4u);
}
fn camera_cloud(pixel: vec2f) -> vec4f {
    if frame.sun_color.w * air() <= 0. { return vec4f(0); }
    return clouds(normalize(unproject(pixel_ndc(pixel), 1.)), 0.);
}

fn e5_camera_cloud(pixel: vec2f, enabled: bool, scatter: vec3f) -> vec4f {
    if !enabled { return vec4f(0.); }
    return e5_clouds(vec4f(frame.sun_color.rgb, frame.raster.z), normalize(unproject(pixel_ndc(pixel), 1.)), 0., scatter);
}

fn face_cloud_t(pixel: vec2f, e5: bool, enabled: bool) -> f32 {
    // The alpha-only path is independent of the colour of the air column.
    if e5 { return 1. - e5_camera_cloud(pixel,enabled,vec3f(0.)).a; }
    return 1. - camera_cloud(pixel).a;
}

// A relief sample on the same body can be nearer than the reference cube.
// The material belongs to the native depth only, never to a different hull.
fn own_receiver(in: FaceVertex, pixel: vec2i, scene: f32) -> bool {
    return scene == in.radiance_depth.w ||
        (scene == textureLoad(native_depth, pixel, 0) && body_slot(pixel) == u32(in.body.x));
}

// Use the same clipped solar faces as the sky point pass. Recover the unjittered
// pixel ray from the body's projected centre and the two camera ray derivatives.
fn solar_transmission(in: FaceVertex, point: bool) -> f32 {
    let star = universe.star;
    if star.w <= 0. { return 1.; }
    let body = universe.lights[u32(in.body.x)].centre_radius;
    let distance = length(body.xyz);
    if length(star.xyz) - 1.732051 * star.w > distance + 1.732051 * body.w { return 1.; }
    let dx = frame.clip_to_render[0].xyz * (2. * frame.viewport.z);
    let dy = frame.clip_to_render[1].xyz * (-2. * frame.viewport.w);
    let offset = in.position.xy - in.body.zw;
    let centre_z = (frame.render_to_clip * vec4f(body.xyz, 1.)).w;
    let ray = body.xyz / centre_z + offset.x * dx + offset.y * dy;
    let direction = normalize(ray);
    let along = dot(star.xyz, direction);
    let radius = 1.732051 * star.w + length(star.xyz) * (length(dx) + length(dy));
    if along <= 0. || length(star.xyz - along * direction) > radius { return 1.; }
    let q = universe.star_rotation;
    let eye = body_unrotate(q, -star.xyz) / star.w;
    let rays = transpose(mat3x3f(body_unrotate(q, dx), body_unrotate(q, dy), body_unrotate(q, ray)));
    let depth = select(in.radiance_depth.w, 0.1 * length(ray) / (distance + 1.732051 * body.w), point);
    var covered = 0.;
    for (var axis = 0u; axis < 3u; axis++) {
        if abs(eye[axis]) <= 1. { continue; }
        let side = sign(eye[axis]);
        let origin = mirror_face_axes(axis, eye);
        let height = side * origin.z - 1.;
        let d = -side * rays[axis];
        let u = origin.x * d + height * rays[(axis + 1u) % 3u];
        let v = origin.y * d + height * rays[(axis + 2u) % 3u];
        let hit = solar_clip_pixel(mat4x3f(d+u, d-u, d+v, d-v));
        if hit.coverage > 0. && 0.1 * dot(d, vec3f(hit.centroid, 1.)) > depth * height * star.w {
            covered += hit.coverage;
        }
    }
    return clamp(1. - covered, 0., 1.);
}
@vertex
fn far_screen(@builtin(vertex_index) vertex: u32) -> FullscreenVertex {
    return FullscreenVertex(fullscreen_position(vertex));
}

// Same integrated 0.6 px PSF and 16 px glare as sky/splat.wgsl. The regular
// point pass already drew T times this flux. Restore only its own receiver's
// missing fraction, under the camera clouds.
fn point_cdf(x: vec2f) -> vec2f {
    let z = x / 0.6;
    let t = 1. / (1. + 0.2316419 * abs(z));
    let p = 0.39894228 * exp(-0.5*z*z) * t *
        (0.31938153 + t*(-0.356563782 + t*(1.781477937 + t*(-1.821255978 + t*1.330274429))));
    return select(p, 1.-p, z >= vec2f(0));
}
fn point_profile(pixel: vec2f, centre: vec2f, flux: vec3f) -> f32 {
    let delta = pixel-centre;
    let glare = 0.08*smoothstep(4.,32.,max(flux.x,max(flux.y,flux.z)));
    var w = 0.;
    if all(abs(floor(pixel)-floor(centre)) <= vec2f(2)) {
        let base = floor(centre)-centre-2.;
        let xy = (point_cdf(delta+0.5)-point_cdf(delta-0.5))/(point_cdf(base+5.)-point_cdf(base));
        w = (1.-glare)*xy.x*xy.y;
    }
    let r2 = dot(delta,delta);
    if glare > 0. && r2 <= 256. { w += glare*0.11959442*pow(1.+r2/4.,-2.5); }
    return w;
}
fn hull_area(ab: vec4f, cd: vec4f, ef: vec4f, origin: vec2f) -> f32 {
    let a = ab.xy-origin;
    let b = ab.zw-origin;
    let c = cd.xy-origin;
    let d = cd.zw-origin;
    let e = ef.xy-origin;
    let f = ef.zw-origin;
    return min(1.,abs(edge_area(a,b)+edge_area(b,c)+edge_area(c,d)+edge_area(d,e)+edge_area(e,f)+edge_area(f,a)));
}
@fragment
fn far_face_fragment(in: FaceVertex) -> @location(0) vec4<f32> {
    return face_light(in, false, false);
}

@fragment
fn far_face_fragment_e5(in: FaceVertex) -> @location(0) vec4<f32> {
    return face_light(in, true, light_frame.features.y != 0u);
}

fn face_light(in: FaceVertex, e5: bool, enabled: bool) -> vec4f {
    if in.body.y == 1. {
        let at = vec2i(in.position.xy);
        let scene = textureLoad(depth_texture,at,0);
        if scene > 0. && !own_receiver(in, at, scene) { discard; }
        let transmit = clamp(textureLoad(resolved,at,0).a,0.,1.);
        let missing = max(0.,face_cloud_t(in.position.xy,e5,enabled)-transmit);
        let flux = in.radiance_depth.rgb;
        let weight = point_profile(in.position.xy, in.body.zw, flux) * missing;
        if weight <= 0. { discard; }
        return vec4f(min(vec3f(60000.), flux * (weight * solar_transmission(in, true))), 0.);
    }
    let area = coverage(in);
    if area <= 0.0 {
        discard;
    }
    let pixel = vec2<i32>(in.position.xy);
    let scene = textureLoad(depth_texture, pixel, 0);
    let cloud_t = face_cloud_t(in.position.xy,e5,enabled);
    var visibility = cloud_t;
    if scene > 0. && in.radiance_depth.w > scene {
        visibility = 1.;
    } else {
        // The product of T_k over the nearer bodies, as far_terrain writes it for the sky.
        // The pixel's terrain is searched also where the receiver depth is empty or this
        // body's own hull: on a jittered silhouette or a TAA ghost of a nearer body the
        // resolved alpha holds that body's terrain where this frame's depth does not, and
        // far_terrain assigns it there for the sky as well (§6.6, L32 (4)).
        let origin = floor(in.position.xy);
        let own = owner(pixel, in.position.xy);
        let self_slot = u32(in.body.x);
        // The instance carries the nominal cube share. Where a farther
        // terrain disc keeps this rim's relief, reduce the cube by the
        // same factor as the terrain pass applied to its handover.
        if e5 && own.depth > 0. && own.slot == self_slot {
            let share = universe.lights[self_slot].far.x;
            if share > 0. { visibility *= hand_over(self_slot,origin).share / share; }
        }
        var skip = self_slot;
        if own.depth > in.radiance_depth.w && own.slot != self_slot {
            let t = clamp(textureLoad(terrain_history,pixel,0).a/max(cloud_t,1e-6),0.,1.);
            visibility *= terrain_transmission(hand_over(own.slot,origin),t);
            skip = own.slot;
        }
        for (var k=0u; k<16u; k++) {
            if k != self_slot && k != skip && footprints.hulls[k].body.z > in.radiance_depth.w {
                visibility *= hull_transmission(k,origin);
            }
        }
    }
    return vec4f(min(in.radiance_depth.rgb * (area * visibility * solar_transmission(in, false)), vec3f(60000.)), 0.);
}

// The body whose terrain far_terrain assigns to a pixel. At a jittered silhouette
// the resolved sample can still contain terrain where the current depth is empty.
// Its neighbouring depth identifies that contribution. A depth of 0 assigns nothing.
// The search runs within reach of terrain that far_terrain hands over, where the
// resolved sample is not open sky (T < 1) and on every pixel near a hull (the rim
// fill). Out of reach no pixel within one pixel holds such terrain, so the search
// could only find terrain that far_terrain leaves as it is (§6.6, L32 (8)).
struct Owner { slot: u32, at: vec2i, depth: f32 }
fn owner(pixel: vec2i, position: vec2f) -> Owner {
    let scene = textureLoad(native_depth,pixel,0);
    if scene > 0. { return Owner(body_slot(pixel),pixel,scene); }
    var found = Owner(0u,pixel,0.);
    let covered = textureLoad(terrain_history,pixel,0).a < 1.;
    if in_reach(position) && (covered || inside(position, footprints.region)) {
        let last = vec2i(textureDimensions(native_depth))-1;
        for (var y=-1; y<=1; y++) {
            for (var x=-1; x<=1; x++) {
                let at = clamp(pixel+vec2i(x,y),vec2i(0),last);
                let z = textureLoad(native_depth,at,0);
                if z > found.depth { found = Owner(body_slot(at),at,z); }
            }
        }
    }
    return found;
}

// The weights with which body k's projected hull replaces its terrain in one pixel
// (§6.6): rim weight, cube share, the hull's exact coverage and that coverage times
// the geometry weight. The rim clips against the sky only. Where the hull of a
// farther body that still shows terrain light lies behind the part of the pixel
// outside k's hull, both weights fall, so k keeps its relief in front of that disc.
struct HandOver { edge: f32, share: f32, area: f32, cover: f32 }
fn hand_over(k: u32, origin: vec2f) -> HandOver {
    let hull = footprints.hulls[k];
    var edge = universe.lights[k].rim.x;
    var share = universe.lights[k].far.x;
    if hull.body.z <= 0. { return HandOver(0.,share,1.,1.); }
    let area = hull_area(hull.ab,hull.cd,hull.ef,origin);
    if area < 1. && (edge > 0. || share > 0.) {
        let distance = length(universe.lights[k].centre_radius.xyz);
        var keep = 1.;
        for (var j=0u; j<16u; j++) {
            let behind = footprints.hulls[j];
            if behind.body.y > 0. && behind.body.z > 0. &&
                length(universe.lights[j].centre_radius.xyz) > distance {
                keep *= 1.-(1.-area)*behind.body.y*hull_area(behind.ab,behind.cd,behind.ef,origin);
            }
        }
        edge *= keep;
        share *= keep;
    }
    return HandOver(edge,share,area,area*hull.body.x);
}

// T_k = (1 - w_k) t_k + w_k (1 - A_k) on a pixel assigned to k, whose terrain
// transmits t there. The sum, not a product: k never hides more than the pixel.
fn terrain_transmission(hand: HandOver, t: f32) -> f32 {
    let w = 1.-(1.-hand.share)*(1.-hand.edge);
    return (1.-w)*t + w*(1.-hand.cover);
}

// T_k on a pixel that is not assigned to k: its terrain transmits everything there.
fn hull_transmission(k: u32, origin: vec2f) -> f32 {
    let hull = footprints.hulls[k];
    if hull.body.w <= 0. || hull.body.z <= 0. { return 1.; }
    return 1.-hull.body.w*hull.body.x*hull_area(hull.ab,hull.cd,hull.ef,origin);
}

// Keep the full terrain radiance in history. Read it once after TAA using the
// current body's share. The alpha is the camera-cloud transmission times T_k of
// the pixel's own body, at every weight, times T_j of every other overlapping hull.
struct SkyReceiver { @location(0) color: vec4f, @builtin(frag_depth) depth: f32 }
@fragment
fn far_terrain(v: FullscreenVertex) -> SkyReceiver {
    let pixel = vec2i(v.position.xy);
    let history = textureLoad(resolved,pixel,0);
    let scene = textureLoad(depth_texture,pixel,0);
    // Out of reach no pixel holds or borders terrain that this pass hands over, and
    // no hull with a weight covers it: it keeps the TAA output.
    if !in_reach(v.position.xy) { return SkyReceiver(history,scene); }
    let own = owner(pixel,v.position.xy);
    var color = history;
    var skip = 16u;
    if own.depth > 0. && (universe.lights[own.slot].far.x > 0. || universe.lights[own.slot].rim.x > 0.) {
        skip = own.slot;
        let hand = hand_over(own.slot,vec2f(pixel));
        // Opaque in the history (t = 0 under any cloud), no cube share, no rim fill and
        // no open part of the hull: the pixel keeps the TAA output and alpha 0, so
        // neither the sky nor the clouds are evaluated.
        let w = 1.-(1.-hand.share)*(1.-hand.edge);
        let unchanged = history.a <= 0. && hand.share <= 0. &&
            !(hand.edge > 0. && abs(hand.area-1.) > 0.001) && (w <= 0. || hand.cover >= 1.);
        if unchanged {
            color = vec4f(history.rgb,0.);
        } else {
            let cloud = camera_cloud(v.position.xy);
            let cloud_t = 1.-cloud.a;
            let t = clamp(history.a/max(cloud_t,1e-6),0.,1.);
            let fill = hand.edge > 0. && abs(hand.area-(1.-t)) > 0.001;
            var surface = history.rgb;
            // The sky behind only for a pixel that hands light over or is filled.
            if fill || hand.share > 0. {
                let direction = normalize(unproject(pixel_ndc(v.position.xy),1.));
                let foreground = mix(sky(direction,false),cloud.rgb,cloud.a)*sky_gain();
                if fill {
                    // History has premultiplied surface light. Restore that local shaded
                    // sample at the actual subpixel coverage of this frame's footprint.
                    var sample_color = history;
                    if 1.-t < 0.25 { sample_color = textureLoad(resolved,own.at,0); }
                    let occupancy = clamp(1.-sample_color.a/max(cloud_t,1e-6),0.,1.);
                    let source = max(vec3f(0.),sample_color.rgb-foreground)/max(occupancy,0.01);
                    surface = mix(history.rgb,foreground + source*hand.area,hand.edge);
                }
                surface = mix(surface,foreground,hand.share);
            }
            color = vec4f(surface,cloud_t*terrain_transmission(hand,t));
        }
    }
    if inside(v.position.xy, footprints.region) {
        for (var j=0u; j<16u; j++) {
            if j != skip { color.a *= hull_transmission(j,vec2f(pixel)); }
        }
    }
    return SkyReceiver(color,scene);
}

// E5's temporal resolve excludes other light slots. A solid neighbour
// already contains the complete surface radiance, including camera air.
// Keep that value bounded at a jittered silhouette. Never divide colour
// by inferred occupancy, which is unstable as a footprint shrinks.
fn e5_rim_weights(hand: HandOver) -> vec3f {
    let terrain = 1. - hand.share;
    let history = terrain * (1. - hand.edge);
    let fill = terrain * hand.edge * hand.cover;
    let background = hand.share + terrain * hand.edge * (1. - hand.cover);
    return vec3f(history, fill, background);
}

fn e5_far_scatter(xy: vec2f, distant: bool) -> vec3f {
    var scatter = vec3f(0.);
    if universe.lights[0].extinction_top.w > 0. {
        let ray = normalize(unproject(pixel_ndc(xy), 1.));
        sample_air(xy * frame.viewport.zw, 0., ray, distant);
        e5_exterior_shell();
        e5_lift_air(e5_eye_floor(),ray,true);
        scatter = receiver.scatter;
    }
    return scatter;
}

@fragment
fn far_terrain_e5(v: FullscreenVertex) -> SkyReceiver {
    let xy = v.position.xy;
    let pixel = vec2i(xy);
    let history = textureLoad(resolved, pixel, 0);
    let scene = textureLoad(depth_texture, pixel, 0);
    if !in_reach(xy) { return SkyReceiver(history, scene); }
    let own = owner(pixel,xy);
    var color = history;
    var skip = 16u;
    if own.depth > 0. && (universe.lights[own.slot].far.x > 0. || universe.lights[own.slot].rim.x > 0.) {
        skip = own.slot;
        let hand = hand_over(own.slot,vec2f(pixel));
        let weights = e5_rim_weights(hand);
        if weights.z > 0. || scene == 0. || history.a > 0. {
            let replace_air = scene > 0. && weights.z > 0.;
            var scatter = vec3f(0.);
            if replace_air { scatter = e5_far_scatter(xy, own.slot > 0u); }
            let cloud = e5_camera_cloud(xy, light_frame.features.y != 0u, scatter);
            let cloud_t = 1. - cloud.a;
            let t = saturate(history.a/max(cloud_t,1e-6));
            var surface = history.rgb;
            if scene == 0. && weights.y > 0. {
                surface = textureLoad(resolved, own.at, 0).rgb;
            }
            var air_light = history.rgb;
            if replace_air { air_light = mix(scatter, cloud.rgb, cloud.a); }
            // The analytic face adds hand.share * hand.cover of the body's
            // radiance in the sky layer. Alpha gives precisely the remainder
            // to the background, including overlapping nearer silhouettes.
            color = vec4f(weights.x * history.rgb + weights.y * surface + weights.z * air_light,
                          cloud_t * terrain_transmission(hand,t));
        }
    }
    if inside(xy, footprints.region) {
        for (var j=0u; j<16u; j++) {
            if j != skip { color.a *= hull_transmission(j,vec2f(pixel)); }
        }
    }
    return SkyReceiver(color,scene);
}

// Give the pixels a hull covers a receiver depth. A nearer point then passes
// §6.4's existing depth test. far_terrain has already written the transmission.
@fragment
fn far_mask(in: FaceVertex) -> SkyReceiver {
    let area = hull_area(in.first,in.second,in.radiance_depth,floor(in.position.xy));
    if area <= 0. { discard; }
    return SkyReceiver(vec4f(0.),in.body.z);
}

// Additive overlaps are bounded by a MIN blend over the same footprint.
@fragment
fn far_face_limit(in: FaceVertex) -> @location(0) vec4<f32> {
    if in.body.y == 0. && coverage(in) <= 0.0 {
        discard;
    }
    return vec4<f32>(vec3<f32>(60000.0), 0.0);
}
