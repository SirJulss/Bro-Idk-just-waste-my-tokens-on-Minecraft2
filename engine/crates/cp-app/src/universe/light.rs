use super::{
    UniverseCamera, ViewMode, Worlds,
    represent::{fade, pixels},
    smooth,
};
use crate::scene::generators::LANDMARK_BODY;
use crate::scene::sky::{Sun, daylight};
use cp_core::{
    frames::BodyFrame,
    ids::{BodyId, GridId},
    math::{DQuat, DVec3, Vec3},
};
use cp_render::{
    atmosphere::SkyIrradiance,
    bodies::{CameraAir, LightRecord, OccluderRecord, SelfShadow, UniverseData},
    sky::{SkyFrame, SkyPoint},
    voxel::Lighting,
};
use cp_universe::{CubeDef, CubeGravityShape, PARSEC, SOLAR_CONSTANT, lambert_cube_flux};
const SCALE: f64 = 4.0 / SOLAR_CONSTANT;
fn row(v: DVec3, w: f64) -> [f32; 4] {
    v.as_vec3().extend(w as f32).to_array()
}
fn air_mass(e: f64) -> f64 {
    let e = e.max(-2.0);
    1.0 / (e.to_radians().sin() + 0.50572 * (e + 6.07995).powf(-1.6364)).max(0.02)
}
/// E5 optics only. The E4 light records and their solar column stay unchanged.
pub(super) fn medium(
    worlds: &Worlds,
    env: Option<BodyId>,
) -> Result<cp_render::atmosphere::Medium, crate::Failure> {
    body_medium(&worlds.sys, env)
}

fn body_medium(
    sys: &cp_universe::SystemDef,
    env: Option<BodyId>,
) -> Result<cp_render::atmosphere::Medium, crate::Failure> {
    let Some((id, air)) = env.and_then(|id| sys.atmosphere(id).map(|air| (id, air))) else {
        return Ok(cp_render::atmosphere::Medium::default());
    };
    let def = air.def();
    cp_render::atmosphere::Profile {
        top: def.top,
        scale_height: def.scale_height,
        taper: def.taper,
        extinction: def.extinction,
        rayleigh: def.rayleigh,
        mie: def.mie,
        mie_g: def.mie_g,
        absorption: def.absorption,
        tint: def.tint,
    }
    .medium()
    .map(|m| m.with_reference_radius(sys.body(id).reference_radius()))
    .map_err(super::failure)
}
// The new Mie tint belongs to E5 optics. Preserve the previous default
// palette for E4, and the legacy tint-only form in older external packs.
fn legacy_haze(def: &cp_universe::AtmosphereDef) -> [f64; 3] {
    const E4: [f64; 3] = [0.45, 0.62, 0.90];
    if def.rayleigh.is_some() && def.mie.is_some() && def.absorption.is_some() {
        E4
    } else {
        def.tint.unwrap_or(E4)
    }
}

/// Unit-irradiance haze palettes and field meter tables, prepared on entering E5.
/// No scene-global palette, file reads or quadrature on the rendering path.
pub(super) struct FarHaze {
    colours: Vec<[[f32; 3]; 16]>,
    packed: Vec<[[u32; 4]; 3]>,
    sky: Vec<SkyIrradiance>,
}
impl FarHaze {
    pub(super) fn load(world: &Worlds) -> Result<Self, crate::Failure> {
        Self::for_system(&world.sys)
    }

    fn for_system(sys: &cp_universe::SystemDef) -> Result<Self, crate::Failure> {
        let mut colours = vec![[[0.; 3]; 16]; sys.ids().count()];
        let mut sky: Vec<_> = sys.ids().map(|_| SkyIrradiance::default()).collect();
        for id in sys.ids() {
            let Some(air) = sys.atmosphere(id) else {
                continue;
            };
            let medium = body_medium(sys, Some(id))?;
            colours[id.index()] = medium.far_haze();
            let columns = std::array::from_fn(|i| {
                f64::from(air.column_fraction(air.def().top * i as f64 / 15.) as f32)
            });
            sky[id.index()] = SkyIrradiance::new(medium, columns);
        }
        let packed = colours
            .iter()
            .map(|palette| {
                std::array::from_fn(|c| {
                    std::array::from_fn(|group| {
                        u32::from_le_bytes(std::array::from_fn(|lane| {
                            let tint = Self::tint(Vec3::from_array(palette[group * 4 + lane]));
                            (tint[c] * 255.).round() as u8
                        }))
                    })
                })
            })
            .collect();
        Ok(Self {
            colours,
            packed,
            sky,
        })
    }

    // Exactly three vec4<u32> rows in the spare tail of each LightRecord.
    // The slot's solar irradiance supplies the magnitude, so unorm8 covers
    // the whole chromatic range at a precision of half a code or better.
    fn packed(&self, id: BodyId) -> [[u32; 4]; 3] {
        self.packed[id.index()]
    }

    fn colour(&self, id: BodyId, sine: f32) -> [f32; 3] {
        let palette = &self.colours[id.index()];
        let u = (sine.clamp(-1., 1.).asin().to_degrees() + 90.) / 12.;
        let lower = (u as usize).min(15);
        let a = Vec3::from_array(palette[lower]);
        let b = Vec3::from_array(palette[(lower + 1).min(15)]);
        Self::tint(a.lerp(b, u.fract()))
    }

    fn tint(value: Vec3) -> [f32; 3] {
        // A neutral atmosphere has three bright channels. Matching the
        // strongest channel of the former blue palette would give it
        // extra integrated flux during the switch to its own haze.
        // Preserve the broadband reference or the gamut, whichever
        // binds first. One scale factor retains the scattering colour.
        let luma = Vec3::new(0.2126, 0.7152, 0.0722);
        let reference = Vec3::new(0.45, 0.62, 0.90).dot(luma);
        let scale =
            (reference / value.dot(luma).max(1e-20)).min(value.max_element().max(1e-20).recip());
        (value * scale).to_array()
    }

    fn apply(
        &self,
        light: &mut LightFrame,
        ids: impl Iterator<Item = BodyId>,
        env: Option<BodyId>,
    ) {
        for (index, id) in ids.enumerate() {
            let slot = super::slot(index, id, env);
            let record = &mut light.data.lights[slot];
            if record.extinction_top[3] <= 0. {
                continue;
            }
            // L17 starts before the observer releases the environment. The
            // prefiltered surface must use the same palette on both sides.
            record.reserved = self.packed(id);
            if slot == 0 {
                continue;
            }
            let [x, y, z, _] = record.centre_radius;
            let to_camera = -Vec3::new(x, y, z).normalize_or_zero();
            let [x, y, z, _] = record.sun_angle;
            let sun = Vec3::new(x, y, z);
            let tint = self.colour(id, to_camera.dot(sun));
            for (i, c) in tint.into_iter().enumerate() {
                record.haze[i] = c * record.solar_rgb[i] * 0.25;
            }
        }
    }
}
/// Per-scene tables shared by the rendered frame and its measurement replays.
/// Keep the original root-material snapshot of each probe independent of residency.
pub(super) struct Layers {
    pub clouds: super::clouds::CloudTable,
    pub haze: FarHaze,
}
impl Layers {
    fn pack(
        &self,
        frame: &mut LightFrame,
        sys: &cp_universe::SystemDef,
        ids: impl Iterator<Item = BodyId>,
        env: Option<BodyId>,
        clouds_enabled: bool,
    ) {
        self.clouds.apply(frame, sys, env, clouds_enabled);
        // All E5 cloud passes share the existing 8 KiB universe binding.
        // Sample the CPU twin of the terrain LUT at the layer midpoint,
        // retaining all sixteen elevation bins, including twilight. One
        // height per layer approximates the vertical variation of skylight.
        let rows = &mut frame.data.reserved_tail;
        rows[2..14].fill([0; 4]);
        let [base, top, coverage, _] = rows[0].map(f32::from_bits);
        if let Some(id) = env.filter(|_| coverage > 0.) {
            let sky = &self.haze.sky[id.index()];
            let height = f64::from(base + top) * 0.5;
            for i in 0..16 {
                let sine = 2. * i as f64 / 15. - 1.;
                for (channel, flux) in sky.sample(height, sine).into_iter().enumerate() {
                    rows[2 + 4 * channel + i / 4][i % 4] = (flux as f32).to_bits();
                }
            }
        }
        self.haze.apply(frame, ids, env);
        frame.apply_e5_reflector_angles();
    }

    pub(super) fn prepare(
        &self,
        frame: &mut LightFrame,
        world: &Worlds,
        env: Option<BodyId>,
        mode: &ViewMode,
        renderer: &mut cp_render::voxel::VoxelRenderer,
    ) -> Result<(), crate::Failure> {
        self.pack(
            frame,
            &world.sys,
            world.worlds.iter().map(|w| w.id),
            env,
            renderer.render_settings().clouds,
        );
        renderer.set_medium(medium(world, env)?, super::frame::allows_haze(mode));
        Ok(())
    }
}

pub(super) fn exposure(old: f64, target: f64, dt: f64) -> f64 {
    if old <= 0.0 {
        return target;
    }
    let tau = if target < old { 0.25 } else { 1.5 };
    (target.ln() + (old.ln() - target.ln()) * (-dt.max(0.0) / tau).exp()).exp()
}

/// The brightness caps of resolved bodies (beauty round 1, action 1), as the pre-exposed Rec. 709
/// luminance of a body's brightest sunlit face. A sunlit body small in the frame, or in front of
/// black space or a night sky, otherwise takes the exposure of the dark field around it, and its
/// faces clip to the white top of AgX's curve without colour or contrast.
///
/// The field meter's cap (a): wherever the field meter sets the exposure, P is at most what shows
/// the brightest resolved body's brightest face at this level, about middle grey to 1.3 stops
/// above it. Heimat's portrait (shot 34) shows its faces at 0.51 and the flyover (shot 32) at
/// 0.24; at this level Heimat's sea from orbit reads as in the flyover and nothing of Heimat
/// clips, and the portrait loses about 6 codes.
const RESOLVED_FIELD_LIT: f64 = 0.45;
/// A far body's own cap (b): where the exposure stays with the field around it (the ground at
/// night, the ground and the sky at dusk), its whole light stays at or below this level, which
/// shows the full moon's disc at about three quarters of AgX's display white (display-linear
/// 0.75 in the mean over its pixels, its brightest face at about 238 codes): the moon over a
/// moonlit landscape stays the brightest thing in the image, some 30 times the landscape, and
/// keeps the colours of its surface without clipping. By day and at dusk the cap leaves Kiesel
/// as it is.
const RESOLVED_OWN_LIT: f64 = 2.7;
/// The dark-adapted exposure of the diffuse night sky (beauty round 1, action 6): where a planet-lit
/// or moonlit night holds P lower, the eye still sees the Milky Way and the night floor as if
/// adapted to this; stars, points and the ground keep P. It is the exposure of the eye in space
/// far from every body (shot 18), 1.9 stops below §6.5's moon- and planet-free night (3.7e6): at
/// 3.7e6 the band behind the stars of U16's dark instant rose 46-fold and the CPU pre-report
/// predicted its pan at 2.07 % (gate 2 %); at 1e6 it predicts 0.97 % with more detections.
const DARK_EXPOSURE: f64 = 1e6;
/// The dark-adapted night floor: 1.5 times §6.5's floor at the dark-adapted exposure as the
/// sky pass shows it (past its dusk hold `sky_gain`, 1/4.1 at night), the airglow a dark-adapted
/// eye picks out, in night vision's blue-grey (luminance-normalised). It lifts the background
/// colours as a soft lower bound, (c⁴ + F⁴)^¼ per channel: a sky darker than it shows it, and a
/// moonlit sky, brighter than it, keeps its light and colour. The physical floor of §6.5 stays
/// neutral and single. Round 1's twice the floor laid a grey-blue veil of about 22 codes over the
/// whole sky (beauty round 2, O5); at 1.5 times, with the panorama's contrast
/// ([`DIFFUSE_CONTRAST`]), the sky beside the band shows at 10 to 12 codes.
const DARK_FLOOR: (f64, [f32; 3]) = (1.5, [0.686, 1.003, 1.901]);
/// The dark-adapted panorama's contrast (beauty round 2, O5): at night the eye picks the band out
/// of the diffuse light around it, so below [`DIFFUSE_REFERENCE`] the panorama's radiance falls by
/// `(L / reference)^DIFFUSE_CONTRAST`: the faint glow beside the band fades, the band narrows and
/// its dust lanes deepen (in shot 3 the lanes lie about 30 % below the band around them, 10 %
/// before); at and above the reference the band keeps its dark-adapted light. It fades with the
/// dark adaptation.
const DIFFUSE_CONTRAST: f64 = 2.0;
/// The panorama luminance (lighting units, before any gain) at and above which the dark-adapted
/// panorama keeps its contrast: about the band's light where it crosses the night view of shot 3
/// (0.02 at the dark-adapted exposure P_dark); the bulge of the galactic centre is up to 50 times
/// brighter and keeps its light.
pub(super) const DIFFUSE_REFERENCE: f32 = 2e-8;
/// The night floor of §6.5 (lighting units).
const NIGHT_FLOOR: f64 = 6e-9;
/// The moonlight in the zenith colour, in multiples of §6.5's floor, over which a moonlit sky
/// takes the dark adaptation back: it holds fully up to twice the floor and is gone at 20 times
/// it, about a quarter moon's sky. A moonlit sky keeps the eye at P, as Kiesel's full sky
/// (about 3000 times the floor) and half sky (about 300 times) did before; a sky darkened by
/// Kiesel's eclipse or a thin crescent gets the dark-adapted sky.
const MOONLIT_SKY: (f64, f64) = (2.0, 20.0);

/// The level of the dark-adapted floor in the background colours (pre-exposed, before the sky
/// pass's `sky_gain`) at the sun's `elevation`, the exposure `p` and the adaptation
/// max(1, P_dark / P) `adapted`: DARK_FLOOR times §6.5's floor at the dark-adapted exposure, as
/// the sky pass shows it.
fn dark_floor(elevation: f64, p: f32, adapted: f64, sky_gain: f32) -> f32 {
    let physical = NIGHT_FLOOR * (1.0 - smooth(-20.0, -6.0, elevation)) * f64::from(p);
    (physical * DARK_FLOOR.0 * adapted / f64::from(sky_gain)) as f32
}

/// A colour `c` lifted to at least about `floor` per channel, (c⁴ + F⁴)^¼: a channel well above
/// the floor keeps its value, one well below shows the floor.
fn soft_floor(c: Vec3, floor: Vec3) -> Vec3 {
    let fourth = |v: f32| (v * v) * (v * v);
    Vec3::from_array(core::array::from_fn(|i| {
        (fourth(c[i]) + fourth(floor[i])).sqrt().sqrt()
    }))
}

/// The colour of the horizon's ring in a total eclipse (§6.3): the low sun's orange of the
/// daylight model (`scene::sky`, [2.0, 0.95, 0.35]), luminance-normalised.
const TOTALITY_RING: [f32; 3] = [1.770_05, 0.840_78, 0.309_76];
/// How far an eclipse may raise the exposure of the live eye on the ground over the exposure
/// the same view takes without it (beauty round 1, action 8): the eye does not adapt to the
/// minutes of totality, so the darkening stays visible. Shot 5's totality rose 8.1-fold; at 3.5
/// its zenith keeps less than half its luminance.
const ECLIPSE_EXPOSURE_RISE: f64 = 3.5;

