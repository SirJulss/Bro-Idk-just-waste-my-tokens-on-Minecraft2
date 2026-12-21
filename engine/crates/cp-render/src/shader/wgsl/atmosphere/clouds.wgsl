// Every function of the E5 shaders reads a uniform member by member, or takes the few values it
// needs. A whole record in a `let` or a parameter (a light, the frame, all cascades) is a copy of
// hundreds of bytes per call, and one that is then indexed has to stay in memory.
#include "voxel/common.wgsl"
#include "universe/light.wgsl"
#include "common/noise.wgsl"

// The sea of a cube body at a grazing view (see fs_lighting): the cosine of the view against
// the surface between which its ripples fade into a smear, the largest tilt along the view of
// that smear, and the root-mean-square slope of all ripples together (for the gloss of the
// mirror). The table of mirrored clouds filters over the same cone.
const SEA_GRAZING: vec2<f32> = vec2<f32>(0.1, 0.35);
const SEA_SMEAR: f32 = 0.025;
const RIPPLE_RMS: f32 = 0.046;

// First two E5 rows in the existing universe uniform. Airless Cinder deliberately
// uses the body's level and never divides by a reference air density.
fn e5_cloud_layer() -> vec4f {
    return bitcast<vec4f>(universe.reserved_tail[0]);
}

fn e5_cloud_fade() -> f32 {
    // In a live frame the layer also stands out behind the body's silhouette and shades the ground
    // below a rising eye. Then the cover that every body has from space takes over, at the sharpness of
    // the screen (universe/orbit.wgsl).
    // Before a neighbour takes over the environment that cover has replaced the layer.
    if e5_weather_code(0u) != 0u {
        let away = universe.exposure_fill.z/universe.lights[0].centre_radius.w;
        return (1. - smoothstep(1.5,3.,away)) * (1. - e5_handover());
    }
    return 1. - smoothstep(2000.,4000.,universe.exposure_fill.z);
}

// body_level_gradient, whose six rounded maxima all equal the largest coordinate over the
// interior of a face. The cloud layers lie where the cube already blends into the sphere, past
// that function's own shortcut, and a view ray needs the level some twenty times.
fn e5_shell_gradient(p:vec3f, radius:f32, shape:SelfShadow) -> vec4f {
    let s = shape.outer_shape;
    let q = abs(p);
    let extent = max(q.x,max(q.y,q.z));
    let middle = max(min(q.x,q.y),min(max(q.x,q.y),q.z));
    let t = (extent-radius-s.y)/s.z;
    if s.z <= 0. || extent-middle < 1.25*s.x || t <= 0. || t >= 1. {
        return body_level_gradient(p,radius,shape);
    }
    let r = length(p);
    let cube = select(vec3f(0.),sign(p),q==vec3f(extent));
    let u = select(t,(radius+s.y+s.z-extent)/s.z,t>0.5);
    let tail = u*u*u*fma(u,fma(6.,u,-15.),10.);
    let weight = select(tail,1.-tail,t>0.5);
    let slope = 30.*t*t*(1.-t)*(1.-t)/s.z;
    return vec4f(mix(cube,p/r,weight)+cube*(slope*(r-extent)),
                 select(fma(tail,r-extent,extent),fma(tail,extent-r,r),t>0.5));
}

fn e5_shell_level(p:vec3f, radius:f32, shape:SelfShadow) -> f32 {
    return e5_shell_gradient(p,radius,shape).w;
}

// The unrounded cube is a conservative outer bound of each positive
// equipotential. Start on its entry or exit face, never on a tangent
// extrapolated from the camera. Near a rounded corner that tangent can
// point past an entirely different face.
fn e5_cloud_boundary(p:vec3f, ray:vec3f, altitude:f32, entering:bool) -> f32 {
    let radius = universe.lights[0].centre_radius.w;
    let level = radius + altitude;
    let parallel = abs(ray) < vec3f(1e-10);
    if any(parallel & (abs(p) > vec3f(level))) { return -1.; }
    let inv = 1. / select(ray,vec3f(1.),parallel);
    let a = (-vec3f(level)-p)*inv;
    let b = ( vec3f(level)-p)*inv;
    let near = select(min(a,b),vec3f(-1e20),parallel);
    let far = select(max(a,b),vec3f(1e20),parallel);
    let begin = max(0.,max(near.x,max(near.y,near.z)));
    let end = min(far.x,min(far.y,far.z));
    if begin > end { return -1.; }

    var t = select(end,begin,entering);
    let shape = universe.lights[0].shadow.outer_shape;
    if !entering && altitude>shape.y && shape.z>0. {
        // At a corner the outer blend can lift even the unrounded box by
        // hundreds of metres. Estimate its inset from the existing quintic
        // at the box exit, holding the radial distance fixed. This is only
        // an initial guess. Keep the original bounds for all corrections.
        let u = saturate((altitude-shape.y)/shape.z);
        let weight = u*u*u*(10.-15.*u+6.*u*u);
        let derivative = 30.*u*u*(1.-u)*(1.-u)/shape.z;
        let delta = max(0.,length(p+t*ray)-level);
        let inset = weight*delta/max(1.,1.-weight+delta*derivative);
        let shifted = far - inset*abs(inv);
        let guess = min(shifted.x,min(shifted.y,shifted.z));
        if guess>begin { t = min(guess,end); }
    }
    // Four bounded corrections with the exact directional derivative.
    // On the flat part of a face the very first evaluation is exact.
    for (var i = 0u; i<4u; i++) {
        let surface = e5_shell_gradient(p+t*ray,radius,universe.lights[0].shadow);
        let error = surface.w-level;
        if abs(error) <= 0.025 { return t; }
        let slope = dot(surface.xyz,ray);
        if select(slope,-slope,entering) <= 1e-7 {
            // The inset can put a nearly tangential exit before its minimum.
            if i==0u && !entering && t<end { t = end; continue; }
            return -1.;
        }
        t = clamp(t-error/slope,begin,end);
    }
    // A ray from above can graze the bounding cube but miss its round shell.
    if entering && abs(e5_shell_level(p+t*ray,radius,universe.lights[0].shadow)-level) > 0.5 {
        return -1.;
    }
    return t;
}

fn e5_cloud_mark(p:vec3f, ray:vec3f, layer:vec4f, surface:vec4f) -> f32 {
    let radius = universe.lights[0].centre_radius.w;
    let mid = 0.5*(layer.x+layer.y);
    let delta = surface.w-(radius+mid);
    let slope = dot(surface.xyz,ray);
    if abs(delta) <= 0.5*(layer.y-layer.x) && delta*slope >= 0. { return 0.; }
    if delta>0. && slope>=0. { return -1.; }
    return e5_cloud_boundary(p,ray,mid,delta>0.);
}

// Shadow rays and the C26 body-fixed mark use exactly the same mid-level.
fn e5_cloud_hit(p:vec3f, ray:vec3f, layer:vec4f) -> f32 {
    let surface = e5_shell_gradient(p,universe.lights[0].centre_radius.w,universe.lights[0].shadow);
    return e5_cloud_mark(p,ray,layer,surface);
}

