#include "universe/light.wgsl"

// All coefficients at density ratio 1. The source vectors are independent of
// the viewer's exposure. See cp_render::atmosphere::Medium (64 bytes).
struct AirMedium {
    profile: vec4f,    // top, scale height, taper length, Mie anisotropy
    rayleigh: vec4f,
    mie: vec4f,        // tinted RGB, untinted scalar
    extinction: vec4f, // total loss per metre, vertical density integral (m)
}
@group(0) @binding(2) var<uniform> air_medium: AirMedium;
@group(0) @binding(4) var air_table: texture_2d<f32>;
@group(0) @binding(9) var air_sampler: sampler;

struct AirRay {
    scatter: vec3f,
    transmission: vec3f,
    columns: vec2f,
}

fn air_vacuum() -> AirRay {
    return AirRay(vec3f(0.), vec3f(1.), vec2f(0.));
}

fn air_active() -> bool {
    return air_medium.profile.x > 0. && universe.lights[0].extinction_top.w > 0.
        && universe.header.w == 0u;
}

fn air_phase(mu_raw: f32) -> vec2f {
    let mu = clamp(mu_raw,-1.,1.);
    let g = air_medium.profile.w;
    let q = max(1.+g*g-2.*g*mu, 1e-8);
    let r = 0.05968310365946075*(1.+mu*mu);
    let cs = (2.*r)*(1.-g*g)/((2.+g*g)*q*sqrt(q));
    return vec2f(r,cs);
}

fn air_density(altitude: f32) -> f32 {
    let p = air_medium.profile;
    let t = saturate((p.x-altitude)/p.z);
    return exp(-max(altitude/p.y,-2.)) * (t*t*(3.-2.*t));
}

fn air_source(phase: vec2f, rho: f32, fog: f32) -> vec3f {
    return (air_medium.rayleigh.rgb*phase.x + air_medium.mie.rgb*phase.y) * rho
        + vec3f(0.9*fog*phase.y);
}

// Stable (1-exp(-b ds))/b, including transparent channels and very short
// camera-ground segments below the precision of 1 - exp(-tau).
fn air_integral(beta: vec3f, ds: f32, transmission: vec3f) -> vec3f {
    let tau = beta * ds;
    let tiny = ds*(vec3f(1.) - 0.5*tau + tau*tau*(1./6.));
    return select((vec3f(1.)-transmission)/max(beta,vec3f(1e-30)), tiny, tau < vec3f(0.001));
}

// A conservative slab only rejects empty rays. All density, illumination and
// optical intersections inside it use the rounded equipotential, not its box.
fn air_bounds(ray: vec3f, limit_m: f32) -> vec2f {
    let origin = body_unrotate(universe.lights[0].rotation, -universe.lights[0].centre_radius.xyz);
    let dir = body_unrotate(universe.lights[0].rotation,ray);
    let radius = universe.lights[0].centre_radius.w + air_medium.profile.x;
    let reciprocal = 1. / select(dir,vec3f(1e-15),abs(dir) < vec3f(1e-15));
    let a = (-vec3f(radius)-origin)*reciprocal;
    let b = (vec3f(radius)-origin)*reciprocal;
    let lo = min(a,b);
    let hi = max(a,b);
    return vec2f(max(0.,max(lo.x,max(lo.y,lo.z))), min(limit_m,min(hi.x,min(hi.y,hi.z))));
}

// The first indirect row is the instant when the mean face shadow reaches
// the top of the atmosphere. Use the same angular average as air_lit_column.
// The other negative rows cover the exposed twilight interval. This keeps
// bilinear sampling from leaking the last bright row into full night.
fn air_twilight_span() -> f32 {
    let radius = air_medium.rayleigh.w;
    if radius <= 0. { return 1.; }
    let height = air_medium.profile.x + 0.00254 * radius;
    let edge = 1.1221997046783603 * (radius - 0.00254 * radius);
    return height * inverseSqrt(height*height + edge*edge);
}