/// Edge-on sizes (px) over which both caps fade in: points below 4 px keep the flux the field
/// gives them, and a cap holds fully from 10 px, where the cube or the terrain shows faces (§2.3,
/// §6.6). In between a cap relaxes in inverse proportion to its weight.
const RESOLVED_PX: (f64, f64) = (4.0, 10.0);
/// The share of the frame (edge-on size squared over the frame's area) over which the field
/// meter's cap (a) fades in (beauty round 2, O1). A body that covers less than 0.002 % of the
/// frame, a 6.4 px square at 1080 lines, is a spot of light: its cap darkened the whole frame for
/// a few pixels (Thalassa's 6 px disc took Kiesel's near face in the approach, shot 13, from 141
/// to 7 codes). From 0.01 %, a 14 px square, the disc counts fully, as Kiesel does beside Heimat
/// from 300 km and on the map (shots 17 and 20, 14 and 22 px), where it holds Heimat's sea at
/// round 1's look; a band starting at 0.05 % would drop Kiesel there and brighten Heimat 1.9-fold.
/// In between the cap relaxes in inverse proportion to its weight. Glacia's 8 px disc beside
/// Heimat now weighs 5 %: from 60 km over the eclipse (shot 6) Heimat's own cap sets P, 1.5 times
/// the exposure Glacia held, and the sea shows at 102/161/217 instead of 84/143/202, unclipped.
const RESOLVED_SHARE: (f64, f64) = (2e-5, 1e-4);
/// A small disc's own cap (b) (beauty round 2, O8): up to [`DISC_PX`]`.0` of edge-on size the
/// brightest face of a far body over a night landscape shows at most at this level, about 200 of
/// 255 codes, where a planet's disc keeps its tint (at RESOLVED_OWN_LIT Glacia's 8 px disc in
/// shot 7 read as a white tile at 245 codes); from [`DISC_PX`]`.1` the moon's cap
/// RESOLVED_OWN_LIT holds, geometrically in between.
const RESOLVED_DISC_LIT: f64 = 0.7;
/// Edge-on sizes (px) over which a far body's own cap rises from the disc's to the moon's level.
const DISC_PX: (f64, f64) = (16.0, 32.0);
/// How an eclipse shows on a far body under its own cap (beauty round 2, O2): where the eclipse
/// dims the light the eye receives from the body by d (with §6.3's umbral glow), the eye sees the
/// capped body dimmed by d^ECLIPSE_PERCEIVED, never brighter than without the cap. The cap holds a
/// sunlit Kiesel over the night landscape at a 1/600th of its light; applied to the eclipsed light
/// the same factor left the copper of totality (d = 0.0018) at a few codes (shot 7: the inner face
/// 21/18/30 against a sky of 16/21/32). At d^0.6 the totality reads at 2.3 % of the full moon's
/// level, within U14's 10 % for the physical light; a partial phase that halves the light shows at
/// two thirds.
const ECLIPSE_PERCEIVED: f64 = 0.6;
/// The sun's elevation (degrees) over which the eye on airless ground turns from the field meter
/// to the ground it stands on (beauty round 2, O4): night once the sun is two degrees below the
/// horizon, day while it stands above it.
const AIRLESS_NIGHT: (f64, f64) = (-2.0, 0.0);

/// The Rec. 709 luminance (lighting units, before exposure) of the brightest sunlit face of a
/// Lambert cube that the eye sees: face albedos `faces` (+X, −X, +Y, −Y, +Z, −Z) through the
/// camera's air `air`, the body's `orientation`, unit directions from its centre to the sun and to
/// the eye, and the irradiance at the body without eclipses (so an eclipse still darkens the body
/// under a cap). A face seen at a grazing angle counts in proportion as it turns into view, so the
/// value changes continuously with the pose. Zero when the eye sees no sunlit face.
fn brightest_face(
    faces: &[DVec3; 6],
    air: DVec3,
    orientation: DQuat,
    to_sun: DVec3,
    to_eye: DVec3,
    irradiance: f64,
) -> f64 {
    let sun = orientation.conjugate() * to_sun;
    let eye = orientation.conjugate() * to_eye;
    let luminance = DVec3::new(0.2126, 0.7152, 0.0722);
    (0..6)
        .map(|k| {
            let sign = if k % 2 == 0 { 1.0 } else { -1.0 };
            let (lit, seen) = (sun[k / 2] * sign, eye[k / 2] * sign);
            (faces[k] * air).dot(luminance) * irradiance * lit.max(0.0) / std::f64::consts::PI
                * smooth(0.0, 0.15, seen)
        })
        .fold(0.0, f64::max)
}

/// The weight with which a cap holds at edge-on size `size` (px).
fn resolved_weight(size: f64) -> f64 {
    smooth(RESOLVED_PX.0, RESOLVED_PX.1, size)
}

// LICHT §6.5. The value in rim.z is luminance before the observer's air
// and exposure. A point has no resolved night side. On slot 0 the existing
// surface/orbit hand-over suppresses perception light on the ground.
fn night_face_target(lit: f64, size: f64, orbital: f64) -> f64 {
    0.02 * lit * resolved_weight(size) * orbital
}

// The analytic hull and the terrain shader use the same unexposed floor.
// Add only the missing light, preserving stronger planetshine and emission.
fn night_face(radiance: DVec3, albedo: DVec3, sun_sine: f64, target: f64) -> DVec3 {
    if target <= 0. || sun_sine >= 0.1 {
        return radiance;
    }
    let luma = DVec3::new(0.2126, 0.7152, 0.0722);
    let missing = (target * (1. - smooth(0., 0.1, sun_sine)) - radiance.dot(luma)).max(0.);
    let tint = DVec3::ONE.lerp(albedo, 0.65);
    radiance + tint * (missing / tint.dot(luma))
}

// Match the receiver's order, even during a total eclipse. A live cube
// with a nonzero target carries its final light in far_faces.rgb.
fn resolved_cube_light(
    direct: DVec3,
    albedo: DVec3,
    sun_sine: f64,
    floor: f64,
    visibility: f64,
) -> DVec3 {
    night_face(direct * visibility, albedo, sun_sine, floor)
}

/// The weight of the field meter's cap (a) for a body of edge-on size `size` (px) in a frame of
/// `width` × `height` pixels: its share of the frame (O1).
fn share_weight(size: f64, width: u32, height: u32) -> f64 {
    let area = f64::from(width) * f64::from(height.max(1));
    smooth(RESOLVED_SHARE.0, RESOLVED_SHARE.1, size * size / area)
}

/// The level of a far body's own cap (b) at edge-on size `size` (px): [`RESOLVED_DISC_LIT`] for a
/// planet's small disc, [`RESOLVED_OWN_LIT`] for the moon (O8).
fn own_level(size: f64) -> f64 {
    RESOLVED_DISC_LIT
        * (RESOLVED_OWN_LIT / RESOLVED_DISC_LIT).powf(smooth(DISC_PX.0, DISC_PX.1, size))
}

/// The factor on a far body's own light under its cap (b): `lit` from [`brightest_face`],
/// pre-exposed by `p`, shows at most at [`own_level`] divided by the size weight, so the cap
/// relaxes continuously towards a point, which keeps its flux.
fn resolved_factor(lit: f64, p: f64, size: f64) -> f64 {
    let level = own_level(size);
    let shown = lit * p * resolved_weight(size);
    if shown <= level { 1.0 } else { level / shown }
}

/// The factor on a capped far body's light in an eclipse that dims it by `dimming` (O2): the cap's
/// `factor` times `dimming^(ECLIPSE_PERCEIVED − 1)`, at most 1, so the eye sees the capped body
/// dimmed by `dimming^ECLIPSE_PERCEIVED`; an uncapped body (factor 1) keeps the physical dimming.
fn eclipsed_factor(factor: f64, dimming: f64) -> f64 {
    if factor >= 1.0 || dimming >= 1.0 || dimming <= 0.0 {
        return factor.min(1.0);
    }
    (factor * dimming.powf(ECLIPSE_PERCEIVED - 1.0)).min(1.0)
}
/// Outside the convex hull of the two bounding spheres enlarged by the candidate radius.
fn possible(receiver: DVec3, r: f64, star: DVec3, s: f64, p: DVec3, b: f64) -> bool {
    let v = star - receiver;
    let offset = p - receiver;
    let slope = s - r;
    let denom = v.length_squared() - slope * slope;
    let t = if denom > 0.0 {
        ((v.dot(offset) + (r + b) * slope) / denom).clamp(0.0, 1.0)
    } else if r >= s {
        0.0
    } else {
        1.0
    };
    (offset - t * v).length_squared() <= (r + b + t * slope).powi(2)
}
/// The rectangular view frustum of a camera, as unit axes in one frame.
struct ViewAxes {
    forward: DVec3,
    right: DVec3,
    up: DVec3,
    half_fov: f64,
    aspect: f64,
}
impl ViewAxes {
    /// How far the direction `d` lies outside the frame, in radians of the larger
    /// of the horizontal and vertical excess; negative or zero inside.
    fn outside(&self, d: DVec3) -> f64 {
        let z = self.forward.dot(d);
        if z <= 0.0 {
            return std::f64::consts::PI;
        }
        let half_width = (self.half_fov.tan() * self.aspect).atan();
        ((self.right.dot(d).abs() / z).atan() - half_width)
            .max((self.up.dot(d).abs() / z).atan() - self.half_fov)
    }
}
fn sky_colour(day: Vec3, moon: Vec3, elevation: f64, eclipse: f64, irradiance: f64) -> Vec3 {
    let mix = smooth(-20.0, -6.0, elevation);
    (Vec3::splat(NIGHT_FLOOR as f32) + moon) * ((1.0 - mix) as f32)
        + day * (mix * eclipse * irradiance / 4.0) as f32
}

/// The sunlight body `o` reflects towards the observer, per RGB channel in the runtime's units:
/// the Lambert cube of its six face albedos `faces` (the measured D19 faces once all eight root
/// chunks have contributed, `albedo · tint` before; L28, L32 (10)). The faces carry the body's
/// colour, so no second tint applies.
fn face_reflected_flux(
    sys: &cp_universe::SystemDef,
    f: &[BodyFrame],
    faces: &[DVec3; 6],
    o: &cp_universe::BodyLight,
) -> DVec3 {
    let body = f[o.body.index()];
    let star = f[sys.root().index()];
    DVec3::from_array(core::array::from_fn(|k| {
        lambert_cube_flux(
            faces.map(|rgb| rgb[k]),
            sys.body(o.body).reference_radius(),
            body.orientation,
            star.position - body.position,
            -o.direction,
            sys.irradiance(f, body.position) * SCALE,
            o.distance,
        )
    })) * o.sun_visible
}

/// The six face albedos of every body, indexed by body. `measured` gives the cached D19 faces
/// of a body with a voxel world (its argument is the fallback `albedo · tint` of the system
/// file); a body without one keeps that fallback for its reflected light (L32 (10)). The root
/// star reflects nothing.
fn body_albedos(
    sys: &cp_universe::SystemDef,
    measured: impl Fn(BodyId, DVec3) -> Option<[DVec3; 6]>,
) -> Vec<[DVec3; 6]> {
    sys.ids()
        .map(|id| {
            if id == sys.root() {
                return [DVec3::ZERO; 6];
            }
            let photo = sys.photometry(id);
            let fallback = DVec3::from_array(photo.tint) * photo.albedo;
            measured(id, fallback).unwrap_or([fallback; 6])
        })
        .collect()
}

/// The night sky and the reflected terrain light of L26 (1): every reflector above the horizon
/// lights the terrain, only Kiesel colours the sky. `reflected_flux` is a reflector's RGB flux
/// at the eye (`face_reflected_flux`), which already carries the body's colour. With the
/// lighting comes the moonlight the zenith colour receives (Kiesel's, before the night mix).
#[allow(clippy::too_many_arguments)] // the sky's inputs, as `calculate_controlled` has them
fn sky_lighting(
    sys: &cp_universe::SystemDef,
    objects: &[cp_universe::BodyLight],
    reflected_flux: impl Fn(&cp_universe::BodyLight) -> DVec3,
    env: Option<BodyId>,
    up: DVec3,
    elevation: f64,
    visible: f64,
    irradiance: f64,
) -> (Lighting, Vec3) {
    let mut l = daylight(Sun {
        elevation_deg: elevation,
        azimuth_deg: 0.0,
    });
    let mut indirect = [Vec3::ZERO; 5];
    let kiesel = sys.find("cubeplanet:kiesel");
    for obj in objects
        .iter()
        .filter(|o| o.body != sys.root() && Some(o.body) != env && up.dot(o.direction) > 0.0)
    {
        let reflected = daylight(Sun {
            elevation_deg: up.dot(obj.direction).clamp(0.0, 1.0).asin().to_degrees(),
            azimuth_deg: 0.0,
        });
        let flux = reflected_flux(obj).as_vec3() * 0.25;
        let colours = [
            reflected.sky_zenith,
            reflected.sky_horizon,
            reflected.sky_sunset,
            reflected.sky_light,
            reflected.ground,
        ];
        let gain = smooth(0.0, 0.05, up.dot(obj.direction)) as f32;
        // The three sky colours receive moonlight. All reflectors still light terrain.
        let first = if Some(obj.body) == kiesel { 0 } else { 3 };
        for (sum, c) in indirect[first..].iter_mut().zip(&colours[first..]) {
            *sum += *c * flux * gain;
        }
    }
    // (action 8) In an eclipse the horizon keeps the light scattered in from beyond the shadow:
    // the 30 % of the horizon colours that remain as f → 0 turn to the sunset's orange at the
    // same luminance, a warm ring all round the horizon (§6.3).
    let f = visible as f32;
    let ring = |day: Vec3| {
        let lum = day.dot(Vec3::new(0.2126, 0.7152, 0.0722));
        (day * f + Vec3::from_array(TOTALITY_RING) * (0.3 * lum * (1.0 - f))) / (0.3 + 0.7 * f)
    };
    l.sky_horizon = ring(l.sky_horizon);
    l.sky_sunset = ring(l.sky_sunset);
    for ((channel, night), factor) in [
        &mut l.sky_zenith,
        &mut l.sky_horizon,
        &mut l.sky_sunset,
        &mut l.sky_light,
        &mut l.ground,
    ]
    .into_iter()
    .zip(indirect)
    .zip([
        0.02 + 0.98 * visible,
        0.3 + 0.7 * visible,
        0.3 + 0.7 * visible,
        0.02 + 0.98 * visible,
        visible,
    ]) {
        *channel = sky_colour(*channel, night, elevation, factor, irradiance);
    }
    (l, indirect[0])
}

pub(super) struct LightFrame {
    pub data: UniverseData,
    // Keep these out of the E4 upload. Each angle belongs to the exact
    // reflector whose direction and flux won the light slot's selection.
    reflector_angles: [f32; cp_render::bodies::MAX_LIGHT_SLOTS],
    pub lighting: Lighting,
    pub diffuse_gain: f32,
    /// The panorama's contrast exponent ([`DIFFUSE_CONTRAST`] at night, 0 otherwise), with the
    /// reference [`DIFFUSE_REFERENCE`].
    pub diffuse_contrast: f32,
    pub sky: SkyFrame,
    /// Local dark adaptation on airless ground. Kept out of the exposure meter.
    pub local_rod_weight: f32,
    pub space: f32,
    pub clouds: f32,
}
impl LightFrame {
    /// E5 night cascades need the angular radius in radians. Call only
    /// for the E5 upload, after constructing the unchanged E4 records.
    pub(super) fn apply_e5_reflector_angles(&mut self) {
        for (light, angle) in self.data.lights.iter_mut().zip(self.reflector_angles) {
            light.shine_dir[3] = angle;
        }
    }

    /// Sets the sky pass's diffuse gain and contrast to this frame's.
    pub fn apply_diffuse(&self, sky: &mut cp_render::sky::SkyRenderer) {
        sky.set_diffuse_gain(self.diffuse_gain);
        sky.set_diffuse_contrast(self.diffuse_contrast, DIFFUSE_REFERENCE);
    }
}
pub(super) struct LightInput<'a> {
    pub frames: &'a [BodyFrame],
    pub camera: UniverseCamera,
    pub env: Option<BodyId>,
    pub mode: &'a ViewMode,
    pub width: u32,
    pub height: u32,
    pub old_exposure: f64,
    pub dt: f64,
    pub isolate: Option<BodyId>,
    /// The eye's perception (beauty round 1): the brightness cap of resolved bodies (action 1)
    /// and the dark adaptation of the diffuse night sky (action 6). Live frames only; frames at
    /// a fixed exposure for measurement and the photometer ([`calculate_controlled`]) keep the
    /// physical image, on which U13–U16 measure.
    pub perception: bool,
}
impl LightInput<'_> {
    fn physical(self) -> Self {
        Self {
            perception: false,
            ..self
        }
    }
}

pub(super) fn calculate(world: &Worlds, input: LightInput<'_>) -> LightFrame {
    let lit: Vec<(BodyId, &CubeDef)> = world.worlds.iter().map(|w| (w.id, &w.cube)).collect();
    light_frame(&world.sys, &albedos(world), &lit, input, &[])
}

/// Keep the E4 branch byte-for-byte, including its legacy sky meter.
pub(super) fn calculate_e5(
    world: &Worlds,
    input: LightInput<'_>,
    tables: Option<&FarHaze>,
    e5_us: &mut f64,
) -> LightFrame {
    let Some(tables) = tables else {
        return calculate(world, input);
    };
    let lit: Vec<_> = world.worlds.iter().map(|w| (w.id, &w.cube)).collect();
    light_frame_with_irradiance(
        &world.sys,
        &albedos(world),
        &lit,
        input,
        &[],
        Some(tables),
        e5_us,
    )
}

