// The land of the ground map (cp_render::voxel::GroundMap) as both voxel passes read it: the
// G-buffer pass colours grass and leaves by it and lays ground cover (heather among it) on
// grass, the lighting pass lays the finer patterns of the land on the albedo (the grain of a
// meadow, drifts on bare ground and snow, the weathering of high rock, the wind crust of snow),
// which would cost the G-buffer pass registers on every fragment (contract §9 E2: its time at
// 1.0 M triangles is gated). The functions only take values; each pass binds the map itself.

#include "common/noise.wgsl"

// The land under a point of the grid plane: dryness in -1..1 (lush to dry), wood (the canopy:
// the share of the ground under crowns, only where trees may stand) and alpine in 0..1, and
// the map's weight (0 where it holds no data).
struct Land {
    dryness: f32,
    wood: f32,
    alpine: f32,
    weight: f32,
}

// The land of a filtered texel of the ground map.
fn land_from_texel(texel: vec4<f32>) -> Land {
    return Land(texel.r * 2.0 - 1.0, texel.g, texel.b, texel.a);
}

// How dry the meadow at `position` looks, 0 (lush) to 1 (dry): without a ground map value
// noise alone (a regional octave of 700 m and two of 160 m and 40 m) moves it, between lush
// and meadow green only (the golden heath is the generator's dry regions, not blotches of
// noise); with one, the region's dryness from the generator does, fields of 150 to 300 m with
// fairly sharp edges move it by a quarter either way (an eye-level view shows two or three of
// them), and a 40 m octave softens their edges.
fn meadow_dryness(position: vec2<f32>, land: Land) -> f32 {
    let fine = value_noise(position * (1.0 / 40.0) + vec2<f32>(31.7, 17.3));
    // Inside the ground map (weight 1) only its branch is needed, outside it (0) only the
    // noise's; both only along the map's border texels.
    var noise = 0.0;
    if land.weight < 1.0 {
        let region = value_noise(position * (1.0 / 700.0) + vec2<f32>(11.3, 47.9));
        let broad = value_noise(position * (1.0 / 160.0));
        noise = 0.75 * smoothstep(0.32, 0.68, 0.45 * region + 0.35 * broad + 0.2 * fine);
    }
    var mapped = 0.0;
    if land.weight > 0.0 {
        let field =
            smoothstep(0.3, 0.7, value_noise(position * (1.0 / 240.0) + vec2<f32>(5.1, 27.3)));
        mapped = clamp(
            0.5 + 0.55 * land.dryness + 0.5 * (field - 0.5) + 0.12 * (fine - 0.5),
            0.0,
            1.0,
        );
    }
    return mix(noise, mapped, land.weight);
}

// The colours of the meadows, as multipliers of the scene's grass tint: dryness is said by the
// hue and saturation alone (no brown patches on top), from a lush, cool green (about 103
// degrees of hue when lit) over a meadow green (88 degrees) to a pale golden straw (the tint
// at about 44 degrees and a saturation of 0.33, lighter than the meadow: the key of round 7,
// at 54 degrees and 0.47, rendered as mustard and olive drab, beauty review E2, round 7). The
// high pastures turn to a grey sage; the heather of the driest heaths is a ground cover of the
// G-buffer pass (voxel/gbuffer.wgsl).
const GRASS_LUSH: vec3<f32> = vec3<f32>(0.80, 0.96, 1.10);
const GRASS_MEADOW: vec3<f32> = vec3<f32>(1.22, 1.08, 1.24);
const GRASS_DRY: vec3<f32> = vec3<f32>(2.4, 1.15, 1.7);
const GRASS_SAGE: vec3<f32> = vec3<f32>(1.3, 0.97, 2.0);

// The meadow colour of `dryness` (0..1): lush to meadow over the first half, meadow to dry
// over the last fifth (the meadows of the moderately dry lowland stay green, the dry heaths
// turn golden: far apart, not a paler copy of each other).
fn meadow_colour(dryness: f32) -> vec3<f32> {
    let greener = mix(GRASS_LUSH, GRASS_MEADOW, smoothstep(0.0, 0.5, dryness));
    return mix(greener, GRASS_DRY, smoothstep(0.8, 1.0, dryness));
}

// How much of the turf at `position` (grid x and z, m) the heather of a dry heath covers, 0..1,
// in a meadow of `dryness`: clumps of one to two metres in the driest heaths (a noise of
// HEATHER_PERIOD metres, frayed by a fifth of a noise of HEATHER_FRAY metres, above
// HEATHER_PATCH: about one twentieth of the ground), HEATHER_COVER of the turf inside a clump.
// The G-buffer pass picks the heather cover texel by texel with it, in the ragged sub-clumps of
// its 0.75 m pick noise, so that a clump reads as low shrubs speckled over the straw: neither
// the soft grey-khaki blots of a multiplier on the albedo that read as mud and phantom shadows
// (beauty review E2, round 7), nor the solid pink rugs of three to ten metres that a cover of
// four fifths over a fifth of the heath laid down.
const HEATHER_PERIOD: f32 = 3.5;
const HEATHER_FRAY: f32 = 1.5;
const HEATHER_PATCH: vec2<f32> = vec2<f32>(0.77, 0.8);
const HEATHER_COVER: f32 = 0.5;