fn air_multiple_row(sine: f32) -> f32 {
    if sine >= 1./31. { return 31. * saturate(0.5 + 0.5*sine); }
    let span = air_twilight_span();
    if sine <= -span { return 0.; }
    if sine <= -span/31. { return 15.5 * (1. + sine/span); }
    // The pair of texel centres straddling zero has asymmetric spacing.
    return 15. + (31.*sine + span)/(1. + span);
}

fn air_multiple(altitude: f32, sun_height: f32) -> vec3f {
    let column = 31. * saturate(altitude / air_medium.profile.x);
    let uv = (vec2f(column,air_multiple_row(sun_height)) + vec2f(0.5))/vec2f(64,48);
    return textureSampleLevel(air_table,air_sampler,uv,0.).rgb;
}

fn air_beam(surface: BodySurface, source: vec3f, mu: f32, column: f32) -> vec3f {
    let e = degrees(asin(clamp(mu,-1.,1.)));
    let visible = universe_self_shadow(0u,surface.local,source);
    return exp(-universe.lights[0].extinction_top.rgb * (universe_air_mass(e)*column)) * visible;
}

// The sun's light at a point between two faces: the light over each face by its share. `lobe`
// is the beam behind the body's true shadow, for the haze's narrow forward lobe. `beam` has a
// shadow as soft as the faces pass into each other, for what scatters evenly. With the soft one
// the sun would shine through the ground below an edge.
struct AirFaces { beam: vec3f, lobe: vec3f, multiple: vec3f }
fn air_faces(surface: BodySurface, weights: vec3f, other: vec3<bool>, altitude: f32, column: f32) -> AirFaces {
    let mu = dot(surface.up,universe.lights[0].sun_angle.xyz);
    let ext = universe.lights[0].extinction_top.rgb*column;
    let most = max(weights.x,max(weights.y,weights.z));
    let between = smoothstep(0.,0.2,1.-most);
    let dark = e5_dark_sine();
    var through = vec3f(0.);
    var multiple = vec3f(0.);
    for (var i = 0u; i < 3u; i++) {
        if weights[i] <= 0. { continue; }
        let sun = e5_face_sun(i,surface.local,other[i],weights[i] >= most,mu,between);
        through += weights[i]*exp(-ext*sun.y);
        if sun.x > dark { multiple += weights[i]*air_multiple(altitude,sun.x); }
    }
    // The chord through the body towards the sun, as in universe_slab, for both shadows.
    let slab = universe.lights[0].shadow.inner_slab;
    let radius = universe.lights[0].centre_radius.w-slab.y;
    let dir = e5_sun_local();
    let inv = 1./select(dir,vec3f(1e-12),abs(dir) < vec3f(1e-12));
    let a = (-vec3f(radius)-surface.local)*inv;
    let b = (vec3f(radius)-surface.local)*inv;
    let near = min(a,b);
    let far = max(a,b);
    let chord = max(min(far.x,min(far.y,far.z))-max(0.,max(near.x,max(near.y,near.z))),0.);
    let soft = 1.-smoothstep(0.,mix(slab.z,0.5*e5_face_width(),between),chord);
    let hard = 1.-smoothstep(0.,slab.z,chord);
    return AirFaces(through*soft,through*hard,multiple);
}

// Unit-area triangular night layer. Integrating between the slice edges
// keeps the 6e-9 zenith stable even when the layer is thinner than a step.
fn air_glow_integral(s: f32) -> f32 {
    let t = clamp(s,-1.,1.);
    return 0.5+t*(1.-0.5*abs(t));
}

fn air_glow(altitude: f32, ds: f32, ray_up: f32, sun_up: f32) -> vec3f {
    let top = air_medium.profile.x;
    if top <= 0. || ds <= 0. || sun_up >= -0.10452846 { return vec3f(0.); }
    let width = 0.04*top;
    let x = (altitude-0.85*top)/width;
    let span = 0.5*ds*abs(ray_up)/width;
    if abs(x) >= 1.+span { return vec3f(0.); }
    var density = max(0.,1.-abs(x));
    if span >= 0.001 {
        density = (air_glow_integral(x+span)-air_glow_integral(x-span))/(2.*span);
    }
    let night = 1.-smoothstep(-0.34202014,-0.10452846,sun_up);
    let tau = air_medium.extinction.rgb * air_medium.extinction.w;
    return (6e-9*night*density*ds/width)*exp(min(vec3f(16.),tau));
}

