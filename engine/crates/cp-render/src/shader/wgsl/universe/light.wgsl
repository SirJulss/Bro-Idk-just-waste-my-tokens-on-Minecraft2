#include "universe/eclipse.wgsl"

// Mirrors bodies.rs, UNIVERSUM §6.7. RGB in this module is before exposure.
struct CameraAir { up_column: vec4<f32>, extinction_day: vec4<f32> }
struct LightRecord {
    centre_radius: vec4<f32>, rotation: vec4<f32>, sun_angle: vec4<f32>, solar_rgb: vec4<f32>,
    shine_dir: vec4<f32>, shine_rgb: vec4<f32>, extinction_top: vec4<f32>, haze: vec4<f32>,
    shadow: SelfShadow, occluders: vec4<u32>,
    // L17: x share of the light carried by the analytic far cube and the point,
    // y weight of the footprint prefilter. Zero keeps the per-sample shading.
    // rim.x (L32): weight of the coverage normalisation to the projected reference hull.
    // rim.y: 1 while the body's terrain is drawn (the rim clip against the sky only, §6.6).
    far: vec4<f32>, rim: vec4<f32>, reserved: array<vec4<u32>,3>,
}
struct UniverseData {
    header: vec4<u32>, star: vec4<f32>, air: CameraAir, exposure_fill: vec4<f32>,
    columns: array<vec4<f32>,4>, star_rotation: vec4f, reserved_header: array<vec4<u32>,6>,
    lights: array<LightRecord,16>, occluders: array<OccluderRecord,8>,
    far_faces: array<array<vec4<f32>,6>,16>, face_albedo: array<array<vec4<f32>,6>,16>,
    reserved_tail: array<vec4<u32>,16>,
}
@group(0) @binding(5) var<uniform> universe: UniverseData;

// Only visible solar in-scattering and cloud light share the eye's hold
// at sunset. The sky irradiance meter always sees unmodified flux.
// The second loss ends twilight for an observer inside the air (§6.5). It is
// physical, so fixed-exposure frames carry it too. Zero words are neutral.
fn e5_solar_sky_gain() -> f32 {
    let loss = bitcast<vec2f>(universe.reserved_header[0].xy);
    return (1. - loss.x) * (1. - loss.y);
}

// Art direction of a live frame's sunlit air (the `air` rows of render/clouds.toml). RGB scales
// what the gas and the multiple scattering send, W the forward lobe of the haze. The second
// gain is their share in the sky's light on the ground and the clouds. Zero words are neutral:
// fixed-exposure frames keep the physical light.
// This set holds for the eye. e5_face_look has that of one face.
struct E5Look { gain: vec4f, fill: vec3f, mist: f32 }
fn e5_air_gain() -> vec4f { return vec4f(1.) + bitcast<vec4f>(universe.reserved_header[3]); }
fn e5_fill_gain() -> vec3f { return vec3f(1.) + bitcast<vec3f>(universe.reserved_header[4].xyz); }
// The share of the haze's sunlight that leaves it evenly in all directions.
fn e5_mist() -> f32 { return bitcast<f32>(universe.reserved_header[4].w); }

// Metres over which the light of the air passes from one face to the next. Scattered light does
// not end at the plane of an edge. Zero in every fixed-exposure frame: one face, hard edges.
fn e5_face_width() -> f32 { return abs(bitcast<f32>(universe.reserved_header[0].w)); }

// Whether the eye itself stands between two faces, where its own horizon is none of theirs.
fn e5_eye_between() -> bool { return bitcast<f32>(universe.reserved_header[0].w) < 0.; }

// Whether a point in body axes is so far below all faces but one that only this one counts.
// That holds for nearly every sample, which then takes the same path as without a width.
fn e5_single_face(local: vec3f) -> bool {
    let q = abs(local);
    let most = max(q.x,max(q.y,q.z));
    return 2.*most-max(q.x+q.y,max(q.y+q.z,q.z+q.x)) >= e5_face_width();
}

// Share of each axis's face in the light at a point, by how far it lies below that face's plane
// beside the highest one. Equal at an edge and at a corner. Matches face_suns in the app.
fn e5_face_weights(local: vec3f) -> vec3f {
    let q = abs(local);
    let below = vec3f(max(q.x,max(q.y,q.z)))-q;
    let width = e5_face_width();
    var w = select(vec3f(0.),vec3f(1.),below <= vec3f(0.));
    if width > 0. { w = vec3f(1.)-smoothstep(vec3f(0.),vec3f(width),below); }
    return w/(w.x+w.y+w.z);
}

