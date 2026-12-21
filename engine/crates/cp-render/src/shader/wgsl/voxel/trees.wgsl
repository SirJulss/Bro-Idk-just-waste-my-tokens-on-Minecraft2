// The painted envelope carries attached leaf clusters over the whole
// exposed surface. Brushes: birch, oak, spruce, cherry and bush.
#include "voxel/common.wgsl"
#include "voxel/tree_common.wgsl"
#include "common/octahedral.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(2) @binding(0) var<storage, read> instances: array<TreeInstance>;
@group(2) @binding(1) var<uniform> wind: Wind;

@group(2) @binding(3) var pigment: texture_2d_array<f32>;
@group(2) @binding(4) var filtered: sampler;

struct Foliage {
    @builtin(position) position: vec4f,
    @location(0) previous: vec3f,
    @location(1) uv: vec2f,
    @location(2) colour: vec4f,
    @location(3) normal: vec3f,
    @location(4) @interpolate(flat) flags: vec2u,
    @location(5) brush: vec3f,
    @location(6) @interpolate(flat) level: u32,
}

// All copies use the same local contraction field. A parent has zero
// displacement so switching index lists after the morph keeps coverage.
fn contract(pos: vec4f, d: f32) -> vec3f {
    let code = u32(pos.w);
    let bytes = (vec3u(code) >> vec3u(16, 8, 0)) & vec3u(255);
    let delta = (vec3f(bytes) - vec3f(128.0)) / 32.0;
    return pos.xyz + delta * smoothstep(68.0,114.0,d);
}

// Keep a stable subset of the sprays, spreading the survivors out before
// returning entirely to the painted proxy. The worker keeps a wider band.
fn birch_size(d: f32, rank: f32, facing: f32, range: f32) -> f32 {
    let mid = smoothstep(15.,33.,d);
    let keep = 1. - 0.57*mid - 0.20*smoothstep(33.,57.,d);
    return (1. - smoothstep(keep-0.10,keep,rank)) * (1. + 0.24*mid)
        * smoothstep(-0.34,-0.18,facing) * smoothstep(0.55,1.35,range)
        * (1. - smoothstep(45.,67.,d));
}

// The light of one brush, in the order of the foliage batch's `Look`:
// birch, oak, spruce, cherry, bush. `shade` tints the side turned away
// from the sun and `sun` the sunlit side under a low sun. `day` is the
// share of the luminous summer tint in high sun. `swing` is how far a
// card moves to the sunlit tint regardless of its own side, `glow` the
// lift of a fully backlit card. Only the birch swings its cards to its
// yellow-green glow. The other species keep the hue of the core under
// each card and only lighten it, slightly warmer, in backlight, so
// cards and core read as one mass of foliage.
struct LeafLight {
    shade: vec3f,
    sun: vec3f,
    glow: vec3f,
    day: f32,
    swing: f32,
}

fn leaf_light(family: u32) -> LeafLight {
    let shade = vec3f(0.52,0.86,1.30);
    let sun = vec3f(1.10,1.08,0.84);
    let glow = vec3f(1.30,1.28,1.02);
    switch family {
        case 1u: { return LeafLight(shade,sun,glow,0.35,0.); }
        case 2u: { return LeafLight(shade,sun,glow,0.15,0.); }
        case 3u: { return LeafLight(shade,sun,glow,1.,0.); }
        case 4u: { return LeafLight(shade,sun,glow,0.6,0.); }
        default: { return LeafLight(vec3f(0.29,0.86,1.69),vec3f(1.35,1.10,0.78),vec3f(1.),1.,1.); }
    }
}

// Preserve the amber evening and autumn palette. Only summer leaves
// in high sun need extra wrap, strongest where the sky is open.
// Oak and spruce stay deep green in full sun. Cherry blossom is never green.
fn birch_day(tint: vec3f, family: u32) -> f32 {
    let share = leaf_light(family).day;
    return share*select(0.,smoothstep(0.22,0.72,dot(frame.sun_direction.xyz,frame.up.xyz)),tint.g>tint.r);
}

