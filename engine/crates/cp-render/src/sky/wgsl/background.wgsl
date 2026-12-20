#include "sky/solar.wgsl"
#include "common/octahedral.wgsl"

// The Milky Way panorama's radiance at `uv` (gain included), with its contrast
// (`SkyRenderer::set_diffuse_contrast`): below the reference luminance the radiance falls by
// (L / reference)^exponent.
// Evaluate contrast on the light reaching the eye through clear air.
// Attenuation of the radiance itself is applied once by the caller.
fn panorama_radiance(uv: vec2f, transmission: vec3f) -> vec3f {
    let diffuse = textureSampleLevel(panorama, linear_sampler, uv, 0.).rgb * sky.glow_scale.rgb;
    if sky.glow_contrast.x <= 0. {
        return diffuse;
    }
    let l = dot(diffuse * transmission, vec3f(0.2126, 0.7152, 0.0722));
    return diffuse * pow(clamp(l / sky.glow_contrast.y, 0., 1.), sky.glow_contrast.x);
}

// A shoulder for the dark-adapted panorama of E5's live eye. The galactic centre is up to fifty
// times brighter than the band and stood over the landscape like a second sun. The display level
// glow_contrast.z bounds its luminance and keeps the hue. `radiance` is what reaches the eye
// before the exposure. Zero is neutral and returns exactly one (measured frames).
fn panorama_shoulder(radiance: vec3f) -> f32 {
    if sky.glow_contrast.z <= 0. { return 1.; }
    let shown = dot(radiance, vec3f(0.2126, 0.7152, 0.0722)) * sky.viewport.w;
    return 1. / (1. + shown / sky.glow_contrast.z);
}

struct PanoramaVertex {
    @builtin(position) position: vec4f,
    @location(0) galactic_ray: vec3f,
    @location(1) height: f32,
}

@vertex
fn panorama_vertex(@builtin(vertex_index) v: u32) -> PanoramaVertex {
    let clip = fullscreen_position(v);
    let ray = (sky.clip_to_render * clip).xyz;
    let gal = (transpose(sky.galaxy_to_render) * vec4f(ray, 0.)).xyz;
    return PanoramaVertex(clip, gal, dot(ray, sky.up_column.xyz));
}

// With no visible sun and no volume the remaining ray transforms are linear.
// Interpolate the unnormalised ray across the triangle and normalise at the sample.
@fragment
fn panorama_fragment(in: PanoramaVertex) -> @location(0) vec4f {
    let t = transmittance(vec2i(in.position.xy));
    if t == 0. { return vec4f(0); }
    let inv_length = inverseSqrt(dot(in.galactic_ray, in.galactic_ray));
    // Octahedral projection divides by the L1 norm, cancelling any ray length.
    let uv = octahedral_encode(in.galactic_ray.xzy);
    let transmission = extinction_at_sine(in.height * inv_length);
    let diffuse = panorama_radiance(uv, transmission);
    let hdr = diffuse * (sky.viewport.w * t) * transmission * panorama_shoulder(diffuse * transmission);
    return vec4f(clamp(hdr, vec3f(0), vec3f(60000)), 0);
}

// Schedule 16 independent trilinear loads before consuming any of them. A
// fetch followed immediately by the early-out serialises the entire ray on Pascal.
fn galaxy_samples(uvw: vec3f, du: vec3f) -> mat4x2f {
    return mat4x2f(textureSampleLevel(volume, linear_sampler, uvw, 0.).rg,
                   textureSampleLevel(volume, linear_sampler, uvw + du, 0.).rg,
                   textureSampleLevel(volume, linear_sampler, uvw + 2. * du, 0.).rg,
                   textureSampleLevel(volume, linear_sampler, uvw + 3. * du, 0.).rg);
}

// Four original midpoint samples, composed front to back. Return radiance and
// remaining transmission. Mask individual contributions at the original cutoff.
fn galaxy_accumulate(samples: mat4x2f, step: f32, incoming: vec2f) -> vec2f {
    let dust = vec4f(samples[0].y, samples[1].y, samples[2].y, samples[3].y) * sky.volume_scale.y;
    let emit = vec4f(samples[0].x, samples[1].x, samples[2].x, samples[3].x) * sky.volume_scale.x;
    let tau = dust * step;
    let t = exp(-tau);
    let integral = select(step * (1. - 0.5 * tau), (1. - t) / max(dust, vec4f(1e-30)), tau > vec4f(0.001));
    let entry = incoming.y * vec4f(1., t.x, t.x * t.y, t.x * t.y * t.z);
    let weight = select(vec4f(0), entry, entry >= vec4f(0.001));
    return vec2f(incoming.x + dot(weight, emit * integral), entry.w * t.w);
}