// How far a point has left the light of a single face, 0 to 1.
fn e5_between(weights: vec3f) -> f32 {
    return smoothstep(0.,0.2,1.-max(weights.x,max(weights.y,weights.z)));
}

// The fourth lanes of the suns' colours carry what all samples near an edge share. Nine hold
// the looks of the three faces towards the eye, two gains each as a whole number below 2^24 in
// steps of 1/128 from -1. Then come the air masses of the sun over these faces, the sun in body
// axes and one bit per axis on whose negative side the eye stands.
fn e5_lane(i: u32) -> f32 { return universe.lights[i].solar_rgb.w; }
fn e5_face_pair(i: u32) -> vec2f {
    let v = u32(e5_lane(i));
    return vec2f(f32(v&4095u),f32(v>>12u))*(1./128.)-vec2f(1.);
}
fn e5_face_look(axis: u32) -> E5Look {
    let gain = vec4f(e5_face_pair(3u*axis),e5_face_pair(3u*axis+1u));
    let rest = e5_face_pair(3u*axis+2u);
    // A grey that leans to the warm side (AirLook::at): the light of the sky is blue by itself, and
    // a blue gain on top turned green ground in the shade teal.
    let fill = rest.x*(0.1*gain.rgb+dot(gain.rgb,vec3f(0.2126,0.7152,0.0722))*vec3f(1.02,0.9,0.6));
    return E5Look(vec4f(1.)+gain,vec3f(1.)+fill,rest.y);
}
fn e5_sun_local() -> vec3f { return vec3f(e5_lane(12u),e5_lane(13u),e5_lane(14u)); }
fn e5_other_side(local: vec3f) -> vec3<bool> {
    return (local < vec3f(0.)) != ((vec3u(u32(e5_lane(15u)))&vec3u(1u,2u,4u)) != vec3u(0u));
}

// Below this sine of the sun's height no sunlit air is left over a face, and both tables of
// scattered light hold zeros. An upper bound of the shadow's slope (air_lit_column) and one row.
fn e5_dark_sine() -> f32 {
    return -0.1334-0.9*universe.lights[0].extinction_top.w/max(universe.lights[0].centre_radius.w,1.);
}

// The sun over a face that counts at a point: the sine of its height and its air mass. The face
// on which the point itself lies passes from the local vertical to its own, with `between`.
fn e5_face_sun(axis: u32, local: vec3f, other: bool, own: bool, mu: f32, between: f32) -> vec2f {
    let sun = e5_lane(12u+axis);
    var sine = select(sun,-sun,local[axis] < 0.);
    if own && between < 1. { sine = mix(mu,sine,between); }
    else if !other { return vec2f(sine,e5_lane(9u+axis)); }
    return vec2f(sine,universe_air_mass(degrees(asin(clamp(sine,-1.,1.)))));
}

// The look at a point: the eye's own where both stand on one face, else that of the faces there.
fn e5_single_look(local: vec3f, up: vec3f) -> E5Look {
    if e5_face_width() <= 0. ||
        (!e5_eye_between() && dot(up,universe.air.up_column.xyz) > 0.8) {
        return E5Look(e5_air_gain(),e5_fill_gain(),e5_mist());
    }
    let q = abs(local);
    return e5_face_look(select(select(2u,1u,q.y >= q.z),0u,q.x >= max(q.y,q.z)));
}
fn e5_look(weights: vec3f, other: vec3<bool>) -> E5Look {
    // A face on the far side of an axis has no set of its own. The nearest one stands in.
    let near = select(weights,vec3f(0.),other);
    let sum = near.x+near.y+near.z;
    let w = select(weights,near/max(sum,1e-6),sum > 0.01);
    var look = E5Look(vec4f(0.),vec3f(0.),0.);
    for (var i = 0u; i < 3u; i++) {
        if w[i] <= 0. { continue; }
        let face = e5_face_look(i);
        look.gain += w[i]*face.gain;
        look.fill += w[i]*face.fill;
        look.mist += w[i]*face.mist;
    }
    return look;
}

// The reflected light that colours the visible air and clouds comes from the
// moon alone (UNIVERSUM §6.5, L26 (1)). lights[0].shine is the brightest
// reflector of any kind and still lights the terrain and its sky ambient.
fn e5_sky_moon_dir() -> vec3f { return bitcast<vec3f>(universe.reserved_header[1].xyz); }
fn e5_sky_moon_rgb() -> vec3f { return bitcast<vec3f>(universe.reserved_header[2].xyz); }

