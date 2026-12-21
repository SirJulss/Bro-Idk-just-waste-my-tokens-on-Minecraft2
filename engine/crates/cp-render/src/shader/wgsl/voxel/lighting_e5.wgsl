// Universe-only entry points. E4's fragment entries have no group 3.
#include "voxel/lighting.wgsl"
#include "voxel/light_frame.wgsl"
#include "voxel/shadow_sample.wgsl"
#include "atmosphere/lookup.wgsl"
#include "universe/orbit.wgsl"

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
@group(3) @binding(13) var cloud_mirror: texture_2d<f32>;
// For gathers from the shadow maps, whose texels are never interpolated before the comparison.
@group(3) @binding(14) var texel_sampler: sampler;
@group(3) @binding(15) var diffuse_output: texture_storage_2d<rgba16float, write>;

// What a dark-adapted eye makes of the light that is too weak for the exposure. Pre-exposed
// levels of live frames, zero at a fixed exposure: x the air, y the ground, z the share of the
// sunlight that lit ground returns into a shadow, w the depth of a total eclipse.
fn e5_eye_floor() -> vec4f {
    return vec4f(universe.lights[4].shadow.inner_slab.w,universe.lights[5].shadow.inner_slab.w,
                 universe.lights[6].shadow.inner_slab.w,universe.lights[7].shadow.inner_slab.w);
}

// The lower bound of the air's light in a direction: the blue-grey of night vision, and in a
// total eclipse the sunlit air around the shadow, gold along the whole horizon and violet above.
fn e5_air_floor(floors: vec4f, sine: f32) -> vec3f {
    let night = floors.x*vec3f(0.686,1.003,1.901);
    if floors.w <= 0. { return night; }
    let low = exp(-5.*max(sine,0.));
    return night + floors.w*mix(vec3f(0.02,0.018,0.06),vec3f(1.5,0.62,0.2),low);
}

fn e5_at_least(light: vec3f, least: vec3f) -> vec3f {
    let a = light*light;
    let b = least*least;
    return sqrt(sqrt(a*a + b*b));
}

// The air in front of a receiver shows at least that light, in proportion to what the air hides.
// A brighter sky keeps its light and colour (the fourth powers), so the day does not change.
fn e5_lift_air(floors: vec4f, ray: vec3f, sky: bool) {
    if floors.x + floors.w <= 0. { return; }
    var share = saturate(1. - dot(receiver.transmission,vec3f(1./3.)));
    if sky { share = 1.-exp(-6.*share); }
    let least = e5_air_floor(floors,dot(ray,universe.air.up_column.xyz))*share;
    receiver.scatter = e5_at_least(receiver.scatter,least);
    // The layer hides the stars but not all of that light: its own glow is as faint.
    if sky && receiver.cloud.a < 1. {
        let cover = 0.7*(1.-receiver.cloud.a);
        receiver.cloud = vec4f(e5_at_least(receiver.cloud.rgb,cover*least),receiver.cloud.a);
    }
}

// The sun's corona around the moon that covers it, in display light, and how dark the moon
// stands before it. `depth` is the depth of a total eclipse (e5_eye_floor, w).
fn e5_corona(depth: f32, ray: vec3f) -> vec3f {
    let sun = universe.lights[0].sun_angle;
    let away = length(ray - sun.xyz);
    // Streamers: a few broad rays, as calm as the real ones.
    let side = normalize(cross(sun.xyz, vec3f(0.36, 0.48, 0.8)));
    let turn = atan2(dot(ray, cross(sun.xyz, side)), dot(ray, side));
    let rays = 1. + 0.35 * sin(3. * turn + 0.7) * sin(5. * turn + 2.1);
    let reach = 2.2 * sun.w;
    let near = max(away / reach, 0.8);
    let glow = exp(-1.7 * (near - 0.8) / rays) + 0.06 * exp(-0.35 * near);
    return depth * depth * 1.1 * glow * vec3f(1., 0.95, 0.88);
}

// The ground shows at least the eye's floor. It is added only as far as the light falls short.
fn e5_lift_ground(floors: vec4f, light: vec3f) -> vec3f {
    let least = floors.y*vec3f(0.75,0.95,1.35) + floors.w*vec3f(0.11,0.075,0.05);
    let y = vec3f(0.2126,0.7152,0.0722);
    return light + least*saturate(1.-dot(light,y)/max(dot(least,y),1e-9));
}

// The simple draw already classified this exact point before e5_receiver.
// Half-resolution compute and the full draw still use the rounded surface.
fn e5_receiver_surface(point: vec3f) -> BodySurface {
    if simple_surface { return flat_receiver; }
    return universe_near_surface(point);
}

