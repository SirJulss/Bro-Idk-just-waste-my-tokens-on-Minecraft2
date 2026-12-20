#include "sky/solar_e5.wgsl"

// Evaluate the projected face planes at this pixel before the shared filter.
fn solar_footprint(face: u32, p: vec2f, integrate: bool) -> vec4f {
    var edges: mat4x3f;
    for (var i = 0u; i < 4u; i++) {
        let n = sky.solar.faces[face].edges[i].xyz;
        edges[i] = vec3f(n.xy, dot(n, vec3f(p, 1)));
    }
    let pixel = solar_clip_pixel(edges);
    if pixel.coverage == 0. { return vec4f(0); }
    var flux = 0.;
    if integrate {
        // Three degree-two quadrature nodes per triangle of the clipped pixel.
        // This integrates the face gradient even when one pixel spans a corner.
        let origin = pixel.points[0];
        for (var j = 1u; j < 7u; j++) {
            if j + 1u >= pixel.count { break; }
            let b = pixel.points[j];
            let c = pixel.points[j + 1u];
            let u = b - origin;
            let v = c - origin;
            let bary = (origin + b + c) / 3.;
            let nodes = array<vec2f, 3>(origin, b, c);
            for (var k = 0u; k < 3u; k++) {
                let at = p + 0.5 * (nodes[k] + bary);
                let ndc = (at / sky.viewport.xy - 0.5) * vec2f(2, -2);
                let ray = normalize((sky.clip_to_render * vec4f(ndc, 0, 1)).xyz);
                flux += (u.x * v.y - u.y * v.x) * solar_profile(face, at, ray) / 6.;
            }
        }
    }
    return vec4f(p + pixel.centroid, pixel.coverage, flux);
}

fn solar_core_possible(pixel: vec2f) -> bool {
    return sky.solar.params.x > 0. && all(pixel >= sky.solar.bounds.xy) && all(pixel <= sky.solar.bounds.zw);
}

fn solar_depth(face: u32, p: vec2f) -> f32 {
    return 0.1 * sky.solar.sampling.x * dot(sky.solar.faces[face].rows[2].xyz, vec3f(p, 1));
}

fn solar_mask(pixel: vec2f, point_depth: f32) -> f32 {
    if !solar_core_possible(pixel) {
        return 1.;
    }
    var covered = 0.;
    for (var i = 0u; i < 3u; i++) {
        if i >= u32(sky.solar.params.x) { break; }
        let hit = solar_footprint(i, pixel, false);
        if hit.z > 0. && solar_depth(i, hit.xy) > point_depth {
            covered += hit.z;
        }
    }
    return clamp(1. - covered, 0., 1.);
}

// The surface view of face `i` at pixel `p`.
fn solar_surface(i: u32, p: vec2f, ray: vec3f) -> vec3f {
    let face = sky.solar.faces[i];
    let screen = vec3f(p, 1);
    let denominator = dot(screen, face.rows[2].xyz);
    let uv = vec2f(dot(screen, face.rows[0].xyz), dot(screen, face.rows[1].xyz)) / denominator;
    let dx = (vec2f(face.rows[0].x, face.rows[1].x) - uv * face.rows[2].x) / denominator;
    let dy = (vec2f(face.rows[0].y, face.rows[1].y) - uv * face.rows[2].y) / denominator;
    let footprint = sqrt(max(dot(dx, dx), dot(dy, dy)));
    return e5_sun_surface(abs(dot(ray, face.normal.xyz)), uv, face.normal.w, footprint);
}

fn solar_profile(i: u32, p: vec2f, ray: vec3f) -> f32 {
    let face = sky.solar.faces[i];
    let screen = vec3f(p, 1);
    let denominator = dot(screen, face.rows[2].xyz);
    let uv = vec2f(dot(screen, face.rows[0].xyz), dot(screen, face.rows[1].xyz)) / denominator;
    let mu = abs(dot(ray, face.normal.xyz));
    let texture = sky.solar.texture.x;
    var granules = 0.;
    if texture > 0. {
        // Differentiate the perspective quotient analytically: this also works at
        // the quadrature nodes and in the non-uniform, clipped-face path. The
        // largest singular value of dUV/dPixel is the least resolved direction,
        // even on diagonal or highly foreshortened faces. There are 20 cells/UV.
        let dx = (vec2f(face.rows[0].x, face.rows[1].x) - uv * face.rows[2].x) / denominator;
        let dy = (vec2f(face.rows[0].y, face.rows[1].y) - uv * face.rows[2].y) / denominator;
        let a = dot(dx, dx);
        let b = dot(dx, dy);
        let c = dot(dy, dy);
        // Past this bound the largest singular value is necessarily too large.
        // In particular, avoid squaring extreme grazing-angle derivatives.
        if max(a, c) < 1. / 3600. {
            let footprint = 20. * sqrt(0.5 * (a + c + sqrt((a - c) * (a - c) + 4. * b * b)));
            // Keep the mean-free pattern only where its smallest projected cells
            // have 3–6 pixels. Spots, limb profile and flux normalisation stay intact.
            granules = texture * (1. - smoothstep(1. / 6., 1. / 3., footprint));
        }
    }
    if sky.solar.texture.y > 0. {
        return e5_solar_profile(mu, uv, face.normal.w, texture, granules);
    }
    return solar_face_profile(mu, uv, face.normal.w, texture, granules);
}

// Angular distance to the finite great-circle arcs, including vertex Voronoi regions.
fn corona_distance(ray: vec3f) -> f32 {
    var distance = 3.14159265;
    for (var i = 0u; i < u32(sky.solar.params.y); i++) {
        let a = sky.solar.arcs[2u * i].xyz;
        let b = sky.solar.arcs[2u * i + 1u].xyz;
        let n = normalize(cross(a, b - a));
        if dot(ray - a, cross(n, a)) >= 0. && dot(ray - b, cross(b, n)) >= 0. {
            distance = min(distance, asin(clamp(abs(dot(ray - a, n)), 0., 1.)));
        }  else {
            distance = min(distance, 2. * asin(min(1., 0.5 * min(length(ray - a), length(ray - b)))));
        }
    }
    return distance;
}
