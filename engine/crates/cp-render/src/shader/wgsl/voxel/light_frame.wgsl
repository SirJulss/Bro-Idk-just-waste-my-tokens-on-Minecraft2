// Companion layout for cp_render::voxel::light_frame. Each E5 pass binds
// this uniform in its own group. Existing Frame and Universe data stay separate.
struct LightFrame {
    // Render width, height, output width, height (pixels).
    sizes: vec4<u32>,
    // Frame number (low and high), debug view, live perception.
    frame: vec4<u32>,
    // Cascades, texels per side, far update interval, penumbra (fixed/blocker/PCSS).
    shadows: vec4<u32>,
    // Contact steps, GTAO directions, GTAO divisor, clipmap levels.
    ambient: vec4<u32>,
    // Froxel dimensions and clipmap side in cells.
    volume: vec4<u32>,
    // Limb steps, resolution divisor, emission strength and ray range (f32 bits).
    limb: vec4<u32>,
    // E5 flags (bit 0 enabled, bit 1 half-size diffuse), clouds, bloom, haze blur.
    features: vec4<u32>,
    // Shadow range and contact range in metres, effective render scale and reciprocal.
    ranges: vec4<f32>,
}

const DEBUG_VIEW_SHADOW: u32 = 17u;
const DEBUG_VIEW_AMBIENT: u32 = 18u;
const DEBUG_VIEW_BLOCK_LIGHT: u32 = 19u;
const DEBUG_VIEW_CASCADE: u32 = 20u;
const DEBUG_VIEW_AERIAL: u32 = 21u;

// Linear diagnostics from the same receiver as the regular lighting result.
// Callers pass the cascade count as an out-of-range index beyond the last split.
struct LightDebugSample {
    shadow: f32,
    sky_visibility: f32,
    gtao: f32,
    cascade: u32,
    block_light: vec3<f32>,
    transmittance: vec3<f32>,
}

fn e5_debug_colour(light: LightFrame, probe: LightDebugSample, shaded: vec3<f32>) -> vec3<f32> {
    switch light.frame.z {
        case DEBUG_VIEW_SHADOW: {
            return vec3<f32>(saturate(probe.shadow));
        }
        case DEBUG_VIEW_AMBIENT: {
            let visibility = saturate(probe.sky_visibility);
            let ao = saturate(probe.gtao);
            return vec3<f32>(visibility, ao, visibility * ao);
        }
        case DEBUG_VIEW_BLOCK_LIGHT: {
            return sqrt(saturate(probe.block_light * 0.25));
        }
        case DEBUG_VIEW_CASCADE: {
            if probe.cascade >= light.shadows.x {
                return vec3<f32>(0.0);
            }
            let palette = array<vec3<f32>, 5>(
                vec3<f32>(0.0, 0.7, 1.0), vec3<f32>(0.0, 1.0, 0.3),
                vec3<f32>(1.0, 0.9, 0.0), vec3<f32>(1.0, 0.25, 0.0),
                vec3<f32>(0.8, 0.0, 1.0)
            );
            return palette[probe.cascade];
        }
        case DEBUG_VIEW_AERIAL: {
            return vec3<f32>(1.0) - saturate(probe.transmittance);
        }
        default: {
            return shaded;
        }
    }
}