// Irradiance follows the receiver's own altitude and local vertical.
// The lookup is in units of incident flux, before pre-exposure.
fn e5_sky_diffuse(point:vec3f) -> vec3f {
    let surface = e5_receiver_surface(point);
    let sine = dot(surface.up,universe.lights[0].sun_angle.xyz);
    let top = universe.lights[0].extinction_top.w;
    var clear = vec3f(0.);
    if e5_face_width() <= 0. || e5_single_face(surface.local) {
        clear = atmosphere_irradiance(air_table,sky_filter,surface.altitude,top,sine)
            * e5_single_look(surface.local,surface.up).fill;
    } else {
        // The light of the sky over both sides of an edge, as in the air (air_faces).
        let weights = e5_face_weights(surface.local);
        let most = max(weights.x,max(weights.y,weights.z));
        let between = smoothstep(0.,0.2,1.-most);
        let sun = select(e5_sun_local(),-e5_sun_local(),surface.local < vec3f(0.));
        let dark = e5_dark_sine();
        for (var i = 0u; i < 3u; i++) {
            if weights[i] <= 0. { continue; }
            let height = select(sun[i],mix(sine,sun[i],between),weights[i] >= most);
            if height <= dark { continue; }
            // Seen from far over the night side this light keeps the level it shows at the edge.
            let spill = mix(1.,universe.lights[i].shadow.inner_slab.w,select(1.,between,weights[i] >= most));
            clear += (weights[i]*spill)*atmosphere_irradiance(air_table,sky_filter,surface.altitude,top,height);
        }
        if any(clear > vec3f(0.)) { clear *= e5_look(weights,e5_other_side(surface.local)).fill; }
    }
    if e5_face_width() > 0. {
        // After sunset the colours of the land go before its light does: a meadow under a violet
        // sky is no bright green.
        let after = (1. - smoothstep(-0.05,0.06,sine)) * smoothstep(-0.3,-0.12,sine);
        clear *= mix(vec3f(1.),vec3f(0.68,0.44,0.74),after);
    }
    var flux = clear * universe.lights[0].solar_rgb.rgb * universe_exact_eclipse(0u,point);
    let moon = dot(surface.up,universe.lights[0].shine_dir.xyz);
    if sine < -0.10452846 && moon > 0. {
        flux += atmosphere_irradiance(air_table,sky_filter,surface.altitude,top,moon) * universe.lights[0].shine_rgb.rgb;
    }
    // The night ground's own level while an edge to the day holds the exposure down, zero else.
    let night = universe.lights[3].shadow.inner_slab.w;
    return (flux * 0.318309886 + vec3f(6e-9)) * universe.exposure_fill.x + night*vec3f(0.75,0.95,1.35);
}

// What e5_cloud_shadow takes from the beam does not vanish. A thin layer scatters it forwards
// and back, about half each way, in its own colour. E_sky holds the clear air only, so without
// this part the shade under a bright broken sky had no light but the blue between the clouds, and
// none at all under the ash of an airless body. The mean cover stands for the whole sky, which
// keeps the light steady while the eye moves. x to z: share of the sun's irradiance.
fn e5_cloud_fill(altitude: f32) -> vec3f {
    let layer = e5_cloud_layer();
    let below = 1. - smoothstep(layer.x, max(layer.y, layer.x + 1.), altitude);
    var tint = saturate(bitcast<vec3f>(universe.reserved_tail[1].xyz));
    // Ash over an airless body: what it passes on is all the light its ground has.
    if e5_weather_code(0u) != 0u && universe.lights[0].extinction_top.w <= 0. { tint = mix(tint, sqrt(tint), 0.3); }
    return tint
        * (0.5 * 0.75 * saturate(layer.z) * below * e5_cloud_fade());
}

// The camera's whole air column lies in front of a distant body. Such
// receivers use the directional sky view, independent of their G-buffer
// depth and of the jittered froxel grid in front of local terrain (§6.4).
fn e5_uses_sky_view(distant: bool, sky_pixel: bool) -> bool {
    return distant || (sky_pixel &&
        universe.exposure_fill.z < 0.5 * universe.lights[0].extinction_top.w);
}

