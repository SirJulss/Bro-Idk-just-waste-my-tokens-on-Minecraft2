#include "sky/background.wgsl"

// One logical read of the completed catalogue buffer. Foreground visibility
// and occultation were applied to the individual taps before saturation.
@group(1) @binding(0) var<storage, read> map_bins: array<vec4u>;

@fragment
fn map_background(in: FullscreenVertex) -> @location(0) vec4f {
    let p = vec2u(in.position.xy);
    let b = map_bins[p.y * u32(sky.viewport.x) + p.x];
    let carry = (vec3u(b.w) >> vec3u(0, 10, 20)) & vec3u(1023);
    let stars = vec3f(carry) * 64. + vec3f(b.xyz) * (1. / 67108864.);
    let base = sky_background(in.position.xy, sky.solar.params.x > 0.);
    return vec4f(min(vec3f(60000.), base.rgb + stars), 0.);
}
