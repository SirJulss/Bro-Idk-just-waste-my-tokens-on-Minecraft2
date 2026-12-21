// A body as a live frame shows it from space: the rim of its air and its cloud cover. Both work
// on the reference cube with a handful of numbers per light slot, so that far bodies have them
// as well as N. Fixed-exposure frames upload neither, and E4 never includes this file.
#include "atmosphere/clouds.wgsl"

// A sight line in body axes, measured from its closest point to the body's centre. A body
// millions of metres away keeps its precision. `along` is that point's distance from the eye.
struct E5OrbitRay { origin: vec3f, dir: vec3f, along: f32 }

fn e5_orbit_ray(slot: u32, ray: vec3f) -> E5OrbitRay {
    let centre = universe.lights[slot].centre_radius.xyz;
    let q = universe.lights[slot].rotation;
    let along = dot(centre,ray);
    return E5OrbitRay(body_unrotate(q,along*ray-centre),body_unrotate(q,ray),along);
}

// The colour of sunlight that has crossed the low air of an edge, at the strength of its
// strongest channel. Golden at first, then red: `path` counts zenith columns.
fn e5_dusk_colour(slot: u32, path: f32) -> vec3f {
    let left = exp(-e5_orbit_depth(universe.lights[slot].extinction_top.rgb)*path);
    return universe.lights[slot].solar_rgb.rgb*left/max(max(left.r,max(left.g,left.b)),1e-6);
}

// Where the air over a cube shows dusk. A round world has it along its terminator. Here the light
// changes at the edges: the sun over one face shines through the air into the dark over the next.
// For each axis of the body point p the share of dusk over its face. `night`: how far the glow
// reaches over a dark face, `day`: how far it reaches back over a sunlit one, in metres. `all`: the
// share that the whole of a face under a grazing sun takes.
fn e5_dusk(p: vec3f, radius: f32, sun: vec3f, night: f32, day: f32, all: f32) -> vec3f {
    let sines = select(sun,-sun,p < vec3f(0.));
    let gap = max(vec3f(radius)-abs(p),vec3f(0.));
    let lit = smoothstep(vec3f(0.),vec3f(0.3),sines)*exp(-gap/night);
    let dark = (1.-smoothstep(vec3f(-0.1),vec3f(0.1),sines))*exp(-gap/day);
    let over = max(lit.yzx,lit.zxy);
    let beside = 0.5*max(dark.yzx,dark.zxy);
    let grazing = smoothstep(vec3f(-0.2),vec3f(-0.02),sines)*(1.-smoothstep(vec3f(0.06),vec3f(0.3),sines));
    return max(mix(over,beside,smoothstep(vec3f(0.05),vec3f(0.3),sines)),all*grazing);
}

// The glow of dusk in front of a body's ground, before exposure: a band on the dark faces along
// their edges to the day. `t` is the distance of the ground along the ray.
fn e5_orbit_dusk(slot: u32, ray: vec3f, t: f32) -> vec3f {
    let radius = universe.lights[slot].centre_radius.w;
    let sight = e5_orbit_ray(slot,ray);
    let p = sight.origin+(t-sight.along)*sight.dir;
    let sun = body_unrotate(universe.lights[slot].rotation,universe.lights[slot].sun_angle.xyz);
    let up = normalize(sign(p)*pow(min(abs(p)/radius,vec3f(1.2)),vec3f(14.)));
    let sines = select(sun,-sun,p < vec3f(0.));
    // The sunlit side keeps its colours.
    let share = dot(up*up,e5_dusk(p,radius,sun,0.06*radius,0.03*radius,0.08)
        * (1.-smoothstep(vec3f(0.02),vec3f(0.2),sines)));
    if share < 0.004 { return vec3f(0.); }
    let slant = min(1./max(dot(up,-sight.dir),0.3),2.5);
    let depth = e5_orbit_depth(universe.lights[slot].extinction_top.rgb);
    let air = saturate(3.*max(depth.r,max(depth.g,depth.b)));
    // A glowing seam at the edge itself, and the faint red that it fades into.
    let seam = share*share*share;
    return e5_dusk_colour(slot,mix(20.,9.5,share))*(air*slant*(0.008*share+0.05*seam*share));
}