// Slab intersection in home-relative parsecs: the volume spans 20 kpc by 5 kpc (half extents,
// `cp_universe::galaxy::VOLUME_HALF_EXTENT_PC`). March the intersected chord, even for an
// external eye.
fn galaxy(dir: vec3<f32>) -> f32 {
    let half_size = vec3<f32>(20000.0, 5000.0, 20000.0);
    let origin = -sky.volume_centre_steps.xyz;
    let safe_dir = select(vec3<f32>(1e-20), dir, abs(dir)>vec3<f32>(1e-20));
    let a = (-half_size - origin) / safe_dir;
    let b = (half_size - origin) / safe_dir;
    let lo = min(a, b);
    let hi = max(a, b);
    let start = max(0.0, max(lo.x, max(lo.y, lo.z)));
    let end = min(hi.x, min(hi.y, hi.z));
    if end <= start {
        return 0.0;
    }
    let steps = sky.volume_centre_steps.w;
    let step = (end - start) / steps;
    if sky.volume_scale.z > 0. {
        let dust = sky.volume_scale.y;
        let tau = dust * (end - start);
        var chord = end - start;
        if tau > 6.90775528 {
            chord = step * ceil(6.90775528 / (dust * step));
        }
        let depth = dust * chord;
        let integral = select(chord * (1. - 0.5 * depth),
                              (1. - exp(-depth)) / max(dust, 1e-30), depth > 0.001);
        return sky.volume_scale.x * integral;
    }
    var uvw = 0.5 + (origin + (start + 0.5 * step) * dir) / (2.0 * half_size);
    let du = dir * step / (2.0 * half_size);
    var transfer = vec2f(0, 1);
    // Both quality tiers (32 and 64) contain whole batches.
    for (var i = 0u; i < u32(steps); i += 16u) {
        let a = galaxy_samples(uvw, du);
        let b = galaxy_samples(uvw + 4. * du, du);
        let c = galaxy_samples(uvw + 8. * du, du);
        let d = galaxy_samples(uvw + 12. * du, du);
        transfer = galaxy_accumulate(a, step, transfer);
        transfer = galaxy_accumulate(b, step, transfer);
        transfer = galaxy_accumulate(c, step, transfer);
        transfer = galaxy_accumulate(d, step, transfer);
        if transfer.y < 0.001 { break; }
        uvw += 16. * du;
    }
    return transfer.x;
}

// The colour of the galaxy volume along `dir`: the bulge's warm light where the ray passes close
// to the galactic centre, the disc's blue-white beyond (`cp_universe::galaxy::DISC_COLOR`). One
// evaluation per pixel from the ray's closest approach, outside the march.
fn galaxy_tint(dir: vec3<f32>) -> vec3<f32> {
    let origin = -sky.volume_centre_steps.xyz;
    let closest = origin + dir * max(0.0, -dot(origin, dir));
    let r = vec2f(length(closest.xz) / sky.volume_disc.w, closest.y / sky.volume_bulge.w);
    return mix(sky.volume_disc.rgb, sky.volume_bulge.rgb, exp(-dot(r, r)));
}

// What reaches the eye from a face of the sun at `depth_sun`: the foreground's transmission `t`,
// but only where the scene lies before it, and the share that nearer points leave.
fn solar_transmission(pixel: vec2f, depth_sun: f32, scene: f32, t: f32) -> f32 {
    var transmit = select(t, 1., scene > 0. && depth_sun > scene);
    for (var j = 0u; j < u32(sky.stars.w); j++) {
        let body = sky.points[j];
        let clip = sky.render_to_clip * vec4f(body.direction, 0);
        if clip.w > 0. && body.depth > depth_sun * clip.w {
            let d = pixel - pixel_from_ndc(clip.xy / clip.w);
            transmit *= 1. - body.weight * 0.442097 * exp(-dot(d, d) / 0.72);
        }
    }
    return transmit;
}

// The halo of a live frame's blazing cube, `gap` from its silhouette.
fn solar_blaze_halo(gap: f32) -> vec3f {
    let near = solar_flux_scale(max_rgb(sky.solar.flux_width.rgb) * sky.viewport.z * sky.viewport.z);
    return solar_halo(near, gap * sky.viewport.z, sqrt(0.6 * sky.solar.sampling.y),
                      4.8 * sky.solar.flux_width.w * sky.viewport.z);
}

// How much lit air lies before the sun, from 0 in space to about 0.8 on the ground of Heimat.
fn solar_air() -> f32 {
    return 1. - exp(-12. * sky.up_column.w * sky.extinction.g);
}