// First traversed chord in metres. The three lanes are entry, exit and
// the mid-shell mark. At a tangent only the outer half may be crossed.
// A camera inside starts at zero even if looking away from the midpoint.
fn e5_cloud_span(p:vec3f, ray:vec3f, layer:vec4f) -> vec3f {
    let radius = universe.lights[0].centre_radius.w;
    let at = e5_shell_gradient(p,radius,universe.lights[0].shadow);
    let height = at.w-radius;
    let slope = dot(at.xyz,ray);
    var begin = 0.;
    var end = -1.;
    if height < layer.x {
        begin = e5_cloud_boundary(p,ray,layer.x,false);
    } else {
        if height > layer.y {
            if slope>=0. { return vec3f(0.); }
            begin = e5_cloud_boundary(p,ray,layer.y,true);
        }
        if slope < 0. { end = e5_cloud_boundary(p,ray,layer.x,true); }
    }
    if begin<0. { return vec3f(0.); }
    if end<0. { end = e5_cloud_boundary(p,ray,layer.y,false); }
    if end<=begin { return vec3f(0.); }
    if height < layer.x {
        // From below, the mark lies close to the middle of the chord. The search from the eye
        // remains for a ray that turns round inside the layer.
        let level = radius+0.5*(layer.x+layer.y);
        var t = 0.5*(begin+end);
        for (var i = 0u; i<3u; i++) {
            let surface = e5_shell_gradient(p+t*ray,radius,universe.lights[0].shadow);
            let error = surface.w-level;
            if abs(error) <= 0.025 { return vec3f(begin,end,t); }
            t -= error/dot(surface.xyz,ray);
            if !(t>begin && t<end) { break; }
        }
    }
    let mid = e5_cloud_mark(p,ray,layer,at);
    let mark = select(0.5*(begin+end),mid,mid>begin && mid<end);
    return vec3f(begin,end,mark);
}

// Whether any ray can meet the layer. Map views (header.w) show none.
fn e5_clouds_visible() -> bool {
    return universe.header.w == 0u && e5_cloud_layer().z > 0. && e5_cloud_fade() > 0.;
}

// The layer's light on its way into a half-float target, bounded like the air and the sky
// (air_pre_expose). An infinite texel would spread over every pixel that filters it.
fn e5_cloud_store(light:vec3f) -> vec3f {
    return clamp(light,vec3f(0.),vec3f(60000.));
}

// Below half the air top the sky takes its air from the directional table, so the aerial
// pass's scattering target is free on sky texels. Airless bodies have no scattering at all.
fn e5_sky_tabled() -> bool {
    let top = universe.lights[0].extinction_top.w;
    return top <= 0. || universe.exposure_fill.z < 0.5*top;
}

// Towards the horizon the layer's rows narrow to two or three pixels. Below this sine of the
// elevation a half-resolution texel holds the cover of both its render rows.
const E5_CLOUD_ROWS: f32 = 0.35;

// The space below the layer is convex: no sight line between two points a metre or more
// under its lower boundary meets it. Spares the sea and the land the search for the span.
fn e5_under_clouds(point:vec3f) -> bool {
    let base = e5_cloud_layer().x - 1.;
    return universe.exposure_fill.z < base && universe_near_surface(point).altitude < base;
}

// A non-sky receiver can use the density already integrated into the first
// 8 km of the froxel volume. Sky and stellar extinction use the analytic
// layer along the entire ray. No volume survives above the air top.
fn e5_cloud_front(sky:bool, slices:u32, eye_m:f32, top_m:f32) -> f32 {
    return select(0.,8000.,!sky && slices>0u && top_m>0. && eye_m<top_m);
}

fn e5_cloud_clip(span:vec3f, limits:vec2f) -> vec3f {
    let a = max(span.x,limits.x);
    let b = min(span.y,limits.y);
    if b<=a { return vec3f(0.); }
    return vec3f(a,b,select(0.5*(a+b),span.z,span.z>a && span.z<b));
}

// Smooth noise in 0..1 on the corners of a cubic lattice, with the same hash as value_noise.
// The layer is a shell around a cube. A field over space has no seam where two faces meet and
// no stretched projection where the shell bends, which a pattern per face shows as a crease.
const LATTICE_Z: u32 = 0xcb1ab31fu;
fn e5_cloud_noise(p:vec3f) -> f32 {
    let cell = floor(p);
    let f = p-cell;
    let w = f*f*(3.-2.*f);
    let i = bitcast<vec3u>(vec3i(cell));
    let x = i.x*LATTICE_X;
    let y = i.y*LATTICE_Y;
    let z = i.z*LATTICE_Z;
    let x1 = x+LATTICE_X;
    let y1 = y+LATTICE_Y;
    let z1 = z+LATTICE_Z;
    let a = mix(vec4f(lattice_hash(x^z,y),lattice_hash(x^z,y1),lattice_hash(x^z1,y),lattice_hash(x^z1,y1)),
                vec4f(lattice_hash(x1^z,y),lattice_hash(x1^z,y1),lattice_hash(x1^z1,y),lattice_hash(x1^z1,y1)),w.x);
    let b = mix(a.xz,a.yw,w.y);
    return mix(b.x,b.y,w.z);
}

// One weather per body (LICHT §6.7). The clouds over the ground and the cover seen from space are
// the same field, read at two distances. `seed` shifts the pattern, `radius` is the half edge,
// `edge` the weather above which there is cloud. A radius of zero marks a frame at fixed
// exposure, which keeps the even weather its references were taken with.
struct E5Weather { seed: vec3f, radius: f32, edge: f32 }

// Packed by cp-app's CloudTable::weather_code, one word per body with a layer, in the order of the
// slots in the mask. The word holds nothing about the slot: a body keeps its weather when it
// becomes the one around the camera. Zero is a clear sky.
// Bits 0-6 edge, 7 closed, 8-19 square roots of the colour, 20-24 width, 25-28 height, 29-31 seed.
fn e5_weather_code(slot:u32) -> u32 {
    let mask = universe.reserved_header[5].w;
    if ((mask>>slot)&1u) == 0u { return 0u; }
    let rank = countOneBits(mask&((1u<<slot)-1u));
    return universe.reserved_tail[14u+((rank>>2u)&1u)][rank&3u];
}

fn e5_weather(code:u32, radius:f32) -> E5Weather {
    let mark = code>>20u;
    return E5Weather(vec3f(3.71,1.37,2.93)*f32(mark>>9u)+vec3f(0.83,2.17,1.39)*f32(mark&31u),
                     radius,0.05+0.8*f32(code&127u)/127.);
}

// The weather of the body around the camera.
fn e5_weather_here() -> E5Weather {
    let code = e5_weather_code(0u);
    if code == 0u { return E5Weather(vec3f(0.),0.,e5_cloud_threshold(e5_cloud_layer())); }
    return e5_weather(code,universe.lights[0].centre_radius.w);
}

// Weather at body scale, mean 0: fronts and clear stretches of 4 to 9 km on Heimat. Two broad
// fields bend the domain into swirls, and each octave carries the next along, which draws the
// edges out into streaks. Bands lie askew, or they would ring the cube like a box.
// cp-app's weather.rs is the same function for the CPU.
// How far from an edge of the cube the weather thins out, in half edges: least, and at most more.
const E5_EDGE_INSET: vec2f = vec2f(0.03,0.17);
fn e5_weather_region(local:vec3f, weather:E5Weather, closed:bool) -> f32 {
    if weather.radius <= 0. { return 0.; }
    let axis = vec3f(0.36,0.8,0.48);
    let p = local/weather.radius;
    let shift = weather.seed+vec3f(3.7,8.5,2.6);
    // Both bends are independent. Keep them out of the recurrence of the two bands.
    let at = 1.15*p+shift;
    let bend = vec2f(e5_cloud_noise(at),e5_cloud_noise(at.yzx+17.3))-0.5;
    var q = p+0.9*vec3f(bend,-0.6*(bend.x+bend.y));
    q += (0.4*dot(axis,q))*axis;
    let first = e5_cloud_noise(q*2.2+1.7*shift)-0.5;
    q += (0.5*first)*vec3f(1.,-0.5,0.8);
    let v = e5_cloud_noise(q*(2.2*2.07)+1.7*shift+5.3)-0.5;
    let sum = first+0.6*v;
    // The layer ends where the shell bends over an edge of the cube. A cloud that reached it would
    // end there in a straight line, from the ground as from above. The weather thins out before
    // it, in some places close to the edge and in others far inside, as the last octave runs. A
    // closed layer only breaks up there. Without any cloud it would wear a frame, as seen from space.
    let q_abs = abs(p);
    let outer = max(q_abs.x,max(q_abs.y,q_abs.z));
    let inner = max(min(q_abs.x,q_abs.y),min(max(q_abs.x,q_abs.y),q_abs.z));
    let inset = E5_EDGE_INSET.x+E5_EDGE_INSET.y*saturate(0.5+1.7*v);
    let thin = 1.-smoothstep(0.,inset,outer-inner);
    // A closed layer leaves only a few openings. Broad weather gathers them, but opens no gap.
    return sum*select(0.95,0.42,closed)-thin*select(1.,0.25,closed);
}