fn heather_share(position: vec2<f32>, dryness: f32) -> f32 {
    let heath = smoothstep(0.88, 1.0, dryness);
    if heath <= 0.0 {
        return 0.0;
    }
    let patch_noise = 0.8 * value_noise(position * (1.0 / HEATHER_PERIOD) + vec2<f32>(37.1, 5.3))
        + 0.2 * value_noise(position * (1.0 / HEATHER_FRAY) + vec2<f32>(11.9, 83.7));
    return HEATHER_COVER * heath * smoothstep(HEATHER_PATCH.x, HEATHER_PATCH.y, patch_noise);
}

// The fine grain of a meadow between a few metres and where its texels shrink below a pixel:
// a value noise of GRAIN_PERIOD metres that moves the brightness by GRAIN_STRENGTH either way
// and swings the hue a little, faded in from GRAIN_NEAR to GRAIN_FAR metres and out where a
// pixel spans more than GRAIN_FOOTPRINT metres (it would alias there). Without it the meadows
// beyond twenty metres read as felt (beauty review E2, round 6).
const GRAIN_PERIOD: f32 = 0.8;
const GRAIN_STRENGTH: f32 = 0.06;
const GRAIN_NEAR: f32 = 6.0;
const GRAIN_FAR: f32 = 15.0;
const GRAIN_FOOTPRINT: vec2<f32> = vec2<f32>(0.2, 0.35);

// The grain's factor on the albedo of grass at `position` (grid x and z, m), `distance` metres
// from the eye, where a pixel spans `footprint` metres, on land of map weight `weight`.
fn meadow_grain(position: vec2<f32>, distance: f32, footprint: f32, weight: f32) -> vec3<f32> {
    let fade = weight * smoothstep(GRAIN_NEAR, GRAIN_FAR, distance)
        * (1.0 - smoothstep(GRAIN_FOOTPRINT.x, GRAIN_FOOTPRINT.y, footprint));
    if fade <= 0.0 {
        return vec3<f32>(1.0);
    }
    let g = value_noise(position * (1.0 / GRAIN_PERIOD) + vec2<f32>(71.3, 15.9));
    let swing = mix(vec3<f32>(0.96, 1.0, 1.05), vec3<f32>(1.04, 1.0, 0.94), g);
    return mix(vec3<f32>(1.0), swing * (1.0 + GRAIN_STRENGTH * (2.0 * g - 1.0)), fade);
}

// The drifts and patches of natural ground that takes no tint (snow, sand, rock, gravel), so
// that a snowfield or a beach is not one flat colour from afar (beauty review E2, round 6: a
// snow plateau read as a frozen lake): the factor on the albedo at `position` (grid x and z,
// m) on land of map weight `weight`, DRIFT_STRENGTH brighter or darker, the darker drifts
// cooler and the lighter ones warmer (near white a change of hue reads better than one of
// brightness, which the tone map's shoulder compresses).
const DRIFT_STRENGTH: f32 = 0.1;

fn ground_drift(position: vec2<f32>, weight: f32) -> vec3<f32> {
    let drift = 0.6 * value_noise(position * (1.0 / 14.0) + vec2<f32>(3.7, 59.1))
        + 0.4 * value_noise(position * (1.0 / 41.0) + vec2<f32>(27.3, 8.9));
    let shift = DRIFT_STRENGTH * weight * (2.0 * drift - 1.0);
    let hue = vec3<f32>(1.0 + 0.6 * shift, 1.0 + 0.15 * shift, 1.0 - 0.5 * shift);
    return (1.0 + shift) * hue;
}

// The wind of the snowfields: one fixed direction in the grid plane (unit x and z), along which
// drifts and wind crust are stretched.
const SNOW_WIND: vec2<f32> = vec2<f32>(0.8, 0.6);

// Coordinates of `position` (grid x and z, m) in the frame of the wind: along it, across it.
fn wind_frame(position: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(
        dot(position, SNOW_WIND),
        dot(position, vec2<f32>(-SNOW_WIND.y, SNOW_WIND.x)),
    );
}

// Drifts of a snowfield: value noise stretched SNOW_DRIFT_SIZE (about 45 m along the wind, 9 m
// across it), whose lower half lays bands of wind crust up to SNOW_DRIFT_STRENGTH darker and
// cooler over the snow (its upper half leaves the snow as it is); the factor on the albedo of
// snow at `position` (grid x and z, m) on land of map weight `weight`. Beside the even drifts of
// ground_drift a snowfield then shows the long, parallel bands a wind lays down, which give it
// a direction and a size (beauty review E2, round 7: a snow plateau was flat as paper). Lit
// snow lies in the shoulder of the tone map, which flattens a tenth of albedo to a few levels
// and brighter bands to nothing: the bands only darken, by up to a quarter.
const SNOW_DRIFT_SIZE: vec2<f32> = vec2<f32>(45.0, 9.0);
const SNOW_DRIFT_STRENGTH: f32 = 0.25;

