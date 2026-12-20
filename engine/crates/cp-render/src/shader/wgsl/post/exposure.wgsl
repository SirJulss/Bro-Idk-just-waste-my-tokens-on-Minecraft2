#include "voxel/ambient_sample.wgsl"
// LICHT §7.1. Read the centre of one pixel in each 4 x 4 block of the
// resolved image. Leave the post-TAA sky layer, bloom and display mapping out.
struct EnclosureHistogram {
    count: array<atomic<u32>,64>,
    sum: array<atomic<u32>,64>,
}

struct EnclosureParams {
    base_to_live: f32, // the source frame's P / P_live
    quantization: u32,
    open_above: f32,
    pad: u32,
}

struct EnclosureResult {
    histogram: EnclosureHistogram,
    visibility: f32,
}

@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var<uniform> meter: EnclosureParams;
@group(0) @binding(2) var<storage,read_write> result: EnclosureResult;
@group(0) @binding(3) var<uniform> clipmap_state: ClipmapFrame;
@group(0) @binding(4) var enclosure_volume: texture_3d<f32>;
var<workgroup> tile: EnclosureHistogram;
var<workgroup> eye_visibility: f32;

@compute @workgroup_size(8,8,1)
fn cs_exposure(@builtin(global_invocation_id) id: vec3u,
               @builtin(local_invocation_index) lane: u32) {
    atomicStore(&tile.count[lane],0u);
    atomicStore(&tile.sum[lane],0u);
    if lane == 0u {
        eye_visibility = saturate(e5_eye_visibility(clipmap_state.eye[0].xyz,clipmap_state.shape,enclosure_volume));
        if all(id.xy == vec2u(0)) { result.visibility = eye_visibility; }
    }
    workgroupBarrier();

    let size = textureDimensions(hdr);
    let extent = (size+vec2u(3))/4u;
    if eye_visibility < meter.open_above && all(id.xy < extent) {
        let q = min(4u * id.xy + vec2u(2),size-vec2u(1));
        let rgb = textureLoad(hdr,vec2i(q),0).rgb;
        let luminance = clamp(dot(rgb,vec3f(0.2126,0.7152,0.0722))*meter.base_to_live,0.,65504.);
        let xy = (vec2f(id.xy)+vec2f(0.5)) * (2./vec2f(extent)) - vec2f(1.);
        let radial = saturate(1.-dot(xy,xy));
        let weight = 1u+u32(15.*radial*radial);

        // Half stops, from 2^-16 to 2^16. Within each bin keep an arithmetic
        // sum as a fraction of its upper edge. Exact zero stays exactly zero.
        let bin = u32(clamp(floor(2.*log2(max(luminance,1./65536.)))+32.,0.,63.));
        let upper = exp2(0.5*f32(bin+1u)-16.);
        let relative = u32(round(saturate(luminance/upper)*f32(meter.quantization)));
        atomicAdd(&tile.count[bin],weight);
        atomicAdd(&tile.sum[bin],weight*relative);
    }

    workgroupBarrier();
    let count = atomicLoad(&tile.count[lane]);
    if count > 0u {
        atomicAdd(&result.histogram.count[lane],count);
        atomicAdd(&result.histogram.sum[lane],atomicLoad(&tile.sum[lane]));
    }
}
