// Universe-only entry points. E4's fragment entries have no group 3.
#include "voxel/lighting.wgsl"
#include "voxel/light_frame.wgsl"
#include "voxel/shadow_sample.wgsl"
#include "atmosphere/lookup.wgsl"

@group(3) @binding(0) var<uniform> light_frame: LightFrame;
@group(3) @binding(1) var contact_mask: texture_2d<f32>;
@group(3) @binding(2) var sky_view: texture_2d<f32>;
@group(3) @binding(3) var air_s: texture_2d<f32>;
@group(3) @binding(4) var air_t: texture_2d<f32>;
@group(3) @binding(5) var<uniform> shadow_frame: ShadowFrame;
@group(3) @binding(6) var cascade_depth: texture_depth_2d_array;
@group(3) @binding(7) var cascade_foliage: texture_2d_array<f32>;
@group(3) @binding(8) var sky_filter: sampler;
@group(3) @binding(9) var gtao_mask: texture_2d<f32>;
@group(3) @binding(10) var<uniform> indirect_frame: ClipmapFrame;
@group(3) @binding(11) var indirect_volume: texture_3d<f32>;
@group(3) @binding(12) var air_table: texture_2d<f32>;

// Irradiance follows the receiver's own altitude and local vertical.
// The lookup is in units of incident flux, before pre-exposure.
fn e5_sky_diffuse(point:vec3f) -> vec3f {
    let surface = universe_near_surface(point);
    let body = universe.lights[0];
    let sine = dot(surface.up,body.sun_angle.xyz);
    let top = body.extinction_top.w;
    var flux = atmosphere_irradiance(air_table,sky_filter,surface.altitude,top,sine)
        * body.solar_rgb.rgb * universe_exact_eclipse(0u,point);
    let moon = dot(surface.up,body.shine_dir.xyz);
    if sine < -0.10452846 && moon > 0. {
        flux += atmosphere_irradiance(air_table,sky_filter,surface.altitude,top,moon) * body.shine_rgb.rgb;
    }
    return (flux * 0.318309886 + vec3f(6e-9)) * universe.exposure_fill.x;
}

// The camera's whole air column lies in front of a distant body. Such
// receivers use the directional sky view, independent of their G-buffer
// depth and of the jittered froxel grid in front of local terrain (§6.4).
fn e5_uses_sky_view(distant: bool, sky_pixel: bool) -> bool {
    return distant || (sky_pixel &&
        universe.exposure_fill.z < 0.5 * universe.lights[0].extinction_top.w);
}

// The aerial pass traces a ray through the centre of full-resolution pixel
// q, not through the continuous UV of the smaller texture. Same integer
// division as cs_aerial, including on an odd-sized render target.
fn e5_air_centre(tile: vec2u, size: vec2u, full: vec2u) -> vec2f {
    let q = ((2u*tile + vec2u(1))*full)/(2u*size);
    return vec2f(q) + 0.5;
}

struct E5AirCell {
    lo: vec2u,
    fraction: vec2f,
}

fn e5_air_cell(xy: vec2f, size: vec2u, full: vec2u) -> E5AirCell {
    let last = size - vec2u(1);
    let stride = light_frame.limb.y;
    if all(size * stride == full) {
        // Uniform spacing. At 2:1 centres are 1.5, 3.5, ... in render pixels.
        let at = clamp((xy - (f32(stride / 2u) + 0.5)) / f32(stride),
                       vec2f(0.), vec2f(last));
        return E5AirCell(vec2u(at), fract(at));
    }

    // Let p = ceil(x - 0.5). Find the last tile i with q(i) < p.
    // (2i+1)*full < 2*p*size iff i*full <= p*size - floor(full/2) - 1.
    // Saturation extends the first/last sample to the screen boundaries.
    let scaled = vec2u(ceil(xy - 0.5)) * size;
    let bias = full / vec2u(2) + vec2u(1);
    let lo = (max(scaled,bias)-bias)/full;
    let a = e5_air_centre(lo,size,full);
    let b = e5_air_centre(min(lo+vec2u(1),last),size,full);
    return E5AirCell(lo, saturate((xy-a)/max(b-a,vec2f(1.))));
}