struct AirSources {
    sun: bool,
    moon: bool,
}

fn air_moon_up() -> bool {
    let up = universe.air.up_column.xyz;
    return dot(up,universe.lights[0].sun_angle.xyz) < -0.10452846
        && dot(up,e5_sky_moon_dir()) > 0. && any(e5_sky_moon_rgb() > vec3f(0.));
}

// The look of the air belongs to the sky over the ground. Straight down from high above it laid a
// blue veil over land that is green from space. There the air turns physical again. `p` lies on
// the sight line, relative to the eye.
fn air_look_down(look: E5Look, p: vec3f) -> E5Look {
    let high = smoothstep(1200.,6000.,universe.exposure_fill.z);
    if high <= 0. { return look; }
    let sine = -dot(p,universe.air.up_column.xyz)/max(length(p),1e-3);
    let keep = 1.-0.85*high*smoothstep(0.05,0.6,sine);
    return E5Look(vec4f(1.)+keep*(look.gain-vec4f(1.)),look.fill,look.mist*keep);
}

fn air_step(incoming: AirRay, p: vec3f, surface: BodySurface, ds: f32,
            sun_phase: vec2f, moon_phase: vec2f, sources: AirSources, local_fog: bool,
            visibility: vec2f, cloud: f32, glow: vec3f) -> AirRay {
    let altitude = surface.altitude;
    let rho = air_density(altitude);
    let fog = select(0., 2.5e-4*exp(-max(0.,altitude)/300.), local_fog) + cloud;
    let loss = air_medium.extinction.rgb*rho + vec3f(fog);
    let scattering = (air_medium.rayleigh.rgb+air_medium.mie.rgb)*rho + vec3f(0.9*fog);
    let column = universe_column(altitude,air_medium.profile.x);
    var source = vec3f(0.);
    if sources.sun {
        let sun_height = dot(surface.up,universe.lights[0].sun_angle.xyz);
        let sun = universe.lights[0].solar_rgb.rgb * universe_exact_eclipse(0u,p) * e5_solar_sky_gain();
        if e5_face_width() <= 0. || e5_single_face(surface.local) {
            // Keep this expression as it is: fixed-exposure frames are compared bit by bit.
            let sunlight = visibility.x*air_beam(surface,universe.lights[0].sun_angle.xyz,sun_height,column);
            let look = air_look_down(e5_single_look(surface.local,surface.up),p);
            let first = look.gain.rgb*air_medium.rayleigh.rgb*(rho*sun_phase.x)
                + (air_medium.mie.rgb*rho + vec3f(0.9*fog))*(look.gain.w*sun_phase.y + look.mist*0.07957747);
            source = sun * (first*sunlight + look.gain.rgb*scattering*air_multiple(altitude,sun_height));
        } else {
            let weights = e5_face_weights(surface.local);
            let other = e5_other_side(surface.local);
            let light = air_faces(surface,weights,other,altitude,column);
            let look = air_look_down(e5_look(weights,other),p);
            let haze = air_medium.mie.rgb*rho + vec3f(0.9*fog);
            let even = look.gain.rgb*air_medium.rayleigh.rgb*(rho*sun_phase.x) + haze*(look.mist*0.07957747);
            source = sun * (visibility.x*(even*light.beam + haze*(look.gain.w*sun_phase.y)*light.lobe)
                + look.gain.rgb*scattering*light.multiple);
        }
    }
    if sources.moon {
        let moon = e5_sky_moon_dir();
        let moon_height = dot(surface.up,moon);
        let moonlight = visibility.y*air_beam(surface,moon,moon_height,column);
        source += e5_sky_moon_rgb() * (air_source(moon_phase,rho,fog)*moonlight
            + scattering*air_multiple(altitude,moon_height));
    }
    let trans = exp(-loss*ds);
    let added = source * air_integral(loss,ds,trans) + glow * sqrt(trans);
    return AirRay(incoming.scatter + incoming.transmission * added,
                  incoming.transmission * trans, incoming.columns + vec2f(rho,fog)*ds);
}

