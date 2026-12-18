#include "voxel/common.wgsl"
#include "universe/light.wgsl"
#include "common/noise.wgsl"

// First two E5 rows in the existing universe uniform. Airless Cinder deliberately
// uses the body's level and never divides by a reference air density.
fn e5_cloud_layer() -> vec4f {
    return bitcast<vec4f>(universe.reserved_tail[0]);
}

fn e5_cloud_fade() -> f32 {
    return 1. - smoothstep(2000.,4000.,universe.exposure_fill.z);
}

// The unrounded cube is a conservative outer bound of each positive
// equipotential. Start on its entry or exit face, never on a tangent
// extrapolated from the camera. Near a rounded corner that tangent can
// point past an entirely different face.
fn e5_cloud_boundary(p:vec3f, ray:vec3f, altitude:f32, entering:bool) -> f32 {
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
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
    let shape = light.shadow.outer_shape;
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
        let surface = body_level_gradient(p+t*ray,radius,light.shadow);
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
    if entering && abs(body_level(p+t*ray,radius,light.shadow)-level) > 0.5 {
        return -1.;
    }
    return t;
}

// Shadow rays and the C26 body-fixed mark use exactly the same mid-level.
fn e5_cloud_hit(p:vec3f, ray:vec3f, layer:vec4f) -> f32 {
    let body = universe.lights[0];
    let radius = body.centre_radius.w;
    let surface = body_level_gradient(p,radius,body.shadow);
    let mid = 0.5*(layer.x+layer.y);
    let delta = surface.w-(radius+mid);
    let slope = dot(surface.xyz,ray);
    if abs(delta) <= 0.5*(layer.y-layer.x) && delta*slope >= 0. { return 0.; }
    if delta>0. && slope>=0. { return -1.; }
    return e5_cloud_boundary(p,ray,mid,delta>0.);
}