// H-F2 sets these per fragment on the far path. sky(direction,false) already
// includes air(); clouds(direction,0) supplies straight RGB and coverage.
// If frame colours carry P, undo it on both RGB inputs before calling.
var<private> universe_scatter: vec3<f32>;
var<private> universe_cloud: vec4<f32>;
fn universe_set_foreground(scatter: vec3<f32>, cloud: vec4<f32>) {
    universe_scatter = scatter;
    universe_cloud = cloud;
}

// 0 legacy, 1 active, 2 tiled eclipse. Standalone probes (3) take the
// light table directly and retain the independent per-pixel evaluation.
override lighting_mode: u32 = 3u;
override simple_surface: bool = false;
var<private> eclipse_resolved: bool;
var<private> pixel_eclipse: vec3f = vec3f(1);

fn universe_exact_eclipse(slot: u32, p: vec3<f32>) -> vec3<f32> {
    let list = universe.lights[slot].occluders;
    if list.x == 0u {
        return vec3f(1);
    }
    var boxes: array<OccluderRecord, 2>;
    var glow = vec3f(0);
    boxes[0] = universe.occluders[list.y];
    let first = eclipse_candidate(universe.star, p, boxes[0]);
    var second = false;
    if first {
        glow = boxes[0].glow.rgb;
    }
    if list.x == 2u {
        boxes[1] = universe.occluders[list.z];
        second = eclipse_candidate(universe.star, p, boxes[1]);
        if second {
            glow = max(glow, boxes[1].glow.rgb);
        }
    }
    let v = eclipse_visibility(p, universe.star, universe.star_rotation, boxes, vec2<bool>(first, second));
    return max(vec3f(v), 0.01 * glow);
}

fn universe_eclipse(slot: u32, p: vec3f) -> vec3f {
    if lighting_mode < 2u { return vec3f(1); }
    if lighting_mode == 2u { return pixel_eclipse; }
    return universe_exact_eclipse(slot,p);
}

fn universe_air_mass(deg: f32) -> f32 {
    let e = max(deg,-2.0);
    return 1.0 / max(sin(radians(e)) + 0.50572*pow(e+6.07995,-1.6364),0.02);
}
fn universe_elevation(up: vec3<f32>, dir: vec3<f32>) -> f32 {
    return asin(clamp(dot(up,dir),-1.0,1.0));
}
fn universe_column(altitude: f32, top: f32) -> f32 {
    if top <= 0.0 { return 0.0; }
    let t = 15.0 * clamp(altitude/top,0.0,1.0);
    let i = u32(t);
    let j = min(i+1u,15u);
    return mix(universe.columns[i/4u][i%4u], universe.columns[j/4u][j%4u],fract(t));
}

// Ray interval within the shrunken reference cube, in body axes. Parallel
// rays on or outside a slab have no interior chord on that axis.
fn universe_slab(p: vec3<f32>, dir: vec3<f32>, r: f32, softness: f32) -> f32 {
    if any((abs(dir)<vec3<f32>(1e-12)) & (abs(p)>=vec3<f32>(r))) { return 1.0; }
    let inv = 1.0/select(dir,vec3<f32>(1e-12),abs(dir)<vec3<f32>(1e-12));
    let a = (-vec3<f32>(r)-p)*inv;
    let b = (vec3<f32>(r)-p)*inv;
    let lo = min(a,b);
    let hi = max(a,b);
    let entry = max(0.0,max(lo.x,max(lo.y,lo.z)));
    let exit = min(hi.x,min(hi.y,hi.z));
    return 1.0-smoothstep(0.0,softness,max(exit-entry,0.0));
}

struct BodySurface { local: vec3<f32>, up: vec3<f32>, altitude: f32 }
fn universe_surface(slot: u32, p: vec3<f32>) -> BodySurface {
    let q = universe.lights[slot].rotation;
    let cr = universe.lights[slot].centre_radius;
    let local = body_unrotate(q,p-cr.xyz);
    let value = body_level_gradient(local,cr.w,universe.lights[slot].shadow);
    let up = body_rotate(q,value.xyz/max(length(value.xyz),1e-30));
    return BodySurface(local, up, value.w-cr.w);
}
fn universe_self_shadow(slot: u32, local: vec3<f32>, dir: vec3<f32>) -> f32 {
    let slab = universe.lights[slot].shadow.inner_slab;
    return universe_slab(local,body_unrotate(universe.lights[slot].rotation,dir),
                         universe.lights[slot].centre_radius.w-slab.y, slab.z);
}