// The box of the outermost possible level can contain kilometres of empty
// space at a corner. Find where the nearest supporting planes exchange axes
// on this chord. This guides node placement only. Heights, surface normals,
// extinction and the whole length of every segment still use the real medium.
fn air_contact_fraction(ray: vec3f, interval: vec2f) -> f32 {
    let cr = universe.lights[0].centre_radius;
    let p = body_unrotate(universe.lights[0].rotation,ray*interval.x-cr.xyz);
    let d = body_unrotate(universe.lights[0].rotation,ray*(interval.y-interval.x));

    // The maximum of six affine functions is convex. An interior minimum
    // occurs at a signed axis crossing or on a plateau. On flat tangents
    // prefer the point nearest the centre, preserving reflection symmetry.
    var contact = saturate(-dot(p,d)/max(dot(d,d),1e-20));
    let initial = abs(p+contact*d);
    var closest = max(initial.x,max(initial.y,initial.z));
    for (var k = 0u; k < 8u; k++) {
        var t = f32(k);
        if k >= 2u {
            let i = (k-2u)/2u;
            let j = (i+1u)%3u;
            let s = select(-1.,1.,(k&1u)!=0u);
            let slope = d[i]-s*d[j];
            if abs(slope) < 1e-10 { continue; }
            t = (s*p[j]-p[i])/slope;
            if t < 0. || t > 1. { continue; }
        }
        let a = abs(p+t*d);
        let extent = max(a.x,max(a.y,a.z));
        if extent < closest {
            contact = t;
            closest = extent;
        }
    }
    // A sky ray without a receiver may hit the solid body. Do not spend
    // samples at a mathematical minimum buried behind its surface.
    return select(contact,-1.,closest < cr.w-universe.lights[0].shadow.outer_shape.x);
}

// Squared distance to the contact on either side keeps the endpoints fixed.
// No additional surface samples, no truncation at a box or a reference face.
fn air_contact_spacing(f: f32, contact: f32) -> f32 {
    let delta = f-contact;
    let side = select(contact,1.-contact,delta >= 0.);
    return saturate(contact + delta*abs(delta)/max(side,1e-10));
}

// From inside the air, the outer cube can extend many kilometres past
// the rounded ceiling. Find the first outward crossing using the same
// level and directional derivative as the density field. The conservative
// slab remains the fallback for a tangent or an unconverged correction.
fn air_ceiling(ray: vec3f, far: f32) -> f32 {
    let cr = universe.lights[0].centre_radius;
    let origin = body_unrotate(universe.lights[0].rotation,-cr.xyz);
    let axis = body_unrotate(universe.lights[0].rotation,ray);
    let limit = cr.w + air_medium.profile.x;
    var t = far;
    for (var i = 0u; i < 5u; i++) {
        let surface = body_level_gradient(origin+t*axis,cr.w,universe.lights[0].shadow);
        let residual = surface.w-limit;
        if abs(residual) < 0.125 { return t; }
        let rate = dot(surface.xyz,axis);
        if rate <= 1e-6 { break; }
        t -= residual/rate;
        if t <= 0. || t > far { break; }
    }
    return far;
}

