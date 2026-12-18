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
fn e5_solar_sky_gain() -> f32 {
    return 1. - bitcast<f32>(universe.reserved_header[0].x);
}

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
    let local = body_unrotate(universe.lights[slot].rotation, up);
    let q = abs(local);
    var axis = select(0u, 1u, q.y > q.x);
    if q.z > max(q.x, q.y) { axis = 2u; }
    let k = 2u * axis + u32(local[axis] < 0.);
    let mean = universe.face_albedo[slot][k].rgb;
    return (1. + saturate(dot(albedo, luma))) / (1. + saturate(dot(mean, luma)));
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
    let tint = mix(vec3f(1.),albedo,0.65);
    return color + tint*(missing/max(1e-6,dot(tint,luma)));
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
    let eclipse = universe_eclipse(slot,position);
    let direct = universe.lights[slot].solar_rgb.rgb * (max(dot(normal,sun.xyz),0.0)*horizon) * eclipse;
    var shine = universe.lights[slot].shine_rgb.rgb * max(dot(normal,universe.lights[slot].shine_dir.xyz),0.0);
    // The map's fill (§6.2) lights slot 0 here too, so the home body's night side stays readable
    // where the orbital shading takes over from the near shading (far.y); slots ≥ 1 keep none.
    if slot == 0u && universe.header.w != 0u { shine += vec3<f32>(universe.exposure_fill.y); }
    var radiance = material*(direct+shine)/3.14159265359 + emissive;
    if e5 && e5_terminator.y > 0. {
        radiance = e5_sunlit_face(material*direct/3.14159265359)
            + material*shine/3.14159265359 + emissive;
    }
    if e5 { radiance = e5_night_face(slot,s.up,material,radiance,1.); }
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
        let share = smoothstep(8.*radius,20.*radius,universe.exposure_fill.z);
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
    let light = universe.lights[0];
    let local = body_unrotate(light.rotation, position - light.centre_radius.xyz);
    let height = dot(local, face.axis.xyz);
    let other = abs(local) * (1. - abs(face.axis.xyz));
    let middle = max(other.x, max(other.y, other.z));
    let altitude = height - light.centre_radius.w;
    let shape = light.shadow.outer_shape;
    // On the unrounded face above the shrunken slab, outward rays cannot hit
    // this body. Edges, risers below the slab and inward grazing rays use §6.2.
    near_fast = face.axis.w > 0. && height > middle && height - middle >= 1.25 * shape.x &&
                altitude >= -min(shape.w, light.shadow.inner_slab.y) && altitude <= shape.y;
    near_altitude = altitude;
    near_curve = face.curve;
}