// Rotate the three paint planes away from the principal views. The
// oblique xy plane also covers the distant silhouette in a single tap.
fn birch_axes(v: vec3f) -> vec3f {
    let b = dot(v.xy,vec2f(-0.6,0.8));
    return vec3f(dot(v.xy,vec2f(0.8,0.6)),0.8*b+0.6*v.z,0.8*v.z-0.6*b);
}

@vertex
fn vs_tree(@builtin(instance_index) index: u32, @location(0) pos: vec4f,
           @location(1) normal: vec4f) -> Foliage {
    let tree = instances[index];
    let object = objects[wind.object_id];
    let cell = bitcast<vec3i>(tree.words[0].xyz);
    let chart = tree_chart(tree);
    let base = vec3f(cell - object.anchor) + chart.origin;
    let eye = transpose(chart.axes) * (object.camera_local - base);
    let card = tree.words[1].w < 7.0;
    let owner = u32(tree.words[3].w) + u32(normal.w);
    let code = instances[owner].words[1].w;
    let field_data = instances[owner].words[3];
    let centre = field_data.yzw;
    let d = distance(eye, centre);
    var p = tree.words[1].xyz;
    var n = tree.words[3].xyz;
    var out: Foliage;
    out.uv = pos.xy;
    var family = u32(tree.words[1].w) - 2u;
    var tile = 0u;
    var stem = p;
    var flutter = vec2f(0.);
    var through = 0.;
    var coverage = 1.;
    if card {
        let q = tree.words[2];
        tile = u32(q.z) & 3u;
        let towards = eye - p;
        let ray = towards * inverseSqrt(max(0.00001,dot(towards,towards)));
        {
            // Rotate about the surface normal, independent of the eye.
            // Let the lower sprays hang further over the common heel.
            tile |= 2u;
            let size = birch_size(d,q.w,dot(n,ray),length(towards));
            let ref_axis = select(vec3f(1,0,0),vec3f(0,0,1),abs(n.z)<0.92);
            let tangent = normalize(cross(ref_axis,n));
            let angle = (q.z + 0.5) * (6.2831853/256.);
            let side = tangent*cos(angle) + cross(n,tangent)*sin(angle);
            let twig = 0.60*n + 0.80*cross(n,side);
            let heel = 0.31 - 0.14*smoothstep(0.3,1.,-n.z);
            flutter = vec2f(angle,size*(pos.y-heel));
            p -= n * (0.06*(1.-smoothstep(45.,67.,d)));
            p += side*(pos.x-0.5)*q.x*size + twig*flutter.y*q.y;
            // Only the cutout uses the card plane. Keep the proxy normal
            // for lighting, as on the other species.
            let plane = cross(side,twig);
            coverage = smoothstep(0.20,0.40,abs(dot(ray,plane)));
            let view = (object.local_to_render * vec4f(chart.axes*ray,0.)).xyz;
            through = smoothstep(0.34,1.,dot(-view,frame.sun_direction.xyz));
        }
    } else {
        family -= 5u;
        p = crown_offset(tree,contract(pos,d));
        let packed = u32(fract(normal.w)*16384.);
        let oct = vec2f(f32(packed & 127u),f32(packed >> 7u)) / 127.;
        let target_normal = octahedral_decode(oct);
        n = crown_direction(tree, mix(normal.xyz,target_normal,smoothstep(68.,114.,d)));
        stem = p;
        p -= n * (0.06*(1.-smoothstep(45.,67.,d)));
    }

    // One coherent wind phase across the welded surface and every stroke.
    let tip = vec3f(cell & vec3i(255)) + chart.origin + chart.axes * centre;
    let field = vec2f(dot(tip, chart.u), dot(tip, chart.v)) * (6.2831853 / 256.0);
    let turn = 1.05 + 0.72 * sin(dot(field, vec2f(-7,8)));
    let phase = dot(field, vec2f(32,13)) + 0.55 * sin(turn);
    let clock = vec2f(wind.now, wind.previous);
    var wave = sin(phase - clock * 2.25);
    // Compute both frames at the common anchor. The extra motion
    // vanishes there, even during a size fade or a change of rank.
    if card { wave += 0.78 * flutter.y * sin(phase + flutter.x - clock * 3.9); }
    wave *= mix(0.16,1.,smoothstep(0.55,4.,length(stem.xy - centre.xy)));
    let sway = 0.044 * (cos(turn) * chart.u + sin(turn) * chart.v);
    let local = base + chart.axes*p;
    out.position = object.local_to_clip * vec4f(local + wave.x * sway, 1.0);
    out.previous = (object.prev_local_to_clip * vec4f(local + wave.y * sway, 1.0)).xyw;

    // Bend every local normal towards the entire crown. Thin needle skirts
    // keep their own undersides even high on the leader.
    let radial = (p-centre) * vec3f(1,1,select(0.61,0.17,family==2u));
    let outer = radial * inverseSqrt(max(0.02,dot(radial,radial)));
    var broad = normalize(n + 0.49*outer);
    let wash = smoothstep(90.0,240.0,d);
    let tint = mix(unpack4x8unorm(bitcast<u32>(tree.words[0].w)).rgb,
                   unpack4x8unorm(u32(field_data.x)).rgb,wash);
    let top = smoothstep(-0.74,0.82,broad.z);
    // Approximate sky access from the elliptical radius and height.
    // The opaque underpainting is cooler and darker than the sprays.
    let rim = smoothstep(0.7,16.,dot(radial,radial));
    let high = smoothstep(-3.,3.,p.z-centre.z);
    let open = 0.32*rim + 0.31*high + 0.37*top;
    var gain = mix(0.86,1.11,open);
    let wrap = 0.42 + 0.29*birch_day(tint,family)*open*open;
    broad = normalize(vec3f(broad.xy, 0.63*broad.z + wrap));
    if card {
        // Tint the forward lobe without emitting light. Class 15
        // evaluates transmission with the actual light and visibility.
        out.brush = vec3f(through*rim,coverage,0.);
        gain += 0.055;
    } else {
        // The contraction morph interpolates two unit normals, so
        // scale the cutoff with their current squared length.
        let axes = birch_axes(n);
        let weights = max(vec3f(0.),axes*axes-vec3f(0.25*dot(axes,axes)));
        out.uv = weights.xy / max(0.00001,dot(weights,vec3f(1.)));
        out.brush = birch_axes(p-centre) * 0.71;
    }
    out.colour = vec4f(pow(tint * mix(gain,1.0,wash),vec3f(2.2)),d);
    out.normal = (object.local_to_render * vec4f(chart.axes*broad, 0.0)).xyz;
    out.flags = vec2u(object.flags,4u*family + tile + select(0u,32u,card));
    out.level = min(object_fade_level(object.flags), tree_level(code, frame.scratch.w));
    return out;
}