// Exit of a sight line from the planet's solar shadow. In the body's
// frame each entry and exit parameter of the solar slab ray is affine
// along the sight line. The first pair whose gap reaches half the slab
// softness gives the midpoint of the same penumbra as universe_slab.
fn air_sun_split(ray: vec3f, far: f32) -> f32 {
    let cr = universe.lights[0].centre_radius;
    let slab = universe.lights[0].shadow.inner_slab;
    let radius = cr.w-slab.y;
    let origin = body_unrotate(universe.lights[0].rotation,-cr.xyz);
    let axis = body_unrotate(universe.lights[0].rotation,ray);
    let sun = body_unrotate(universe.lights[0].rotation,universe.lights[0].sun_angle.xyz);
    let inv = 1./select(sun,vec3f(1e-10),abs(sun)<vec3f(1e-10));
    let a = (-vec3f(radius)-origin)*inv;
    let b = ( vec3f(radius)-origin)*inv;
    let lo = vec4f(min(a,b),0.);
    let hi = max(a,b)-vec3f(0.5*slab.z);
    let rate = vec4f(axis*inv,0.);
    if max(max(lo.x,lo.y),max(lo.z,0.)) >= min(hi.x,min(hi.y,hi.z)) {
        return far;
    }
    var end = far;
    for (var i = 0u; i < 4u; i++) {
        let closing = rate.xyz-vec3f(rate[i]);
        let length_m = (hi-vec3f(lo[i])) / max(closing,vec3f(1e-20));
        end = min(end,min(length_m.x,min(length_m.y,length_m.z)));
    }
    return end;
}

fn air_march(ray: vec3f, interval: vec2f, steps: u32, stop_at_ground: bool, fog: bool,
             sources: AirSources) -> AirRay {
    var result = air_vacuum();
    if interval.y <= interval.x || steps == 0u { return result; }
    let sun_phase = air_phase(dot(ray,universe.lights[0].sun_angle.xyz));
    let moon_phase = air_phase(dot(ray,e5_sky_moon_dir()));
    let ground = min(0.,universe.exposure_fill.z) - 0.5;
    var contact = -1.;
    var far = interval.y;
    var split = 1.;
    if stop_at_ground && !fog && universe.exposure_fill.z >= air_medium.profile.x {
        contact = air_contact_fraction(ray,interval);
    } else if stop_at_ground && !fog && interval.x == 0. &&
        (dot(ray,universe.air.up_column.xyz)>0. || e5_eye_between()) {
        // Near an edge a ray below the eye's own horizon can still leave over the next face.
        far = air_ceiling(ray,far);
        if sources.sun && (dot(universe.air.up_column.xyz,universe.lights[0].sun_angle.xyz) < 0. ||
                           e5_eye_between()) {
            split = air_sun_split(ray,far)/far;
        }
    }
    let inv_steps = 1./f32(steps);
    var start = interval.x;
    for (var i = 0u; i < steps; i++) {
        let f = f32(i+1u)*inv_steps;
        // Keep the near field and depth-bounded path on their original grids.
        var t = select(f*f*(3.-2.*f), (exp2(8.*f)-1.)/255., fog);
        if contact >= 0. {
            t = air_contact_spacing(f,contact);
        } else if split < 1. {
            // Spend half the existing samples in each segment. The two
            // grids meet at the shadow edge, even for a thin lit cap.
            let front = f <= 0.5;
            let phase = select(2.*f-1.,2.*f,front);
            let u = phase*phase*(3.-2.*phase);
            t = select(mix(split,1.,u),split*u,front);
        }
        let end = mix(interval.x,far,t);
        let ds = end-start;
        let p = ray*(start+0.5*ds);
        start = end;
        let surface = universe_surface(0u,p);
        if surface.altitude >= air_medium.profile.x { continue; }
        if stop_at_ground && surface.altitude < ground { break; }
        var glow = vec3f(0.);
        if sources.sun {
            glow = air_glow(surface.altitude,ds,dot(ray,surface.up),dot(surface.up,universe.lights[0].sun_angle.xyz));
        }
        result = air_step(result,p,surface,ds,sun_phase,moon_phase,sources,fog,vec2f(1.),0.,glow);
        if all(result.transmission < vec3f(1e-5)) { break; }
    }
    return result;
}

fn air_pre_expose(source: vec3f) -> vec3f {
    return clamp(source * universe.exposure_fill.x,vec3f(0.),vec3f(60000.));
}
