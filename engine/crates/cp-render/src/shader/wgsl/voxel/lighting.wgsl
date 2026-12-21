// The lighting pass of E2 (contract §5.3, §7): the sun as a directional light with screen-space
// shadows, hemispheric sky ambient with screen-space ambient obscurance, natural ground shaded
// with the relief of the ground map from a distance, light through leaves against a low sun,
// a sky reflection on glossy surfaces, height fog and a gradient sky with a layer of clouds,
// written to the HDR target (Rgba16Float, scene-linear Rec.709). Everything happens in
// camera-relative render space.

#include "voxel/common.wgsl"
#include "voxel/ambient_sample.wgsl"
#include "voxel/land.wgsl"
#include "common/noise.wgsl"
#include "common/octahedral.wgsl"
#include "common/fullscreen.wgsl"
#include "common/debug_view.wgsl"
#include "universe/light.wgsl"
#include "atmosphere/clouds.wgsl"
#include "atmosphere/lookup.wgsl"
#include "sky/solar_face.wgsl"
#include "voxel/sea_e5.wgsl"

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var albedo_texture: texture_2d<f32>;
@group(0) @binding(2) var normal_texture: texture_2d<f32>;
@group(0) @binding(3) var material_texture: texture_2d<f32>;
@group(0) @binding(4) var depth_texture: texture_depth_2d;
// The ground map (cp_render::voxel::GroundMap, layer 0), its relief and their sampler, from the
// texture group of the G-buffer pass. With face ground maps (frame.mode.w = 1) the pass draws
// no patterns of the land and no relief: it cannot tell the face of a pixel.
@group(1) @binding(2) var ground_map: texture_2d_array<f32>;
@group(1) @binding(3) var ground_sampler: sampler;
@group(1) @binding(4) var relief_map: texture_2d_array<f32>;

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
// Leaves of a cube body turn from crown shading to canopy shading between these metres per
// pixel across the view (about 330 to 750 m away at 1080p). The crown heuristics are made for
// cells of 1 m: on the 4 to 16 m leaf blocks of the coarse levels every probe of
// crown_openness lands on the block itself and the sun's march finds the block as leaves, so a
// far forest got a third to a fifth of the light of the meadow beside it and read as slate
// plates (beauty review E3, round 5). A far canopy is lit like far ground: mostly open, its
// sides tilted towards up, no screen-space creases, and occluders of the sun only count above
// COARSE_LIFT_PIXELS pixels' worth of metres.
const FAR_LEAF: vec2<f32> = vec2<f32>(0.35, 0.8);
// The openness of a far canopy within its crowns (see crown_openness): the mean of a near
// crown seen from above, so that a forest keeps its tone from near to far.
const FAR_LEAF_OPEN: f32 = 0.7;
// How much of the sun's diffuse light a fully glossy surface (water) keeps in a screen-space
// shadow (see the direct light in fs_lighting).
const GLOSSY_SHADOW_FLOOR: f32 = 0.75;

struct LightingVertex {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) face_axis: vec4f,
    @location(1) @interpolate(flat) face_curve: vec4f,
}
struct UniverseLightingVertex {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) face_axis: vec4f,
    @location(1) @interpolate(flat) face_curve: vec4f,
    // E4: the stellar faces' solid-angle integral of mirror_sun_core seen from the
    // camera, the squared distance it holds for (stellar half edges), 1 when valid.
    @location(2) @interpolate(flat) mirror: vec4f,
}
// The standalone probes can exercise both modes with a single pipeline. A
// renderer pipeline fixes the mode so FXC can drop the unused branches.
fn universe_active() -> bool {
    if lighting_mode == 3u { return universe.header.x != 0u; }
    return lighting_mode != 0u;
}
@vertex
fn vs_fullscreen(@builtin(vertex_index) vertex: u32) -> LightingVertex {
    var face: NearFace;
    if universe_active() { face = universe_near_face(); }
    return LightingVertex(fullscreen_position(vertex), face.axis, face.curve);
}
@vertex
fn vs_universe(@builtin(vertex_index) vertex: u32) -> UniverseLightingVertex {
    let face = universe_near_face();
    return UniverseLightingVertex(fullscreen_position(vertex), face.axis, face.curve, mirror_reference());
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
    if cube_body() {
        // On a cube there is no ground below the horizon past an edge, only more air: the
        // horizon band goes on, with the tint of the fog (fog_color), so that fogged land and
        // the air behind its silhouette meet in one colour, and a little darker towards the
        // nadir (beauty review E3, round 1: the ground colour drew a khaki wall behind every
        // edge and corner).
        let tint = mix(vec3<f32>(1.0), FOG_TINT, smoothstep(0.0, 0.03, -height));
        color *= tint;
        // Below the first two degrees the gradient of the sky goes on towards a deeper blue,
        // as it does above the band: the band alone drew one flat milk wall behind every edge
        // and corner, two thirds of an image from 1 km above a corner (beauty review E3,
        // round 3). The band next to the horizon stays, so that fogged land and the air
        // behind its silhouette still meet in one colour.
        let below = 1.0 - exp(-max(-height - 0.03, 0.0) / SKY_BELOW_BAND);
        color = mix(color, frame.sky_zenith.rgb * (rayleigh * SKY_BELOW_ZENITH), SKY_BELOW_SHARE * below);
    } else {
        let below = clamp(-height * 3.0, 0.0, 1.0);
        color = mix(color, frame.ground.rgb * 0.6 + horizon * 0.25, below);
    }
    // Above the atmosphere the sky fades to black; the sun disc stays.
    color *= air();
    if with_sun {
        color += sun_light(direction);
    }
    return color;
}

// The sky of a cube body below the horizon (see sky): the sine of the depression over which
// it turns towards the zenith's colour, how much of the zenith's brightness that colour has,
// and how far it turns.
// (Beauty review E3, round 5: with a band of 0.25 and a share of 0.55 the air behind an edge or
// a corner was still a pale lavender wall; ten degrees below the horizon the sky is now about
// two thirds of the way to the zenith's blue.)
const SKY_BELOW_BAND: f32 = 0.12;
const SKY_BELOW_ZENITH: f32 = 0.75;
const SKY_BELOW_SHARE: f32 = 0.85;
// On a cube body the fog takes the sky's own colour in its direction from these sines of the
// depression on (see fog_color).
const FOG_BELOW: vec2<f32> = vec2<f32>(0.03, 0.06);
// The fog hides at most this share of a place on another face of a cube body than the
// camera's (until E5's atmosphere colours the long ways through the air): the faces beyond an
// edge or a corner were silhouettes of one pale colour (beauty review E3, round 5). The limit
// sets in between these cosines of the angle between the place's up and the camera's.
const FOG_OTHER_FACE_MAX: f32 = 0.65;
const FOG_OTHER_FACE: vec2<f32> = vec2<f32>(0.5, 0.9);

// The tint of the fog against the sky at the horizon: a little bluer.
const FOG_TINT: vec3<f32> = vec3<f32>(0.94, 0.98, 1.04);

// Whether the camera's frame is the body frame of a cube body (frame.body,
// VoxelRenderer::set_cube_body): heights are then cube altitudes.
fn cube_body() -> bool {
    return frame.body.w > 0.0;
}

// The cube altitude above the sea (m) of the render-space point `position` on a cube body:
// the largest coordinate of its body position less the sea level's distance from the centre.
fn cube_altitude(position: vec3<f32>) -> f32 {
    let q = abs(frame.body.xyz + position);
    return max(q.x, max(q.y, q.z)) - frame.body.w;
}

// The cube normal (the up direction of the owner face) at the render-space point `position`.
fn cube_up(position: vec3<f32>) -> vec3<f32> {
    let q = frame.body.xyz + position;
    let a = abs(q);
    if a.x >= a.y && a.x >= a.z {
        return vec3<f32>(sign(q.x), 0.0, 0.0);
    }
    if a.y >= a.z {
        return vec3<f32>(0.0, sign(q.y), 0.0);
    }
    return vec3<f32>(0.0, 0.0, sign(q.z));
}

// Occluders of the sun count for a wall quad of a streamed chunk only this many pixels'
// worth of metres above it.
const WALL_LIFT_PIXELS: f32 = 16.0;
// The body colour of the sea of a cube body against the water material's.
const SEA_BODY: vec3<f32> = vec3<f32>(0.55, 0.68, 0.78);
// Number of pieces of a ray over which CUBE_AIR integrates the air of a cube body.
const CUBE_AIR_STEPS: u32 = 4u;
// No point counts as lower than this below the sea (m): the sea floor is not in denser air.
const CUBE_AIR_FLOOR: f32 = -64.0;

// The integral of e^(-falloff * altitude) along the ray from the camera to the render-space
// point `position`, `distance` metres away, on a cube body (metres of air at sea-level
// density): the cube altitude is taken at the ends of CUBE_AIR_STEPS equal pieces and runs
// evenly inside each (exact above one face, where it equals the plane's formula; across an
// edge the altitude is a convex function of the way, which the pieces follow).
fn cube_air(position: vec3<f32>, distance: f32, falloff: f32) -> f32 {
    var a = falloff * max(cube_altitude(vec3<f32>(0.0)), CUBE_AIR_FLOOR);
    var sum = 0.0;
    for (var i = 1u; i <= CUBE_AIR_STEPS; i += 1u) {
        let t = f32(i) / f32(CUBE_AIR_STEPS);
        let b = falloff * max(cube_altitude(position * t), CUBE_AIR_FLOOR);
        let rise = b - a;
        // The mean of e^(-falloff * altitude) over the piece.
        var mean = exp(-a) * (1.0 - 0.5 * rise);
        if abs(rise) > 1e-3 {
            mean = (exp(-a) - exp(-b)) / rise;
        }
        sum += mean;
        a = b;
    }
    return distance * sum / f32(CUBE_AIR_STEPS);
}

// The up direction of the air around the body point `q` (body frame, any length): the owner
// face's normal over the inner part of a face, turning evenly into the neighbour's towards an
// edge (the eighth power of the coordinates' ratio: half and half on the edge's bisector).
// With the owner face alone ([`cube_up`]) the light of the thin air jumped where a ray's
// nearest point crossed the bisector between a lit and a shaded face: a seam down the limb
// glow above a corner seen from orbit (beauty review E3, round 2).
fn cube_up_smooth(q: vec3<f32>) -> vec3<f32> {
    let a = abs(q);
    let most = max(max(a.x, max(a.y, a.z)), 1e-6);
    let r = a / most;
    let r2 = r * r;
    let r4 = r2 * r2;
    return normalize(sign(q) * (r4 * r4));
}

// `v` turned by the rotation that takes the unit vector `from` to the unit vector `to` (about
// the axis at right angles to both; `v` itself when they agree or oppose each other).
fn turned(v: vec3<f32>, from_dir: vec3<f32>, to_dir: vec3<f32>) -> vec3<f32> {
    let axis = cross(from_dir, to_dir);
    let s = length(axis);
    if s < 1e-4 {
        return v;
    }
    let k = axis / s;
    let c = dot(from_dir, to_dir);
    return v * c + cross(k, v) * s + k * (dot(k, v) * (1.0 - c));
}

// Ripples of the sea of a cube body (an interim until E7's water): the tilt of the surface
// normal along the two axes of the face plane at the body point `q` (m), from two octaves of
// crossing wave trains around 7 m and 2.3 m long with slopes of 0.035 and 0.03. A train fades
// out where a pixel covers more than a quarter of its wavelength along it, or the camera
// travels that far per frame (see ripple_train).
// Without them the sea was a perfect mirror: every cloud stood razor-sharp in the water down
// to 20 degrees below the horizon (beauty review E3, round 2).
// The sea at a grazing view (see fs_lighting): how much of the ripples fades over SEA_GRAZING.
const SEA_GRAZING_CALM: f32 = 0.8;
// Mirrored clouds of a cube body's sea (see fs_lighting): the sine of the mirrored ray's
// elevation over its face between which they appear, and the cosine between the face's up
// and the camera's.
const MIRROR_CLOUD_RISE: vec2<f32> = vec2<f32>(0.05, 0.17);
const MIRROR_CLOUD_FACE: vec2<f32> = vec2<f32>(0.75, 0.9);
const RIPPLE_LENGTHS: vec2<f32> = vec2<f32>(7.0, 2.3);
const RIPPLE_SLOPES: vec2<f32> = vec2<f32>(0.035, 0.03);
// Wave trains per octave of ripple_tilt and the golden angle between their directions (radians).
const RIPPLE_TRAINS: u32 = 7u;
const RIPPLE_TURN: f32 = 2.39996323;

