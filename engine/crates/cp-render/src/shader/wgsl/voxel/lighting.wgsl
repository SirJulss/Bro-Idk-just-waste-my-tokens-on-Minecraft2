// The lighting pass of E2 (contract §5.3, §7): the sun as a directional light with screen-space
// shadows, hemispheric sky ambient with screen-space ambient obscurance, natural ground shaded
// with the relief of the ground map from a distance, light through leaves against a low sun,
// a sky reflection on glossy surfaces, height fog and a gradient sky with a layer of clouds,
// written to the HDR target (Rgba16Float, scene-linear Rec.709). Everything happens in
// camera-relative render space.

#include "voxel/common.wgsl"
#include "voxel/land.wgsl"
#include "common/noise.wgsl"
#include "common/octahedral.wgsl"
#include "common/fullscreen.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var albedo_texture: texture_2d<f32>;
@group(0) @binding(2) var normal_texture: texture_2d<f32>;
@group(0) @binding(3) var material_texture: texture_2d<f32>;
@group(0) @binding(4) var depth_texture: texture_depth_2d;
// The ground map (cp_render::voxel::GroundMap), its relief and their sampler, from the texture
// group of the G-buffer pass.
@group(1) @binding(2) var ground_map: texture_2d<f32>;
@group(1) @binding(3) var ground_sampler: sampler;
@group(1) @binding(4) var relief_map: texture_2d<f32>;

const PI: f32 = 3.14159265358979;

// Share of a roof's sky light that a vertical face receives.
const WALL_SKY: f32 = 0.8;
// By day the sides of the cells of natural ground (terrain bit) keep at most this share of the
// ambient light of its tops: with the bounce of the sunlit ground on top of WALL_SKY a riser got
// more ambient light than its tread, so that with the sun behind the eye the terraces of a beach
// melted into one ramp and the faces of a mountain into one pale sheet (beauty review E2, round
// 7: 8 levels between the rows of a beach).
const SIDE_AMBIENT_CAP: f32 = 0.85;
// Under a low sun a face that does not look up is lit by the band of sky at the horizon in the
// direction it faces, with this share of that band's colourfulness (see the ambient term).
const SIDE_SKY_SATURATION: f32 = 0.6;
// The inside of a crown, seen through a gap of the leaves in front of it: the share of the
// sun that comes through the leaves, and of the ambient light that is left.
const CANOPY_SUN: f32 = 0.12;
const CANOPY_AMBIENT: f32 = 0.7;
// Wood and ground seen through a gap in a crown (trunks and branches inside it,
// [`behind_leaves`]) keep this share of the ambient light of the inside of a crown, and this
// share of the sun: about the light of the leaves around them, so that a trunk seen through
// the gaps of a crown blends into its shade instead of drawing dark scribbles (beauty review
// E2, round 5), while the bark of a birch still does not glow inside its crown.
const ENCLOSED_AMBIENT: f32 = 0.75;
const ENCLOSED_SUN: f32 = 0.12;
// A pixel counts as seen through a gap in a crown when at least ENCLOSED_TAPS of the eight
// pixels ENCLOSED_RING_METRES away (on screen at the pixel's depth, ENCLOSED_RING pixels at
// least and at most) show leaves between ENCLOSED_NEAREST and ENCLOSED_FARTHEST metres nearer
// than it; only pixels nearer than ENCLOSED_RANGE metres are tested (farther crowns are a few
// pixels wide, and the coarse levels draw no wood inside them). A fixed ring of 3 pixels
// missed the gaps wider than about 6 pixels of crowns 15 to 25 metres away, whose branches
// then read as rust spots (beauty review E2, round 7).
const ENCLOSED_TAPS: u32 = 5u;
const ENCLOSED_RING_METRES: f32 = 0.3;
const ENCLOSED_RING: vec2<f32> = vec2<f32>(3.0, 12.0);
const ENCLOSED_NEAREST: f32 = 0.2;
const ENCLOSED_FARTHEST: f32 = 4.0;
const ENCLOSED_RANGE: f32 = 120.0;
// How far the light of the sun wraps around grass (G-buffer translucency 0.6), whose blades
// stand up: a meadow under a low sun catches about half of it, not the seventh a level surface
// gets at 8 degrees, so that the lit meadow of a dusk scene glows golden against its cool
// shade instead of sinking into the same olive (beauty review E2, round 5). Leaves wrap by
// 0.4 of their translucency.
const GRASS_WRAP: f32 = 0.6;
// ... and this far under a sun at the horizon (low_sun): the blades of a meadow catch the light
// of golden hour, which a level surface gets at a seventh (beauty review E2, round 6).
const GRASS_WRAP_DUSK: f32 = 1.0;
// Far steps (see STEP_NEAR) facing the sun receive at most this share of the sunlight of a
// tread at the same place, so that a hillside reads as one surface and not as a bundle of
// bright lines.
const STEP_RISER_MAX: f32 = 0.92;
// Far steps. The sides of the cells of natural ground (the terrain bit of the G-buffer: grass,
// soil, sand, rock, snow) are lit more and more like the slope they are part of: from
// STEP_NEAR (grass) or STEP_NEAR_BARE (the rest, so that rock and sand keep their blocky
// character near the eye) to STEP_FAR metres their shading normal tilts towards up by up to
// STEP_TILT (a mix weight), and the shadow march of every face of natural ground counts
// occluders only once it has climbed up to STEP_LIFT metres above its start ([`shadow_march`]):
// a side ignores the cell whose side it is (a march from the side runs into that cell when the
// sun is behind it), a top the step behind it (whose riser drew a line of shadow along every
// step). The one-metre steps of a hillside then stop drawing dark contour lines from afar, and
// a mountain face no brick grid; the shadows of hills and trees stay where they fall. Where
// the relief of the ground map shades the faces of a slope alike, the lift
// follows the relief's blend (from RELIEF_NEAR on) instead of the far steps alone: a face lit
// like the slope must not shade itself as a step either, which drew every one-metre step from
// 25 to 90 metres as a black line of ink and isolated steps as black holes (beauty review E2,
// round 7). STEP_LIFT is a little more than a step, so that only occluders higher than one
// cell (hills, trees, bushes' tops) cast a shadow there.
const STEP_NEAR: f32 = 15.0;
const STEP_NEAR_BARE: f32 = 40.0;
const STEP_FAR: f32 = 110.0;
const STEP_TILT: f32 = 0.85;
const STEP_LIFT: f32 = 1.25;
// The ambient obscurance of natural ground keeps at least this share of the light from
// STEP_AO_FAR metres on (none from STEP_AO_NEAR down): the crease at the foot of every
// one-metre step darkened it into a contour line from afar (beauty review E2, round 5), and
// isolated steps into dark notches (round 7).
const STEP_AO_FLOOR: f32 = 0.9;
const STEP_AO_NEAR: f32 = 6.0;
const STEP_AO_FAR: f32 = 18.0;
// ... and at least STEP_AO_FLOOR_FAR of it from STEP_AO_FLOOR_FAR_FROM metres on: the creases
// still drew faint dashed contour lines over the meadows of a ridge (beauty review E2, round 6).
const STEP_AO_FLOOR_FAR: f32 = 0.96;
const STEP_AO_FLOOR_FAR_FROM: f32 = 80.0;
// The relief of the ground map (structural change of the beauty review E2, round 6): where the
// map carries it, natural ground is shaded with the smoothed normal of the land rather than
// the normals of its one-metre faces, more and more from RELIEF_NEAR (grass; RELIEF_NEAR_BARE
// for rock, sand and snow, whose blocks keep their faces near the eye a little longer) to
// RELIEF_FAR metres, by up to RELIEF_MAX (a mix weight). Treads and risers of one slope then
// take the same light (no contour line per step, no lit and unlit panels along a diagonal
// staircase), and a mountain shows its form: the flanks facing the sun are lit, the averted
// ones lie in the sky's light. The far-step tilt above is what remains where the map has no
// relief.
const RELIEF_NEAR: f32 = 3.0;
const RELIEF_NEAR_BARE: f32 = 10.0;
const RELIEF_FAR: f32 = 30.0;
const RELIEF_FAR_BARE: f32 = 60.0;
const RELIEF_MAX: f32 = 0.95;
// Bare, dark ground (rock, scree) keeps most of its faces' own light at any distance: ledges
// and crags are what rock looks like, and a mountain lit with the smoothed normal of the land
// (0.7 of it in round 6) turned pale and flat, a sandstone mesa without sun and shade sides
// (beauty review E2, round 7; the contour lines that the relief removes were the meadows').
// Bright ground (snow, sand: albedo luminance from RELIEF_SMOOTH_ALBEDO.x to .y) is smooth like
// grass, whose steps would draw contour lines across a snowfield, but only where its steps are
// small on screen: while a one-metre step covers more than RELIEF_STEP_PX.y pixels it keeps
// RELIEF_MAX_BIG_STEP of its own normal (falling to none at RELIEF_STEP_PX.x pixels), and the
// blend starts at RELIEF_NEAR_BRIGHT metres. The terraces of a beach at one's feet and the
// near flank of a snowy mountain then keep their steps (round 7: a riser mixed by a fifth
// towards up was as bright as the treads, and the beach a smooth ramp).
const RELIEF_MAX_BARE: f32 = 0.2;
const RELIEF_SMOOTH_ALBEDO: vec2<f32> = vec2<f32>(0.4, 0.55);
const RELIEF_NEAR_BRIGHT: f32 = 25.0;
const RELIEF_MAX_BIG_STEP: f32 = 0.5;
const RELIEF_STEP_PX: vec2<f32> = vec2<f32>(10.0, 24.0);
// Snow: albedo luminance from SNOW_ALBEDO.x to .y (sand and limestone stay below).
const SNOW_ALBEDO: vec2<f32> = vec2<f32>(0.6, 0.7);
// The relief's cavity on snow from RELIEF_CAVITY_NEAR on: hollows up to SNOW_HOLLOW darker and
// cooler, crests up to SNOW_CREST brighter (a colour cue of the form of a snowfield, which the
// tone map's shoulder flattens otherwise).
const SNOW_HOLLOW: vec3<f32> = vec3<f32>(0.9, 0.93, 1.0);
const SNOW_CREST: f32 = 0.03;
// Gullies and hollows of the relief lose some of the sky's light and crests gain a little:
// RELIEF_CAVITY_GAIN per metre that a place lies below or above its surroundings, within
// RELIEF_CAVITY_RANGE, faded in from RELIEF_CAVITY_NEAR to RELIEF_CAVITY_FAR metres (a cue of
// form until the ambient occlusion of contract §7 exists).
const RELIEF_CAVITY_GAIN: f32 = 0.03;
// The cavity at either end of the relief's encoding (cp_render::voxel::GroundMap::CAVITY_METRES).
const RELIEF_CAVITY_METRES: f32 = 12.0;
const RELIEF_CAVITY_RANGE: vec2<f32> = vec2<f32>(0.7, 1.1);
const RELIEF_CAVITY_NEAR: f32 = 15.0;
const RELIEF_CAVITY_FAR: f32 = 70.0;
// Light of a low sun shining through leaves towards the eye: crowns seen against the sun glow
// at their edges instead of turning into black cut-outs (beauty review E2, round 6). The
// share of the sun's light that the leaves let through (times their albedo), the sharpness
// of the forward lobe around the sun, and the share that still reaches the eye where the
// light passes through the whole crown rather than its rim (the shadow march finds leaves).
const LEAF_TRANSMISSION: f32 = 0.65;
const LEAF_LOBE: f32 = 4.0;
const LEAF_THROUGH_CROWN: f32 = 0.3;
// Wood seen through a gap in a crown takes this share of the mean albedo of the leaves around
// it: a birch trunk inside its crown read as a lilac streak, a cherry's as a wine-red scribble
// (beauty review E2, round 6).
const ENCLOSED_LEAF_ALBEDO: f32 = 0.65;
// The volume of a crown: a leaf keeps CROWN_SKY_MIN of its ambient light (and CROWN_SUN_MIN of
// the sun's) where its crown rises the whole CROWN_STEPS x CROWN_STEP metres above it on
// screen (leaves within CROWN_DEPTH metres of its depth), and all of it at the top of the
// crown, so that a crown is lit from above like a body of leaves rather than a box papered with
// them (beauty review E2, round 7: 8 percent between its top and its bottom third; with 0.8 of
// the sun kept at the bottom still 9 percent). Faces that look down keep CROWN_UNDERSIDE of
// their ambient light: the ground under a crown lies in its shade and sends little light up.
const CROWN_STEPS: u32 = 4u;
const CROWN_STEP: f32 = 0.75;
const CROWN_DEPTH: f32 = 5.0;
const CROWN_SKY_MIN: f32 = 0.38;
const CROWN_SUN_MIN: f32 = 0.42;
const CROWN_UNDERSIDE: f32 = 0.6;
// How much of the sun's diffuse light a fully glossy surface (water) keeps in a screen-space
// shadow (see the direct light in fs_lighting).
const GLOSSY_SHADOW_FLOOR: f32 = 0.75;