// Only when no weighted sky tap survives a silhouette. Prefer a nearby
// actual sky ray to the coarse sky-view LUT at orbital nadir. The four
// cardinal candidates cost at most four S reads and one T read in total.
fn e5_air_nearby_sky(xy: vec2f, size: vec2u, full: vec2u, pivot: vec2u) -> bool {
    let offsets = array<vec2i,4>(vec2i(-1,0),vec2i(1,0),vec2i(0,-1),vec2i(0,1));
    var closest = 1e30;
    var best = vec2i(-1);
    var scatter = vec3f(0.);
    for (var k = 0u; k < 4u; k++) {
        let tile = vec2i(pivot) + offsets[k];
        if any(tile < vec2i(0)) || any(tile >= vec2i(size)) { continue; }
        let item = textureLoad(air_s, tile, 0);
        if item.a != 0. { continue; }
        let d = e5_air_centre(vec2u(tile),size,full) - xy;
        let d2 = dot(d,d);
        if d2 < closest {
            closest = d2;
            best = tile;
            scatter = item.rgb;
        }
    }
    if best.x < 0 { return false; }
    receiver.scatter = scatter;
    receiver.transmission = saturate(textureLoad(air_t, best, 0).rgb);
    return true;
}

struct E5SurfaceAir {
    scatter: vec3f,
    transmission: vec3f,
    cloud_front: f32,
}

// No surviving bilinear sample on a thin receiver. Prefer another ray
// through the same depth band. A one-pixel wire or leaf can miss that too.
// In that case recover the actual finite column and bound its scatter by
// the directional sky radiance. No froxel density survives this fallback.
fn e5_surface_air(xy: vec2f, size: vec2u, full: vec2u, pivot: vec2u,
                  ray: vec3f, distance_km: f32) -> E5SurfaceAir {
    let offsets = array<vec2i,4>(vec2i(-1,0),vec2i(1,0),vec2i(0,-1),vec2i(0,1));
    var closest = 1e30;
    var best = vec2i(-1);
    var scatter = vec3f(0.);
    for (var k = 0u; k < 4u; k++) {
        let tile = vec2i(pivot) + offsets[k];
        if any(tile < vec2i(0)) || any(tile >= vec2i(size)) { continue; }
        let item = textureLoad(air_s, tile, 0);
        if item.a <= 0. || abs(item.a-distance_km) > max(0.001,0.1*distance_km) { continue; }
        let d = e5_air_centre(vec2u(tile),size,full) - xy;
        let d2 = dot(d,d);
        if d2 < closest {
            closest = d2;
            best = tile;
            scatter = item.rgb;
        }
    }
    if best.x >= 0 {
        return E5SurfaceAir(scatter,saturate(textureLoad(air_t,best,0).rgb),receiver.local_layer);
    }
    let trans = e5_surface_transmission(ray,1000.*distance_km,receiver.local_layer);
    let uv = atmosphere_sky_uv(ray, universe.air.up_column.xyz);
    let sky_value = textureSampleLevel(sky_view,sky_filter,uv,0.);
    let loss = 1.-dot(trans,vec3f(0.2126,0.7152,0.0722));
    let fraction = saturate(loss/max(1e-5,1.-sky_value.a));
    return E5SurfaceAir(sky_value.rgb*fraction,trans,0.);
}

fn e5_exterior_shell() {
    // Retire the exterior shell continuously before even an approaching
    // observer enters N (25 radii, 27.5 on departure). A resolved ground
    // hit already has L17's own blend. Preserve S and 1-T as a pair.
    let radius = universe.lights[0].centre_radius.w;
    if radius > 0. {
        let share = 1. - smoothstep(20.*radius, 25.*radius, universe.exposure_fill.z);
        receiver.scatter *= share;
        receiver.transmission = mix(vec3f(1.),receiver.transmission,share);
    }
}

