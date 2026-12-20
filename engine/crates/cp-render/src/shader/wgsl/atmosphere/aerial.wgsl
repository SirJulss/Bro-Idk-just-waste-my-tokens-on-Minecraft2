#include "atmosphere/froxel.wgsl"
#include "atmosphere/lookup.wgsl"

@group(0) @binding(3) var air_depth: texture_depth_2d;
// The air in front of the receiver. A is the receiver's distance in km, 0 on the sky.
@group(0) @binding(6) var air_scatter_out: texture_storage_2d<rgba16float, write>;
// The air's transmission, A that of the cloud layer in front of the receiver, whose light the
// scatter target then includes. Without clouds in front, A is the share of the sun that the layer
// lets through to the receiver, plus four. Where the whole layer lies before the sky or a distant body:
// its premultiplied light, A its transmission minus two. Near the horizon the scatter target
// then holds the split between the odd and the even render row, see E5_CLOUD_ROWS: the
// difference of their covers, that of their luminances over the sum, and 1.
@group(0) @binding(7) var air_transmission_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(15) var air_sky_view: texture_2d<f32>;

// The foreground runs to 8 km. An exterior ray instead starts where it
// reaches the atmosphere. There is never a second integration of the same
// 8 km at the seam. The surface depth belongs to the centre sample.
fn air_path(ray: vec3f, distance: f32, sky: bool, uv: vec2f) -> AirRay {
    let exterior = universe.exposure_fill.z >= air_medium.profile.x;
    if sky && universe.exposure_fill.z < 0.5*air_medium.profile.x {
        // The 192 x 108 sky table supplies these directions to lighting.
        return air_vacuum();
    }
    // In a live frame from space the lighting pass draws the rim (universe/orbit.wgsl), and
    // half of the haze over the ground leaves its colours as clear as those of a far body (A).
    var rim = 0.;
    if exterior { rim = bitcast<f32>(universe.reserved_header[5].y)*select(0.5,1.,sky); }
    let interval = air_bounds(ray,distance);
    if interval.y <= interval.x || rim >= 1. { return air_vacuum(); }
    let split = select(min(8000.,interval.y),interval.x,exterior);
    let sources = AirSources(true,air_moon_up());
    var result = air_vacuum();
    if split > interval.x {
        // A sky pixel carries 1 - cloud alpha for the catalogue and uses
        // the analytic chord. Its air therefore excludes froxel cloud density.
        var sky_layer = false;
        if sky && e5_weather_code(0u)==0u && air_light.volume.z>0u && air_light.features.y!=0u &&
           e5_cloud_layer().z>0. && e5_cloud_fade()>0. {
            // Keep the original shafts and fog on rays missing the layer.
            // A distant crossing past the near volume also needs no change.
            let eye = body_unrotate(universe.lights[0].rotation,-universe.lights[0].centre_radius.xyz);
            let dir = body_unrotate(universe.lights[0].rotation,ray);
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
    result.scatter *= 1.-rim;
    result.transmission = mix(result.transmission,vec3f(1.),rim);
    return result;
}

// Another body lies far outside N's relief, N's own ground never does.
fn air_distant(point: vec3f) -> bool {
    return universe_near_surface(point).altitude > 0.25*universe.lights[0].centre_radius.w;
}

// The sky radiance that the lighting pass puts behind this ray (e5_uses_sky_view).
fn air_behind(ray: vec3f, sky: bool, scatter: vec3f) -> vec3f {
    if sky && !e5_sky_tabled() { return scatter; }
    return atmosphere_sky_load(air_sky_view,atmosphere_sky_uv(ray,universe.air.up_column.xyz)).rgb;
}

// One evaluation of the cloud layer per texel, for every pass that looks through it.
@compute @workgroup_size(8,8,1)
fn cs_aerial(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(air_scatter_out);
    if any(id.xy >= size) { return; }
    var scatter = vec3f(0.);
    var transmission = vec4f(1.);
    var distance_km = 0.;
    let clouds = air_light.features.y != 0u && e5_clouds_visible();
    if air_active() || clouds {
        let full = textureDimensions(air_depth);
        // AtmospherePass::bind checked the maximum numerator for both axes.
        let q = atmosphere_traced(id.xy,size,full);
        let z = textureLoad(air_depth,vec2i(q),0);
        let ndc = ((vec2f(q)+vec2f(0.5))/vec2f(full))*vec2f(2,-2) + vec2f(-1,1);
        let point = air_camera.clip_to_render * vec4f(ndc,z,1.);
        let ray = normalize(point.xyz);
        let sky = z <= 0.;
        var distance = 1e15;
        if !sky {
            distance = length(point.xyz)/max(point.w,1e-20);
            distance_km = min(60000.,distance*0.001);
        }
        if air_active() {
            let result = air_path(ray,distance,sky,(vec2f(q)+vec2f(0.5))/vec2f(full));
            scatter = air_pre_expose(result.scatter);
            transmission = vec4f(result.transmission,1.);
        }
        if clouds {
            let hit = ray*distance;
            let beyond = sky || air_distant(hit);
            var limits = vec2f(0.,1e15);
            var behind = scatter;
            if beyond {
                behind = air_behind(ray,sky,scatter);
            } else {
                // Only the part behind the volume and in front of this receiver.
                // On Cinder, without froxels and in live frames the analytic chord starts at the eye.
                limits = vec2f(e5_cloud_front(false,air_light.volume.z,universe.exposure_fill.z,
                                              universe.lights[0].extinction_top.w),distance);
                if e5_weather_code(0u) != 0u { limits.x = 0.; }
            }
            // From above the layer is one sheet with relief, in front of the ground and of the sky
            // behind its edge. Far up the clouds there would come loose from the body.
            let above = e5_cloud_above();
            let within = e5_cloud_within();
            if within>0. && (!beyond || (sky && !e5_sky_tabled())) {
                // Light scattered on the way to a nearby cloud comes from the same
                // sky on both sides of the terrain silhouette. Only the background
                // behind the cloud keeps this receiver's finite air column.
                behind = mix(behind,air_behind(ray,false,scatter),within);
            }
            let haze = behind/select(max(vec3f(1.)-transmission.rgb,vec3f(1e-3)),vec3f(1.),beyond);
            let sheet = above*select(1.,1.-smoothstep(0.6,2.,universe.exposure_fill.z/universe.lights[0].centre_radius.w),beyond);
            let inside = above < 1. && (beyond || (limits.x < distance && !e5_under_clouds(hit)));
            var rows = u32(inside || sheet > 0.);
            // Inside, the short chord and the wide haze resolve at half rate
            // on both sides of the silhouette. An odd last row has no partner.
            if rows > 0u && sky && e5_sky_tabled() && all(atmosphere_paired(size,full)) && q.y == 2u*id.y+1u
                && abs(dot(ray,universe.air.up_column.xyz)) < E5_CLOUD_ROWS*(1.-within) { rows = 2u; }
            var layer = vec4f(0.);
            var light = vec3f(0.);
            var cover = vec2f(0.);
            var luma = vec2f(0.);
            for (var k = 0u; k < rows; k++) {
                let up = vec2f(0.,2.*f32(k)/f32(full.y));
                let along = normalize((air_camera.clip_to_render * vec4f(ndc+up,z,1.)).xyz);
                layer = vec4f(0.);
                if inside {
                    layer = e5_clouds_before_depth(vec4f(air_camera.sun_color.rgb,air_camera.raster.z),along,0.,limits,behind);
                    layer.a *= 1.-above;
                }
                if sheet > 0. {
                    let below = e5_cloud_below(along,limits.y,1.5/max(1.,air_camera.raster.z),haze)*vec4f(1.,1.,1.,sheet);
                    layer = vec4f((layer.rgb*layer.a+below.rgb*below.a)/max(layer.a+below.a,1e-6),layer.a+below.a);
                }
                light += layer.rgb*layer.a;
                cover[k] = layer.a;
                luma[k] = dot(layer.rgb*layer.a,vec3f(0.2126,0.7152,0.0722));
            }
            if rows == 2u {
                transmission = vec4f(e5_cloud_store(0.5*light),-1.-0.5*(cover.x+cover.y));
                scatter = vec3f(cover.x-cover.y,(luma.x-luma.y)/max(luma.x+luma.y,1e-12),1.);
            } else if beyond {
                transmission = vec4f(e5_cloud_store(light),-1.-layer.a);
            } else {
                scatter = e5_cloud_store(mix(scatter,layer.rgb,layer.a));
                transmission.a = 1.-layer.a;
                if layer.a == 0. { transmission.a = 4.+e5_cloud_shadow(hit,air_camera.sun_direction.xyz); }
            }
        }
    }
    textureStore(air_scatter_out,vec2i(id.xy),vec4f(scatter,distance_km));
    textureStore(air_transmission_out,vec2i(id.xy),transmission);
}