// The lit air around the sun in a planet's sky, in display light. Its haze is grey by itself.
// What reaches the eye has lost its blue on the same way as the sun: pale gold by day and
// deeper the lower the sun stands. Vacuum has none and thin air little.
// It grows with the brightness of the sky behind it, or a bright haze would swallow it.
fn solar_aureole(ray: vec3f, pixel: vec2f) -> vec3f {
    if sky.up_column.w <= 0. { return vec3f(0.); }
    let away = length(ray - sky.solar.source.xyz);
    let beam = extinction(sky.solar.source.xyz);
    let clear = max(max_rgb(beam), 1e-6);
    // The blue of the sky lies over this light, so the gold has to be deeper than it looks.
    let gold = pow(beam / clear, vec3f(1.5)) * vec3f(1., 0.70, 0.24);
    let behind = dot(textureLoad(resolved, vec2i(pixel), 0).rgb, vec3f(0.2126, 0.7152, 0.0722));
    let light = (0.7 + 1.4 * behind) * exp(-away / 0.014) + (0.3 + 1.1 * behind) * exp(-away / 0.045);
    return gold * (light * solar_air() * sqrt(sqrt(clear)) * (1. - smoothstep(0.08, 0.155, away)));
}

// The sun of a live frame from near. On the way there the blaze fades over its logarithm, as an
// eye adapts, and the two ends meet without a step. A path of its own: next to the face profile
// and its quadrature the registers of both slow down every pixel of a sun that fills the view.
fn solar_near_view(ray: vec3f, pixel: vec2f, t: f32) -> vec4f {
    var surface = vec3f(0.);
    var core = 0.;
    var coverage = 0.;
    if solar_core_possible(pixel) {
        let scene = textureLoad(depth, vec2i(pixel), 0);
        for (var i = 0u; i < 3u; i++) {
            if i >= u32(sky.solar.params.x) { break; }
            let hit = solar_footprint(i, pixel, false);
            if hit.z <= 0. { continue; }
            let seen = hit.z * solar_transmission(pixel, solar_depth(i, hit.xy), scene, t);
            surface += solar_surface(i, hit.xy, ray) * hit.z;
            core += seen;
            coverage += hit.z;
        }
    }
    let air = extinction(ray);
    // The display light stands for one far above white. Thin haze and low air leave the sun
    // glowing, a closed layer of ash hides it instead of showing a pale box. Near the sun, where
    // the eye has adapted to the surface, they dim it as they dim anything else.
    let clear = max(max_rgb(air), 1e-6);
    let through = core / max(coverage, 1e-6);
    surface *= mix(smoothstep(0.05, 0.45, through) * sqrt(sqrt(clear)), through * clear, sky.solar.texture.z)
        * air / clear;
    coverage = clamp(coverage, 0., 1.);
    // Behind a body the glow goes with the visible share of the sun.
    let open = (1. - coverage) * t * (1. - sky.solar.sampling.w);
    var halo = vec3f(0.);
    var aureole = vec3f(0.);
    if coverage < 1. && t > 0. {
        let gap = corona_distance(ray);
        // The corona itself stays when a body hides the sun. Near the sun the glow replaces it.
        if sky.solar.texture.z < 0.5 {
            let corona = (1. - coverage) * t * sky.solar.params.w * exp(-gap / sky.solar.flux_width.w);
            aureole = sky.solar.flux_width.rgb * (sky.viewport.w * corona) * air
                * (1. - smoothstep(0.1, 0.5, sky.solar.texture.z));
        }
        surface += open * (e5_sun_glow(gap) + solar_prominences(ray)) * air;
        halo = open * solar_blaze_halo(gap);
        aureole += open * solar_aureole(ray, pixel);
    }
    if sky.solar.texture.z >= 1. { return vec4f(surface + aureole, coverage); }
    // With the distance the surface grows up to four times as bright and keeps its colours. Only
    // a small sun goes over into the blaze, for which the mean of the face profile is enough.
    var warm = surface * exp2(2. * (1. - sky.solar.texture.z));
    // Through air the sun has to outshine the sky that lies over its disc and takes its gold.
    warm *= mix(vec3f(1.), vec3f(8., 5.6, 2.4), solar_air());
    let share = smoothstep(0., 0.01, sky.solar.texture.z);
    if share >= 1. { return vec4f(warm + aureole, coverage); }
    let blaze = (sky.solar.flux_width.rgb * (sky.viewport.w * 0.7 * core * sky.solar.params.z) + halo) * air;
    return vec4f(exp2(mix(log2(clamp(blaze, vec3f(1e-6), vec3f(60000.))), log2(max(warm, vec3f(1e-6))), share))
                 + aureole, coverage);
}