// The even weather of a frame at fixed exposure, kept to the bit: its references were taken with
// it. Two octaves place the heaps, a wider one gathers them a little.
fn e5_cloud_even(local:vec3f, layer:vec4f, footprint:f32, octaves:u32) -> f32 {
    let seed = universe.reserved_tail[1].w;
    var p = local*(1.4/layer.w) + vec3f(f32(seed&1023u),f32((seed>>10u)&1023u),f32(seed>>20u))*1.37;
    // Wide stretches of weather gather the heaps into fields, as seen from a height.
    var sum = 0.3*(e5_cloud_noise(0.17*p+vec3f(31.7,8.3,19.1))-0.5);
    var amplitude = 0.65;
    var frequency = 1.4;
    // A closed layer shows its relief in the folds alone. They are deeper and wider there.
    // X depth, Y softness of the fold, Z the mean of its root.
    let fold = select(vec3f(1.,0.02,0.35),vec3f(1.8,0.07,0.43),layer.z>=0.9);
    var keep = 1.;
    for (var i = 0u; i<octaves; i++) {
        if i==2u {
            let edge = e5_cloud_threshold(layer);
            keep = smoothstep(edge-0.08,edge+0.04,0.5+sum);
        }
        let sharp = keep*saturate(1.5-2.*footprint*frequency);
        if sharp<=0. { break; }
        let v = e5_cloud_noise(p)-0.5;
        // Round heaps with folds between them.
        sum += amplitude*sharp*select(fold.x*(sqrt(4.*v*v+fold.y)-fold.z),v,i<2u);
        amplitude *= select(0.45,0.54,i==0u);
        let grow = select(2.3,2.,i==0u);
        frequency *= grow;
        p = grow*vec3f(0.8*p.x+0.6*p.z,p.y,0.8*p.z-0.6*p.x).yzx + vec3f(5.3,1.7,9.2);
    }
    return 0.5+sum;
}

fn e5_cloud_axes(p:vec3f) -> vec3f {
    return vec3f(dot(p,vec3f(0.36,0.48,-0.8)),dot(p,vec3f(-0.8,0.6,0.)),dot(p,vec3f(0.48,0.64,0.6)));
}

// The weather at a body-fixed point, X, and how far the octaves that the footprint swallows would
// have spread it, Y. Two octaves place the clouds in the broad weather, the finer ones fold their
// edges into rounded billows. They fade out in the clear sky, where they would leave specks.
fn e5_cloud_weather(local:vec3f, layer:vec4f, weather:E5Weather, region:f32, footprint:f32, octaves:u32) -> vec2f {
    if weather.radius <= 0. { return vec2f(e5_cloud_even(local,layer,footprint,octaves),0.); }
    // Far below the threshold no heap can stand. A clear stretch costs the broad weather alone.
    var keep = smoothstep(-0.44,-0.34,0.5+region-weather.edge);
    if keep <= 0. { return vec2f(0.5+region,0.); }
    // Turned against the faces, or a face would cut the noise along its lattice and show a weave.
    let turned = e5_cloud_axes(local);
    var p = turned*(1.4/layer.w) + weather.seed*1.37;
    var sum = region;
    var amplitude = 0.65;
    var frequency = 1.4;
    // A closed layer shows its relief in the folds alone. They are deeper and wider there.
    // X depth, Y softness of the fold, Z the mean of its root.
    let fold = select(vec3f(1.,0.02,0.35),vec3f(1.8,0.07,0.43),layer.z>=0.9);
    var lost = 0.;
    for (var i = 0u; i<octaves; i++) {
        if i==2u { keep *= smoothstep(weather.edge-0.08,weather.edge+0.04,0.5+sum); }
        if keep<=0. { break; }
        let clear = saturate(1.5-2.*footprint*frequency);
        let sharp = keep*clear;
        let blurred = amplitude*keep*(1.-clear);
        lost += blurred*blurred;
        if sharp > 0. {
            let v = e5_cloud_noise(p)-0.5;
            // Round heaps with folds between them.
            sum += amplitude*sharp*select(fold.x*(sqrt(4.*v*v+fold.y)-fold.z),v,i<2u);
        }
        amplitude *= select(0.45,0.54,i==0u);
        let grow = select(2.3,2.,i==0u);
        frequency *= grow;
        p = grow*vec3f(0.8*p.x+0.6*p.z,p.y,0.8*p.z-0.6*p.x).yzx + vec3f(5.3,1.7,9.2);
    }
    return vec2f(0.5+sum,0.3*sqrt(lost));
}

// The even weather of a frame at fixed exposure: its broad octaves spread about 0.148 around one
// half, and the logistic curve turns the wanted share of the sky into a threshold. Heimat's row
// keeps E4's convention, in which 0.54 is the clear share. Live frames upload theirs.
fn e5_cloud_threshold(layer:vec4f) -> f32 {
    let cover = clamp(select(layer.z,0.6*(1.-layer.z),universe.reserved_tail[1].w==0u),0.001,0.999);
    return 0.5+0.082*log((1.-cover)/cover);
}

// X cover for transmission, Y thickness from the edge (0) to the core (1), Z raw weather for the
// finite difference towards the sun. Heaps narrow upwards from a level base, closed layers do not.
fn e5_cloud_field(local:vec3f, layer:vec4f, weather:E5Weather, region:f32, footprint:f32, octaves:u32, height:f32) -> vec3f {
    let value = e5_cloud_weather(local,layer,weather,region,footprint,octaves);
    if layer.z>=1. { return vec3f(1.,1.,value.x); }
    let closed = layer.z>=0.9;
    if weather.radius <= 0. {
        let even = e5_cloud_threshold(layer)+select(0.12*height*height,0.,closed);
        return vec3f(smoothstep(even-0.045,even+select(0.095,0.16,closed),value.x),
                     saturate((value.x-even)/select(0.2,0.5,closed)),value.x);
    }
    let edge = weather.edge+select(0.12*height*height,0.,closed);
    return vec3f(smoothstep(edge-0.045-value.y,edge+select(0.095,0.16,closed)+value.y,value.x),
                 saturate((value.x-edge)/select(0.2,0.5,closed)),value.x);
}

fn e5_cloud_cover(local:vec3f,layer:vec4f,footprint:f32,octaves:u32) -> f32 {
    let weather = e5_weather_here();
    let region = e5_weather_region(local,weather,layer.z>=0.9);
    return e5_cloud_field(local,layer,weather,region,footprint,octaves,0.35).x;
}

// Share of the sun that full cover keeps from the ground. A white layer scatters a quarter down,
// dark ash absorbs most of that too. CloudTable::ceiling tells the eye's meter the same.
fn e5_cloud_block() -> f32 {
    let tint = bitcast<vec3f>(universe.reserved_tail[1].xyz);
    let dark = saturate(1.-max(tint.x,max(tint.y,tint.z)));
    return 0.75+0.17*dark*dark;
}