// First traversed chord in metres. The three lanes are entry, exit and
// the mid-shell mark. At a tangent only the outer half may be crossed.
// A camera inside starts at zero even if looking away from the midpoint.
fn e5_cloud_span(p:vec3f, ray:vec3f, layer:vec4f) -> vec3f {
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
    let at = body_level_gradient(p,radius,light.shadow);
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
    let mid = e5_cloud_hit(p,ray,layer);
    let mark = select(0.5*(begin+end),mid,mid>begin && mid<end);
    return vec3f(begin,end,mark);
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

// E4 weather, including the same footprint and octave rotation.
fn e5_cloud_weather(uv: vec2f, footprint: f32, octaves: u32) -> f32 {
    var p = uv;
    var amplitude = 0.5;
    var sum = 0.;
    var weights = 0.;
    var frequency = 1.;
    for (var i = 0u; i < octaves; i++) {
        let sharp = saturate(1.5 - 2.*footprint*frequency);
        sum += amplitude * mix(0.5,value_noise(p),sharp);
        weights += amplitude;
        amplitude *= 0.5;
        frequency *= 2.;
        p = mat2x2f(1.6,1.2,-1.2,1.6)*p + vec2f(5.3,1.7);
    }
    return sum / weights;
}

// E4 reduces each position component to a positive remainder before
// projecting it onto the face axes (voxel/camera.rs, CLOUD_ANCHOR_PERIOD).
// Apply that convention to the body-fixed hit so every eye, shadow and
// froxel agrees on the same point. The hash does not repeat after 64 cells.
fn e5_cloud_phase(point:vec2f, basis:vec2f, width:f32, footprint:f32, octaves:u32) -> f32 {
    let period = 153600.;
    let delta = point - period*round(point/period);
    let negative = delta < vec2f(0.);
    let here = select(delta,delta+vec2f(period),negative)*basis/width;
    // Blend raw weather over one finest-octave wavelength on either side.
    // Visit only the active 1, 2 or 4 neighbours. One call site keeps the
    // octave loop compact even when this phase is inlined on every face.
    let span = min(width/16.,period*0.25);
    let seam = abs(delta) < vec2f(span);
    let other = select(delta+vec2f(period),delta,negative)*basis/width;
    let w = vec2f(1.)-smoothstep(vec2f(-span),vec2f(span),abs(delta));
    let columns = select(1u,2u,seam.x);
    let count = columns * select(1u,2u,seam.y);
    var lower = 0.;
    var row = 0.;
    for (var i = 0u; i < count; i++) {
        let right = seam.x && (i & 1u) != 0u;
        let upper = i >= columns;
        let uv = select(here,other,vec2<bool>(right,upper));
        let value = e5_cloud_weather(uv,footprint,octaves);
        if right { row = mix(row,value,w.x); }
        else { row = value; }
        if !upper { lower = row; }
    }
    if !seam.y { return lower; }
    return mix(lower,row,w.y);
}

// X coverage for transmission, Y the optically dense core, Z raw noise
// for the finite difference towards the sun. A thresholded signal would
// lose the shade gradient throughout a cloud's opaque interior.
fn e5_cloud_material(point:vec2f, v_sign:f32, layer:vec4f, footprint:f32, octaves:u32) -> vec3f {
    let seed = universe.reserved_tail[1].w;
    let basis = vec2f(1.,v_sign);
    let offset = vec2f(f32(seed & 65535u),f32(seed>>16u))*0.013;
    let uv = point*basis/layer.w + offset;
    var noise: f32;
    if seed == 0u {
        noise = e5_cloud_phase(point,basis,layer.w,footprint,octaves);
    } else {
        noise = e5_cloud_weather(uv,footprint,octaves);
    }
    if layer.z >= 1. { return vec3f(1.,1.,noise); }
    if layer.z >= 0.9 {
        let spacing = sqrt(0.78539816 / max(0.001,1.-layer.z));
        let grid = uv / spacing;
        let cell = vec2i(floor(grid));
        let jitter = vec2f(lattice_value(cell),lattice_value(cell+vec2i(23,41)))-vec2f(0.5);
        let edge = length((fract(grid)-vec2f(0.5)-0.44*jitter)*spacing);
        let radius = 0.32 + 0.36*lattice_value(cell+vec2i(71,-3)) + 0.18*(noise-0.5);
        return vec3f(smoothstep(radius-0.09,radius+0.09,edge),
                     smoothstep(radius+0.05,radius+0.35,edge),noise);
    }
    let threshold = select(0.84 - 0.8*layer.z,layer.z,seed==0u);
    return vec3f(smoothstep(threshold,threshold+0.16,noise),
                 smoothstep(threshold+0.05,threshold+0.35,noise),noise);
}

fn e5_cloud_projection(local: vec3f,up: vec3f,layer: vec4f,footprint:f32,octaves:u32) -> vec3f {
    // Blend the coordinate systems across the rounded edge instead of
    // switching both samples to the face under one common midpoint.
    let extent = max(abs(local.x),max(abs(local.y),abs(local.z)));
    let band = max(layer.y-layer.x,2.*universe.lights[0].shadow.outer_shape.x);
    let seam = vec3f(1.)-smoothstep(vec3f(0.),vec3f(band),vec3f(extent)-abs(local));
    let axis = max(abs(up),seam);
    let weight = axis*axis*axis*axis;
    var c = vec3f(0.);
    if weight.x>0.0001 { c += weight.x*e5_cloud_material(local.zy,sign(local.x),layer,footprint,octaves); }
    if weight.y>0.0001 { c += weight.y*e5_cloud_material(local.xz,sign(local.y),layer,footprint,octaves); }
    if weight.z>0.0001 { c += weight.z*e5_cloud_material(local.xy,-sign(local.z),layer,footprint,octaves); }
    return c/max(dot(weight,vec3f(1.)),1e-6);
}

fn e5_cloud_cover(local: vec3f,up: vec3f,layer: vec4f,footprint:f32,octaves:u32) -> f32 {
    return e5_cloud_projection(local,up,layer,footprint,octaves).x;
}

fn e5_cloud_shadow(position: vec3f, sun: vec3f) -> f32 {
    let layer = e5_cloud_layer();
    if layer.z <= 0. || e5_cloud_fade() <= 0. { return 1.; }
    let light = universe.lights[0];
    let origin = body_unrotate(light.rotation,position-light.centre_radius.xyz);
    let ray = body_unrotate(light.rotation,sun);
    let t = e5_cloud_hit(origin,ray,layer);
    if t < 0. { return 1.; }
    let p = origin + t*ray;
    let at = body_level_gradient(p,light.centre_radius.w,light.shadow);
    let up = normalize(at.xyz);
    // Only the remaining column occludes the sun from inside the slab.
    let h = saturate((body_level(origin,light.centre_radius.w,light.shadow)
                      - light.centre_radius.w-layer.x)/(layer.y-layer.x));
    let fraction = select(1.-h,h,dot(up,ray)<0.);
    let cover = e5_cloud_cover(p,up,layer,0.,3u);
    return 1. - 0.75*cover*e5_cloud_fade()*fraction;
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
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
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
            let surface = body_level_gradient(point,radius,light.shadow);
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
            let level = body_level(point+(side*u)*stride,radius,light.shadow);
            let h = saturate((level-radius-layer.x)/width);
            average = mix(e5_cloud_mean(h,tap),e5_cloud_mean(height,h),u);
        } else {
            average = e5_cloud_mean(height,tap);
        }
        mean[k/2u] += 0.5*average;
    }
    return mean;
}