// The sunlit rim outside the body's silhouette, before exposure. A march through the air's
// level sets, which are cubes themselves, ends in points at the corners. The Euclidean distance
// between the ray and the cube follows edges and corners at one even width. `pixel` is the
// angle of a pixel: the rim of a small disc never falls between two of them.
fn e5_orbit_rim(slot: u32, ray: vec3f, pixel: f32) -> vec3f {
    let centre = universe.lights[slot].centre_radius;
    let radius = centre.w;
    let air = universe.lights[slot].extinction_top;
    let height = universe.lights[slot].rim.w;
    let reach = 1.7320508*radius+air.w;
    // Most of the sky lies beside the body. Leave before anything turns into its axes.
    let along = dot(centre.xyz,ray);
    let miss = along*ray-centre.xyz;
    if dot(miss,miss) > reach*reach || along < -reach { return vec3f(0.); }
    let sight = e5_orbit_ray(slot,ray);
    // The cube with this margin rejects the rest of the sky around it.
    let wide = max(height,9.*pixel*along);
    let end = 2.4*wide;
    let inv = 1./select(sight.dir,vec3f(1e-12),abs(sight.dir)<vec3f(1e-12));
    let middle = -sight.origin*inv;
    let span = (radius+end)*abs(inv);
    let enter = middle-span;
    let leave = middle+span;
    var lo = max(max(enter.x,max(enter.y,enter.z)),-along);
    var hi = min(leave.x,min(leave.y,leave.z));
    if lo >= hi { return vec3f(0.); }
    // The slope of the squared distance along the ray is monotone and linear in pieces. The
    // last step crosses its zero on the line between the two ends.
    var slopes = vec2f(-1.,1.);
    for (var i = 0u; i < 6u; i++) {
        let mid = 0.5*(lo+hi);
        let p = sight.origin+mid*sight.dir;
        let slope = dot(sight.dir,sign(p)*max(abs(p)-radius,vec3f(0.)));
        if slope > 0. { hi = mid; slopes.y = slope; } else { lo = mid; slopes.x = slope; }
    }
    let t = mix(lo,hi,saturate(slopes.x/(slopes.x-slopes.y)));
    let p = sight.origin+t*sight.dir;
    let away = sign(p)*max(abs(p)-radius,vec3f(0.));
    let gap = length(away);
    if gap >= end { return vec3f(0.); }
    // The faces that the rim hangs over light it, each by its share of the way out from the
    // silhouette. This direction turns steadily around a corner.
    let out = away/max(gap,1e-3);
    let sun_dir = body_unrotate(universe.lights[slot].rotation,universe.lights[slot].sun_angle.xyz);
    // Every outline of a cube is the edge between a face in view and a hidden one. The air over the
    // face in view stands in the sun as that face does, even where the hidden one lies in the night.
    let beside = exp(-max(vec3f(radius)-abs(p),vec3f(0.))/(0.08*radius));
    let seen = beside*smoothstep(vec3f(0.),vec3f(0.12),-sign(p)*sight.dir);
    // Never more than one full share in all, or the corners would shine like stars.
    let reach_out = max(abs(out),1.15*seen);
    let shares = reach_out/max(1.,length(reach_out))*select(vec3f(1.),vec3f(-1.),p < vec3f(0.));
    let lit = e5_orbit_daylight(slot,shares,sun_dir);
    let sines = select(sun_dir,-sun_dir,p < vec3f(0.));
    let front = seen*smoothstep(vec3f(0.05),vec3f(0.35),sines);
    let facing = max(front.x,max(front.y,front.z));
    // A bright line at the body, and a soft veil outside it that reaches three times as far on
    // the sunlit side as on the dark one.
    let ahead = smoothstep(0.4,0.95,dot(ray,universe.lights[slot].sun_angle.xyz));
    // Dusk lies low in the air. Above it the rim stays blue.
    let wings = out*out;
    // Behind a dark face in view the sun shines through all of the low air: the gold of a
    // sunrise seen from the night side.
    let unlit = seen*(1.-smoothstep(vec3f(-0.1),vec3f(0.1),sines));
    let behind = max(unlit.x,max(unlit.y,unlit.z))*(1.-facing);
    let dusk = saturate(dot(wings,e5_dusk(p,radius,sun_dir,0.2*radius,0.03*radius,1.))*(1.-0.85*facing)*(1.+behind))
        * exp(-gap/(0.3*wide));
    let day = saturate(max(max(lit.w,0.8*ahead),0.8*dusk));
    let veil = wide*mix(0.22,0.5,day);
    // Nine pixel widths in wide gave the bright core just 0.63 pixel.
    // A live backlit rim needs the diagonal footprint even at a far corner.
    let core = max(0.07*wide, ahead * universe.lights[slot].shine_rgb.w);
    let fall = mix(0.7,1.5,day)*exp(-gap/core)+0.16*exp(-gap/(0.22*wide))+mix(0.03,0.27,day)*exp(-gap/veil);
    // Towards the sun the haze shines, in light that the long way through the air has reddened.
    let low = e5_dusk_colour(slot,mix(16.,8.,saturate(dusk)))*0.12;
    let light = mix(lit.rgb,low,0.93*saturate(dusk))*mix(vec3f(1.),2.5*exp(-air.rgb*7.),ahead);
    // Full sunlight in clear air: the brightest line of the planet, light blue at the ground.
    // The gold of dusk is haze in front of the sun, as dense in red as in blue.
    let clear = e5_orbit_depth(air.rgb);
    let depth = mix(clear,vec3f(max(clear.r,max(clear.g,clear.b))*0.6),0.9*saturate(dusk));
    let rim = light*(1.+0.9*day)*(vec3f(1.)-exp(-depth*(3.4*fall*(1.-smoothstep(0.35,1.,gap/end)))));
    if universe.lights[slot].shine_rgb.w <= 0. || ahead <= 0. { return rim; }
    // Relief can hide the entire low line. Conversely a sight line over a
    // valley can intersect the reference cube, where away has no direction.
    // Carry a fraction of the same low sunlight through the inner veil,
    // independent of which pair of faces the nearest point selected.
    let inner = max(core,0.22*height);
    let beam = e5_dusk_colour(slot,9.5) * (0.12 * ahead * exp(-gap/inner));
    // Keep the original bright core on a dark-adapted surface. As in the
    // dusk band over the ground, only the extra glow rolls off at 0.3.
    let gain = 1. / (1. + max(beam.r,max(beam.g,beam.b)) * universe.exposure_fill.x / 0.3);
    return max(rim,beam * gain * (1.-smoothstep(0.35,1.,gap/end)));
}

