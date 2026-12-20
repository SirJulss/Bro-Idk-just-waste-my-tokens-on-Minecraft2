#include "sky/solar.wgsl"

struct Splat {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) centre: vec2<f32>,
    @location(1) @interpolate(flat) flux: vec3<f32>,
    @location(2) @interpolate(flat) point_depth: f32,
    @location(3) @interpolate(flat) glare: f32,
    @location(4) @interpolate(flat) solar: u32,
    @location(5) @interpolate(flat) core_scale: f32,
}

// Standard normal CDF (Abramowitz-Stegun 26.2.17); sigma = 0.6 output pixels.
fn cdf(x: vec2<f32>) -> vec2<f32> {
    let z = x / 0.6;
    let t = 1.0 / (1.0 + 0.2316419 * abs(z));
    let p = 0.39894228 * exp(-0.5 * z * z) * t *
        (0.31938153 + t * (-0.356563782 + t * (1.781477937 + t * (-1.821255978 + t * 1.330274429))));
    return select(p, 1.0 - p, z >= vec2<f32>(0.0));
}

fn invisible() -> Splat {
    return Splat(vec4<f32>(2.0, 2.0, 0.0, 1.0), vec2<f32>(0.0), vec3<f32>(0.0), 0.0, 0.0,0u, 0.);
}

// `glare_only`: the share of the irradiance in the glare is given (a resolved sun's, whose cube
// draws the core); otherwise the splat computes it from its peak and draws its own core.
fn project(v: u32, dir: vec3<f32>, irradiance: vec3<f32>, point_depth: f32, star: bool,
           glare_only: bool, given_glare: f32) -> Splat {
    let clip = sky.render_to_clip * vec4<f32>(dir, 0.0);
    if clip.w <= 0.0 {
        return invisible();
    }
    let centre = pixel_from_ndc(clip.xy / clip.w);
    if any(centre < vec2<f32>(-17.0)) || any(centre > sky.viewport.xy + 17.0) {
        return invisible();
    }
    let flux = irradiance * inverse_pixel_sr(clip.w);
    let glare = select(0.08 * smoothstep(4.0, 32.0, max_rgb(flux)), given_glare, glare_only);
    if glare_only && glare <= 0.0 {
        return invisible();
    }
    if star {
        let d = floor(centre) - centre;
        let peak = cdf(d + 1.0) - cdf(d);
        if max_rgb(flux) * peak.x * peak.y < 0.000244140625 {
            return invisible();
        }
    }
    let radius = select(2.0, 16.0, glare > 0.0);
    let corner = vec2<f32>(f32(v & 1u), f32(v >> 1u));
    let pixel = floor(centre) - radius + corner * (2.0 * radius + 1.0);
    let ndc = (pixel / sky.viewport.xy - 0.5) * vec2<f32>(2.0, -2.0);
    let base = floor(centre) - centre - 2.;
    let norm = cdf(base + 5.) - cdf(base);
    return Splat(vec4<f32>(ndc, 0.0, 1.0), centre, flux, point_depth, glare,0u,
                 select((1. - glare) / (norm.x * norm.y), 0., glare_only));
}

@vertex
fn star_vertex(@builtin(vertex_index) v: u32, @location(0) offset: vec3<f32>, @location(1) home_flux: vec3<f32>) -> Splat {
    let relative = (offset - sky.eye_hi.xyz) - sky.eye_lo.xyz;
    let distance2 = dot(relative, relative);
    if distance2 <= 0.0 {
        return invisible();
    }
    let flux = home_flux * (dot(offset, offset) / distance2);
    if max_rgb(flux) < sky.stars.x {
        return invisible();
    }
    let dir = (sky.galaxy_to_render * vec4<f32>(relative * inverseSqrt(distance2), 0.0)).xyz;
    let visible_flux = flux * extinction(dir) * (sky.viewport.w * sky.stars.y * (1.0 - sky.stars.z));
    return project(v, dir, visible_flux, 0.0, true, false, 0.0);
}