@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex: u32) -> FullscreenVertex {
    return FullscreenVertex(fullscreen_position(vertex));
}

// Normalised device coordinates of a pixel position (origin top left, y down).
fn pixel_ndc(pixel: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(
        pixel.x * frame.viewport.z * 2.0 - 1.0,
        1.0 - pixel.y * frame.viewport.w * 2.0,
    );
}

// The render-space point at `ndc` and reversed-Z depth `depth` (> 0).
fn unproject(ndc: vec2<f32>, depth: f32) -> vec3<f32> {
    let p = frame.clip_to_render * vec4<f32>(ndc, depth, 1.0);
    return p.xyz / p.w;
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// Whether the frame is accumulated by temporal anti-aliasing: per-pixel patterns may then
// change from frame to frame and average out.
fn temporal() -> bool {
    return frame.anchor.w > 0.5;
}

// A value in 0..1 that changes by 5.588 (a step that spreads 16 values evenly over the unit
// interval) from frame to frame while the frames are accumulated, 0 otherwise. It repeats
// with the 16 phases of the jitter, like everything else that changes from frame to frame.
fn frame_offset() -> f32 {
    return select(0.0, fract(f32(frame.scratch.z & 15u) * 5.588238), temporal());
}

// Height (sine of the elevation) of the horizon band: the sky turns from the horizon colour
// to the zenith colour over about this much.
const HORIZON_BAND: f32 = 0.16;

// The sky at the horizon in the compass direction of `direction`: the colour away from the
// sun turns into the colour below the sun as the direction turns towards the sun's azimuth.
fn horizon_color(direction: vec3<f32>) -> vec3<f32> {
    let up = frame.up.xyz;
    let sun = frame.sun_direction.xyz;
    let flat_view = direction - up * dot(direction, up);
    let flat_sun = sun - up * dot(sun, up);
    let lengths = length(flat_view) * length(flat_sun);
    let toward = select(0.0, dot(flat_view, flat_sun) / max(lengths, 1e-6), lengths > 1e-6);
    let weight = pow(0.5 + 0.5 * toward, 3.0);
    return mix(frame.sky_horizon.rgb, frame.sky_sunset.rgb, weight);
}

// Gradient sky in the unit render-space `direction`; `with_sun` adds the sun disc and glow.
// Rayleigh scattering's phase function brightens the sky towards the sun and opposite to it
// and darkens it at right angles; forward scattering by haze adds a broad glow around the sun
// near the horizon, which shows even when the disc is out of the picture.
fn sky(direction: vec3<f32>, with_sun: bool) -> vec3<f32> {
    let height = dot(direction, frame.up.xyz);
    let above = 1.0 - exp(-max(height, 0.0) / HORIZON_BAND);
    let mu = dot(direction, frame.sun_direction.xyz);
    let rayleigh = 0.85 + 0.3 * mu * mu;
    let horizon = horizon_color(direction);
    var color = mix(horizon, frame.sky_zenith.rgb * rayleigh, above);
    color += frame.sun_color.rgb * (0.06 * pow(max(mu, 0.0), 8.0) * (1.0 - 0.7 * above));
    let below = clamp(-height * 3.0, 0.0, 1.0);
    color = mix(color, frame.ground.rgb * 0.6 + horizon * 0.25, below);
    if with_sun {
        color += sun_light(direction);
    }
    return color;
}

// The gain of the sky's own brightness against the land's (Lighting::sky_gain): the sky, its
// clouds, the fog and the mirrored sky are scaled by it.
fn sky_gain() -> f32 {
    return frame.sky_light.w;
}

// How low the sun stands, 0 from about 23 degrees up to 1 at the horizon: the light of dusk.
fn low_sun() -> f32 {
    return 1.0 - smoothstep(0.05, 0.4, dot(frame.sun_direction.xyz, frame.up.xyz));
}

// The colour of the fog in the unit render-space `direction` towards a point `distance` metres
// away: the sky just above the horizon in that compass direction (with the glow around the
// sun), a little bluer, also where the direction points below the horizon. Towards the end of
// the world (the fade of frame.atmosphere.zw) the tint and the lift above the horizon fade out,
// so that the last metres of the land turn into exactly the sky the sky pass draws above its
// silhouette, and no line remains at the horizon (beauty review E2, round 5).
fn fog_color(direction: vec3<f32>, distance: f32) -> vec3<f32> {
    let up = frame.up.xyz;
    let height = dot(direction, up);
    let edge = world_edge(distance);
    let level = normalize(direction - up * min(height, 0.0) + up * (0.02 * (1.0 - edge)));
    let tint = mix(vec3<f32>(0.94, 0.98, 1.04), vec3<f32>(1.0), edge);
    return (sky(level, false) + sun_glow(level) * edge) * tint * sky_gain();
}

// The glow around the sun in the unit render-space `direction`, without its disc.
fn sun_glow(direction: vec3<f32>) -> vec3<f32> {
    let cosine = max(dot(direction, frame.sun_direction.xyz), 0.0);
    return frame.sun_color.rgb * (pow(cosine, 512.0) * 0.5 + pow(cosine, 12.0) * 0.06);
}

// The sun disc and its glow in the unit render-space `direction`.
fn sun_light(direction: vec3<f32>) -> vec3<f32> {
    return sun_glow(direction) + sun_core(direction);
}

// The sun disc and the bright core of its glow in the unit render-space `direction`: what a
// mirror shows only where the sun itself is not hidden (the broad glow around it is the sky's).
fn sun_core(direction: vec3<f32>) -> vec3<f32> {
    let cosine = max(dot(direction, frame.sun_direction.xyz), 0.0);
    let edge = frame.sun_direction.w;
    let disc = smoothstep(edge - 2e-6, edge + 2e-6, cosine);
    return frame.sun_color.rgb * (disc * 25.0 + pow(cosine, 512.0) * 0.5);
}

// The broad glow around the sun in the unit render-space `direction` (part of [`sun_glow`]).
fn sun_halo(direction: vec3<f32>) -> vec3<f32> {
    let cosine = max(dot(direction, frame.sun_direction.xyz), 0.0);
    return frame.sun_color.rgb * (pow(cosine, 12.0) * 0.06);
}

// A layer of fair-weather clouds CLOUD_HEIGHT metres above the camera, in the sky behind the
// scene and in its reflections; the fog keeps the plain gradient, so distant hills fade into
// haze, not into clouds. The layer is anchored to the world through the camera's position in
// its frame (frame.anchor), so it stays put while the camera flies. Its density is five
// octaves of value noise on the layer, each octave fading out where a pixel spans more than
// its period (no shimmer at the horizon); the cover is that density above CLOUD_COVER. Sunlit
// tops scatter CLOUD_SUN of the sun's light towards the eye (a white that the tone map shows
// at about 240, the brightest thing in a daylight frame after the sun), and glow near the
// sun; thick cores are a light grey from below, so the clouds keep their volume; the layer
// fades into the haze with distance. A low sun lights the clouds through the forward lobe of
// their phase function: towards the sun they glow warm at their edges, away from it they keep
// a fraction of the sunlight (CLOUD_BACK) and turn into the violet grey of the dusk sky.
const CLOUD_HEIGHT: f32 = 1600.0;
const CLOUD_PERIOD: f32 = 2400.0;
const CLOUD_COVER: f32 = 0.54;
const CLOUD_HAZE: f32 = 40000.0;
const CLOUD_SUN: f32 = 0.9;
const CLOUD_GLOW: f32 = 0.4;
// Away from a low sun the layer keeps CLOUD_BACK of the sunlight of its side towards the sun,
// and all of it is dimmed by CLOUD_DUSK: with 0.3 and 0.6 the clouds of a dusk scene were one
// flat apricot from the sun to the far side, their red channel clipped near the sun (beauty
// review E2, round 7).
const CLOUD_BACK: f32 = 0.2;
const CLOUD_DUSK: f32 = 0.5;
// Light through the layer: where the clouds thicken towards the sun (the density
// CLOUD_SHADOW_STEP noise units, about 100 m, further towards it on the layer is higher) a
// cloud lies in its own shade, up to CLOUD_SELF_SHADE of the way to its shaded colour, and
// where they thin out towards the sun its edge is lit (CLOUD_RIM brighter): lit and shaded
// sides instead of flat streaks (beauty review E2, round 6), with three octaves for the step.
// The step runs along the sun's compass direction at its full length whatever the sun's
// height: scaled by the sun's direction across the layer it shrank to almost nothing under a
// high sun, where the clouds of round 7 showed no shade at all.
const CLOUD_SHADOW_STEP: f32 = 0.04;
const CLOUD_SELF_SHADE: f32 = 0.7;
const CLOUD_RIM: f32 = 0.18;

// The density of the cloud layer at the noise point `start` for a pixel of `footprint` noise
// units, `octaves` octaves of value noise (at most five), each fading out where a pixel spans
// more than its period.
fn cloud_density(start: vec2<f32>, footprint: f32, octaves: u32) -> f32 {
    var p = start;
    var density = 0.0;
    var weight = 0.5;
    var frequency = 1.0;
    var total = 0.0;
    for (var i = 0u; i < octaves; i += 1u) {
        let sharp = clamp(1.5 - 2.0 * footprint * frequency, 0.0, 1.0);
        density += weight * mix(0.5, value_noise(p), sharp);
        total += weight;
        // Rotate by 37 degrees and double, so the lattices of the octaves do not line up.
        p = mat2x2<f32>(1.6, 1.2, -1.2, 1.6) * p + vec2<f32>(5.3, 1.7);
        weight *= 0.5;
        frequency *= 2.0;
    }
    return density / total;
}

// The clouds in the unit render-space `direction`: colour and opacity.
fn clouds(direction: vec3<f32>) -> vec4<f32> {
    let up = frame.up.xyz;
    let height = dot(direction, up);
    if height <= 0.002 {
        return vec4<f32>(0.0);
    }
    // Two axes across the layer: x and z when up is +y.
    let side = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(up.x) > 0.9);
    let across = normalize(cross(side, up));
    let along = cross(up, across);
    let distance = CLOUD_HEIGHT / height;
    let hit = direction * distance;
    let anchor = frame.anchor.xyz;
    let p = (vec2<f32>(dot(hit, along), dot(hit, across))
        + vec2<f32>(dot(anchor, along), dot(anchor, across))) / CLOUD_PERIOD;
    // Size of a pixel on the layer in noise units: the distance over the focal length,
    // stretched by the grazing angle.
    let footprint = distance / (frame.raster.z * height * CLOUD_PERIOD);
    let density = cloud_density(p, footprint, 5u);
    let cover = smoothstep(CLOUD_COVER, CLOUD_COVER + 0.16, density);
    if cover <= 0.0 {
        return vec4<f32>(0.0);
    }
    let core = smoothstep(CLOUD_COVER + 0.05, CLOUD_COVER + 0.35, density);
    let sun = frame.sun_direction.xyz;
    // The sun's compass direction across the layer (none for a sun at the zenith).
    let sun_across = vec2<f32>(dot(sun, along), dot(sun, across));
    let across_length = length(sun_across);
    let toward = select(
        vec2<f32>(0.0),
        sun_across / max(across_length, 1e-6) * CLOUD_SHADOW_STEP,
        across_length > 1e-4,
    );
    let thicker = cloud_density(p + toward, footprint, 3u) - cloud_density(p, footprint, 3u);
    let self_shade = CLOUD_SELF_SHADE * smoothstep(0.0, 0.12, thicker);
    let rim = 1.0 + CLOUD_RIM * smoothstep(0.0, 0.12, -thicker) * (1.0 - core);
    let mu = dot(direction, sun);
    let low = low_sun();
    let forward = 0.5 + 0.5 * mu;
    // At dusk the thin layer is lit through the long path of the low sun: dimmer than by
    // day (CLOUD_DUSK), so that its warm colour is not bleached in the tone map's shoulder.
    let phase = mix(1.0, (CLOUD_BACK + (1.0 - CLOUD_BACK) * forward * forward) * CLOUD_DUSK, low);
    let lit = frame.sun_color.rgb * (CLOUD_SUN * phase) + frame.sky_horizon.rgb * 0.5
        + frame.sky_zenith.rgb * 0.1;
    let dusk_core = mix(frame.sky_horizon.rgb, frame.sky_zenith.rgb, 0.5) * 0.7;
    let shaded = mix(frame.sky_horizon.rgb * 0.62 + frame.ground.rgb * 0.15, dusk_core, low);
    let shade = max(core * mix(0.5, 0.75, low), self_shade * cover);
    var color = mix(lit * rim, shaded, shade);
    color += frame.sun_color.rgb
        * (CLOUD_GLOW * pow(max(mu, 0.0), 6.0) * (1.0 - core));
    return vec4<f32>(color, cover * exp(-distance / CLOUD_HAZE));
}