var<private> near_fast: bool;
var<private> near_altitude: f32;
var<private> near_curve: vec4f;
var<private> flat_receiver: BodySurface;

// The level surface under a pixel of N, off the fast face (edges, risers below the
// slab, grazing light). The sun, the planetshine and the ambient scale of one pixel
// share one evaluation.
var<private> near_surface: BodySurface;
var<private> near_surface_at: vec3<f32>;
var<private> near_surface_valid: bool;
fn universe_near_surface(position: vec3<f32>) -> BodySurface {
    if !near_surface_valid || any(near_surface_at != position) {
        near_surface = universe_surface(0u,position);
        near_surface_at = position;
        near_surface_valid = true;
    }
    return near_surface;
}
fn universe_clear_sun(position: vec3<f32>) -> vec3<f32> {
    if simple_surface || near_fast {
        let air = universe.lights[0].extinction_top;
        var transmit = vec3f(1);
        if air.w > 0. {
            transmit = exp(-air.rgb * (near_curve.y * universe_column(near_altitude, air.w)));
        }
        return universe.lights[0].solar_rgb.rgb * transmit * near_curve.x;
    }
    let surface = universe_near_surface(position);
    let sun = universe.lights[0].sun_angle.xyz;
    let e = degrees(universe_elevation(surface.up,sun));
    if e <= -1.0 { return vec3<f32>(0); }
    let air = universe.lights[0].extinction_top;
    let column = universe_column(surface.altitude,air.w);
    let transmit = exp(-air.rgb * (universe_air_mass(e)*column));
    let dusk = 1.0-smoothstep(0.0,15.0,e);
    let horizon = universe_self_shadow(0u,surface.local,sun);
    return universe.lights[0].solar_rgb.rgb * transmit
         * (smoothstep(-1.0,3.0,e)*(1.0+1.5*dusk)*horizon);
}

