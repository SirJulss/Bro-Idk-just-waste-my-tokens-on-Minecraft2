// C25 fixture setup only. The production SoftPass consumes all five attachments.
struct Pixel { rgba: vec4f, params: vec4f }
@group(0) @binding(0) var<storage, read> pixels: array<Pixel>;

@vertex
fn vs_fixture(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let v = array(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
    return vec4f(v[i], 0., 1.);
}

struct Fixture {
    @location(0) colour: vec4f,
    @location(1) albedo: vec4f,
    @location(2) material: vec4f,
    @location(3) aerial: vec4f,
    @builtin(frag_depth) depth: f32,
}
@fragment
fn fs_fixture(@builtin(position) p: vec4f) -> Fixture {
    let v = pixels[u32(p.y) * 32u + u32(p.x)];
    return Fixture(v.rgba, vec4f(0.,0.,0.,v.params.y/255.),
        vec4f(0.,0.,v.params.z/255.,0.), vec4f(v.params.www,1.), v.params.x);
}