// The distance the camera moved since the last accumulated frame (m), 0 without temporal
// anti-aliasing.
fn camera_travel() -> f32 {
    return max(frame.anchor.w - 1.0, 0.0);
}

// One wave train of ripple_tilt: its tilt along its direction `d`, faded out where a pixel
// covers more than a quarter of its wavelength along `d`. A pixel is `across` metres wide
// across the view and `across / facing` metres long along it (`along`: the unit view
// direction in the plane), so a train that runs along a grazing view fades long before one
// that runs across it. With one footprint for all, the trains along the view aliased into an
// egg-carton lattice that crawled with the camera (beauty review E3, round 3).
// A train also fades where the camera travels more than a quarter of its wavelength per
// frame: the accumulated frames then no longer show the same waves and the image of the sea
// boiled (at 321 m/s the camera moves 5 m per frame, most of a 7 m wave; beauty review E3,
// round 4). What is left there is the glossy mirror.
fn ripple_train(
    p: vec2<f32>,
    d: vec2<f32>,
    wavelength: f32,
    phase: f32,
    across: f32,
    facing: f32,
    along: vec2<f32>,
) -> vec2<f32> {
    let footprint = across * mix(1.0, 1.0 / facing, abs(dot(d, along)));
    let keep = (1.0 - smoothstep(0.125 * wavelength, 0.25 * wavelength, footprint))
        * (1.0 - smoothstep(0.125 * wavelength, 0.25 * wavelength, camera_travel()));
    return d * (cos(6.2831853 / wavelength * dot(p, d) + phase) * keep);
}

// Seven wave trains per octave, their directions a golden angle apart, their lengths spread
// between 0.6 and 1.6 times the octave's and their phases unrelated; each carries 1/sqrt(7)
// of the octave's slope. Three equal trains per octave interfered into a hexagonal lattice
// that cut the mirrored clouds into a honeycomb of white and blue cells (beauty review E3,
// round 4).
fn ripple_tilt(p: vec2<f32>, across: f32, facing: f32, along: vec2<f32>) -> vec2<f32> {
    var tilt = vec2<f32>(0.0);
    for (var octave = 0u; octave < 2u; octave += 1u) {
        let wavelength = select(RIPPLE_LENGTHS.x, RIPPLE_LENGTHS.y, octave == 1u);
        let slope = select(RIPPLE_SLOPES.x, RIPPLE_SLOPES.y, octave == 1u);
        if across > 0.4 * wavelength || camera_travel() > 0.4 * wavelength {
            continue;
        }
        var wave = vec2<f32>(0.0);
        for (var train = 0u; train < RIPPLE_TRAINS; train += 1u) {
            let k = f32(train) + 0.37 * f32(octave);
            let angle = RIPPLE_TURN * k;
            let d = vec2<f32>(cos(angle), sin(angle));
            let stretch = 0.6 + fract(0.618034 * k + 0.25);
            let phase = 6.2831853 * fract(0.754878 * k + 0.31 * f32(octave));
            wave += ripple_train(p, d, wavelength * stretch, phase, across, facing, along);
        }
        tilt += wave * (slope * 0.37796447);
    }
    return tilt;
}


// The thin air of a cube body, which shows from high up and from orbit (an interim until E5's
// atmosphere; beauty review E3, round 1: from orbit the body was a saturated slab on black,
// with nothing between near and far): density at the sea (1/m), scale height (m), and the
// glow along the limb, which falls off over LIMB_SCALE metres from the body's hull.
const THIN_AIR_DENSITY: f32 = 1.2e-5;
const THIN_AIR_HEIGHT: f32 = 8000.0;
const LIMB_GLOW: f32 = 0.7;
const LIMB_SCALE: f32 = 1100.0;
// The share of the day side's light that the air above a face turned away from the sun keeps.
// With 0.3 the limb glowed all around the body like a lamp (beauty review E3, round 5).
const NIGHT_SIDE: f32 = 0.05;
// Steps of the search for the lowest point of a view ray above the hull (limb_glow).
const LIMB_STEPS: u32 = 20u;
// The clear sky at the horizon by day (cp-app's daylight model), the colour of the thin air
// seen from space.
const THIN_AIR_COLOR: vec3<f32> = vec3<f32>(0.50, 0.66, 0.98);

// How brightly the sun lights the air above the cube face whose up direction is `up`.
fn sun_side(up: vec3<f32>) -> f32 {
    let day = min(luminance(frame.sun_color.rgb) / 3.0, 1.0);
    return (NIGHT_SIDE + (1.0 - NIGHT_SIDE) * max(dot(up, frame.sun_direction.xyz), 0.0)) * day;
}

// `color` of the render-space point `position`, `distance` metres away in `direction`, seen
// through the thin air of a cube body: inside the atmosphere the haze has the fog's colour,
// from space the colour of the day's horizon on the sunlit side.
fn thin_air(color: vec3<f32>, position: vec3<f32>, direction: vec3<f32>, distance: f32) -> vec3<f32> {
    let optical = THIN_AIR_DENSITY * cube_air(position, distance, 1.0 / THIN_AIR_HEIGHT);
    let from_space = THIN_AIR_COLOR * sun_side(cube_up_smooth(frame.body.xyz + position)) * sky_gain();
    let haze = mix(from_space, fog_color(direction, distance), air());
    return mix(color, haze, 1.0 - exp(-optical));
}

// The glow of the air along the limb of a cube body in the view `direction`, for a pixel that
// shows no geometry: the lowest point of the ray decides, by its cube altitude (the largest
// coordinate less the half edge frame.body.w, the height the thin air is layered by), so the
// glow is as wide over a corner as over an edge. The altitude is a convex function of the way
// along the ray, so a ternary search finds its minimum. (The Euclidean distance of the ray's
// point nearest to the centre from the box drew a halo a hundred pixels wide over a corner and
// forty beside an edge; beauty review E3, round 5.) It fades in with the space factor; inside
// the atmosphere the sky's horizon band is the limb.
fn limb_glow(direction: vec3<f32>) -> vec3<f32> {
    if air() >= 1.0 {
        return vec3<f32>(0.0);
    }
    let eye = frame.body.xyz;
    var lo = 0.0;
    var hi = 2.0 * max(-dot(eye, direction), 0.0);
    for (var i = 0u; i < LIMB_STEPS; i += 1u) {
        let third = (hi - lo) / 3.0;
        let a = abs(eye + direction * (lo + third));
        let b = abs(eye + direction * (hi - third));
        if max(a.x, max(a.y, a.z)) < max(b.x, max(b.y, b.z)) {
            hi -= third;
        } else {
            lo += third;
        }
    }
    let nearest = eye + direction * (0.5 * (lo + hi));
    let q = abs(nearest);
    let outside = max(max(q.x, max(q.y, q.z)) - frame.body.w, 0.0);
    let glow = LIMB_GLOW * exp(-outside / LIMB_SCALE) * (1.0 - air());
    // The light of the air turns from face to face over a wider angle than cube_up_smooth's:
    // with its eighth power the glow over a lit face ended in a hard line above a corner.
    let ratio = q / max(max(q.x, max(q.y, q.z)), 1e-6);
    let soft_up = normalize(sign(nearest) * (ratio * ratio * ratio));
    return THIN_AIR_COLOR * (glow * sun_side(soft_up) * sky_gain());
}

// The gain of the sky's own brightness against the land's (Lighting::sky_gain): the sky, its
// clouds, the fog and the mirrored sky are scaled by it.
fn sky_gain() -> f32 {
    return frame.sky_light.w;
}

// What is left of the atmosphere's sky, horizon band, clouds and fog at the camera: 1 - the
// space factor of VoxelRenderer::set_space (until E5's atmosphere; docs/STREAMING.md §6.9).
fn air() -> f32 {
    return 1.0 - frame.sky_sunset.w;
}

// How low the sun stands, 0 from about 23 degrees up to 1 at the horizon: the light of dusk.
fn low_sun() -> f32 {
    return 1.0 - smoothstep(0.05, 0.4, dot(frame.sun_direction.xyz, frame.up.xyz));
}

// A meadow scatters light from either source through the same blades.
// For planetshine the wrap follows the reflector's local elevation. The
// observer's sun can be below the horizon even when the moon is overhead.
fn e5_grass_cosine(shading: vec3f, up: vec3f, light: vec3f, riser_cap: f32) -> f32 {
    let elevation = dot(up, light);
    let low = 1. - smoothstep(0.05, 0.4, elevation);
    let wrap = mix(GRASS_WRAP, GRASS_WRAP_DUSK, low);
    let face = saturate((dot(shading, light) + wrap) / (1. + wrap));
    let tread = saturate((elevation + wrap) / (1. + wrap));
    return mix(face, min(face, STEP_RISER_MAX * tread), riser_cap);
}

// At normal incidence the cosine-weighted mean of the transmitted
// power lobe is 2/(n+2). A rough leaf redistributes that part of its
// forward lobe into diffuse backlighting, preserving normal-incidence
// energy and leaving front lighting and opaque surfaces alone.
fn e5_leaf_transmission(forward: f32, cosine: f32, roughness: f32) -> f32 {
    let back = saturate(-cosine);
    let diffuse = 2. * back / (LEAF_LOBE + 2.);
    return mix(forward, diffuse, back * roughness);
}

// First diffuse return from an obstructed upper hemisphere. Use local
// reflectance as the estimate for nearby occluders, just as in GTAO.
// The return requires both a sky opening and a reflecting surface.
// For each channel V + V*(1-V)*rho <= 1, including a white reflector.
fn e5_sky_return(visibility: f32, albedo: vec3f, upward: f32) -> vec3f {
    let v = saturate(visibility);
    return vec3f(v) + saturate(albedo) * (v * (1.-v) * saturate(upward));
}

// Open share of the sky that a surface can see at all. `tilt` is the cosine between its
// geometric normal and up. A wall has half of the sky behind itself and half of its own
// hemisphere below the horizon. The weight of its sky light counts the first half, and the
// floor return brings the light of the second, but the clipmap finds the wall in its cones and
// the GTAO finds the floor in its arcs. So both start at that half here. A step lies within the
// reach of both. The lower of the two counts it once, their product twice. A face turned down
// has no sky of its own, and both keep their whole range.
fn e5_sky_access(clipmap: f32, gtao: f32, tilt: f32) -> f32 {
    return saturate(min(clipmap, gtao) / (0.5 + 0.5 * abs(tilt)));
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
    let tint = mix(FOG_TINT, vec3<f32>(1.0), edge);
    let lifted = (sky(level, false) + sun_glow(level) * edge) * tint * sky_gain();
    if cube_body() {
        // Past an edge of a cube the air behind fogged land is the sky below the horizon,
        // which deepens towards the zenith's blue (sky): the fog in such a direction takes
        // that very colour (it carries FOG_TINT already). Lifted to the horizon band, far
        // land ended a tenth paler than the sky behind its silhouette, a pale straight line
        // along every face's horizon (beauty review E3, round 5).
        let below = smoothstep(FOG_BELOW.x, FOG_BELOW.y, -height);
        if below > 0.0 {
            return mix(lifted, sky(direction, false) * sky_gain(), below);
        }
    }
    return lifted;
}

// The glow around the sun in the unit render-space `direction`, without its disc.
fn sun_glow(direction: vec3<f32>) -> vec3<f32> {
    let cosine = max(dot(direction, frame.sun_direction.xyz), 0.0);
    return frame.sun_color.rgb * (pow(cosine, 512.0) * 0.5 + pow(cosine, 12.0) * 0.06);
}

// The sun disc and its glow in the unit render-space `direction`.
fn sun_light(direction: vec3<f32>) -> vec3<f32> {
    // The glow belongs to the atmosphere and fades above it; the disc and its core stay.
    return sun_glow(direction) * air() + sun_core(direction);
}

// The sun disc and the bright core of its glow in the unit render-space `direction`: what a
// mirror shows only where the sun itself is not hidden (the broad glow around it is the sky's).
fn sun_core(direction: vec3<f32>) -> vec3<f32> {
    let cosine = max(dot(direction, frame.sun_direction.xyz), 0.0);
    let edge = frame.sun_direction.w;
    let disc = smoothstep(edge - 2e-6, edge + 2e-6, cosine);
    return frame.sun_color.rgb * (disc * 25.0 + pow(cosine, 512.0) * 0.5);
}