/// Measurement controls of one body's light record; they combine.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyControl {
    NoDirect(BodyId),
    Unoccluded(BodyId),
    /// The rim weight (`rim.x`) forced to 0: U13 reports its Kiesel pose, which lies in the rim
    /// band, without the hull normalisation too (§9 U13, L32 (2)).
    NoRim(BodyId),
}

/// Whole root cells across a body's edge, n of §6.6: the rim band runs from 2n px of edge-on
/// size (two pixels per root cell) down to n px.
pub(super) fn root_cells(cube: &cp_universe::CubeDef) -> f64 {
    (2. * cube.half_edge() / f64::from(1u32 << cube.root_level())).floor()
}

/// The rim weight of a drawn body above the cube band at edge-on size `size` before the orbital
/// factor of slot 0 (§6.6, L32 (2)): 0 from 2n px, 1 at n px and below.
pub(super) fn rim_weight(size: f64, cells: f64) -> f64 {
    1. - smooth(cells, 2. * cells, size)
}

/// The photometer's light frame (`measure/hdr.rs`, fixed exposure): `controls` per body, and never
/// a perception factor, whatever `input.perception` says (U13–U16 measure the physical image).
pub(super) fn calculate_controlled(
    world: &Worlds,
    input: LightInput<'_>,
    controls: &[BodyControl],
    layers: Option<&Layers>,
) -> LightFrame {
    // Take one snapshot of each emitter's root materials for all receivers in this frame.
    let lit: Vec<(BodyId, &CubeDef)> = world.worlds.iter().map(|w| (w.id, &w.cube)).collect();
    light_frame_with_irradiance(
        &world.sys,
        &albedos(world),
        &lit,
        input.physical(),
        controls,
        layers.map(|v| &v.haze),
        &mut 0.,
    )
}

/// The six face albedos of every body, indexed by body, as the light frame reads them: the D19
/// faces of each registered grid, read by grid (§5.5, L37 (1)), else `albedo · tint`.
pub(super) fn albedos(world: &Worlds) -> Vec<[DVec3; 6]> {
    body_albedos(&world.sys, |id, fallback| {
        world.backend.faces(GridId::Body(id), fallback)
    })
}

/// The sunlight each body other than the root star reflects towards `eye` (system axes), per RGB
/// channel in the runtime's units, as the light frame computes it from the faces of [`albedos`]
/// (`face_reflected_flux`). U16 compares drawn sources by it (L36 (2), (5)).
pub(super) fn reflected_fluxes(
    world: &Worlds,
    f: &[BodyFrame],
    eye: DVec3,
) -> Vec<(BodyId, DVec3)> {
    let albedos = albedos(world);
    let sys = &world.sys;
    sys.sky_objects(f, eye, None)
        .iter()
        .filter(|o| o.body != sys.root())
        .map(|o| {
            (
                o.body,
                face_reflected_flux(sys, f, &albedos[o.body.index()], o),
            )
        })
        .collect()
}

/// The light frame of `input`: `albedos` as [`albedos`] gives them, and `lit` the bodies with a
/// voxel world, in load order, each with its cube; a body of `lit` gets a light slot
/// (`super::slot`) and the lanes of its `LightRecord`.
fn light_frame(
    sys: &cp_universe::SystemDef,
    albedos: &[[DVec3; 6]],
    lit: &[(BodyId, &CubeDef)],
    input: LightInput<'_>,
    controls: &[BodyControl],
) -> LightFrame {
    light_frame_with_irradiance(sys, albedos, lit, input, controls, None, &mut 0.)
}

// LICHT §4.1. The filter uses the apparent solar radius, not the larger
// corner bound of the cube used for eclipse culling in LightRecord.
fn solar_shadow_radius(half_edge_m: f64, distance_m: f64) -> f32 {
    cp_core::det::asin(half_edge_m / cp_core::det::max(distance_m, half_edge_m)) as f32
}

// The eye meter lifts the land by up to 4.5 at sunset. Apply the
// matching sky hold only to visible, sunlit air. The night sky keeps
// the calibrated airglow and moon, with no second exposure adjustment.
fn e5_sky_hold(daylight: f32, surface: f64) -> f32 {
    (1. / (1. + surface * (1. / f64::from(daylight) - 1.))) as f32
}

// On an airless surface the field meter can be dominated by a bright
// planet next to very dim local ground. Allow the local response to
// recede smoothly as sunlight reaches the ground and the eye leaves it.
fn airless_rod_weight(surface: f64, solar_elevation_deg: f64) -> f32 {
    (surface * (1. - smooth(0., 15., solar_elevation_deg))) as f32
}