// Reject samples on the wrong side of a silhouette. The distance in the
// alpha channel is zero on the sky and otherwise in kilometres.
fn sample_air(uv: vec2f, distance_km: f32, ray: vec3f, distant: bool) {
    let sky_pixel = distance_km == 0.;
    if e5_uses_sky_view(distant,sky_pixel) {
        let view_uv = atmosphere_sky_uv(ray, universe.air.up_column.xyz);
        let sky_value = textureSampleLevel(sky_view, sky_filter, view_uv, 0.);
        receiver.scatter = sky_value.rgb;
        receiver.transmission = vec3f(sky_value.a);
        return;
    }
    let size = textureDimensions(air_s);
    let full = light_frame.sizes.xy;
    let xy = clamp(uv * vec2f(full), vec2f(0.5), vec2f(full)-0.5);
    // Surface receivers are at render pixel centres. At 1:1 the writer
    // queried exactly this depth. The far-terrain sky can be off-centre.
    if !sky_pixel && all(size == full) {
        let q = vec2i(xy);
        let item = textureLoad(air_s, q, 0);
        if item.a > 0. {
            receiver.scatter = item.rgb;
            receiver.transmission = saturate(textureLoad(air_t, q, 0).rgb);
            return;
        }
    }
    let cell = e5_air_cell(xy, size, full);
    let f = cell.fraction;
    var s = vec3f(0.);
    var t = vec3f(0.);
    var sum = 0.;
    for (var k = 0u; k < 4u; k++) {
        let step = vec2u(k & 1u, k >> 1u);
        let q = vec2i(min(cell.lo + step, size - vec2u(1)));
        let item = textureLoad(air_s, q, 0);
        if (item.a == 0.) != sky_pixel { continue; }
        let bilinear = select(1. - f, f, step == vec2u(1));
        let difference = abs(item.a - distance_km) / max(0.001, distance_km * 0.1);
        let weight = bilinear.x * bilinear.y / (1. + difference * difference);
        sum += weight;
        s += weight * item.rgb;
        t += weight * textureLoad(air_t, q, 0).rgb;
    }
    if sum > 1e-6 {
        receiver.scatter = s / sum;
        receiver.transmission = saturate(t / sum);
    } else if sky_pixel {
        let nearest = min(cell.lo + vec2u(f + 0.5), size - vec2u(1));
        if e5_air_nearby_sky(xy, size, full, nearest) { return; }
        let view_uv = atmosphere_sky_uv(ray, universe.air.up_column.xyz);
        let sky_value = textureSampleLevel(sky_view, sky_filter, view_uv, 0.);
        receiver.scatter = sky_value.rgb;
        receiver.transmission = vec3f(sky_value.a);
    } else {
        let nearest = min(cell.lo + vec2u(f + 0.5), size - vec2u(1));
        let local = e5_surface_air(xy,size,full,nearest,ray,distance_km);
        receiver.scatter = local.scatter;
        receiver.transmission = local.transmission;
        receiver.local_layer = local.cloud_front;
    }
}

// LICHT §10 C10. In half-edge units, a visible reference face is
// approached from a positive height on either side of the cube.
fn e5_face_height(side: f32, eye: f32) -> f32 {
    return side * eye - 1.;
}

// The two reference coverage bands can overlap. Use the stronger one
// without switching off the terrain correction at its very first pixel.
fn e5_sliver_share(prefilter: f32, cube: f32, rim: f32) -> f32 {
    return prefilter * (1. - max(cube, rim));
}