// The same small leaves are baked into the opaque proxy. Skip planes
// grazing the surface to avoid stretching leaves into stripes.
fn birch_paint(p: vec3f, weights: vec2f, d: f32, layer: i32) -> f32 {
    let blend = weights * (1.-smoothstep(66.,90.,d));
    let w = vec3f(blend,1.-blend.x-blend.y);
    let lod = clamp(log2(max(1.,d*0.16)),0.,6.);
    var paint = 0.;
    if w.x > 0.001 { paint += w.x*textureSampleLevel(pigment,filtered,fract(p.yz),layer,lod).r; }
    if w.y > 0.001 { paint += w.y*textureSampleLevel(pigment,filtered,fract(p.xz+0.51),layer+1,lod).r; }
    if w.z > 0.001 { paint += w.z*textureSampleLevel(pigment,filtered,fract(p.xy+0.23),layer,lod).r; }
    return mix(1.275*paint,0.96,smoothstep(90.,165.,d));
}

struct GBuffer {
    @location(0) albedo: vec4f,
    @location(1) normal: vec4f,
    @location(2) material: vec4f,
    @location(3) velocity: vec2f,
}

@fragment
fn fs_tree(in: Foliage) -> GBuffer {
    if in.level < FADE_LEVELS {
        let shift = select(0u, frame.scratch.z, frame.anchor.w > 0.5);
        let p = (vec2u(in.position.xy) + vec2u(shift, shift >> 2u)) & vec2u(3u);
        let a = p.x ^ p.y;
        let pattern = ((a & 1u) << 3u) | ((p.y & 1u) << 2u) | (a & 2u) | ((p.y >> 1u) & 1u);
        let override_level = u32(frame.ground_view.w);
        if select(pattern, override_level - 1u, override_level > 0u) >= in.level { discard; }
    }
    let card = in.flags.y >= 32u;
    let layer = i32(in.flags.y & 31u);
    let family = u32(layer) >> 2u;
    let d = in.colour.a;
    let p = in.brush;
    var ink = 0.96;
    // Cherry cards carry fresh leaves in the top paint band; the opaque
    // core under the blossom reads partly as foliage.
    var leafy = 0.;
    if card {
        let spread = 1. + 0.24*smoothstep(15.,33.,d);
        let lod = clamp(log2(max(1.,d*0.28/spread)),0.,5.);
        let dye = textureSampleLevel(pigment,filtered,in.uv,layer,lod).r;
        // Raise the existing hard cut uniformly across the entire twig.
        let cut = 0.39-0.055*smoothstep(22.,56.,d);
        if dye < mix(1.,cut,p.y) { discard; }
        ink = mix(0.84,1.275*dye,smoothstep(0.48,0.68,dye));
        if family == 3u {
            leafy = smoothstep(0.90,0.95,dye);
        }
    } else {
        if d < 165. { ink = birch_paint(p,in.uv,d,layer); }
        if family == 3u { leafy = 0.35; }
    }
    ink = mix(ink,0.98,leafy);
    let n = normalize(in.normal);
    let warm = smoothstep(-0.65, 0.8, dot(n, frame.sun_direction.xyz));
    var roughness = 0.94;
    let autumn = smoothstep(0.,0.22,in.colour.r-in.colour.g);
    let light = leaf_light(family);
    let shade = mix(light.shade,vec3f(0.87,0.64,1.10),autumn);
    let day = birch_day(in.colour.rgb,family);
    let sun = mix(light.sun,vec3f(1.40,1.50,0.012),day);
    var tint = mix(shade,sun,mix(warm*warm,smoothstep(0.50,0.91,warm),day));
    var gain = 0.96 + 1.95*(ink-0.96);
    if card {
        roughness = 0.61;
        tint = mix(tint,sun,light.swing*(0.14+0.70*p.x+day*(0.04+0.08*p.x)));
        tint *= mix(vec3f(1.),light.glow,p.x);
        gain = 1.02 + 1.60*(ink-0.93);
    }
    let base = mix(in.colour.rgb,vec3f(0.17,0.36,0.08),leafy);
    var out: GBuffer;
    out.albedo = vec4f(base * mix(tint*gain,vec3f(1.0),smoothstep(90.,240.,d)),1.);
    out.normal = vec4f(octahedral_encode(n), roughness, 1.0);
    // Class 15 receives wrapped diffuse and view-dependent transmitted light.
    let transmission = (15u << 4u) | (15u ^ (in.flags.x & 15u));
    out.material = vec4f(0.0, 0.0, f32(transmission)/255.0, 1.0);
    out.velocity = vec2f(-32768.0);
    if in.previous.z > 0.0 {
        let scale = vec2f(0.5,-0.5) * frame.viewport.xy;
        let jitter = vec2f(frame.sky_zenith.w, frame.sky_horizon.w);
        let previous = 0.5 * frame.viewport.xy + (in.previous.xy/in.previous.z + jitter) * scale;
        out.velocity = clamp(previous - in.position.xy, vec2f(-32768.0), vec2f(32768.0));
    }
    return out;
}