@vertex
fn point_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) index: u32) -> Splat {
    let p = sky.points[index];
    let solar = index == 16u;
    let transmission=select(vec3f(1),extinction(p.direction),solar);
    // A resolved sun (sampling.z == 0) keeps the glare of its splat: the cube draws the core
    // and this splat only the glare share the CPU took from the core (`solar.rs`).
    let glare_only = solar && sky.solar.sampling.z == 0.;
    var result=project(v,p.direction,p.flux*p.weight*transmission,p.depth,false,glare_only,
                       sky.solar.sampling.w);
    result.solar=u32(solar);
    return result;
}

// A live frame's sun from afar. Its flux lies up to twenty-five stops above white, so the glare
// above is a hard white disc of one size at every distance. Here the halo stays below white. Its
// height, its width and the size of the point follow the logarithm of the flux before exposure,
// so that an eye adapting to the dark cannot undo the distance. At the end the point is a star
// like any other.
fn solar_far_light(in: Splat, core: f32, r2: f32) -> vec3f {
    let flux = max_rgb(in.flux);
    if flux <= 0. { return vec3f(0.); }
    let near = solar_flux_scale(flux / sky.viewport.w);
    // Past that distance the point fades by a little less than half for every ten times as far.
    let shown = min(flux, 3. * exp2(0.12 * min(0., log2(max(flux / sky.viewport.w, 1e-30))))
                          + 200. * near * near * near);
    let halo = solar_halo(near, sqrt(r2), sqrt(0.6 * sky.solar.sampling.y), 16.) * smoothstep(8., 64., flux);
    return in.flux * (core * shown / flux) + halo;
}

@fragment
fn splat_fragment(in: Splat) -> @location(0) vec4<f32> {
    let delta = in.position.xy - in.centre;
    var weight = 0.0;
    if all(abs(floor(in.position.xy) - floor(in.centre)) <= vec2<f32>(2.0)) {
        let xy = cdf(delta + 0.5) - cdf(delta - 0.5);
        weight = in.core_scale * xy.x * xy.y;
    }
    let r2 = dot(delta, delta);
    let live_sun = in.solar != 0u && bitcast<u32>(sky.solar.texture.w) != 0u;
    let core = weight;
    if in.glare > 0.0 && r2 <= 256.0 {
        if in.solar == 0u {
            // Unit integral of (1+r²/4)^-2.5 over the disc of radius 16.
            weight += in.glare * 0.11959442 * pow(1.0 + r2 * 0.25, -2.5);
        } else {
            // The sun's glare runs out to zero at 16 px instead of ending there in a step:
            // (1+r²/4)^-2.5 (1-r²/256)², unit integral over the same disc.
            let taper = 1.0 - r2 * (1.0 / 256.0);
            weight += in.glare * 0.12547780 * pow(1.0 + r2 * 0.25, -2.5) * taper * taper;
        }
    }
    let pixel = vec2<i32>(in.position.xy);
    let ndc = (in.position.xy / sky.viewport.xy - 0.5) * vec2f(2, -2);
    let ray = (sky.clip_to_render * vec4f(ndc, 0, 1)).xyz;
    let view_depth = in.point_depth * length(ray);
    var visibility = transmittance(pixel);
    if in.point_depth > 0.0 {
        let scene = textureLoad(depth, pixel, 0);
        if scene > 0.0 && view_depth > scene {
            visibility = 1.0;
        }
    }
    if in.solar == 0u {
        visibility *= solar_mask(in.position.xy, view_depth);
        if in.point_depth == 0. && sky.glow_contrast.w > 0. {
            // A live frame's stars. Lit air and the light of a cloud outshine them, and a veil that
            // takes half of a planet's light takes most of a faint point's.
            let behind = max_rgb(textureLoad(resolved, pixel, 0).rgb);
            visibility *= visibility * (1. - smoothstep(0.05, 0.2, behind));
        }
    }
    if live_sun {
        return vec4f(min(solar_far_light(in, core, r2) * visibility, vec3f(60000.)), 0.);
    }
    return vec4<f32>(min(in.flux * (weight * visibility), vec3<f32>(60000.0)), 0.0);
}