// Only the lit, collapsing side. A resolved front retains its terrain shading.
fn e5_orbital_footprint(slot: u32, point: vec3f, xy: vec2f) -> vec3f {
    let light = universe.lights[slot];
    let radius = light.centre_radius.w;
    let share = e5_sliver_share(light.far.y, light.far.x, light.rim.x);
    if share <= 0. || radius <= 0. {
        return vec3f(0.);
    }
    let q = light.rotation;
    let local = body_unrotate(q, point - light.centre_radius.xyz);
    let extent = abs(local);
    var axis = select(0u, 1u, extent.y > extent.x);
    if extent.z > max(extent.x, extent.y) { axis = 2u; }
    let side = sign(local[axis]);
    if body_unrotate(q, light.sun_angle.xyz)[axis] * side <= 0. { return vec3f(0.); }
    let eye = body_unrotate(q, -light.centre_radius.xyz) / radius;
    let origin = mirror_face_axes(axis, eye);
    let height = e5_face_height(side, origin.z);
    // foreshortened angular width at the centre of this face times focal
    // length, in render pixels. The one-pixel transition avoids a hard cut.
    let r2 = dot(origin.xy, origin.xy) + height * height;
    let width = 2. * frame.raster.z * abs(height) / max(r2, 1e-8);
    if width >= 2. { return vec3f(0.); }
    let strength = share * (1. - smoothstep(1., 2., width));
    let live = f32(light_frame.frame.w != 0u);
    if height <= 0. { return vec3f(0., strength, live); }

    // Undo the raster jitter before clipping the displayed pixel. The
    // homogeneous face coordinates u/d, v/d give four linear half-planes
    // over the pixel, including at a corner or a nearly edge-on face.
    let ndc = pixel_ndc(xy) + vec2f(frame.sky_zenith.w, frame.sky_horizon.w);
    let ray = body_unrotate(q, (frame.clip_to_render * vec4f(ndc, 0., 1.)).xyz);
    let dx = body_unrotate(q, frame.clip_to_render[0].xyz) * (2. * frame.viewport.z);
    let dy = body_unrotate(q, frame.clip_to_render[1].xyz) * (-2. * frame.viewport.w);
    let rays = transpose(mat3x3f(dx, dy, ray));
    let d = -side * rays[axis];
    let u = origin.x * d + height * rays[(axis + 1u) % 3u];
    let v = origin.y * d + height * rays[(axis + 2u) % 3u];
    let area = solar_clip_pixel(mat4x3f(d+u, d-u, d+v, d-v)).coverage;
    return vec3f(saturate(area), strength, live);
}

// A secondary diffuse return does not need another PCSS blocker search.
// Compare the four nearest caster depths on the donor's own receiver plane
// before bilinear filtering. Keep the primary pass's bias, reversed Z,
// partial transmission of leaves and open samples beyond the cascade.
fn e5_donor_shadow(c: ShadowCascade, layer: u32, point: vec3f, normal: vec3f, through: f32) -> f32 {
    let texel = c.metrics.z;
    let clip = c.matrix * vec4f(point + normal * texel, 1.);
    let uv = clip.xy * vec2f(0.5,-0.5) + vec2f(0.5);
    if any(uv < vec2f(0.)) || any(uv >= vec2f(1.)) || clip.z < 0. || clip.z > 1. {
        return 1.;
    }
    let size = vec2f(textureDimensions(cascade_depth));
    let centre = uv * size;
    let base = vec2i(floor(centre - 0.5));
    let f = fract(centre - 0.5);
    let depth_ref = clip.z + 0.35 * texel / c.metrics.w;
    let gradient = e5_receiver_gradient(c, normal, size);
    var visibility = 1.;
    for (var i = 0u; i < 4u; i++) {
        let offset = vec2i(vec2u(i & 1u, i >> 1u));
        let q = base + offset;
        if any(q < vec2i(0)) || any(q >= vec2i(size)) { continue; }
        let d = textureLoad(cascade_depth, q, i32(layer), 0);
        if d > e5_receiver_depth(depth_ref, gradient, centre, q) {
            let leaf = textureLoad(cascade_foliage, q, i32(layer), 0).r > 0.5;
            let weight = select(vec2f(1.) - f, f, offset != vec2i(0));
            visibility -= weight.x * weight.y * select(1., 1. - through, leaf);
        }
    }
    return saturate(visibility);
}

fn e5_donor_visibility(point: vec3f, normal: vec3f, depth: f32, up: vec3f, far_sun: f32) -> f32 {
    let layer = e5_shadow_layer(shadow_frame, depth);
    if layer >= shadow_frame.control.x { return far_sun; }
    let through = e5_foliage_visibility(dot(shadow_frame.source.xyz, up));
    let c = shadow_frame.layers[layer];
    let current = e5_donor_shadow(c, layer, point, normal, through);
    let weight = smoothstep(mix(c.metrics.x, c.metrics.y, 0.9), c.metrics.y, depth);
    if weight == 0. { return current; }
    var next = far_sun;
    if layer + 1u < shadow_frame.control.x {
        next = e5_donor_shadow(shadow_frame.layers[layer + 1u], layer + 1u, point, normal, through);
    }
    return mix(current, next, weight);
}