fn e5_cloud_shadow(position: vec3f, sun: vec3f) -> f32 {
    let layer = e5_cloud_layer();
    if layer.z <= 0. || e5_cloud_fade() <= 0. { return 1.; }
    let origin = body_unrotate(universe.lights[0].rotation,position-universe.lights[0].centre_radius.xyz);
    let ray = body_unrotate(universe.lights[0].rotation,sun);
    let radius = universe.lights[0].centre_radius.w;
    let surface = e5_shell_gradient(origin,radius,universe.lights[0].shadow);
    // At night the air's solar term is zero. Below -1 degree so is the
    // receiver's direct beam (universe_clear_sun). Keep the lookup if
    // e5_eye_floor still uses its shadow for light returned by the ground.
    let live = e5_weather_code(0u)!=0u;
    if live && e5_solar_sky_gain()==0. && universe.lights[6].shadow.inner_slab.w==0.
        && dot(surface.xyz,ray)<-0.02*length(surface.xyz) { return 1.; }
    let t = e5_cloud_mark(origin,ray,layer,surface);
    if t < 0. { return 1.; }
    let p = origin + t*ray;
    // From below the ray exits the shell, so the entire column counts.
    // Only a receiver inside or above the layer needs the normal at the hit.
    var fraction = 1.;
    if surface.w>=radius+layer.x || !live {
        let at = e5_shell_gradient(p,radius,universe.lights[0].shadow);
        let h = saturate((surface.w-radius-layer.x)/(layer.y-layer.x));
        fraction = select(1.-h,h,dot(at.xyz,ray)<0.);
    }
    let cover = e5_cloud_cover(p,layer,0.,3u);
    return 1. - e5_cloud_block()*cover*e5_cloud_fade()*fraction;
}

// Normalised vertical density envelope shared by froxels and view rays.
const E5_CLOUD_SHOULDER: f32 = 0.15;

fn e5_cloud_profile(h:f32) -> f32 {
    return smoothstep(0.,E5_CLOUD_SHOULDER,min(h,1.-h));
}

// Integral from the lower boundary. A smoothstep shoulder contributes
// half its thickness. The second shoulder is the reflection of the first.
fn e5_cloud_primitive(h:f32) -> f32 {
    let edge = E5_CLOUD_SHOULDER;
    let x = min(h,1.-h);
    let u = saturate(x/edge);
    let ramp = edge*u*u*u*(1.-0.5*u);
    let low = select(ramp,x-0.5*edge,x>=edge);
    return select(low,1.-edge-low,h>0.5);
}

// Exact for an affine height, in either direction. A horizontal segment
// uses the local limit. Below 0.001 layer thickness the midpoint error
// is under 0.000012 and avoids cancellation of two nearly equal integrals.
fn e5_cloud_mean(a:f32, b:f32) -> f32 {
    if abs(b-a)<0.001 { return e5_cloud_profile(0.5*(a+b)); }
    return saturate((e5_cloud_primitive(b)-e5_cloud_primitive(a))/(b-a));
}

// Mean envelope in each half of a clipped chord. The two weather taps
// already supply heights at 1/4 and 3/4. Use the actual entry, middle and
// exit levels to integrate four segments. The middle serves both halves,
// so the method also follows a ray which grazes a single interface.
fn e5_cloud_envelope(start:vec3f, chord:vec3f, layer:vec4f, taps:vec2f) -> vec2f {
    let radius = universe.lights[0].centre_radius.w;
    let width = layer.y-layer.x;
    let stride = 0.25*chord;
    var mean = vec2f(0.);
    var point = start;
    var height = 0.;
    var slope = 0.;
    for (var k = 0u; k<4u; k++) {
        // 0 -> 1/4, 1/2 -> 1/4, 1/2 -> 3/4, 1 -> 3/4.
        if k != 2u {
            point = start + (0.5*f32((k+1u)/2u))*chord;
            let surface = e5_shell_gradient(point,radius,universe.lights[0].shadow);
            height = saturate((surface.w-radius-layer.x)/width);
            slope = dot(surface.xyz,stride)/width;
        }
        let side = select(1.,-1.,(k&1u)!=0u);
        let tap = taps[k/2u];
        // At a rounded edge a quarter can climb steeply over its last
        // few metres. Compare the tangent to the secant. Above 1/10 of
        // a shoulder, slide one geometric knot up to one shoulder away
        // or the segment midpoint. No extra weather or detail evaluation.
        let edge = E5_CLOUD_SHOULDER;
        let bend = abs(side*slope-(tap-height));
        var average: f32;
        if bend > 0.1*edge {
            let u = smoothstep(0.1*edge,edge/3.,bend)*edge/max(2.*edge,abs(slope));
            let level = e5_shell_level(point+(side*u)*stride,radius,universe.lights[0].shadow);
            let h = saturate((level-radius-layer.x)/width);
            average = mix(e5_cloud_mean(h,tap),e5_cloud_mean(height,h),u);
        } else {
            average = e5_cloud_mean(height,tap);
        }
        mean[k/2u] += 0.5*average;
    }
    return mean;
}

// How far a live frame's eye has risen above the layer, which it then sees as e5_cloud_below.
fn e5_cloud_above() -> f32 {
    if e5_weather_code(0u) == 0u { return 0.; }
    let top = e5_cloud_layer().y;
    return smoothstep(top,top+300.,universe.exposure_fill.z);
}

// Fraction of a live eye's view that resolves the inside of the layer. The taper leaves
// the view at either boundary identical to the one from just outside.
fn e5_cloud_within() -> f32 {
    if e5_weather_code(0u)==0u { return 0.; }
    let layer = e5_cloud_layer();
    let h = (universe.exposure_fill.z-layer.x)/(layer.y-layer.x);
    return smoothstep(0.,0.2,min(h,1.-h));
}

// White of a sunlit cloud. From below it means brighter than the sky, about four times a white
// wall (A). From above the tops fill the view beside the lit ground. They come down towards the
// brightness of such a wall, or no relief would be left in them.
// Far away heaps have to stand out against snow and ice. A closed layer fills the picture.
fn e5_cloud_far(closed:bool) -> f32 { return select(0.52,0.42,closed); }
fn e5_cloud_white() -> f32 {
    let eye = universe.exposure_fill.z;
    if e5_weather_code(0u) == 0u { return mix(0.28,0.95,1.-smoothstep(2000.,20000.,eye)); }
    // The meter has already left the ground's shade at the base. Inside, the beam
    // lights a diffuse surface (irradiance / pi), without the gain of a backlit base.
    let layer = e5_cloud_layer();
    let diffuse = smoothstep(layer.x,0.5*(layer.x+layer.y),eye);
    let near = mix(mix(0.95,0.318309886,diffuse),0.45,e5_cloud_above());
    return mix(near,e5_cloud_far(layer.z>=0.9),smoothstep(2000.,12000.,eye));
}

// Additional grey extinction, in inverse metres, inside the actual layer, for the froxels of a
// frame at fixed exposure. Their air has no light of its own for a cloud: it turned blue, in the
// steps of the slices. A live frame reads the layer along its sight lines instead (cs_aerial).
fn e5_cloud_inside(surface: BodySurface) -> f32 {
    if e5_weather_code(0u) != 0u { return 0.; }
    let layer = e5_cloud_layer();
    if layer.z<=0. || surface.altitude<=layer.x || surface.altitude>=layer.y || e5_cloud_fade()<=0. {
        return 0.;
    }
    let t = (surface.altitude-layer.x)/(layer.y-layer.x);
    let envelope = e5_cloud_profile(t);
    return 3.*envelope*e5_cloud_cover(surface.local,layer,0.,3u)*e5_cloud_fade()/(layer.y-layer.x);
}

// The standard 300 m layer has optical depth 0.075 even on a world
// whose entire green column is only 0.03. In thin air and low sunlight,
// limit that extra neutral haze to 6% of the body's vertical column.
// The volume and the analytic fallback must use the same coefficient.
fn e5_ground_fog_share() -> f32 {
    if e5_face_width() <= 0. { return 1.; }
    let tau = universe.lights[0].extinction_top.g;
    let height = dot(universe.air.up_column.xyz, universe.lights[0].sun_angle.xyz);
    let day = smoothstep(-0.04,0.08,height);
    let strength = day * (1.-smoothstep(0.35,0.65,height)*smoothstep(0.03,0.075,tau));
    return mix(1.,min(1.,0.8*tau),strength);
}

