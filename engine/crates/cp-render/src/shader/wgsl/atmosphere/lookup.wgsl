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

fn atmosphere_sky_ray(uv: vec2f, up: vec3f) -> vec3f {
    let t = 1. - 2. * uv.y;
    let elevation = (t * abs(t)) * 1.5707963267948966;
    let azimuth = (uv.x - 0.5) * 6.283185307179586;
    let c = cos(elevation);
    return atmosphere_basis(up) * vec3f(c*cos(azimuth), sin(elevation), c*sin(azimuth));
}