// The aerial pass traces a ray through the centre of a full-resolution pixel,
// not through the continuous UV of the smaller texture.
fn e5_air_centre(tile: vec2u, size: vec2u, full: vec2u) -> vec2f {
    return vec2f(atmosphere_traced(tile, size, full)) + 0.5;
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

    if all(atmosphere_paired(size, full)) {
        // As above, but the last texel of an odd side follows its neighbour by one pixel.
        let lo = vec2u(clamp(0.5 * (xy - 1.5), vec2f(0.), vec2f(last)));
        let a = e5_air_centre(lo,size,full);
        let b = e5_air_centre(min(lo+vec2u(1),last),size,full);
        return E5AirCell(lo, saturate((xy-a)/max(b-a,vec2f(1.))));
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

// Transmission of one aerial texel up to its receiver, air and clouds together. A texel
// with the whole cloud layer (negative alpha) holds none.
fn e5_air_loss(item: vec4f) -> vec3f {
    return select(item.rgb * min(item.a, 1.), vec3f(1.), item.a < 0.);
}

fn e5_cloud_split(texel: vec2i) -> bool {
    let item = textureLoad(air_s, texel, 0);
    return item.a == 0. && item.z == 1.;
}

// One render row of an aerial texel near the horizon (E5_CLOUD_ROWS), in the texel's mean hue.
// A texel without the split has the same clouds in both rows.
fn e5_cloud_row(texel: vec2i, odd: bool) -> vec4f {
    let item = textureLoad(air_t, texel, 0);
    if item.a >= 0. { return vec4f(0., 0., 0., 2.); }
    var split = textureLoad(air_s, texel, 0);
    if split.a != 0. || split.z != 1. { split = vec4f(0.); }
    let side = select(-1., 1., odd);
    return vec4f(item.rgb * (1. + side * split.y), saturate(item.a + 2. - 0.5 * side * split.x));
}

// The cloud layer in front of the sky or a distant body, from the aerial pass: radiance times
// cover, and transmission. Its finest ripples span some ten render pixels, so an interpolating
// cubic over 4 x 4 texels recovers the rays between the half-resolution ones. Next to terrain
// only the texels with the whole layer count, and in a gap without any the mirrored table.
fn e5_cloud_view(xy: vec2f, ray: vec3f) -> vec4f {
    let size = textureDimensions(air_t);
    let pixel = vec2i(xy);
    let texel = pixel / 2;
    let odd = (pixel.y & 1) == 1;
    let paired = e5_sky_tabled() && all(atmosphere_paired(size, light_frame.sizes.xy));
    if paired && e5_cloud_split(texel) {
        // The odd columns and an odd last one have been traced themselves, the even ones lie
        // between two of them.
        let here = e5_cloud_row(texel, odd);
        if (pixel.x & 1) == 1 || pixel.x + 1 == i32(light_frame.sizes.x) { return here; }
        let end = i32(size.x) - 1;
        let left = e5_cloud_row(vec2i(max(texel.x - 1, 0), texel.y), odd);
        let before = e5_cloud_row(vec2i(max(texel.x - 2, 0), texel.y), odd);
        let after = e5_cloud_row(vec2i(min(texel.x + 1, end), texel.y), odd);
        if left.a > 1.5 { return here; }
        if max(before.a, after.a) > 1.5 { return 0.5 * (here + left); }
        let row = 0.5625 * (here + left) - 0.0625 * (before + after);
        return vec4f(max(row.rgb, vec3f(0.)), saturate(row.a));
    }
    let cell = e5_air_cell(xy, size, light_frame.sizes.xy);
    let f = cell.fraction;
    let u = 1. - f;
    let unit = 1. / vec2f(size);
    let first = 0.5 * unit;
    let last = 1. - first;
    let base = (vec2f(cell.lo) + 0.5) * unit;
    // The alpha of all sixteen texels decides. Gather between the centres of each quarter.
    let near = clamp(base - 0.5 * unit, unit, 1. - unit);
    let far = clamp(base + 1.5 * unit, unit, 1. - unit);
    let a = max(textureGather(3, air_t, sky_filter, near), textureGather(3, air_t, sky_filter, vec2f(far.x, near.y)));
    let b = max(textureGather(3, air_t, sky_filter, vec2f(near.x, far.y)), textureGather(3, air_t, sky_filter, far));
    if all(max(a, b) < vec4f(0.)) {
        // Catmull-Rom. The middle pair of each axis shares one filtered sample. The four corner
        // products stay below 1/256 and are left out of the normalised sum.
        let outer = -0.5 * f * u;
        let w0 = outer * u;
        let w3 = outer * f;
        let w2 = f * (1. + u - 1.5 * u * u);
        let w12 = 1. - w0 - w3;
        let mid = clamp(base + unit * (w2 / w12), first, last);
        let lo = clamp(base - unit, first, last);
        let hi = clamp(base + 2. * unit, first, last);
        let sum = w12.x * w12.y + (w0.x + w3.x) * w12.y + (w0.y + w3.y) * w12.x;
        let cubic = (textureSampleLevel(air_t, sky_filter, mid, 0.) * (w12.x * w12.y)
            + textureSampleLevel(air_t, sky_filter, vec2f(lo.x, mid.y), 0.) * (w0.x * w12.y)
            + textureSampleLevel(air_t, sky_filter, vec2f(hi.x, mid.y), 0.) * (w3.x * w12.y)
            + textureSampleLevel(air_t, sky_filter, vec2f(mid.x, lo.y), 0.) * (w12.x * w0.y)
            + textureSampleLevel(air_t, sky_filter, vec2f(mid.x, hi.y), 0.) * (w12.x * w3.y)) / sum;
        return vec4f(max(cubic.rgb, vec3f(0.)), saturate(cubic.a + 2.));
    }
    var linear = vec4f(0.);
    var sum = 0.;
    for (var k = 0u; k < 16u; k++) {
        let at = vec2i(vec2u(k & 3u, k >> 2u));
        let q = clamp(vec2i(cell.lo) + at - 1, vec2i(0), vec2i(size) - 1);
        let item = textureLoad(air_t, q, 0);
        if item.a >= 0. { continue; }
        // The four nearest texels outweigh the ring around them by far.
        let side = select(u, f, at > vec2i(1));
        let ring = any(at == vec2i(0)) || any(at == vec2i(3));
        var weight = select(side.x * side.y + 1e-3, 1e-5, ring);
        var value = vec4f(item.rgb, item.a + 2.);
        if paired && e5_cloud_split(q) {
            // This pixel's own row, else the nearer one of the texel above or below.
            value = e5_cloud_row(q, select(q.y < texel.y, odd, q.y == texel.y));
            weight *= select(1e-2, 1., q.y == texel.y);
        }
        linear += value * weight;
        sum += weight;
    }
    if sum > 0. { return linear / sum; }
    return textureSampleLevel(cloud_mirror, sky_filter, atmosphere_sky_uv(ray, universe.air.up_column.xyz), 0.);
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
    receiver.transmission = saturate(e5_air_loss(textureLoad(air_t, best, 0)));
    return true;
}

struct E5SurfaceAir {
    scatter: vec3f,
    transmission: vec3f,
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
        return E5SurfaceAir(scatter,saturate(e5_air_loss(textureLoad(air_t,best,0))));
    }
    let trans = e5_surface_transmission(ray,1000.*distance_km,receiver.local_layer);
    let uv = atmosphere_sky_uv(ray, universe.air.up_column.xyz);
    let sky_value = textureSampleLevel(sky_view,sky_filter,uv,0.);
    let loss = 1.-dot(trans,vec3f(0.2126,0.7152,0.0722));
    let fraction = saturate(loss/max(1e-5,1.-sky_value.a));
    return E5SurfaceAir(sky_value.rgb*fraction,trans);
}

fn e5_exterior_shell() {
    // Retire the exterior shell continuously before even an approaching
    // observer enters N (25 radii, 27.5 on departure). A resolved ground
    // hit already has L17's own blend. Preserve S and 1-T as a pair.
    let radius = universe.lights[0].centre_radius.w;
    if radius > 0. {
        let share = (1. - smoothstep(20.*radius, 25.*radius, universe.exposure_fill.z)) * (1. - e5_handover());
        receiver.scatter *= share;
        receiver.transmission = mix(vec3f(1.),receiver.transmission,share);
    }
}

// An aerial texel and a receiver, both in km, share the clouds above and in front of them if
// they lie within a tenth of the way or five metres of each other.
fn e5_air_beside(texel_km: f32, distance_km: f32) -> bool {
    return abs(texel_km - distance_km) <= max(0.005, 0.1 * distance_km);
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
            let loss = textureLoad(air_t, q, 0);
            receiver.transmission = saturate(e5_air_loss(loss));
            receiver.sun_cloud = loss.a - 4.;
            return;
        }
    }
    let cell = e5_air_cell(xy, size, full);
    let f = cell.fraction;
    // High above the layer a pixel covers metres of ground, and the cover in front of a texel
    // stands for the shadow below it: the mean of the texels is enough.
    let above = !sky_pixel && e5_cloud_above() >= 1.;
    if !sky_pixel && !above {
        // On open ground the four texels lie at the receiver's depth, without a cloud in front and
        // under one shadow. The depth weights are then equal and the filter gives the same mean.
        let middle = (vec2f(cell.lo) + vec2f(1.)) / vec2f(size);
        let depths = abs(textureGather(3, air_s, texel_sampler, middle) - distance_km);
        if all(depths <= vec4f(max(0.00025, 0.025 * distance_km))) {
            let sun = textureGather(3, air_t, texel_sampler, middle) - 4.;
            let least = min(min(sun.x, sun.y), min(sun.z, sun.w));
            if least >= 0. {
                let at = (vec2f(cell.lo) + f + 0.5) / vec2f(size);
                let most = max(max(sun.x, sun.y), max(sun.z, sun.w));
                receiver.scatter = textureSampleLevel(air_s, sky_filter, at, 0.).rgb;
                receiver.transmission = saturate(textureSampleLevel(air_t, sky_filter, at, 0.).rgb);
                receiver.sun_cloud = select(-1., 0.5 * (least + most), most - least <= 0.01);
                return;
            }
        }
    }
    var s = vec3f(0.);
    var t = vec3f(0.);
    var sum = 0.;
    // The layer's shadow changes over tens of metres. Where the texels disagree, at its edge on
    // ground seen at a grazing angle, or one has none, the pixel looks it up for itself.
    // The same holds if every texel lies elsewhere in depth, behind a leaf or in front of a slope.
    var shade = vec2f(1e6, -1e6);
    var beside = false;
    var mean = 0.;
    for (var k = 0u; k < 4u; k++) {
        let step = vec2u(k & 1u, k >> 1u);
        let q = vec2i(min(cell.lo + step, size - vec2u(1)));
        let item = textureLoad(air_s, q, 0);
        if (item.a == 0.) != sky_pixel { continue; }
        // A thin foreground step can miss all four reduced samples.
        // Normalising even tiny weights would give it the entire sunlit
        // column behind it. Retry adjacent rays or use its finite column.
        if frame.ground.w < 0. && !sky_pixel && distance_km < 0.064 &&
            abs(item.a-distance_km) > max(0.001,0.1*distance_km) { continue; }
        let loss = textureLoad(air_t, q, 0);
        // A distant body's texel holds the clouds in front of it instead of its air.
        if !sky_pixel && loss.a < 0. { continue; }
        // Clouds in front of a texel elsewhere in depth are not in front of this receiver. Its
        // small weight would not help where it is the only one, around a thin branch or leaf.
        if !sky_pixel && loss.a < 1. && !e5_air_beside(item.a, distance_km) { continue; }
        let bilinear = select(1. - f, f, step == vec2u(1));
        let difference = abs(item.a - distance_km) / max(0.001, distance_km * 0.1);
        let weight = bilinear.x * bilinear.y / (1. + difference * difference);
        sum += weight;
        s += weight * item.rgb;
        t += weight * e5_air_loss(loss);
        shade = vec2f(min(shade.x, loss.a - 4.), max(shade.y, loss.a - 4.));
        beside |= e5_air_beside(item.a, distance_km);
        if above { mean += weight * select(1. - e5_cloud_block() * (1. - loss.a), loss.a - 4., loss.a >= 4.); }
    }
    if sum > 1e-6 {
        receiver.scatter = s / sum;
        receiver.transmission = saturate(t / sum);
        if above {
            receiver.sun_cloud = mean / sum;
            return;
        }
        receiver.sun_cloud = select(-1., 0.5 * (shade.x + shade.y),
            beside && shade.x >= 0. && shade.y - shade.x <= 0.01);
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
    let radius = universe.lights[slot].centre_radius.w;
    let share = e5_sliver_share(universe.lights[slot].far.y, universe.lights[slot].far.x, universe.lights[slot].rim.x);
    if share <= 0. || radius <= 0. {
        return vec3f(0.);
    }
    let q = universe.lights[slot].rotation;
    let local = body_unrotate(q, point - universe.lights[slot].centre_radius.xyz);
    let extent = abs(local);
    var axis = select(0u, 1u, extent.y > extent.x);
    if extent.z > max(extent.x, extent.y) { axis = 2u; }
    let side = sign(local[axis]);
    if body_unrotate(q, universe.lights[slot].sun_angle.xyz)[axis] * side <= 0. { return vec3f(0.); }
    let eye = body_unrotate(q, -universe.lights[slot].centre_radius.xyz) / radius;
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
    let depth_ref = clip.z + 0.35 * texel / c.metrics.w;
    let gradient = e5_receiver_gradient(c, normal, size);
    if wall_probe == 1u {
        return e5_shadow_raw(cascade_depth, cascade_foliage, layer, centre, depth_ref, gradient, through);
    }
    return e5_shadow_tap(cascade_depth, cascade_foliage, texel_sampler, layer, centre, depth_ref,
                         gradient, centre, through);
}