// Coordinates in one stellar face basis (U,V,outward axis); the sign of the
// last component is retained so the texture follows both positive and negative faces.
fn mirror_face_axes(axis: u32, p: vec3f) -> vec3f {
    if axis == 0u { return p.yzx; }
    if axis == 1u { return p.zxy; }
    return p;
}

// Same solid-angle quadrature as sky/solar.rs, evaluated at the mirror point.
// Each pair of bits selects a child of a spherical triangle at one subdivision.
fn mirror_face_integral(eye: vec3f, side: f32, seed: f32) -> f32 {
    let c0 = normalize(vec3f(-1, -1, side) - eye);
    let c1 = normalize(vec3f( 1, -1, side) - eye);
    let c2 = normalize(vec3f( 1,  1, side) - eye);
    let c3 = normalize(vec3f(-1,  1, side) - eye);
    var sum = 0.;
    for (var i = 0u; i < 128u; i++) {
        var a = c0;
        var b = select(c1, c2, i >= 64u);
        var c = select(c2, c3, i >= 64u);
        for (var level = 0u; level < 3u; level++) {
            let ab = normalize(a + b);
            let bc = normalize(b + c);
            let ca = normalize(c + a);
            switch (i >> (2u * level)) & 3u {
                case 0u: { b = ab; c = ca; }
                case 1u: { a = ab; c = bc; }
                case 2u: { a = ca; b = bc; }
                default: { a = ab; b = bc; c = ca; }
            }
        }
        let omega = 2. * atan2(abs(dot(a, cross(b-a, c-a))), 1. + dot(a,b) + dot(b,c) + dot(c,a));
        let ray = normalize(a + b + c);
        let uv = eye.xy + ray.xy * ((side - eye.z) / ray.z);
        sum += omega * solar_face_profile(abs(ray.z), uv, seed, 0., 0.);
    }
    return sum;
}

// The normalising integral over the visible stellar faces from `eye` (star axes,
// half edges): 128 spherical triangles per face.
fn mirror_integral(eye: vec3f) -> f32 {
    var integral = 0.;
    for (var axis = 0u; axis < 3u; axis++) {
        if abs(eye[axis]) > 1. {
            let side = sign(eye[axis]);
            integral += mirror_face_integral(mirror_face_axes(axis, eye), side, f32(2u * axis + u32(side < 0.)));
        }
    }
    return integral;
}

// The integral changes over a frame only by the parallax of the star between the
// camera and the mirror points. The fullscreen triangle evaluates it once at the
// camera; a sunlit sea would otherwise repeat the quadrature in every glittering pixel.
fn mirror_reference() -> vec4f {
    let r = universe.star.w;
    if r <= 0. { return vec4f(0); }
    let eye = body_unrotate(universe.star_rotation, -universe.star.xyz) / r;
    return vec4f(mirror_integral(eye), dot(eye, eye), 1., 0.);
}