// A plane at height h below a receiver cuts the four-metre neighbourhood
// in a disk of radius sqrt(16-h*h). Integrate cos(theta)/pi over the
// directions it covers. A wall sees half that disk, a leaf looking down
// sees the whole disk. Never divide by h, even at an exact cell boundary.
fn e5_floor_factor(height: f32, underside: bool) -> f32 {
    if height <= 0. || height >= 4. { return 0.; }
    let s = height * 0.25;
    let disk = max(0., 1. - s*s);
    if underside { return disk; }
    return max(0., (acos(s) - s*sqrt(disk)) / PI);
}

// All positions are relative to the camera. The two patches must face
// each other and be visible from the eye. A projected tap can miss by
// metres near the horizon: allow half an L0 cell, on the intended plane.
fn e5_floor_match(point: vec3f, normal: vec3f, up: vec3f, aim: vec3f,
                  ground: vec3f, ground_n: vec3f) -> bool {
    let delta = ground - point;
    let miss = ground - aim;
    return dot(normal, -point) > 0. && dot(ground_n, -ground) > 0.
        && dot(ground_n, up) > 0.8 && dot(delta, up) < 0.
        && dot(delta, normal) > 0.01 && dot(delta, ground_n) < 0.
        && dot(delta, delta) < 16. && dot(miss, miss) <= 0.25
        && abs(dot(miss, up)) <= 0.05;
}