fn e5_receiver_layer(point: vec3f) -> u32 {
    return e5_shadow_layer(
        vec4f(shadow_frame.layers[0].metrics.y, shadow_frame.layers[1].metrics.y,
              shadow_frame.layers[2].metrics.y, shadow_frame.layers[3].metrics.y),
        shadow_frame.layers[4].metrics.y, shadow_frame.control.x, point);
}

fn e5_donor_visibility(point: vec3f, normal: vec3f, up: vec3f, far_sun: f32) -> f32 {
    let layer = e5_receiver_layer(point);
    if layer >= shadow_frame.control.x { return far_sun; }
    let through = e5_foliage_visibility(dot(shadow_frame.source.xyz, up));
    let c = shadow_frame.layers[layer];
    let current = e5_donor_shadow(c, layer, point, normal, through);
    let weight = smoothstep(mix(c.metrics.x, c.metrics.y, 0.9), c.metrics.y, e5_shadow_distance(point));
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
fn e5_ground_return(point: vec3f, normal: vec3f, depth: f32, pixel: vec2i, leaf: bool, terrain: bool) -> vec4f {
    if wall_probe == 2u { return vec4f(0.); }
    if depth >= 64. || universe.header.w != 0u || !cube_body() { return vec4f(0.); }
    let up = cube_up(point);
    // A crown normal can face away from the eye (floor_match rejects it).
    // At four metres above the eye even the lowest aim fails the horizon
    // test: cube_up is axial, side is tangent and fract(height) + k <= 4.
    if leaf && (dot(normal, -point) <= 0. || dot(point, up) >= 4.) { return vec4f(0.); }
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
    var height = fract(dot(frame.body.xyz + point, up));
    var first = point + side - up*height;
    if wall_probe != 3u && frame.ground.w < 0. && terrain && !leaf && depth < 24. {
        // Adding the 20 km body origin first quantises height but not point. Along
        // one flat wall this sawtooth can visit both rows beside a step's edge.
        // Construct the floor plane once in eye space and sample inside the tread.
        // Recover the longer reach as the floor becomes grazing in the distance.
        let local_eye = fract(dot(frame.body.xyz, up));
        let y = dot(point, up);
        let floor_y = floor(local_eye + y) - local_eye;
        height = y - floor_y;
        let reach = mix(0.5, 1., smoothstep(8., 24., depth));
        first = (point - up*y) + up*floor_y + side * reach;
    }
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
    var visibility = e5_donor_visibility(ground, ground_n, up, sun_openness(material.w));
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

// The position is camera-relative in metres. Outside the last level the
// local light field vanishes and sky visibility tends to one.
fn e5_indirect(position: vec3f, normal: vec3f) -> vec4f {
    var value = vec4f(0.0);
    var remaining = 1.0;
    let side = indirect_frame.shape.x;
    for (var level = 0u; level < indirect_frame.shape.y; level += 1u) {
        let eye = indirect_frame.eye[level];
        let point = eye.xyz + position / eye.w + 0.5 * normal;
        let reach = abs(point - floor(eye.xyz));
        let edge = 0.5 * f32(side) - max(reach.x,max(reach.y,reach.z));
        if edge > 0.0 {
            let weight = remaining * saturate(edge * 0.125);
            value += weight * e5_clip_linear(eye.xyz,side,indirect_volume,point,level);
            remaining -= weight;
            if remaining <= 0.0 { break; }
        }
    }
    return value + vec4f(0.0,0.0,0.0,remaining);
}

// What a live frame adds to the bodies seen from space (universe/orbit.wgsl): premultiplied,
// pre-exposed light and its cover, behind the camera's own air and clouds. The receiver prepares
// it before the shading, so that no other pixel reads a texture or keeps a register for it.
var<private> from_space: vec4f;

// The rim of every body with air around a pixel of open sky.
fn e5_space_rims(ray: vec3f) -> vec4f {
    let pixel = 1. / max(1., frame.raster.z);
    var rgb = vec3f(0.);
    var mask = universe.reserved_header[5].x;
    while mask != 0u {
        let slot = firstTrailingBit(mask);
        mask &= mask - 1u;
        var weight = 1. - universe.lights[slot].far.x;
        if slot == 0u { weight = bitcast<f32>(universe.reserved_header[5].y); }
        rgb += weight * e5_orbit_rim(slot, ray, pixel);
    }
    return vec4f(receiver.transmission * rgb * (receiver.cloud.a * universe.exposure_fill.x), 0.);
}

// The cloud cover of the body under this pixel.
fn e5_space_cover(slot: u32, point: vec3f, ray: vec3f) -> vec4f {
    let pixel = 1. / max(1., frame.raster.z);
    let clouds = e5_orbit_clouds(slot, ray, length(point), pixel);
    if clouds.a <= 0. { return vec4f(0.); }
    // The analytic cube and the point carry no clouds: let them go before those take over.
    let centre = universe.lights[slot].centre_radius;
    var share = clouds.a * smoothstep(20., 60., 2. * centre.w / (length(centre.xyz) * pixel));
    var scatter = receiver.scatter;
    var through = receiver.transmission * receiver.cloud.a;
    if slot == 0u {
        // N's layer hands over here far above its air. Half of the haze lies below the clouds.
        share *= 1. - e5_cloud_fade();
        let h = e5_handover();
        scatter *= 0.5 * (1. - h);
        through = mix(sqrt(through), vec3f(1.), h);
    }
    return vec4f((through * clouds.rgb * universe.exposure_fill.x + scatter) * share, share);
}

// A 2x2 tile holds one diffuse receiver at the centre used by half-size GTAO.
// The signed depth separates leaves from solid faces. A zero guide rejects
// the sky, distant bodies and ranges beyond half precision.
@compute @workgroup_size(8, 8)
fn cs_soft_half(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(depth_texture);
    let q = id.xy;
    if any(q >= size / 2u) { return; }
    let base = vec2i(2u * q);
    let p = base + vec2i(1);
    let z = textureLoad(depth_texture, p, 0);
    let surface = textureLoad(material_texture, p, 0);
    let code = u32(round(surface.b * 255.));
    if z <= 0. || (code & 15u) != (code >> 4u) || z < frame.light.w / 60000. {
        textureStore(diffuse_output, base, vec4f(0.));
        return;
    }
    let depth = frame.light.w / z;
    let point = unproject(pixel_ndc(vec2f(p) + 0.5), z);
    let geometry = textureLoad(normal_texture, p, 0);
    let normal = octahedral_decode(geometry.xy);
    let leaf = material_translucency(surface.b) > 0.9;
    let guide = vec4f(normal, select(depth, -depth, leaf));
    var sky = vec3f(6e-9 * universe.exposure_fill.x);
    if universe.lights[0].extinction_top.w > 0. && universe.header.w == 0u {
        sky = e5_sky_diffuse(point);
    }
    var ao = 1.;
    if light_frame.ambient.y > 0u && depth <= 240. && (light_frame.frame.w == 0u || (code >> 4u) != 10u) {
        ao = e5_ao_texel(gtao_mask, vec2u(p) / light_frame.ambient.z);
    }
    var indirect = vec4f(0., 0., 0., 1.);
    if light_frame.ambient.w > 0u {
        indirect = e5_indirect(point, normal);
    }
    var bounce = vec4f(0.);
    if light_frame.shadows.x > 0u && abs(geometry.w - 0.5) >= 0.25 {
        receiver.moonlit = dot(shadow_frame.source.xyz, frame.sun_direction.xyz) < 0.999;
        bounce = e5_ground_return(point, normal, depth, p, leaf, geometry.w < 0.25);
    }
    textureStore(diffuse_output, base, guide);
    textureStore(diffuse_output, base + vec2i(1,0), vec4f(min(sky, vec3f(60000.)), ao));
    textureStore(diffuse_output, base + vec2i(0,1), indirect);
    textureStore(diffuse_output, p, bounce);
}

// Binding 9 now holds the interleaved tiles. Use the full-size G-buffer as
// the guide, falling back to native light on isolated subpixel geometry.
fn e5_resolve_diffuse(p: vec2i, normal: vec3f, depth: f32, leaf: bool, skirt: bool) -> bool {
    let last = vec2i(textureDimensions(gtao_mask) / 2u) - 1;
    if any(last < vec2i(0)) || depth > 60000. { return false; }
    let uv = (vec2f(p) - 1.) * 0.5;
    let origin = vec2i(floor(uv));
    let f = fract(uv);
    let reference = select(depth, -depth, leaf);
    let tolerance = max(0.04, depth * 0.04);
    var sky = vec4f(0.);
    var indirect = vec4f(0.);
    var bounce = vec4f(0.);
    var total = 0.;
    for (var i = 0u; i < 4u; i++) {
        let offset = vec2i(i32(i & 1u), i32(i >> 1u));
        let bilinear = select(1. - f, f, offset != vec2i(0));
        let base = 2 * clamp(origin + offset, vec2i(0), last);
        let guide = textureLoad(gtao_mask, base, 0);
        let weight = bilinear.x * bilinear.y * smoothstep(0.8, 0.98, dot(normal, guide.xyz))
            * saturate(1. - abs(reference - guide.w) / tolerance);
        if weight > 0. {
            sky += weight * textureLoad(gtao_mask, base + vec2i(1,0), 0);
            indirect += weight * textureLoad(gtao_mask, base + vec2i(0,1), 0);
            bounce += weight * textureLoad(gtao_mask, base + vec2i(1), 0);
            total += weight;
        }
    }
    if total < 0.01 { return false; }
    receiver.sky_diffuse = sky.rgb / total;
    receiver.gtao = select(1., sky.a / total, depth <= 240.);
    receiver.indirect = indirect / total;
    if !skirt { receiver.ground_return = bounce / total; }
    return true;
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
    // The sky and aerial passes fill their cloud targets under this very condition. Above the
    // layer's fade, or before the first frame under it, those hold an older eye's clouds or none.
    receiver.clouds = light_frame.features.y != 0u && e5_clouds_visible();
    receiver.local_layer = e5_cloud_front(z<=0.,light_frame.volume.z,
        universe.exposure_fill.z,select(0.,air_top,receiver.air));
    receiver.transmission = vec3f(1.);
    receiver.cloud = vec4f(0., 0., 0., 1.);
    receiver.sun_cloud = -1.;
    receiver.cloud_fill = vec3f(0.);
    receiver.visibility = 1.;
    receiver.ray_light = vec4f(0.,0.,0.,-1.);
    receiver.gtao = 1.;
    receiver.indirect = vec4f(0., 0., 0., 1.);
    from_space = vec4f(0.);
    let floors = e5_eye_floor();
    var slot = 0u;
    var distant = false;
    var leaf = false;
    var plant = false;
    var turf = false;
    var far_sun = 1.;
    if z > 0. {
        let surface = textureLoad(material_texture, p, 0);
        let material = u32(round(surface.b * 255.));
        plant = light_frame.frame.w != 0u && (material >> 4u) == 10u;
        turf = (material >> 4u) == 9u && e5_face_width() > 0.;
        leaf = material_translucency(surface.b) > 0.9;
        far_sun = sun_openness(select(surface.w, 1., surface.w < 0.25));
        slot = (material & 15u) ^ (material >> 4u);
        distant = slot != 0u;
        if universe.header.w == 0u {
            e5_terminator = e5_orbital_footprint(slot, point, xy);
        }
    }
    if receiver.clouds && (distant || z <= 0.) { receiver.cloud = e5_cloud_view(xy, ray); }
    if receiver.air || receiver.clouds {
        sample_air(xy * frame.viewport.zw, select(0., length(point) * 0.001, z > 0.), ray, distant);
        if distant || z <= 0. { e5_exterior_shell(); }
        if receiver.air { e5_lift_air(floors,ray,distant || z <= 0.); }
        if floors.w > 0. {
            let beside = length(ray - universe.lights[0].sun_angle.xyz);
            if z <= 0. && beside < 0.35 {
                receiver.scatter += e5_corona(floors.w,ray)*(1.-smoothstep(0.2,0.35,beside));
            } else if distant && beside < 0.1 {
                receiver.scatter *= 1. - 0.75*floors.w;
            }
        }
    }
    if z <= 0. {
        if universe.reserved_header[5].x != 0u { from_space = e5_space_rims(ray); }
    } else if (universe.reserved_header[5].w & (1u << slot)) != 0u
        && (slot != 0u || e5_cloud_fade() < 1.) {
        from_space = e5_space_cover(slot, point, ray);
    }
    if z > 0. && (universe.reserved_header[5].x & (1u << slot)) != 0u {
        // The glow hangs in the air in front of ground and clouds. The analytic cube has none.
        let centre = universe.lights[slot].centre_radius;
        var weight = smoothstep(20., 60., 2. * centre.w * frame.raster.z / length(centre.xyz));
        if slot == 0u { weight = bitcast<f32>(universe.reserved_header[5].y); }
        let own = select(1., receiver.cloud.a, distant);
        var glow = e5_orbit_dusk(slot, ray, length(point)) * (weight * own * universe.exposure_fill.x);
        // An eye that sees no sunlit face adapts to the dark one. The band stays a glow there.
        glow /= 1. + max(glow.r, max(glow.g, glow.b)) / 0.3;
        from_space = vec4f(from_space.rgb + glow, from_space.a);
    }
    if receiver.sun_cloud < 0. {
        receiver.sun_cloud = 1.;
        if receiver.clouds && z > 0. && !distant { receiver.sun_cloud = e5_cloud_shadow(point, frame.sun_direction.xyz); }
    }
    var layer = shadow_frame.control.x;
    if z > 0. {
        let view_depth = frame.light.w / z;
        if !distant {
            let geometry = textureLoad(normal_texture, p, 0);
            let normal = octahedral_decode(geometry.xy);
            let half_light = (light_frame.features.x & 2u) != 0u;
            var sampled = false;
            if half_light {
                sampled = e5_resolve_diffuse(p, normal, view_depth, leaf, abs(geometry.w - 0.5) < 0.25);
            }
            if !sampled {
                if receiver.air {
                    receiver.sky_diffuse = e5_sky_diffuse(point);
                } else {
                    receiver.sky_diffuse = vec3f(6e-9 * universe.exposure_fill.x);
                }
            }
            if receiver.clouds { receiver.cloud_fill = e5_cloud_fill(e5_receiver_surface(point).altitude); }
            if floors.y > 0. {
                // Leaves are the lightest green of the land and would glow in front of a dark sky.
                receiver.sky_diffuse = e5_lift_ground(floors*select(1.,0.28,leaf),receiver.sky_diffuse);
                // Lit ground beside the shadow has its sun through the clouds.
                receiver.cloud_fill += vec3f(floors.z * receiver.sun_cloud);
            }
            if !sampled && light_frame.ambient.w > 0u {
                receiver.indirect = e5_indirect(point, normal);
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
            // A half-size tap may straddle a blade and the ground behind it.
            if plant {
                receiver.gtao = 1.;
            } else if !half_light && light_frame.ambient.y > 0u && view_depth <= 240. {
                receiver.gtao = e5_gtao_visibility(gtao_mask, depth_texture, vec2u(p), light_frame.ambient.z);
            }
            if light_frame.shadows.x > 0u && !receiver.traced {
                // The selected light also owns the canopy beyond the last
                // split. A moonlit wood must not revert to full moon at it.
                layer = e5_receiver_layer(point);
                receiver.moonlit = dot(shadow_frame.source.xyz, frame.sun_direction.xyz) < 0.999;
                // Cutouts are double sided. The G-buffer normal faces the
                // eye. Bias towards the incident light for backlit leaves
                // so their own projected plane cannot be an extra caster.
                let backlit = leaf && dot(normal, shadow_frame.source.xyz) < 0.;
                let bias_normal = select(normal, -normal, backlit);
                // At a distance the turf normal follows the slope. Sample
                // the same cascade nearer the lip, clear of the vertical
                // face itself. Trees and other casters still cast shadows.
                var sample_point = point;
                if turf && geometry.w < 0.5 && !receiver.moonlit &&
                    layer < shadow_frame.control.x && dot(point, point) > 625. {
                    let up = cube_up(point);
                    let side = 1. - abs(dot(normal, up));
                    if side > 0. {
                        sample_point += up * (0.85 * side * smoothstep(25., 105., length(point)));
                    }
                }
                let result = e5_shadow_visibility(shadow_frame.layers[min(layer, 4u)],
                    shadow_frame.layers[min(layer + 1u, 4u)], shadow_frame.source, shadow_frame.control, cascade_depth, cascade_foliage, texel_sampler,
                    sample_point, bias_normal, vec2u(p), light_frame.frame.x, frame.up.xyz, layer, far_sun, temporal());
                receiver.visibility = result.x;
                receiver.far_canopy = result.y;
                // A synthetic LOD skirt has no physical wall-to-floor coupling.
                if !sampled && abs(geometry.w - 0.5) >= 0.25 {
                    receiver.ground_return = e5_ground_return(point, normal, view_depth, p, leaf, geometry.w < 0.25);
                }
            }
            if !plant && light_frame.ambient.x > 0u && view_depth <= light_frame.ranges.y {
                receiver.visibility = min(receiver.visibility, e5_contact_visibility(contact_mask, vec2u(p)));
            }
            // A bank's shading normal leans towards its cap. At noon this
            // gives a vertical face almost full direct light even with the
            // sun behind it. A one-texel caster offset then puts alternating
            // filter taps over the lip. Fade the direct beam as the actual
            // plane becomes tangent, over the receiver-gradient clamp range.
            if wall_probe != 4u && frame.ground.w < 0. && turf && geometry.w < 0.25 &&
                !receiver.moonlit && view_depth < 25. {
                let grazing = smoothstep(0.,0.25,dot(normal,frame.sun_direction.xyz));
                let bank = 1.-abs(dot(normal,cube_up(point)));
                receiver.visibility *= mix(1.,grazing,bank*(1.-smoothstep(8.,25.,view_depth)));
            }
        }
    }
    return layer;
}

// The test that shade_voxel applies to the simple pipeline. The receiver is the larger part
// of an E5 pixel: classify first, or sea, ice and far bodies pay for it in both draws.
fn e5_simple_pixel(v: UniverseLightingVertex) -> bool {
    let p = vec2i(v.position.xy);
    let z = textureLoad(depth_texture, p, 0);
    if z <= 0. { return true; }
    let material = textureLoad(material_texture, p, 0).b;
    let b = u32(round(material * 255.));
    if (b & 15u) != (b >> 4u) { return false; }
    if textureLoad(normal_texture, p, 0).z < 0.5 && material_translucency(material) == 0. {
        return false;
    }
    universe_set_near_face(unproject(pixel_ndc(v.position.xy), z), NearFace(v.face_axis, v.face_curve));
    return near_fast &&
        (lighting_mode == 1u || universe.lights[0].occluders.x == 0u || eclipse_resolved);
}

fn shade_e5(v: UniverseLightingVertex) -> vec4f {
    if simple_surface {
        // The second draw covers everything left unclaimed, including
        // the sky. Reject the entire hard-world draw before classification.
        if e5_hard_world() { discard; }
        if !e5_simple_pixel(v) { discard; }
    }
    let layer = e5_receiver(v);
    if light_frame.frame.z != 0u {
        let probe = LightDebugSample(receiver.visibility, receiver.indirect.a, receiver.gtao,
            layer, receiver.indirect.rgb, receiver.transmission);
        return vec4f(e5_debug_colour(light_frame, probe, vec3f(0.)), 0.);
    }
    universe_mirror = v.mirror;
    let shaded = shade_voxel(LightingVertex(v.position, v.face_axis, v.face_curve), sky_view, cloud_mirror);
    return vec4f(shaded.rgb * (1. - from_space.a) + from_space.rgb, shaded.a);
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
        let eye = e5_eye_visibility(indirect_frame.eye[0].xyz,indirect_frame.shape,indirect_volume);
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