fn light_frame_with_irradiance(
    sys: &cp_universe::SystemDef,
    albedos: &[[DVec3; 6]],
    lit: &[(BodyId, &CubeDef)],
    input: LightInput<'_>,
    controls: &[BodyControl],
    tables: Option<&FarHaze>,
    e5_us: &mut f64,
) -> LightFrame {
    let LightInput {
        frames: f,
        camera: c,
        env,
        mode,
        width,
        height,
        old_exposure,
        dt,
        isolate,
        perception,
    } = input;
    let rf = sys.ref_frame(c.frame, f);
    let eye = rf.point_to_parent(c.position);
    let root = sys.root();
    let star = f[root.index()];
    let r = sys.body(root).reference_radius();
    let dir = |v| rf.direction_to_body(v);
    let rel = |p| dir(p - eye);
    let (up, alt) = env.map_or((DVec3::Y, 0.0), |id| {
        let frame = f[id.index()];
        let p = frame.point_to_body(eye);
        (
            frame.direction_to_parent(sys.gravity(id).up(p)),
            sys.gravity(id).altitude(p),
        )
    });
    let atmosphere = env.and_then(|id| sys.atmosphere(id));
    let column = atmosphere.map_or(0.0, |a| a.column_fraction(alt));
    let ext = atmosphere.map_or(DVec3::ZERO, |a| DVec3::from_array(a.def().extinction));
    let sun = (star.position - eye).normalize_or_zero();
    let elevation = up.dot(sun).clamp(-1.0, 1.0).asin().to_degrees();
    let visible = sys.sun_visibility(f, eye, env);
    let irradiance = sys.irradiance(f, eye) * SCALE;
    let objects = sys.sky_objects(f, eye, None);
    let reflected_flux =
        |o: &cp_universe::BodyLight| face_reflected_flux(sys, f, &albedos[o.body.index()], o);
    let luminance = DVec3::new(0.2126, 0.7152, 0.0722);
    let moon = objects
        .iter()
        .filter(|o| o.body != root && Some(o.body) != env)
        .map(|o| reflected_flux(o).dot(luminance) * up.dot(o.direction).max(0.0))
        .sum::<f64>();
    let (mut l, moonlit) = sky_lighting(
        sys,
        &objects,
        reflected_flux,
        env,
        up,
        elevation,
        visible,
        irradiance,
    );
    let optical = |d: DVec3| {
        (-ext * (column * air_mass(d.dot(up).clamp(-1.0, 1.0).asin().to_degrees()))).exp()
    };
    l.sun_direction = dir(sun).as_vec3();
    if tables.is_some() {
        // Use the same observer as the direction, including on airless bodies.
        l.sun_angular_radius = solar_shadow_radius(r, eye.distance(star.position));
    }
    l.up = dir(up).as_vec3();
    l.sun_color = (optical(sun)
        * (irradiance
            * visible
            * smooth(-1.0, 3.0, elevation)
            * (1.0 + 1.5 * (1.0 - smooth(0.0, 15.0, elevation)))))
    .as_vec3();
    // LICHT §7.1. Evaluate irradiance in the eye's own horizontal plane.
    // Only the stellar contribution sees the local eclipse. For the sky's
    // indirect moonlight use the same reflector and gating as the shader.
    let started = tables.map(|_| std::time::Instant::now());
    let flux = env
        .zip(tables)
        .filter(|_| atmosphere.is_some())
        .map(|(id, tables)| {
            let lut = &tables.sky[id.index()];
            let sky = |sine| DVec3::from_array(lut.sample(alt, sine));
            let solar = sky(up.dot(sun)) * irradiance;
            let reflected = if elevation < -6. {
                sys.sky_objects(f, f[id.index()].position, Some(id))
                    .into_iter()
                    .filter(|o| o.body != root)
                    .map(|o| (o.direction, reflected_flux(&o)))
                    .max_by(|a, b| a.1.dot(luminance).total_cmp(&b.1.dot(luminance)))
                    .filter(|(direction, _)| up.dot(*direction) > 0.)
                    .map_or(DVec3::ZERO, |(direction, rgb)| sky(up.dot(direction)) * rgb)
            } else {
                DVec3::ZERO
            };
            (solar, reflected)
        });
    let sky_horizontal = flux.map_or_else(
        || {
            atmosphere.map_or(0.0, |_| {
                0.25 * f64::from(
                    l.sky_zenith.max_element()
                        + l.sky_horizon.max_element()
                        + l.sky_sunset.max_element(),
                )
            })
        },
        |(solar, reflected)| (solar * visible + reflected).max_element(),
    );
    if let Some(started) = started {
        *e5_us += started.elapsed().as_secs_f64() * 1e6;
    }
    let horizontal =
        f64::from(l.sun_color.max_element()) * up.dot(sun).max(0.0) + moon + sky_horizontal;
    // At the surface the eye adapts to horizontal illuminance. At orbital
    // altitudes and in the eyepiece the illuminated subject sets the exposure.
    let surface_weight = env.map_or(0.0, |id| {
        let r = sys.body(id).reference_radius();
        1.0 - smooth(0.05 * r, atmosphere.map_or(r, |a| a.def().top.max(r)), alt)
    });
    let telescope = matches!(mode, ViewMode::Telescope(_));
    let airless = atmosphere.is_none();
    let forward = rf.direction_to_parent(c.orientation * DVec3::NEG_Z);
    let half_fov = c.fov_y * 0.5;
    let axes = ViewAxes {
        forward,
        right: rf.direction_to_parent(c.orientation * DVec3::X),
        up: rf.direction_to_parent(c.orientation * DVec3::Y),
        half_fov,
        aspect: f64::from(width) / f64::from(height.max(1)),
    };
    // The eyepiece is round. The eye and the map fill the whole rectangular frame, whose
    // corners lie far outside fov_y / 2.
    let in_view = |o: &cp_universe::BodyLight| {
        if telescope {
            let separation = forward.angle_between(o.direction);
            1.0 - smooth(
                half_fov,
                1.25 * half_fov,
                (separation - o.angular_radius).max(0.0),
            )
        } else {
            1.0 - smooth(
                0.0,
                0.25 * half_fov,
                (axes.outside(o.direction) - o.angular_radius).max(0.0),
            )
        }
    };
    let field = if telescope || airless || surface_weight < 1.0 {
        objects
            .iter()
            .filter(|o| surface_weight < 1.0 || Some(o.body) != env)
            .map(|o| {
                let in_view = in_view(o);
                if o.body == root {
                    return irradiance * o.sun_visible * in_view;
                }
                // Reflective spot meter for a resolved telescope subject. For a wide
                // field its contribution falls with the fraction of the view it fills.
                let tracked = matches!(mode, ViewMode::Telescope(t) if t.target == Some(super::Target::Body(o.body)) && t.tracking);
                let angular_radius = if tracked {
                    o.angular_radius
                } else {
                    o.angular_radius.max(half_fov)
                };
                let solid_angle =
                    (4.0 * std::f64::consts::PI) * (0.5 * angular_radius).sin().powi(2);
                reflected_flux(o).dot(luminance) * in_view * std::f64::consts::PI
                    / (0.18 * solid_angle.max(1e-20))
            })
            .fold(0.0, f64::max)
    } else {
        0.0
    };
    // (beauty round 2, O4) The night on airless ground: once the sun has set, the eye adapts to
    // the ground it stands on (its planetshine) instead of the field around it, as on the ground
    // with air; the lit far bodies then take the field meter's cap (a) as their own factor below.
    // Live frames only, outside the eyepiece.
    let airless_night = if perception && airless && !telescope {
        1.0 - smooth(AIRLESS_NIGHT.0, AIRLESS_NIGHT.1, elevation)
    } else {
        0.0
    };
    let ground_exposure = if telescope || airless {
        horizontal.max(field * (1.0 - airless_night))
    } else {
        horizontal
    };
    let eff = ground_exposure * surface_weight + field * (1.0 - surface_weight) + 6e-9;
    let daylight_gain = if telescope || airless {
        1.0
    } else {
        1.0 + (f64::from(l.exposure) - 1.0) * surface_weight
    };
    // The brightest sunlit face of every reflecting body as the eye sees it (through the camera's
    // air, without eclipses), and its edge-on size, for the brightness caps of action 1.
    let resolved: Vec<(BodyId, f64, f64)> = objects
        .iter()
        .filter(|o| o.body != root)
        .filter_map(|o| {
            let body = f[o.body.index()];
            let half = sys.body(o.body).cube()?.half_edge();
            let lit = brightest_face(
                &albedos[o.body.index()],
                optical(o.direction),
                body.orientation,
                (star.position - body.position).normalize_or_zero(),
                -o.direction,
                sys.irradiance(f, body.position) * SCALE,
            );
            Some((o.body, lit, pixels(2.0 * half, o.distance, c.fov_y, height)))
        })
        .collect();
    // The weight of the field meter's cap (a) on a body before the meter's own weights: its place
    // in the view, its edge-on size and its share of the frame (O1).
    let field_cap_weight = |o: &cp_universe::BodyLight, size: f64| {
        in_view(o) * resolved_weight(size) * share_weight(size, width, height)
    };
    let mut target = daylight_gain * (3.0 / eff).powf(0.7).clamp(1.0, 1e6);
    if perception {
        // (a) The field meter's brightness cap (§6.5): wherever the field meter sets the exposure
        // (in space, in orbit, in the map, on airless ground by day and in the eyepiece), P is at
        // most what shows the brightest face of the brightest resolved body at RESOLVED_FIELD_LIT,
        // a spot over that body instead of the 18 % mean over the whole field. The cap relaxes in
        // inverse proportion to the field meter's own weights: the body's place in the view, its
        // edge-on size, its share of the frame and, for the home body, on the ground with air and
        // at night on airless ground, the orbital weight.
        for o in &objects {
            let Some(&(_, lit, size)) = resolved.iter().find(|r| r.0 == o.body) else {
                continue;
            };
            let field_weight = if Some(o.body) == env || !(telescope || airless) {
                1.0 - surface_weight
            } else {
                1.0 - airless_night * surface_weight
            };
            let weight = field_cap_weight(o, size) * field_weight;
            if lit * weight > 0.0 {
                target = target.min(RESOLVED_FIELD_LIT / (lit * weight));
            }
        }
    }
    if perception && visible < 1.0 && atmosphere.is_some() && !telescope {
        // (action 8) The exposure of an eclipse on the ground: at most ECLIPSE_EXPOSURE_RISE
        // times the target of the same view without the eclipse.
        let (open, _) = sky_lighting(
            sys,
            &objects,
            reflected_flux,
            env,
            up,
            elevation,
            1.0,
            irradiance,
        );
        let open_sky = 0.25
            * f64::from(
                open.sky_zenith.max_element()
                    + open.sky_horizon.max_element()
                    + open.sky_sunset.max_element(),
            );
        let open_sky = flux.map_or(open_sky, |(solar, reflected)| {
            (solar + reflected).max_element()
        });
        let open_sun = optical(sun).max_element()
            * irradiance
            * smooth(-1.0, 3.0, elevation)
            * (1.0 + 1.5 * (1.0 - smooth(0.0, 15.0, elevation)))
            * up.dot(sun).max(0.0);
        let open_eff = eff + (open_sun + moon + open_sky - horizontal) * surface_weight;
        let open_target = daylight_gain * (3.0 / open_eff).powf(0.7).clamp(1.0, 1e6);
        target = target.min(ECLIPSE_EXPOSURE_RISE * open_target);
    }
    let p = exposure(old_exposure, target, dt) as f32;
    for v in [
        &mut l.sun_color,
        &mut l.ground,
        &mut l.sky_light,
        &mut l.sky_zenith,
        &mut l.sky_horizon,
        &mut l.sky_sunset,
    ] {
        *v *= p
    }
    // (action 6) The dark-adapted diffuse night sky (§6.4, §6.5): at night (the sun below -18°)
    // on the ground with air, the eye views the Milky Way as if adapted to DARK_EXPOSURE,
    // g = max(1, P_dark / P), and the background colours at least at DARK_FLOOR's floor, as far
    // as no moonlit sky holds the eye at P (MOONLIT_SKY). The ambient light of the ground
    // (L30 (1)), the stars and the points keep P. Nothing changes by day, at dusk, under a moonlit
    // sky, in the eyepiece and the map, and without perception.
    let night = if perception && matches!(mode, ViewMode::Eye) && atmosphere.is_some() {
        let moonlit = f64::from(moonlit.dot(Vec3::new(0.2126, 0.7152, 0.0722))) / NIGHT_FLOOR;
        (1.0 - smooth(-20.0, -18.0, elevation))
            * surface_weight
            * (1.0 - smooth(MOONLIT_SKY.0, MOONLIT_SKY.1, moonlit))
    } else {
        0.0
    };
    let adapted = (DARK_EXPOSURE / f64::from(p)).max(1.0);
    let dark_gain = 1.0 + (adapted - 1.0) * night;
    // The part of the background supplied by eye adaptation is not
    // incident light. Give it the same pedestal through the cloud layer.
    let mut floor_share = 0.0;
    if night > 0.0 {
        let y = Vec3::new(0.2126, 0.7152, 0.0722);
        let physical = l.sky_zenith.dot(y);
        let floor = Vec3::from_array(DARK_FLOOR.1) * dark_floor(elevation, p, adapted, l.sky_gain);
        for v in [&mut l.sky_zenith, &mut l.sky_horizon, &mut l.sky_sunset] {
            *v = v.lerp(soft_floor(*v, floor), night as f32);
        }
        let shown = l.sky_zenith.dot(y);
        if shown > physical && shown > 0.0 {
            floor_share = (1.0 - physical / shown).clamp(0.0, 1.0);
        }
    }
    l.exposure = 1.0;
    l.fog_base = (c.position.dot(dir(up)) - alt) as f32;
    if atmosphere.is_none() {
        l.sky_gain = 0.0;
        l.sky_light = Vec3::ZERO;
        l.fog_density = 0.0
    }
    let air = CameraAir {
        up_column: row(dir(up), column),
        extinction_day: row(ext, smooth(-6.0, 20.0, elevation)),
    };
    let mut reflector_angles = [0.; cp_render::bodies::MAX_LIGHT_SLOTS];
    let mut data = UniverseData {
        header: [1, 0, 0, u32::from(matches!(mode, ViewMode::Map(_)))],
        star: row(rel(star.position), r),
        star_rotation: (rf.orientation.conjugate() * star.orientation)
            .as_quat()
            .to_array(),
        air,
        exposure_fill: [
            p,
            // The map's neutral fill (§6.2): 3 % of the sunlight at the home body, so its night
            // side stays readable under the field meter's cap (beauty round 1, action 4); it was
            // 0.03 lighting units, 0.75 % of the sunlight at Heimat.
            if matches!(mode, ViewMode::Map(_)) {
                (0.03
                    * env.map_or(irradiance, |id| {
                        sys.irradiance(f, f[id.index()].position) * SCALE
                    })) as f32
            } else {
                0.0
            },
            alt as f32,
            floor_share,
        ],
        ..Default::default()
    };
    if let Some(a) = atmosphere {
        if tables.is_some() && perception && matches!(mode, ViewMode::Eye) {
            // Storing the loss keeps a zeroed uniform neutral. Apply it
            // at the solar source, before adding moonlight and airglow.
            let hold = e5_sky_hold(l.sky_gain, surface_weight);
            data.reserved_header[0][0] = (1. - hold).to_bits();
        }
        for (i, v) in data.columns.iter_mut().flatten().enumerate() {
            *v = a.column_fraction(a.def().top * i as f64 / 15.0) as f32
        }
    }
    let mut indices = Vec::new();
    let mut points = Vec::new();
    for (i, &(id, body_cube)) in lit.iter().enumerate() {
        let b = f[id.index()];
        let radius = body_cube.half_edge();
        let slot = super::slot(i, id, env);
        let to_sun = (star.position - b.position).normalize();
        let shape = CubeGravityShape::for_half_edge(radius);
        let bound = (3.0_f64.sqrt() * r / b.position.distance(star.position))
            .min(1.0)
            .asin();
        let mut rec = LightRecord {
            centre_radius: row(rel(b.position), radius),
            rotation: (rf.orientation.conjugate() * b.orientation)
                .as_quat()
                .to_array(),
            sun_angle: row(dir(to_sun), bound),
            shadow: SelfShadow {
                outer_shape: [
                    shape.edge_rounding as f32,
                    shape.outer_start as f32,
                    shape.outer_width as f32,
                    shape.inner_start as f32,
                ],
                inner_slab: [
                    shape.inner_width as f32,
                    (radius * 0.00254) as f32,
                    (radius * 0.00366) as f32,
                    0.0,
                ],
            },
            ..data.lights[slot]
        };
        for &(other, other_cube) in lit {
            if other == id {
                continue;
            }
            let frame = f[other.index()];
            let rr = other_cube.half_edge();
            let k = 3.0_f64.sqrt();
            if !possible(
                b.position,
                k * radius,
                star.position,
                k * r,
                frame.position,
                k * rr,
            ) {
                continue;
            }
            let idx = if let Some(j) = indices.iter().position(|v| *v == other) {
                j
            } else {
                let j = indices.len();
                if j >= data.occluders.len() {
                    continue;
                }
                indices.push(other);
                data.occluders[j] = OccluderRecord {
                    centre: row(rel(frame.position), 0.0),
                    rotation: (rf.orientation.conjugate() * frame.orientation)
                        .as_quat()
                        .to_array(),
                    half_extents: row(DVec3::splat(rr), 0.0),
                    glow: if sys.atmosphere(other).is_some() {
                        [0.5, 0.10, 0.04, 0.0]
                    } else {
                        [0.0; 4]
                    },
                };
                j
            };
            rec.occluders[0] += 1;
            rec.occluders[rec.occluders[0] as usize] = idx as u32;
            if rec.occluders[0] == 2 {
                break;
            }
        }
        let unoccluded = controls.contains(&BodyControl::Unoccluded(id));
        if unoccluded {
            rec.occluders = [0; 4];
        }
        let distance = b.position.distance(eye);
        let toward_body = (b.position - eye).normalize_or_zero();
        let vis = if unoccluded {
            1.
        } else {
            objects
                .iter()
                .find(|s| s.body == id)
                .map_or(1.0, |s| s.sun_visible)
        };
        let sun_local = b.orientation.conjugate() * to_sun;
        let listed = rec.occluders[0];
        // Sun visible from each lit face. Without a candidate occluder the value at
        // the centre holds for the whole body; otherwise a shadow smaller than the
        // body must not darken all of it when it crosses the centre.
        let face_visibility = || -> [f64; 6] {
            core::array::from_fn(|face| {
                let axis = face / 2;
                let sign = if face % 2 == 0 { 1.0 } else { -1.0 };
                if listed == 0 || sun_local[axis] * sign <= 0.0 {
                    return vis;
                }
                let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                let mut sum = 0.0;
                // Midpoint quadrature over sixteen equal-area squares, including
                // the perimeter cells. The point and cube use the same integral.
                for a in [-0.75, -0.25, 0.25, 0.75] {
                    for c in [-0.75, -0.25, 0.25, 0.75] {
                        let mut local = DVec3::ZERO;
                        local[axis] = sign * radius;
                        local[u] = a * radius;
                        local[v] = c * radius;
                        sum += sys.sun_visibility(f, b.point_to_parent(local), Some(id));
                    }
                }
                sum / 16.0
            })
        };
        let mut face_vis: Option<[f64; 6]> = None;
        let alb = albedos[id.index()];
        // (b) A far body's own brightness cap (action 1): where the exposure stays with the field
        // around it (the ground at night or at dusk), a resolved body's whole light, terrain, cube
        // and point alike (I10), stays at or below its level, [`own_level`]. The home body keeps P.
        // On airless ground (O4) each far body also takes the field meter's cap (a) as its own
        // factor; by day P already holds it, at night it keeps Heimat as the field meter would show
        // it. An eclipse shows on a capped body as [`eclipsed_factor`] says (O2).
        let shown = if perception && slot != 0 {
            resolved
                .iter()
                .find(|r| r.0 == id)
                .map_or(1.0, |&(_, lit, size)| {
                    let mut factor = resolved_factor(lit, f64::from(p), size);
                    if airless
                        && !telescope
                        && let Some(o) = objects.iter().find(|o| o.body == id)
                    {
                        let shown = lit * f64::from(p) * field_cap_weight(o, size);
                        if shown > RESOLVED_FIELD_LIT {
                            factor = factor.min(RESOLVED_FIELD_LIT / shown);
                        }
                    }
                    if factor < 1.0 && listed > 0 {
                        let fv = *face_vis.get_or_insert_with(face_visibility);
                        let glow = (1..=listed as usize)
                            .map(|j| data.occluders[rec.occluders[j] as usize].glow)
                            .fold([0f32; 4], |a, g| core::array::from_fn(|k| a[k].max(g[k])));
                        let flux = |weights: &dyn Fn(usize, usize) -> f64| {
                            DVec3::from_array(core::array::from_fn(|k| {
                                lambert_cube_flux(
                                    core::array::from_fn(|face| alb[face][k] * weights(face, k)),
                                    radius,
                                    b.orientation,
                                    to_sun,
                                    -toward_body,
                                    1.0,
                                    distance,
                                )
                            }))
                            .dot(luminance)
                        };
                        let open = flux(&|_, _| 1.0);
                        if open > 0.0 {
                            let dimmed = flux(&|face, k| fv[face].max(0.01 * f64::from(glow[k])));
                            factor = eclipsed_factor(factor, dimmed / open);
                        }
                    }
                    factor
                })
        } else {
            1.0
        };
        let e = sys.irradiance(f, b.position) * SCALE * shown;
        rec.solar_rgb = row(DVec3::splat(e), 0.0);
        if let Some(a) = sys.atmosphere(id) {
            let ad = a.def();
            rec.extinction_top = row(DVec3::from_array(ad.extinction), ad.top);
            rec.haze = row(DVec3::from_array(legacy_haze(ad)) * e / 4.0, 0.1);
        }
        if let Some((shine, rgb, angle)) = sys
            .sky_objects(f, b.position, Some(id))
            .into_iter()
            .filter(|o| o.body != root)
            .map(|o| (o.direction, reflected_flux(&o), o.angular_radius))
            .max_by(|a, b| a.1.dot(luminance).total_cmp(&b.1.dot(luminance)))
        {
            rec.shine_dir = row(dir(shine), 0.0);
            rec.shine_rgb = row(rgb * shown, 0.0);
            reflector_angles[slot] = angle as f32;
        }
        let size = pixels(2.0 * radius, distance, c.fov_y, height);
        let weight = 1.0 - f32::from(fade(size)) / 16.0;
        // L17. A far body's terrain (slot 1 and above) is shaded as the mean surface of
        // each sample's footprint, and below the hand-over size its light comes from
        // the analytic cube of the sky layer. N keeps its resolved terrain: it leaves
        // slot 0 at 27.5 half edges (§4.4), long before it is that small.
        let far = if slot == 0 || weight == 1. {
            0.0
        } else {
            // Behind the sun's limb the terrain's depth decides pixel by pixel (§5.3).
            let near_sun = toward_body.angle_between(sun)
                / ((3f64.sqrt() * radius / distance).min(1.0).asin()
                    + (3f64.sqrt() * r / star.position.distance(eye))
                        .min(1.0)
                        .asin());
            // An eye inside the star has no such angle; the terrain keeps its light.
            super::represent::far_cube_share(size) * smooth(1.0, 1.5, near_sun.max(0.0))
        };
        let cube = far * f64::from(1.0 - weight);
        // The footprint is physical even while the observer still owns slot zero.
        // Crossing N at 27.5 radii must not change the shading of the same pixels.
        // A short viewport does not turn the ground underneath the observer into
        // an orbital subject. Use the existing surface-to-orbit weight for N.
        let orbital = if slot == 0 { 1. - surface_weight } else { 1. };
        rec.far[1] = (orbital * super::represent::prefilter(size)) as f32;
        // The subpixel material filter starts only below one complete root cell
        // per screen pixel. The dominant face's irradiance is still evaluated here.
        let cells = root_cells(body_cube);
        rec.far[3] = (orbital * (1. - smooth(0.5 * cells, cells, size))) as f32;
        if rec.far[3] > 0. {
            data.face_albedo[slot] = albedos[id.index()].map(|c| row(c, 0.));
        }
        // The terrain is drawn: not a pure point, not hidden behind the sun, not isolated away.
        let drawn = weight < 1.
            && isolate.is_none_or(|v| v == id)
            && !super::represent::behind_sun(sys, f, eye, id);
        if drawn {
            // A nearer body's rim keeps its relief in front of this disc (§6.6).
            rec.rim[1] = 1.;
            if tables.is_some() && perception && !matches!(mode, ViewMode::Map(_)) && orbital > 0. {
                let begin = std::time::Instant::now();
                let lit = brightest_face(&alb, DVec3::ONE, b.orientation, to_sun, -toward_body, e);
                rec.rim[2] = night_face_target(lit, size, orbital) as f32;
                if rec.rim[2] > 0. && rec.far[3] == 0. {
                    // The prefilter did not upload these values. The resolved
                    // night floor uses the same means as the analytic hull.
                    data.face_albedo[slot] = albedos[id.index()].map(|c| row(c, 0.));
                }
                *e5_us += begin.elapsed().as_secs_f64() * 1e6;
            }
        }
        if far < 1. && drawn && size < 2. * cells && !controls.contains(&BodyControl::NoRim(id)) {
            rec.rim[0] = (orbital * rim_weight(size, cells)) as f32;
        }
        if slot != 0 {
            rec.far[0] = far as f32;
            rec.far[2] = 1.0 - weight;
        }
        let e = if controls.contains(&BodyControl::NoDirect(id)) {
            rec.solar_rgb = [0.; 4];
            0.
        } else {
            e
        };
        data.lights[slot] = rec;
        data.header[1] |= 1 << slot;
        if (weight > 0.0 || cube > 0.0)
            && isolate.is_none_or(|v| v == id)
            && !super::represent::behind_sun(sys, f, eye, id)
        {
            let toward = (b.position - eye).normalize();
            let face_vis = face_vis.unwrap_or_else(face_visibility);
            let filter = optical(toward) * f64::from(p);
            if weight > 0.0 {
                let rgb = DVec3::from_array(core::array::from_fn(|k| {
                    lambert_cube_flux(
                        core::array::from_fn(|face| alb[face][k] * face_vis[face]),
                        radius,
                        b.orientation,
                        to_sun,
                        -toward,
                        e,
                        distance,
                    )
                })) * filter;
                let depth = if slot != 0 && weight < 1.0 {
                    // The native splat supplies the part visible through resolved T.
                    // The body pass adds the missing part only on this receiver.
                    distance + 3f64.sqrt() * radius
                } else {
                    distance
                };
                points.push(SkyPoint {
                    direction: dir(toward).as_vec3().to_array(),
                    depth: (0.1 / depth) as f32,
                    flux_rgb: rgb.as_vec3().to_array(),
                    weight,
                });
            }
            if cube > 0.0 {
                // The same Lambert faces as the point's flux, as radiances.
                for (face, out) in data.far_faces[slot].iter_mut().enumerate() {
                    let sign = if face % 2 == 0 { 1.0 } else { -1.0 };
                    let cosine = (sun_local[face / 2] * sign).max(0.0);
                    let radiance = if rec.rim[2] > 0. {
                        let physical = alb[face] * (e * cosine / std::f64::consts::PI);
                        resolved_cube_light(
                            physical,
                            alb[face],
                            sun_local[face / 2] * sign,
                            f64::from(rec.rim[2]),
                            face_vis[face],
                        ) * filter
                    } else {
                        alb[face] * filter * (e * cosine / std::f64::consts::PI)
                    };
                    *out = radiance.as_vec3().extend(face_vis[face] as f32).to_array();
                }
            }
        } else if cube > 0. || weight > 0. {
            // Isolation and complete stellar occultation also suppress a dark hull.
            data.lights[slot].far = [0.; 4];
        }
    }
    data.header[2] = indices.len() as u32;
    let place = sys.placement().expect("home has placement");
    let (gain, limit, volume) = match mode {
        ViewMode::Map(m) => (
            1.0,
            6.5 + 2.5 * (1.0 + m.distance_m / PARSEC).log10(),
            smooth(30.0, 300.0, m.distance_m / PARSEC),
        ),
        ViewMode::Telescope(t) => (
            t.aperture_gain(),
            6.5 + 2.5 * t.aperture_gain().log10(),
            0.0,
        ),
        ViewMode::Eye => (1.0, 6.5, 0.0),
    };
    let sky = SkyFrame {
        galaxy_to_render: rf.orientation.conjugate() * place.orientation.conjugate(),
        eye_from_home_pc: place.orientation * eye / PARSEC,
        points,
        sun_centre_m: rel(star.position).as_vec3().to_array(),
        sun_half_edge_m: r as f32,
        sun_rotation: data.star_rotation,
        sun_flux_rgb: [irradiance as f32; 3],
        sun_visible: visible as f32,
        air,
        exposure: p,
        aperture_gain: gain as f32,
        magnitude_limit: limit as f32,
        volume_weight: volume as f32,
    };
    LightFrame {
        reflector_angles,
        local_rod_weight: if perception && airless && matches!(mode, ViewMode::Eye) {
            airless_rod_weight(surface_weight, elevation)
        } else {
            0.
        },
        space: atmosphere.map_or(1.0, |a| smooth(0.5, 1.0, alt / a.def().top)) as f32,
        clouds: cloud_opacity(
            atmosphere.is_some() && env.is_some() && env == sys.find(LANDMARK_BODY),
            env.map(cp_universe::RefFrame::Body) == Some(c.frame),
            alt,
        ),
        data,
        lighting: l,
        diffuse_gain: if let ViewMode::Map(m) = mode {
            (1.0 - 0.94 * smooth(0.001, 0.1, m.distance_m / PARSEC) * (1.0 - volume)) as f32
        } else {
            dark_gain as f32
        },
        diffuse_contrast: (DIFFUSE_CONTRAST * night) as f32,
        sky,
    }
}
/// Opacity of the camera-anchored cloud layer inherited from E3. It belongs to Heimat, the body it
/// was made for: other bodies show no clouds until E7 gives every body its own clouds (or none) as
/// data (owner, 2026-12-05). It fades out between 2 and 4 km above the surface and only shows in
/// the body's own frame, where it cannot slide.
fn cloud_opacity(cloud_body: bool, in_body_frame: bool, altitude_m: f64) -> f32 {
    if cloud_body && in_body_frame {
        (1.0 - smooth(2000.0, 4000.0, altitude_m)) as f32
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::DQuat;

    #[test]
    fn e5_cube_applies_the_stellar_visibility_before_the_perception_floor() {
        let alb = DVec3::splat(0.42);
        let day = DVec3::splat(1.);
        // A visible sliver still follows the physical fraction. A dark face
        // receives the same minimum as the resolved terrain at any occlusion.
        for visibility in [0., 0.125, 0.5, 1.] {
            assert_eq!(
                resolved_cube_light(day, alb, 0.5, 0.02, visibility),
                day * visibility
            );
            let night = resolved_cube_light(DVec3::ZERO, alb, -0.5, 0.02, visibility);
            assert!((night.x - 0.02).abs() < 1e-10);
        }
    }

    #[test]
    fn e5_the_night_face_preserves_existing_light_and_never_illuminates_a_point() {
        let albedo = DVec3::new(0.13, 0.42, 0.22);
        let rec709 = DVec3::new(0.2126, 0.7152, 0.0722);
        let lit = 0.21;
        let floor = night_face_target(lit, 1080., 1.);
        let dark = night_face(DVec3::ZERO, albedo, -0.5, floor);
        assert!((dark.dot(rec709) / lit - 0.02).abs() < 1e-10);
        assert!(dark.y > dark.x);
        assert_eq!(night_face_target(lit, 2., 1.), 0.);
        assert_eq!(night_face_target(lit, 1080., 0.), 0.);
        assert_eq!(night_face(DVec3::ZERO, albedo, 0.8, floor), DVec3::ZERO);
        assert_eq!(night_face(albedo, albedo, -0.8, floor), albedo);
        assert_eq!(night_face(DVec3::ZERO, albedo, -0.8, 0.), DVec3::ZERO);
        let ramp: Vec<_> = (0..100)
            .map(|i| night_face_target(lit, f64::from(i) * 0.15, 1.))
            .collect();
        assert!(ramp.windows(2).all(|p| p[1] >= p[0] && p[1] <= floor));
    }

    #[test]
    fn e5_photometer_and_visual_replay_share_the_local_layers_without_changing_the_receiver() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let layers = Layers {
            clouds: super::super::clouds::CloudTable::load(&sys).unwrap(),
            haze: FarHaze::for_system(&sys).unwrap(),
        };
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let ids = || lit.iter().map(|(id, _)| *id);
        let albedos = body_albedos(&sys, |_, _| None);
        let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(214_800)));
        let env = Some(home);
        let input = || LightInput {
            frames: &f,
            camera: UniverseCamera {
                frame: cp_universe::RefFrame::Body(home),
                position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
                orientation: DQuat::IDENTITY,
                velocity: DVec3::ZERO,
                fov_y: 1.,
            },
            env,
            mode: &ViewMode::Eye,
            width: 1920,
            height: 1080,
            old_exposure: 65536.,
            dt: 0.,
            isolate: None,
            perception: true,
        };
        let controls = [BodyControl::NoDirect(home), BodyControl::NoRim(home)];
        let mut physical = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            input().physical(),
            &controls,
            Some(&layers.haze),
            &mut 0.,
        );
        let mut visual = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            input(),
            &[],
            Some(&layers.haze),
            &mut 0.,
        );
        let e4 = light_frame(&sys, &albedos, &lit, input().physical(), &controls);
        assert!(
            e4.data
                .lights
                .iter()
                .all(|l| l.shine_dir[3] == 0. && l.reserved == [[0; 4]; 3])
        );
        assert_eq!(e4.data.reserved_tail[0], [0; 4]);
        assert_eq!(e4.data.reserved_tail, [[0; 4]; 16]);
        assert_eq!(e4.data.reserved_header, [[0; 4]; 6]);
        assert_eq!(physical.data.reserved_header, [[0; 4]; 6]);
        for frame in [&mut physical, &mut visual] {
            layers.pack(frame, &sys, ids(), env, true);
            assert!(frame.data.lights.iter().any(|l| l.shine_dir[3] > 0.));
            assert!(frame.data.lights.iter().any(|l| l.reserved != [[0; 4]; 3]));
            assert_eq!(frame.data.lights[0].reserved, layers.haze.packed(home));
            assert_ne!(frame.data.lights[0].reserved, [[0; 4]; 3]);
            assert!(frame.clouds > 0.);
            assert!(f32::from_bits(frame.data.reserved_tail[0][2]) > 0.);
            let rows = &frame.data.reserved_tail;
            let [base, top, _, _] = rows[0].map(f32::from_bits);
            let height = f64::from(base + top) * 0.5;
            assert_eq!(SkyIrradiance::SIZE[1], 16);
            for i in 0..16 {
                let sine = 2. * i as f64 / 15. - 1.;
                let expected = layers.haze.sky[home.index()].sample(height, sine);
                for (channel, flux) in expected.into_iter().enumerate() {
                    let bits = rows[2 + 4 * channel + i / 4][i % 4];
                    assert_eq!(bits, (flux as f32).to_bits());
                }
            }
            // The body radius exposes the upper atmosphere at sine -0.2.
            assert!(f32::from_bits(rows[3][2]) > 0.);
            assert!(f32::from_bits(rows[5][3]) > 0.);
            assert_eq!(rows[14..], [[0; 4]; 2]);
        }
        assert_eq!(physical.data.reserved_tail, visual.data.reserved_tail);
        assert_eq!(physical.sky.exposure, 65536.);
        assert_eq!(physical.data.exposure_fill[0], 65536.);
        assert_eq!(physical.data.exposure_fill[3], 0.);
        assert_eq!(physical.data.lights[0].solar_rgb, [0.; 4]);
        assert!(physical.data.lights.iter().all(|l| l.rim[2] == 0.));
        assert!(visual.data.lights[0].solar_rgb[0] > 0.);
        layers.pack(&mut visual, &sys, ids(), env, false);
        assert_eq!(visual.data.reserved_tail[..2], [[0; 4]; 2]);
        assert_eq!(visual.data.reserved_tail, [[0; 4]; 16]);
        assert_eq!(visual.clouds, 0.);
        let replay = light_frame(&sys, &albedos, &lit, input().physical(), &controls);
        assert_eq!(replay.data.bytes(), e4.data.bytes());
    }

    #[test]
    fn e5_sky_meter_uses_local_altitude_and_keeps_fixed_exposure_and_e4() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lut = FarHaze::for_system(&sys).unwrap();
        let sky = &lut.sky[home.index()];
        let top = sys.atmosphere(home).unwrap().def().top;
        let day = sky.sample(0., 0.9);
        let night = sky.sample(0., -0.8);
        assert!(day[1] > 0.01);
        assert_eq!(night, [0.; 3]);
        assert_eq!(sky.sample(top, 0.9), [0.; 3]);
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        assert_eq!(lut.sky[moon.index()].sample(0., 1.), [0.; 3]);
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(0)));
        let input = |perception| LightInput {
            frames: &f,
            camera: UniverseCamera {
                frame: cp_universe::RefFrame::Body(home),
                position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
                orientation: DQuat::IDENTITY,
                velocity: DVec3::ZERO,
                fov_y: 1.,
            },
            env: Some(home),
            mode: &ViewMode::Eye,
            width: 1920,
            height: 1080,
            old_exposure: if perception { 0. } else { 17. },
            dt: 0.,
            isolate: None,
            perception,
        };
        let e4 = light_frame(&sys, &albedos, &lit, input(true), &[]);
        let mut extra_us = 0.;
        let fallback = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            input(true),
            &[],
            None,
            &mut extra_us,
        );
        assert_eq!(extra_us, 0.);
        assert_eq!(e4.data.bytes(), fallback.data.bytes());
        let target = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            input(false),
            &[],
            Some(&lut),
            &mut extra_us,
        );
        assert_eq!(target.sky.exposure, 17.);
        let measured = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            input(true),
            &[],
            Some(&lut),
            &mut extra_us,
        );
        assert!(extra_us.is_finite() && extra_us >= 0.);
        assert!(measured.sky.exposure > 0. && measured.sky.exposure.is_finite());
        assert_eq!(measured.data.lights[0].rim[2], 0.);
        assert!(e4.data.lights.iter().all(|l| l.rim[2] == 0.));
        assert!(target.data.lights.iter().all(|l| l.rim[2] == 0.));
        let mut orbit = input(true);
        orbit.camera.position =
            DVec3::new(0.28, 0.32, 1.) * (sys.body(home).reference_radius() + 300_000.);
        let orbital = light_frame_with_irradiance(
            &sys,
            &albedos,
            &lit,
            orbit,
            &[],
            Some(&lut),
            &mut extra_us,
        );
        assert!(orbital.data.lights[0].rim[2] > 0.);
        assert_eq!(
            orbital.data.face_albedo[0],
            albedos[home.index()].map(|c| row(c, 0.)),
            "resolved night faces need a reference even without the material prefilter"
        );
    }

    #[test]
    fn e5_sky_hold_airless_rods_follow_grazing_light_and_fade_into_orbit() {
        assert_eq!(airless_rod_weight(0., -15.), 0.);
        assert_eq!(airless_rod_weight(1., -15.), 1.);
        assert_eq!(airless_rod_weight(1., 0.), 1.);
        assert_eq!(airless_rod_weight(0.5, 7.5), 0.25);
        assert_eq!(airless_rod_weight(1., 15.), 0.);
        let mut last = 1.;
        for i in -90..=90 {
            let w = airless_rod_weight(1., f64::from(i));
            assert!((0.0..=last).contains(&w));
            last = w;
        }
    }

    #[test]
    fn e5_sky_hold_follows_the_eye_meter_and_preserves_other_sources_and_orbit() {
        let hold = 1. / 4.1;
        assert_eq!(e5_sky_hold(hold, 1.), hold);
        assert_eq!(e5_sky_hold(hold, 0.), 1.);
        assert_eq!(e5_sky_hold(1., 1.), 1.);
        for i in 0..=100 {
            let w = f64::from(i) / 100.;
            let sky = f64::from(e5_sky_hold(hold, w)) * (1. + 3.5 * w);
            assert!((1.0..1.098).contains(&sky));
        }
    }

    #[test]
    fn e5_solar_shadow_radius_uses_the_disc_and_stays_finite_at_the_star() {
        // LICHT §4.1 lists angular diameters at the mean orbital distances.
        for (distance, diameter) in [
            (3_000_000., 2.674),
            (8_192_000., 0.979),
            (19_500_000., 0.411),
        ] {
            let radius = solar_shadow_radius(70_000., distance);
            assert!((2. * radius.to_degrees() - diameter).abs() < 0.001);
        }
        for distance in [0., 1., 70_000.] {
            assert_eq!(
                solar_shadow_radius(70_000., distance),
                std::f32::consts::FRAC_PI_2
            );
        }
    }

    #[test]
    fn e5_solar_shadow_radius_follows_the_eye_in_live_and_fixed_exposure_frames() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lut = FarHaze::for_system(&sys).unwrap();
        let albedos = body_albedos(&sys, |_, _| None);
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let frames = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(214_800)));
        let star = frames[sys.root().index()].position;
        let half_edge = sys.body(sys.root()).reference_radius();
        for id in [
            sys.find("cubeplanet:cinder").unwrap(),
            home,
            sys.find("cubeplanet:relikt").unwrap(),
        ] {
            let body = frames[id.index()];
            let toward = body.point_to_body(star);
            let position =
                toward / toward.abs().max_element() * (sys.body(id).reference_radius() + 1.7);
            let distance = body.point_to_parent(position).distance(star);
            let input = |perception| LightInput {
                frames: &frames,
                camera: UniverseCamera {
                    frame: cp_universe::RefFrame::Body(id),
                    position,
                    orientation: DQuat::IDENTITY,
                    velocity: DVec3::ZERO,
                    fov_y: 1.,
                },
                env: Some(id),
                mode: &ViewMode::Eye,
                width: 1920,
                height: 1080,
                old_exposure: 1.,
                dt: 0.,
                isolate: None,
                perception,
            };
            let e4 = light_frame(&sys, &albedos, &lit, input(true), &[]);
            assert_eq!(e4.lighting.sun_angular_radius, 0.004_65);
            for live in [true, false] {
                let e5 = light_frame_with_irradiance(
                    &sys,
                    &albedos,
                    &lit,
                    input(live),
                    &[],
                    Some(&lut),
                    &mut 0.,
                );
                let angle = f64::from(e5.lighting.sun_angular_radius);
                assert!((angle.sin() * distance - half_edge).abs() < 0.01);
                assert_eq!(e5.data.lights[0].sun_angle, e4.data.lights[0].sun_angle);
                assert_eq!(e5.reflector_angles, e4.reflector_angles);
            }
        }
    }

    #[test]
    fn e5_reflector_radius_matches_the_selected_body_without_changing_the_e4_record() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(51_135 * 60)));
        let position = DVec3::NEG_X * (sys.body(moon).reference_radius() + 1.7);
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let input = LightInput {
            frames: &f,
            camera: UniverseCamera {
                frame: cp_universe::RefFrame::Body(moon),
                position,
                orientation: DQuat::IDENTITY,
                velocity: DVec3::ZERO,
                fov_y: 1.,
            },
            env: Some(moon),
            mode: &ViewMode::Eye,
            width: 1280,
            height: 720,
            old_exposure: 0.,
            dt: 0.,
            isolate: None,
            perception: false,
        };
        let mut frame = light_frame(&sys, &body_albedos(&sys, |_, _| None), &lit, input, &[]);
        assert!(frame.data.lights.iter().all(|l| l.shine_dir[3] == 0.));
        let expected = sys
            .sky_objects(&f, f[moon.index()].position, Some(moon))
            .into_iter()
            .find(|o| o.body == home)
            .unwrap();
        let original = frame.data;
        frame.apply_e5_reflector_angles();
        assert_eq!(
            frame.data.lights[0].shine_dir[3],
            expected.angular_radius as f32
        );
        for light in &mut frame.data.lights {
            light.shine_dir[3] = 0.;
        }
        assert_eq!(frame.data.bytes(), original.bytes());
    }

    #[test]
    fn e5_sky_single_scattering_matches_dense_f64_reference_in_100_directions() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_render::atmosphere::Transport;
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let air = sys.atmosphere(home).unwrap();
        let gravity = sys.gravity(home);
        let medium = body_medium(&sys, Some(home)).unwrap();
        let top = air.def().top;
        let radius = sys.body(home).cube().unwrap().half_edge();
        let origin = DVec3::Z * (radius + 1.7);
        let columns: [f64; 16] = std::array::from_fn(|i| air.column_fraction(top * i as f64 / 15.));
        for n in 0..100 {
            // Equal-area hemisphere about the subsolar face. The near-horizon
            // rays cross its edges and enter the rounded outer transition.
            let z = (f64::from(n) + 0.5) / 100.;
            let (s, c) = (2.39996323 * f64::from(n)).sin_cos();
            let ray = DVec3::new(c, s, 0.) * (1. - z * z).sqrt() + DVec3::Z * z;
            let extent = ((top - 1.7) / z).min((radius + top) / ray.x.abs().max(ray.y.abs()));
            let march = |steps: u32, table: bool| {
                let mut result = Transport::default();
                let mut start = 0.;
                for i in 1..=steps {
                    let f = f64::from(i) / f64::from(steps);
                    let end = extent * if table { f * f * (3. - 2. * f) } else { f };
                    let pos = origin + ray * (0.5 * (start + end));
                    let a = gravity.altitude(pos);
                    if a < top {
                        let e = gravity.up(pos).z.clamp(-1., 1.).asin().to_degrees();
                        let u = (15. * a / top).clamp(0., 15.);
                        let j = u as usize;
                        let fraction =
                            columns[j] + (columns[(j + 1).min(15)] - columns[j]) * u.fract();
                        let sun = air
                            .def()
                            .extinction
                            .map(|k| (-k * air_mass(e) * fraction).exp());
                        result = result.then(medium.segment(a, end - start, z, sun, false));
                    }
                    start = end;
                }
                result
            };
            let table = march(32, true);
            let reference = march(512, false);
            for channel in 0..3 {
                let relative = (table.scatter[channel] / reference.scatter[channel] - 1.).abs();
                assert!(
                    relative <= 0.02,
                    "direction {n} channel {channel}: {relative}"
                );
                assert!(
                    (table.transmission[channel] - reference.transmission[channel]).abs() <= 0.02
                );
            }
        }
    }

    #[test]
    fn e5_home_optics_cover_all_six_atmospheres_and_leave_two_vacua() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, _) = load_body(&systems, HEIMAT).unwrap();
        let id = |key: &str| sys.find(&format!("cubeplanet:{key}")).unwrap();
        for key in ["kiesel", "cinder"] {
            assert!(sys.atmosphere(id(key)).is_none());
        }
        let optics = |key: &str| {
            let air = sys.atmosphere(id(key)).unwrap().def();
            assert!(
                air.rayleigh.is_some()
                    && air.mie.is_some()
                    && air.absorption.is_some()
                    && air.mie_g.is_some()
                    && air.tint.is_some(),
                "missing optics for {key}"
            );
            let m = body_medium(&sys, Some(id(key))).unwrap();
            let zenith = m.segment(0., m.column_m(), 0.5, [1.; 3], false).scatter;
            (air, DVec3::from_array(zenith))
        };
        let (_, home) = optics("heimat");
        assert!(home.z > home.y && home.y > home.x);
        let (ignis, mustard) = optics("ignis");
        let a = ignis.absorption.unwrap();
        assert!(a[2] > a[1] && a[1] > a[0]);
        assert!(mustard.x > mustard.y && mustard.y > 2. * mustard.z);
        let (thalassa, pearl) = optics("thalassa");
        assert!(thalassa.mie.unwrap() > thalassa.rayleigh.unwrap()[2]);
        assert!(pearl.max_element() < 1.5 * pearl.min_element());
        let (_, steel) = optics("glacia");
        assert!(steel.z > steel.y && steel.y > steel.x);
        let (_, lavender) = optics("zephyr");
        assert!(lavender.z > lavender.x && lavender.x > lavender.y);
        let (_, dim) = optics("relikt");
        let y = DVec3::new(0.2126, 0.7152, 0.0722);
        assert!(dim.dot(y) <= 0.15 * home.dot(y));
    }

    #[test]
    fn e5_haze_colour_preserves_achromatic_energy_and_respects_the_gamut() {
        // A white atmosphere cannot receive more broadband energy from
        // the same illuminant simply because its channels peak together.
        let luma = Vec3::new(0.2126, 0.7152, 0.0722);
        let reference = Vec3::new(0.45, 0.62, 0.90).dot(luma);
        for colour in [
            Vec3::ONE,
            Vec3::new(0.63, 0.77, 0.86),
            Vec3::new(1., 0.8, 0.5),
        ] {
            let tint = Vec3::from_array(FarHaze::tint(colour));
            assert!((tint.dot(luma) - reference).abs() <= 2e-6);
            assert!((tint.normalize() - colour.normalize()).length() < 2e-6);
            assert!(tint.abs_diff_eq(Vec3::from_array(FarHaze::tint(0.1 * colour)), 2e-6));
        }
        assert_eq!(FarHaze::tint(Vec3::ZERO), [0.; 3]);
        let blue = Vec3::from_array(FarHaze::tint(Vec3::Z));
        assert_eq!(blue, Vec3::Z);
        assert!(blue.dot(luma) <= reference);
    }

    #[test]
    fn e5_haze_palette_fits_the_reserved_words_and_reconstructs_all_sixteen_samples() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let palette = FarHaze::for_system(&sys).unwrap();
        let rgb = palette.packed(home);
        assert_eq!(size_of_val(&rgb), 48);
        let sample =
            |i: usize| rgb.map(|channel| f32::from(channel[i / 4].to_le_bytes()[i % 4]) / 255.);
        for i in 0..16 {
            let angle = (-90. + 12. * i as f32).to_radians();
            let expected = palette.colour(home, angle.sin());
            for (shown, value) in sample(i).into_iter().zip(expected) {
                assert!(
                    (shown - value).abs() <= 0.51 / 255.,
                    "sample {i} | {shown} {value}"
                );
            }
        }
        assert_eq!(sample(0), [0.; 3]);
        assert!(sample(15)[2] > sample(15)[0]);
        assert_ne!(sample(8), sample(15));
        assert_eq!(
            palette.packed(sys.find("cubeplanet:cinder").unwrap()),
            [[0; 4]; 3]
        );
    }

    #[test]
    fn e5_far_haze_palette_uses_the_body_optics_and_keeps_e4_haze_unchanged() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let palette = FarHaze::for_system(&sys).unwrap();
        let ignis = sys.find("cubeplanet:ignis").unwrap();
        let a = palette.colour(home, 0.5);
        let b = palette.colour(ignis, 0.5);
        assert!(a[2] > a[0]);
        assert!(b[0] > b[2]);
        assert_eq!(
            palette.colour(sys.find("cubeplanet:cinder").unwrap(), 0.5),
            [0.; 3]
        );
        assert_eq!(
            legacy_haze(sys.atmosphere(home).unwrap().def()),
            [0.45, 0.62, 0.90]
        );
    }

    #[test]
    fn e5_media_follow_the_real_home_system_columns_and_vacuum() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let vacuum = cp_render::atmosphere::Medium::default();
        assert_eq!(body_medium(&sys, None).unwrap(), vacuum);
        assert_ne!(body_medium(&sys, Some(home)).unwrap(), vacuum);
        for id in sys.ids() {
            let medium = body_medium(&sys, Some(id)).unwrap();
            let Some(air) = sys.atmosphere(id) else {
                assert_eq!(medium, vacuum);
                continue;
            };
            let def = air.def();
            let dz = def.top / 4096.;
            let column: f64 = (0..4096)
                .map(|i| air.density_at_altitude((i as f64 + 0.5) * dz) * dz / def.surface_density)
                .sum();
            for (beta, k) in medium.extinction_per_m().into_iter().zip(def.extinction) {
                assert!((beta * column - k).abs() <= 0.01 * k + 1e-8);
            }
        }
    }
    #[test]
    fn u16_planets_light_terrain_but_only_kiesel_colours_the_night_sky() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(214_800)));
        let observer = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let eye = f[home.index()].point_to_parent(observer);
        let up = f[home.index()].direction_to_parent(sys.gravity(home).up(observer));
        let altitude_sine = |id: BodyId| (f[id.index()].position - eye).normalize().dot(up);
        let elevation = altitude_sine(sys.root()).asin().to_degrees();
        assert!(elevation < -20.);
        assert!(altitude_sine(sys.find("cubeplanet:kiesel").unwrap()) < 0.);
        assert!(altitude_sine(sys.find("cubeplanet:glacia").unwrap()) > 0.);
        // Until all eight root chunks have contributed every face is `albedo · tint` (L32 (10)).
        let fallback = |o: &cp_universe::BodyLight| {
            let photo = sys.photometry(o.body);
            let faces = [DVec3::from_array(photo.tint) * photo.albedo; 6];
            face_reflected_flux(&sys, &f, &faces, o)
        };
        let colours = |objects: &[cp_universe::BodyLight]| {
            sky_lighting(
                &sys,
                objects,
                fallback,
                Some(home),
                up,
                elevation,
                sys.sun_visibility(&f, eye, Some(home)),
                sys.irradiance(&f, eye) * SCALE,
            )
            .0
        };
        let dark = colours(&[]);
        let lit = colours(&sys.sky_objects(&f, eye, None));
        let floor = Vec3::splat(6e-9);
        for channel in [
            lit.sky_zenith,
            lit.sky_horizon,
            lit.sky_sunset,
            dark.sky_light,
            dark.ground,
        ] {
            assert_eq!(channel, floor);
        }
        assert!((lit.sky_light - dark.sky_light).min_element() > 0.);
        assert!((lit.ground - dark.ground).min_element() > 0.);
    }
    /// L32 (10): a body without a voxel world reflects with the system file's `albedo · tint`.
    #[test]
    fn a_body_without_a_voxel_world_keeps_the_system_albedo() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        let measured = [DVec3::new(0.1, 0.2, 0.3); 6];
        // Only Kiesel has a world here; every other body falls back.
        let albedos = body_albedos(&sys, |id, _| (id == kiesel).then_some(measured));
        assert_eq!(albedos.len(), sys.ids().len());
        let f = sys.frames_at(cp_universe::SimTime::ZERO);
        let eye = f[home.index()].position;
        for o in sys.sky_objects(&f, eye, None) {
            let faces = albedos[o.body.index()];
            if o.body == sys.root() {
                assert_eq!(faces, [DVec3::ZERO; 6]);
                continue;
            }
            let photo = sys.photometry(o.body);
            let fallback = DVec3::from_array(photo.tint) * photo.albedo;
            assert_eq!(
                faces,
                if o.body == kiesel {
                    measured
                } else {
                    [fallback; 6]
                }
            );
            assert!(fallback.min_element() > 0.);
            if o.sun_visible > 0. {
                assert!(face_reflected_flux(&sys, &f, &faces, &o).min_element() > 0.);
            }
        }
    }
    #[test]
    fn u16_kiesel_up_colours_the_night_sky() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        let observer = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let floor = Vec3::splat(6e-9);
        // Kiesel is up from before the evening -20° crossing (tick 185,226) until it sets near
        // tick 214,300. Until about tick 199,000 it stands in Heimat's shadow and reflects no
        // sunlight, so the night sky keeps its floor; afterwards it lights the sky.
        for (tick, eclipsed) in [(190_000, true), (204_000, false)] {
            let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(tick)));
            let eye = f[home.index()].point_to_parent(observer);
            let up = f[home.index()].direction_to_parent(sys.gravity(home).up(observer));
            let altitude_sine = |id: BodyId| (f[id.index()].position - eye).normalize().dot(up);
            let elevation = altitude_sine(sys.root()).asin().to_degrees();
            assert!(elevation < -20.);
            assert!(altitude_sine(kiesel) > 0.05);
            let objects = sys.sky_objects(&f, eye, None);
            let moon: Vec<_> = objects
                .iter()
                .copied()
                .filter(|o| o.body == kiesel)
                .collect();
            assert_eq!(moon[0].sun_visible == 0., eclipsed);
            // No voxel world is loaded here, so every face is `albedo · tint` (L32 (10)).
            let fallback = |o: &cp_universe::BodyLight| {
                let photo = sys.photometry(o.body);
                let faces = [DVec3::from_array(photo.tint) * photo.albedo; 6];
                face_reflected_flux(&sys, &f, &faces, o)
            };
            let colours = |objects: &[cp_universe::BodyLight]| {
                sky_lighting(
                    &sys,
                    objects,
                    fallback,
                    Some(home),
                    up,
                    elevation,
                    sys.sun_visibility(&f, eye, Some(home)),
                    sys.irradiance(&f, eye) * SCALE,
                )
                .0
            };
            let (dark, lit, moonlit) = (colours(&[]), colours(&objects), colours(&moon));
            // Without reflectors the three sky colours hold the night floor alone (no twilight
            // below -20°). A sunlit Kiesel raises every channel of all three above it, and
            // Kiesel alone colours them.
            for (dark, lit, moonlit) in [
                (dark.sky_zenith, lit.sky_zenith, moonlit.sky_zenith),
                (dark.sky_horizon, lit.sky_horizon, moonlit.sky_horizon),
                (dark.sky_sunset, lit.sky_sunset, moonlit.sky_sunset),
            ] {
                assert_eq!(dark, floor);
                assert_eq!(lit, moonlit);
                if eclipsed {
                    assert_eq!(lit, floor);
                } else {
                    assert!((lit - floor).min_element() > 0.);
                }
            }
        }
    }
    /// L37 (2): the `rim` lanes the light frame writes. y is 1 while a body's geometry is drawn:
    /// point weight below 1, not hidden behind the sun, not hidden by a probe's isolation; slot 0
    /// included, without `1 − w_s`. x is the rim weight inside the band of §6.6, in slot 0 times
    /// `1 − w_s`, and 0 wherever y is 0.
    #[test]
    fn rim_lanes_of_a_drawn_body_a_point_a_body_behind_the_sun_an_isolated_body_and_slot_0() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        // Every body with a voxel world carries a light slot, as `Worlds::load` lists them.
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let time = SimTime::at(cp_core::time::Tick(214_800));
        let f = sys.frames_at(time);
        let frame = |camera: UniverseCamera, env: Option<BodyId>, isolate: Option<BodyId>| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env,
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate,
                    perception: false,
                },
                &[],
            )
        };
        let rim = |l: &LightFrame, id: BodyId, env: Option<BodyId>| {
            let index = lit.iter().position(|(b, _)| *b == id).unwrap();
            l.data.lights[super::super::slot(index, id, env)].rim
        };
        let camera = |position: DVec3, toward: DVec3, fov_y: f64| UniverseCamera {
            frame: RefFrame::System,
            position,
            orientation: super::super::camera::look(toward - position, DVec3::Y),
            velocity: DVec3::ZERO,
            fov_y,
        };
        let size = |id: BodyId, eye: DVec3, fov_y: f64| {
            let half = sys.body(id).cube().unwrap().half_edge();
            pixels(2. * half, f[id.index()].position.distance(eye), fov_y, 1080)
        };
        let fov = 60f64.to_radians();
        // On Heimat's ground at the night start (the observer of `u16_kiesel_up_…`): Heimat is
        // slot 0 and fills the view; the largest other body is drawn, the smallest a pure point.
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let eye = f[home.index()].point_to_parent(ground);
        let up = f[home.index()].direction_to_parent(sys.gravity(home).up(ground));
        let view = camera(eye, eye + up, fov);
        let others: Vec<BodyId> = lit.iter().map(|(b, _)| *b).filter(|&b| b != home).collect();
        let by_size =
            |a: &&BodyId, b: &&BodyId| size(**a, eye, fov).total_cmp(&size(**b, eye, fov));
        let drawn = *others.iter().max_by(by_size).unwrap();
        let point = *others.iter().min_by(by_size).unwrap();
        assert!(size(drawn, eye, fov) > 4.);
        assert!(!super::super::represent::behind_sun(&sys, &f, eye, drawn));
        assert!(size(point, eye, fov) < 2.);
        let env = Some(home);
        let l = frame(view, env, None);
        assert_eq!(rim(&l, home, env), [0., 1., 0., 0.], "slot 0 on the ground");
        assert_eq!(rim(&l, drawn, env)[1], 1., "a drawn body");
        assert_eq!(rim(&l, point, env), [0.; 4], "a pure point");
        // A probe's isolation of Heimat hides every other body; Heimat stays drawn.
        let l = frame(view, env, Some(home));
        assert_eq!(rim(&l, drawn, env), [0.; 4], "a body the isolation hides");
        assert_eq!(rim(&l, home, env)[1], 1.);
        let l = frame(view, env, Some(drawn));
        assert_eq!(rim(&l, drawn, env)[1], 1.);
        assert_eq!(
            rim(&l, home, env),
            [0.; 4],
            "slot 0 hidden by the isolation"
        );
        // Three solar radii behind the sun, a narrow view on `drawn`: its hull lies behind the sun
        // and wide enough to be drawn, so only the sun hides it. Sideways the sun does not.
        let sun = f[sys.root().index()].position;
        let r = sys.body(sys.root()).reference_radius();
        let away = (sun - f[drawn.index()].position).normalize();
        let narrow = 1e-6;
        for (eye, hidden) in [
            (sun + away * 3. * r, true),
            (sun + away.any_orthonormal_vector() * 3. * r, false),
        ] {
            assert_eq!(
                super::super::represent::behind_sun(&sys, &f, eye, drawn),
                hidden
            );
            assert!(
                size(drawn, eye, narrow) > 4.,
                "{}",
                size(drawn, eye, narrow)
            );
            let l = frame(camera(eye, f[drawn.index()].position, narrow), None, None);
            let lanes = rim(&l, drawn, None);
            assert_eq!(
                lanes[1],
                if hidden { 0. } else { 1. },
                "behind the sun: {hidden}"
            );
            if hidden {
                assert_eq!(lanes[0], 0.);
            }
        }
        // Slot 0 in orbit at 1.5 n px of edge-on size, inside the rim band: x is the rim weight
        // (here `1 − w_s` = 1), y is 1.
        let cube = sys.body(home).cube().unwrap();
        let cells = root_cells(cube);
        let focal = 540. / (0.5 * fov).tan();
        let distance = 2. * cube.half_edge() * focal / (1.5 * cells);
        let centre = f[home.index()].position;
        let eye = centre + up * distance;
        let l = frame(camera(eye, centre, fov), env, None);
        let lanes = rim(&l, home, env);
        let weight = rim_weight(size(home, eye, fov), cells) as f32;
        assert!((weight - 0.5).abs() < 1e-3, "{weight}");
        assert_eq!(lanes, [weight, 1., 0., 0.], "slot 0 in its rim band");
    }

    /// Action 1 of beauty round 1: the brightness caps act only on live frames. (b) On the ground
    /// at night P stays the ground's, and a far body above the cap carries one factor on its
    /// terrain, cube and point light; (a) in orbit P is capped by the brightest resolved body.
    /// Without perception (the photometer, fixed exposures) the frame is the physical one.
    #[test]
    fn brightness_caps_hold_only_with_perception() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        // The night start (shot 3): Glacia, about 8 px, stands 30° from the zenith.
        let f = sys.frames_at(SimTime::at(cp_core::time::Tick(214_800)));
        let glacia = sys.find("cubeplanet:glacia").unwrap();
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let eye = f[home.index()].point_to_parent(ground);
        let up = f[home.index()].direction_to_parent(sys.gravity(home).up(ground));
        let fov = 60f64.to_radians();
        let look_at = |eye: DVec3, at: DVec3| UniverseCamera {
            frame: RefFrame::System,
            position: eye,
            orientation: super::super::camera::look(at - eye, up),
            velocity: DVec3::ZERO,
            fov_y: fov,
        };
        let frame = |camera: UniverseCamera, env: Option<BodyId>, perception: bool| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env,
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            )
        };
        let slot_of = |id: BodyId, env: Option<BodyId>| {
            super::super::slot(lit.iter().position(|(b, _)| *b == id).unwrap(), id, env)
        };
        let view = look_at(eye, f[glacia.index()].position);
        let env = Some(home);
        let (live, physical) = (frame(view, env, true), frame(view, env, false));
        assert_eq!(
            live.sky.exposure, physical.sky.exposure,
            "P stays the ground's"
        );
        let p = f64::from(live.sky.exposure);
        let s = slot_of(glacia, env);
        let k = f64::from(live.data.lights[s].solar_rgb[0] / physical.data.lights[s].solar_rgb[0]);
        assert!(k < 1e-2, "{k}");
        let ratio = |a: f32, b: f32| f64::from(a) / f64::from(b);
        assert!(
            (ratio(
                live.data.lights[s].shine_rgb[1],
                physical.data.lights[s].shine_rgb[1]
            ) - k)
                .abs()
                < 1e-6 * k
        );
        for (a, b) in live.data.far_faces[s]
            .iter()
            .zip(&physical.data.far_faces[s])
        {
            if b[1] > 0. {
                assert!((ratio(a[1], b[1]) - k).abs() < 1e-5 * k);
            }
        }
        // The cap: the brightest face, pre-exposed and weighted by size, at RESOLVED_OWN_LIT.
        let body = f[glacia.index()];
        let toward = (body.position - eye).normalize();
        let half = sys.body(glacia).cube().unwrap().half_edge();
        let size = pixels(2. * half, body.position.distance(eye), fov, 1080);
        assert!(size > RESOLVED_PX.0 && size < RESOLVED_PX.1, "{size}");
        let air = physical.data.air;
        let column = f64::from(air.up_column[3]);
        let ext = DVec3::new(0.075, 0.14, 0.30);
        let optical = (-ext * (column * air_mass(toward.dot(up).asin().to_degrees()))).exp();
        let face = brightest_face(
            &albedos[glacia.index()],
            optical,
            body.orientation,
            (f[sys.root().index()].position - body.position).normalize(),
            -toward,
            sys.irradiance(&f, body.position) * SCALE,
        );
        // Glacia's 8 px disc takes the small disc's level (O8).
        assert!((face * p * k * resolved_weight(size) / own_level(size) - 1.).abs() < 1e-4);
        assert_eq!(own_level(size), RESOLVED_DISC_LIT);
        // The home body, the ground's ambient light and the bodies below 4 px keep their light
        // (the diffuse night sky's dark adaptation, action 6, has its own test).
        assert_eq!(
            live.data.lights[0].solar_rgb,
            physical.data.lights[0].solar_rgb
        );
        assert_eq!(live.lighting.sky_light, physical.lighting.sky_light);
        assert_eq!(live.lighting.ground, physical.lighting.ground);
        for &(id, cube) in &lit {
            let size = pixels(
                2. * cube.half_edge(),
                f[id.index()].position.distance(eye),
                fov,
                1080,
            );
            if id != home && size < RESOLVED_PX.0 {
                let s = slot_of(id, env);
                assert_eq!(
                    live.data.lights[s].solar_rgb,
                    physical.data.lights[s].solar_rgb
                );
            }
        }
        // (a) 300 km above Heimat (shot 17): the field meter's cap lowers P, so the brightest face
        // of every resolved body in full view shows at most at RESOLVED_FIELD_LIT.
        let centre = f[home.index()].position;
        let orbit = centre + up * (sys.body(home).reference_radius() + 300_000.);
        let view = look_at(orbit, centre);
        let (live, physical) = (frame(view, env, true), frame(view, env, false));
        assert!(live.sky.exposure < physical.sky.exposure);
        let body = f[home.index()];
        let face = brightest_face(
            &albedos[home.index()],
            DVec3::ONE,
            body.orientation,
            (f[sys.root().index()].position - centre).normalize(),
            (orbit - centre).normalize(),
            sys.irradiance(&f, centre) * SCALE,
        );
        assert!(face * f64::from(live.sky.exposure) <= RESOLVED_FIELD_LIT * (1. + 1e-6));
        // The photometer's entry never applies them.
        assert_eq!(frame(view, env, false).data.bytes(), physical.data.bytes());
    }

    /// Action 6 of beauty round 1: at night on the ground with air the live frame views the
    /// diffuse sky dark-adapted, the panorama at the gain max(1, P_dark / P) and the night floor
    /// of the background colours at DARK_FLOOR; P, the ground's ambient light and the stars keep
    /// theirs. By day, in the map and without perception nothing changes.
    #[test]
    fn the_diffuse_night_sky_is_dark_adapted_only_in_live_eye_frames_at_night() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let frame = |tick: u64, mode: &ViewMode, perception: bool| {
            let f = sys.frames_at(SimTime::at(cp_core::time::Tick(tick)));
            let eye = f[home.index()].point_to_parent(ground);
            let up = f[home.index()].direction_to_parent(sys.gravity(home).up(ground));
            let sun = (f[sys.root().index()].position - eye).normalize();
            let camera = UniverseCamera {
                frame: RefFrame::System,
                position: eye,
                orientation: super::super::camera::look(up + up.any_orthonormal_vector(), up),
                velocity: DVec3::ZERO,
                fov_y: 60f64.to_radians(),
            };
            let frame = light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env: Some(home),
                    mode,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            );
            (frame, sun.dot(up).asin().to_degrees())
        };
        // The night start of shot 3 and noon of the first day.
        let (night, noon) = (214_800, 0);
        let ((live, elevation), (physical, _)) = (
            frame(night, &ViewMode::Eye, true),
            frame(night, &ViewMode::Eye, false),
        );
        assert!(elevation < -20., "{elevation}");
        assert_eq!(live.sky.exposure, physical.sky.exposure);
        let p = f64::from(live.sky.exposure);
        let gain = (DARK_EXPOSURE / p).max(1.);
        assert!(gain > 10., "{gain}");
        assert!((f64::from(live.diffuse_gain) / gain - 1.).abs() < 1e-6);
        assert_eq!(physical.diffuse_gain, 1.);
        // O5: the panorama's contrast in the dark-adapted night only.
        assert_eq!(f64::from(live.diffuse_contrast), DIFFUSE_CONTRAST);
        assert_eq!(physical.diffuse_contrast, 0.);
        // Only the physical part of the sky can light clouds. Cloud opacity
        // itself, the air column and the exposure keep their original values.
        let y = Vec3::new(0.2126, 0.7152, 0.0722);
        let share = live.data.exposure_fill[3];
        assert!((0.0..1.0).contains(&share) && share > 0.);
        assert!(
            ((1. - share) * live.lighting.sky_zenith.dot(y) - physical.lighting.sky_zenith.dot(y))
                .abs()
                < 1e-7
        );
        assert_eq!(physical.data.exposure_fill[3], 0.);
        assert_eq!(live.clouds, physical.clouds);
        assert_eq!(live.sky.air.up_column, physical.sky.air.up_column);
        // The sky pass shows the floor at DARK_FLOOR times §6.5's floor at P_dark, past its dusk
        // hold; the physical sky at the night start lies far below it.
        let sky_gain = live.lighting.sky_gain;
        assert_eq!(sky_gain, physical.lighting.sky_gain);
        let floor =
            Vec3::from_array(DARK_FLOOR.1) * dark_floor(elevation, p as f32, gain, sky_gain);
        let shown = (floor * sky_gain).dot(Vec3::new(0.2126, 0.7152, 0.0722));
        assert!(
            (f64::from(shown) / (DARK_FLOOR.0 * NIGHT_FLOOR * DARK_EXPOSURE) - 1.).abs() < 1e-3,
            "{shown}"
        );
        assert!(physical.lighting.sky_zenith.max_element() < 0.01 * floor.min_element());
        let expected = soft_floor(physical.lighting.sky_zenith, floor);
        assert!(
            (live.lighting.sky_zenith - expected).abs().max_element() < 1e-5 * floor.max_element(),
            "{} {expected}",
            live.lighting.sky_zenith
        );
        assert!(
            live.lighting.sky_zenith.z > live.lighting.sky_zenith.x,
            "blue-grey"
        );
        // The soft floor keeps a sky well above it and shows the floor where the sky is dark.
        let moonlit = Vec3::new(0.02, 0.05, 0.12);
        let low = Vec3::splat(0.01);
        assert!((soft_floor(moonlit, low) - moonlit).abs().max_element() < 1e-3);
        assert!((soft_floor(Vec3::ZERO, low) - low).abs().max_element() < 1e-7);
        assert_eq!(live.lighting.sky_light, physical.lighting.sky_light);
        assert_eq!(live.lighting.ground, physical.lighting.ground);
        // By day and in the map the live frame keeps the physical sky.
        let ((day, elevation), (day_physical, _)) = (
            frame(noon, &ViewMode::Eye, true),
            frame(noon, &ViewMode::Eye, false),
        );
        assert!(elevation > 0., "{elevation}");
        assert_eq!(day.diffuse_gain, 1.);
        assert_eq!(day.diffuse_contrast, 0.);
        assert_eq!(day.data.exposure_fill[3], 0.);
        assert_eq!(day.lighting.sky_zenith, day_physical.lighting.sky_zenith);
        let map = ViewMode::Map(super::super::MapState {
            focus: super::super::MapFocus::System,
            distance_m: 2.,
            yaw: 0.,
            pitch: 0.,
        });
        assert_eq!(
            frame(night, &map, true).0.lighting.sky_zenith,
            frame(night, &map, false).0.lighting.sky_zenith
        );
        // Under Kiesel's nearly full sky (33° up, the sun 25° below the horizon) the eye stays
        // at P: the moonlit sky keeps its light and colour, the Milky Way its gain.
        let full = 111_180 * 60;
        let ((moonlit, elevation), (moonlit_physical, _)) = (
            frame(full, &ViewMode::Eye, true),
            frame(full, &ViewMode::Eye, false),
        );
        assert!(elevation < -20., "{elevation}");
        assert_eq!(moonlit.diffuse_gain, 1.);
        assert_eq!(moonlit.diffuse_contrast, 0.);
        assert_eq!(moonlit.data.exposure_fill[3], 0.);
        assert_eq!(
            moonlit.lighting.sky_zenith,
            moonlit_physical.lighting.sky_zenith
        );
    }

    /// Action 8 of beauty round 1: in totality the horizon's remaining light turns to the ring's
    /// orange at its own luminance, and the live eye on the ground takes at most
    /// ECLIPSE_EXPOSURE_RISE times the exposure the view would have without the eclipse.
    #[test]
    fn totality_keeps_a_warm_horizon_and_a_capped_exposure() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        // Shot 5's epoch, on the axis of Kiesel's shadow, where it meets Heimat.
        let f = sys.frames_at(SimTime::at(cp_core::time::Tick(134_355 * 60)));
        let (h, star) = (f[home.index()], f[sys.root().index()]);
        let m = f[sys.find("cubeplanet:kiesel").unwrap().index()];
        let half = sys.body(home).cube().unwrap().half_edge();
        let axis = (m.position - star.position).normalize();
        let (mut lo, mut hi) = (0.0, m.position.distance(h.position) + 2.0 * half);
        for _ in 0..100 {
            let mid = 0.5 * (lo + hi);
            if h.point_to_body(m.position + axis * mid).abs().max_element() > half {
                lo = mid
            } else {
                hi = mid
            }
        }
        let surface = h.point_to_body(m.position + axis * hi);
        let site = surface + sys.gravity(home).up(surface) * 2.0;
        let eye = h.point_to_parent(site);
        let up = h.direction_to_parent(sys.gravity(home).up(site));
        assert_eq!(sys.sun_visibility(&f, eye, Some(home)), 0.0);
        let camera = UniverseCamera {
            frame: RefFrame::System,
            position: eye,
            orientation: super::super::camera::look(star.position - eye, up),
            velocity: DVec3::ZERO,
            fov_y: 60f64.to_radians(),
        };
        let frame = |frames: &[BodyFrame], perception: bool| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames,
                    camera,
                    env: Some(home),
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            )
        };
        let (live, physical) = (frame(&f, true), frame(&f, false));
        let p = f64::from(live.sky.exposure);
        assert!(
            f64::from(physical.sky.exposure) > ECLIPSE_EXPOSURE_RISE * 1.5,
            "{}",
            physical.sky.exposure
        );
        // The view without the eclipse: the same site twenty minutes earlier, the sun 2.5° higher
        // and in full view.
        let before = sys.frames_at(SimTime::at(cp_core::time::Tick((134_355 - 1200) * 60)));
        let eye_before = before[home.index()].point_to_parent(site);
        assert_eq!(sys.sun_visibility(&before, eye_before, Some(home)), 1.0);
        let open = f64::from(
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &before,
                    camera: UniverseCamera {
                        position: eye_before,
                        ..camera
                    },
                    env: Some(home),
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception: true,
                },
                &[],
            )
            .sky
            .exposure,
        );
        assert!(
            (p / (ECLIPSE_EXPOSURE_RISE * open) - 1.).abs() < 0.1,
            "{p} {open}"
        );
        // The warm ring: the horizon's colours turn orange at the luminance they had.
        let luminance = Vec3::new(0.2126, 0.7152, 0.0722);
        for c in [live.lighting.sky_horizon, live.lighting.sky_sunset] {
            assert!(c.x > c.y && c.y > c.z, "{c}");
            let ratio = c / Vec3::from_array(TOTALITY_RING);
            assert!(
                (ratio.max_element() / ratio.min_element() - 1.).abs() < 1e-4,
                "{c}"
            );
        }
        let objects = sys.sky_objects(&f, eye, None);
        let flux =
            |o: &cp_universe::BodyLight| face_reflected_flux(&sys, &f, &albedos[o.body.index()], o);
        let elevation = up
            .dot((star.position - eye).normalize())
            .asin()
            .to_degrees();
        let irradiance = sys.irradiance(&f, eye) * SCALE;
        let colours = |visible: f64| {
            sky_lighting(
                &sys,
                &objects,
                flux,
                Some(home),
                up,
                elevation,
                visible,
                irradiance,
            )
            .0
        };
        let (dark, day) = (colours(0.), colours(1.));
        for (dark, day) in [
            (dark.sky_horizon, day.sky_horizon),
            (dark.sky_sunset, day.sky_sunset),
        ] {
            let night = 6e-9_f32;
            let (a, b) = ((dark - night).dot(luminance), (day - night).dot(luminance));
            assert!((a / b / 0.3 - 1.).abs() < 1e-3, "{a} {b}");
        }
        // Without the eclipse nothing changes, and the photometer keeps the physical exposure.
        assert_eq!(colours(1.).sky_horizon, day.sky_horizon);
        assert!(physical.sky.exposure > live.sky.exposure);
    }

    #[test]
    fn a_cap_fades_in_with_size_and_never_raises_a_body() {
        assert_eq!(resolved_factor(1., 1e4, RESOLVED_PX.0), 1.);
        assert_eq!(resolved_factor(1., 1e4, 2.), 1.);
        assert_eq!(resolved_factor(1e-3, 1e3, 40.), 1.);
        assert!((resolved_factor(1., 1e4, 40.) * 1e4 - RESOLVED_OWN_LIT).abs() < 1e-9);
        // A small disc four times over its cap takes the cap over the band without a step.
        let mut last = 1.;
        for i in 0..=600 {
            let size = RESOLVED_PX.0 + f64::from(i) * 0.01;
            let k = resolved_factor(1., 4. * RESOLVED_DISC_LIT, size);
            assert!(k <= last && k > 0., "{size}");
            assert!(last - k < 0.01, "continuous at {size}");
            last = k;
        }
        assert!((last - 0.25).abs() < 1e-12);
        // O8: from the small disc's level to the moon's, continuously, never above the moon's.
        assert_eq!(own_level(DISC_PX.0), RESOLVED_DISC_LIT);
        assert_eq!(own_level(DISC_PX.1), RESOLVED_OWN_LIT);
        let mut level = own_level(DISC_PX.0);
        for i in 1..=1600 {
            let next = own_level(DISC_PX.0 + f64::from(i) * 0.01);
            assert!(next >= level && next - level < 0.01 && next <= RESOLVED_OWN_LIT);
            level = next;
        }
    }

    /// O1 of beauty round 2: the field meter's cap (a) weighs a body by its share of the frame,
    /// so a disc of a few pixels does not darken the frame. In the approach to Kiesel's near face
    /// (shot 13, 20 km out at the route's start) Thalassa's 6 px disc capped P 19-fold; now the
    /// live exposure is the field meter's, as without perception, while a 14 px disc counts fully.
    #[test]
    fn a_spot_of_light_does_not_set_the_field_meter() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        assert_eq!(share_weight(6.4, 1920, 1080), 0.);
        assert_eq!(share_weight(14.4, 1920, 1080), 1.);
        assert!(share_weight(10., 1920, 1080) > 0. && share_weight(10., 1920, 1080) < 1.);
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, _) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        let thalassa = sys.find("cubeplanet:thalassa").unwrap();
        let f = sys.frames_at(SimTime::ZERO);
        let half = sys.body(kiesel).cube().unwrap().half_edge();
        let position = DVec3::NEG_X * (half + 20_000.);
        let camera = UniverseCamera {
            frame: RefFrame::Body(kiesel),
            position,
            orientation: super::super::camera::look(-position, DVec3::Y),
            velocity: DVec3::ZERO,
            fov_y: 60f64.to_radians(),
        };
        let frame = |perception: bool| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env: Some(kiesel),
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            )
        };
        // Thalassa is in the frame and lit, a few pixels wide.
        let k = f[kiesel.index()];
        let eye = k.point_to_parent(position);
        let toward = (f[thalassa.index()].position - eye).normalize();
        let axes = ViewAxes {
            forward: k.direction_to_parent(camera.orientation * DVec3::NEG_Z),
            right: k.direction_to_parent(camera.orientation * DVec3::X),
            up: k.direction_to_parent(camera.orientation * DVec3::Y),
            half_fov: camera.fov_y * 0.5,
            aspect: 1920. / 1080.,
        };
        assert!(axes.outside(toward) < 0.);
        let half_t = sys.body(thalassa).cube().unwrap().half_edge();
        let size = pixels(
            2. * half_t,
            f[thalassa.index()].position.distance(eye),
            60f64.to_radians(),
            1080,
        );
        assert!(size > RESOLVED_PX.0 && size < 6.4, "{size}");
        assert_eq!(frame(true).sky.exposure, frame(false).sky.exposure);
    }

    /// O4 of beauty round 2: at night on airless ground the live eye takes the exposure of the
    /// ground's own light, here the full Heimat's shine on Kiesel's near face, and Heimat takes the
    /// field meter's cap as its own factor on terrain, cube and point; Kiesel's own light keeps P.
    #[test]
    fn airless_night_ground_takes_its_own_exposure() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        // Shot 16's time: full Heimat over Kiesel's night side.
        let f = sys.frames_at(SimTime::at(cp_core::time::Tick(51_135 * 60)));
        let half = sys.body(kiesel).cube().unwrap().half_edge();
        let ground = DVec3::NEG_X * (half + 1.7);
        let moon = f[kiesel.index()];
        let heimat = moon.point_to_body(f[home.index()].position);
        let camera = UniverseCamera {
            frame: RefFrame::Body(kiesel),
            position: ground,
            orientation: super::super::camera::look(heimat - ground, DVec3::NEG_X),
            velocity: DVec3::ZERO,
            fov_y: 60f64.to_radians(),
        };
        let eye = moon.point_to_parent(ground);
        let up = moon.direction_to_parent(sys.gravity(kiesel).up(ground));
        let sun = (f[sys.root().index()].position - eye).normalize();
        assert!(
            up.dot(sun).asin().to_degrees() < AIRLESS_NIGHT.0,
            "night on the near face"
        );
        let frame = |perception: bool| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env: Some(kiesel),
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            )
        };
        let (live, physical) = (frame(true), frame(false));
        // The ground's light: Heimat's shine on the horizontal (no sun, no sky).
        assert_eq!(live.local_rod_weight, 1.);
        assert_eq!(physical.local_rod_weight, 0.);
        let objects = sys.sky_objects(&f, eye, None);
        let shine: f64 = objects
            .iter()
            .filter(|o| o.body != sys.root() && o.body != kiesel)
            .map(|o| {
                face_reflected_flux(&sys, &f, &albedos[o.body.index()], o)
                    .dot(DVec3::new(0.2126, 0.7152, 0.0722))
                    * up.dot(o.direction).max(0.)
            })
            .sum();
        let p = f64::from(live.sky.exposure);
        assert!(
            (p / (3. / (shine + 6e-9)).powf(0.7) - 1.).abs() < 1e-5,
            "{p} {shine}"
        );
        assert!(p > 3. * f64::from(physical.sky.exposure));
        // Heimat's brightest face shows at the field meter's cap.
        let slot = super::super::slot(
            lit.iter().position(|(b, _)| *b == home).unwrap(),
            home,
            Some(kiesel),
        );
        let k = f64::from(
            live.data.lights[slot].solar_rgb[0] / physical.data.lights[slot].solar_rgb[0],
        );
        let o = objects.iter().find(|o| o.body == home).unwrap();
        let face = brightest_face(
            &albedos[home.index()],
            DVec3::ONE,
            f[home.index()].orientation,
            (f[sys.root().index()].position - f[home.index()].position).normalize(),
            -o.direction,
            sys.irradiance(&f, f[home.index()].position) * SCALE,
        );
        assert!(
            (face * p * k / RESOLVED_FIELD_LIT - 1.).abs() < 1e-4,
            "{}",
            face * p * k
        );
        assert_eq!(
            live.data.lights[0].solar_rgb,
            physical.data.lights[0].solar_rgb
        );
    }

    /// O2 of beauty round 2: in a total lunar eclipse the capped Kiesel shows its copper. With
    /// §6.3's umbral glow the eclipse dims Kiesel's light by d (0.0018 in luminance); the eye
    /// sees the capped body dimmed by d^ECLIPSE_PERCEIVED, within U14's 10 %. The photometer keeps
    /// the physical light.
    #[test]
    fn totality_shows_the_copper_of_the_umbral_glow() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::RefFrame;
        let systems =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let lit: Vec<(BodyId, &CubeDef)> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|c| (id, c)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let kiesel = sys.find("cubeplanet:kiesel").unwrap();
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let time = super::super::showcase::mid_totality(&sys, home, kiesel, ground).unwrap();
        let f = sys.frames_at(time);
        let h = f[home.index()];
        let camera = UniverseCamera {
            frame: RefFrame::Body(home),
            position: ground,
            orientation: super::super::camera::look(
                h.point_to_body(f[kiesel.index()].position) - ground,
                sys.gravity(home).up(ground),
            ),
            velocity: DVec3::ZERO,
            fov_y: 60f64.to_radians(),
        };
        let frame = |perception: bool| {
            light_frame(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &f,
                    camera,
                    env: Some(home),
                    mode: &ViewMode::Eye,
                    width: 1920,
                    height: 1080,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
            )
        };
        let (live, physical) = (frame(true), frame(false));
        let slot = super::super::slot(
            lit.iter().position(|(b, _)| *b == kiesel).unwrap(),
            kiesel,
            Some(home),
        );
        let k = f64::from(
            live.data.lights[slot].solar_rgb[0] / physical.data.lights[slot].solar_rgb[0],
        );
        // The cap without the eclipse.
        let eye = h.point_to_parent(ground);
        let objects = sys.sky_objects(&f, eye, None);
        let o = objects.iter().find(|o| o.body == kiesel).unwrap();
        assert_eq!(o.sun_visible, 0.);
        let up = h.direction_to_parent(sys.gravity(home).up(ground));
        let column = f64::from(physical.data.air.up_column[3]);
        let ext = DVec3::new(0.075, 0.14, 0.30);
        let optical = (-ext * (column * air_mass(o.direction.dot(up).asin().to_degrees()))).exp();
        let moon = f[kiesel.index()];
        let face = brightest_face(
            &albedos[kiesel.index()],
            optical,
            moon.orientation,
            (f[sys.root().index()].position - moon.position).normalize(),
            -o.direction,
            sys.irradiance(&f, moon.position) * SCALE,
        );
        let half = sys.body(kiesel).cube().unwrap().half_edge();
        let size = pixels(2. * half, o.distance, 60f64.to_radians(), 1080);
        let p = f64::from(live.sky.exposure);
        let cap = resolved_factor(face, p, size);
        assert!(cap < 1e-2, "{cap}");
        // The eclipse's dimming of Kiesel's light: every lit face in the umbra, the glow floor.
        let glow = [0.5, 0.10, 0.04];
        let d = 0.01 * (0.2126 * glow[0] + 0.7152 * glow[1] + 0.0722 * glow[2]);
        let perceived = k / cap * d;
        assert!(
            (perceived / d.powf(ECLIPSE_PERCEIVED) - 1.).abs() < 0.02,
            "{perceived} {d}"
        );
        assert!(perceived < 0.1, "within U14's lunar bound");
        assert!(perceived > 10. * d);
    }

    #[test]
    fn only_heimat_carries_the_cloud_layer() {
        assert_eq!(cloud_opacity(true, true, 0.0), 1.0);
        assert!((cloud_opacity(true, true, 3000.0) - 0.5).abs() < 1e-6);
        assert_eq!(cloud_opacity(true, true, 5000.0), 0.0);
        assert_eq!(cloud_opacity(false, true, 0.0), 0.0);
        assert_eq!(cloud_opacity(true, false, 0.0), 0.0);
    }
    use cp_universe::{Obb, sun_silhouette_visibility};
    #[test]
    fn preselection_contains_all_receivers_with_a_partial_or_total_eclipse() {
        let star = Obb {
            centre: DVec3::Z * 950.0,
            rotation: DQuat::from_rotation_x(0.52),
            half_extent: DVec3::splat(35.0),
        };
        let mut rng = cp_core::hash::Rng::new(401, 3);
        let mut count = 0;
        let mut rejected = 0;
        for i in 0..2048 {
            let at = DVec3::new(rng.range_f64(-15.0, 15.0), rng.range_f64(-15.0, 15.0), 10.0);
            let occ = Obb {
                centre: DVec3::new(
                    rng.range_f64(-80.0, 80.0),
                    rng.range_f64(-50.0, 50.0),
                    rng.range_f64(40.0, 1120.0),
                ),
                rotation: DQuat::from_rotation_y(f64::from(i) * 0.17),
                half_extent: DVec3::splat(9.0),
            };
            let accepted = possible(
                DVec3::ZERO,
                25.0,
                star.centre,
                star.half_extent.length(),
                occ.centre,
                occ.half_extent.length(),
            );
            if sun_silhouette_visibility(at, &star, &[occ]) < 1.0 - 1e-12 {
                assert!(accepted);
                count += 1;
            }
            if !accepted {
                rejected += 1;
            }
        }
        assert!(count > 20 && rejected > 20);
    }
    #[test]
    fn exposure_field_covers_the_whole_16_by_9_frame() {
        let axes = ViewAxes {
            forward: DVec3::NEG_Z,
            right: DVec3::X,
            up: DVec3::Y,
            half_fov: 30f64.to_radians(),
            aspect: 1920.0 / 1080.0,
        };
        let towards = |right_deg: f64, up_deg: f64| {
            DVec3::new(
                right_deg.to_radians().tan(),
                up_deg.to_radians().tan(),
                -1.0,
            )
        };
        // The side edges lie 45.75° and the corners 49.66° off the axis.
        assert!(axes.outside(towards(45.0, 0.0)) < 0.0);
        assert!(axes.outside(towards(-45.0, 29.0)) < 0.0);
        let edge = (30f64.to_radians().tan() * 1920.0 / 1080.0).atan();
        assert!((axes.outside(towards(50.0, 0.0)) - (50f64.to_radians() - edge)).abs() < 1e-12);
        assert!((axes.outside(towards(0.0, -35.0)) - 5f64.to_radians()).abs() < 1e-12);
        assert_eq!(axes.outside(DVec3::Z), std::f64::consts::PI);
    }
    #[test]
    fn night_light_is_continuous_through_sunset_and_eclipse_contacts() {
        let color = |deg: f64, v: f64| {
            let sky = daylight(Sun {
                elevation_deg: deg,
                azimuth_deg: 0.0,
            });
            sky_colour(sky.sky_zenith, Vec3::splat(1e-6), deg, 0.02 + 0.98 * v, 4.0)
        };
        for elev in [-20.0, -6.0, 0.0, 3.0, 20.0] {
            for visibility in [0.0, 0.25, 1.0] {
                assert!(
                    color(elev - 1e-5, visibility).distance(color(elev + 1e-5, visibility)) < 1e-5
                );
                assert!(
                    color(elev, (visibility - 1e-6).max(0.0))
                        .distance(color(elev, (visibility + 1e-6).min(1.0)))
                        < 1e-5
                );
            }
        }
        assert!(color(-24.0, 0.0).min_element() > 0.0);
    }
}