// Sample a local floor for a wall, trunk or leaf underside. Geometry
// chooses one donor before evaluating any reflectance or shadow. A
// missing floor, including a screen-space miss, returns no energy.
fn e5_ground_return(point: vec3f, normal: vec3f, depth: f32, pixel: vec2i, leaf: bool) -> vec4f {
    if depth >= 64. || universe.header.w != 0u || !cube_body() { return vec4f(0.); }
    let up = cube_up(point);
    let tilt = dot(normal, up);
    let underside = leaf && tilt < -0.8;
    // A downward-facing leaf never normalises a zero tangent.
    var side = vec3f(0.);
    if !underside {
        if abs(tilt) > 0.5 { return vec4f(0.); }
        let tangent = normal - up*tilt;
        side = tangent * inverseSqrt(max(1e-8, dot(tangent, tangent)));
    }
    let own = fade_code_of(textureLoad(albedo_texture, pixel, 0).a);
    if own == 0u { return vec4f(0.); }
    // Integer grid offsets cancel on all six faces. On a tall trunk
    // the first plane may be metres above any visible floor.
    let height = fract(dot(frame.body.xyz + point, up));
    let first = point + side - up*height;
    let base = frame.render_to_clip * vec4f(first, 1.);
    let stride = frame.render_to_clip * vec4f(up, 0.);
    var ground = vec3f(0.);
    var ground_n = vec3f(0.);
    var material = vec4f(0.);
    var reflectance = vec3f(0.);
    var range = 0.;
    var border = 0.;
    var donor = pixel;
    for (var k = 0u; k < 4u; k++) {
        if height + f32(k) <= 0. { continue; }
        let aim = first - up*f32(k);
        let clip = base - stride*f32(k);
        // Reject behind-eye projections and a footprint crossing the
        // floor horizon (half a pixel diagonal). No tangent-plane divide.
        if clip.w <= frame.light.w ||
            dot(-aim, up)*frame.raster.z <= 0.70710678*clip.w { continue; }
        let uv = clip.xy / clip.w * vec2f(0.5,-0.5) + vec2f(0.5);
        let edge = min(uv, 1.-uv) * frame.viewport.xy;
        if any(edge <= vec2f(0.)) { continue; }
        let q = vec2i(uv * frame.viewport.xy);
        let z = textureLoad(depth_texture, q, 0);
        // Bound reversed depth before unprojection. Even a very distant
        // silhouette in the right direction cannot represent this patch.
        if z <= 0. || z*(depth + 4.) < frame.light.w || z*(depth - 4.) > frame.light.w {
            continue;
        }
        let packed = textureLoad(normal_texture, q, 0);
        // Only ordinary terrain. Exclude both kinds of LOD seam.
        if packed.w >= 0.25 { continue; }
        let n = octahedral_decode(packed.xy);
        let hit = unproject(pixel_ndc(vec2f(q)+0.5), z);
        if !e5_floor_match(point, normal, up, aim, hit, n) { continue; }
        let surface = textureLoad(material_texture, q, 0);
        let code = u32(round(surface.b*255.));
        if (code & 15u) != (code >> 4u) { continue; }
        let albedo = textureLoad(albedo_texture, q, 0);
        let other = fade_code_of(albedo.a);
        if other == 0u || (fade_code_fading(own) && fade_code_fading(other)
            && fade_code_parent(other) != fade_code_parent(own)) { continue; }
        donor = q;
        ground = hit;
        ground_n = n;
        material = surface;
        reflectance = albedo.rgb;
        range = frame.light.w/z;
        border = min(edge.x, edge.y);
        break;
    }
    if range <= 0. { return vec4f(0.); }
    // A conservative midpoint test rejects a visible obstruction between
    // the two surfaces. At subpixel separations only the endpoints exist.
    let mid = frame.render_to_clip * vec4f(0.5*(point+ground), 1.);
    if mid.w <= frame.light.w { return vec4f(0.); }
    let mid_uv = mid.xy / mid.w * vec2f(0.5,-0.5) + vec2f(0.5);
    if any(mid_uv < vec2f(0.)) || any(mid_uv >= vec2f(1.)) { return vec4f(0.); }
    let q_mid = vec2i(mid_uv * frame.viewport.xy);
    if any(q_mid != pixel) && any(q_mid != donor) {
        let blocker = textureLoad(depth_texture, q_mid, 0);
        if blocker * (mid.w - 0.05) > frame.light.w && !fade_foreign(own, q_mid) {
            return vec4f(0.);
        }
    }
    let share = e5_floor_factor(dot(point-ground, up), underside)
        * (1.-smoothstep(48.,64.,depth)) * smoothstep(0.,8.,border);
    if share <= 0. { return vec4f(0.); }
    var visibility = e5_donor_visibility(ground, ground_n, range, up, sun_openness(material.w));
    if receiver.moonlit {
        // Use the floor's own material. Never transfer the wall's grass
        // response to a patch of bare soil, or a wall's shadow to its floor.
        let moon = universe.lights[0].shine_dir.xyz;
        let grass = abs(material_translucency(material.b) - 0.6) < 0.1;
        visibility *= select(max(dot(ground_n, moon), 0.),
            e5_grass_cosine(ground_n, up, moon, 0.), grass);
    }
    return vec4f(reflectance * share, visibility);
}

