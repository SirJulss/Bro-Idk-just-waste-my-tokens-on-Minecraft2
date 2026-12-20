// The sea in live frames of the eye. The physical mirror of UNIVERSUM L11 stays
// on ice, on ideal mirrors and in the photometer.
#include "universe/light.wgsl"
#include "atmosphere/lookup.wgsl"

// Follow the airglow's twilight interval. The orange sky just after sunset
// still reaches the water in full colour.
fn e5_sea_night(sine: f32) -> f32 {
    return 1. - smoothstep(-0.34202014, -0.10452846, sine);
}

fn e5_sea_colour(rgb: vec3f, night: f32) -> vec3f {
    let grey = dot(rgb, vec3f(0.2126, 0.7152, 0.0722));
    return mix(rgb, vec3f(grey), 0.30 * night);
}

// Fraction of the mirror occupied by the source. Across the path the error
// is in azimuth, along it a much wider range of slopes catches the light.
// The long silver tail reaches a grazing view even under a high moon. It
// closes up at the zenith, where there is no preferred azimuth.
fn e5_sea_path(up: vec3f, ray: vec3f, source: vec3f, moon: bool, slope: f32,
               half_edge: f32, pixel: f32) -> f32 {
    let side = dot(cross(up, source), ray);
    let delta = ray - source;
    let height = saturate(dot(up, source));
    let level = 1. - height * height;
    let view = saturate(dot(up, ray));
    let spread = select(0.009, 0.015 + 0.70 * level * (1. - view * view), moon);
    let width = select(0.022, 0.056, moon);
    let across = width * width + pixel * pixel;
    var away = dot(delta, delta);
    if !moon {
        // Blur the cube in its own axes. The sharp face integrator would
        // resolve a solar edge on a wave smaller than the pixel.
        let cube = abs(body_unrotate(universe.star_rotation, delta));
        let gap = max(cube - vec3f(half_edge), vec3f(0.));
        away = dot(gap, gap);
    }
    let cone = saturate(1. - 0.25 * (away / (spread + pixel * pixel) + side * side / across));
    // The resolved slopes break the path into dashes. As a train disappears
    // its contribution tends to the mean, leaving a continuous blurred path.
    let facets = smoothstep(-0.030, 0.045, slope);
    return cone * cone * facets * (width * width / across);
}

// The sky shows a display-referred sun (solar_near_view). E4 divides the
// pre-exposed irradiance by the tiny solid angle of the cube. Applying that
// to this sun made even water at grazing incidence brighter than its source.
// Use a warm face below the bright centre of e5_sun_surface. Keep the beam's
// eclipse, horizon and extinction, cancelling the maximum 2.5 dusk gain.
fn e5_sea_sun(beam: vec3f, half_edge: f32) -> vec3f {
    let share = smoothstep(0.2, 6., degrees(2. * half_edge));
    let column = universe.air.up_column.w;
    let extinction = universe.air.extinction_day.rgb;
    let air = 1. - exp(-12. * column * extinction.g);
    // The fully resolved surface at six degrees has no atmospheric boost.
    let gold = mix(vec3f(1.), vec3f(8., 5.6, 2.4), air * (1. - smoothstep(0.9, 1., share)));
    let warm = vec3f(1., 0.65, 0.30) * gold * exp2(2. * (1. - share));
    let incident = beam / max(2.5 * universe.lights[0].solar_rgb.rgb, vec3f(1e-12));
    // Use full extinction as a conservative bound even where the eye keeps
    // the fourth root of the strongest channel. A small cube fills less
    // of the lobe as its projected area falls.
    let elevation = universe_elevation(universe.air.up_column.xyz, normalize(universe.star.xyz));
    let through = exp(-extinction * (column * universe_air_mass(degrees(elevation))));
    let area = saturate(half_edge * half_edge / 0.000064);
    return warm * min(incident, through) * area;
}

fn e5_sea_sky(sky: vec3f, up: vec3f, ray: vec3f, slope: f32, pixel: f32,
              night: f32, beam: vec3f, shadow: f32, shine: f32,
              clouds: texture_2d<f32>, local_cloud: f32) -> vec3f {
    let moon = night > 0.;
    var source = universe.lights[0].sun_angle.xyz;
    var visible = shadow;
    var half_edge = 0.;
    if moon {
        // The brightest reflector lights the ground from the body's centre.
        // The sky's direction and flux include parallax at the eye. At moonset
        // even the side of the horizon can differ between these two places.
        source = e5_sky_moon_dir();
        visible = night * shine * smoothstep(0., 0.08, dot(up, source));
    } else {
        let distance = length(universe.star.xyz);
        if distance <= universe.star.w || universe.star.w <= 0. || !any(beam > vec3f(0.)) { return sky; }
        half_edge = universe.star.w / distance;
    }
    if visible <= 0. { return sky; }
    let path = e5_sea_path(up, ray, source, moon, slope, half_edge, pixel);
    if path <= 0. { return sky; }
    if local_cloud > 0. {
        // A cloud over the source matters even when the path reaches all
        // the way down to a clear horizon. The mirror table is prefiltered.
        let uv = atmosphere_sky_uv(source, universe.air.up_column.xyz);
        let through = mix(1., atmosphere_sky_load(clouds, uv).a, local_cloud);
        // A nearly closed layer hides the sun in solar_near_view.
        visible *= select(min(through, smoothstep(0.05, 0.45, through)), through, moon);
    }
    var light: vec3f;
    if moon {
        let flux = dot(e5_sky_moon_rgb(), vec3f(0.2126, 0.7152, 0.0722)) * universe.exposure_fill.x;
        light = vec3f(0.90, 0.96, 1.) * (0.8 * flux / (flux + 0.20));
    } else {
        light = e5_sea_sun(beam, half_edge);
    }
    // The source replaces its share of the reflected sky. The caller
    // applies Fresnel, sky access and the foreground air to both once.
    return mix(sky, max(sky, light), saturate(visible * path));
}
