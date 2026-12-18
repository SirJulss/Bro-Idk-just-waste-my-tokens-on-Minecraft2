#include "atmosphere/froxel.wgsl"

@group(0) @binding(3) var air_depth: texture_depth_2d;
@group(0) @binding(6) var air_scatter_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var air_transmission_out: texture_storage_2d<rgba16float, write>;

// The foreground runs to 8 km. An exterior ray instead starts where it
// reaches the atmosphere. There is never a second integration of the same
// 8 km at the seam. The surface depth belongs to the centre sample.
fn air_path(ray: vec3f, distance: f32, sky: bool, uv: vec2f) -> AirRay {
    let exterior = universe.exposure_fill.z >= air_medium.profile.x;
    if sky && universe.exposure_fill.z < 0.5*air_medium.profile.x {
        // The 192 x 108 sky table supplies these directions to lighting.
        return air_vacuum();
    }
    let interval = air_bounds(ray,distance);
    if interval.y <= interval.x { return air_vacuum(); }
    let split = select(min(8000.,interval.y),interval.x,exterior);
    let sources = AirSources(true,air_moon_up());
    var result = air_vacuum();
    if split > interval.x {
        // A sky pixel carries 1 - cloud alpha for the catalogue and uses
        // the analytic chord. Its air therefore excludes froxel cloud density.
        var sky_layer = false;
        if sky && air_light.volume.z>0u && air_light.features.y!=0u &&
           e5_cloud_layer().z>0. && e5_cloud_fade()>0. {
            // Keep the original shafts and fog on rays missing the layer.
            // A distant crossing past the near volume also needs no change.
            let body = universe.lights[0];
            let eye = body_unrotate(body.rotation,-body.centre_radius.xyz);
            let dir = body_unrotate(body.rotation,ray);
            let chord = e5_cloud_span(eye,dir,e5_cloud_layer());
            sky_layer = chord.y>chord.x && chord.x<split;
        }
        let front = e5_cloud_front(sky_layer,air_light.volume.z,
                                  universe.exposure_fill.z,air_medium.profile.x);
        if front > 0. {
            result = air_froxel_transport(uv,split);
        } else {
            result = air_march(ray,vec2f(interval.x,split),4u,sky,false,sources);
        }
    }
    if interval.y > split {
        let tail = air_march(ray,vec2f(split,interval.y),max(4u,air_light.limb.x),sky,false,sources);
        result.scatter += result.transmission * tail.scatter;
        result.transmission *= tail.transmission;
    }
    return result;
}

@compute @workgroup_size(8,8,1)
fn cs_aerial(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(air_scatter_out);
    if any(id.xy >= size) { return; }
    var result = air_vacuum();
    var distance_km = 0.;
    if air_active() {
        let full = textureDimensions(air_depth);
        // Exact floor of ((id + 0.5) / size) * full, also for odd sensors.
        // AtmospherePass::bind checked the maximum numerator for both axes.
        let q = min(((2u*id.xy+vec2u(1))*full)/(2u*size),full-vec2u(1));
        let z = textureLoad(air_depth,vec2i(q),0);
        let ndc = ((vec2f(q)+vec2f(0.5))/vec2f(full))*vec2f(2,-2) + vec2f(-1,1);
        let point = air_camera.clip_to_render * vec4f(ndc,z,1.);
        let ray = normalize(point.xyz);
        var distance = 1e15;
        if z > 0. {
            distance = length(point.xyz)/max(point.w,1e-20);
            distance_km = min(60000.,distance*0.001);
        }
        result = air_path(ray,distance,z <= 0.,(vec2f(q)+vec2f(0.5))/vec2f(full));
    }
    textureStore(air_scatter_out,vec2i(id.xy),vec4f(air_pre_expose(result.scatter),distance_km));
    textureStore(air_transmission_out,vec2i(id.xy),vec4f(result.transmission,distance_km));
}