fn e5_receiver(v: UniverseLightingVertex) -> u32 {
    let xy = v.position.xy;
    let p = vec2i(xy);
    let z = textureLoad(depth_texture, p, 0);
    let point = unproject(pixel_ndc(xy), select(1., z, z > 0.));
    let ray = normalize(point);
    let air_top = universe.lights[0].extinction_top.w;
    receiver.enabled = true;
    receiver.emission = bitcast<f32>(light_frame.limb.z);
    receiver.air = air_top > 0. && universe.header.w == 0u;
    receiver.clouds = light_frame.features.y != 0u && universe.header.w == 0u;
    receiver.local_layer = e5_cloud_front(z<=0.,light_frame.volume.z,
        universe.exposure_fill.z,select(0.,air_top,receiver.air));
    receiver.transmission = vec3f(1.);
    receiver.visibility = 1.;
    receiver.ray_light = vec4f(0.,0.,0.,-1.);
    receiver.gtao = 1.;
    receiver.indirect = vec4f(0., 0., 0., 1.);
    var distant = false;
    var leaf = false;
    var far_sun = 1.;
    if z > 0. {
        let surface = textureLoad(material_texture, p, 0);
        let material = u32(round(surface.b * 255.));
        leaf = material_translucency(surface.b) > 0.9;
        far_sun = sun_openness(select(surface.w, 1., surface.w < 0.25));
        let slot = (material & 15u) ^ (material >> 4u);
        distant = slot != 0u;
        if universe.header.w == 0u {
            e5_terminator = e5_orbital_footprint(slot, point, xy);
        }
    }
    if receiver.air {
        sample_air(xy * frame.viewport.zw, select(0., length(point) * 0.001, z > 0.), ray, distant);
        if distant || z <= 0. { e5_exterior_shell(); }
    }
    var layer = shadow_frame.control.x;
    if z > 0. {
        let view_depth = frame.light.w / z;
        if !distant {
            if receiver.air {
                receiver.sky_diffuse = e5_sky_diffuse(point);
            } else {
                receiver.sky_diffuse = vec3f(6e-9 * universe.exposure_fill.x);
            }
            let geometry = textureLoad(normal_texture, p, 0);
            let normal = octahedral_decode(geometry.xy);
            if light_frame.ambient.w > 0u {
                receiver.indirect = e5_clipmap_sample(indirect_frame, indirect_volume, point, normal);
            }
            let query_range = bitcast<f32>(light_frame.limb.w);
            if query_range > 0. && length(point) <= query_range {
                // Queries replace the two screen-space masks in this layout.
                // Zero sample weight means the sparse pattern missed this pixel.
                let dims = textureDimensions(contact_mask);
                let q = vec2i(min(vec2u(xy * frame.viewport.zw * vec2f(dims)),dims-1u));
                let shadow = textureLoad(contact_mask,q,0);
                if shadow.a > 0. {
                    receiver.traced = true;
                    receiver.ray_shadow = saturate(shadow.rg);
                    receiver.moonlit = dot(frame.sun_direction.xyz, frame.up.xyz) < -0.10452846
                        && any(universe.lights[0].shine_rgb.rgb > vec3f(0.));
                    receiver.visibility = select(receiver.ray_shadow.x, receiver.ray_shadow.y, receiver.moonlit);
                }
                receiver.ray_light = textureLoad(gtao_mask,q,0);
                if receiver.ray_light.a >= 0. {
                    receiver.indirect = vec4f(0.,0.,0.,receiver.ray_light.a);
                }
            }
            if light_frame.ambient.y > 0u && view_depth <= 240. {
                receiver.gtao = e5_gtao_visibility(gtao_mask, depth_texture, vec2u(p), light_frame.ambient.z);
            }
            if light_frame.shadows.x > 0u && !receiver.traced {
                // The selected light also owns the canopy beyond the last
                // split. A moonlit wood must not revert to full moon at it.
                layer = e5_shadow_layer(shadow_frame, view_depth);
                receiver.moonlit = dot(shadow_frame.source.xyz, frame.sun_direction.xyz) < 0.999;
                // Cutouts are double sided. The G-buffer normal faces the
                // eye. Bias towards the incident light for backlit leaves
                // so their own projected plane cannot be an extra caster.
                let backlit = leaf && dot(normal, shadow_frame.source.xyz) < 0.;
                let bias_normal = select(normal, -normal, backlit);
                let result = e5_shadow_visibility(shadow_frame, cascade_depth, cascade_foliage,
                    point, bias_normal, view_depth, vec2u(p), light_frame.frame.x, frame.up.xyz, layer, far_sun);
                receiver.visibility = result.x;
                receiver.far_canopy = result.y;
                // A synthetic LOD skirt has no physical wall-to-floor coupling.
                if abs(geometry.w - 0.5) >= 0.25 {
                    receiver.ground_return = e5_ground_return(point, normal, view_depth, p, leaf);
                }
            }
            if light_frame.ambient.x > 0u && view_depth <= light_frame.ranges.y {
                receiver.visibility = min(receiver.visibility, e5_contact_visibility(contact_mask, vec2u(p)));
            }
        }
    }
    return layer;
}

