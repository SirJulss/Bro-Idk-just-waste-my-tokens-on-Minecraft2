// Rows 32 to 47 of the packed optics LUT. Bilinear texel-centre coordinates
// keep the irradiance independent of the multiple-scattering rows above it.
// The return value is unit-incident irradiance, without any pre-exposure.
fn atmosphere_irradiance(table: texture_2d<f32>, filter_lut: sampler, altitude_m: f32,
                         top_m: f32, source_sine: f32) -> vec3f {
    if top_m <= 0. { return vec3f(0.); }
    let point = saturate(vec2f(altitude_m/top_m,0.5+0.5*source_sine));
    let uv = (point * vec2f(63.,15.) + vec2f(0.5,32.5)) / vec2f(64.,48.);
    return textureSampleLevel(table,filter_lut,uv,0.).rgb;
}

// Camera-up centred sky parameterisation. Signed quadratic elevation puts
// most samples near the horizon. Keep this inverse together with the writer.
fn atmosphere_up(up: vec3f) -> vec3f {
    if dot(up,up) <= 1e-12 { return vec3f(0,1,0); }
    return normalize(up);
}

fn atmosphere_basis(up: vec3f) -> mat3x3f {
    let y = atmosphere_up(up);
    let reference = select(vec3f(0,1,0), vec3f(0,0,1), abs(y.y) > 0.94);
    let x = normalize(cross(reference,y));
    return mat3x3f(x,y,cross(x,y));
}

fn atmosphere_sky_uv(dir: vec3f, up: vec3f) -> vec2f {
    let local = transpose(atmosphere_basis(up)) * dir;
    let altitude = asin(clamp(local.y,-1.,1.)) * 0.6366197723675814;
    var azimuth = 0.;
    if dot(local.xz,local.xz) > 1e-12 {
        azimuth = atan2(local.z,local.x);
    }
    return vec2f(azimuth * 0.15915494309189535 + 0.5,
                 0.5 - 0.5 * sign(altitude) * sqrt(abs(altitude)));
}

// Whether a reduced target holds two render pixels per texel and axis, an odd last one alone.
fn atmosphere_paired(size: vec2u, full: vec2u) -> vec2<bool> {
    return size == (full + vec2u(1)) / 2u;
}

// The render pixel that a texel of the aerial pass traces. At half resolution it is the second of
// its pair, also where a scale or a window leaves an odd side. Otherwise the pixel under the
// texel's centre, rounded down. The writer and all readers share this mapping.
fn atmosphere_traced(texel: vec2u, size: vec2u, full: vec2u) -> vec2u {
    let centre = ((2u*texel + vec2u(1))*full)/(2u*size);
    let second = 2u*texel + vec2u(1);
    return min(select(centre, second, atmosphere_paired(size,full)), full - vec2u(1));
}

// Explicit bilinear lookup with azimuth wrap, for passes without the wrapping sampler.
fn atmosphere_sky_load(table: texture_2d<f32>, uv: vec2f) -> vec4f {
    let size = vec2i(textureDimensions(table));
    let coord = uv*vec2f(size)-vec2f(0.5);
    let at = vec2i(floor(coord));
    let f = fract(coord);
    let x = (at.x+size.x)%size.x;
    let next = (x+1)%size.x;
    let y = clamp(at.y,0,size.y-1);
    let below = clamp(at.y+1,0,size.y-1);
    let a = mix(textureLoad(table,vec2i(x,y),0),textureLoad(table,vec2i(next,y),0),f.x);
    let b = mix(textureLoad(table,vec2i(x,below),0),textureLoad(table,vec2i(next,below),0),f.x);
    return mix(a,b,f.y);
}

fn atmosphere_sky_ray(uv: vec2f, up: vec3f) -> vec3f {
    let t = 1. - 2. * uv.y;
    let elevation = (t * abs(t)) * 1.5707963267948966;
    let azimuth = (uv.x - 0.5) * 6.283185307179586;
    let c = cos(elevation);
    return atmosphere_basis(up) * vec3f(c*cos(azimuth), sin(elevation), c*sin(azimuth));
}