// A vertical column fraction difference gives mean molecular extinction
// per metre. The second term is the analytic integral of §6.3's ground fog.
// A one-metre derivative avoids cancellation on a horizontal segment.
fn e5_air_column_rate(h0:f32,h1:f32,air:vec4f,fog_share:f32) -> vec3f {
    let lo = max(0.,min(h0,h1));
    let hi = max(lo+1.,max(h0,h1));
    let gas = universe_column(lo,air.w)-universe_column(hi,air.w);
    let fog = (0.075 * e5_ground_fog_share()) * (exp(-lo/300.)-exp(-hi/300.));
    return (air.rgb*gas + vec3f(fog*fog_share))/(hi-lo);
}

// A subpixel terrain sample may be surrounded by sky in the reduced
// aerial buffer. Recompute the optical column only to the actual receiver.
// Clip away the vacuum before taking samples, including for orbital rays.
fn e5_surface_transmission(ray:vec3f, distance_m:f32, fog_end_m:f32) -> vec3f {
    let air = universe.lights[0].extinction_top;
    if distance_m<=0. || air.w<=0. { return vec3f(1.); }
    let radius = universe.lights[0].centre_radius.w;
    let eye = body_unrotate(universe.lights[0].rotation,-universe.lights[0].centre_radius.xyz);
    let d = body_unrotate(universe.lights[0].rotation,ray);
    let inv = 1./select(d,vec3f(1e-15),abs(d)<vec3f(1e-15));
    let a = (-vec3f(radius+air.w)-eye)*inv;
    let b = ( vec3f(radius+air.w)-eye)*inv;
    let lo = min(a,b);
    let hi = max(a,b);
    let start = max(0.,max(lo.x,max(lo.y,lo.z)));
    let end = min(distance_m,min(hi.x,min(hi.y,hi.z)));
    if end<=start { return vec3f(1.); }
    var h = e5_shell_level(eye+d*start,radius,universe.lights[0].shadow)-radius;
    var depth = vec3f(0.);
    let step = (end-start)/8.;
    for (var k=0u; k<8u; k++) {
        let t = start+step*f32(k);
        let next = e5_shell_level(eye+d*(t+step),radius,universe.lights[0].shadow)-radius;
        let fog = saturate((fog_end_m-t)/step);
        depth += e5_air_column_rate(h,next,air,fog)*step;
        h = next;
    }
    return exp(-max(depth,vec3f(0.)));
}

fn e5_cloud_air_t(h0:f32,hm:f32,h1:f32,distance_m:f32) -> vec3f {
    let air = universe.lights[0].extinction_top;
    if air.w <= 0. || distance_m<=0. { return vec3f(1.); }
    let rate = e5_air_column_rate(h0,hm,air,1.)+e5_air_column_rate(hm,h1,air,1.);
    return exp(-max(vec3f(0.),rate)*(0.5*distance_m));
}

struct E5CloudTap {
    up:vec3f,
    height:f32,
    density:f32,
    core:f32,
    weather:f32,
}

fn e5_cloud_sample(local:vec3f,layer:vec4f,weather:E5Weather,region:f32,footprint:f32) -> E5CloudTap {
    let radius = universe.lights[0].centre_radius.w;
    let surface = e5_shell_gradient(local,radius,universe.lights[0].shadow);
    let up = normalize(surface.xyz);
    let h = saturate((surface.w-radius-layer.x)/(layer.y-layer.x));
    let field = e5_cloud_field(local,layer,weather,region,footprint,5u,h);
    return E5CloudTap(up,h,field.x,field.y,field.z);
}

// Layers::pack samples the terrain irradiance table at the layer midpoint.
// Four vec4s per colour store all sixteen bins in sine of elevation. This
// also serves the far-body path, which has no atmosphere texture binding.
fn e5_cloud_bin(i:u32) -> vec3f {
    let row = 2u + i/4u;
    let c = i%4u;
    return bitcast<vec3f>(vec3u(universe.reserved_tail[row][c],
                                universe.reserved_tail[row+4u][c],
                                universe.reserved_tail[row+8u][c]));
}

fn e5_cloud_irradiance(sine:f32) -> vec3f {
    let y = 15.*saturate(0.5+0.5*sine);
    let i = u32(y);
    return mix(e5_cloud_bin(i),e5_cloud_bin(min(i+1u,15u)),fract(y));
}

// Match e5_sky_diffuse at each cloud tap. The beam and the reflected
// beam are unexposed. Convert irradiance to radiance, add airglow and
// apply P exactly once. Airless bodies have a zero irradiance table.
fn e5_cloud_diffuse(point:vec3f,local_up:vec3f) -> vec3f {
    let up = body_rotate(universe.lights[0].rotation,local_up);
    let sine = dot(up,universe.lights[0].sun_angle.xyz);
    var flux = e5_cloud_irradiance(sine) * universe.lights[0].solar_rgb.rgb * universe_exact_eclipse(0u,point)
        * e5_solar_sky_gain() * e5_fill_gain();
    let moon = dot(up,e5_sky_moon_dir());
    if sine < -0.10452846 && moon > 0. {
        flux += e5_cloud_irradiance(moon) * e5_sky_moon_rgb();
    }
    return (flux * 0.318309886 + vec3f(6e-9)) * universe.exposure_fill.x;
}

// The sun at the height of the layer, pre-exposed. It has crossed less air than the beam on the
// ground, and the edge of the cube hides it later: clouds glow on after sunset.
fn e5_cloud_beam(local:vec3f, up:vec3f, sun:vec3f, point:vec3f) -> vec3f {
    let air = universe.lights[0].extinction_top;
    let elevation = degrees(asin(clamp(dot(up,sun),-1.,1.)));
    let altitude = 0.5*(e5_cloud_layer().x+e5_cloud_layer().y);
    let loss = air.rgb*(universe_air_mass(elevation)*universe_column(altitude,air.w));
    let visible = universe_slab(local,sun,universe.lights[0].centre_radius.w-universe.lights[0].shadow.inner_slab.y,
                                40.*universe.lights[0].shadow.inner_slab.z);
    return universe.lights[0].solar_rgb.rgb*exp(-loss)*universe_exact_eclipse(0u,point)
        * (visible*universe.exposure_fill.x*e5_solar_sky_gain());
}

// Two-stream light through a layer of water drops. Its sunlit side is white. Of the light at
// the top of a column the share 1/(1+0.11 t) arrives at its base, t the optical thickness, so
// thin edges shine through and the cores have grey undersides. `shade` is the cloud between this
// place and the sun (e5_cloud_shade). Light that crosses a tinted layer takes its colour on
// several times, so the cores of ash and sulphur are darker and fuller than their edges.
fn e5_cloud_light(beam:vec3f, sun:vec3f, ray:vec3f, tap:E5CloudTap, shade:f32, point:vec3f) -> vec3f {
    let elevation = dot(sun,tap.up);
    let low = 1.-smoothstep(0.05,0.4,elevation);
    let mu = clamp(dot(ray,sun),-1.,1.);
    let forward = 0.5+0.5*mu;
    let phase = mix(1.,0.2+0.3*forward*forward,low);
    let base = 1./(1.+0.11*select(20.,70.,e5_cloud_layer().z>=0.9)*tap.core);
    // A low sun shines under the layer and lights the whole height alike.
    let share = mix(mix(base,1.,tap.height*tap.height),1.2*mix(1.,base,0.5),low);
    // Under broken cover much of the light comes in through the gaps beside the heaps.
    let side = 1./(1.+mix(select(2.,5.,e5_cloud_layer().z<0.6),26.,low)*shade);
    let lining = pow(max(0.,mu),8.)*(1.-tap.core);
    let white = e5_cloud_white();
    let sky = e5_cloud_diffuse(point,tap.up);
    // Approximate diffuse ground return by the same incident sky and
    // the mean face albedo, blending continuously across rounded corners.
    let w = tap.up*tap.up;
    let albedo = w.x*universe.face_albedo[0][u32(tap.up.x<0.)].rgb
               + w.y*universe.face_albedo[0][2u+u32(tap.up.y<0.)].rgb
               + w.z*universe.face_albedo[0][4u+u32(tap.up.z<0.)].rgb;
    let tint = bitcast<vec3f>(universe.reserved_tail[1].xyz);
    return pow(clamp(tint,vec3f(1e-4),vec3f(1.)),vec3f(0.35*tap.core))
        * (beam*(white*(phase*share*side+mix(0.5,0.25,low)*lining)) + sky*(mix(0.75,1.,tap.height)+0.15*albedo));
}