fn shade_e5(v: UniverseLightingVertex) -> vec4f {
    let layer = e5_receiver(v);
    if light_frame.frame.z != 0u {
        let probe = LightDebugSample(receiver.visibility, receiver.indirect.a, receiver.gtao,
            layer, receiver.indirect.rgb, receiver.transmission);
        return vec4f(e5_debug_colour(light_frame, probe, vec3f(0.)), 0.);
    }
    universe_mirror = v.mirror;
    return shade_voxel(LightingVertex(v.position, v.face_axis, v.face_curve), sky_view);
}

// Offscreen inspection reads the same receiver, without applying tonemapping,
// bloom, temporal accumulation or colour grading to the visibility sample.
#include "voxel/foreground.wgsl"
@group(2) @binding(1) var resolved_hdr: texture_2d<f32>;

// Spare bits of word 3, paired with Inspection::unpack. Halton jitter moves
// the centre by at most one texel. The foreground search adds at most one
// more. Each signed offset therefore fits in three biased bits (21..26).
// The first eight fragments each carry one marked nibble (27, 28..31)
// of the very same f32 read by the exposure pass. Quantising to a byte would
// put 0.0495 and 0.0505 on the same side of the cave's 0.05 threshold.
fn e5_inspection_bits(output_px: vec2u, delta: vec2i) -> u32 {
    let d = vec2u(delta + vec2i(2));
    var bits = (d.x << 21u) | (d.y << 24u);
    let index = output_px.y * light_frame.sizes.z + output_px.x;
    if index < 8u {
        let eye = e5_eye_visibility(indirect_frame,indirect_volume);
        let nibble = (bitcast<u32>(eye) >> (4u * index)) & 15u;
        bits |= (1u << 27u) | (nibble << 28u);
    }
    return bits;
}

@fragment
fn fs_e5_inspect(v: UniverseLightingVertex) -> @location(0) vec4u {
    let output_px = vec2i(v.position.xy);
    var at = v;
    let full = light_frame.sizes.xy;
    let size = light_frame.sizes.zw;
    var pixel = output_px;
    var delta = vec2i(0);
    // The pipeline is chosen by the scale ratio. Ceil rounding can still
    // yield identical dimensions in the scaled pass (e.g. 0.9999 at 1080p).
    if light_frame.ranges.z != 1.0 {
        let jitter = vec2f(frame.sky_zenith.w, frame.sky_horizon.w);
        let source = e5_render_source(v.position.xy / vec2f(size), frame.viewport.xy, jitter);
        pixel = foreground(source, frame.viewport.xy / vec2f(size), depth_texture);
        let centre = ((2u*vec2u(output_px)+vec2u(1))*full)/(2u*size);
        delta = pixel - vec2i(centre);
    }
    at.position = vec4f(vec2f(pixel)+0.5,v.position.zw);
    _ = e5_receiver(at);
    let z = textureLoad(depth_texture, vec2i(pixel), 0);
    let metres = select(0.,frame.light.w / max(z,1e-30),z > 0.);
    let geometry = textureLoad(normal_texture, vec2i(pixel), 0);
    let normal = geometry.xy;
    let packed = u32(round(textureLoad(material_texture, vec2i(pixel), 0).b * 255.));
    let slot = (packed & 15u) ^ (packed >> 4u);
    let visibility = u32(round(saturate(receiver.visibility)*65535.));
    let light = textureLoad(resolved_hdr,output_px,0).rgb;
    return vec4u(bitcast<u32>(metres), pack4x8unorm(vec4f(normal,0.,0.)) | (visibility<<16u),
        pack2x16float(light.rg),pack2x16float(vec2f(light.b,0.)) | (slot<<16u)
        | select(0u, 1u<<20u, geometry.w < 0.25 && z > 0.)
        | e5_inspection_bits(vec2u(output_px), delta));
}

@fragment
fn fs_e5(v: UniverseLightingVertex) -> @location(0) vec4f {
    return shade_e5(v);
}

@fragment
fn fs_e5_eclipse(v: UniverseLightingVertex) -> @location(0) vec4f {
    let depth = textureLoad(depth_texture, vec2i(v.position.xy), 0);
    if depth > 0. { resolve_eclipse(v.position.xy, depth); }
    return shade_e5(v);
}
