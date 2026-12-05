// The value (w) and its analytic gradient (xyz) travel together, as in
// CubeGravity::blended_distance. All inputs are in the body frame, in metres.
struct SelfShadow {
    outer_shape: vec4<f32>,
    inner_slab: vec4<f32>,
}

fn body_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

fn body_unrotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return body_rotate(vec4<f32>(-q.xyz, q.w), v);
}

fn body_round_max(a: vec4<f32>, b: vec4<f32>, width: f32) -> vec4<f32> {
    let d = a.w - b.w;
    if d >= width { return a; }
    if d <= -width { return b; }
    let t = 0.5 * (1.0 + d / width);
    return vec4<f32>(mix(b.xyz, a.xyz, t), b.w + width * t * t);
}

fn body_level_gradient(p: vec3<f32>, radius: f32, shape: SelfShadow) -> vec4<f32> {
    let s = shape.outer_shape;
    let q = abs(p);
    let extent = max(q.x, max(q.y, q.z));
    let middle = max(min(q.x,q.y),min(max(q.x,q.y),q.z));
    // On face interiors the symmetric rounded max is exactly one coordinate:
    // even the rounded pair of smaller coordinates lies a full blend width below it.
    if extent-middle >= 1.25*s.x && extent >= radius-s.w && extent <= radius+s.y {
        return vec4<f32>(select(vec3<f32>(0),sign(p),q==vec3<f32>(extent)),extent);
    }
    let r = length(p);
    let radial = p / max(r, 1e-30);
    if extent >= radius + s.y + s.z { return vec4<f32>(radial, r); }
    let x = vec4<f32>(sign(p.x), 0.0, 0.0, q.x);
    let y = vec4<f32>(0.0, sign(p.y), 0.0, q.y);
    let z = vec4<f32>(0.0, 0.0, sign(p.z), q.z);
    let a = body_round_max(body_round_max(x,y,s.x),z,s.x);
    let b = body_round_max(body_round_max(y,z,s.x),x,s.x);
    let c = body_round_max(body_round_max(z,x,s.x),y,s.x);
    let cube = a + ((b-a)+(c-a))/3.0;
    let h = cube.w - radius;
    let inner = h < 0.0;
    let width = select(s.z, shape.inner_slab.x, inner);
    let t = clamp((abs(h) - select(s.y, s.w, inner)) / width, 0.0, 1.0);
    if t == 0.0 { return cube; }
    var sphere = r;
    if inner {
        // Rationalize r - shift. Squared radii are large here, and subtracting
        // a rounded length loses the low bits near the zero equipotential.
        let base = radius-s.w;
        let shift = 0.7320508075688773*base;
        let hi = max(q.x,max(q.y,q.z));
        let lo = min(q.x,min(q.y,q.z));
        let shift_error = fma(0.7320508075688773,base,-shift)
                        - 2.8517396e-8 * base; // low word of sqrt(3)-1
        let diff = fma(lo,lo,fma(middle,middle,(hi-shift)*(hi+shift)));
        sphere = diff/(r+shift) - shift_error;
    }
    if t == 1.0 { return vec4<f32>(radial, sphere); }
    // Evaluate the smaller tail of the symmetric quintic. Near the zero
    // equipotential a small error in the inner weight costs metres of relative precision.
    let end = select(radius+s.y+s.z,radius-s.w-width,inner);
    let u = select(t,abs(cube.w-end)/width,t>0.5);
    let tail = u*u*u * fma(u,fma(6.0,u,-15.0),10.0);
    let weight = select(tail,1.0-tail,t>0.5);
    let slope = sign(h) * 30.0*t*t*(1.0-t)*(1.0-t) / width;
    return vec4<f32>(mix(cube.xyz, radial, weight) + cube.xyz * (slope * (sphere - cube.w)),
                     select(fma(tail,sphere-cube.w,cube.w),fma(tail,cube.w-sphere,sphere),t>0.5));
}

fn body_level(p: vec3<f32>, radius: f32, shape: SelfShadow) -> f32 {
    return body_level_gradient(p, radius, shape).w;
}