// Weather above the threshold at two places towards the sun, never down through the base. A
// place above the top of the layer casts no shadow.
fn e5_cloud_shade(local:vec3f, up:vec3f, sun:vec3f, layer:vec4f, weather:E5Weather, region:f32, footprint:f32) -> f32 {
    let toward = normalize(sun+up*max(0.,0.15-dot(sun,up)));
    let climb = dot(toward,up)*layer.w/(layer.y-layer.x);
    let steps = vec2f(0.05,0.14);
    let inside = saturate(2.*(vec2f(0.5)-steps*climb)+vec2f(0.5));
    var shade = 0.;
    // The broad weather already tells heap from gap in a live frame. The far step needs less.
    for (var k = 0u; k<2u; k++) {
        if inside[k]>0. {
            let value = e5_cloud_weather(local+(steps[k]*layer.w)*toward,layer,weather,region,footprint,select(3u-k,4u,weather.radius<=0.)).x;
            shade += inside[k]*max(0.,value-weather.edge);
        }
    }
    return shade;
}

// Mean of universe_slab's smoothstep over a linear range of chord lengths
// in metres. Its primitive on the ramp is x^3 - x^4/2. For nearly parallel
// paths the midpoint limit avoids subtracting two almost equal areas.
fn e5_cloud_blocked(chord:f32, spread:f32, softness:f32) -> f32 {
    if chord-spread >= softness { return 1.; }
    if chord+spread <= 0. { return 0.; }
    if spread < 0.0005*softness { return smoothstep(0.,softness,chord); }
    let ends = chord + vec2f(-spread,spread);
    let x = saturate(ends/softness);
    let area = x*x*x*(1.-0.5*x)*softness + max(ends-vec2f(softness),vec2f(0.));
    return saturate((area.y-area.x)/(2.*spread));
}

fn e5_cloud_min_axis(v:vec3f) -> u32 {
    return select(select(0u,1u,v.y<v.x),2u,v.z<min(v.x,v.y));
}

// Average solar visibility from the eye to the cloud. As in air_sun_split,
// each solar entry and exit distance is affine along the sight line. A
// grazing segment can cross the shadow twice, even with both ends lit.
// Integrate each linear piece of min(exit) - max(entry,0) separately.
fn e5_cloud_front_visibility(eye:vec3f, mark:vec3f, sun:vec3f) -> f32 {
    let slab = universe.lights[0].shadow.inner_slab;
    let r = universe.lights[0].centre_radius.w-slab.y;
    let dir = body_unrotate(universe.lights[0].rotation,sun);
    let parallel = abs(dir)<vec3f(1e-12);
    // The entire foreground lies beyond one outward-facing solar slab.
    if any((min(eye,mark)>=vec3f(r)) & ((dir>=vec3f(0.)) | parallel))
        || any((max(eye,mark)<=vec3f(-r)) & ((dir<=vec3f(0.)) | parallel)) {
        return 1.;
    }
    let inv = 1./select(dir,vec3f(1e-12),parallel);
    let a = (-vec3f(r)-eye)*inv;
    let b = ( vec3f(r)-eye)*inv;
    let lo = min(a,b);
    let hi = max(a,b);
    let rate = (eye-mark)*inv;
    // Three possible pair crossings per envelope and three entries
    // crossing zero. Equal slopes do not introduce a breakpoint.
    let delta = rate.yzx-rate;
    let pair = 1./select(delta,vec3f(1.),delta==vec3f(0.));
    let lower = select((lo-lo.yzx)*pair,vec3f(1.),delta==vec3f(0.));
    let upper = select((hi-hi.yzx)*pair,vec3f(1.),delta==vec3f(0.));
    let zero = select(-lo/select(rate,vec3f(1.),rate==vec3f(0.)),vec3f(1.),rate==vec3f(0.));
    var start = 0.;
    var blocked = 0.;
    for (var k = 0u; k<10u; k++) {
        let next = min(select(vec3f(1.),lower,lower>vec3f(start)),
                   min(select(vec3f(1.),upper,upper>vec3f(start)),
                       select(vec3f(1.),zero,zero>vec3f(start))));
        let end = min(1.,min(next.x,min(next.y,next.z)));
        let shift = (0.5*(start+end))*rate;
        let entry = lo+shift;
        let exit = hi+shift;
        let i = e5_cloud_min_axis(-entry);
        let j = e5_cloud_min_axis(exit);
        let chord = exit[j]-max(0.,entry[i]);
        let slope = rate[j]-select(0.,rate[i],entry[i]>0.);
        let spread = 0.5*(end-start)*abs(slope);
        blocked += (end-start)*e5_cloud_blocked(chord,spread,slab.z);
        if end>=1. { break; }
        start = end;
    }
    return saturate(1.-blocked);
}

// The directional sky includes sunlit gas *behind* the cloud. At dusk
// the whole foreground can lie in the body's shadow.
// The sky view stores combined RGB, so approximate its solar
// share with the layer irradiances. Keep reflected light and the night
// floor outside the solar shadow. The common P cancels in this ratio.
fn e5_cloud_front_source(eye:vec3f, mark:vec3f, local_up:vec3f, sky:vec3f) -> vec3f {
    if universe.lights[0].extinction_top.w <= 0. { return sky; }
    let sun = universe.lights[0].sun_angle.xyz;
    let visible = e5_cloud_front_visibility(eye,mark,sun);
    if visible >= 1. { return sky; }
    let up = body_rotate(universe.lights[0].rotation,local_up);
    let sine = dot(up,sun);
    let solar = e5_cloud_irradiance(sine) * universe.lights[0].solar_rgb.rgb * e5_solar_sky_gain() * e5_air_gain().rgb;
    // Convert zenith radiance to hemispherical flux in the same units.
    var other = vec3f(3.14159265 * 6e-9);
    let moon = dot(up,e5_sky_moon_dir());
    if sine < -0.10452846 && moon > 0. {
        other += e5_cloud_irradiance(moon) * e5_sky_moon_rgb();
    }
    // At night a channel with no solar flux has nothing to occlude.
    // Preserve it exactly instead of relying on the GPU's x/x rounding.
    let transmitted = (visible * solar + other) / (solar + other);
    return select(sky * transmitted, sky, solar == vec3f(0.));
}

// A cloud pixel has no separate multiple-scattering texture. At dusk
// approximate the incident mean by a uniform upper hemisphere and a dark
// lower one: E_sky/pi over 2pi of 4pi, before foreground integration.
// Reserve this part of the measured sky from the direct-beam shadow. It
// is already in that sky, so never add radiance or exceed any channel.
fn e5_cloud_indirect(point:vec3f, local_up:vec3f, sky:vec3f) -> vec3f {
    let up = body_rotate(universe.lights[0].rotation,local_up);
    let sine = dot(up,universe.lights[0].sun_angle.xyz);
    if sine >= 0. || universe.lights[0].extinction_top.w <= 0. { return vec3f(0.); }
    let flux = e5_cloud_irradiance(sine) * universe.lights[0].solar_rgb.rgb * universe_exact_eclipse(0u,point);
    let mean = flux * (0.159154943 * universe.exposure_fill.x * e5_solar_sky_gain()) * e5_air_gain().rgb;
    return min(sky,mean);
}