// The sky in `direction` with its clouds, and the sun behind them when `with_sun` is set,
// scaled by the sky's gain.
fn cloudy_sky(direction: vec3<f32>, with_sun: bool) -> vec3<f32> {
    let cloud = clouds(direction);
    var color = mix(sky(direction, false), cloud.rgb, cloud.a);
    if with_sun {
        color += sun_light(direction) * (1.0 - cloud.a);
    }
    return color * sky_gain();
}

// Screen-space ambient obscurance (after McGuire, Mara and Luebke 2012, "Scalable Ambient
// Obscurance"), at full resolution and without a blur, until the GTAO of contract §7 exists:
// AO_SAMPLES depth taps on a spiral of AO_RADIUS metres around the pixel, rotated per pixel by
// interleaved gradient noise (and from frame to frame while temporal anti-aliasing averages
// the frames). Each tap obscures by the cosine between the surface normal and the direction
// to the tapped point (less a bias against self-occlusion on flat ground), falling to zero at
// the radius, so a tap on a distant object behind an edge adds nothing.
const AO_SAMPLES: u32 = 16u;
const AO_RADIUS: f32 = 1.1;
const AO_BIAS: f32 = 0.05;
const AO_INTENSITY: f32 = 3.2;
const AO_SPIRAL_TURNS: f32 = 7.0;
const AO_MAX_PIXELS: f32 = 96.0;
// The least share of the ambient light the obscurance leaves: some light bounces into every
// crease, and the narrow gaps between the near blocks of a wood turned pure black (beauty
// review E2, round 7).
const AO_FLOOR: f32 = 0.2;

