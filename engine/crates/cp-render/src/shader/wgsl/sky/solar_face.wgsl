// Each column is one inward edge equation at the pixel centre: (dx, dy, d).
// Clip the unit pixel square in its own coordinates before integrating radiance.
struct SolarPixel {
    points: array<vec2f, 8>,
    count: u32,
    centroid: vec2f,
    coverage: f32,
}

fn solar_clip_pixel(edges: mat4x3f) -> SolarPixel {
    var pixel: SolarPixel;
    var interior = true;
    for (var i = 0u; i < 4u; i++) {
        let edge = edges[i];
        let span = 0.5 * (abs(edge.x) + abs(edge.y));
        if edge.z <= -span { return pixel; }
        interior = interior && edge.z >= span;
    }
    pixel.points[0] = vec2f(-0.5, -0.5);
    pixel.points[1] = vec2f(0.5, -0.5);
    pixel.points[2] = vec2f(0.5, 0.5);
    pixel.points[3] = vec2f(-0.5, 0.5);
    pixel.count = 4u;
    if interior {
        pixel.coverage = 1.;
        return pixel;
    }
    for (var i = 0u; i < 4u; i++) {
        let n = edges[i].xy;
        if edges[i].z >= 0.5 * (abs(n.x) + abs(n.y)) {
            continue;
        }
        var out: array<vec2f, 8>;
        var k = 0u;
        var a = pixel.points[pixel.count - 1u];
        var da = dot(n, a) + edges[i].z;
        for (var j = 0u; j < 8u; j++) {
            if j >= pixel.count { break; }
            let b = pixel.points[j];
            let db = dot(n, b) + edges[i].z;
            if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
                out[k] = mix(a, b, da / (da - db));
                k++;
            }
            if db >= 0. {
                out[k] = b;
                k++;
            }
            a = b;
            da = db;
        }
        if k < 3u {
            return pixel;
        }
        pixel.points = out;
        pixel.count = k;
    }
    var area = 0.;
    var centroid = vec2f(0);
    var a = pixel.points[pixel.count - 1u];
    for (var j = 0u; j < 8u; j++) {
        if j >= pixel.count { break; }
        let b = pixel.points[j];
        let cross_ab = a.x * b.y - a.y * b.x;
        area += cross_ab;
        centroid += (a + b) * cross_ab;
        a = b;
    }
    if area > 0. {
        pixel.centroid = centroid / (3. * area);
        pixel.coverage = 0.5 * area;
    }
    return pixel;
}

fn solar_face_profile(mu: f32, uv: vec2f, seed: f32) -> f32 {
    let edge = max(abs(uv.x), abs(uv.y));
    let grain = 0.009 * (sin(uv.x * 97. + seed) * cos(uv.y * 107. - seed) + sin(uv.x * 153. + uv.y * 87. + seed));
    let spot = uv - (vec2f(0.27, -0.18) + (seed - 4.) * vec2f(0.12, -0.055));
    return (0.4 + 0.6 * mu) * (1. - 0.2 * edge * edge) * (1. + grain - 0.32 * exp(-180. * dot(spot, spot)));
}