// How bright the top of the layer stands in the sun above it for a place of the weather field
// seen from above. Thick cloud is bright. A rise towards the sun shades the place behind it, and
// the side that faces the sun shines: the relief that a field has from the air.
fn e5_cloud_top(p:vec3f, up:vec3f, sun:vec3f, layer:vec4f, weather:E5Weather, region:f32, footprint:f32, value:f32, slope:f32) -> f32 {
    let sine = dot(up,sun);
    if sine<=0. { return 0.; }
    // At a slant the relief would be drawn out into streaks. Skip the second weather sample
    // there and when a pixel already covers an entire heap.
    let relief = 1.7*saturate(1.4-4.*footprint)*smoothstep(0.35,0.65,slope);
    var shade = 1.;
    if relief>0. {
        let toward = normalize(sun-sine*up+vec3f(1e-4,2e-4,0.))*(0.12*layer.w);
        let rise = e5_cloud_weather(p+toward,layer,weather,region,footprint,4u).x-value;
        shade = clamp(1.-relief*rise,0.6,1.3);
    }
    return sine*shade*mix(0.65,1.,saturate((value-weather.edge)/0.6));
}

// Clouds of ice crystals: a blue tint stands for them, and their tops are brighter than heaps of
// water.
fn e5_cloud_ice(tint:vec3f) -> f32 {
    return 1.+0.42*smoothstep(0.,0.14,tint.b-tint.r);
}

// Share of the light from below that a cloud keeps from an eye above it. Lava is far brighter than
// the land around it. Only a thick layer hides it, and openings show it.
fn e5_cloud_hide(field:vec3f) -> f32 {
    return field.x*mix(0.94,0.999,saturate(4.*field.y));
}

// The beam that reaches the tops, reddened by a long way through the air. A low sun turns them
// golden, and they keep half of the light that this would cost.
fn e5_cloud_top_beam(air:vec3f, sine:f32) -> vec3f {
    let beam = exp(-air*(0.1/(max(sine,0.)+0.045)));
    return beam/sqrt(max(max(beam.r,max(beam.g,beam.b)),1e-4));
}

// What the tops show by night, a little more than the ground under them. One light for the layer
// below the eye and for every body in space. p in body axes, `lit` the sun's part.
fn e5_cloud_night(slot:u32, p:vec3f, lit:vec3f) -> vec3f {
    return universe.lights[slot].rim.z*vec3f(0.8,0.95,1.25)
        + 0.22*e5_space_light(slot,e5_face_index(p),lit*0.318309886);
}

// Close up, rounded lobes with smaller ones on their flanks. Compare the height to
// the height towards the sun. The same flank catches the light from inside and above.
fn e5_cloud_folds(p:vec3f, sun:vec3f) -> vec2f {
    let q = p/96.;
    let a = e5_cloud_noise(q);
    let b = e5_cloud_noise(q+0.32*sun);
    let fine = e5_cloud_axes(q);
    let lobes = abs(vec2f(e5_cloud_noise(3.7*fine+7.7),e5_cloud_noise(13.*fine+3.1))-0.5);
    let height = a+dot(lobes-0.16,vec2f(0.65,0.31));
    return vec2f(height,smoothstep(0.22,0.76,height+1.35*(a-b)));
}

fn e5_cloud_relief(light:f32) -> vec3f {
    return mix(vec3f(0.28,0.39,0.61),vec3f(1.34,1.31,1.26),light);
}

// The observer's moon supplies both direction and phase-dependent irradiance.
// Only thin edges forward-scatter its light. The falloff ends at cos(20 degrees).
fn e5_cloud_silver(direction:vec3f, core:f32) -> vec3f {
    let moon = e5_sky_moon_dir();
    let up = universe.air.up_column.xyz;
    let night = 1.-smoothstep(-0.16,-0.10452846,dot(up,universe.lights[0].sun_angle.xyz));
    let high = smoothstep(0.,0.08,dot(up,moon));
    let lobe = smoothstep(0.9396926,1.,dot(direction,moon));
    let edge = (1.-core)*(1.-core);
    return e5_sky_moon_rgb()*vec3f(0.82,0.94,1.12)*(universe.exposure_fill.x*night*high*lobe*edge);
}

// The layer below an eye that has risen above it: straight, pre-exposed RGB and cover. One
// sample of the weather where the sight line meets the middle of the shell. `haze` is the light
// that an endless way through this pixel's air would send, `limit_m` the receiver behind.
fn e5_cloud_below(direction:vec3f, limit_m:f32, pixel:f32, haze:vec3f) -> vec4f {
    let layer = e5_cloud_layer();
    let radius = universe.lights[0].centre_radius.w;
    let origin = body_unrotate(universe.lights[0].rotation,-universe.lights[0].centre_radius.xyz);
    let ray = body_unrotate(universe.lights[0].rotation,direction);
    let t = e5_cloud_hit(origin,ray,layer);
    let open = smoothstep(0.,0.004*radius,limit_m-t);
    if t<0. || open<=0. { return vec4f(0.); }
    let p = origin+t*ray;
    let up = normalize(e5_shell_gradient(p,radius,universe.lights[0].shadow).xyz);
    let slope = abs(dot(up,ray));
    let footprint = t*pixel/(layer.w*max(slope,0.5));
    let weather = e5_weather_here();
    let region = e5_weather_region(p,weather,layer.z>=0.9);
    let field = e5_cloud_field(p,layer,weather,region,footprint,5u,0.35);
    // Where the sight line only grazes the shell the cloud thins out: no cut at its edge.
    let cover = e5_cloud_hide(field)*open*smoothstep(0.,0.12,slope)*e5_cloud_fade();
    if cover<=0. { return vec4f(0.); }
    let sun = body_unrotate(universe.lights[0].rotation,universe.lights[0].sun_angle.xyz);
    let tint = bitcast<vec3f>(universe.reserved_tail[1].xyz);
    let white = tint*pow(clamp(tint,vec3f(1e-4),vec3f(1.)),vec3f(0.35*field.y));
    var lit = universe.lights[0].solar_rgb.rgb*universe_exact_eclipse(0u,direction*t)
        * e5_cloud_top_beam(universe.lights[0].extinction_top.rgb,dot(up,sun))
        * (e5_cloud_white()*e5_cloud_ice(tint)*e5_cloud_top(p,up,sun,layer,weather,region,footprint,field.z,slope));
    lit += e5_cloud_night(0u,p,lit);
    // Close to the eye the heaps under it have valleys of their own. The light of the whole layer
    // would show one white sheet.
    let close = 1.-smoothstep(300.,2500.,t);
    if close > 0. {
        lit *= mix(vec3f(1.),e5_cloud_relief(e5_cloud_folds(p,sun).y),close);
    }
    let eye = universe.exposure_fill.z;
    let mid = 0.5*(layer.x+layer.y);
    let air = e5_cloud_air_t(eye,0.5*(eye+mid),mid,t);
    let top = white*lit*universe.exposure_fill.x;
    return vec4f(mix(haze,top,air),cover);
}

// Straight, pre-exposed RGB. The sky layer still receives T = 1 - alpha.
fn e5_clouds(optics:vec4f,direction:vec3f,gloss:f32,sky_rgb:vec3f) -> vec4f {
    return e5_clouds_before_depth(optics,direction,gloss,vec2f(0.,1e15),sky_rgb);
}

// The distant layer dissolves into haze between the local horizontal and the
// apparent horizon of a finite face. On either side fade over sin(2.5 degrees).
// The reciprocal distance to the side of the cube also works along a diagonal.
fn e5_cloud_horizon(eye:vec3f, ray:vec3f, radius:f32) -> f32 {
    let up = body_unrotate(universe.lights[0].rotation,universe.air.up_column.xyz);
    let sine = dot(ray,up);
    let side = ray-sine*up;
    // Around a rounded corner the tangent has a component towards the eye's
    // own face too. Keep its tiny residual from sending the dip to infinity.
    let across = abs(side)/max(vec3f(0.1*radius),radius-sign(side)*eye);
    let dip = universe.exposure_fill.z*max(across.x,max(across.y,across.z));
    return 1.-smoothstep(0.,0.0436194,max(sine,-sine-dip));
}