// Interleaved gradient noise (Jimenez 2014): a value in 0..1 per pixel that differs as much
// as possible from its neighbours' without a visible period (a 4 x 4 ordered pattern left a
// fixed grain in soft shadows that the accumulation did not average out), turned by
// frame_offset from frame to frame.
fn interleaved_gradient_noise(pixel: vec2<f32>) -> f32 {
    let p = floor(pixel);
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))) + frame_offset());
}

// Share of the ambient light that reaches the point `position` with `normal` at `pixel`, whose
// reversed-Z depth is `depth`: 1 in the open, less in creases, corners and under overhangs.
fn ambient_obscurance(pixel: vec2<i32>, depth: f32, position: vec3<f32>, normal: vec3<f32>) -> f32 {
    // Pixels per metre at the point's depth: the focal length over the view depth.
    let view_depth = frame.light.w / depth;
    let radius_px = min(AO_RADIUS * frame.raster.z / view_depth, AO_MAX_PIXELS);
    if radius_px < 1.0 {
        return 1.0;
    }
    let size = vec2<i32>(frame.viewport.xy);
    let turn = interleaved_gradient_noise(vec2<f32>(pixel)) * 6.2831853;
    var sum = 0.0;
    // Taps that land on the image: the sum is their mean. Divided by every tap, the taps that
    // fell off the image counted as open sky, which drew a lighter band along the borders of
    // the image as wide as the radius (up to AO_MAX_PIXELS, with a diagonal edge where the
    // radius changes with depth) that slid along with the camera (beauty review E2, round 6).
    var valid = 0.0;
    for (var i = 0u; i < AO_SAMPLES; i += 1u) {
        let along = (f32(i) + 0.5) / f32(AO_SAMPLES);
        let angle = along * AO_SPIRAL_TURNS * 6.2831853 + turn;
        let offset = vec2<f32>(cos(angle), sin(angle)) * (along * radius_px);
        let tap = pixel + vec2<i32>(round(offset));
        if any(tap < vec2<i32>(0)) || any(tap >= size) {
            continue;
        }
        valid += 1.0;
        if all(tap == pixel) {
            continue;
        }
        let tap_depth = textureLoad(depth_texture, tap, 0);
        if tap_depth <= 0.0 {
            continue;
        }
        let toward = unproject(pixel_ndc(vec2<f32>(tap) + vec2<f32>(0.5)), tap_depth) - position;
        let squared = dot(toward, toward);
        let falloff = max(1.0 - squared / (AO_RADIUS * AO_RADIUS), 0.0);
        sum += falloff * max(dot(toward, normal) * inverseSqrt(squared + 1e-4) - AO_BIAS, 0.0);
    }
    return clamp(1.0 - AO_INTENSITY * sum / max(valid, 4.0), AO_FLOOR, 1.0);
}