// Daylight on air that hangs over the faces along `out` (body axes), A its strength. Where the
// sun stands low over a face the palette itself turns warm. A fourth, weak share from all around
// keeps the dark side of the rim from ending (A).
fn e5_orbit_daylight(slot: u32, out: vec3f, sun_dir: vec3f) -> vec4f {
    let sines = vec4f(sign(out)*sun_dir,0.72);
    let shares = vec4f(out*out*smoothstep(vec3f(-0.12),vec3f(0.5),sines.xyz),0.035);
    var light = vec3f(0.);
    for (var i = 0u; i < 4u; i++) {
        if shares[i] < 1e-3 { continue; }
        light += shares[i]*e5_haze_colour(slot,asin(clamp(sines[i],-1.,1.)));
    }
    return vec4f(light,shares.x+shares.y+shares.z);
}

// The optical depth behind the colour of the rim. Thin air counts up to twice its share, or the
// rim of Glacia disappears beside Heimat's (A).
fn e5_orbit_depth(zenith: vec3f) -> vec3f {
    return zenith*clamp(0.3/max(max(zenith.r,max(zenith.g,zenith.b)),1e-4),1.,2.2);
}

// The cloud cover in front of a body's surface at `limit_m`: radiance before exposure, A the
// cover. It is the layer of clouds.wgsl, its weather read at mid-height with the footprint of a
// pixel: a cloud seen from here is the one that hangs over the ground there. Relief that rises
// above the layer stands out of it.
fn e5_orbit_clouds(slot: u32, ray: vec3f, limit_m: f32, pixel: f32) -> vec4f {
    let code = e5_weather_code(slot);
    if code == 0u { return vec4f(0.); }
    let radius = universe.lights[slot].centre_radius.w;
    let closed = (code&128u) != 0u;
    let weather = e5_weather(code,radius);
    let layer = vec4f(0.,0.,select(0.5,0.95,closed),150.*f32((code>>20u)&31u));
    let sheet = radius*(1.+f32((code>>25u)&15u)/96.);
    let sight = e5_orbit_ray(slot,ray);
    let inv = 1./select(sight.dir,vec3f(1e-12),abs(sight.dir)<vec3f(1e-12));
    let lo = min((-vec3f(sheet)-sight.origin)*inv,(vec3f(sheet)-sight.origin)*inv);
    let start = max(lo.x,max(lo.y,lo.z));
    let distance = sight.along+start;
    let above = smoothstep(0.,0.004*radius,limit_m-distance);
    if distance <= 0. || above <= 0. { return vec4f(0.); }
    let p = sight.origin+start*sight.dir;
    // The rounded normal keeps the filter continuous at an edge.
    let up = normalize(sign(p)*pow(abs(p/sheet),vec3f(14.)));
    let slope = abs(dot(up,sight.dir));
    let pixel_m = 1.15*distance*pixel;
    let footprint = pixel_m/(layer.w*max(slope,0.5));
    let region = e5_weather_region(p,weather,closed);
    let field = e5_cloud_field(p,layer,weather,region,footprint,5u,0.35);
    if field.x <= 0. { return vec4f(0.); }
    let sun = body_unrotate(universe.lights[slot].rotation,universe.lights[slot].sun_angle.xyz);
    let root = vec3f(vec3u((code>>8u)&15u,(code>>12u)&15u,(code>>16u)&15u))/15.;
    // Ash and sulphur take their colour on again with the thickness, as from below.
    let tint = root*root;
    let white = tint*pow(max(tint,vec3f(1e-4)),vec3f(0.35*field.y));
    var rgb = universe.lights[slot].solar_rgb.rgb*universe_eclipse(slot,ray*distance)
        * e5_cloud_top_beam(universe.lights[slot].extinction_top.rgb,dot(up,sun))
        * (e5_cloud_far(closed)*e5_cloud_ice(tint)*e5_cloud_top(p,up,sun,layer,weather,region,footprint,field.z,slope));
    rgb = e5_sunlit_face(rgb)+e5_cloud_night(slot,p,rgb);
    return vec4f(white*rgb,e5_cloud_hide(field)*above);
}