// The optics are the pre-exposed sun colour and the focal length in pixels.
fn e5_clouds_before_depth(optics:vec4f,direction:vec3f,gloss:f32,limits:vec2f,sky_rgb:vec3f) -> vec4f {
    let layer = e5_cloud_layer();
    if layer.z<=0. || e5_cloud_fade()<=0. { return vec4f(0.); }
    let radius = universe.lights[0].centre_radius.w;
    let origin = body_unrotate(universe.lights[0].rotation,-universe.lights[0].centre_radius.xyz);
    let ray = body_unrotate(universe.lights[0].rotation,direction);
    let span = e5_cloud_clip(e5_cloud_span(origin,ray,layer),limits);
    if span.y<=span.x { return vec4f(0.); }

    let width = layer.y-layer.x;
    let weather = e5_weather_here();
    var within = 0.;
    var veil = 0.;
    var end = span.y;
    var t = span.z;
    if weather.radius>0. && span.x<=0. {
        within = e5_cloud_within();
        if within>0. {
            // Clip the whole integral, including the air and the self-shadow. Moving
            // just the taps left kilometres of blue air in front of nearby drops.
            end = mix(end,min(end,2.*width),within);
            t = mix(t,0.5*end,within);
            veil = within*smoothstep(width,2.*width,span.y)*e5_cloud_horizon(origin,ray,radius);
        }
    }
    let chord = end-span.x;
    let p = origin+t*ray;
    let at = e5_shell_gradient(p,radius,universe.lights[0].shadow);
    let up = normalize(at.xyz);
    // From below the part over another face would hang behind the horizon
    // as a wall. Reject it before the weather, also in the mirrored table.
    var share = e5_cloud_fade();
    if universe.exposure_fill.z<layer.x && layer.z<0.9 {
        let eye_up = body_unrotate(universe.lights[0].rotation,universe.air.up_column.xyz);
        // Over an edge or a corner the eye's up leans between the faces, which then all count.
        let lean = max(abs(eye_up.x),max(abs(eye_up.y),abs(eye_up.z)));
        let facing = smoothstep(0.8*lean,0.99*lean,dot(up,eye_up))*exp(-t*(1./30000.));
        if weather.radius>0. {
            share *= mix(facing,1.,smoothstep(layer.x-width,layer.x,universe.exposure_fill.z));
            if share<=0. { return vec4f(0.); }
        } else {
            share *= facing;
        }
    }
    let cosine = abs(dot(ray,up));
    let pixel = t*(1./(max(1.,optics.w)*max(cosine,0.04))+2.*gloss);
    // Two quadrature points average finite strips, not infinitesimal lines.
    // Filter detail beyond each strip's support instead of stretching it.
    let along = chord*sqrt(max(0.,1.-cosine*cosine));
    let footprint = max(pixel,0.04*along)/layer.w;
    let taps = vec2f(mix(span.x,end,0.25),mix(span.x,end,0.75));
    let first = origin+taps.x*ray;
    let second = origin+taps.y*ray;
    // The broad weather hardly changes over a short way through the layer.
    // Separate its two positions gradually as the chord lengthens.
    let spread = smoothstep(layer.w,2.*layer.w,chord);
    let near = e5_weather_region(mix(p,first,spread),weather,layer.z>=0.9);
    var far = near;
    if spread>0. { far = e5_weather_region(mix(p,second,spread),weather,layer.z>=0.9); }
    let a = e5_cloud_sample(first,layer,weather,near,footprint);
    // Through a dense core the back strip contributes almost nothing. Bring
    // its density to the front value continuously before skipping its noise.
    let dense = select(0.,smoothstep(0.5,0.8,a.core)*(1.-spread),weather.radius>0.);
    var b: E5CloudTap;
    if dense>=1. {
        let exit = e5_shell_gradient(second,radius,universe.lights[0].shadow);
        b = E5CloudTap(normalize(exit.xyz),saturate((exit.w-radius-layer.x)/width),a.density,a.core,a.weather);
    } else {
        b = e5_cloud_sample(second,layer,weather,far,footprint);
        if dense>0. {
            b.density = mix(b.density,a.density,dense);
            b.core = mix(b.core,a.core,dense);
        }
    }
    if a.density<=0. && b.density<=0. && veil<=0. { return vec4f(0.); }
    let sun = body_unrotate(universe.lights[0].rotation,universe.lights[0].sun_angle.xyz);
    var relief = vec3f(1.);
    var density = vec2f(a.density,b.density);
    if within>0. {
        // The same relief that catches the beam eats into a thin bank's outline.
        let folds = e5_cloud_folds(p,sun);
        let edge = (folds.x-0.5)*within;
        density = saturate(density+2.*edge*density*(vec2f(1.)-density));
        relief = mix(vec3f(1.),e5_cloud_relief(folds.y)*(1.+0.28*dot(ray,up)),within);
    }
    // Same 3/width extinction and tapered envelope as the froxel field.
    // Keep cloud order and the physical length of each half segment.
    let envelope = e5_cloud_envelope(origin+span.x*ray,chord*ray,layer,vec2f(a.height,b.height));
    var optical = vec2f(1.5*chord/width);
    // To the eye the core of a cloud hides the stars, and its edge lets them through.
    if weather.radius>0. { optical *= vec2f(1.)+2.5*vec2f(a.core,b.core); }
    let trans = exp(-optical*envelope*density);
    let weights = vec2f(1.-trans.x,trans.x*(1.-trans.y));
    let opacity = weights.x+weights.y;
    let behind = (1.-opacity)*veil;
    let cover = opacity+behind;
    if cover<=1e-6 { return vec4f(0.); }

    let beam = e5_cloud_beam(p,up,sun,direction*t);
    let tint = bitcast<vec3f>(universe.reserved_tail[1].xyz);
    var shade = 0.;
    if weather.radius<=0. || any(beam>vec3f(0.)) {
        shade = e5_cloud_shade(p,up,sun,layer,weather,0.5*(near+far),footprint);
    }
    var lit: vec3f;
    if weather.radius>0. {
        // Evaluate the light once at the optical centre of the two strips.
        let f = weights.y/max(opacity,1e-6);
        let core = mix(a.core,b.core,f);
        let tap = E5CloudTap(up,mix(a.height,b.height,f),0.,core,0.);
        let light = e5_cloud_light(beam,sun,ray,tap,shade,direction*mix(taps.x,taps.y,f));
        let near_light = (light*relief+e5_cloud_silver(direction,core))*tint;
        let haze = mix(sky_rgb,light*tint,0.35);
        lit = (near_light*opacity+haze*behind)/cover;
    } else {
        let colour = e5_cloud_light(beam,sun,ray,a,shade,direction*mix(span.x,end,0.25))*weights.x
                   + e5_cloud_light(beam,sun,ray,b,shade,direction*mix(span.x,end,0.75))*weights.y;
        lit = colour*tint/opacity;
    }
    // At a cube edge the second half of a ray can climb an adjacent face.
    // Integrate extinction through the actual halfway altitude. Only the
    // illuminated foreground contributes solar in-scattering.
    let halfway = e5_shell_level(origin+0.5*t*ray,radius,universe.lights[0].shadow)-radius;
    let air = e5_cloud_air_t(universe.exposure_fill.z,halfway,at.w-radius,t);
    let indirect = e5_cloud_indirect(direction*t,up,sky_rgb);
    let source = indirect + e5_cloud_front_source(origin,p,up,sky_rgb-indirect);
    let rgb = mix(source,lit,air);
    return vec4f(rgb,saturate(cover)*share);
}