// Screen-space sun shadows (the contact shadows of contract §7, until shadow maps exist): a
// march of SHADOW_STEPS steps from the point towards the sun, up to SHADOW_DISTANCE metres,
// the steps growing with the square of their index so the near ones are fine. A step that
// lands behind the depth buffer, by less than the thickness an occluder is assumed to have, is
// inside that occluder; the point is then in shadow. The thickness is SHADOW_THICKNESS (less
// than the one-metre cells near the camera, so a step that passes behind a block, rather than
// through it, does not count) growing with the view depth like the LOD cells do, and at least
// the depth the march moved since the last step, so no step jumps over a surface. A march that
// leaves the image (or passes behind the eye) before it finds an occluder cannot tell: the
// point then gets the sun of its place ([`sun_openness`]: all of it in the open, a quarter
// under a closed canopy, whose crowns stand above the frame when the sun is high). Where the
// frames are accumulated each pixel marches twice, the second march half a step behind the
// first, and the steps start at a different offset each frame: the staircase of the steps
// becomes a soft edge with twice the levels.
//
// A crown is solid for the sun: a step that lands behind leaves (G-buffer translucency 1) by
// less than SHADOW_FOLIAGE_THICKNESS is inside the crown, so the trunk and the branches inside a
// crown are not lit through the front shell of its leaves, which is thinner than the crown.
// Leaves still let SHADOW_FOLIAGE_LIGHT of the sun through (light scattered through the
// leaves and through the small gaps between them that no step finds), so the floor of a wood
// lies in a green shade instead of a black one.
const SHADOW_STEPS: u32 = 32u;
const SHADOW_DISTANCE: f32 = 28.0;
const SHADOW_THICKNESS: f32 = 0.6;
const SHADOW_THICKNESS_PER_METRE: f32 = 0.004;
const SHADOW_FOLIAGE_THICKNESS: f32 = 3.5;
const SHADOW_FOLIAGE_LIGHT: f32 = 0.2;
// Under a low sun the light reaches the ground through a crown along a long, slanting path:
// only this share passes, so that the shadow of a tree at dusk is the cool shade of the sky and
// not a warm olive (beauty review E2, round 6). The shade under the trees of a dusk scene that
// sank to a 1:12 against the sunlit sand beside it (round 7) is lifted by the sky's light and
// a canopy that no longer spills in front of a wood; a tenth of the low sun turned the long
// cool-green shadow of a tree on an open meadow into olive (lit to shade 1.7 instead of 2.3).
const SHADOW_FOLIAGE_LIGHT_DUSK: f32 = 0.04;
// Sun flecks: under the canopy of a wood (the ground map's canopy) the sun falls through the
// gaps of the crowns in flecks, a pattern of value noise FLECK_PERIOD metres across taken where
// the sun's ray through a point crosses a plane FLECK_HEIGHT metres above it, above
// FLECK_SHARE (about a tenth of the floor), with FLECK_LIGHT of the sun; fewer under a low sun,
// whose light crosses more leaves. The floor of a wood was a murky shade without a fleck of
// light (beauty review E2, round 7).
const FLECK_PERIOD: f32 = 1.7;
const FLECK_HEIGHT: f32 = 8.0;
const FLECK_SHARE: vec2<f32> = vec2<f32>(0.69, 0.75);
const FLECK_LIGHT: f32 = 0.85;

// 1 when the march from `start` towards the sun with the step offset `jitter` (-0.5..1) runs
// its range inside the image without entering an occluder, 0 when it enters a solid one,
// SHADOW_FOLIAGE_LIGHT when it enters a crown (more where a sun fleck, `fleck` 0..1, comes
// through), and `unknown` when it leaves the image or passes behind the eye first. Occluders
// are only counted once the march has climbed `lift` metres above its start (see STEP_LIFT):
// a march that started higher instead moved the shadows of crowns towards their trees by the
// lift over the tangent of the sun's height, 9 metres for a 1.25 m lift under an 8-degree sun.
fn shadow_march(start: vec3<f32>, jitter: f32, unknown: f32, fleck: f32, lift: f32) -> f32 {
    let sun = frame.sun_direction.xyz;
    let rise = dot(sun, frame.up.xyz);
    let size = frame.viewport.xy;
    // View depths in metres: clip w of the projection.
    var last_depth = (frame.render_to_clip * vec4<f32>(start, 1.0)).w;
    for (var i = 1u; i <= SHADOW_STEPS; i += 1u) {
        let along = (f32(i) + jitter) / f32(SHADOW_STEPS);
        let travelled = SHADOW_DISTANCE * along * along;
        let point = start + sun * travelled;
        let clip = frame.render_to_clip * vec4<f32>(point, 1.0);
        if clip.w <= frame.light.w {
            return unknown;
        }
        let ndc = clip.xyz / clip.w;
        let screen = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * size;
        if any(screen < vec2<f32>(0.0)) || any(screen >= size) {
            return unknown;
        }
        let texel = vec2<i32>(screen);
        let scene = textureLoad(depth_texture, texel, 0);
        // Reversed Z: a larger depth is nearer.
        if scene > ndc.z && travelled * rise >= lift {
            let behind = clip.w - frame.light.w / scene;
            var thickness = max(
                SHADOW_THICKNESS + SHADOW_THICKNESS_PER_METRE * clip.w,
                abs(clip.w - last_depth),
            );
            let leaves = textureLoad(material_texture, texel, 0).z > 0.9;
            if leaves {
                thickness = max(thickness, SHADOW_FOLIAGE_THICKNESS);
            }
            if behind < thickness {
                let through = mix(SHADOW_FOLIAGE_LIGHT, SHADOW_FOLIAGE_LIGHT_DUSK, low_sun());
                return select(0.0, mix(through, 1.0, fleck), leaves);
            }
        }
        last_depth = clip.w;
    }
    return 1.0;
}

// The share of the sun that reaches the point `position` with `normal`: 1 in the sun, 0 in
// shadow, a half on the soft edge of two marches; `open` where the marches cannot tell
// ([`sun_openness`]); `fleck` (0..1) of a sun fleck through leaves ([`sun_fleck`]); occluders
// count only above `lift` metres over the point ([`shadow_march`]).
fn sun_visibility(
    position: vec3<f32>,
    normal: vec3<f32>,
    pixel: vec2<f32>,
    open: f32,
    fleck: f32,
    lift: f32,
) -> f32 {
    // Off the surface by a little more than the depth error of a far point.
    let start = position + normal * (0.02 + 0.001 * length(position));
    let unknown = mix(open, 1.0, fleck);
    if !temporal() {
        return shadow_march(start, 0.0, unknown, fleck, lift);
    }
    let jitter = interleaved_gradient_noise(pixel) - 0.5;
    return 0.5 * (shadow_march(start, jitter, unknown, fleck, lift)
        + shadow_march(start, jitter + 0.5, unknown, fleck, lift));
}

// The share of the sun that reaches a place whose openness to the sky (G-buffer) is
// `openness`, as far as the canopy of the ground map tells: the canopy is taken back from the
// openness (CANOPY_SHADE), and the sun keeps 1 - SUN_CANOPY_SHADE of itself under a closed one.
fn sun_openness(openness: f32) -> f32 {
    let canopy = clamp((1.0 - openness) / CANOPY_SHADE, 0.0, 1.0);
    return 1.0 - SUN_CANOPY_SHADE * canopy;
}

// The sun fleck (0..1) at the render-space point `position` under a canopy whose openness to
// the sky (G-buffer) is `openness` (see FLECK_PERIOD); 0 in the open.
fn sun_fleck(position: vec3<f32>, openness: f32) -> f32 {
    let canopy = clamp((1.0 - openness) / CANOPY_SHADE, 0.0, 1.0);
    if canopy <= 0.0 {
        return 0.0;
    }
    let sun = frame.sun_direction.xyz;
    let rise = max(dot(sun, frame.up.xyz), 0.2);
    let gap = grid_xz(position + sun * (FLECK_HEIGHT / rise)) * (1.0 / FLECK_PERIOD);
    let light = smoothstep(FLECK_SHARE.x, FLECK_SHARE.y, value_noise(gap + vec2<f32>(5.9, 77.3)));
    return FLECK_LIGHT * canopy * light * (1.0 - low_sun());
}