fn universe_sun(position: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {
    let sun = universe_clear_sun(position);
    if all(sun == vec3f(0)) { return sun; }
    return sun * universe_eclipse(0u, position);
}

fn universe_extra(position: vec3<f32>, normal: vec3<f32>, albedo: vec3<f32>) -> vec3<f32> {
    let source = universe.lights[0].shine_dir.xyz;
    var irradiance = vec3<f32>(0);
    if simple_surface || near_fast {
        irradiance = universe.lights[0].shine_rgb.rgb * (max(dot(source,normal),0.) * near_curve.w);
    } else if any(universe.lights[0].shine_rgb.rgb > vec3<f32>(0)) {
        let s = universe_near_surface(position);
        let e = degrees(universe_elevation(s.up,source));
        irradiance = universe.lights[0].shine_rgb.rgb * (max(dot(source,normal),0.0)
                    * smoothstep(-1.0,3.0,e) * universe_self_shadow(0u,s.local,source));
    }
    if universe.header.w != 0u { irradiance += vec3<f32>(universe.exposure_fill.y); }
    return albedo*irradiance/3.14159265359;
}

fn universe_ambient(position: vec3<f32>) -> f32 {
    if simple_surface || near_fast { return near_curve.z; }
    let up = universe_near_surface(position).up;
    let e = degrees(universe_elevation(up,universe.lights[0].sun_angle.xyz));
    return min(smoothstep(-6.0,20.0,e)/max(universe.air.extinction_day.w,0.05),1.0);
}

// Three reserved vec4<u32> rows carry sixteen unorm8 samples per channel.
// Evaluate the source elevation on the receiver, even on a face whose up
// is perpendicular to the camera's. Match FarHaze::packed in the app.
fn e5_haze_sample(slot: u32, i: u32) -> vec3f {
    let word = i >> 2u;
    let lane = i & 3u;
    return vec3f(unpack4x8unorm(universe.lights[slot].reserved[0][word])[lane],
                 unpack4x8unorm(universe.lights[slot].reserved[1][word])[lane],
                 unpack4x8unorm(universe.lights[slot].reserved[2][word])[lane]);
}

fn e5_haze_colour(slot: u32, elevation: f32) -> vec3f {
    let t = clamp((degrees(elevation)+90.)/12.,0.,15.);
    let i = u32(t);
    let tint = mix(e5_haze_sample(slot,i),e5_haze_sample(slot,min(i+1u,15u)),fract(t));
    return tint * universe.lights[slot].solar_rgb.rgb * 0.25;
}

// The live floor belongs to a face as a whole. Preserve material contrast
// at the same mean energy as its analytic hull. For reflectances in [0,1]
// this affine response averages to one and never exceeds twice the mean.
// The face order and tie break match the dominant-axis filter below.
fn e5_night_response(slot: u32, up: vec3f, albedo: vec3f, luma: vec3f) -> f32 {
    let k = e5_face_index(body_unrotate(universe.lights[slot].rotation, up));
    let mean = universe.face_albedo[slot][k].rgb;
    return (1. + 0.3 * saturate(dot(albedo, luma))) / (1. + 0.3 * saturate(dot(mean, luma)));
}

// Broad light and dark blotches in the dust of an airless body, the same from every distance. `p`
// in body axes, metres. 1 under an air and outside live frames of the eye.
fn e5_dust_tone(slot: u32, p: vec3f) -> f32 {
    if universe.lights[slot].extinction_top.w > 0. || universe.lights[5].shadow.inner_slab.w <= 0. {
        return 1.;
    }
    let turned = vec3f(dot(p,vec3f(0.36,0.48,-0.8)),dot(p,vec3f(-0.8,0.6,0.)),dot(p,vec3f(0.48,0.64,0.6)));
    var sum = 0.;
    var size = 620.;
    var share = 0.5;
    for (var i = 0u; i < 3u; i++) {
        let q = turned/size+vec3f(17.3*f32(i+1u));
        let f = fract(q);
        let w = f*f*(3.-2.*f);
        let c = floor(q);
        var v = 0.;
        for (var k = 0u; k < 8u; k++) {
            let o = vec3f(f32(k&1u),f32((k>>1u)&1u),f32(k>>2u));
            let side = mix(vec3f(1.)-w,w,o);
            let h = fract(sin(dot(c+o,vec3f(12.9898,78.233,37.719)))*43758.547);
            v += h*side.x*side.y*side.z;
        }
        sum += share*(v-0.5);
        size *= 0.31;
        share *= 0.62;
    }
    return 1.+0.42*sum;
}

// E5's live frames of a body from space (rim.z, see below). One cell of its coarse terrain
// covers several pixels there and stands for hundreds of metres of slopes, so its upright side is
// no cliff. Lit as one it drew every mountain as a black contour line, and under a grazing sun as
// a bright block on a dark face. Lean it back towards up, as far as the land's own slopes do.
fn e5_relief_normal(slot: u32, up: vec3f, normal: vec3f) -> vec3f {
    if universe.lights[slot].rim.z <= 0. { return normal; }
    return normalize(mix(normal, up, 0.72));
}

// Near the horizon the sun reaches a landscape only over the crests in front of it. The slab of
// the smooth cube knows none of them and left every side that faces the sun in full light. Level
// ground keeps what it receives, or a thin crescent would go out. What a side takes beyond that
// comes in over the first six degrees. `lit` and `level`: their cosines, `sine`: the sun over the
// surface.
fn e5_relief_sun(slot: u32, lit: f32, level: f32, sine: f32) -> f32 {
    if universe.lights[slot].rim.z <= 0. { return lit; }
    return min(lit, level) + max(lit - level, 0.) * smoothstep(0., 0.1, sine);
}

// E5 perception only. rim.z remains zero on the ground, in the map,
// for points, in E4 and in every fixed-exposure photometer frame.
// Gain is 1 on linear orbital radiance and P on the detailed surface.
fn e5_night_face(slot: u32, up: vec3f, albedo: vec3f, color: vec3f, gain: f32) -> vec3f {
    let floor_y = universe.lights[slot].rim.z * gain;
    if floor_y<=0. { return color; }
    let sine = dot(up,universe.lights[slot].sun_angle.xyz);
    if sine >= 0.1 { return color; }
    let luma = vec3f(0.2126,0.7152,0.0722);
    let face = floor_y * (1.-smoothstep(0.,0.1,sine));
    let missing = max(0., face * e5_night_response(slot, up, albedo, luma) - dot(color,luma));
    let tint = mix(vec3f(0.8,0.95,1.25),albedo,0.35);
    return color + tint*(missing/max(1e-6,dot(tint,luma)));
}

// The light of a body's own sky on its ground seen from space: radiance of a white surface on
// face k of its cube, before exposure (light.rs, packed_light). It keeps the twilight of a face
// whose sun has just set. Zero by full daylight and outside live frames.
fn e5_space_sky(slot: u32, k: u32) -> vec3f {
    let code = u32(universe.face_albedo[slot][k].w);
    let c = vec3f(vec3u(code & 255u, (code >> 8u) & 255u, (code >> 16u) & 255u));
    return select(exp2((c - 255.) / 14.), vec3f(0.), c == vec3f(0.));
}

// The eye's floor on the ground of a body (e5_eye_floor), in the same unit. The environment's
// ground has the same level here as in the near shading, so that a night side looks the same from
// low above it and from afar. From the ground other bodies get none.
fn e5_space_floor(slot: u32) -> vec3f {
    let lane = select(8u, 5u, slot == 0u);
    return vec3f(0.75,0.95,1.35)
        * (universe.lights[lane].shadow.inner_slab.w / max(universe.exposure_fill.x, 1e-20));
}

fn e5_face_index(local: vec3f) -> u32 {
    let q = abs(local);
    var axis = select(0u, 1u, q.y > q.x);
    if q.z > max(q.x, q.y) { axis = 2u; }
    return 2u * axis + u32(local[axis] < 0.);
}

// What the sky and the eye's floor add to a surface with this much other light on it, both as
// radiance of a white surface. The twin is space_light in light.rs.
fn e5_space_light(slot: u32, k: u32, light: vec3f) -> vec3f {
    if universe.lights[slot].rim.z <= 0. { return vec3f(0.); }
    return e5_space_fill(light, e5_space_sky(slot,k), e5_space_floor(slot));
}

fn e5_space_fill(light: vec3f, sky: vec3f, least: vec3f) -> vec3f {
    let luma = vec3f(0.2126,0.7152,0.0722);
    return sky + least * saturate(1. - dot(light + sky, luma) / max(dot(least, luma), 1e-20));
}

// Only an airless live receiver can carry a diffuse umbral floor in haze.
// The difference between the transmitted channels vanishes as the geometric
// visibility overtakes the glow, including on the tiled eclipse path.
fn e5_umbra_share(slot: u32, eclipse: vec3f) -> f32 {
    let orbital = universe.lights[slot].haze.w;
    if orbital <= 0. || universe.lights[slot].extinction_top.w > 0. || eclipse.r <= eclipse.g {
        return 0.;
    }
    let glow = universe.occluders[universe.lights[slot].occluders.y].glow;
    return orbital * saturate((eclipse.r - eclipse.g) / max(0.01 * (glow.r - glow.g), 1e-8));
}

fn e5_umbra_profile(slot: u32, position: vec3f) -> f32 {
    let caster = universe.occluders[universe.lights[slot].occluders.y];
    let offset = body_unrotate(caster.rotation, position - caster.centre.xyz);
    let sun = body_unrotate(caster.rotation, normalize(universe.star.xyz - position));
    let width = (abs(sun.yzx) + abs(sun.zxy)) * caster.half_extents.x;
    let f = abs(cross(offset,sun)) / max(width,vec3f(1e-6));
    return 0.55 + 0.45 * saturate(max(f.x,max(f.y,f.z)));
}

// The E5 receiver writes (face coverage, unresolved share, live). E4 and
// map entries never opt in. Keep fixed-exposure photometry linear.
var<private> e5_terminator: vec3f;

fn e5_sunlit_gain(area: f32, strength: f32, peak: f32, limit: f32) -> f32 {
    return (1. - strength) + strength * area * min(1., limit / max(peak, 1e-20));
}

fn e5_sunlit_face(rgb: vec3f) -> vec3f {
    if e5_terminator.y <= 0. { return rgb; }
    let peak = max(rgb.x, max(rgb.y, rgb.z)) * universe.exposure_fill.x;
    // A subpixel sliver uses the small-disc ceiling (RESOLVED_DISC_LIT)
    // on its peak channel. A common gain preserves the illuminated hue.
    let limit = select(max(peak, 1.), 0.7, e5_terminator.z > 0.);
    return rgb * e5_sunlit_gain(e5_terminator.x, e5_terminator.y, peak, limit);
}

// How far a live frame already shades the environment body as the far body that it becomes when
// its neighbour takes over the environment (light.rs, handover). Zero in measured frames.
fn e5_handover() -> f32 {
    // Airless ground treats high sun as hard daylight and suppresses diffuse
    // light. In the umbra use the orbital receiver as the eye leaves the
    // surface, even before another body takes over the environment.
    return max(bitcast<f32>(universe.reserved_header[5].z), e5_umbra_share(0u,pixel_eclipse));
}

fn universe_far_model(slot: u32, position: vec3<f32>, sample_normal: vec3<f32>,
                      albedo: vec3<f32>, emissive: vec3<f32>, e5: bool, transmission: vec3f) -> vec4<f32> {
    var s = universe_surface(slot,position);
    var normal = sample_normal;
    let far = universe.lights[slot].far;
    var material = albedo;
    if far.y > 0.0 {
        // L17: one G-buffer sample stands for a footprint wider than the relief and
        // than the slab's softness. A LOD cell drawn below the shrunken slab would
        // read as self-shadowed, and a riser as a face of its own. Shade the
        // footprint's mean surface instead: the reference face under the sample.
        // The irradiance through that face equals what the unresolved steps receive.
        let q = abs(s.local);
        var axis = vec3f(sign(s.local.x),0,0);
        if q.y > q.x { axis = vec3f(0,sign(s.local.y),0); }
        if q.z > max(q.x,q.y) { axis = vec3f(0,0,sign(s.local.z)); }
        if far.w > 0. {
            var k = select(0u,1u,axis.x < 0.);
            if axis.y != 0. { k = select(2u,3u,axis.y < 0.); }
            if axis.z != 0. { k = select(4u,5u,axis.z < 0.); }
            material = mix(material, universe.face_albedo[slot][k].rgb, far.w);
        }
        let face = body_rotate(universe.lights[slot].rotation,axis);
        let extent = max(q.x,max(q.y,q.z));
        let scale = universe.lights[slot].centre_radius.w/max(extent,1e-6);
        s.local = mix(s.local,s.local*scale,far.y);
        let up = mix(s.up,face,far.y);
        s.up = up/max(length(up),1e-6);
        let mean = mix(sample_normal,face,far.y);
        normal = mean/max(length(mean),1e-6);
    }
    let sun = universe.lights[slot].sun_angle;
    let e = universe_elevation(s.up,sun.xyz);
    let horizon = smoothstep(-sun.w,sun.w,e)*universe_self_shadow(slot,s.local,sun.xyz);
    if e5 {
        normal = e5_relief_normal(slot,s.up,normal);
        material *= e5_dust_tone(slot,s.local);
    }
    var cosine = max(dot(normal,sun.xyz),0.0);
    if e5 {
        let sine = dot(s.up,sun.xyz);
        cosine = e5_relief_sun(slot,cosine,max(sine,0.),sine);
    }
    let eclipse = universe_eclipse(slot,position);
    var direct = universe.lights[slot].solar_rgb.rgb * (cosine*horizon) * eclipse;
    var umbra = 0.;
    var profile = 1.;
    if e5 {
        umbra = e5_umbra_share(slot,eclipse);
        if umbra > 0. {
            profile = e5_umbra_profile(slot,position);
            // From a dark meadow the capped direct term already exceeds
            // the floor. Keep the same gradient in both regimes.
            direct *= mix(1.,profile,umbra);
        }
    }
    var shine = universe.lights[slot].shine_rgb.rgb * max(dot(normal,universe.lights[slot].shine_dir.xyz),0.0);
    // The map's fill (§6.2) lights slot 0 here too, so the home body's night side stays readable
    // where the orbital shading takes over from the near shading (far.y); slots ≥ 1 keep none.
    if slot == 0u && universe.header.w != 0u { shine += vec3<f32>(universe.exposure_fill.y); }
    var radiance = material*(direct+shine)/3.14159265359 + emissive;
    if e5 && e5_terminator.y > 0. {
        radiance = e5_sunlit_face(material*direct/3.14159265359)
            + material*shine/3.14159265359 + emissive;
    }
    if e5 {
        let k = e5_face_index(s.local);
        let light = (direct+shine)/3.14159265359;
        if umbra > 0. {
            let least = mix(e5_space_floor(slot), universe.lights[slot].haze.rgb * profile, umbra);
            radiance += material * e5_space_fill(light, vec3f(0.), least);
        } else {
            radiance += material * e5_space_light(slot, k, light);
        }
        radiance = e5_night_face(slot,s.up,material,radiance,1.);
    }
    // The orbital footprint already covers unresolved relief before N is
    // released. Its own haze must be independent of the current slot.
    let local_orbit = e5 && slot == 0u && universe.header.w == 0u;
    let through_shell = radiance * transmission + universe_scatter;
    let view = normalize(position);
    let air = universe.lights[slot].extinction_top;
    if air.w > 0.0 {
        var haze = universe.lights[slot].haze;
        if e5 && (slot > 0u || local_orbit) { haze = vec4f(e5_haze_colour(slot,e),haze.w); }
        let transmit = exp(-air.rgb*(haze.w/max(dot(s.up,-view),0.05)));
        var lit_haze = haze.rgb*sqrt(max(dot(s.up,sun.xyz),0.0));
        if e5 { lit_haze = e5_sunlit_face(lit_haze); }
        radiance = mix(lit_haze,radiance,transmit);
    }
    // At low altitude the camera's actual atmospheric column also
    // covers the unresolved ground. Crossfade the two complete paths
    // before relinquishing N. Never apply the local shell to own haze.
    if local_orbit {
        let radius = max(universe.lights[0].centre_radius.w,1e-6);
        let share = max(smoothstep(8.*radius,20.*radius,universe.exposure_fill.z),e5_handover());
        return vec4f(mix(through_shell,radiance,share),0.);
    }
    let camera = universe.air;
    if e5 {
        radiance *= transmission;
    } else if camera.up_column.w > 0.0 {
        let elevation = degrees(universe_elevation(camera.up_column.xyz,view));
        radiance *= exp(-camera.extinction_day.rgb*(universe_air_mass(elevation)*camera.up_column.w));
    }
    // Keep an unweighted terrain history. The displayed terrain and cube use
    // complementary weights from the same frame after the temporal resolve.
    return vec4<f32>(mix(radiance+universe_scatter,universe_cloud.rgb,universe_cloud.a), 0.);
}

fn universe_far_pixel(slot: u32, position: vec3<f32>, sample_normal: vec3<f32>,
                      albedo: vec3<f32>, emissive: vec3<f32>) -> vec4<f32> {
    return universe_far_model(slot,position,sample_normal,albedo,emissive,false,vec3f(1.));
}

fn universe_far_pixel_e5(slot: u32, position: vec3f, sample_normal: vec3f,
                         albedo: vec3f, emissive: vec3f, transmission: vec3f) -> vec4f {
    return universe_far_model(slot,position,sample_normal,albedo,emissive,true,transmission);
}

struct NearFace {
    axis: vec4f, // outward body axis; w is zero for a grazing, inward light
    curve: vec4f, // direct sun, air mass, ambient scale, planetshine horizon
}

// The fullscreen triangle prepares the daylight curves for the face looking
// towards the camera. Shading still evaluates the column and eclipse at p.
fn universe_near_face() -> NearFace {
    let light = universe.lights[0];
    let eye = body_unrotate(light.rotation, -light.centre_radius.xyz);
    var axis = vec3f(sign(eye.x), 0, 0);
    if abs(eye.y) > abs(eye.x) { axis = vec3f(0, sign(eye.y), 0); }
    if abs(eye.z) > max(abs(eye.x), abs(eye.y)) { axis = vec3f(0, 0, sign(eye.z)); }
    let up = body_rotate(light.rotation, axis);
    let e = degrees(universe_elevation(up, light.sun_angle.xyz));
    let shine = degrees(universe_elevation(up, light.shine_dir.xyz));
    let usable = (e >= 0. || e <= -1.) && (shine >= 0. || shine <= -1.);
    let day = smoothstep(-1., 3., e) * (1. + 1.5 * (1. - smoothstep(0., 15., e)));
    let ambient = min(smoothstep(-6., 20., e) / max(universe.air.extinction_day.w, 0.05), 1.);
    return NearFace(vec4f(axis, f32(usable)), vec4f(day, universe_air_mass(e), ambient, smoothstep(-1., 3., shine)));
}

fn universe_set_near_face(position: vec3f, face: NearFace) {
    let rotation = universe.lights[0].rotation;
    let centre = universe.lights[0].centre_radius;
    let local = body_unrotate(rotation, position - centre.xyz);
    let height = dot(local, face.axis.xyz);
    let other = abs(local) * (1. - abs(face.axis.xyz));
    let middle = max(other.x, max(other.y, other.z));
    let altitude = height - centre.w;
    let shape = universe.lights[0].shadow.outer_shape;
    // On the unrounded face above the shrunken slab, outward rays cannot hit
    // this body. Edges, risers below the slab and inward grazing rays use §6.2.
    near_fast = face.axis.w > 0. && height > middle && height - middle >= 1.25 * shape.x &&
                altitude >= -min(shape.w, universe.lights[0].shadow.inner_slab.y) && altitude <= shape.y;
    near_altitude = altitude;
    near_curve = face.curve;
    if simple_surface {
        // A surviving simple pixel meets body_level_gradient's first
        // return exactly. Reuse its face and altitude for diffuse sky
        // and cloud fill. Keep it separate from the position-keyed
        // cache, which other samples can overwrite.
        flat_receiver = BodySurface(local, body_rotate(rotation, face.axis.xyz), altitude);
    }
}