// Additional grey extinction, in inverse metres, inside the actual layer.
fn e5_cloud_inside(surface: BodySurface) -> f32 {
    let layer = e5_cloud_layer();
    if layer.z<=0. || surface.altitude<=layer.x || surface.altitude>=layer.y || e5_cloud_fade()<=0. {
        return 0.;
    }
    let up = body_unrotate(universe.lights[0].rotation,surface.up);
    let t = (surface.altitude-layer.x)/(layer.y-layer.x);
    let envelope = e5_cloud_profile(t);
    return 3.*envelope*e5_cloud_cover(surface.local,up,layer,0.,3u)*e5_cloud_fade()/(layer.y-layer.x);
}

// A vertical column fraction difference gives mean molecular extinction
// per metre. The second term is the analytic integral of §6.3's ground fog.
// A one-metre derivative avoids cancellation on a horizontal segment.
fn e5_air_column_rate(h0:f32,h1:f32,air:vec4f,fog_share:f32) -> vec3f {
    let lo = max(0.,min(h0,h1));
    let hi = max(lo+1.,max(h0,h1));
    let gas = universe_column(lo,air.w)-universe_column(hi,air.w);
    let fog = 0.075 * (exp(-lo/300.)-exp(-hi/300.));
    return (air.rgb*gas + vec3f(fog*fog_share))/(hi-lo);
}