// How open the sky above the leaf at the render-space point `position` is within its crown,
// 0..1: the share of CROWN_STEPS points CROWN_STEP, 2 CROWN_STEP, ... metres straight above it
// whose pixel does not show leaves within CROWN_DEPTH metres of the point's depth (the same
// crown rising above it on screen). 1 at the top of a crown and beside the image.
fn crown_openness(position: vec3<f32>) -> f32 {
    let up = frame.up.xyz;
    let size = frame.viewport.xy;
    var open = 0.0;
    for (var i = 1u; i <= CROWN_STEPS; i += 1u) {
        let point = position + up * (CROWN_STEP * f32(i));
        let clip = frame.render_to_clip * vec4<f32>(point, 1.0);
        if clip.w <= frame.light.w {
            open += 1.0;
            continue;
        }
        let ndc = clip.xy / clip.w;
        let screen = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * size;
        if any(screen < vec2<f32>(0.0)) || any(screen >= size) {
            open += 1.0;
            continue;
        }
        let texel = vec2<i32>(screen);
        let scene = textureLoad(depth_texture, texel, 0);
        let near_crown = scene > 0.0 && abs(frame.light.w / scene - clip.w) < CROWN_DEPTH;
        let leaves = textureLoad(material_texture, texel, 0).z > 0.9;
        open += select(1.0, 0.0, near_crown && leaves);
    }
    return open / f32(CROWN_STEPS);
}

// Whether the point at `pixel`, `view_depth` metres away, is seen through a gap in a crown
// (w 1, else 0): at least ENCLOSED_TAPS of the eight pixels ENCLOSED_RING_METRES away show
// leaves a little nearer (trunks and branches inside a crown; a bare trunk under a crown has
// leaves above it only); rgb: the mean albedo of those leaves.
fn behind_leaves(pixel: vec2<i32>, view_depth: f32) -> vec4<f32> {
    let last = vec2<i32>(frame.viewport.xy) - vec2<i32>(1);
    let ring_px = ENCLOSED_RING_METRES * frame.raster.z / max(view_depth, 1e-3);
    let r = i32(round(clamp(ring_px, ENCLOSED_RING.x, ENCLOSED_RING.y)));
    let d = (2 * r) / 3;
    var ring = array<vec2<i32>, 8>(
        vec2<i32>(r, 0), vec2<i32>(d, d), vec2<i32>(0, r), vec2<i32>(-d, d),
        vec2<i32>(-r, 0), vec2<i32>(-d, -d), vec2<i32>(0, -r), vec2<i32>(d, -d),
    );
    var leaves = 0u;
    var albedo = vec3<f32>(0.0);
    for (var k = 0u; k < 8u; k += 1u) {
        let tap = clamp(pixel + ring[k], vec2<i32>(0), last);
        let tap_depth = textureLoad(depth_texture, tap, 0);
        if tap_depth <= 0.0 {
            continue;
        }
        let nearer = view_depth - frame.light.w / tap_depth;
        if nearer > ENCLOSED_NEAREST && nearer < ENCLOSED_FARTHEST
            && textureLoad(material_texture, tap, 0).z > 0.9 {
            leaves += 1u;
            albedo += textureLoad(albedo_texture, tap, 0).rgb;
        }
    }
    let enclosed = leaves >= ENCLOSED_TAPS;
    return vec4<f32>(albedo / f32(max(leaves, 1u)), select(0.0, 1.0, enclosed));
}

// Grid x and z (m) of the render-space point `position`, for the patterns of the land: the map
// lies in the x-z plane of the camera's frame, its corner at frame.ground_view.xy in render
// space and at frame.ground_map.xy in the grid.
fn grid_xz(position: vec3<f32>) -> vec2<f32> {
    return position.xz - frame.ground_view.xy + frame.ground_map.xy;
}

// The land of the ground map under the grid point `grid` (voxel/land.wgsl); weight 0 outside
// the map.
fn land_under(grid: vec2<f32>) -> Land {
    let uv = (grid - frame.ground_map.xy) * frame.ground_map.z;
    let land = land_from_texel(textureSampleLevel(ground_map, ground_sampler, uv, 0.0));
    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    return Land(land.dryness, land.wood, land.alpine, select(0.0, land.weight, inside));
}

// The relief of the ground map at the render-space point `position`: the smoothed unit normal
// of the land (render space; the map lies in the frame's x-z plane), how far the place lies
// above (positive) or below (negative) its surroundings in metres, and the relief's weight
// (0 where the map holds none).
struct Relief {
    normal: vec3<f32>,
    cavity: f32,
    weight: f32,
}

fn relief_at(position: vec3<f32>) -> Relief {
    if frame.ground_view.z < 0.5 {
        return Relief(frame.up.xyz, 0.0, 0.0);
    }
    let uv = (position.xz - frame.ground_view.xy) * frame.ground_map.z;
    let texel = textureSampleLevel(relief_map, ground_sampler, uv, 0.0);
    // The sampler clamps to the edge: outside the map nothing is known.
    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    let x = (texel.r * 255.0 - 128.0) / 127.0;
    let z = (texel.g * 255.0 - 128.0) / 127.0;
    let normal = normalize(vec3<f32>(x, sqrt(max(1.0 - x * x - z * z, 0.0)), z));
    let cavity = (texel.b * 255.0 - 128.0) / 127.0 * RELIEF_CAVITY_METRES;
    return Relief(normal, cavity, select(0.0, texel.a, inside));
}

// The share of the light that the fog takes away over `distance` metres to the render-space
// point `position`: exponential height fog (density frame.light.z at the reference level,
// thinning with frame.atmosphere.x per metre of height; the camera at frame.atmosphere.y),
// integrated along the ray, and at the end of the world the fade into the sky
// (frame.atmosphere.zw).
fn fog_amount(position: vec3<f32>, distance: f32) -> f32 {
    let density = frame.light.z;
    let falloff = frame.atmosphere.x;
    var optical = density * distance;
    if falloff > 0.0 {
        let base = exp(-falloff * frame.atmosphere.y);
        let rise = falloff * dot(position, frame.up.xyz);
        // The mean of e^(-falloff * height) along the ray, relative to the camera's height.
        var shape = 1.0 - 0.5 * rise;
        if abs(rise) > 1e-3 {
            shape = (1.0 - exp(-rise)) / rise;
        }
        optical *= base * shape;
    }
    let fog = 1.0 - exp(-optical);
    return max(fog, world_edge(distance));
}

// How far a point `distance` metres away has faded into the sky at the end of the world, 0..1:
// 0 up to frame.atmosphere.z metres, 1 from frame.atmosphere.w on (0 everywhere without a
// fade). The fade runs evenly in the inverse of the distance, which is how the depression
// angle of flat land below the horizon changes, so that it spreads over the rows of the image
// next to the horizon instead of drawing a line where the land meets the sky.
fn world_edge(distance: f32) -> f32 {
    let fade = frame.atmosphere.zw;
    if fade.y <= fade.x || fade.x <= 0.0 {
        return 0.0;
    }
    let near = (fade.y / max(distance, 1e-3) - 1.0) / (fade.y / fade.x - 1.0);
    return 1.0 - smoothstep(0.0, 1.0, near);
}

