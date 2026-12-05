// Instances share a four-vertex triangle strip. Window-centred pixel axes
// point right and up. Endpoint Z is reversed NDC depth (linear on screen).
struct MapVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) style: vec4<f32>,
    @location(2) @interpolate(flat) rgba: vec4<f32>,
}

@vertex fn map_vertex(@builtin(vertex_index) vertex: u32,
    @location(0) a: vec4<f32>, @location(1) b: vec4<f32>,
    @location(2) rgba: vec4<f32>, @location(3) params: vec4<f32>) -> MapVertex {
    let end = f32(vertex & 1u);
    let side = f32(vertex >> 1u)*2.0-1.0;
    let corner = vec2<f32>(end*2.0-1.0,side);
    let mode = a.w; // 0 solid, 1 dashed, 2 marker, 3 eyepiece
    var out: MapVertex;
    out.rgba = rgba;
    out.style = vec4<f32>(mode, b.w, params.z,0);
    var pixel: vec2<f32>;
    if mode < 2.0 {
        let delta = b.xy-a.xy;
        let along = normalize(delta);
        let width = 1.25; // half the 1.5 px stroke plus the 0.5 px filter
        pixel = mix(a.xy,b.xy,end)+vec2<f32>(-along.y,along.x)*side*width;
        out.local = vec2<f32>(end*length(delta),side*width);
    } else if mode == 2.0 {
        out.local = corner*(b.w+0.5);
        pixel = a.xy+out.local;
    } else {
        out.local = corner/params.xy;
        pixel = out.local;
    }
    out.clip = vec4<f32>(pixel*params.xy,mix(a.z,b.z,end),1.0);
    return out;
}

@fragment fn map_fragment(v: MapVertex) -> @location(0) vec4<f32> {
    var coverage: f32;
    if v.style.x < 2.0 {
        coverage = clamp(1.25-abs(v.local.y),0.0,1.0);
        if v.style.x == 1.0 {
            let phase = fract((v.local.x+v.style.z)/12.0)*12.0;
            coverage *= clamp(3.5-abs(phase-6.0),0.0,1.0);
        }
    } else if v.style.x == 2.0 {
        coverage = clamp(v.style.y+0.5-length(v.local),0.0,1.0);
    } else {
        coverage = clamp(length(v.local)-v.style.y+0.5,0.0,1.0);
    }
    return vec4<f32>(v.rgba.rgb,v.rgba.a*coverage);
}