fn snow_drift(position: vec2<f32>, weight: f32) -> vec3<f32> {
    let p = wind_frame(position) / SNOW_DRIFT_SIZE;
    let band = value_noise(p + vec2<f32>(19.1, 3.3));
    let crust = SNOW_DRIFT_STRENGTH * weight * (1.0 - smoothstep(0.1, 0.5, band));
    return (1.0 - crust) * vec3<f32>(1.0 - 0.2 * crust, 1.0 - 0.05 * crust, 1.0 + 0.25 * crust);
}

// Wind crust (sastrugi): ridges of SASTRUGI_SIZE metres (along the wind, across it) that tilt
// the shading normal of snow by up to SASTRUGI_TILT, so that sunlit snow shows a structure of
// light and shade instead of a flat sheet (in the shoulder of the tone map only a change of
// light shows, not one of albedo); faded in from SASTRUGI_NEAR metres (the snow texture carries
// the detail nearer) and out where a pixel spans more than SASTRUGI_FOOTPRINT metres (the
// ridges would alias). `footprint` is the geometric mean of a pixel's extent across the view
// and along it on the surface: the ridges run along the wind, and their fine axis rarely lies
// along a grazing view. Returns the tilt in the grid's x and z, to be added to the normal's x
// and z.
const SASTRUGI_SIZE: vec2<f32> = vec2<f32>(14.0, 2.6);
const SASTRUGI_TILT: f32 = 0.45;
const SASTRUGI_NEAR: vec2<f32> = vec2<f32>(6.0, 18.0);
const SASTRUGI_FOOTPRINT: vec2<f32> = vec2<f32>(0.7, 1.3);

fn sastrugi_tilt(position: vec2<f32>, distance: f32, footprint: f32) -> vec2<f32> {
    let fade = smoothstep(SASTRUGI_NEAR.x, SASTRUGI_NEAR.y, distance)
        * (1.0 - smoothstep(SASTRUGI_FOOTPRINT.x, SASTRUGI_FOOTPRINT.y, footprint));
    if fade <= 0.0 {
        return vec2<f32>(0.0);
    }
    // The slope of the noise by central differences, in noise units per metre.
    let p = wind_frame(position) / SASTRUGI_SIZE + vec2<f32>(7.3, 41.9);
    let h = 0.1;
    let along = (value_noise(p + vec2<f32>(h, 0.0)) - value_noise(p - vec2<f32>(h, 0.0)))
        / (2.0 * h * SASTRUGI_SIZE.x);
    let across = (value_noise(p + vec2<f32>(0.0, h)) - value_noise(p - vec2<f32>(0.0, h)))
        / (2.0 * h * SASTRUGI_SIZE.y);
    // Back to the grid's x and z; the normal leans away from the slope's rise. A ridge of
    // the noise rises 1 over half its size: scale so that the steepest slopes tilt by about
    // SASTRUGI_TILT.
    let slope = SNOW_WIND * along + vec2<f32>(-SNOW_WIND.y, SNOW_WIND.x) * across;
    return -slope * (SASTRUGI_TILT * 0.5 * SASTRUGI_SIZE.y * fade);
}

// Weathered high rock: from ALPINE_ROCK alpine (the ground map's nearness to the snow line; 0
// from 30 m below it) on, dark ground that takes no tint (stone, slate, limestone, scree:
// linear luminance below ROCK_LUMINANCE) loses ROCK_GREYING of its colour towards a neutral
// grey-brown (ROCK_GREY times its luminance) and keeps ROCK_WEATHERING of its light, so that a
// mountain reads as grey rock against its snow, not as a beige sandstone mesa (beauty review
// E2, round 7: alpine rock at 162 against snow at 207), while its strata keep most of their
// hues (slate bands against the stone). The ramp starts at the foot of the alpine band: from
// 0.3 on, the lower flanks of a massif kept the light ochre of the lowland stone. The ochre of
// the stone stays on the outcrops of the lowland. `albedo` is linear.
const ALPINE_ROCK: vec2<f32> = vec2<f32>(0.02, 0.4);
const ROCK_LUMINANCE: vec2<f32> = vec2<f32>(0.46, 0.5);
const ROCK_GREYING: f32 = 0.3;
const ROCK_WEATHERING: f32 = 0.6;
const ROCK_GREY: vec3<f32> = vec3<f32>(1.04, 1.0, 0.93);

fn weathered_rock(albedo: vec3<f32>, land: Land) -> vec3<f32> {
    let light = dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722));
    let rock = 1.0 - smoothstep(ROCK_LUMINANCE.x, ROCK_LUMINANCE.y, light);
    let high = smoothstep(ALPINE_ROCK.x, ALPINE_ROCK.y, land.alpine) * land.weight * rock;
    if high <= 0.0 {
        return albedo;
    }
    let grey = mix(albedo, vec3<f32>(light) * ROCK_GREY, ROCK_GREYING) * ROCK_WEATHERING;
    return mix(albedo, grey, high);
}