@fragment
fn fs_lighting(v: FullscreenVertex) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(v.position.xy);
    let depth = textureLoad(depth_texture, pixel, 0);
    let ndc = pixel_ndc(v.position.xy);
    if depth <= 0.0 {
        return vec4<f32>(cloudy_sky(normalize(unproject(ndc, 1.0)), true), 1.0);
    }
    var albedo = textureLoad(albedo_texture, pixel, 0).rgb;
    let packed = textureLoad(normal_texture, pixel, 0);
    let material = textureLoad(material_texture, pixel, 0);
    let normal = octahedral_decode(packed.xy);
    let roughness = packed.z;
    // Natural ground: grass, soil, sand, rock, snow (the G-buffer's terrain bit).
    let terrain = packed.w < 0.5;
    let metallic = material.x;
    let emissive = material.y / max(1.0 - material.y, 1e-3);
    // Leaves (1) and grass (0.6) let light through: their diffuse light wraps around them.
    let translucency = material.z;
    // Alpha 0 where the inside of a canopy shows through a gap in the leaves in front of it
    // (the G-buffer pass writes the back faces of foliage that way); otherwise the openness
    // of the place to the sky, 1 in the open and less under a closed canopy.
    let foliage_inside = material.w < 0.25;
    let openness = select(material.w, 1.0, foliage_inside);
    let leaves = translucency > 0.9;

    let position = unproject(ndc, depth);
    let distance = length(position);
    let to_eye = -position / max(distance, 1e-6);
    let up = frame.up.xyz;
    let sun = frame.sun_direction.xyz;
    // Wood and ground seen through a gap in a crown are inside it as well; their colour turns
    // towards the leaves around them.
    let view_depth = frame.light.w / depth;
    var enclosed = false;
    if !foliage_inside && !leaves && view_depth < ENCLOSED_RANGE {
        let around = behind_leaves(pixel, view_depth);
        enclosed = around.w > 0.5;
        if enclosed {
            albedo = mix(albedo, around.rgb, ENCLOSED_LEAF_ALBEDO);
        }
    }
    let inside = select(0.0, 1.0, foliage_inside || enclosed);
    // Far steps (see STEP_NEAR): 0 near the eye, on tops and on everything but natural ground.
    let grass = abs(translucency - 0.6) < 0.1;
    let ground = grass || terrain;
    // Metres per pixel on the surface: the distance over the focal length across the view,
    // stretched by the grazing angle along it.
    let across = distance / frame.raster.z;
    let facing = max(abs(dot(normal, to_eye)), 0.15);
    let footprint = across / facing;
    // The finer patterns of the land on the albedo (voxel/land.wgsl): the grain of meadows, the
    // drifts of bare ground and of snow, the weathering of high rock; and the wind crust of
    // snow on its shading normal.
    var snow = 0.0;
    var crust = vec2<f32>(0.0);
    if ground && !leaves {
        let grid = grid_xz(position);
        let land = land_under(grid);
        if land.weight > 0.0 {
            if grass {
                albedo *= meadow_grain(grid, distance, footprint, land.weight);
            } else {
                albedo = weathered_rock(albedo * ground_drift(grid, land.weight), land);
                snow = smoothstep(SNOW_ALBEDO.x, SNOW_ALBEDO.y, luminance(albedo)) * land.weight;
                if snow > 0.0 {
                    albedo *= mix(vec3<f32>(1.0), snow_drift(grid, 1.0), snow);
                    crust = sastrugi_tilt(grid, distance, across * inverseSqrt(facing)) * snow;
                }
            }
        }
    }
    let step_near = select(STEP_NEAR_BARE, STEP_NEAR, grass);
    let far_ground = select(0.0, smoothstep(step_near, STEP_FAR, distance), ground);
    let far_step = far_ground * (1.0 - abs(dot(normal, up)));
    // The shading normal of natural ground: with the relief of the ground map the land's
    // smoothed normal from RELIEF_NEAR on; without it the far steps tilt towards up.
    var shading = normalize(mix(normal, up, STEP_TILT * far_step));
    var riser_cap = smoothstep(0.0, 0.3, far_step);
    var relief = Relief(up, 0.0, 0.0);
    // How much of STEP_LIFT the sun's march of natural ground starts higher.
    var lift = far_ground;
    if ground {
        relief = relief_at(position);
        if relief.weight > 0.0 {
            let smooth_range = RELIEF_SMOOTH_ALBEDO;
            let bright = smoothstep(smooth_range.x, smooth_range.y, luminance(albedo));
            let near = select(mix(RELIEF_NEAR_BARE, RELIEF_NEAR_BRIGHT, bright), RELIEF_NEAR, grass);
            let far = select(RELIEF_FAR_BARE, RELIEF_FAR, grass);
            let ramp = smoothstep(near, far, distance);
            // Bright bare ground keeps the faces of steps that are large on screen.
            let step_px = frame.raster.z / max(distance, 1e-3);
            let small = 1.0 - smoothstep(RELIEF_STEP_PX.x, RELIEF_STEP_PX.y, step_px);
            let bright_most = mix(RELIEF_MAX_BIG_STEP, RELIEF_MAX, small);
            let most = select(mix(RELIEF_MAX_BARE, bright_most, bright), RELIEF_MAX, grass);
            let smoothed = normalize(mix(normal, relief.normal, most * ramp));
            shading = normalize(mix(shading, smoothed, relief.weight));
            riser_cap *= 1.0 - relief.weight;
            lift = max(lift, relief.weight * ramp);
            // Hollows of a snowfield are a little darker and cooler, its crests brighter.
            if snow > 0.0 {
                let fade = snow * relief.weight
                    * smoothstep(RELIEF_CAVITY_NEAR, RELIEF_CAVITY_FAR, distance);
                let depth_cue = clamp(relief.cavity / RELIEF_CAVITY_METRES * 3.0, -1.0, 1.0);
                let cue = select(
                    vec3<f32>(1.0 + SNOW_CREST * depth_cue),
                    mix(vec3<f32>(1.0), SNOW_HOLLOW, -depth_cue),
                    depth_cue < 0.0,
                );
                albedo *= mix(vec3<f32>(1.0), cue, fade);
            }
        }
    }
    if snow > 0.0 {
        shading = normalize(shading + vec3<f32>(crust.x, 0.0, crust.y));
    }
    let n_dot_l = dot(shading, sun);
    let wrap = select(0.4 * translucency, mix(GRASS_WRAP, GRASS_WRAP_DUSK, low_sun()), grass);
    var lit = clamp((n_dot_l + wrap) / (1.0 + wrap), 0.0, 1.0);
    // A far step facing the sun gets no more light than the tread above it.
    let tread = clamp((dot(up, sun) + wrap) / (1.0 + wrap), 0.0, 1.0);
    lit = mix(lit, min(lit, STEP_RISER_MAX * tread), riser_cap);
    // Leaves seen against a low sun pass its light on towards the eye (the forward lobe).
    let backlight = select(
        0.0,
        pow(max(dot(-to_eye, sun), 0.0), LEAF_LOBE),
        leaves && dot(sun, up) > -0.05,
    );
    var shadow = 0.0;
    if (lit > 0.0 && inside < 1.0) || backlight > 0.01 {
        shadow = sun_visibility(
            position,
            normal,
            v.position.xy,
            sun_openness(openness),
            sun_fleck(position, openness),
            STEP_LIFT * lift,
        );
    }
    // Through the rim of a crown the light comes in full, through its body (the march finds
    // leaves) in part; from the inside of a crown, through one layer of leaves.
    let through = mix(LEAF_THROUGH_CROWN, 1.0, select(shadow, 0.5, foliage_inside));
    let transmitted = frame.sun_color.rgb * albedo
        * (LEAF_TRANSMISSION / PI * backlight * through * openness);
    // The sun reaches the inside of a crown only through the leaves, and the sky only in part;
    // wood inside a crown is shaded by the leaves around it as well.
    shadow = mix(shadow, select(CANOPY_SUN, ENCLOSED_SUN, enclosed), inside);
    var canopy = mix(1.0, CANOPY_AMBIENT, inside) * select(1.0, ENCLOSED_AMBIENT, enclosed)
        * openness;
    // A crown is lit from above (see CROWN_SKY_MIN): the leaves under the rest of their crown
    // keep less of the sky and of the sun, those that look down less of the sky again.
    if leaves && !foliage_inside {
        let open = crown_openness(position + normal * 0.05);
        canopy *= mix(CROWN_SKY_MIN, 1.0, open)
            * mix(1.0, CROWN_UNDERSIDE, max(-dot(normal, up), 0.0));
        shadow *= mix(CROWN_SUN_MIN, 1.0, open);
    }

    // Glossy surfaces (water, ice) mirror the sky, rough ones do not: the gloss falls from 1
    // at roughness 0 to none at 0.5, so leaves, grass, sand and bark reflect no sky (seen at a
    // grazing angle they would otherwise turn into grey-blue panes). Fresnel's rise towards
    // grazing angles is capped by the roughness, and nothing mirrors what lies below the
    // horizon.
    let n_dot_v = max(dot(normal, to_eye), 1e-4);
    let gloss = select(
        pow(clamp((0.5 - roughness) / 0.5, 0.0, 1.0), 2.0),
        0.0,
        translucency > 0.0,
    );
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let f_max = max(vec3<f32>(1.0 - roughness), f0);
    let fresnel = f0 + (f_max - f0) * pow(1.0 - n_dot_v, 5.0);
    let reflected = reflect(-to_eye, normal);
    let upward = clamp(1.0 + 3.0 * dot(reflected, up), 0.0, 1.0);
    let mirror = fresnel * gloss;

    // Lambert plus normalised Blinn-Phong with Schlick's F0 for rough surfaces; on glossy
    // ones the sun is a small, sharp glint: the disc itself in the mirror direction. The lobe
    // takes the shading normal like the diffuse light: with the faces' normals the broad lobe
    // of rough grass lit the risers facing the sun a tenth more than the treads, a pale dash
    // on every step of a far hillside (beauty review E2, round 6).
    let halfway = normalize(sun + to_eye);
    let shininess = exp2(11.0 * (1.0 - roughness) + 1.0);
    let lobe = pow(max(dot(shading, halfway), 0.0), shininess) * (shininess + 8.0) / (8.0 * PI);
    let diffuse = albedo * (1.0 - metallic) / PI;
    // What a glossy surface mirrors is not scattered diffusely (Fresnel). The diffuse light of
    // water comes from the sun scattered inside it, below the surface, so the shadow of a bank
    // lies on it faint and soft (GLOSSY_SHADOW_FLOOR): the screen-space shadows of a beach's
    // terraces cut the water of a dusk scene into lit and unlit wedges with straight edges
    // (beauty review E2, round 6).
    let kept = vec3<f32>(1.0) - mirror;
    let scattered = mix(shadow, 1.0, GLOSSY_SHADOW_FLOOR * gloss);
    let specular = f0 * lobe * (1.0 - gloss) * max(n_dot_l, 0.0);
    let direct = frame.sun_color.rgb * (diffuse * kept * (lit * scattered) + specular * shadow);
    // The sun and the core of its glow in a mirror where the sun reaches the surface; the broad
    // glow around it belongs to the sky that the mirror shows anyway. Shadowed with the rest,
    // the glow drew a bright wedge along the border of the image on water in the shade of a
    // dusk scene, where the shadow march leaves the image and the sun counts as unhidden
    // (beauty review E2, round 6).
    let glint = sun_core(reflected) * mirror * (shadow * upward);

    // Ambient: the sky's light from above and the sun's bounce off the ground from below,
    // obscured in creases and corners and under a canopy. The sky's light (frame.sky_light) is
    // mostly its brightness by day: a blue fill would turn every shadow cyan; at dusk it keeps
    // more of the sky's colour, so that shade turns cool against the warm sun. A wall sees the
    // bright band of sky above the horizon as well as the zenith, so it keeps WALL_SKY of the
    // sky light of a roof (not the half a uniform sky would give it) and half the bounce; a
    // face turned down gets all the bounce. Terrace risers in the shade therefore stay at about
    // a third of the light of a sunlit top instead of turning into ink lines.
    //
    // Under a low sun the zenith darkens while the band of sky at the horizon stays bright: a
    // face that does not look up then sees mostly that band in the compass direction it faces
    // (the glow below the sun, or the rose of the earth's shadow on the other side), so its
    // sky light turns towards that colour (desaturated like the day's, SIDE_SKY_SATURATION),
    // and walls in the shade of a dusk scene stay readable instead of sinking into black.
    let facing_up = dot(shading, up);
    let sky_light = frame.sky_light.rgb;
    var obscurance = ambient_obscurance(pixel, depth, position, normal);
    if terrain {
        // Farther out the floor rises further (the relief's cavity darkens the gullies there).
        let floor = mix(
            STEP_AO_FLOOR,
            STEP_AO_FLOOR_FAR,
            smoothstep(STEP_AO_FAR, STEP_AO_FLOOR_FAR_FROM, distance),
        );
        obscurance = max(obscurance, floor * smoothstep(STEP_AO_NEAR, STEP_AO_FAR, distance));
    }
    // Gullies and hollows of the relief keep less of the sky's light, crests a little more.
    if relief.weight > 0.0 {
        let cue = clamp(
            1.0 + RELIEF_CAVITY_GAIN * relief.cavity,
            RELIEF_CAVITY_RANGE.x,
            RELIEF_CAVITY_RANGE.y,
        );
        let fade = relief.weight * smoothstep(RELIEF_CAVITY_NEAR, RELIEF_CAVITY_FAR, distance);
        obscurance *= mix(1.0, cue, fade);
    }
    let level = shading - up * facing_up;
    let side = length(level);
    var side_light = sky_light;
    let low = low_sun();
    if low > 0.0 && side > 1e-3 {
        let band = horizon_color(level / side);
        let band_light = mix(vec3<f32>(luminance(band)), band, SIDE_SKY_SATURATION);
        side_light = mix(sky_light, band_light, low);
    }
    let up_share = clamp(facing_up, 0.0, 1.0);
    let wall_share = WALL_SKY + (1.0 - WALL_SKY) * min(facing_up, 0.0);
    let sky_term = mix(side_light * wall_share, sky_light, up_share);
    var hemispheres = sky_term + frame.ground.rgb * (0.5 - 0.5 * facing_up);
    // By day the sides of natural ground keep at most SIDE_AMBIENT_CAP of the sky light of its
    // tops (see the constant); not under a low sun, whose band of sky lights them.
    if terrain && low < 1.0 {
        let side_weight = (1.0 - abs(facing_up)) * (1.0 - low);
        let limit = SIDE_AMBIENT_CAP * luminance(sky_light);
        let capped = hemispheres * min(1.0, limit / max(luminance(hemispheres), 1e-6));
        hemispheres = mix(hemispheres, capped, side_weight);
    }
    let ambient = hemispheres * (frame.light.y * obscurance * canopy);
    // The sky a glossy surface mirrors is not obscured by the screen-space obscurance: water
    // along a shore or the border of the image took on its patches (beauty review E2, round 6).
    let mirrored = (cloudy_sky(reflected, false) + sun_halo(reflected) * sky_gain()) * mirror
        * upward;
    var color = direct + transmitted + kept * albedo * (1.0 - 0.5 * metallic) * ambient
        + mirrored + glint + albedo * emissive;

    color = mix(color, fog_color(-to_eye, distance), fog_amount(position, distance));
    return vec4<f32>(color, 1.0);
}
