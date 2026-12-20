#include "common/fullscreen.wgsl"

struct Point {
    direction: vec3<f32>, depth: f32,
    flux: vec3<f32>, weight: f32,
}
struct SolarFace {
    edges:array<vec4f,4>, rows:array<vec4f,3>, normal:vec4f,
}
struct Solar {
    faces:array<SolarFace,3>, arcs:array<vec4f,12>, params:vec4f,
    sampling:vec4f, source:vec4f, flux_width:vec4f, bounds:vec4f,
    texture:vec4f, // x: share of the granulation and edge darkening (solar_face.wgsl)
}
struct Uniforms {
    render_to_clip: mat4x4<f32>,
    clip_to_render: mat4x4<f32>,
    galaxy_to_render: mat4x4<f32>,
    eye_hi: vec4<f32>, eye_lo: vec4<f32>,
    viewport: vec4<f32>, // width, height, focal length in pixels, exposure
    stars: vec4<f32>, // minimum flux, aperture gain, volume weight, number of body points
    solar: Solar,
    up_column: vec4<f32>, extinction: vec4<f32>,
    glow_scale: vec4<f32>, volume_scale: vec4<f32>,
    volume_centre_steps: vec4<f32>, // box centre relative to eye in pc, 64 or 32 steps
    volume_disc: vec4<f32>, // the galaxy volume's disc colour, the bulge's extent in the plane (pc)
    volume_bulge: vec4<f32>, // its bulge colour, the bulge's extent perpendicular to the plane (pc)
    glow_contrast: vec4<f32>, // the panorama's contrast exponent and reference luminance (times its gain)
    points: array<Point, 17>, // last slot reserved for the unresolved sun
}
@group(0) @binding(0) var<uniform> sky: Uniforms;
@group(0) @binding(1) var resolved: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var panorama: texture_2d<f32>;
@group(0) @binding(4) var volume: texture_3d<f32>;
@group(0) @binding(5) var linear_sampler: sampler;

fn pixel_from_ndc(ndc: vec2<f32>) -> vec2<f32> {
    return (ndc * vec2<f32>(0.5, -0.5) + 0.5) * sky.viewport.xy;
}

fn transmittance(p: vec2<i32>) -> f32 { return clamp(textureLoad(resolved, p, 0).a, 0.0, 1.0); }

fn max_rgb(v: vec3<f32>) -> f32 { return max(max(v.x, v.y), v.z); }

fn extinction_at_sine(elevation_sine: f32) -> vec3<f32> {
    if sky.up_column.w <= 0.0 {
        return vec3<f32>(1.0);
    }
    let sine = clamp(elevation_sine, -0.034899497, 1.0);
    let mass = 1.0 / max(0.02, sine + 0.50572 * pow(degrees(asin(sine)) + 6.07995, -1.6364));
    return exp(-sky.extinction.rgb * (sky.up_column.w * mass));
}
fn extinction(dir: vec3<f32>) -> vec3<f32> {
    return extinction_at_sine(dot(dir, sky.up_column.xyz));
}

// Perspective pixel solid angle is cos(view angle)^3 / focal^2.
fn inverse_pixel_sr(forward: f32) -> f32 {
    return sky.viewport.z * sky.viewport.z / (forward * forward * forward);
}
@vertex
fn fullscreen(@builtin(vertex_index) v: u32) -> FullscreenVertex {
    return FullscreenVertex(fullscreen_position(v));
}

@fragment
fn limit_hdr() -> @location(0) vec4<f32> { return vec4<f32>(vec3<f32>(60000.0), 0.0); }
