// Use the runtime level solver, coverage sampler, in-layer extinction and
// cloud shadow. All inputs are points on the same body-fixed +Z face.
struct CloudSample {
    low: vec4f,
    high: vec4f,
    transmission: vec4f,
    direct: vec4f,
}
// Locations are solved from GravityField::altitude in f64 on the CPU.
// The fourth lane stores the CPU height of the actual f32 input.
struct CloudLocations {
    terrain: vec4f,
    midpoint: vec4f,
    eye_low: vec4f,
    eye_high: vec4f,
    crossings: array<vec4f,5>,
}
@group(0) @binding(0) var<storage,read> marks: array<CloudLocations>;
@group(0) @binding(1) var<storage,read_write> results: array<CloudSample>;

fn anchored_mark(mark:vec3f, eye:vec3f, layer:vec4f)->vec4f {
    let radius = universe.lights[0].centre_radius.w;
    let direction = normalize(mark-eye);
    let t = e5_cloud_hit(eye,direction,layer);
    let point = eye+t*direction;
    let h = body_level(point,radius,universe.lights[0].shadow)-radius;
    return vec4f(point, select(-1.,h,t>=0.));
}

fn crossing_t(local:vec3f, distance:f32)->f32 {
    let light = universe.lights[0];
    let position = light.centre_radius.xyz + body_rotate(light.rotation,local);
    return exp(-distance*e5_cloud_inside(universe_surface(0u,position)));
}

@compute @workgroup_size(32)
fn cs_cloud_fixture(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&marks) { return; }
    let light = universe.lights[0];
    let layer = e5_cloud_layer();
    let radius = light.centre_radius.w;
    let locations = marks[id.x];
    let p = locations.terrain.xyz;
    let sun = light.sun_angle.xyz;
    let mark = locations.midpoint.xyz;
    let low = anchored_mark(mark,locations.eye_low.xyz,layer);
    let high = anchored_mark(mark,locations.eye_high.xyz,layer);
    let step = (layer.y-layer.x)/3.;
    let trans = vec4f(crossing_t(locations.crossings[0].xyz,step),
                      crossing_t(locations.crossings[1].xyz,step),
                      crossing_t(locations.crossings[2].xyz,step),
                      crossing_t(locations.crossings[3].xyz,step));
    let after = crossing_t(locations.crossings[4].xyz,step);
    let position = light.centre_radius.xyz + body_rotate(light.rotation,p);
    let up = body_rotate(light.rotation,vec3f(0.,0.,1.));
    let base = dot(universe_sun(position,up),vec3f(0.2126,0.7152,0.0722))*max(0.,dot(up,sun));
    let shadow = e5_cloud_shadow(position,sun);
    var coverage = 0.;
    if layer.z > 0. {
        let gradient = body_level_gradient(mark,radius,light.shadow);
        coverage = e5_cloud_cover(mark,normalize(gradient.xyz),layer,0.,3u);
    }
    results[id.x] = CloudSample(low,high,trans,vec4f(after,coverage,base*shadow,shadow));
}