// A subpixel terrain sample may be surrounded by sky in the reduced
// aerial buffer. Recompute the optical column only to the actual receiver.
// Clip away the vacuum before taking samples, including for orbital rays.
fn e5_surface_transmission(ray:vec3f, distance_m:f32, fog_end_m:f32) -> vec3f {
    let light = universe.lights[0];
    let air = light.extinction_top;
    if distance_m<=0. || air.w<=0. { return vec3f(1.); }
    let radius = light.centre_radius.w;
    let eye = body_unrotate(light.rotation,-light.centre_radius.xyz);
    let d = body_unrotate(light.rotation,ray);
    let inv = 1./select(d,vec3f(1e-15),abs(d)<vec3f(1e-15));
    let a = (-vec3f(radius+air.w)-eye)*inv;
    let b = ( vec3f(radius+air.w)-eye)*inv;
    let lo = min(a,b);
    let hi = max(a,b);
    let start = max(0.,max(lo.x,max(lo.y,lo.z)));
    let end = min(distance_m,min(hi.x,min(hi.y,hi.z)));
    if end<=start { return vec3f(1.); }
    var h = body_level(eye+d*start,radius,light.shadow)-radius;
    var depth = vec3f(0.);
    let step = (end-start)/8.;
    for (var k=0u; k<8u; k++) {
        let t = start+step*f32(k);
        let next = body_level(eye+d*(t+step),radius,light.shadow)-radius;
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

// Oblique planes in rotating body coordinates give the finest detail depth.
// At Home, 100 / 50 / 25 metre periods extend the five E4 weather octaves.
// Fade unresolved octaves for grazing views and glossy reflections.
fn e5_cloud_detail(local:vec3f, layer:vec4f, footprint:f32) -> f32 {
    let p = local / layer.w;
    let resolved = saturate(vec3f(1.5)-vec3f(48.,96.,192.)*footprint);
    var detail = 0.;
    if resolved.x>0. {
        detail += 0.56*resolved.x*(value_noise(24.*(p.xy+p.z*vec2f(0.54,-0.73)))-0.5);
    }
    if resolved.y>0. {
        detail += 0.29*resolved.y*(value_noise(48.*(p.yz+p.x*vec2f(-0.61,0.82)))-0.5);
    }
    if resolved.z>0. {
        detail += 0.15*resolved.z*(value_noise(96.*(p.zx+p.y*vec2f(0.76,0.48)))-0.5);
    }
    return detail;
}

struct E5CloudTap {
    up:vec3f,
    height:f32,
    density:f32,
    core:f32,
}

fn e5_cloud_sample(local:vec3f,layer:vec4f,footprint:f32) -> E5CloudTap {
    let body = universe.lights[0];
    let radius = body.centre_radius.w;
    let surface = body_level_gradient(local,radius,body.shadow);
    let up = normalize(surface.xyz);
    let h = saturate((surface.w-radius-layer.x)/(layer.y-layer.x));
    let material = e5_cloud_projection(local,up,layer,footprint,5u);
    let detail = e5_cloud_detail(local,layer,footprint);
    var density = material.x;
    var core = material.y;
    if layer.z < 0.9 {
        let threshold = select(0.84-0.8*layer.z,layer.z,universe.reserved_tail[1].w==0u);
        // Keep the large-scale E4 pattern. Break up only its soft edge.
        let weather = material.z + 0.16*detail;
        density = smoothstep(threshold,threshold+0.16,weather);
        core = smoothstep(threshold+0.05,threshold+0.35,weather);
    } else {
        // Preserve the deterministic openings in the dense ceilings.
        density = saturate(density + detail*1.6*density*(1.-density));
        core *= 0.9+0.2*detail;
    }
    return E5CloudTap(up,h,density,core);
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
    let body = universe.lights[0];
    let up = body_rotate(body.rotation,local_up);
    let sine = dot(up,body.sun_angle.xyz);
    var flux = e5_cloud_irradiance(sine) * body.solar_rgb.rgb * universe_exact_eclipse(0u,point)
        * e5_solar_sky_gain();
    let moon = dot(up,body.shine_dir.xyz);
    if sine < -0.10452846 && moon > 0. {
        flux += e5_cloud_irradiance(moon) * body.shine_rgb.rgb;
    }
    return (flux * 0.318309886 + vec3f(6e-9)) * universe.exposure_fill.x;
}

fn e5_cloud_light(camera:Frame, sun:vec3f, ray:vec3f, tap:E5CloudTap, thicker:f32, point:vec3f) -> vec3f {
    // Retain E4's low-sun phase, self-shadow and bright edge. The camera
    // sees less direct light below the core than at the illuminated top.
    let elevation = dot(sun,tap.up);
    let low = 1.-smoothstep(0.05,0.4,elevation);
    let mu = clamp(dot(ray,sun),-1.,1.);
    let forward = 0.5+0.5*mu;
    let phase = mix(1.,(0.2+0.8*forward*forward)*0.5,low);
    // Self-shading uses the local value. The chord mean belongs to T only.
    let density = tap.density*e5_cloud_profile(tap.height);
    let depth = 3.*density*(1.-tap.height)/max(0.15,elevation);
    // Diffuse return at depth tends toward 1/pi of incident irradiance.
    let direct = mix(0.31830989,1.,exp(-depth))*smoothstep(-0.08,0.08,elevation);
    let sky = e5_cloud_diffuse(point,tap.up);
    // Approximate diffuse ground return by the same incident sky and
    // the mean face albedo, blending continuously across rounded corners.
    let w = tap.up*tap.up;
    let albedo = w.x*universe.face_albedo[0][u32(tap.up.x<0.)].rgb
               + w.y*universe.face_albedo[0][2u+u32(tap.up.y<0.)].rgb
               + w.z*universe.face_albedo[0][4u+u32(tap.up.z<0.)].rgb;
    let beam = camera.sun_color.rgb * e5_solar_sky_gain();
    let lit = beam*(0.9*phase*direct)+sky*0.6;
    let dusk = sky*0.7;
    let dark = mix(sky*0.62+sky*albedo*0.15,dusk,low);
    let shade = max(tap.core*mix(0.5,0.75,low),0.7*smoothstep(0.,0.12,thicker)*density);
    let rim = 1.+0.18*smoothstep(0.,0.12,-thicker)*(1.-tap.core);
    let glow = 0.4*pow(max(0.,mu),6.)*(1.-tap.core)*direct;
    return mix(lit*rim,dark,shade) + beam*glow;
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
    let body = universe.lights[0];
    let slab = body.shadow.inner_slab;
    let r = body.centre_radius.w-slab.y;
    let dir = body_unrotate(body.rotation,sun);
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
    let body = universe.lights[0];
    if body.extinction_top.w <= 0. { return sky; }
    let sun = body.sun_angle.xyz;
    let visible = e5_cloud_front_visibility(eye,mark,sun);
    if visible >= 1. { return sky; }
    let up = body_rotate(body.rotation,local_up);
    let sine = dot(up,sun);
    let solar = e5_cloud_irradiance(sine) * body.solar_rgb.rgb * e5_solar_sky_gain();
    // Convert zenith radiance to hemispherical flux in the same units.
    var other = vec3f(3.14159265 * 6e-9);
    let moon = dot(up,body.shine_dir.xyz);
    if sine < -0.10452846 && moon > 0. {
        other += e5_cloud_irradiance(moon) * body.shine_rgb.rgb;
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
    let body = universe.lights[0];
    let up = body_rotate(body.rotation,local_up);
    let sine = dot(up,body.sun_angle.xyz);
    if sine >= 0. || body.extinction_top.w <= 0. { return vec3f(0.); }
    let flux = e5_cloud_irradiance(sine) * body.solar_rgb.rgb * universe_exact_eclipse(0u,point);
    let mean = flux * (0.159154943 * universe.exposure_fill.x * e5_solar_sky_gain());
    return min(sky,mean);
}

// Straight, pre-exposed RGB. The sky layer still receives T = 1 - alpha.
fn e5_clouds(camera:Frame,direction:vec3f,gloss:f32,sky_rgb:vec3f) -> vec4f {
    return e5_clouds_before_depth(camera,direction,gloss,vec2f(0.,1e15),sky_rgb);
}

fn e5_clouds_before_depth(camera:Frame,direction:vec3f,gloss:f32,limits:vec2f,sky_rgb:vec3f) -> vec4f {
    let layer = e5_cloud_layer();
    if layer.z<=0. || e5_cloud_fade()<=0. { return vec4f(0.); }
    let light = universe.lights[0];
    let radius = light.centre_radius.w;
    let origin = body_unrotate(light.rotation,-light.centre_radius.xyz);
    let ray = body_unrotate(light.rotation,direction);
    let span = e5_cloud_clip(e5_cloud_span(origin,ray,layer),limits);
    let end = span.y;
    if end<=span.x { return vec4f(0.); }

    let chord = end-span.x;
    let width = layer.y-layer.x;
    let t = span.z;
    let p = origin+t*ray;
    let at = body_level_gradient(p,radius,light.shadow);
    let up = normalize(at.xyz);
    let cosine = abs(dot(ray,up));
    let pixel = t*(1./(max(1.,camera.raster.z)*max(cosine,0.04))+2.*gloss);
    // Two quadrature points average finite strips, not infinitesimal lines.
    // Filter detail beyond each strip's support instead of stretching it.
    let along = chord*sqrt(max(0.,1.-cosine*cosine));
    let footprint = max(pixel,0.125*along)/layer.w;
    let a = e5_cloud_sample(origin+mix(span.x,end,0.25)*ray,layer,footprint);
    let b = e5_cloud_sample(origin+mix(span.x,end,0.75)*ray,layer,footprint);
    if a.density<=0. && b.density<=0. { return vec4f(0.); }
    // Same 3/width extinction and tapered envelope as the froxel field.
    // Keep cloud order and the physical length of each half segment.
    let envelope = e5_cloud_envelope(origin+span.x*ray,chord*ray,layer,vec2f(a.height,b.height));
    let optical = 1.5*chord/width;
    let trans = exp(-optical*envelope*vec2f(a.density,b.density));
    let weights = vec2f(1.-trans.x,trans.x*(1.-trans.y));
    let opacity = weights.x+weights.y;
    if opacity<=1e-6 { return vec4f(0.); }

    // Keep the cloud phase and self-shadow aligned with the solar slab.
    let sun = body_unrotate(light.rotation,light.sun_angle.xyz);
    let across = sun - up*dot(sun,up);
    let reach = length(across);
    var thicker = 0.;
    if reach>1e-4 {
        let toward = across * (0.04*layer.w/reach);
        thicker = e5_cloud_projection(p+toward,up,layer,footprint,3u).z
                - e5_cloud_projection(p,up,layer,footprint,3u).z;
    }
    let colour = e5_cloud_light(camera,sun,ray,a,thicker,direction*mix(span.x,end,0.25))*weights.x
               + e5_cloud_light(camera,sun,ray,b,thicker,direction*mix(span.x,end,0.75))*weights.y;
    let lit = colour * bitcast<vec3f>(universe.reserved_tail[1].xyz) / opacity;
    // At a cube edge the second half of a ray can climb an adjacent face.
    // Integrate extinction through the actual halfway altitude. Only the
    // illuminated foreground contributes solar in-scattering.
    let halfway = body_level(origin+0.5*t*ray,radius,light.shadow)-radius;
    let air = e5_cloud_air_t(universe.exposure_fill.z,halfway,at.w-radius,t);
    let indirect = e5_cloud_indirect(direction*t,up,sky_rgb);
    let source = indirect + e5_cloud_front_source(origin,p,up,sky_rgb-indirect);
    let rgb = mix(source,lit,air);
    return vec4f(rgb,saturate(opacity)*e5_cloud_fade());
}