// Reflect the whole pixel cone in the local mirror plane. The virtual eye
// projects the edges exactly for a flat mirror, including parallax from the
// real eye to the surface. Face selection and radiometry use the surface point.
fn mirror_sun_core(position: vec3f, reflected: vec3f, normal: vec3f, ndc: vec2f, reference: vec4f) -> f32 {
    let r = universe.star.w;
    if r <= 0. { return 0.; }
    let inv_length = 1. / length((frame.clip_to_render * vec4f(ndc, 0, 1)).xyz);
    // Most mirror pixels look past the star. Seen from the virtual eye behind the
    // mirror, the star's bounding sphere and the pixel's own cone (four times the half
    // diagonal of its footprint) bound every ray of the pixel that can hit a face.
    let to_star = universe.star.xyz - position;
    let from_virtual = to_star + length(position) * reflected;
    let star_distance = length(from_virtual);
    let footprint = 2. * inv_length * (length(frame.clip_to_render[0].xyz) * frame.viewport.z
                                     + length(frame.clip_to_render[1].xyz) * frame.viewport.w);
    let reach = asin(min(1.7320508 * r / star_distance, 1.)) + 2. * footprint;
    if dot(reflected, from_virtual) < cos(min(reach, 3.14159265)) * star_distance { return 0.; }
    let q = universe.star_rotation;
    let eye = body_unrotate(q, position - universe.star.xyz) / r;
    let view = body_unrotate(q, reflected);
    let virtual_eye = eye - (length(position) / r) * view;
    let dx = body_unrotate(q, reflect(frame.clip_to_render[0].xyz, normal)) * (2. * frame.viewport.z * inv_length);
    let dy = body_unrotate(q, reflect(frame.clip_to_render[1].xyz, normal)) * (-2. * frame.viewport.w * inv_length);
    let rays = transpose(mat3x3f(dx, dy, view));
    var weighted = 0.;
    for (var axis = 0u; axis < 3u; axis++) {
        if abs(eye[axis]) <= 1. { continue; }
        let side = sign(eye[axis]);
        let origin = mirror_face_axes(axis, virtual_eye);
        // Along a forward ray D > 0. U/D and V/D are the coordinates
        // of its first hit on this visible face. D ± U,V are linear in pixels.
        let d = -side * rays[axis];
        let height = side * origin.z - 1.;
        if height <= 0. { continue; }
        let u = origin.x * d + height * rays[(axis + 1u) % 3u];
        let v = origin.y * d + height * rays[(axis + 2u) % 3u];
        let pixel = solar_clip_pixel(mat4x3f(d+u, d-u, d+v, d-v));
        if pixel.coverage > 0. {
            let at = vec3f(pixel.centroid, 1.);
            let uv = vec2f(dot(u, at), dot(v, at)) / dot(d, at);
            let hit_ray = normalize(view + dx * at.x + dy * at.y);
            let seed = f32(2u * axis + u32(side < 0.));
            weighted += pixel.coverage * solar_face_profile(abs(hit_ray[axis]), uv, seed, 0., 0.);
        }
    }
    if weighted <= 0. { return 0.; }
    // A mirror point nearer than a thousandth of the star's distance sees the faces
    // under the camera's angles within 0.001 rad: scale the camera's integral by the
    // inverse square. Nearer stars (test scenes) integrate at the point itself.
    var integral = reference.x * reference.y / dot(eye, eye);
    if reference.z == 0. || dot(position, position) > 1e-6 * dot(to_star, to_star) {
        integral = mirror_integral(eye);
    }
    // The slot supplies irradiance at the receiving body's centre. Move its
    // inverse-square law to the same point that supplied the solid angle.
    let body_to_star = (universe.star.xyz - universe.lights[0].centre_radius.xyz) / r;
    let flux_ratio = dot(body_to_star, body_to_star) / dot(eye, eye);
    return (1. - 1e-6) * flux_ratio * weighted / max(integral, 1e-30);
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

// The clouds in the unit render-space `direction`: colour and opacity. `gloss` widens the
// footprint for a mirror image: the tangent of the half angle over which a glossy mirror
// spreads the direction (0 for the sky itself).
fn clouds(direction: vec3<f32>, gloss: f32) -> vec4<f32> {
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
    let footprint = distance / (frame.raster.z * height * CLOUD_PERIOD)
        + 2.0 * gloss * distance / CLOUD_PERIOD;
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
    // The dark-adapted eye adds a display floor, not another light source.
    // Cloud lighting above uses the lifted sky colours. Only the fraction
    // that came from the physical sky has cloud contrast. The remaining
    // pedestal is shared with the clear sky. Keep coverage and thus the
    // transmittance seen by every catalogue source exactly as before.
    if universe_active() && universe.exposure_fill.w > 0. {
        color = mix(color, sky(direction, false), universe.exposure_fill.w);
    }
    // The cloud opacity of VoxelRenderer::set_space fades the layer out with altitude.
    return vec4<f32>(color, cover * exp(-distance / CLOUD_HAZE) * (frame.sun_color.w * air()));
}

// The sky in `direction` with its clouds, and the sun behind them when `with_sun` is set,
// scaled by the sky's gain.
fn cloudy_sky(direction: vec3<f32>, with_sun: bool) -> vec3<f32> {
    return glossy_sky(direction, with_sun, 0.0);
}

// cloudy_sky as a glossy mirror shows it (see clouds).
fn glossy_sky(direction: vec3<f32>, with_sun: bool, gloss: f32) -> vec3<f32> {
    let cloud = clouds(direction, gloss);
    var color = mix(sky(direction, false), cloud.rgb, cloud.a);
    if with_sun {
        color += sun_light(direction) * (1.0 - cloud.a);
    }
    return color * sky_gain();
}

// Whether the pixel `texel` belongs to the other member of a fade than a pixel with the fade
// code `own` (voxel/common.wgsl): a fading parent's pixel for a fading child's and the
// reverse. During a ramp the parent and the children of a family share their pixels by the
// dither thresholds (docs/STREAMING.md §6.3) while their surfaces stand up to half a coarse
// cell apart, so the screen-space marches of the lower member found the pixels of the higher
// one as occluders: a level-6 sea splitting into level-5 seas 21 m above it lay in shadow for
// the length of the ramp, a two-kilometre square that darkened and jumped back at the ramp's
// end (gate A9, acceptance round 2). Each member is lit as if it stood alone: what the ramp
// shows is then the dithered mix of the image before and the image after it. Pixels that do
// not fade see both members, and both see them.
fn fade_foreign(own: u32, texel: vec2<i32>) -> bool {
    if !fade_code_fading(own) {
        return false;
    }
    let other = fade_code_of(textureLoad(albedo_texture, texel, 0).a);
    return fade_code_fading(other) && fade_code_parent(other) != fade_code_parent(own);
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
fn ambient_obscurance(
    pixel: vec2<i32>,
    depth: f32,
    position: vec3<f32>,
    normal: vec3<f32>,
    own: u32,
) -> f32 {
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
        if tap_depth <= 0.0 || fade_foreign(own, tap) {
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

// L10 stores the class in the high nibble; slot zero retains the E3 byte.
fn material_translucency(b: f32) -> f32 {
    if !universe_active() { return b; }
    let c = u32(round(b * 255.0)) >> 4u;
    return f32(c * 17u) / 255.0;
}

// 1 when the march from `start` towards the sun with the step offset `jitter` (-0.5..1) runs
// its range inside the image without entering an occluder, 0 when it enters a solid one,
// SHADOW_FOLIAGE_LIGHT when it enters a crown (more where a sun fleck, `fleck` 0..1, comes
// through), and `unknown` when it leaves the image or passes behind the eye first. Occluders
// are only counted once the march has climbed `lift` metres above its start (see STEP_LIFT):
// a march that started higher instead moved the shadows of crowns towards their trees by the
// lift over the tangent of the sun's height, 9 metres for a 1.25 m lift under an 8-degree sun.
// Pixels of the other member of the fade of a pixel with the fade code `own` are no occluders
// ([`fade_foreign`]).
fn shadow_march(
    start: vec3<f32>,
    jitter: f32,
    unknown: f32,
    fleck: f32,
    lift: f32,
    own: u32,
) -> f32 {
    let sun = frame.sun_direction.xyz;
    // The lift is measured along the up of the place: on a cube body that of its face.
    var rise = dot(sun, frame.up.xyz);
    if cube_body() {
        rise = dot(sun, cube_up(start));
    }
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
        if scene > ndc.z && travelled * rise >= lift && !fade_foreign(own, texel) {
            let behind = clip.w - frame.light.w / scene;
            var thickness = max(
                SHADOW_THICKNESS + SHADOW_THICKNESS_PER_METRE * clip.w,
                abs(clip.w - last_depth),
            );
            let leaves = material_translucency(textureLoad(material_texture, texel, 0).b) > 0.9;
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
// count only above `lift` metres over the point ([`shadow_march`]); `own` is the pixel's fade
// code.
fn sun_visibility(
    position: vec3<f32>,
    normal: vec3<f32>,
    pixel: vec2<f32>,
    open: f32,
    fleck: f32,
    lift: f32,
    own: u32,
) -> f32 {
    // Off the surface by a little more than the depth error of a far point.
    let start = position + normal * (0.02 + 0.001 * length(position));
    let unknown = mix(open, 1.0, fleck);
    if !temporal() {
        return shadow_march(start, 0.0, unknown, fleck, lift, own);
    }
    let jitter = interleaved_gradient_noise(pixel) - 0.5;
    return 0.5 * (shadow_march(start, jitter, unknown, fleck, lift, own)
        + shadow_march(start, jitter + 0.5, unknown, fleck, lift, own));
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
        let leaves = material_translucency(textureLoad(material_texture, texel, 0).b) > 0.9;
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
            && material_translucency(textureLoad(material_texture, tap, 0).b) > 0.9 {
            leaves += 1u;
            albedo += textureLoad(albedo_texture, tap, 0).rgb;
        }
    }
    let enclosed = leaves >= ENCLOSED_TAPS;
    return vec4<f32>(albedo / f32(max(leaves, 1u)), select(0.0, 1.0, enclosed));
}

// The patches of a meadow of a cube body: the factor on the albedo of grass at the body point
// `q` of the face with the up direction `up`, where a pixel spans `footprint` metres, on land
// of map weight `weight`. Patches of 6 and 15 m, PATCH_STRENGTH brighter and a little
// yellower or darker and a little lusher, so that the meadow before the eye has a rhythm of
// its own between the grain of single cells and the tint of the region (beauty review E3,
// round 5: the foreground was one even carpet). They fade where a pixel spans a patch.
const PATCH_STRENGTH: f32 = 0.1;
const PATCH_FOOTPRINT: vec2<f32> = vec2<f32>(1.5, 4.0);

fn meadow_patches(q: vec3<f32>, up: vec3<f32>, footprint: f32, weight: f32) -> vec3<f32> {
    let fade = weight * (1.0 - smoothstep(PATCH_FOOTPRINT.x, PATCH_FOOTPRINT.y, footprint));
    if fade <= 0.0 {
        return vec3<f32>(1.0);
    }
    let plane = select(select(q.yz, q.zx, abs(up.y) > 0.5), q.xy, abs(up.z) > 0.5);
    let spots = 0.6 * value_noise(plane * (1.0 / 6.0) + vec2<f32>(13.1, 47.7))
        + 0.4 * value_noise(plane * (1.0 / 15.0) + vec2<f32>(91.4, 5.3));
    let shift = PATCH_STRENGTH * fade * (2.0 * spots - 1.0);
    return (1.0 + shift) * vec3<f32>(1.0 + 0.5 * shift, 1.0, 1.0 - 0.6 * shift);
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
    let land = land_from_texel(textureSampleLevel(ground_map, ground_sampler, uv, 0, 0.0));
    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0)) && frame.mode.w == 0u;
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
    let texel = textureSampleLevel(relief_map, ground_sampler, uv, 0, 0.0);
    // The sampler clamps to the edge: outside the map nothing is known.
    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    let x = (texel.r * 255.0 - 128.0) / 127.0;
    let z = (texel.g * 255.0 - 128.0) / 127.0;
    let normal = normalize(vec3<f32>(x, sqrt(max(1.0 - x * x - z * z, 0.0)), z));
    let cavity = (texel.b * 255.0 - 128.0) / 127.0 * RELIEF_CAVITY_METRES;
    return Relief(normal, cavity, select(0.0, texel.a, inside));
}

// The relief of natural ground on a cube body, where no ground map carries one (the face
// ground maps hold tints only): the smoothed normal of the land from the depth buffer.
// Natural ground `SCREEN_RELIEF_SHARE` of the distance away on screen (at least
// SCREEN_RELIEF_MIN metres, at most SCREEN_RELIEF_MAX_PX pixels), to the left and right and
// above and below, at half and at the whole reach, spans the two tangents of the land; a tap
// that is not natural ground or lies more than SCREEN_RELIEF_DEPTH of the distance nearer or
// farther (another hill, a silhouette) is left out and its side taken from the place itself.
// The weight rises with the metres the taps span (SCREEN_RELIEF_RANGE): a span below a cell
// or two only finds the face of a step. Without a relief the lighting pass tilts every far
// step towards up and lights a whole hillside like level ground: mountains had no sunlit
// and no shaded flank (beauty review E3, round 3).
const SCREEN_RELIEF_SHARE: f32 = 0.02;
const SCREEN_RELIEF_MIN: f32 = 4.0;
const SCREEN_RELIEF_MAX_PX: f32 = 40.0;
const SCREEN_RELIEF_DEPTH: f32 = 0.1;
const SCREEN_RELIEF_RANGE: vec2<f32> = vec2<f32>(1.5, 4.0);
// Occluders of the sun count for far natural ground of a cube body only this many pixels'
// worth of metres above it: the steps of a coarse level are 2 to 128 m high and at least six
// pixels, and with the fixed STEP_LIFT every one of them drew a dark dash on the tread below
// it, contour lines of dashes over every far slope and beach (beauty review E3, round 3).
const COARSE_LIFT_PIXELS: f32 = 8.0;

// The render-space position of natural ground at `pixel` (w = 1), or w = 0 where the pixel
// shows something else or lies outside the image or too far from `distance` in depth.
fn ground_tap(pixel: vec2<i32>, distance: f32) -> vec4<f32> {
    let size = vec2<i32>(frame.viewport.xy);
    if any(pixel < vec2<i32>(0)) || any(pixel >= size) {
        return vec4<f32>(0.0);
    }
    let depth = textureLoad(depth_texture, pixel, 0);
    if depth <= 0.0 || textureLoad(normal_texture, pixel, 0).w >= 0.5 {
        return vec4<f32>(0.0);
    }
    let position = unproject(pixel_ndc(vec2<f32>(pixel) + vec2<f32>(0.5)), depth);
    if abs(length(position) - distance) > SCREEN_RELIEF_DEPTH * distance {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(position, 1.0);
}

// The tangent of the land at `position` (pixel `pixel`) along the screen direction `reach`
// (pixels): the sum of the differences of the taps at half and at the whole reach; zero
// where no tap counts.
fn relief_tangent(pixel: vec2<i32>, reach: vec2<f32>, position: vec3<f32>, distance: f32) -> vec3<f32> {
    var tangent = vec3<f32>(0.0);
    for (var k = 1; k <= 2; k += 1) {
        let offset = vec2<i32>(round(reach * (0.5 * f32(k))));
        let a = ground_tap(pixel + offset, distance);
        let b = ground_tap(pixel - offset, distance);
        if a.w > 0.5 && b.w > 0.5 {
            tangent += a.xyz - b.xyz;
        } else if a.w > 0.5 {
            tangent += 2.0 * (a.xyz - position);
        } else if b.w > 0.5 {
            tangent += 2.0 * (position - b.xyz);
        }
    }
    return tangent;
}

// E5's version: the cross product of both tangents from the outer taps alone, all read at once
// instead of one after the other. The reach varies per pixel and frame, so the accumulation sees
// the places between them as well.
fn e5_relief_span(pixel: vec2<i32>, radius: f32, position: vec3<f32>, distance: f32) -> vec3<f32> {
    let r = i32(round(radius));
    let x = vec4<i32>(pixel.x + r, pixel.x - r, pixel.x, pixel.x);
    let y = vec4<i32>(pixel.y, pixel.y, pixel.y + r, pixel.y - r);
    let q0 = vec2<i32>(x.x, y.x);
    let q1 = vec2<i32>(x.y, y.y);
    let q2 = vec2<i32>(x.z, y.z);
    let q3 = vec2<i32>(x.w, y.w);
    // Outside the image a load yields depth zero, as the sky.
    let z = vec4<f32>(textureLoad(depth_texture, q0, 0), textureLoad(depth_texture, q1, 0),
        textureLoad(depth_texture, q2, 0), textureLoad(depth_texture, q3, 0));
    let kind = vec4<f32>(textureLoad(normal_texture, q0, 0).w, textureLoad(normal_texture, q1, 0).w,
        textureLoad(normal_texture, q2, 0).w, textureLoad(normal_texture, q3, 0).w);
    let safe = max(z, vec4<f32>(1e-9));
    let a = unproject(pixel_ndc(vec2<f32>(q0) + 0.5), safe.x);
    let b = unproject(pixel_ndc(vec2<f32>(q1) + 0.5), safe.y);
    let c = unproject(pixel_ndc(vec2<f32>(q2) + 0.5), safe.z);
    let d = unproject(pixel_ndc(vec2<f32>(q3) + 0.5), safe.w);
    let away = abs(vec4<f32>(length(a), length(b), length(c), length(d)) - distance);
    let counts = (z > vec4<f32>(0.0)) & (kind < vec4<f32>(0.5))
        & (away <= vec4<f32>(SCREEN_RELIEF_DEPTH * distance));
    let w = select(vec4<f32>(0.0), vec4<f32>(1.0), counts);
    return cross((a - position) * w.x + (position - b) * w.y, (c - position) * w.z + (position - d) * w.w);
}

fn screen_relief(pixel: vec2<i32>, position: vec3<f32>, up: vec3<f32>, across: f32) -> Relief {
    let distance = length(position);
    let wanted = max(SCREEN_RELIEF_MIN, SCREEN_RELIEF_SHARE * distance);
    var radius = clamp(wanted / across, 2.0, SCREEN_RELIEF_MAX_PX);
    let weight = smoothstep(SCREEN_RELIEF_RANGE.x, SCREEN_RELIEF_RANGE.y, radius * across);
    if temporal() {
        // The reach differs from pixel to pixel and frame to frame, so that the rows in which
        // a tap crosses the edge of a step do not line up into stripes.
        radius *= mix(0.6, 1.4, interleaved_gradient_noise(vec2<f32>(pixel) + vec2<f32>(3.0, 11.0)));
    }
    if weight <= 0.0 {
        return Relief(up, 0.0, 0.0);
    }
    var crossed: vec3<f32>;
    if receiver.enabled {
        crossed = e5_relief_span(pixel, radius, position, distance);
    } else {
        let tx = relief_tangent(pixel, vec2<f32>(radius, 0.0), position, distance);
        let ty = relief_tangent(pixel, vec2<f32>(0.0, radius), position, distance);
        crossed = cross(tx, ty);
    }
    let size = length(crossed);
    if size < 1e-6 {
        return Relief(up, 0.0, 0.0);
    }
    var normal = crossed / size;
    if dot(normal, position) > 0.0 {
        normal = -normal;
    }
    // Land faces up: what does not is an overhang of taps on two sides of a crest.
    if dot(normal, up) < 0.05 {
        return Relief(up, 0.0, 0.0);
    }
    return Relief(normal, 0.0, weight);
}

// Beyond the last shadow map, look for a visible crater lip between
// the receiver and the low sun. Test height above the beam in metres.
// A foreground cliff beside the ray must not stamp its silhouette on
// the floor of a different crater. Soften over one pixel at the hit.
fn crater_visibility(position: vec3f, up: vec3f, sun: vec3f, across: f32) -> f32 {
    let start = frame.render_to_clip * vec4f(position, 1.);
    let step = frame.render_to_clip * vec4f(sun * across, 0.);
    let rise = up - sun * dot(sun, up);
    let side = cross(up, sun);
    var occlusion = 0.;
    for (var i = 0u; i < 5u; i++) {
        let reach = f32(3u << i);
        let clip = start + step * reach;
        if clip.w <= frame.light.w { break; }
        let uv = clip.xy / clip.w * vec2f(0.5, -0.5) + 0.5;
        if any(uv <= vec2f(0.)) || any(uv >= vec2f(1.)) { break; }
        let q = vec2i(uv * frame.viewport.xy);
        let z = textureLoad(depth_texture, q, 0);
        if z <= clip.z / clip.w { continue; }
        let hit = unproject(pixel_ndc(vec2f(q) + 0.5), z) - position;
        let bias = across * (0.55 + 0.012 * reach);
        let along = dot(hit, sun);
        let off = abs(dot(hit, side));
        if along > 0. && along < 2. * reach * across {
            let support = 1. - smoothstep(bias, 3. * bias, off);
            occlusion = max(occlusion, support * smoothstep(bias, bias + across, dot(hit, rise)));
            if occlusion == 1. { break; }
        }
    }
    return 1. - occlusion;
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
    if cube_body() && falloff > 0.0 {
        optical = density * cube_air(position, distance, falloff);
    } else if falloff > 0.0 {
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
fn fs_lighting(v: LightingVertex) -> @location(0) vec4<f32> {
    // The disabled receiver never reads the reflection table on legacy paths.
    // Reuse an existing texture handle to keep those pipeline layouts intact.
    return shade_voxel(v, albedo_texture, albedo_texture);
}

var<private> universe_mirror: vec4f;
fn shade_universe(v: UniverseLightingVertex) -> vec4f {
    universe_mirror = v.mirror;
    return shade_voxel(LightingVertex(v.position, v.face_axis, v.face_curve), albedo_texture, albedo_texture);
}

@fragment
fn fs_universe(v: UniverseLightingVertex) -> @location(0) vec4<f32> {
    return shade_universe(v);
}

// Reversed depth is affine across a projected plane. A tile describes a
// plane and its four visibility samples; a fragment on a different surface
// checks its own depth and slot before using any of them.
struct EclipseTile { plane: vec4f, visibility: vec4f }
@group(1) @binding(0) var<storage, read_write> tile_output: array<EclipseTile>;
@group(2) @binding(0) var<storage, read> tile_input: array<EclipseTile>;

fn tile_position(pixel: vec2f, depth: f32) -> vec3f {
    return unproject(pixel_ndc(pixel + 0.5), depth);
}

fn classify_receiver(origin: vec2i, size: vec2i) -> EclipseTile {
    let mid = min(origin + 3, size - 1);
    let depth = textureLoad(depth_texture, mid, 0);
    var tile: EclipseTile;
    tile.plane.w = -1.;
    if depth <= 0. { return tile; }
    let packed = u32(round(textureLoad(material_texture, mid, 0).b * 255.));
    let slot = (packed & 15u) ^ (packed >> 4u);
    let list = universe.lights[slot].occluders;
    // Zero base depth marks a whole slot with no shadow at any receiver depth.
    if list.x == 0u || universe.star.w <= 0. { return EclipseTile(vec4f(0,0,0,f32(slot)),vec4f(1)); }
    let dx = textureLoad(depth_texture, min(mid + vec2i(1,0), size-1), 0) - depth;
    let dy = textureLoad(depth_texture, min(mid + vec2i(0,1), size-1), 0) - depth;
    let base = depth + dot(vec2f(origin - mid), vec2f(dx,dy));
    let depths = vec4f(base, base+7.*dx, base+7.*dy, base+7.*(dx+dy));
    if any(depths <= vec4f(0)) { return tile; }
    let at = vec2f(origin);
    let a = tile_position(at, depths.x);
    let b = tile_position(at + vec2f(7,0), depths.y);
    let c = tile_position(at + vec2f(0,7), depths.z);
    let d = tile_position(at + 7., depths.w);
    let p = (a+b+c+d)*0.25;
    // A convex planar quad lies in its corners' enclosing ball. Inflate for
    // the depth agreement tolerance used by the fragment and f32 round-off.
    let radius = max(max(distance(p,a), distance(p,b)), max(distance(p,c), distance(p,d)))
               + 0.00002 * (length(p) + 1.);
    let star = universe.star;
    let rotation = universe.star_rotation;
    var index = list.y;
    if list.x == 2u {
        var other = universe.occluders[list.z];
        other.half_extents += vec4f(vec3f(radius),0);
        if eclipse_candidate(star,p,other) {
            var first = universe.occluders[list.y];
            first.half_extents += vec4f(vec3f(radius),0);
            if eclipse_candidate(star,p,first) { return tile; }
            index = list.z;
        }
    }
    let box = universe.occluders[index];
    var outer = box;
    outer.half_extents = vec4f(box.half_extents.xyz + radius, 0);
    let plane = vec4f(base, dx, dy, f32(slot | (index << 4u)));
    // Moving the receiver by r moves every point on a segment to the
    // same stellar point by at most r. The dilated box bounds all blocked
    // rays and the eroded box bounds rays blocked for every receiver.
    if !eclipse_candidate(star,p,outer) {
        return EclipseTile(plane, vec4f(1));
    }
    let lower = eclipse_foreground_test(p,star,rotation,outer,true);
    if lower == 1. { return EclipseTile(plane,vec4f(1)); }
    if lower < 0. || any(box.half_extents.xyz <= vec3f(radius)) { return tile; }
    var inner = box;
    inner.half_extents = vec4f(box.half_extents.xyz - radius, 0);
    let upper = eclipse_foreground_test(p,star,rotation,inner,true);
    if upper == 0. { return EclipseTile(plane,vec4f(0)); }
    // Interpolate only inside the penumbra; a tile that straddles either
    // contact uses the exact per-pixel polygons, preserving both endpoints.
    let delta = star.xyz-p;
    let nearest = dot(box.centre.xyz-p, normalize(delta)) - length(outer.half_extents.xyz);
    if lower != 0.5 || upper != 0.5 || radius * length(delta) > 0.125 * star.w * nearest { return tile; }
    let corners = array<vec3f,4>(a,b,c,d);
    var values: vec4f;
    for (var i = 0u; i < 4u; i++) {
        values[i] = eclipse_foreground(corners[i],star,rotation,box);
    }
    if any(values <= vec4f(0)) || any(values >= vec4f(1)) { return tile; }
    return EclipseTile(plane,values);
}

@compute @workgroup_size(8,8)
fn classify_eclipse(@builtin(global_invocation_id) id: vec3u) {
    let size = textureDimensions(depth_texture);
    let cols = (size.x+7u)/8u;
    if any(id.xy*8u >= size) { return; }
    tile_output[id.y*cols + id.x] = classify_receiver(vec2i(id.xy*8u),vec2i(size));
}

fn resolve_eclipse(pixel: vec2f, depth: f32) {
    let px = vec2u(pixel);
    let grid = px / 8u;
    let tile = tile_input[grid.y * ((u32(frame.viewport.x)+7u)/8u) + grid.x];
    let local = vec2f(px % 8u);
    let packed = u32(round(textureLoad(material_texture, vec2i(px), 0).b * 255.));
    let slot = (packed & 15u) ^ (packed >> 4u);
    let tag = u32(max(tile.plane.w,0.));
    let base = tile.plane.x;
    let fitted = base + dot(tile.plane.yz, local);
    if tile.plane.w >= 0. && (tag & 15u) == slot && (base == 0. || abs(depth - fitted) <= depth * 0.000004) {
        var visibility = tile.visibility.x;
        if visibility > 0. && visibility < 1. {
            // Visibility is sampled on the receiver plane. Its world-space
            // bilinear weights include 1/clip.w (proportional to reversed Z).
            let span = 7. * tile.plane.yz;
            let weighted = tile.visibility * (base + vec4f(0, span.x, span.y, span.x + span.y));
            let rows = mix(weighted.xz, weighted.yw, local.x / 7.);
            visibility = clamp(mix(rows.x, rows.y, local.y / 7.) / fitted, 0., 1.);
        }
        if visibility < 1. {
            pixel_eclipse = max(vec3f(visibility), 0.01 * universe.occluders[tag >> 4u].glow.rgb);
        }
        eclipse_resolved = true;
    } else if !simple_surface {
        pixel_eclipse = universe_exact_eclipse(slot, unproject(pixel_ndc(pixel), depth));
    }
}

@fragment
fn fs_eclipse(v: UniverseLightingVertex) -> @location(0) vec4f {
    let depth = textureLoad(depth_texture, vec2i(v.position.xy), 0);
    if depth > 0. { resolve_eclipse(v.position.xy, depth); }
    return shade_universe(v);
}

// Set only by the E5 fragment entries. The E4 entries have no additional
// bindings and see the zero-initialised, disabled receiver.
struct LightReceiver {
    traced: bool,
    ray_shadow: vec2f,
    ray_light: vec4f,
    sky_diffuse: vec3f,
    cloud_fill: vec3f, // share of the sun above the clouds that the layer spreads over the ground
    // RGB is diffuse floor reflectance times projected solid angle / pi.
    // A is visibility, including the floor's incidence factor for moonlight.
    ground_return: vec4f,
    emission: f32,
    indirect: vec4f,
    gtao: f32,
    enabled: bool,
    air: bool,
    clouds: bool,
    local_layer: f32, // metres of cloud density already included in the air path
    cloud: vec4f, // the layer in front of the sky or a distant body: radiance, transmission
    sun_cloud: f32, // share of the sun's light that the cloud layer lets through
    far_canopy: f32,
    moonlit: bool,
    visibility: f32,
    transmission: vec3f,
    scatter: vec3f,
}
var<private> receiver: LightReceiver;

// The sky view is centred on the camera's up. Do not copy the day sky to
// another face, or to a mirror at orbital altitude. In those cases use the
// local hemispherical diffuse radiance that drives this receiver instead.
fn e5_mirror_air(table: texture_2d<f32>, direction: vec3f, up: vec3f) -> vec3f {
    if !receiver.air { return vec3f(0.); }
    let top = universe.lights[0].extinction_top.w;
    let local = smoothstep(0.82,0.98,dot(up,frame.up.xyz)) *
        (1.-smoothstep(0.3*top,0.5*top,universe.exposure_fill.z));
    if local <= 0. { return receiver.sky_diffuse; }
    let uv = atmosphere_sky_uv(direction,universe.air.up_column.xyz);
    // Loads, not the filtering sampler: no filtering requirement leaks into the E4
    // G-buffer layout via the unused texture argument.
    return mix(receiver.sky_diffuse,atmosphere_sky_load(table,uv).rgb,local);
}

// Ice mirrors the layer as sharp as it stands in the sky, which no table of directions holds.
// Only these pixels evaluate it in this pass. As in the table: premultiplied light, transmission.
fn e5_still_clouds(direction: vec3f, behind: vec3f) -> vec4f {
    let cloud = e5_clouds(vec4f(frame.sun_color.rgb, frame.raster.z), direction, 0., behind);
    return vec4f(cloud.rgb * cloud.a, 1. - cloud.a);
}

// How far E5's live eye sees the terrain of this slot from space: 0 on the ground, in the map
// and in frames with a fixed exposure (rim.z, see e5_night_face).
fn e5_from_space(slot: u32) -> f32 {
    if !receiver.enabled || universe.lights[slot].rim.z <= 0. { return 0.; }
    return select(1., smoothstep(4000., 16000., universe.exposure_fill.z), slot == 0u);
}

// The two E5 draws share coverage. Leave live airless rock
// to the full draw so the simple variant compiles without the ash
// and crater paths. The zero tag keeps fixed exposures on their
// original path. The frame gates depend only on uniforms and the
// pipeline override, never on a G-buffer value or private receiver.
fn e5_hard_world() -> bool {
    // The sign encodes the absence of an atmosphere, regardless of optical depth.
    return frame.ground.w > 0.;
}

fn e5_crater_world() -> bool {
    return !simple_surface & (frame.ground.w > 0.) & (universe.lights[0].sun_angle.w < 0.035);
}

// near_fast proves that every simple ground pixel is on the eye's
// dominant face. In other frames and in the full draw, allow both
// gates and test the actual face at the pixel (including cube edges).
fn e5_simple_sine() -> f32 {
    if !simple_surface { return -1.; }
    if !cube_body() { return dot(frame.up.xyz, frame.sun_direction.xyz); }
    // The light and camera origins take different round trips through
    // the parent frame. Bound their mismatch instead of requiring
    // bitwise equality. A unit quaternion displaces a point by at most
    // 2 * length(q.xyz) * length(point). The fast face is separated
    // from its runner-up by at least 1.25 blend widths.
    let centre = universe.lights[0].centre_radius;
    let shape = universe.lights[0].shadow.outer_shape;
    let q = universe.lights[0].rotation;
    let eye = -centre.xyz;
    let a = abs(eye);
    let extent = max(max(a.x, a.y), a.z);
    let middle = max(min(a.x, a.y), min(max(a.x, a.y), a.z));
    let drift = abs(frame.body.xyz - eye);
    // Both the eye and the surface point must keep their dominant axis.
    // Their lengths are at most sqrt(3) times their largest coordinate.
    let turn = 3.5 * length(q.xyz) * max(extent, centre.w + shape.y);
    if max(drift.x, max(drift.y, drift.z)) + turn >= 0.5 * min(shape.x, extent - middle) {
        return -1.;
    }
    let s = sign(eye) * frame.sun_direction.xyz;
    return select(select(s.z, s.y, a.y >= a.z), s.x, a.x >= max(a.y, a.z));
}

// x permits low sunlight and afterglow, y permits moonlit materials.
fn e5_sun_frame() -> vec2<bool> {
    if e5_face_width() <= 0. { return vec2<bool>(false); }
    let sine = e5_simple_sine();
    return vec2<bool>(sine < 0.35, (sine < -0.16) & any(universe.lights[0].shine_rgb.rgb > vec3f(0.)));
}

fn e5_hard_day(up: vec3f) -> f32 {
    return smoothstep(0., 0.12, dot(up, frame.sun_direction.xyz));
}

// A few incandescent trails in the underside of the ash. The angular
// pattern follows the face, wraps at the meridian and fades at its edges.
// The same clock as the mesh fades advances the bright ends downwards.
fn ash_trails(ray: vec3f) -> f32 {
    let up = cube_up(vec3f(0.));
    let h = dot(ray, up);
    if h <= 0. || h >= 0.85 { return 0.; }
    let angle = atan2(dot(ray, up.zxy), dot(ray, up.yzx));
    let uv = vec2f(angle * (16. / PI) - 2.4 * h, 4. * h);
    let cell = vec2i(floor(uv)) & vec2i(31);
    let seed = lattice_value(cell);
    let time = f32(frame.scratch.w & 16383u) / 16384.;
    let phase = fract(seed + time * (3. + floor(3. * seed)));
    if phase >= 0.2 { return 0.; }
    let q = fract(uv) - vec2f(0.15 + 0.7 * fract(seed * 73.), 0.76 - 3.4 * phase);
    let width = max(0.007, 6. / frame.raster.z);
    let head = dot(q, q) / (width * width);
    let tail = smoothstep(-width, width, q.y) * (1. - smoothstep(0., 0.22, q.y));
    let streak = exp2(-head) + 0.32 * tail * exp2(-q.x*q.x / (width * width));
    let fade = smoothstep(0., 0.04, phase) * (1. - smoothstep(0.12, 0.2, phase));
    return streak * fade * (1. - smoothstep(0.55, 0.85, h)) * smoothstep(0.92, 1., dot(up, frame.up.xyz));
}

fn shade_voxel(v: LightingVertex, reflection_table: texture_2d<f32>, cloud_table: texture_2d<f32>) -> vec4f {
    let pixel = vec2<i32>(v.position.xy);
    let depth = textureLoad(depth_texture, pixel, 0);
    let ndc = pixel_ndc(v.position.xy);
    let active_light = universe_active();
    let view = frame.mode.x;
    if depth <= 0.0 {
        let direction = normalize(unproject(ndc, 1.0));
        var background: vec3<f32>;
        var transmission = 1.0;
        if active_light {
            var cloud = vec4f(0.);
            if !receiver.enabled { cloud = clouds(direction, 0.0); }
            transmission = 1.0 - cloud.a;
            background = mix(sky(direction, false), cloud.rgb, cloud.a) * sky_gain();
            if receiver.enabled {
                let base = select(vec3f(0.), receiver.scatter, receiver.air);
                transmission = receiver.cloud.a;
                background = base * receiver.cloud.a + receiver.cloud.rgb;
                if !simple_surface && frame.ground.w > 0. && receiver.clouds && transmission < 1. {
                    // Closed ash absorbs the light. Leave the thin, sunlit
                    // edges of breaks bright and fade the marks on ascent.
                    let cover = 1. - transmission;
                    let deck = max(1., e5_cloud_layer().x);
                    let below = 1. - smoothstep(0.4 * deck, deck, universe.exposure_fill.z);
                    if below > 0. {
                        background *= 1. - 0.48 * cover * below;
                        background += vec3f(4., 0.60, 0.055) * (ash_trails(direction) * cover * below);
                    }
                }
            }
        } else {
            background = cloudy_sky(direction, true);
        }
        if view == DEBUG_VIEW_TRANSMITTANCE {
            return vec4<f32>(vec3<f32>(transmission), transmission);
        }
        if view == DEBUG_VIEW_BODY_SLOT || view == DEBUG_VIEW_ECLIPSE {
            return vec4<f32>(vec3<f32>(0.0), transmission);
        }
        if cube_body() && !receiver.enabled {
            // The local limb belongs to the resolved near-atmosphere model. Use
            // the same footprint blend as its terrain before the environment slot changes.
            if active_light {
                background += (1. - universe.lights[0].far.y) * limb_glow(direction);
            } else {
                background += limb_glow(direction);
            }
        }
        return vec4<f32>(background, transmission);
    }
    let albedo_texel = textureLoad(albedo_texture, pixel, 0);
    var albedo = albedo_texel.rgb;
    // The pixel's fade code (voxel/common.wgsl).
    let fade_code = fade_code_of(albedo_texel.a);
    let packed = textureLoad(normal_texture, pixel, 0);
    let material = textureLoad(material_texture, pixel, 0);
    let normal = octahedral_decode(packed.xy);
    let roughness = packed.z;
    // Natural ground: grass, soil, sand, rock, snow (the G-buffer's terrain bit).
    let terrain = packed.w < 0.5;
    // A wall quad of a streamed chunk (the middle two of the alpha's four values).
    let wall = abs(packed.w - 0.5) < 0.25;
    let metallic = material.x;
    var emissive = material.y / max(1.0 - material.y, 1e-3);
    if receiver.enabled { emissive *= receiver.emission * universe.exposure_fill.x; }
    // Leaves (1) and grass (0.6) let light through: their diffuse light wraps around them.
    let translucency = material_translucency(material.b);
    // Alpha 0 where the inside of a canopy shows through a gap in the leaves in front of it
    // (the G-buffer pass writes the back faces of foliage that way); otherwise the openness
    // of the place to the sky, 1 in the open and less under a closed canopy.
    let foliage_inside = material.w < 0.25;
    let openness = select(material.w, 1.0, foliage_inside);
    let leaves = translucency > 0.9;

    let position = unproject(ndc, depth);
    let distance = length(position);
    let to_eye = -position / max(distance, 1e-6);
    let b = u32(round(material.b * 255.0));
    let slot = (b & 15u) ^ (b >> 4u);
    if simple_surface && (slot != 0u || (roughness < 0.5 && translucency == 0.)) { discard; }
    // E5 already set the fast face and rejected complex pixels before
    // computing the receiver. Keep the standalone E4 classification.
    if active_light && slot == 0u && !(simple_surface && receiver.enabled) {
        universe_set_near_face(position, NearFace(v.face_axis, v.face_curve));
        if simple_surface {
            // Claim simple pixels in the depth attachment. Early depth testing
            // then keeps them out of the expensive polygon and mirror shader.
            let simple = near_fast &&
                (lighting_mode == 1u || universe.lights[0].occluders.x == 0u || eclipse_resolved);
            if !simple { discard; }
        }
    }
    let alpha = select(1.0, 0.0, active_light);
    if view == DEBUG_VIEW_TRANSMITTANCE {
        return vec4<f32>(vec3<f32>(alpha), alpha);
    }
    if view == DEBUG_VIEW_BODY_SLOT {
        return vec4<f32>(lod_color(slot) * select(1.0, 0.35, slot >= 8u), alpha);
    }
    if view == DEBUG_VIEW_ECLIPSE {
        if active_light { return vec4<f32>(universe_eclipse(slot, position), alpha); }
        return vec4<f32>(1.0);
    }
    let p = universe.exposure_fill.x;
    let from_space = e5_from_space(slot);
    var orbital = vec4f(0.);
    let orbital_weight = max(universe.lights[0].far.y, select(0., e5_handover(), receiver.enabled));
    if active_light && ((!simple_surface && slot != 0u) || (slot == 0u && orbital_weight > 0.)) {
        // Frame colours already contain P; the far model mixes everything before P.
        // Emissive blocks keep their E2 brightness (§6.5).
        var cloud = vec4f(0.);
        if !receiver.enabled { cloud = clouds(-to_eye, 0.0); }
        else if slot != 0u {
            // An own pixel of N gets the orbital shading only where the layer has faded out.
            let cover = 1. - receiver.cloud.a;
            cloud = vec4f(receiver.cloud.rgb / max(cover, 1e-6), cover);
        }
        let gain = sky_gain() / p;
        if receiver.enabled {
            universe_set_foreground(receiver.scatter / p, vec4f(cloud.rgb / p, cloud.a));
        } else {
            universe_set_foreground(sky(-to_eye, false) * gain, vec4<f32>(cloud.rgb * gain, cloud.a));
        }
        var far: vec4f;
        if receiver.enabled {
            far = universe_far_pixel_e5(slot, position, normal, albedo, albedo * emissive / p, receiver.transmission);
        } else {
            far = universe_far_pixel(slot, position, normal, albedo, albedo * emissive / p);
        }
        orbital = vec4<f32>(far.rgb * p, far.a);
        if slot != 0u || orbital_weight >= 1. {
            return orbital;
        }
    }
    // On a cube body every face has its own up: with the camera's (which also tilts near an
    // edge) the tops of every other face counted as far steps, tilted towards the camera's
    // up, and land and sea of one face disagreed in their light (beauty review E3, round 2).
    var up = frame.up.xyz;
    if cube_body() {
        up = cube_up(position);
    }
    let sun = frame.sun_direction.xyz;
    // Wood and ground seen through a gap in a crown are inside it as well; their colour turns
    // towards the leaves around them.
    let view_depth = frame.light.w / depth;
    var enclosed = false;
    if !receiver.enabled {
        if !foliage_inside && !leaves && view_depth < ENCLOSED_RANGE {
            let around = behind_leaves(pixel, view_depth);
            enclosed = around.w > 0.5;
            if enclosed {
                albedo = mix(albedo, around.rgb, ENCLOSED_LEAF_ALBEDO);
            }
        }
    }
    let inside = select(0.0, 1.0, !receiver.enabled && (foliage_inside || enclosed));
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
                if cube_body() {
                    albedo *= meadow_patches(frame.body.xyz + position, up, footprint, land.weight);
                }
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
    var far_leaf = 0.0;
    if leaves && cube_body() {
        far_leaf = smoothstep(FAR_LEAF.x, FAR_LEAF.y, across);
        shading = normalize(mix(normal, up, STEP_TILT * far_leaf * (1.0 - abs(dot(normal, up)))));
    }
    var riser_cap = smoothstep(0.0, 0.3, far_step);
    var relief = Relief(up, 0.0, 0.0);
    // How much of STEP_LIFT the sun's march of natural ground starts higher.
    var lift = far_ground;
    if ground {
        relief = relief_at(position);
        // Up to RELIEF_NEAR the ground keeps its own normal, whatever the relief finds.
        if cube_body() && !(receiver.enabled && distance <= select(RELIEF_NEAR_BARE, RELIEF_NEAR, grass)) {
            relief = screen_relief(pixel, position, up, across);
        }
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
            var most = select(mix(RELIEF_MAX_BARE, bright_most, bright), RELIEF_MAX, grass);
            if cube_body() {
                // The steps of the coarse levels are no detail of the rock: far rock takes
                // the land's normal as well.
                most = max(most, RELIEF_MAX * smoothstep(STEP_NEAR_BARE, STEP_FAR, distance));
            }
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
    if receiver.enabled && e5_face_width() > 0. && terrain && grass && distance < STEP_FAR {
        // Only a bank tilts towards the blades above it. At STEP_FAR
        // the resolved slope has taken over completely.
        let bank = 1. - abs(dot(normal, up));
        if bank > 0. && dot(up, sun) > -0.15 {
            let slope = relief.weight * smoothstep(RELIEF_NEAR, RELIEF_FAR, distance);
            let tip = 0.72 * bank * (1. - slope) * (1. - far_ground);
            shading = normalize(mix(shading, up, tip * smoothstep(-0.15, 0., dot(up, sun))));
        }
    }
    if from_space > 0. {
        // From space the screen's relief still spans whole cells, whose steep side turns away
        // from the sun at once. Lean it like the far bodies' (e5_relief_normal).
        shading = normalize(mix(shading, up, 0.6 * from_space));
    }
    // On an airless body no haze softens the steps of the ground in the distance. Fully lit and
    // black risers drew every one of them as a dashed line, like the contours of a map.
    let steps_far = select(0., smoothstep(40., 260., distance),
        receiver.enabled && slot == 0u && universe.lights[0].extinction_top.w <= 0. && !leaves);
    shading = normalize(mix(shading, up, 0.82 * steps_far * (1. - from_space)));
    let n_dot_l = dot(shading, sun);
    let wrap = select(0.4 * translucency, mix(GRASS_WRAP, GRASS_WRAP_DUSK, low_sun()), grass);
    var lit = clamp((n_dot_l + wrap) / (1.0 + wrap), 0.0, 1.0);
    // A far step facing the sun gets no more light than the tread above it.
    let tread = clamp((dot(up, sun) + wrap) / (1.0 + wrap), 0.0, 1.0);
    lit = mix(lit, min(lit, STEP_RISER_MAX * tread), riser_cap);
    // At low elevations, tiny vertical facets of sunlit dust catch more
    // than twice the light of the plain. Limit that peak on the near
    // ground while keeping the night, terminator and orbital model intact.
    var hard_day = 0.;
    var rake = 0.;
    if !simple_surface && e5_hard_world() && receiver.enabled && from_space < 1. && dot(up, sun) > 0. {
        hard_day = e5_hard_day(up) * (1. - from_space);
        if terrain {
            let facet = hard_day * (1. - abs(dot(normal, up))) * (1. - steps_far);
            lit = mix(lit, min(lit, 1.12 * tread), facet);
            // Restore resolved relief only where the far-step tilt
            // flattens it. High sun casts no extra crater shadow.
            if e5_crater_world() && tread < 0.85 {
                rake = hard_day * (1. - smoothstep(0.020, 0.035, universe.lights[0].sun_angle.w))
                    * (1. - smoothstep(0.45, 0.85, tread));
                if steps_far > 0. && relief.weight > 0. {
                    let slope = dot(relief.normal, sun - up * tread);
                    let flank = clamp(dot(relief.normal, up) * tread + 1.65 * slope, 0., min(1., 1.65 * tread));
                    lit = mix(lit, flank, rake * steps_far * relief.weight);
                }
            }
        }
    }
    if from_space > 0. {
        // From the ground the cascades and the body's own horizon decide. Higher up the
        // steps in the light of a grazing sun are the cells of the far levels.
        lit = mix(lit, e5_relief_sun(0u, lit, tread, dot(up, sun)), from_space);
    }
    // Leaves seen against a low sun pass its light on towards the eye (the forward lobe).
    var backlight = select(
        0.0,
        pow(max(dot(-to_eye, sun), 0.0), LEAF_LOBE),
        leaves && dot(sun, up) > -0.05,
    );
    if receiver.enabled && leaves && dot(sun, up) > -0.05 {
        backlight = e5_leaf_transmission(backlight, n_dot_l, roughness);
    }
    var shadow = 0.0;
    // Both the reflected and transmitted direct light vanish in a black
    // umbra. Its ambient and planetshine terms are independent of this march.
    if (lighting_mode != 2u || any(pixel_eclipse > vec3f(0))) &&
       ((lit > 0.0 && inside < 1.0) || backlight > 0.01) {
        if receiver.enabled {
            shadow = select(receiver.visibility, 1., receiver.moonlit);
            if receiver.traced { shadow = receiver.ray_shadow.x; }
        } else {
            shadow = sun_visibility(
                position,
                normal,
                v.position.xy,
                sun_openness(openness),
                sun_fleck(position, openness),
                // A wall stands below the lip of the level it closes the step of: its march
                // starts above that lip (a coarse cell is at most some 12 pixels high).
                max(
                    max(STEP_LIFT * lift, select(0.0, WALL_LIFT_PIXELS * across, wall)),
                    select(0.0, COARSE_LIFT_PIXELS * across * max(far_ground, far_leaf), cube_body()),
                ),
                fade_code,
            );
        }
    }
    var incident = frame.sun_color.rgb;
    var beam = vec3f(0.);
    let time_light = e5_sun_frame();
    // Dust is exactly one in air. Skip the inverse rotation as well.
    if universe.lights[0].extinction_top.w <= 0. && receiver.enabled && slot == 0u {
        let body = universe.lights[0].centre_radius;
        let local = body_unrotate(universe.lights[0].rotation, position - body.xyz);
        let dust = e5_dust_tone(0u, local);
        albedo *= dust;
        if !simple_surface && frame.ground.w > 0. && universe.lights[0].sun_angle.w > 0.020 && terrain {
            // The apparent solar radius sets the scorching of exposed
            // rock, independent of the cloud quality switch. Cinder's
            // bound exceeds 35 mrad throughout its orbit, Kiesel's is 15.
            let heat = smoothstep(0.020, 0.035, universe.lights[0].sun_angle.w) * (1. - from_space);
            if heat > 0. {
                let height = max(max(abs(local.x), abs(local.y)), abs(local.z)) - body.w;
                let ridge = smoothstep(45., 145., height + 130. * (dust - 1.))
                    * saturate(dot(shading, up));
                // Compress pale deposits in the lows to charcoal. Keep
                // painted variations and the native black of the slag.
                let soot = 0.19 / (1. + 4. * max(0., luminance(albedo) - 0.18));
                let ash = albedo * 0.45 + vec3f(0.16, 0.155, 0.15) * dust;
                albedo = mix(albedo, mix(albedo * soot, ash, ridge), heat);
                shadow *= mix(1., 0.32 + 0.68 * receiver.sun_cloud, heat);
            }
        }
    }
    if active_light {
        beam = universe_sun(position, normal);
        incident = beam * p;
        if time_light.x && receiver.enabled && dot(up, sun) < 0.30 {
            // A low sun's light is deep orange on the ground. All of it paints green leaves
            // mustard, so a live frame keeps two thirds of its colour, and less on leaves.
            let low = 1. - smoothstep(0.05, 0.3, dot(up, sun));
            let grey = vec3f(0.98, 1.05, 0.72) * dot(incident, vec3f(0.2126, 0.7152, 0.0722));
            let leaf = abs(translucency - 1.) < 0.15;
            let green = leaf || (grass && frame.ground.w < 0.);
            incident = mix(incident, grey, select(0.33, 0.75, green) * low) * select(1., 1. - 0.15 * low, leaf);
        }
        if from_space > 0. {
            // The slab leaves the summits in the sun down to a degree below the horizon.
            incident *= mix(1., smoothstep(-0.02, 0.02, dot(up, sun)), from_space);
        }
    }
    var transmitted = vec3f(0.);
    var sky_fill = vec3f(0.);
    var canopy = 1.;
    if receiver.enabled {
        if e5_crater_world() {
            if rake > 0. && shadow > 0. && !receiver.traced {
                shadow = mix(shadow, smoothstep(0.20, 0.80, shadow), rake);
                // far_canopy starts in the last tenth of the outer split.
                // Inside it the cascades already account for the crater lip.
                if receiver.far_canopy > 0. && shadow > 0. {
                    let visible = crater_visibility(position, up, sun, across);
                    shadow *= mix(1., visible, rake * receiver.far_canopy);
                }
            }
        }
        let sine = dot(up, sun);
        if universe.header.w == 0u {
            sky_fill = receiver.sky_diffuse + incident * receiver.cloud_fill * (max(sine, 0.) / PI);
        }
        // Keep the grazing terms together. They need not stay live
        // across the sun, mirror, specular and ambient calculations.
        var rim_light = 0.;
        if time_light.x && receiver.air && sine > -0.31 && sine < 0.35 && from_space < 1. {
            var edge_light = 0.;
            var grazing = 0.;
            if frame.ground.w < 0. && (grass || leaves) {
                grazing = (1. - smoothstep(0.08, 0.35, sine)) * (1. - from_space)
                    * smoothstep(-0.04, 0.04, sine);
                if leaves {
                    let edge = 1. - saturate(abs(dot(shading, to_eye)));
                    let forward = saturate(dot(-to_eye, sun));
                    edge_light = edge * edge * (0.35 + 0.65 * forward) * saturate(0.65 + 0.5 * abs(n_dot_l));
                    rim_light = edge_light * grazing;
                }
                if grass {
                    shadow += grazing * shadow * (1. - shadow) * (0.5 - shadow);
                }
            }
            if sine < 0.02 {
                // Even after sunset the bright sky lights slopes and
                // the outer leaves facing the warm strip of horizon.
                let dusk = smoothstep(-0.31, -0.18, sine) * (1. - smoothstep(-0.10, 0.02, sine));
                let level = shading - up * dot(shading, up);
                let band = saturate(0.48 + 0.48 * dot(level, sun));
                let warm = vec3f(2.15, 1.05, 0.55) * luminance(sky_fill);
                let horizon = select(band, 0.24 * band, grass && frame.ground.w < 0.);
                sky_fill = mix(sky_fill, warm, dusk * horizon * (1. - from_space));
                sky_fill += warm * (dusk * edge_light * (1. - from_space));
            }
            if grass { sky_fill *= 1. - 0.30 * grazing; }
        }
        shadow *= receiver.sun_cloud;
        if steps_far > 0. && hard_day < 1. {
            shadow = max(shadow, 0.5 * (1. - hard_day) * steps_far
                * (1. - smoothstep(0.3, 0.7, dot(normal, up))) * smoothstep(0., 0.1, sine));
        }
        // From space the ground map's shadows of an airless body are blotches wider than its craters.
        if from_space > 0. && universe.lights[0].extinction_top.w <= 0. { shadow = mix(shadow, max(shadow, 0.72), from_space); }
        transmitted = incident * albedo * (LEAF_TRANSMISSION / PI * backlight * shadow);
        if rim_light > 0. {
            let gold = vec3f(2.4, 1.05, 0.32) * luminance(albedo);
            transmitted += incident * gold * (rim_light * shadow / PI);
        }
        canopy = mix(1., openness, receiver.far_canopy);
    } else {
        // Legacy screen-space estimate for a crown, including its back faces.
        let through = mix(LEAF_THROUGH_CROWN, 1.0, select(shadow, 0.5, foliage_inside));
        transmitted = incident * albedo
            * (LEAF_TRANSMISSION / PI * backlight * through * openness);
        shadow = mix(shadow, select(CANOPY_SUN, ENCLOSED_SUN, enclosed), inside);
        canopy = mix(1.0, CANOPY_AMBIENT, inside) * select(1.0, ENCLOSED_AMBIENT, enclosed)
            * openness;
        if leaves && !foliage_inside {
            let open = mix(crown_openness(position + normal * 0.05), FAR_LEAF_OPEN, far_leaf);
            canopy *= mix(CROWN_SKY_MIN, 1.0, open)
                * mix(1.0, CROWN_UNDERSIDE, max(-dot(normal, up), 0.0));
            shadow *= mix(CROWN_SUN_MIN, 1.0, open);
        }
    }
    // Glossy surfaces (water, ice) mirror the sky, rough ones do not: the gloss falls from 1
    // at roughness 0 to none at 0.5, so leaves, grass, sand and bark reflect no sky (seen at a
    // grazing angle they would otherwise turn into grey-blue panes). Fresnel's rise towards
    // grazing angles is capped by the roughness, and nothing mirrors what lies below the
    // horizon.
    let gloss = select(
        pow(clamp((0.5 - roughness) / 0.5, 0.0, 1.0), 2.0),
        0.0,
        translucency > 0.0 || simple_surface,
    );
    // The sea of a cube body: rippled, with water's own reflectance and a darker body, so
    // that the near sea is deep and only the far, grazing sea mirrors the sky (see
    // ripple_tilt). The E2 scenes keep their mirror.
    let sea = cube_body() && gloss > 0.5 && metallic < 0.5 && dot(normal, up) > 0.9;
    // e5_eye_floor().y, also available in the standalone E4 program.
    let live_sea = sea && receiver.enabled && universe.lights[5].shadow.inner_slab.w > 0.;
    var sea_night = 0.;
    var sea_slope = 0.;
    var mirror_normal = normal;
    // The spread of the mirror image at a grazing angle (see SEA_SMEAR).
    var smear = 0.0;
    if sea {
        let q = frame.body.xyz + position;
        let plane = select(select(q.yz, q.zx, abs(up.y) > 0.5), q.xy, abs(up.z) > 0.5);
        let u_dir = select(select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(up.y) > 0.5), vec3<f32>(1.0, 0.0, 0.0), abs(up.z) > 0.5);
        let v_dir = select(select(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), abs(up.y) > 0.5), vec3<f32>(0.0, 1.0, 0.0), abs(up.z) > 0.5);
        let level_view = vec2<f32>(dot(to_eye, u_dir), dot(to_eye, v_dir));
        let along = level_view / max(length(level_view), 1e-4);
        var wave_facing = facing;
        if live_sea {
            let sine = dot(up, sun);
            sea_night = e5_sea_night(sine);
            // Use the full grazing footprint before either path starts
            // (moon at -6 degrees, sun at -1). Keep the twilight mirror.
            let path = 1. - smoothstep(-0.15, -0.10452846, sine) + smoothstep(-0.05, -0.01745, sine);
            wave_facing = mix(facing, max(abs(dot(up, to_eye)), 1e-4), path);
        }
        var tilt = ripple_tilt(plane, across, wave_facing, along);
        if live_sea {
            // Two long swells still break the path after the short trains
            // disappear. Even the longer swell is gone at 31 / 4 m per pixel.
            if across < 7.75 && camera_travel() < 7.75 {
                let swell = ripple_train(plane, vec2f(0.8, 0.6), 19., 1., across, wave_facing, along)
                          + ripple_train(plane, vec2f(-0.6, 0.8), 31., 4., across, wave_facing, along);
                sea_slope = -dot(tilt + 0.024 * swell, level_view);
            }
        }
        // Seen at a grazing angle the ripples no longer show one by one: what is left of
        // them is the smear of the mirror image along the view. One tilt per pixel instead
        // chopped the mirrored clouds into blocks (beauty review E3, round 3), so there the
        // ripples fade and the tilt along the view is drawn anew for every pixel and frame;
        // the accumulation turns it into the smear.
        let grazing = 1.0 - smoothstep(SEA_GRAZING.x, SEA_GRAZING.y, abs(dot(normal, to_eye)));
        tilt *= 1.0 - SEA_GRAZING_CALM * grazing;
        smear = SEA_SMEAR * grazing;
        mirror_normal = normalize(normal - u_dir * tilt.x - v_dir * tilt.y);
        albedo *= SEA_BODY;
    }
    let n_dot_v = max(dot(mirror_normal, to_eye), 1e-4);
    let f0 = mix(vec3<f32>(select(0.04, 0.02, sea)), albedo, metallic);
    let f_max = max(vec3<f32>(1.0 - roughness), f0);
    let fresnel = f0 + (f_max - f0) * pow(1.0 - n_dot_v, 5.0);
    let reflected = reflect(-to_eye, mirror_normal);
    let upward = clamp(1.0 + 3.0 * dot(reflected, up), 0.0, 1.0);
    // Each face mirrors its own sky: the sky is drawn around the camera's up, so the mirror
    // direction of the sky turns from the face's frame into the camera's.
    var sky_reflected = reflected;
    if cube_body() {
        sky_reflected = turned(reflected, up, frame.up.xyz);
    }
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
    // The live sea spreads the whole glint in its mirror, including this rough share.
    let specular = select(f0 * lobe * (1.0 - gloss) * max(n_dot_l, 0.0), vec3f(0.), live_sea);
    let direct = incident * (diffuse * kept * (lit * scattered) + specular * shadow);
    // The sun and the core of its glow in a mirror where the sun reaches the surface; the broad
    // glow around it belongs to the sky that the mirror shows anyway. Shadowed with the rest,
    // the glow drew a bright wedge along the border of the image on water in the shade of a
    // dusk scene, where the shadow march leaves the image and the sun counts as unhidden
    // (beauty review E2, round 6).
    var core: vec3f;
    if active_light {
        if !live_sea && !simple_surface && gloss > 0. && shadow * upward > 0. && any(incident > vec3f(0)) {
            core = incident * mirror_sun_core(position, reflected, mirror_normal, ndc, universe_mirror);
        }
    } else {
        core = sun_core(reflected);
    }
    let glint = core * mirror * (shadow * upward);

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
    var obscurance = 1.;
    if !receiver.enabled {
        obscurance = ambient_obscurance(pixel, depth, position, normal, fade_code);
        if wall {
            // The crease a wall stands in is the border of two LOD levels, not a place.
            obscurance = 1.0;
        }
        // Nor are the creases between the leaf blocks of a far canopy (see FAR_LEAF).
        obscurance = mix(obscurance, 1.0, far_leaf);
        if terrain {
            // Farther out the floor rises further (the relief's cavity darkens the gullies there).
            let floor = mix(
                STEP_AO_FLOOR,
                STEP_AO_FLOOR_FAR,
                smoothstep(STEP_AO_FAR, STEP_AO_FLOOR_FAR_FROM, distance),
            );
            obscurance = max(obscurance, floor * smoothstep(STEP_AO_NEAR, STEP_AO_FAR, distance));
        }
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
    var ambient: vec3f;
    if receiver.enabled && universe.header.w == 0u {
        // LICHT §6.5. E_sky / pi includes the receiver's sun elevation,
        // moon and airglow. The observer's daylight curve would attenuate
        // this irradiance a second time, even at full moon.
        let sky_share = mix(0.18, 1., 0.5 + 0.5 * facing_up);
        ambient = sky_fill * (sky_share * obscurance * canopy);
    } else {
        // Above the atmosphere the hemisphere sky light keeps a fifth (docs/STREAMING.md §6.9).
        let sky_light = frame.sky_light.rgb * (1.0 - 0.8 * frame.sky_sunset.w);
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
        if active_light { hemispheres *= universe_ambient(position); }
        ambient = hemispheres * (frame.light.y * obscurance * canopy);
    }
    var bounce = vec3f(1.);
    if receiver.enabled {
        bounce = e5_multi_bounce(receiver.gtao, albedo);
        // The clipmap spans 64 m. Its diffuse sky return is separate
        // from the lower hemisphere of a wall and from direct light.
        let open_sky = e5_sky_access(receiver.indirect.a, receiver.gtao, dot(normal, up));
        // Dust in direct sun keeps just a trace of diffuse sky and
        // ground bounce. Block light and planetshine remain independent.
        let fill = 1. - 0.98 * hard_day;
        ambient = ambient * e5_sky_return(open_sky, albedo, facing_up) * fill
            + receiver.indirect.rgb * p * bounce;
        if any(receiver.ground_return.rgb > vec3f(0.)) {
            // A diffuse side sees both hemispheres. Use the incident light
            // at this receiver's altitude (within a few metres of the tap),
            // but the shadow and reflectance of the actual neighbouring floor.
            let ground = receiver.ground_return;
            var source = incident * (max(dot(sun,up),0.) / PI);
            if receiver.moonlit {
                // The donor already evaluated the cosine for its own material.
                source = universe_extra(position, universe.lights[0].shine_dir.xyz, vec3f(1.)) * p;
            } else {
                source *= receiver.sun_cloud;
            }
            // The floor itself occludes the lower hemisphere in GTAO. Its
            // resolved direct light has already passed the floor shadow test.
            // The floor takes its diffuse sky light through the opening in front of the wall.
            let floor_sky = sky_fill * open_sky;
            ambient += ground.rgb * (ground.a * source + floor_sky) * fill;
        }
        if receiver.ray_light.a >= 0. {
            ambient = receiver.ray_light.rgb;
        }
    }
    var shine = select(1., receiver.visibility, receiver.enabled && receiver.moonlit);
    if receiver.traced { shine = receiver.ray_shadow.y; }
    // The sky a glossy surface mirrors is not obscured by the screen-space obscurance: water
    // along a shore or the border of the image took on its patches (beauty review E2, round 6).
    // The sea of a cube body is a glossy mirror: its ripples, seen or too small to see,
    // spread the mirrored direction, so it shows the clouds filtered over that cone instead
    // of one point of them per pixel (which the ripples scattered into hard white and blue
    // cells; beauty review E3, round 4).
    var mirrored = vec3f(0);
    if !simple_surface {
        let blur = select(0.0, RIPPLE_RMS + smear, sea);
        var mirrored_sky = vec3f(0.);
        if receiver.enabled {
            if any(mirror > vec3f(0.)) && upward > 0. {
                mirrored_sky = e5_mirror_air(reflection_table, sky_reflected, up);
                let local = smoothstep(MIRROR_CLOUD_FACE.x, MIRROR_CLOUD_FACE.y, dot(up,frame.up.xyz));
                if receiver.clouds && local > 0. {
                    var reflected_cloud: vec4f;
                    // In a live frame ice reads the sea's table too. Its own evaluation per pixel took
                    // a third of the pass, and frozen water is no polished mirror.
                    if sea || e5_weather_code(0u) != 0u {
                        let uv = atmosphere_sky_uv(sky_reflected, universe.air.up_column.xyz);
                        reflected_cloud = atmosphere_sky_load(cloud_table, uv);
                    } else {
                        reflected_cloud = e5_still_clouds(sky_reflected, mirrored_sky);
                    }
                    mirrored_sky = mirrored_sky * mix(1., reflected_cloud.a, local)
                        + reflected_cloud.rgb * local;
                }
                if live_sea {
                    mirrored_sky = e5_sea_sky(mirrored_sky, up, reflected, sea_slope, 1. / frame.raster.z,
                        sea_night, beam, shadow, shine, cloud_table, select(0., local, receiver.clouds));
                }
            }
        } else {
            mirrored_sky = glossy_sky(sky_reflected, false, blur);
        }
        if cube_body() && !receiver.enabled {
            // The clouds are a layer over the camera's face. A sea that mirrors them at a grazing
            // angle of its own face, or the sea of another face, stretched them into white
            // streaks that ran towards the vanishing point like speed lines (beauty review E3,
            // round 3): there the mirror shows the sky without them.
            let risen = smoothstep(MIRROR_CLOUD_RISE.x, MIRROR_CLOUD_RISE.y, dot(reflected, up));
            let own = smoothstep(MIRROR_CLOUD_FACE.x, MIRROR_CLOUD_FACE.y, dot(up, frame.up.xyz));
            mirrored_sky = mix(sky(sky_reflected, false) * sky_gain(), mirrored_sky, risen * own);
        }
        if receiver.enabled {
            // The directional sky already contains the forward-scattering halo.
            mirrored = mirrored_sky * mirror * upward * bounce * receiver.indirect.a;
        } else {
            mirrored = (mirrored_sky + sun_halo(reflected) * sky_gain()) * mirror * upward * bounce;
        }
    }
    // At night the diffuse eye floor can drown out a high, bright moon.
    // Trade some of that fill for cool, directional light. The moon's
    // phase, height and actual caster visibility still control the beam.
    var shine_albedo = albedo;
    if time_light.y && receiver.enabled && receiver.air && receiver.moonlit &&
        (ground || leaves) && from_space < 1. && dot(up, sun) < -0.16 &&
        dot(up, universe.lights[0].shine_dir.xyz) > 0. {
        let power = luminance(universe.lights[0].shine_rgb.rgb) * p / PI;
        let moon = smoothstep(0., 0.035, power) * smoothstep(0., 0.4, dot(up, universe.lights[0].shine_dir.xyz));
        let night = moon * (1. - smoothstep(-0.34, -0.16, dot(up, sun))) * (1. - from_space);
        // Lose the green of daylight before applying the cool light. Halve
        // the colour contrast about equal luminance and ease the gain.
        let painted = frame.ground.w < 0.;
        let fill = select(vec3f(0.21, 0.32, 0.58), vec3f(0.12, 0.15, 0.22), painted);
        let beam_tint = select(vec3f(1.48, 2.12, 2.94), vec3f(1.41, 1.66, 1.99), painted);
        albedo = mix(albedo, vec3f(luminance(albedo)), select(0.68, 0.90, painted) * night);
        ambient *= mix(vec3f(1.), fill, night);
        let bank = select(1., mix(select(0.18, 0.42, painted), 1., abs(dot(normal, up))), terrain);
        shine_albedo = albedo * mix(vec3f(1.), beam_tint * bank, night);
        // Keep the grazing bank distinct from its lit lip under partial cover.
        if painted { shine = mix(shine, shine * shine, night); }
    }
    var color = direct + transmitted + kept * albedo * (1.0 - 0.5 * metallic) * ambient
        + mirrored + glint + albedo * emissive;
    if active_light && (universe.header.w != 0u || any(universe.lights[0].shine_rgb.rgb > vec3f(0.))) {
        var source_normal = normal;
        if receiver.enabled && receiver.moonlit && grass && universe.header.w == 0u {
            // A beam-normal sample retains horizon and body visibility without
            // dividing by a vanishing cosine at the terminator. Apply the
            // blade response exactly once, with the original caster visibility.
            let moon = universe.lights[0].shine_dir.xyz;
            source_normal = moon;
            shine *= e5_grass_cosine(shading, up, moon, riser_cap);
        }
        color += universe_extra(position, source_normal, shine_albedo) * p * shine;
    }

    if receiver.enabled {
        color = e5_night_face(0u, up, albedo, color, p);
        if live_sea { color = e5_sea_colour(color, sea_night); }
        color = color * receiver.transmission + receiver.scatter;
        // Blend complete surface estimates. The orbital one already has
        // own haze, so both endpoints see exactly one air column.
        if orbital_weight > 0. { color = mix(color, orbital.rgb, orbital_weight); }
        // The aerial pass already laid the clouds in front of this receiver over its air.
        return vec4f(color, alpha);
    }

    var fog = fog_amount(position, distance) * air();
    if cube_body() {
        let same = dot(cube_up_smooth(frame.body.xyz + position), frame.up.xyz);
        let other = 1.0 - smoothstep(FOG_OTHER_FACE.x, FOG_OTHER_FACE.y, same);
        fog = min(fog, mix(1.0, FOG_OTHER_FACE_MAX, other));
    }
    color = mix(color, fog_color(-to_eye, distance), fog);
    if cube_body() {
        color = thin_air(color, position, -to_eye, distance);
    }
    if active_light && orbital_weight > 0. {
        return mix(vec4f(color,alpha), orbital, orbital_weight);
    }
    return vec4<f32>(color, alpha);
}