// Solar RGB is unattenuated incident flux. Foreground geometry and points
// cover only faces behind them; the integrated CPU visibility is for splats.
fn sunlight(ray: vec3f, pixel: vec2f, t: f32) -> vec4f {
    if sky.solar.params.x == 0. || length(ray - sky.solar.source.xyz) > sky.solar.source.w {
        return vec4f(0);
    }
    if sky.solar.texture.z > 0. { return solar_near_view(ray, pixel, t); }
    var core = 0.;
    var coverage = 0.;
    if solar_core_possible(pixel) {
        let scene = textureLoad(depth, vec2i(pixel), 0);
        for (var i = 0u; i < 3u; i++) {
            if i >= u32(sky.solar.params.x) { break; }
            let integrate = sky.solar.sampling.y < 25.;
            let hit = solar_footprint(i, pixel, integrate);
            if hit.z <= 0. {
                continue;
            }
            let transmit = solar_transmission(pixel, solar_depth(i, hit.xy), scene, t);
            core += select(hit.z * solar_profile(i, hit.xy, ray), hit.w, integrate) * transmit;
            coverage += hit.z;
        }
    }
    coverage = clamp(coverage, 0., 1.);
    if sky.solar.sampling.z > 0. {
        return vec4f(0, 0, 0, coverage);
    }
    var radiance = core * sky.solar.params.z;
    var halo = vec3f(0.);
    if coverage < 1. && t > 0. {
        let gap = corona_distance(ray);
        radiance += (1. - coverage) * t * sky.solar.params.w * exp(-gap / sky.solar.flux_width.w);
        // A live frame's blaze glows. Behind a body it fades with the visible share of the sun.
        if sky.solar.texture.z < 0. {
            halo = solar_blaze_halo(gap) * ((1. - coverage) * t * -sky.solar.texture.z);
        }
    }
    // The glare share of a small resolved sun is drawn by its splat (`splat.wgsl`).
    radiance *= 1. - sky.solar.sampling.w;
    if sky.solar.texture.z < 0. {
        return vec4f((sky.solar.flux_width.rgb * (sky.viewport.w * radiance) + halo) * extinction(ray), coverage);
    }
    if sky.solar.texture.y > 0. && coverage < 1. && t > 0. {
        let loop_light = solar_prominences(ray) * (0.14 * (1. - coverage) * t * sky.solar.params.z * sky.solar.texture.x);
        return vec4f(sky.solar.flux_width.rgb * sky.viewport.w * (vec3f(radiance) + loop_light) * extinction(ray), coverage);
    }
    return vec4f(sky.solar.flux_width.rgb * (sky.viewport.w * radiance) * extinction(ray), coverage);
}

@fragment
fn background(in:FullscreenVertex) -> @location(0) vec4<f32> {
    return sky_background(in.position.xy, true);
}

@fragment
fn diffuse_background(in: PanoramaVertex) -> @location(0) vec4f {
    let t = transmittance(vec2i(in.position.xy));
    if t == 0. { return vec4f(0); }
    let inv_length = inverseSqrt(dot(in.galactic_ray, in.galactic_ray));
    let weight = sky.stars.z;
    let galactic = in.galactic_ray * inv_length;
    let transmission = extinction_at_sine(in.height * inv_length);
    var radiance = galaxy(galactic) * weight * galaxy_tint(galactic);
    if weight < 1. {
        let uv = octahedral_encode(in.galactic_ray.xzy);
        radiance += panorama_radiance(uv, transmission) * (1. - weight);
    }
    let hdr = radiance * (sky.viewport.w * t) * transmission * panorama_shoulder(radiance * transmission);
    return vec4f(clamp(hdr, vec3f(0), vec3f(60000)), 0);
}

fn sky_background(pixel: vec2f, resolved_sun: bool) -> vec4f {
    let t = transmittance(vec2<i32>(pixel));
    if t == 0.0 && (!resolved_sun || !solar_core_possible(pixel)) {
        return vec4<f32>(0.0);
    }
    let ndc = (pixel / sky.viewport.xy - 0.5) * vec2<f32>(2.0, -2.0);
    let world = (sky.clip_to_render * vec4<f32>(ndc, 0.0, 1.0)).xyz;
    let ray = normalize(world);
    let gal = (transpose(sky.galaxy_to_render) * vec4<f32>(ray, 0.0)).xyz;
    let weight = sky.stars.z;
    let transmission = extinction(ray);
    var diffuse = vec3<f32>(0.0);
    if weight < 1.0 {
        let uv = octahedral_encode(gal.xzy);
        diffuse = panorama_radiance(uv, transmission) * (1.0 - weight);
    }
    if weight > 0.0 {
        diffuse += galaxy(gal) * weight * galaxy_tint(gal);
    }
    var solar = vec4f(0);
    if resolved_sun { solar = sunlight(ray,pixel,t); }
    let hdr = diffuse * (sky.viewport.w * t * (1.-solar.a)) * transmission
        * panorama_shoulder(diffuse * transmission) + solar.rgb;
    return vec4<f32>(clamp(hdr, vec3<f32>(0.0), vec3<f32>(60000.0)), 0.0);
}
