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
    looks: Vec<Option<super::clouds::AirLook>>,
    ceilings: Vec<Option<super::clouds::Ceiling>>,
    cloud_reflection: Vec<Option<(f64, DVec3)>>,
    live_pack: bool,
    pub(super) clouds_enabled: bool,
}
impl FarHaze {
    pub(super) fn load(world: &Worlds) -> Result<Self, crate::Failure> {
        let mut tables = Self::for_system(&world.sys)?;
        tables.live_pack = world.pack == crate::content_check::Pack::Live;
        Ok(tables)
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
        let table = super::clouds::CloudTable::load(sys)?;
        let cloud_reflection = sys
            .ids()
            .map(|id| table.reflection(&sys.body(id).key))
            .collect();
        let looks = sys
            .ids()
            .map(|id| table.air_look(&sys.body(id).key))
            .collect();
        let ceilings = sys
            .ids()
            .map(|id| {
                let body = sys.body(id);
                table.ceiling(&body.key, body.cube().map_or(0., |cube| cube.sea_level))
            })
            .collect();
        Ok(Self {
            colours,
            packed,
            sky,
            looks,
            ceilings,
            cloud_reflection,
            live_pack: false,
            clouds_enabled: true,
        })
    }

    /// Colour of the selected reflector. Approximate a lit face with the same vertical
    /// haze column as universe_far_model and a mean sheet of cloud above the terrain.
    /// Keep the measured flux for the meter, source selection and brightness of the beam.
    fn shine(
        &self,
        sys: &cp_universe::SystemDef,
        frames: &[BodyFrame],
        faces: &[DVec3; 6],
        source: &cp_universe::BodyLight,
        flux: DVec3,
    ) -> DVec3 {
        let id = source.body;
        let clouds = self.cloud_reflection[id.index()].filter(|_| self.clouds_enabled);
        let air = sys.atmosphere(id);
        if clouds.is_none() && air.is_none() {
            return flux;
        }
        let transmission = air.map_or(DVec3::ONE, |air| {
            (-0.1 * DVec3::from_array(air.def().extinction)).exp()
        });
        let haze = Vec3::from_array(self.colour(id, 1.)).as_dvec3() * (std::f64::consts::PI / 4.);
        let visible = faces.map(|ground| {
            let clear = ground * transmission + haze * (DVec3::ONE - transmission);
            clouds.map_or(clear, |(cover, tops)| {
                clear.lerp(tops * transmission, cover)
            })
        });
        let colour = face_reflected_flux(sys, frames, &visible, source);
        let y = DVec3::new(0.2126, 0.7152, 0.0722);
        let level = colour.dot(y);
        if level > 0. {
            colour * (flux.dot(y) / level)
        } else {
            flux
        }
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
        ids: impl Iterator<Item = BodyId> + Clone,
        env: Option<BodyId>,
        clouds_enabled: bool,
    ) {
        self.clouds.apply(frame, sys, env, clouds_enabled);
        self.clouds
            .apply_space(frame, sys, ids.clone(), env, clouds_enabled);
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
        renderer.set_airless_eye(frame.airless_eye);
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
/// Ratios of the eye's altitude over the environment body to that over its nearest neighbour
/// between which a live frame turns the environment body into the far body it is after the
/// hand-over (A). `camera::environment` changes hands at 0.8 in one direction and at 1.25 in
/// the other.
const HANDOVER: [f64; 2] = [0.45, 0.78];
/// Edge-on sizes (px) over which the sunlit share of a body starts to count in its caps (A).
const STRIP_PX: (f64, f64) = (60., 200.);
/// Radiance of the sunlit rim of a body's air per unit of the sun's irradiance (A).
const RIM_LIT: f64 = 0.005;
/// Share of the environment body's outline from which its sunlit faces hold the exposure fully (A).
const SUNLIT_STRIP: f64 = 0.4;
/// A far body's own cap (b): where the exposure stays with the field around it (the ground at
/// night, the ground and the sky at dusk), its whole light stays at or below this level, which
/// shows the full moon's disc at about three quarters of AgX's display white (display-linear
/// 0.75 in the mean over its pixels, its brightest face at about 238 codes): the moon over a
/// moonlit landscape stays the brightest thing in the image, some 30 times the landscape, and
/// keeps the colours of its surface without clipping. By day and at dusk the cap leaves Kiesel
/// as it is.
const RESOLVED_OWN_LIT: f64 = 2.7;
/// The same in a live E5 frame, whose sky shows a glow around the moon beside it: the maria stay
/// visible on the full moon.
const LIVE_OWN_LIT: f64 = 0.8;
/// Level of the light on sunlit airless ground, pre-exposed and before its albedo (A): Kiesel's
/// noon keeps its exposure, Cinder's, seven times as bright, comes down to it.
const AIRLESS_GROUND_LIT: f64 = 4.4;
/// The dark-adapted exposure of the night floor (beauty round 1, action 6): where a planet-lit or
/// moonlit night holds P lower, the eye still sees the floor of the night sky as if adapted to
/// this; stars, points and the ground keep P. It is the exposure of the eye in space far from
/// every body (shot 18), 1.9 stops below §6.5's moon- and planet-free night (3.7e6).
const DARK_EXPOSURE: f64 = 1e6;
/// The dark-adapted exposure of the Milky Way, one stop below the floor's. The panorama is the only
/// light with structure that gains on the stars: at U16's dark instant 1e6 shows it 12 times
/// brighter against them than it is. Its dust lanes and the cloud edges in front of it then took
/// two thirds of a V 6.46 star's light away in U16's ring-subtracted sum, by an amount that
/// changed with every pixel step of the pan (5.91 % with the clock held, gate 2 %). Scaled to
/// this exposure, the recorded layers of that run (17 December 2026, ten tracks) give at most
/// 1.44 %; 6e5 would leave 1.92 %.
const DIFFUSE_EXPOSURE: f64 = 5e5;
/// How far E5's live eye keeps the stars when a sunlit body or the sun fills its view (owner,
/// 19 December 2026): the stars and the Milky Way then show at this share of the dark-adapted
/// exposure. In space one sunlit face holds P near 1, a millionth of [`DARK_EXPOSURE`], and the
/// sky around it was black.
const STARS_BESIDE_LIGHT: f64 = 0.4;
/// Exposures below this belong to a solar filter in front of the eye (camera 33's has density 4).
/// The filter darkens the stars as well. The automatic exposure stays far above it.
const FILTERED: f64 = 1e-2;
/// The luminance of the sky's own light as the frame shows it, from which the stars fade into it
/// and at which they are gone. A clear noon on Heimat shows about 0.1, Relikt's thin air 0.004.
const STARS_SKY: (f64, f64) = (0.01, 0.08);
/// What E5's live eye still sees where the exposure leaves nothing, as pre-exposed levels (LICHT
/// §7.1, proposal; owner, 20 December 2026). The air of a night: about E4's dark blue sky.
const EYE_NIGHT_AIR: f64 = 0.026;
/// The light on ground that gets less, in units of radiance from a white surface.
const EYE_DARK_GROUND: f64 = 0.038;
/// What a near planet's light adds to it on airless ground, where that planet holds the exposure
/// down: Kiesel's night under full Heimat is brighter than one without it.
const EYE_SHINE_GROUND: f64 = 0.36;
/// The share that the exposure loses at dusk, the most with the sun just below the horizon. An
/// eye that adapts fully shows an evening as bright as noon.
const DUSK_DIM: f64 = 0.5;
/// The same seen from space, where a sunlit face beside the dark one fills much of the view: the
/// night side keeps land and sea apart at every distance (owner, 20 December 2026).
const EYE_SPACE_GROUND: f64 = 0.06;
/// The light a shadow keeps beside sunlit ground, as a share of that ground's own sunlight. The
/// sky's light counts towards it: under Heimat's noon nothing is added, under black space all.
const EYE_SHADE: f64 = 0.1;
/// The sky of totality as the stars fade into it ([`STARS_SKY`]): only the brightest stay.
const TOTALITY_SKY: f64 = 0.04;
/// The level the brightest parts of the Milky Way approach beside the stars' own adaptation,
/// about a tenth of a sunlit face: a glow behind the stars and no second sun.
const DIFFUSE_SHOULDER: f32 = 0.05;
/// The flux of one boosted point as a pixel shows it. Beyond it the glare would grow.
const POINT_SHOWN: f64 = 30.0;

/// The gain of the stars over the exposure `p` in a live E5 frame of the eye: geometric between
/// none under a sky that shows at `sky` and the eye's dark adaptation under a black one. `glare`
/// is the share of the view that sunlit bodies take.
fn star_gain(p: f64, sky: f64, glare: f64) -> f64 {
    if p < FILTERED {
        return 1.;
    }
    let share = if sky <= STARS_SKY.0 {
        1.
    } else {
        1. - smooth(STARS_SKY.0.ln(), STARS_SKY.1.ln(), sky.ln())
    };
    let wanted = DARK_EXPOSURE * (1. - (1. - STARS_BESIDE_LIGHT) * glare.clamp(0., 1.));
    (wanted / p).max(1.).powf(share)
}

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
/// (0.01 at DIFFUSE_EXPOSURE); the bulge of the galactic centre is up to 50 times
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

/// Share of a body's outline that its sunlit faces fill, from outside it. A body seen from its
/// night side shows them as a narrow strip or not at all.
fn sunlit_share(orientation: DQuat, to_sun: DVec3, to_eye: DVec3) -> f64 {
    let sun = orientation.conjugate() * to_sun;
    let eye = orientation.conjugate() * to_eye;
    let seen = eye.abs();
    let lit: f64 = (0..3)
        .filter(|&i| sun[i] * eye[i] > 0.)
        .map(|i| seen[i])
        .sum();
    lit / (seen.x + seen.y + seen.z).max(1e-12)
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

/// How far the environment body already looks like the far body it becomes at the hand-over to
/// its nearest neighbour: 1 wherever the environment can change hands. `orbital` is 0 near the
/// ground, where the neighbour stays far away.
fn handover(own: f64, neighbour: f64, orbital: f64) -> f64 {
    smooth(HANDOVER[0], HANDOVER[1], own / neighbour.max(1.)) * orbital
}

// The analytic hull and the terrain shader use the same unexposed floor.
// Add only the missing light, preserving stronger planetshine and emission.
fn night_face(radiance: DVec3, albedo: DVec3, sun_sine: f64, target: f64) -> DVec3 {
    if target <= 0. || sun_sine >= 0.1 {
        return radiance;
    }
    let luma = DVec3::new(0.2126, 0.7152, 0.0722);
    let missing = (target * (1. - smooth(0., 0.1, sun_sine)) - radiance.dot(luma)).max(0.);
    let tint = DVec3::new(0.8, 0.95, 1.25).lerp(albedo, 0.35);
    radiance + tint * (missing / tint.dot(luma))
}

// What its sky and the eye's floor add to a face with this much other light on it, as radiance of
// a white surface. The twin of e5_space_light (universe/light.wgsl).
fn space_light(light: DVec3, sky: DVec3, floor: f64) -> DVec3 {
    let least = DVec3::new(0.75, 0.95, 1.35) * floor;
    space_fill(light, sky, least)
}

fn space_fill(light: DVec3, sky: DVec3, least: DVec3) -> DVec3 {
    let luma = DVec3::new(0.2126, 0.7152, 0.0722);
    sky + least * (1. - (light + sky).dot(luma) / least.dot(luma).max(1e-20)).clamp(0., 1.)
}

// The field meter sees the uneclipsed moon. Give the eye's existing diffuse floor
// the chromaticity of the ground's transmitted sunlight instead of night blue.
// A resolved disc against black space has its own adaptation, like the stars.
// Keep the field meter and use the existing disc cap at perceived totality.
fn umbral_floor(glow: DVec3, faces: &[DVec3; 6], exposure: f64, level: f64) -> DVec3 {
    let y = DVec3::new(0.2126, 0.7152, 0.0722);
    let transmitted = glow * 0.01;
    let dimming = transmitted.dot(y);
    let peak = faces
        .iter()
        .map(|&face| (face * transmitted).dot(y))
        .fold(0., f64::max);
    let limit = level * dimming.powf(ECLIPSE_PERCEIVED);
    transmitted * (limit / (exposure * peak).max(1e-20))
}

// Project the shadow onto the three pairs of parallel edges of the occluder's
// silhouette. The largest fraction runs from zero on axis to one at the limb.
// The terrain evaluates the same profile at each receiver (e5_umbra_profile).
fn umbral_profile(offset: DVec3, sun: DVec3, radius: f64) -> f64 {
    let d = sun.abs();
    let width = DVec3::new(d.y + d.z, d.z + d.x, d.x + d.y) * radius;
    let fraction = offset.cross(sun).abs() / width.max(DVec3::splat(1e-6));
    0.55 + 0.45 * fraction.max_element().min(1.)
}

// Minimum core width in metres, including the far corner and diagonal pixels.
fn rim_core(distance: f64, radius: f64, fov: f64, height: u32) -> f64 {
    1.5 * (distance + 3f64.sqrt() * radius) * (fov * 0.5).tan() * 2. / f64::from(height.max(1))
}

// RGB in steps of a 14th of an octave below one, as a whole number that a float holds exactly.
// The twin of e5_space_sky.
fn packed_light(rgb: DVec3) -> f32 {
    let code = |v: f64| {
        if v > 0. {
            (255. + 14. * v.log2()).round().clamp(0., 255.) as u32
        } else {
            0
        }
    };
    (code(rgb.x) | code(rgb.y) << 8 | code(rgb.z) << 16) as f32
}

// Match the receiver's order, even during a total eclipse. A live cube
// with a nonzero target carries its final light in far_faces.rgb.
fn resolved_cube_light(
    direct: DVec3,
    extra: DVec3,
    albedo: DVec3,
    sun_sine: f64,
    floor: f64,
    visibility: f64,
) -> DVec3 {
    night_face(direct * visibility + extra, albedo, sun_sine, floor)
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
    airless_eye: bool,
    // Keep these out of the E4 upload. Each angle belongs to the exact
    // reflector whose direction and flux won the light slot's selection.
    reflector_angles: [f32; cp_render::bodies::MAX_LIGHT_SLOTS],
    pub lighting: Lighting,
    pub diffuse_gain: f32,
    /// The panorama's contrast exponent ([`DIFFUSE_CONTRAST`] at night, 0 otherwise), with the
    /// reference [`DIFFUSE_REFERENCE`].
    pub diffuse_contrast: f32,
    /// The display level that the Milky Way's centre approaches in E5's live frames, else 0.
    pub diffuse_shoulder: f32,
    pub sky: SkyFrame,
    /// Local dark adaptation on airless ground. Kept out of the exposure meter.
    pub local_rod_weight: f32,
    pub space: f32,
    pub clouds: f32,
    /// A live E5 frame of the eye, the telescope or a portrait: bodies show the rim of their air
    /// and their clouds. Never the map or a measured frame.
    pub from_space: bool,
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
        sky.set_diffuse_shoulder(self.diffuse_shoulder);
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
    let env = input.env;
    let mut light = light_frame_with_irradiance(
        &world.sys,
        &albedos(world),
        &lit,
        input,
        &[],
        Some(tables),
        e5_us,
    );
    open_the_hollows(world, env, &mut light.data);
    light
}

/// How far (m) the cube that shades a body from itself stays below its deepest open ground.
const HOLLOW_MARGIN_M: f64 = 16.;

/// The inset (m) of the self-shadow cube of a body with the half edge `radius` whose deepest
/// open ground lies at `floor`. The frames of E4 know only the share of the radius; on Kiesel
/// that is 7 m, so every deeper crater floor counted as the inside of the cube and was black at
/// noon.
fn shadow_inset(radius: f64, floor: f64) -> f64 {
    let share = radius * SELF_SHADOW_INSET;
    if floor < 0. {
        share.max(HOLLOW_MARGIN_M - floor)
    } else {
        share
    }
}

/// Live worlds only: keeps the self-shadow cubes below the ground ([`shadow_inset`]). Images of
/// the frozen pack keep E4's numbers.
fn open_the_hollows(world: &Worlds, env: Option<BodyId>, data: &mut UniverseData) {
    if world.pack != crate::content_check::Pack::Live {
        return;
    }
    for (i, w) in world.worlds.iter().enumerate() {
        let inset = shadow_inset(w.cube.half_edge(), w.source.deepest_open_ground());
        data.lights[super::slot(i, w.id, env)].shadow.inner_slab[1] = inset as f32;
    }
}

/// E4's self-shadow cube (UNIVERSUM §6.2): its inset and its softness as shares of the half edge.
const SELF_SHADOW_INSET: f64 = 0.00254;
const SELF_SHADOW_SOFTNESS: f64 = 0.00366;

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
    let env = input.env;
    let mut light = light_frame_with_irradiance(
        &world.sys,
        &albedos(world),
        &lit,
        input.physical(),
        controls,
        layers.map(|v| &v.haze),
        &mut 0.,
    );
    if layers.is_some() {
        open_the_hollows(world, env, &mut light.data);
    }
    light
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

/// Distance over which the light of the air passes from one face to the next, as a share of the
/// half edge (A). Scattered light crosses a few kilometres of air; on Heimat these are 3.1 km.
const FACE_BLEND: f64 = 0.15;

/// The sun over one of the three faces towards the eye.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FaceSun {
    /// Degrees above the face.
    elevation: f64,
    /// Share of the face in the light at the eye. The three add up to one.
    weight: f64,
    /// How far the eye lies below the face's plane, beside its own face, in widths of the blend.
    below: f64,
}

// The same weights as e5_face_weights in universe/light.wgsl: how far the eye lies below the
// plane of each face, beside the face it stands on. Equal at an edge and at a corner.
fn face_suns(eye: DVec3, sun: DVec3, width: f64) -> [FaceSun; 3] {
    let reach = eye.abs().max_element();
    let raw: [f64; 3] = core::array::from_fn(|i| {
        let below = reach - eye[i].abs();
        if width > 0. {
            1. - smooth(0., width, below)
        } else {
            f64::from(u8::from(below <= 0.))
        }
    });
    let sum: f64 = raw.iter().sum();
    core::array::from_fn(|i| {
        let below = reach - eye[i].abs();
        FaceSun {
            elevation: (sun[i] * if eye[i] < 0. { -1. } else { 1. })
                .clamp(-1., 1.)
                .asin()
                .to_degrees(),
            weight: raw[i] / sum,
            below: if width > 0. {
                below / width
            } else {
                f64::INFINITY
            },
        }
    })
}

/// How far from an edge the exposure has left the edge's value for that of the face alone, in
/// widths of the blend (A): 9.2 km on Heimat. Night and day differ by eleven stops.
const EDGE_REACH: f64 = 3.;
/// The same on the sunlit side of an edge to the night (A): 1.8 km on Heimat.
const DAY_REACH: f64 = 0.6;
/// Level of the ambient light on night ground that a lower exposure near an edge may not undercut,
/// pre-exposed and before albedo (A). A night under the planets' light alone shows about 0.14.
const NIGHT_GROUND: f64 = 0.13;

// Share of the face alone in the exposure, 0 at the edge and 1 from EDGE_REACH on. Flat at first,
// because the ground near the edge keeps its light for the first kilometres.
fn edge_departure(below: f64) -> f64 {
    smooth(0., EDGE_REACH, below).powi(2)
}

/// What the eye adapts to with a given share of each face.
#[derive(Clone, Copy)]
struct FaceLevel {
    exposure: f64,
    /// Hold of the visible sunlit air at that level.
    hold: f64,
    eff: f64,
}

// Irradiance of the sun's beam on level ground under `tau` of air, in units of the sun above it,
// with E4's dusk gain (UNIVERSUM §6.2).
fn face_beam(elevation: f64, tau: DVec3) -> f64 {
    (-tau * air_mass(elevation)).exp().max_element()
        * smooth(-1.0, 3.0, elevation)
        * (1.0 + 1.5 * (1.0 - smooth(0.0, 15.0, elevation)))
        * elevation.to_radians().sin().max(0.)
}

// Two gains above one as a whole number that a float holds exactly, in steps of 1/128 from -1.
// Zero stays zero.
fn packed_gains(pair: [f64; 2]) -> f32 {
    let [a, b] = pair.map(|v| ((v + 1.) * 128.).round().clamp(0., 4095.) as u32);
    (a | b << 12) as f32
}

// The eye meter lifts the land by up to 4.5 at sunset. Apply the
// matching sky hold only to visible, sunlit air. The night sky keeps
// the calibrated airglow and moon, with no second exposure adjustment.
fn e5_sky_hold(daylight: f32, surface: f64) -> f32 {
    (1. / (1. + surface * (1. / f64::from(daylight) - 1.))) as f32
}

// LICHT §6.5. How far the end of twilight holds for an eye at this altitude. Inside
// the air it holds fully, or the night sky would brighten again while climbing. Above
// its top the sky is black and the sunlit limb lies below the eye. The limb returns
// with the fall of the surface's share in the exposure and is whole in orbit.
fn e5_inside_air(altitude: f64, top: f64, surface: impl Fn(f64) -> f64) -> f64 {
    let at_top = surface(top);
    if altitude <= top {
        1.
    } else if at_top > 0. {
        surface(altitude) / at_top
    } else {
        0.
    }
}

// The half edge of the box around a body's air, in metres.
fn radius_with_air(sys: &cp_universe::SystemDef, id: BodyId, air: &cp_universe::Atmosphere) -> f64 {
    sys.body(id).reference_radius() + air.def().top
}

// The eye, or the point where the line to the body's centre enters that box.
fn sky_observer(eye: DVec3, half: f64) -> DVec3 {
    eye * (half / eye.abs().max_element().max(half))
}

// LICHT §6.5. The visible night sky of E5 keeps E4's rules for U16, in fixed
// exposure frames too. The sunlit air fades out for an eye inside the air. Only
// Kiesel lights the air and the clouds (UNIVERSUM §6.5, L26 (1)), seen from the
// observer as in E4. Its orbit is so close that the direction from Heimat's centre,
// which LightRecord::shine keeps for the terrain, stands up to 10 degrees higher at
// moonset.
fn e5_night_sky(header: &mut [[u32; 4]; 6], twilight_loss: f64, moon: Option<(DVec3, DVec3)>) {
    header[0][1] = (twilight_loss as f32).to_bits();
    if let Some((direction, rgb)) = moon {
        header[1] = row(direction, 0.).map(f32::to_bits);
        header[2] = row(rgb, 0.).map(f32::to_bits);
    }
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
    // At the surface the eye adapts to horizontal illuminance. At orbital
    // altitudes and in the eyepiece the illuminated subject sets the exposure.
    let surface_share = |alt: f64| {
        env.map_or(0.0, |id| {
            let r = sys.body(id).reference_radius();
            1.0 - smooth(0.05 * r, atmosphere.map_or(r, |a| a.def().top.max(r)), alt)
        })
    };
    let surface_weight = surface_share(alt);
    // Near an edge of the cube the eye stands between the light of two faces, at a corner of three.
    let local_eye = env.map_or(DVec3::Y, |id| f[id.index()].point_to_body(eye));
    let local_sun = env.map_or(DVec3::Y, |id| f[id.index()].orientation.conjugate() * sun);
    // From above the air the rims of the faces are drawn apart (universe/orbit.wgsl).
    let face_width = env.map_or(0., |id| sys.body(id).reference_radius())
        * FACE_BLEND
        * atmosphere.map_or(0., |a| 1. - smooth(0.5 * a.def().top, a.def().top, alt));
    let faces = face_suns(local_eye, local_sun, face_width);
    // The look of the sunlit air (render/clouds.toml) belongs to the eye alone. An eclipse
    // keeps its physical darkness, and orbit its physical rim.
    let look = env
        .zip(tables)
        .filter(|_| perception && matches!(mode, ViewMode::Eye))
        .and_then(|(id, tables)| tables.looks[id.index()].as_ref())
        .map(|look| {
            faces.map(|face| {
                look.at(
                    face.elevation,
                    surface_weight * visible,
                    1. - surface_weight,
                )
            })
        });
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
            // The meter sees the sky's light as it falls on the ground, look included.
            let skies = look.map(|look| {
                core::array::from_fn::<_, 3, _>(|i| {
                    sky(faces[i].elevation.to_radians().sin())
                        * (DVec3::ONE + DVec3::from_array(look[i].fill))
                        * irradiance
                })
            });
            let solar = skies.map_or_else(
                || sky(up.dot(sun)) * irradiance,
                |skies| skies.iter().zip(&faces).map(|(v, f)| *v * f.weight).sum(),
            );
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
            (solar, reflected, skies)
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
        |(solar, reflected, _)| (solar * visible + reflected).max_element(),
    );
    if let Some(started) = started {
        *e5_us += started.elapsed().as_secs_f64() * 1e6;
    }
    // A cut sets old_exposure to zero. Frozen replays can still have perception.
    let telescope = matches!(mode, ViewMode::Telescope(_));
    let auto_scope = perception && telescope && (old_exposure <= 0. || dt > 0.);
    // Under clouds the eye adapts to the ground's shade, not to the sun above it.
    let ceiling = env
        .zip(tables)
        .filter(|(_, t)| perception && (!auto_scope || t.clouds_enabled))
        .and_then(|(id, t)| Some((id, t.ceilings[id.index()]?)));
    let shade = ceiling
        .map(|(id, layer)| {
            let p = f[id.index()].point_to_body(eye);
            layer.at(p, sys.gravity(id).up(p), alt)
        })
        .map_or(1., |[base, under]| {
            under + (1. - under) * smooth(0.8 * base, base, alt)
        });
    let mut beam = f64::from(l.sun_color.max_element()) * up.dot(sun).max(0.0);
    // LICHT §7.1. Between two faces the eye adapts to both, by their shares. The rise of the
    // exposure at dusk and the hold of the sky are factors, so they follow the geometric mean.
    // The arithmetic one bleached the sunlit side of an edge to night.
    let terms = faces.map(|face| {
        if look.is_none() {
            return [0.; 3];
        }
        let day = daylight(Sun {
            elevation_deg: face.elevation,
            azimuth_deg: 0.0,
        });
        [
            f64::from(day.exposure).ln(),
            f64::from(day.sky_gain).ln(),
            face_beam(face.elevation, ext * column),
        ]
    });
    let level = |weights: [f64; 3]| {
        let (_, reflected, skies) = flux.unwrap_or_default();
        let skies = skies.unwrap_or_default();
        let mut level = FaceLevel {
            exposure: 0.,
            hold: 0.,
            eff: moon,
        };
        let mut sky = reflected;
        for ((face, weight), light) in terms.iter().zip(weights).zip(skies) {
            let [rise, hold, beam] = face;
            level.exposure += weight * rise;
            level.hold += weight * hold;
            level.eff += weight * beam * irradiance * visible * shade;
            sky += light * (weight * visible);
        }
        level.eff += sky.max_element() + 6e-9;
        level.hold = level.hold.exp();
        level.exposure = level.exposure.exp() * (3. / level.eff).powf(0.7).clamp(1., 1e6);
        level
    };
    let own = (0..3).fold(0, |a, i| {
        if faces[i].below < faces[a].below {
            i
        } else {
            a
        }
    });
    // The eye's own face alone, and for each other one the level on the edge between the two.
    let edges = look
        .filter(|_| atmosphere.is_some() && face_width > 0.)
        .map(|_| {
            let alone = level(core::array::from_fn(|i| f64::from(u8::from(i == own))));
            let pair = core::array::from_fn::<_, 3, _>(|j| {
                level(core::array::from_fn(|i| match (i == own, i == j) {
                    (true, true) => 1.,
                    (true, _) | (_, true) => 0.5,
                    _ => 0.,
                }))
            });
            (alone, pair)
        });
    // The soft light on the ground ends within the blend. An exposure that followed it would
    // bleach what is left of it ahead, and the picture would darken on the way to the day. So
    // the exposure leaves the edge's value later than the light and evenly in stops.
    let mut edge_scale = 1.;
    if let Some((alone, pair)) = &edges {
        if faces.iter().any(|f| f.weight > 0. && f.weight < 1.) {
            let mean = level(faces.map(|f| f.weight));
            beam = faces
                .iter()
                .zip(&terms)
                .map(|(face, term)| face.weight * term[2])
                .sum::<f64>()
                * irradiance
                * visible;
            l.sky_gain = mean.hold as f32;
            l.exposure = (mean.exposure / (3. / mean.eff).powf(0.7).clamp(1., 1e6)) as f32;
        }
        let here = level(faces.map(|f| f.weight)).exposure;
        let towards = |j: usize, far: f64| {
            (pair[j].exposure.ln() * (1. - far) + alone.exposure.ln() * far).exp()
        };
        // A brighter face holds the exposure down from afar.
        let brighter = |j: &usize| *j != own && pair[*j].exposure < alone.exposure;
        let wanted = (0..3).filter(brighter).fold(here, |p, j| {
            p.min(towards(j, edge_departure(faces[j].below)))
        });
        // A darker one lets go soon, or the sunlit side stays bleached for kilometres. Of two the
        // nearer has the say.
        let darker = (0..3)
            .filter(|&j| j != own && pair[j].exposure > alone.exposure)
            .map(|j| towards(j, smooth(0., DAY_REACH, faces[j].below)))
            .reduce(f64::max);
        let wanted = darker.map_or(wanted, |limit| wanted.min(limit));
        edge_scale = (wanted / here).powf(surface_weight);
    }
    let horizontal = beam * shade + moon + sky_horizontal;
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
    // One foreground for the round field. A tracked point may be well away
    // from the centre of its body. Keep the original meter on frozen replays.
    let veil = ceiling.filter(|_| telescope);
    let spot = veil.filter(|_| auto_scope).map(|(id, ceiling)| {
        let start = std::time::Instant::now();
        let d = f[id.index()].orientation.conjugate() * forward;
        let t = ceiling.eyepiece(sys.gravity(id), local_eye, alt, d);
        *e5_us += start.elapsed().as_secs_f64() * 1e6;
        t
    });
    let veiled = |direction: DVec3| {
        if let Some(t) = spot {
            return t;
        }
        veil.map_or(1., |(id, ceiling)| {
            let p = f[id.index()].point_to_body(eye);
            let d = f[id.index()].orientation.conjugate() * direction;
            ceiling.through(p, sys.gravity(id).up(p), alt, d)
        })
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
                    // The power undoes the one of the meter.
                    * veiled(o.direction).powf(1. / 0.7)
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
    // The eye adapts to the dark part of a frame in which only a strip of a body is sunlit. That
    // must not depend on which body is the environment, or the exposure jumps when it changes.
    let has_look = |id: BodyId| {
        perception
            && matches!(mode, ViewMode::Eye)
            && tables.is_some_and(|tables| tables.looks[id.index()].is_some())
    };
    let strip = |o: &cp_universe::BodyLight, size: f64| {
        if !has_look(o.body) {
            return 1.;
        }
        let frame = f[o.body.index()];
        let share = smooth(
            0.,
            SUNLIT_STRIP,
            sunlit_share(
                frame.orientation,
                (star.position - frame.position).normalize_or_zero(),
                -o.direction,
            ),
        );
        1. - (1. - share) * smooth(STRIP_PX.0, STRIP_PX.1, size)
    };
    let mut target = daylight_gain * (3.0 / eff).powf(0.7).clamp(1.0, 1e6) * edge_scale;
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
            let weight =
                field_cap_weight(o, size) * field_weight * strip(o, size) * veiled(o.direction);
            if lit * weight > 0.0 {
                target = target.min(RESOLVED_FIELD_LIT / (lit * weight));
            }
        }
    }
    if perception && airless && !telescope && tables.is_some() {
        // Close to the sun the exposure's lower bound of 1 turns dark ash into white sand. On
        // airless ground in the sun the eye goes as far below it as it does in space.
        let lit = horizontal * surface_weight;
        if lit > 0. {
            target = target.min(AIRLESS_GROUND_LIT / lit);
        }
    }
    if perception && surface_weight < 1. {
        // LICHT §6.4. In space over the night side nothing but the sunlit rim of the air is
        // bright. The eye adapts to it, or it turns into a glaring frame around the body.
        let rim = objects
            .iter()
            .filter(|o| has_look(o.body))
            .filter_map(|o| Some((o, resolved.iter().find(|r| r.0 == o.body)?)))
            .map(|(o, r)| {
                // The rim of a small disc is too thin to hold the eye.
                let size = smooth(STRIP_PX.0, STRIP_PX.1, r.2);
                in_view(o) * size * (1. - surface_weight)
            })
            .fold(0., f64::max);
        if rim > 0. {
            target = target.min(RESOLVED_FIELD_LIT / (RIM_LIT * irradiance * rim));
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
        let open_sky = flux.map_or(open_sky, |(solar, reflected, _)| {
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
    if perception && tables.is_some() && atmosphere.is_some() && matches!(mode, ViewMode::Eye) {
        let dusk = smooth(-14., -3., elevation) * (1. - smooth(0., 9., elevation));
        target *= 1. - DUSK_DIM * dusk * surface_weight * visible;
    }
    let p = exposure(old_exposure, target, dt) as f32;
    // What the eye still sees of the other faces from here. The sky beyond an edge and the soft
    // light on the ground near it keep the level they show at the edge, while the exposure rises
    // towards the night's. The last of the sky goes where that rise ends.
    let mut beyond = [0.; 3];
    let mut spill = [1.; 3];
    let mut night_ground = 0.;
    if let Some((alone, pair)) = &edges {
        let (p, hold) = (f64::from(p), f64::from(l.sky_gain));
        let light = |i: usize| flux.and_then(|f| f.2).map_or(0., |v| v[i].dot(luminance));
        for j in (0..3).filter(|&j| j != own) {
            let end = 1. - smooth(0.8 * EDGE_REACH, EDGE_REACH, faces[j].below);
            beyond[j] = (pair[j].exposure * pair[j].hold / (p * hold)).min(1.) * end;
            let shown = pair[j].exposure * light(j).max(light(own));
            spill[j] = (shown / (p * light(j)).max(1e-12)).min(1.);
            spill[own] = spill[own].min(shown / (p * light(own)).max(1e-12));
            night_ground = f64::max(
                night_ground,
                (alone.eff * alone.exposure / std::f64::consts::PI).min(NIGHT_GROUND)
                    * (1. - p / alone.exposure).max(0.)
                    * smooth(0., 0.5, faces[j].below),
            );
        }
    }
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
    // on the ground with air, the eye views the Milky Way as if adapted to DIFFUSE_EXPOSURE,
    // g = max(1, P_diffuse / P), and the background colours at least at DARK_FLOOR's floor, as far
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
    let dark_gain = 1.0 + ((DIFFUSE_EXPOSURE / f64::from(p)).max(1.0) - 1.0) * night;
    // LICHT §7.1 (proposal). The stars take their own adaptation in E5's live frames of the eye.
    let live_eye = tables.is_some() && perception && matches!(mode, ViewMode::Eye);
    // A solar filter retains perception at a fixed exposure.
    let live_colours = tables.filter(|t| {
        t.live_pack && perception && !matches!(mode, ViewMode::Map(_)) && f64::from(p) >= FILTERED
    });
    // At the top of the air the eye already sees black space. The horizontal
    // illuminance meter can still carry ground weight up to one radius.
    let space_eye = if live_eye && live_colours.is_some() {
        atmosphere.map_or(1. - surface_weight, |a| {
            smooth(0.5 * a.def().top, a.def().top, alt)
        })
    } else {
        0.
    };
    let ground_share = if airless {
        surface_weight
    } else {
        surface_weight.min(1. - space_eye)
    };
    let elsewhere = if live_eye {
        EYE_SPACE_GROUND * (1. - if airless { 0. } else { ground_share })
    } else {
        0.
    };
    // Light of the largest neighbour on airless night ground: its share of sky, height and phase.
    let shine = if live_eye && airless {
        let share = objects
            .iter()
            .filter(|o| o.body != root)
            .map(|o| {
                let full = albedos[o.body.index()]
                    .iter()
                    .fold(0., |a: f64, c| a.max(c.dot(luminance)))
                    * sys.irradiance(f, f[o.body.index()].position)
                    * SCALE
                    * o.angular_radius.sin().powi(2);
                let size = smooth(0.02, 0.1, o.angular_radius);
                (reflected_flux(o).dot(luminance) / full.max(1e-30)).min(1.)
                    * size
                    * smooth(0., 0.3, up.dot(o.direction))
            })
            .fold(0., f64::max);
        share * surface_weight * (1. - smooth(-2., 2., elevation))
    } else {
        0.
    };
    let totality = if live_eye && atmosphere.is_some() {
        (1. - visible).powi(4) * surface_weight * smooth(0., 10., elevation)
    } else {
        0.
    };
    let stars = if live_eye {
        let shown = flux.map_or(0., |(solar, reflected, skies)| {
            // Near an edge also the sky over the next face.
            let next = skies.map_or(0., |skies| {
                (0..3)
                    .map(|i| skies[i].dot(luminance) * visible * beyond[i])
                    .fold(0., f64::max)
            });
            ((solar * visible + reflected).dot(luminance).max(next) / std::f64::consts::PI
                * f64::from(p))
            .max(TOTALITY_SKY * totality)
        });
        let glare = objects
            .iter()
            .map(|o| {
                let bright = if o.body == root {
                    o.sun_visible
                } else {
                    resolved
                        .iter()
                        .find(|r| r.0 == o.body && r.1 > 0.)
                        .map_or(0., |r| share_weight(r.2, width, height))
                };
                bright * in_view(o)
            })
            .fold(0., f64::max);
        star_gain(f64::from(p), shown, glare)
    } else {
        1.
    };
    // The panorama's contrast grows with the part of the gain that has come through.
    let adapted_share = if stars > 1. {
        (stars.ln() / (DARK_EXPOSURE / f64::from(p)).max(1.001).ln()).clamp(0., 1.)
    } else {
        0.
    };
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
            if let Some(look) = look {
                // The eye's own set is the mean over the faces it stands between.
                let mean = |value: &dyn Fn(&super::clouds::AirGain) -> f64| {
                    let sum: f64 = faces
                        .iter()
                        .zip(&look)
                        .map(|(face, look)| face.weight * value(look))
                        .sum();
                    (sum as f32).to_bits()
                };
                data.reserved_header[3] = core::array::from_fn(|i| mean(&|l| l.air[i]));
                for (i, word) in data.reserved_header[4][..3].iter_mut().enumerate() {
                    *word = mean(&|l| l.fill[i]);
                }
                data.reserved_header[4][3] = mean(&|l| l.mist);
                // Negative while the eye itself stands between two faces.
                let between = faces.iter().all(|face| face.weight < 1.);
                data.reserved_header[0][3] =
                    ((if between { -face_width } else { face_width }) as f32).to_bits();
            }
        }
        if let Some((id, tables)) = env
            .zip(tables)
            .filter(|_| !matches!(mode, ViewMode::Map(_)))
        {
            let started = std::time::Instant::now();
            // The sunlit air over a near face stays in sight from the night side of its edge.
            let beyond = faces
                .iter()
                .zip(beyond)
                .map(|(face, share)| {
                    share * tables.sky[id.index()].twilight(alt, face.elevation.to_radians().sin())
                })
                .fold(0., f64::max);
            let kiesel = sys.find("cubeplanet:kiesel");
            let body = f[id.index()];
            let moon = if alt < a.def().top {
                objects.iter().copied().find(|o| Some(o.body) == kiesel)
            } else {
                // From orbit the lit air lies below the eye.
                let air = sky_observer(body.point_to_body(eye), radius_with_air(sys, id, a));
                sys.sky_objects(f, body.point_to_parent(air), Some(id))
                    .into_iter()
                    .find(|o| Some(o.body) == kiesel)
            };
            e5_night_sky(
                &mut data.reserved_header,
                e5_inside_air(alt, a.def().top, surface_share)
                    * (1.
                        - tables.sky[id.index()]
                            .twilight(alt, up.dot(sun))
                            .max(beyond)),
                moon.map(|o| (dir(o.direction), reflected_flux(&o))),
            );
            *e5_us += started.elapsed().as_secs_f64() * 1e6;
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
                    (radius * SELF_SHADOW_INSET) as f32,
                    (radius * SELF_SHADOW_SOFTNESS) as f32,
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
        let mut face_sky = [DVec3::ZERO; 6];
        let alb = albedos[id.index()];
        // (b) A far body's own brightness cap (action 1): where the exposure stays with the field
        // around it (the ground at night or at dusk), a resolved body's whole light, terrain, cube
        // and point alike (I10), stays at or below its level, [`own_level`]. The home body keeps P.
        // On airless ground (O4) each far body also takes the field meter's cap (a) as its own
        // factor; by day P already holds it, at night it keeps Heimat as the field meter would show
        // it. An eclipse shows on a capped body as [`eclipsed_factor`] says (O2).
        // The environment body takes the same factor as far as it is about to change hands.
        let share = if slot != 0 {
            1.
        } else if perception && tables.is_some() && matches!(mode, ViewMode::Eye) {
            lit.iter()
                .filter(|(other, _)| *other != id)
                .map(|&(other, _)| {
                    let p = f[other.index()].point_to_body(eye);
                    handover(alt, sys.gravity(other).altitude(p), 1. - surface_weight)
                })
                .fold(0., f64::max)
        } else {
            0.
        };
        let shown = if perception && share > 0. {
            resolved
                .iter()
                .find(|r| r.0 == id)
                .map_or(1.0, |&(_, lit, size)| {
                    let body = objects.iter().find(|o| o.body == id);
                    let strip = body.map_or(1., |o| strip(o, size));
                    let mut factor = resolved_factor(lit * strip, f64::from(p), size);
                    if live_eye && !airless {
                        let large = surface_weight * smooth(DISC_PX.0, DISC_PX.1, size);
                        factor *=
                            1. - (1. - LIVE_OWN_LIT / RESOLVED_OWN_LIT) * large * (1. - factor);
                    }
                    if airless
                        && !telescope
                        && let Some(o) = body
                    {
                        let shown = lit * f64::from(p) * field_cap_weight(o, size) * strip;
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
                    factor.powf(share)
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
        if let Some((source, rgb)) = sys
            .sky_objects(f, b.position, Some(id))
            .into_iter()
            .filter(|o| o.body != root)
            .map(|o| (o, reflected_flux(&o)))
            .max_by(|a, b| a.1.dot(luminance).total_cmp(&b.1.dot(luminance)))
        {
            let rgb = live_colours.map_or(rgb, |t| {
                t.shine(sys, f, &albedos[source.body.index()], &source, rgb)
            });
            rec.shine_dir = row(dir(source.direction), 0.0);
            rec.shine_rgb = row(rgb * shown, 0.0);
            reflector_angles[slot] = source.angular_radius as f32;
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
        // An airless receiver has no haze. Its otherwise unused row carries
        // the white-surface umbral floor and the orbital blend for the eye.
        // Leave ground, photometry, frozen scenes and the point end alone.
        let mut umbra = None;
        if live_eye
            && live_colours.is_some()
            && listed == 1
            && orbital > 0.
            && sys.atmosphere(id).is_none()
            && size > RESOLVED_PX.0
        {
            let index = rec.occluders[1] as usize;
            let [x, y, z, _] = data.occluders[index].glow;
            let glow = Vec3::new(x, y, z).as_dvec3();
            if glow.max_element() > 0. {
                let resolved = space_eye * smooth(DISC_PX.0, DISC_PX.1, size);
                let level = RESOLVED_FIELD_LIT + resolved * (own_level(size) - RESOLVED_FIELD_LIT);
                let floor = umbral_floor(glow, &alb, f64::from(p), level);
                rec.haze = row(floor, orbital * resolved_weight(size));
                let caster = f[indices[index].index()];
                if cube > 0. {
                    let profile = umbral_profile(
                        caster.point_to_body(b.position),
                        caster.direction_to_body(to_sun),
                        sys.body(indices[index]).reference_radius(),
                    );
                    umbra = Some((floor, profile, glow * 0.01));
                }
            }
        }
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
        // A backlit atmosphere can hide every day face. The orbital receiver
        // must still have its sky, reflectance and night floor in either slot.
        let backlit = if sys.atmosphere(id).is_some() {
            space_eye * smooth(0.6, 0.9, toward_body.dot(to_sun))
        } else {
            0.
        };
        if drawn {
            // A nearer body's rim keeps its relief in front of this disc (§6.6).
            rec.rim[1] = 1.;
            if tables.is_some() && perception && !matches!(mode, ViewMode::Map(_)) && orbital > 0. {
                let begin = std::time::Instant::now();
                // In an eclipse the dark side fades with the light on the others.
                let faces = if listed > 0 {
                    let fv = *face_vis.get_or_insert_with(face_visibility);
                    let glow = (1..=listed as usize)
                        .map(|j| data.occluders[rec.occluders[j] as usize].glow)
                        .fold([0f32; 4], |a, g| core::array::from_fn(|k| a[k].max(g[k])));
                    core::array::from_fn(|face| {
                        alb[face]
                            * DVec3::from_array(core::array::from_fn(|k| {
                                fv[face].max(0.01 * f64::from(glow[k]))
                            }))
                    })
                } else {
                    alb
                };
                let lit =
                    brightest_face(&faces, DVec3::ONE, b.orientation, to_sun, -toward_body, e);
                rec.rim[2] = night_face_target(lit, size, orbital) as f32;
                if backlit > 0. {
                    // Reference the hidden day side through the same eclipse,
                    // bounded by the field level before taking its two percent.
                    let day = brightest_face(&faces, DVec3::ONE, b.orientation, to_sun, to_sun, e)
                        .min(RESOLVED_FIELD_LIT / f64::from(p));
                    rec.rim[2] = rec.rim[2].max(night_face_target(day, size, backlit) as f32);
                }
                if rec.rim[2] > 0. {
                    // The resolved night floor uses the same means as the analytic hull. Beside
                    // them the light of the body's own sky on each face, up to a low sun.
                    if let Some(table) = tables.filter(|_| sys.atmosphere(id).is_some()) {
                        let visible = if listed > 0 {
                            *face_vis.get_or_insert_with(face_visibility)
                        } else {
                            [1.; 6]
                        };
                        face_sky = core::array::from_fn(|face| {
                            let sine = sun_local[face / 2] * if face % 2 == 0 { 1. } else { -1. };
                            DVec3::from_array(table.sky[id.index()].sample(0., sine))
                                * (e * visible[face] * (1. - smooth(0.1, 0.3, sine))
                                    / std::f64::consts::PI)
                        });
                    }
                    data.face_albedo[slot] = core::array::from_fn(|face| {
                        albedos[id.index()][face]
                            .as_vec3()
                            .extend(packed_light(face_sky[face]))
                            .to_array()
                    });
                }
                *e5_us += begin.elapsed().as_secs_f64() * 1e6;
            }
        }
        if far < 1. && drawn && !controls.contains(&BodyControl::NoRim(id)) {
            // Silhouetted root blocks still span several pixels past the
            // small-disc band. Integrate the projected edge against space
            // until the eye descends into the resolved relief.
            let silhouette = backlit * smooth(2., 3., distance / radius);
            rec.rim[0] = (orbital * rim_weight(size, cells)).max(silhouette) as f32;
        }
        // LICHT §6.4, §6.7. The rim of the air and the cloud cover of a body seen from space.
        // Fixed-exposure frames measure the bodies without them.
        if tables.is_some() && perception && !matches!(mode, ViewMode::Map(_)) {
            if slot == 0 {
                data.reserved_header[5][2] = (share as f32).to_bits();
            }
            if let Some(air) = sys.atmosphere(id).filter(|_| drawn) {
                // Over the first two heights of its air N's own marched shell hands over.
                let top = air.def().top;
                let share = if slot == 0 {
                    smooth(top, 3. * top, alt)
                } else {
                    1. - far
                };
                if share > 0. {
                    rec.rim[3] = air.def().scale_height as f32;
                    if live_eye && live_colours.is_some() {
                        rec.shine_rgb[3] = rim_core(distance, radius, c.fov_y, height) as f32;
                    }
                    data.reserved_header[5][0] |= 1 << slot;
                    if slot == 0 {
                        data.reserved_header[5][1] = (share as f32).to_bits();
                    }
                }
            }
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
                // A planet too small for a disc belongs to the stars around it.
                let shown =
                    rgb.max_element() * (0.5 * f64::from(height) / (0.5 * c.fov_y).tan()).powi(2);
                let boost = stars.powf(1. - smooth(1., RESOLVED_PX.0, size));
                let rgb = rgb * boost.min((POINT_SHOWN / shown.max(1e-300)).max(1.));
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
                        let light = DVec3::splat(e * cosine / std::f64::consts::PI);
                        let floor = elsewhere / f64::from(p);
                        let extra = if let Some((low, profile, glow)) = umbra {
                            let v = DVec3::splat(face_vis[face]);
                            let eclipse = v.max(glow);
                            let blend = f64::from(rec.haze[3]) * (eclipse.x - eclipse.y)
                                / (glow.x - glow.y).max(1e-8);
                            let least =
                                (DVec3::new(0.75, 0.95, 1.35) * floor).lerp(low * profile, blend);
                            // resolved_cube_light already adds the geometric part.
                            let direct = light * eclipse * (1. - blend * (1. - profile));
                            direct - light * v + space_fill(direct, face_sky[face], least)
                        } else if live_eye {
                            space_light(light * face_vis[face], face_sky[face], floor)
                        } else {
                            face_sky[face]
                        };
                        resolved_cube_light(
                            alb[face] * light,
                            alb[face] * extra,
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
    if let Some(look) = look.filter(|_| atmosphere.is_some()) {
        // One set per face for the air beyond the eye's own (e5_face_look). The fourth lanes of
        // the suns' colours are free. Then what the samples near an edge share: the sun's air
        // mass over each face, its direction in body axes and the eye's octant.
        for (axis, l) in look.iter().enumerate() {
            let pairs = [
                [l.air[0], l.air[1]],
                [l.air[2], l.air[3]],
                [l.share, l.mist],
            ];
            for (i, pair) in pairs.into_iter().enumerate() {
                data.lights[3 * axis + i].solar_rgb[3] = packed_gains(pair);
            }
            data.lights[9 + axis].solar_rgb[3] = air_mass(faces[axis].elevation) as f32;
            data.lights[12 + axis].solar_rgb[3] = local_sun[axis] as f32;
        }
        let code = (0..3).map(|i| u8::from(local_eye[i] < 0.) << i).sum::<u8>();
        data.lights[15].solar_rgb[3] = f32::from(code);
        // The soft light of each face on the ground beyond its edge, and the night ground's level.
        for (i, share) in spill.into_iter().enumerate() {
            data.lights[i].shadow.inner_slab[3] = share as f32;
        }
        data.lights[3].shadow.inner_slab[3] = night_ground as f32;
    }
    if live_eye {
        // The eye's floors (e5_eye_floor). Zero words keep fixed-exposure frames as they are.
        let sunlit = (optical(sun) * irradiance).dot(luminance) * elevation.to_radians().sin();
        let sky = flux.map_or(0., |(solar, reflected, _)| {
            (solar + reflected).dot(luminance)
        });
        let air = if atmosphere.is_some() {
            surface_weight
        } else {
            0.
        };
        for (slot, level) in [
            EYE_NIGHT_AIR * air,
            EYE_SPACE_GROUND
                + (EYE_DARK_GROUND - EYE_SPACE_GROUND) * ground_share
                + EYE_SHINE_GROUND * shine,
            (EYE_SHADE - sky / sunlit.max(1e-9)).clamp(0., EYE_SHADE),
            totality,
            elsewhere,
        ]
        .into_iter()
        .enumerate()
        {
            data.lights[4 + slot].shadow.inner_slab[3] = level as f32;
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
        aperture_gain: (gain * stars) as f32,
        magnitude_limit: limit as f32,
        volume_weight: volume as f32,
    };
    LightFrame {
        airless_eye: live_colours.is_some() && env.is_some() && airless,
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
        from_space: tables.is_some() && perception && !matches!(mode, ViewMode::Map(_)),
        data,
        lighting: l,
        diffuse_gain: if let ViewMode::Map(m) = mode {
            (1.0 - 0.94 * smooth(0.001, 0.1, m.distance_m / PARSEC) * (1.0 - volume)) as f32
        } else {
            // Beside sunlit ground its brown bulge reads as dirt on the black sky.
            let beside = if live_eye && airless { 0.4 } else { 1. };
            dark_gain.max(stars * beside * (DIFFUSE_EXPOSURE / DARK_EXPOSURE)) as f32
        },
        diffuse_contrast: (DIFFUSE_CONTRAST * night.max(0.5 * adapted_share)) as f32,
        diffuse_shoulder: if stars > 1. { DIFFUSE_SHOULDER } else { 0. },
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
    use crate::content_check::{Pack, source_systems};
    use cp_core::math::DQuat;

    #[test]
    fn e5_reflected_colour_preserves_illuminance() {
        let engine = crate::stage::Engine::load(Pack::Live).unwrap();
        let world = Worlds::without_scene(&engine).unwrap();
        let sys = &world.sys;
        let home = world.home;
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let mut haze = FarHaze::load(&world).unwrap();
        let faces = albedos(&world);
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let pose = super::super::showcase::heimat_rise_test_view(sys, home);
        let frame = |tables: Option<&FarHaze>, receiver, time, camera, perception| {
            let frames = sys.frames_at(time);
            let input = LightInput {
                frames: &frames,
                camera,
                env: Some(receiver),
                mode: &ViewMode::Eye,
                width: 1920,
                height: 1080,
                old_exposure: if perception { 0. } else { 17. },
                dt: 0.,
                isolate: None,
                perception,
            };
            light_frame_with_irradiance(sys, &faces, &lit, input, &[], tables, &mut 0.)
        };
        let shine = |view: &LightFrame| {
            let [r, g, b, _] = view.data.lights[0].shine_rgb;
            Vec3::new(r, g, b).as_dvec3()
        };
        let rise = |tables: Option<&FarHaze>, perception| {
            frame(tables, moon, pose.time, pose.camera, perception)
        };
        let physical = rise(Some(&haze), false);
        let view = rise(Some(&haze), true);
        // Camera 32 puts the sun in the full golden-hour band at the eye.
        let height = view.lighting.sun_direction.dot(view.lighting.up);
        assert!((0. ..=0.08).contains(&height));
        assert!(view.airless_eye && !physical.airless_eye);
        let (live, fixed) = (shine(&view), shine(&physical));
        let y = DVec3::new(0.2126, 0.7152, 0.0722);
        // The seas of the new land changed Heimat's measured face colours.
        // Integrate the bare disc first, then composite its haze and cloud
        // cover. A white disc supplies the flux per unit of surface colour.
        let frames = sys.frames_at(pose.time);
        let source = sys
            .sky_objects(&frames, frames[moon.index()].position, Some(moon))
            .into_iter()
            .find(|o| o.body == home)
            .unwrap();
        let white = face_reflected_flux(sys, &frames, &[DVec3::ONE; 6], &source).x;
        let bare = face_reflected_flux(sys, &frames, &faces[home.index()], &source) / white;
        let air = sys.atmosphere(home).unwrap();
        let transmission = (-0.1 * DVec3::from_array(air.def().extinction)).exp();
        let sky = Vec3::from_array(haze.colour(home, 1.)).as_dvec3() * std::f64::consts::FRAC_PI_4;
        let (cover, tops) = haze.cloud_reflection[home.index()].unwrap();
        let visible = bare.lerp(tops, cover) * transmission
            + sky * (1. - cover) * (DVec3::ONE - transmission);
        assert!(
            live.normalize().abs_diff_eq(visible.normalize(), 1e-5)
                && fixed.normalize().abs_diff_eq(bare.normalize(), 1e-5),
            "camera 32 shine_rgb={live:?}, fixed={fixed:?}"
        );
        assert!((live.dot(y) / fixed.dot(y) - 1.).abs() < 0.001);

        // Reverse the roles when Kiesel has emerged from Heimat's shadow.
        let time = cp_universe::SimTime::at(cp_core::time::Tick(204_000));
        let camera = UniverseCamera {
            frame: cp_universe::RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            ..pose.camera
        };
        let moonlight = frame(Some(&haze), home, time, camera, true);
        assert!(!moonlight.airless_eye);
        let frames = sys.frames_at(time);
        let source = sys
            .sky_objects(&frames, frames[home.index()].position, Some(home))
            .into_iter()
            .find(|o| o.body == moon)
            .unwrap();
        let expected = face_reflected_flux(sys, &frames, &faces[moon.index()], &source);
        assert!(expected.min_element() > 0.);
        assert!(
            (shine(&moonlight) / expected - DVec3::ONE)
                .abs()
                .max_element()
                < 0.01
        );

        let e4 = rise(None, true);
        assert!(!e4.airless_eye);
        assert_eq!(shine(&e4), fixed);
        haze.live_pack = false;
        let frozen = rise(Some(&haze), true);
        assert!(!frozen.airless_eye);
        assert_eq!(shine(&frozen), fixed);
        assert_eq!(view.sky.exposure, frozen.sky.exposure);
        assert_eq!(physical.data.bytes(), rise(Some(&haze), false).data.bytes());
    }

    #[test]
    fn e5_stars_keep_their_own_adaptation_beside_a_sunlit_body() {
        // In space beside a sunlit face the frame's exposure is about 1.
        for p in [1., 7.5] {
            let beside = star_gain(p, 0., 1.) * p;
            assert!((beside / (STARS_BESIDE_LIGHT * DARK_EXPOSURE) - 1.).abs() < 1e-9);
            assert!((star_gain(p, 0., 0.) * p / DARK_EXPOSURE - 1.).abs() < 1e-9);
        }
        // A solar filter takes the stars with the glare.
        assert_eq!(star_gain(1e-4, 0., 0.), 1.);
        // Darker frames already hold the eye's adaptation and keep it.
        assert_eq!(star_gain(3e6, 0., 1.), 1.);
        // Heimat's noon shows no star, Relikt's thin air does, and nothing jumps in between.
        assert_eq!(star_gain(1., 0.1, 0.), 1.);
        assert!(star_gain(1., 0.004, 0.) > 0.9 * DARK_EXPOSURE);
        let mut last = f64::INFINITY;
        for i in 0..=100 {
            let gain = star_gain(1., 0.001 + 0.001 * f64::from(i), 0.);
            assert!(gain <= last && gain >= 1.);
            last = gain;
        }
    }

    #[test]
    fn lunar_profile_follows_the_projected_cube_even_along_an_edge() {
        for sun in [
            DVec3::Z,
            DVec3::new(1., 0., 1.).normalize(),
            DVec3::ONE.normalize(),
        ] {
            let centre = -sun * 120_000.;
            let corner = DVec3::new(-1., 1., 1.) * 20_480.;
            let sample = |f| umbral_profile(centre + f * corner, sun, 20480.);
            assert!(sample(0.) < sample(0.5) && sample(0.5) < sample(1.));
            assert!((sample(1.) - 1.).abs() < 1e-12);
            assert_eq!(sample(1.5), 1.);
        }
    }

    #[test]
    fn lunar_rim_core_covers_the_first_sky_sample_even_at_a_diagonal() {
        // A pixel touching an edge can be up to a diagonal from the
        // silhouette. Use the farthest corner and vary the edge angle.
        for km in 10..=123 {
            let distance = 20480. + f64::from(km) * 1000.;
            for height in [540, 1080, 2160] {
                let fov = 60_f64.to_radians();
                let width = rim_core(distance, 20480., fov, height);
                let metres =
                    (distance + 20480. * 3f64.sqrt()) * 2. * (fov * 0.5).tan() / f64::from(height);
                for deg in 0..=90 {
                    let (x, y) = f64::from(deg).to_radians().sin_cos();
                    assert!(width >= metres * (x + y));
                }
            }
        }
    }

    #[test]
    fn lunar_umbra_reaches_the_live_hull_through_the_space_floor() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::RefFrame;
        let (sys, home) = load_body(&source_systems(Pack::Live), HEIMAT).unwrap();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let mut haze = FarHaze::for_system(&sys).unwrap();
        haze.live_pack = true;
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let slot = super::super::slot(
            lit.iter().position(|&(id, _)| id == moon).unwrap(),
            moon,
            Some(home),
        );
        let albedos = body_albedos(&sys, |_, _| None);
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let time = super::super::showcase::mid_totality(&sys, home, moon, ground).unwrap();
        let frames = sys.frames_at(time);
        let aim = frames[home.index()].point_to_body(frames[moon.index()].position);
        let eye = aim.normalize() * 45_000.;
        let camera = super::super::route::camera(RefFrame::Body(home), eye, aim - eye, DVec3::Y);
        // A short viewport exercises the actual terrain-to-cube hand-over.
        let frame = |tables: &FarHaze, perception, camera, env, height| {
            light_frame_with_irradiance(
                &sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &frames,
                    camera,
                    env: Some(env),
                    mode: &ViewMode::Eye,
                    width: height * 16 / 9,
                    height,
                    old_exposure: 0.,
                    dt: 0.,
                    isolate: None,
                    perception,
                },
                &[],
                Some(tables),
                &mut 0.,
            )
        };
        let light = frame(&haze, true, camera, home, 216);
        let rec = light.data.lights[slot];
        assert!(rec.far[0] > 0. && rec.far[0] < 1.);
        let y = DVec3::new(0.2126, 0.7152, 0.0722);
        let faces = light.data.far_faces[slot];
        let brightest = faces
            .map(|c| DVec3::new(c[0].into(), c[1].into(), c[2].into()))
            .into_iter()
            .max_by(|a, b| a.dot(y).total_cmp(&b.dot(y)))
            .unwrap();
        assert!(
            brightest.x > 3. * brightest.y && brightest.y > brightest.z,
            "{brightest:?}"
        );
        let limit = RESOLVED_FIELD_LIT * 0.00180708_f64.powf(ECLIPSE_PERCEIVED);
        assert!((0.004..=limit).contains(&brightest.dot(y)), "{brightest:?}");
        let mut levels = [[0.; 2]; 2];
        for (index, position) in [eye, ground].into_iter().enumerate() {
            let view = super::super::route::camera(
                RefFrame::Body(home),
                position,
                aim - position,
                DVec3::Y,
            );
            let live = frame(&haze, true, view, home, 1080);
            let record = live.data.lights[slot];
            let [r, g, b, w] = record.haze;
            assert!(r > 3. * g && g > b && w == 1.);
            // Compare the same two surface patches from both eyes. The
            // profile attenuates the transmitted sun and the floor together.
            let glow = live.data.occluders[record.occluders[1] as usize].glow;
            let direct = Vec3::new(glow[0], glow[1], glow[2]).as_dvec3()
                * (0.01 * f64::from(record.solar_rgb[0]) / std::f64::consts::PI);
            let floor = Vec3::new(r, g, b).as_dvec3();
            levels[index] = [0.55, 1.].map(|profile| {
                let sun = direct * profile;
                let light = sun + space_fill(sun, DVec3::ZERO, floor * profile);
                (light * albedos[moon.index()][0]).dot(y) * f64::from(live.data.exposure_fill[0])
            });
            assert_eq!(
                frame(&haze, false, view, home, 1080).data.lights[slot].haze,
                [0.; 4]
            );
        }
        let [space, meadow] = levels;
        assert!(space[0] > meadow[0] && space[1] > meadow[1], "{levels:?}");
        assert!(space[0] < space[1] && space[0] > 3. * limit);
        assert!(space[1] <= RESOLVED_OWN_LIT * 0.00180708_f64.powf(ECLIPSE_PERCEIVED) + 1e-8);
        // An eye behind Kiesel can see neither the sun nor the rim of Home.
        // A sphere inside the moon hides even the outer envelope of the air.
        let m = frames[moon.index()];
        let back = m.point_to_body(frames[home.index()].position);
        let p = -back.normalize() * 6800.;
        let hidden = (3f64.sqrt() * 20480. + 8000.) / (back - p).length();
        let disc = ((2750. - 128.) / p.length()).asin();
        assert!(hidden.asin() < disc);
        // Even a disc enclosing the stellar cube bounds the solid angle
        // used for the corona. Its whole drawn extent lies behind Kiesel.
        let star = m.point_to_body(frames[sys.root().index()].position) - p;
        let radius = (3f64.sqrt() * sys.body(sys.root()).reference_radius() / star.length()).asin();
        let omega = std::f64::consts::TAU * (1. - radius.cos());
        let corona = cp_render::sky::CORONA_WIDTH * cp_render::sky::CORONA_REACH * omega.sqrt();
        assert!(star.angle_between(-p) + radius + corona < disc);
        let view = super::super::route::camera(RefFrame::Body(moon), p, -p, DVec3::Y);
        let near = frame(&haze, true, view, moon, 1080);
        assert_eq!(near.data.lights[0].haze[3], 1.);
        let home_slot = super::super::slot(
            lit.iter().position(|&(id, _)| id == home).unwrap(),
            home,
            Some(moon),
        );
        assert!(near.data.lights[home_slot].shine_rgb[3] > 0.);
        haze.live_pack = false;
        let frozen = frame(&haze, true, view, moon, 1080);
        assert_eq!(frozen.data.lights[home_slot].shine_rgb[3], 0.);
        assert_eq!(frozen.data.lights[0].haze, [0.; 4]);
    }

    #[test]
    fn night_approach_keeps_the_same_mean_face_light() {
        use super::super::showcase::{NIGHT_ALTITUDES_KM, night_approach};
        let engine = crate::stage::Engine::load(Pack::Live).unwrap();
        let world = Worlds::without_scene(&engine).unwrap();
        let sys = &world.sys;
        let home = world.home;
        let haze = FarHaze::load(&world).unwrap();
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let albedos = albedos(&world);
        let levels = NIGHT_ALTITUDES_KM.map(|km| {
            let pose = night_approach(sys, home, km);
            let frames = sys.frames_at(pose.time);
            let eye = frames[home.index()].point_to_parent(pose.camera.position);
            assert_eq!(
                super::super::camera::environment(sys, &frames, eye, None),
                Some(home)
            );
            let sun = frames[home.index()]
                .point_to_body(frames[sys.root().index()].position)
                .normalize();
            let frame = light_frame_with_irradiance(
                sys,
                &albedos,
                &lit,
                LightInput {
                    frames: &frames,
                    camera: pose.camera,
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
                Some(&haze),
                &mut 0.,
            );
            let rec = frame.data.lights[0];
            let p = frame.data.exposure_fill[0];
            assert!(sun.z < -0.95);
            assert!(
                (sys.gravity(home).altitude(pose.camera.position) - 1000. * f64::from(km)).abs()
                    < 1.
            );
            assert!((f64::from(rec.rim[2] * p) - 0.02 * RESOLVED_FIELD_LIT).abs() < 1e-7);
            let ground = f64::from(frame.data.lights[5].shadow.inner_slab[3]);
            let rgb = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]).as_dvec3();
            let face = rgb(frame.data.face_albedo[0][4]);
            assert!(face.max_element() > 0.);
            let shine = rgb(rec.shine_rgb) * rgb(rec.shine_dir).z.max(0.) / std::f64::consts::PI;
            let light = shine + space_light(shine, DVec3::ZERO, ground / f64::from(p));
            let color = night_face(face * light, face, sun.z, f64::from(rec.rim[2]));
            let y = color.dot(DVec3::new(0.2126, 0.7152, 0.0722)) * f64::from(p);
            (y, rec.rim[0], rec.far[1])
        });
        for (y, _, _) in levels {
            assert!((0.02..0.05).contains(&(y / RESOLVED_FIELD_LIT)));
            assert!((y / levels[0].0 - 1.).abs() < 0.01, "{levels:?}");
        }
        assert_eq!(levels[1].1, 1.);
        assert!(levels[0].2 > 0.95 && levels[3].2 == 0.);
    }

    #[test]
    fn e5_cube_applies_the_stellar_visibility_before_the_perception_floor() {
        let alb = DVec3::splat(0.42);
        let day = DVec3::splat(1.);
        // A visible sliver still follows the physical fraction. A dark face
        // receives the same minimum as the resolved terrain at any occlusion.
        for visibility in [0., 0.125, 0.5, 1.] {
            assert_eq!(
                resolved_cube_light(day, DVec3::ZERO, alb, 0.5, 0.02, visibility),
                day * visibility
            );
            let night = resolved_cube_light(DVec3::ZERO, DVec3::ZERO, alb, -0.5, 0.02, visibility);
            let luma = DVec3::new(0.2126, 0.7152, 0.0722);
            assert!((night.dot(luma) - 0.02).abs() < 1e-10);
        }
    }

    #[test]
    fn e5_a_night_side_from_space_keeps_twilight_and_the_contrast_of_its_ground() {
        for v in [0., 3e-4, 0.004, 0.3, 1.] {
            let code = packed_light(DVec3::new(v, 0.5 * v, 0.1 * v));
            assert!(code < 16_777_216. && code.fract() == 0.);
            let back = |shift: u32| match (code as u32 >> shift) & 255 {
                0 => 0.,
                c => ((f64::from(c) - 255.) / 14.).exp2(),
            };
            for (shift, want) in [(0, v), (8, 0.5 * v), (16, 0.1 * v)] {
                assert!(
                    (back(shift) - want).abs() <= 0.026 * want,
                    "{v}: {}",
                    back(shift)
                );
            }
        }
        let luma = DVec3::new(0.2126, 0.7152, 0.0722);
        let floor = 0.13;
        let dark = space_light(DVec3::ZERO, DVec3::ZERO, floor);
        assert!(dark.dot(luma) > 0.9 * floor);
        // Twilight takes over from the floor without a step, and daylight sees none of it.
        let mut last = 0.;
        for i in 0..=200 {
            let sky = DVec3::splat(f64::from(i) * 0.002);
            let sum = space_light(DVec3::ZERO, sky, floor).dot(luma);
            assert!(sum >= last - 1e-12 && sum >= sky.dot(luma));
            last = sum;
        }
        assert_eq!(space_light(DVec3::ONE, DVec3::ZERO, floor), DVec3::ZERO);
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
    fn e5_the_eye_and_both_bodies_keep_their_light_when_the_environment_changes_hands() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems = source_systems(Pack::Live);
        let (sys, home) = load_body(&systems, HEIMAT).unwrap();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let haze = FarHaze::for_system(&sys).unwrap();
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let mut night = false;
        for hour in 0..48u64 {
            let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(
                hour * 216_000,
            )));
            let (a, b) = (f[home.index()].position, f[moon.index()].position);
            let side = (b - a).normalize().any_orthonormal_vector() * 2e4;
            // The point with equal altitudes, where either body can be the environment.
            let (mut low, mut high) = (0., 1.);
            let altitude = |id: BodyId, p| sys.gravity(id).altitude(f[id.index()].point_to_body(p));
            for _ in 0..60 {
                let mid = 0.5 * (low + high);
                let p = a.lerp(b, mid) + side;
                if altitude(home, p) < altitude(moon, p) {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let eye = a.lerp(b, low) + side;
            let mode = ViewMode::Eye;
            let frame = |env: BodyId| {
                light_frame_with_irradiance(
                    &sys,
                    &albedos,
                    &lit,
                    LightInput {
                        frames: &f,
                        camera: UniverseCamera {
                            frame: cp_universe::RefFrame::System,
                            position: eye,
                            orientation: super::super::camera::look(a - eye, side),
                            velocity: DVec3::ZERO,
                            fov_y: 1.,
                        },
                        env: Some(env),
                        mode: &mode,
                        width: 1920,
                        height: 1080,
                        old_exposure: 0.,
                        dt: 0.,
                        isolate: None,
                        perception: true,
                    },
                    &[],
                    Some(&haze),
                    &mut 0.,
                )
            };
            let frames = [home, moon].map(|env| (env, frame(env)));
            let exposure = frames.each_ref().map(|(_, l)| l.sky.exposure);
            assert!(
                (exposure[0] / exposure[1] - 1.).abs() < 0.005,
                "hour {hour}: {exposure:?}"
            );
            night |= exposure[0] > 5.;
            for id in [home, moon] {
                let index = lit.iter().position(|(other, _)| *other == id).unwrap();
                let [first, second] = frames.each_ref().map(|(env, l)| {
                    let r = &l.data.lights[super::super::slot(index, id, Some(*env))];
                    [r.solar_rgb[0], r.rim[2], r.shine_rgb[1]]
                });
                for (x, y) in first.into_iter().zip(second) {
                    assert!(
                        (x - y).abs() <= 0.01 * x.max(y),
                        "hour {hour}, {id:?}: {first:?} and {second:?}"
                    );
                }
            }
            for (_, l) in &frames {
                assert_eq!(f32::from_bits(l.data.reserved_header[5][2]), 1.);
            }
        }
        assert!(night, "no pose looks at a night side");
    }

    #[test]
    fn e5_the_light_of_two_faces_passes_smoothly_over_an_edge_and_a_corner() {
        let r = 20_480.;
        let width = r * FACE_BLEND;
        let sun = DVec3::new(0.6, 0., 0.8);
        let at = |x: f64, y: f64, z: f64| face_suns(DVec3::new(x, y, z), sun, width);
        // A level walk over the edge between +X and +Z, two metres above either face.
        let mut old = at(r - 2. * width, 0., r + 2.);
        assert_eq!(old.map(|f| f.weight), [0., 0., 1.]);
        for i in 1..=4000 {
            let t = f64::from(i) * width / 1000. - 2. * width;
            let new = if t < 0. {
                at(r + 2. + t, 0., r + 2.)
            } else {
                at(r + 2., 0., r + 2. - t)
            };
            assert!((new.iter().map(|f| f.weight).sum::<f64>() - 1.).abs() < 1e-12);
            for (a, b) in old.iter().zip(&new) {
                assert!((a.weight - b.weight).abs() < 0.002);
                let step = edge_departure(a.below) - edge_departure(b.below);
                assert!(step.abs() < 0.002);
                assert_eq!(a.elevation, b.elevation);
            }
            old = new;
        }
        assert_eq!(old.map(|f| f.weight), [1., 0., 0.]);
        for face in at(r, r, r) {
            assert!((face.weight - 1. / 3.).abs() < 1e-12);
        }
        // The other side of a face has the other sun.
        assert!(at(-r, 0., 0.)[0].elevation < -36. && at(r, 0., 0.)[0].elevation > 36.);
        // Without a width every point belongs to one face.
        assert_eq!(
            face_suns(DVec3::new(r - 1., 0., r), sun, 0.).map(|f| f.weight),
            [0., 0., 1.]
        );
    }

    #[test]
    fn a_body_seen_from_its_night_side_has_a_small_sunlit_share() {
        let sun = DVec3::X;
        let share = |eye: DVec3| sunlit_share(DQuat::IDENTITY, sun, eye.normalize());
        assert!((share(DVec3::X) - 1.).abs() < 1e-12);
        assert_eq!(share(-DVec3::X), 0.);
        assert!((share(DVec3::new(0.1, 0., 0.9)) - 0.1).abs() < 1e-9);
    }

    #[test]
    fn e5_packed_gains_keep_zero_and_a_128th() {
        for pair in [[0., 0.], [-1., 30.9], [14.5, -0.88], [0.4, 1.]] {
            let word = packed_gains(pair);
            assert!(word < 16_777_216. && word.fract() == 0.);
            let word = word as u32;
            for (value, code) in pair.into_iter().zip([word & 4095, word >> 12]) {
                let back = f64::from(code) / 128. - 1.;
                assert!(
                    (back - value).abs() <= 1. / 256.,
                    "{value} came back as {back}"
                );
                assert!(value != 0. || back == 0.);
            }
        }
    }

    #[test]
    fn e5_photometer_and_visual_replay_share_the_local_layers_without_changing_the_receiver() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems = source_systems(Pack::Live);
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
        // Fixed exposure drops the eye's hold and keeps the end of twilight.
        assert_eq!(physical.data.reserved_header[0][0], 0);
        assert_eq!(physical.data.reserved_header[0][1], 1f32.to_bits());
        assert_eq!(physical.data.reserved_header[3..], [[0; 4]; 3]);
        assert_eq!(
            physical.data.reserved_header[0][1..3],
            visual.data.reserved_header[0][1..3]
        );
        // Only the eye sees the light of two faces pass into each other.
        assert_eq!(physical.data.reserved_header[0][3], 0);
        assert!(f32::from_bits(visual.data.reserved_header[0][3]) > 3000.);
        assert_eq!(
            physical.data.reserved_header[1..3],
            visual.data.reserved_header[1..3]
        );
        // The look of the sunlit air is for the eye, and neutral at night even there. The eye
        // stands on +Z. The other two faces have their own sun.
        assert_eq!(visual.data.reserved_header[3..5], [[0; 4]; 2]);
        let neutral = packed_gains([0.; 2]);
        for (lights, lane) in [(&physical.data.lights, 0.), (&visual.data.lights, neutral)] {
            assert!(lights[6..9].iter().all(|l| l.solar_rgb[3] == lane));
        }
        assert!(physical.data.lights.iter().all(|l| l.rim[3] == 0.));
        // So are the floors of night air and dark ground. No sunlit ground, no eclipse here.
        let floors =
            |d: &UniverseData| [4, 5, 6, 7].map(|i| f64::from(d.lights[i].shadow.inner_slab[3]));
        assert_eq!(floors(&e4.data), [0.; 4]);
        assert_eq!(floors(&physical.data), [0.; 4]);
        let [air, ground, shade, totality] = floors(&visual.data);
        assert!((air - EYE_NIGHT_AIR).abs() < 1e-6 && (ground - EYE_DARK_GROUND).abs() < 1e-6);
        assert!(shade <= EYE_SHADE + 1e-6 && totality == 0.);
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
        }
        // Only the live frame shows bodies with clouds from space.
        assert_eq!(physical.data.reserved_tail[14..], [[0; 4]; 2]);
        assert_eq!(physical.data.reserved_header[5], [0; 4]);
        assert_ne!(visual.data.reserved_tail[14..], [[0; 4]; 2]);
        assert_ne!(visual.data.reserved_header[5][3], 0);
        assert_eq!(
            physical.data.reserved_tail[..14],
            visual.data.reserved_tail[..14]
        );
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
        let systems = source_systems(Pack::Live);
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
            orbital.data.face_albedo[0].map(|c| [c[0], c[1], c[2], 0.]),
            albedos[home.index()].map(|c| row(c, 0.)),
            "resolved night faces need a reference even without the material prefilter"
        );
        // The floor of the eye on the ground is the same for every body seen from space, and the
        // day side needs no sky. No other frame carries either.
        let floor = |d: &UniverseData, lane: usize| d.lights[lane].shadow.inner_slab[3];
        assert_eq!(floor(&orbital.data, 5), EYE_SPACE_GROUND as f32);
        assert_eq!(floor(&orbital.data, 8), EYE_SPACE_GROUND as f32);
        for frame in [&e4, &target] {
            assert!(frame.data.face_albedo.iter().flatten().all(|c| c[3] == 0.));
        }
        for frame in [&e4, &target, &measured] {
            assert_eq!(floor(&frame.data, 8), 0.);
        }
        assert!(orbital.data.face_albedo[0].iter().any(|c| c[3] == 0.));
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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

    /// Zenith luminance of the clear E5 night sky before exposure, in 1 m steps
    /// of binary64: direct sunlight above the body's shadow, one reflector
    /// without its multiple scattering, and the airglow.
    fn zenith_sky(
        sys: &cp_universe::SystemDef,
        home: BodyId,
        position: DVec3,
        sun: DVec3,
        (moon, moon_rgb): (DVec3, DVec3),
        solar: f64,
    ) -> [f64; 3] {
        use cp_render::atmosphere::Transport;
        let air = sys.atmosphere(home).unwrap();
        let gravity = sys.gravity(home);
        let medium = body_medium(sys, Some(home)).unwrap();
        let top = air.def().top;
        let radius = sys.body(home).reference_radius();
        let up = gravity.up(position);
        // The soft slab of universe_slab (UNIVERSUM §6.2).
        let half = radius * (1. - 0.00254);
        let visible = |p: DVec3| {
            let (a, b) = ((-half - p) / sun, (half - p) / sun);
            let chord = a.max(b).min_element() - a.min(b).max_element().max(0.);
            1. - smooth(0., radius * 0.00366, chord.max(0.))
        };
        let beam = |a: f64, sine: f64| {
            let path = air_mass(sine.asin().to_degrees()) * air.column_fraction(a);
            DVec3::from_array(air.def().extinction.map(|k| (-k * path).exp()))
        };
        let mut parts = [Transport::default(); 3];
        for i in 0..9000 {
            let p = position + up * (f64::from(i) + 0.5);
            let a = gravity.altitude(p);
            if a >= top {
                break;
            }
            let up_here = gravity.up(p);
            let (high, low) = (up_here.dot(sun), up_here.dot(moon));
            let sunlight = beam(a, high) * (solar * visible(p));
            let reflected = beam(a, low) * moon_rgb * f64::from(u8::from(low > 0.));
            let mut glow = medium.segment(a, 1., 0., [0.; 3], false);
            glow.scatter = medium.airglow(a, 1., 1., high);
            let steps = [
                medium.segment(a, 1., up.dot(sun), sunlight.to_array(), false),
                medium.segment(a, 1., up.dot(moon), reflected.to_array(), false),
                glow,
            ];
            for (part, step) in parts.iter_mut().zip(steps) {
                *part = part.then(step);
            }
        }
        parts.map(|v| DVec3::from_array(v.scatter).dot(DVec3::new(0.2126, 0.7152, 0.0722)))
    }

    fn e5_frame(
        sys: &cp_universe::SystemDef,
        haze: &FarHaze,
        id: BodyId,
        tick: u64,
        position: DVec3,
        mode: &ViewMode,
        live: bool,
    ) -> UniverseData {
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let albedos = body_albedos(sys, |_, _| None);
        let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(tick)));
        let input = LightInput {
            frames: &f,
            camera: UniverseCamera {
                frame: cp_universe::RefFrame::Body(id),
                position,
                orientation: DQuat::IDENTITY,
                velocity: DVec3::ZERO,
                fov_y: 1.,
            },
            env: Some(id),
            mode,
            width: 1920,
            height: 1080,
            old_exposure: 65536.,
            dt: 0.,
            isolate: None,
            perception: live,
        };
        light_frame_with_irradiance(sys, &albedos, &lit, input, &[], Some(haze), &mut 0.).data
    }

    #[test]
    fn e5_night_sky_stays_dark_from_the_ground_to_the_top_of_the_air() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems = source_systems(Pack::Live);
        let (sys, _) = load_body(&systems, HEIMAT).unwrap();
        let haze = FarHaze::for_system(&sys).unwrap();
        let star = sys.root();
        // Twilight ends at -19.4 degrees on Heimat and at -25.3 on Zephyr.
        for (key, days, dusks, nights) in [
            ("cubeplanet:heimat", [-5., -11.], [-14., -19.], [-20., -30.]),
            ("cubeplanet:zephyr", [-5., -15.], [-18., -24.], [-26., -40.]),
        ] {
            let id = sys.find(key).unwrap();
            let radius = sys.body(id).reference_radius();
            let top = sys.atmosphere(id).unwrap().def().top;
            // The tick with the sun at this elevation over the centre of +Z.
            let sine = |tick: u64| {
                let f = sys.frames_at(cp_universe::SimTime::at(cp_core::time::Tick(tick)));
                let sun = f[id.index()].point_to_body(f[star.index()].position);
                sun.normalize().z
            };
            let tick_at = |deg: f64| {
                let off = |tick: &u64| (sine(*tick) - deg.to_radians().sin()).abs();
                (0..400_000)
                    .step_by(50)
                    .min_by(|a, b| off(a).total_cmp(&off(b)))
                    .unwrap()
            };
            // The loss, the sunlit air at the zenith without it, and the airglow.
            let zenith = |tick: u64, altitude: f64| {
                let p = DVec3::Z * (radius + altitude);
                let data = e5_frame(&sys, &haze, id, tick, p, &ViewMode::Eye, false);
                let loss = f64::from(f32::from_bits(data.reserved_header[0][1]));
                let light = &data.lights[0];
                let [x, y, z, _] = light.sun_angle;
                let sun = Vec3::new(x, y, z).as_dvec3();
                let solar = f64::from(light.solar_rgb[0]);
                let dark = (DVec3::Z, DVec3::ZERO);
                let [air, _, glow] = zenith_sky(&sys, id, p, sun, dark, solar);
                (loss, air, glow)
            };
            let heights = [0.0005, 0.25, 0.375, 0.5, 0.625, 0.75, 0.875, 0.95, 0.99, 1.];
            for deg in nights {
                let tick = tick_at(deg);
                for h in heights {
                    let (loss, air, glow) = zenith(tick, h * top);
                    let shown = air * (1. - loss) + glow;
                    assert!(shown <= 1e-8, "{key} {deg} {h}: {shown:e} of {air:e}");
                }
            }
            // The cause: at the first of these nights the air near the top is still lit.
            let (_, air, _) = zenith(tick_at(nights[0]), 0.625 * top);
            assert!(air > 1e-6, "{key}: {air:e}");
            for deg in days {
                let tick = tick_at(deg);
                assert!(
                    heights.iter().all(|h| zenith(tick, h * top).0 == 0.),
                    "{key} {deg}"
                );
            }
            for deg in dusks {
                let tick = tick_at(deg);
                let shown = |h: f64| {
                    let (loss, air, _) = zenith(tick, h * top);
                    air * (1. - loss)
                };
                // Climbing through the lower half leaves the twilight as it is.
                let ground = shown(0.0005);
                for h in [0.25, 0.375, 0.5] {
                    let ratio = shown(h) / ground;
                    assert!((0.8..1.2).contains(&ratio), "{key} {deg} {h}: {ratio}");
                }
            }
            // No jump on the way into orbit, where the whole limb is back.
            for deg in [dusks[0], dusks[1], nights[0]] {
                let tick = tick_at(deg);
                let loss = |altitude: f64| {
                    let p = DVec3::Z * (radius + altitude);
                    let data = e5_frame(&sys, &haze, id, tick, p, &ViewMode::Eye, true);
                    f64::from(f32::from_bits(data.reserved_header[0][1]))
                };
                let step = 0.0025 * top;
                let mut last = loss(0.);
                for i in 1..=(radius / step) as u32 {
                    let here = loss(f64::from(i) * step);
                    assert!(
                        (here - last).abs() < 0.025,
                        "{key} {deg} step {i}: {last} {here}"
                    );
                    last = here;
                }
                assert_eq!(loss(radius), 0.);
                assert_eq!(loss(300_000.), 0.);
            }
        }
    }

    /// The floors of Kiesel's deepest craters take the full light of a high sun, and its night
    /// side stays dark. Every other live body has a sea, or ground in its place, at its reference
    /// surface and keeps E4's cube.
    #[test]
    fn deep_crater_floors_take_the_sun() {
        let engine = crate::stage::Engine::load(Pack::Live).unwrap();
        let (sys, _) = crate::universe::tests::home();
        // `universe_slab` of universe/light.wgsl.
        let slab = |p: DVec3, dir: DVec3, half: f64, softness: f64| {
            let (a, b) = ((-half - p) / dir, (half - p) / dir);
            let entry = a.min(b).max_element().max(0.);
            1. - smooth(0., softness, (a.max(b).min_element() - entry).max(0.))
        };
        for id in sys.ids().filter(|&id| sys.body(id).cube().is_some()) {
            let radius = sys.body(id).reference_radius();
            let (source, _) = crate::universe::generators::build(&sys, id, &engine).unwrap();
            let floor = source.deepest_open_ground();
            let inset = shadow_inset(radius, floor);
            if sys.body(id).key != "cubeplanet:kiesel" {
                assert_eq!(floor, 0., "{}", sys.body(id).key);
                assert_eq!(inset, radius * SELF_SHADOW_INSET);
                continue;
            }
            // The deepest floor of a dense survey of all faces.
            let steps = || (-180..=180).map(|i| f64::from(i) * 15.);
            let (depth, face, a, b) = cp_core::face::Face::ALL
                .into_iter()
                .flat_map(|face| steps().flat_map(move |a| steps().map(move |b| (face, a, b))))
                .map(|(face, a, b)| (source.surface_height(face, a, b), face, a, b))
                .min_by(|x, y| x.0.total_cmp(&y.0))
                .unwrap();
            assert!((floor..-30.).contains(&depth), "{depth}");
            let (n, u, v) = (face.normal(), face.u_dir(), face.v_dir());
            let [n, u, v] = [n, u, v].map(|d| d.as_dvec3());
            let at = |height: f64| n * (radius + height) + u * a + v * b;
            let toward = |n_part: f64| n * n_part + u * 0.5 + v * 0.3;
            let p = at(depth);
            let softness = radius * SELF_SHADOW_SOFTNESS;
            let light = |p, dir: DVec3, inset| slab(p, dir.normalize(), radius - inset, softness);
            let high = toward(1.2);
            assert_eq!(light(p, high, radius * SELF_SHADOW_INSET), 0., "E4's cube");
            assert_eq!(light(p, high, inset), 1.);
            assert_eq!(light(p, -high, inset), 0., "night");
            let plain = at(0.);
            assert_eq!(light(plain, high, inset), 1.);
            assert_eq!(light(plain, toward(-0.2), inset), 0., "night");
        }
    }

    #[test]
    fn u16_e5_night_zenith_holds_the_floor_on_the_probe_ticks() {
        for pack in [Pack::Frozen, Pack::Live] {
            night_zenith_holds_the_floor(pack);
        }
    }

    fn night_zenith_holds_the_floor(pack: Pack) {
        use crate::scene::cube::{HEIMAT, load_body};
        let (sys, home) = load_body(&source_systems(pack), HEIMAT).unwrap();
        let haze = FarHaze::for_system(&sys).unwrap();
        // The eye of the `night` route (§8.3).
        let ground = DVec3::new(-679.5, 1584.5, 20_485.7);
        let frame = |tick: u64, position: DVec3, mode: &ViewMode, live: bool| {
            e5_frame(&sys, &haze, home, tick, position, mode, live)
        };
        let vec = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]).as_dvec3();
        let word = |v: [u32; 4]| vec(v.map(f32::from_bits));
        let loss = |d: &UniverseData| f64::from(f32::from_bits(d.reserved_header[0][1]));
        // U16's zenith, its planet-free twin, the dark instant and the night start,
        // each with the term that alone lifted its zenith over 1e-8 before.
        for (tick, sunlit) in [
            (352_883, true),
            (4_675_636, true),
            (349_425, false),
            (214_800, false),
        ] {
            for live in [false, true] {
                let data = frame(tick, ground, &ViewMode::Eye, live);
                let light = &data.lights[0];
                let solar = f64::from(light.solar_rgb[0]);
                let sun = vec(light.sun_angle);
                let moon = (word(data.reserved_header[1]), word(data.reserved_header[2]));
                assert!(moon.0.z < 0., "Kiesel is down at tick {tick}");
                let [air, reflected, glow] =
                    zenith_sky(&sys, home, ground, sun, moon, solar * (1. - loss(&data)));
                let zenith = air + reflected + glow;
                assert!(
                    zenith <= 1e-8 && (glow / 6e-9 - 1.).abs() < 0.03,
                    "tick {tick}: {air:e} {reflected:e} {glow:e}"
                );
                // The air above the shadow in full sunlight, and the brightest
                // reflector of any kind as seen from Heimat's centre.
                let shine = (vec(light.shine_dir), vec(light.shine_rgb));
                let [air, reflected, _] = zenith_sky(&sys, home, ground, sun, shine, solar);
                assert_eq!(air > 1e-6, sunlit, "tick {tick}: {air:e}");
                // Which reflector is the brightest follows from the frozen moon's attitude.
                if pack == Pack::Frozen {
                    assert_eq!(reflected > 1e-8, !sunlit, "tick {tick}: {reflected:e}");
                }
            }
        }
        // Kiesel up and sunlit still lights the night sky (as in
        // `u16_kiesel_up_colours_the_night_sky`).
        let moonlit = frame(204_000, ground, &ViewMode::Eye, false);
        assert!(word(moonlit.reserved_header[1]).z > 0.05);
        assert!(word(moonlit.reserved_header[2]).min_element() > 0.);
        assert_eq!(loss(&moonlit), 1.);
        // Day, and the night side from orbit with its sunlit limb, lose nothing.
        // Above the air the loss falls with the surface's share in the exposure.
        assert_eq!(loss(&frame(0, ground, &ViewMode::Eye, false)), 0.);
        let heights = [1.7, 3_000., 8_000., 11_000., 14_000., 300_000.];
        let losses = heights.map(|h| {
            let up = DVec3::new(0., 0., sys.body(home).reference_radius() + h);
            loss(&frame(352_883, up, &ViewMode::Eye, false))
        });
        assert_eq!(losses[..3], [1.; 3]);
        assert!(losses[2..].windows(2).all(|w| w[0] > w[1]), "{losses:?}");
        assert_eq!(losses[5], 0.);
        // The eye far away and the eye in the air see the same moon over the air.
        let half = 28_480.;
        let inside = DVec3::new(-679.5, 1584.5, 20_485.7);
        assert_eq!(sky_observer(inside, half), inside);
        let far = sky_observer(inside * 20., half);
        assert!((far.z - half).abs() < 1e-6 && far.angle_between(inside) < 1e-7);
        // The map draws no local sky.
        let map = ViewMode::Map(super::super::MapState {
            focus: super::super::MapFocus::System,
            distance_m: 1e7,
            yaw: 0.,
            pitch: 0.,
        });
        assert_eq!(
            frame(352_883, ground, &map, false).reserved_header,
            [[0; 4]; 6]
        );
    }

    #[test]
    fn e5_home_optics_cover_all_six_atmospheres_and_leave_two_vacua() {
        use crate::scene::cube::{HEIMAT, load_body};
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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

    #[test]
    fn e5_eyepiece_meters_the_tracked_edge_at_both_powers() {
        use crate::scene::cube::{HEIMAT, load_body};
        use crate::universe::{Target, TelescopeDesc, camera::look};
        use cp_universe::{RefFrame, SimTime};

        // The exposures below were measured with the moon's albedo and attitude of the frozen pack.
        let path = source_systems(Pack::Frozen);
        let (sys, home) = load_body(&path, HEIMAT).unwrap();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let mut haze = FarHaze::for_system(&sys).unwrap();
        let lit: Vec<_> = sys
            .ids()
            .filter_map(|id| sys.body(id).cube().map(|cube| (id, cube)))
            .collect();
        let albedos = body_albedos(&sys, |_, _| None);
        let f = sys.frames_at(SimTime::at(cp_core::time::Tick(118_740 * 60)));
        let h = f[home.index()];
        let m = f[moon.index()];
        let eye = h.point_to_parent(DVec3::new(-679.5, 1584.5, 20_485.7));
        let star = f[sys.root().index()].position;
        let point = TelescopeDesc::terminator(m, eye, star, sys.body(moon).reference_radius());
        for degrees in [3.5, 0.25] {
            let mode = ViewMode::Telescope(TelescopeDesc {
                target: Some(Target::Body(moon)),
                body_point: point,
                eyepiece_fov_deg: degrees,
                ..Default::default()
            });
            let camera = UniverseCamera {
                frame: RefFrame::Body(moon),
                position: m.point_to_body(eye),
                orientation: look(point - m.point_to_body(eye), DVec3::Y),
                velocity: DVec3::ZERO,
                fov_y: degrees.to_radians(),
            };
            let input = |old_exposure, dt, perception| LightInput {
                frames: &f,
                camera,
                env: Some(home),
                mode: &mode,
                width: 1920,
                height: 1080,
                old_exposure,
                dt,
                isolate: None,
                perception,
            };
            let run = |tables: Option<&FarHaze>, i| {
                light_frame_with_irradiance(&sys, &albedos, &lit, i, &[], tables, &mut 0.)
            };
            let cut = || input(0., 0., true);
            let e4 = light_frame(&sys, &albedos, &lit, cut(), &[]);
            assert_eq!(e4.data.bytes(), run(None, cut()).data.bytes());
            haze.clouds_enabled = true;
            let p = run(Some(&haze), cut()).sky.exposure;
            assert!((p - 119.8).abs() < 1., "{degrees}: {p}");
            let held = |t: &FarHaze| [false, true].map(|v| run(Some(t), input(17., 0., v)));
            let fixed = held(&haze);
            let step = run(Some(&haze), input(9., 1. / 60., true)).sky.exposure;
            assert!((step - exposure(9., f64::from(p), 1. / 60.) as f32).abs() < 1e-4);
            haze.clouds_enabled = false;
            let open = run(Some(&haze), cut()).sky.exposure;
            assert!(
                (open / p - 0.07406).abs() < 0.0004,
                "{degrees}: {open} / {p}"
            );
            for (a, b) in fixed.iter().zip(held(&haze)) {
                assert_eq!(a.sky.exposure, 17.);
                assert_eq!(a.data.bytes(), b.data.bytes());
            }
        }
    }

    /// Action 1 of beauty round 1: the brightness caps act only on live frames. (b) On the ground
    /// at night P stays the ground's, and a far body above the cap carries one factor on its
    /// terrain, cube and point light; (a) in orbit P is capped by the brightest resolved body.
    /// Without perception (the photometer, fixed exposures) the frame is the physical one.
    #[test]
    fn brightness_caps_hold_only_with_perception() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        // The levels were set with the flat near face of the frozen pack's moon in the view.
        let systems = source_systems(Pack::Frozen);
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
    /// diffuse sky dark-adapted, the panorama at the gain max(1, P_diffuse / P) and the night floor
    /// of the background colours at DARK_FLOOR; P, the ground's ambient light and the stars keep
    /// theirs. By day, in the map and without perception nothing changes.
    #[test]
    fn the_diffuse_night_sky_is_dark_adapted_only_in_live_eye_frames_at_night() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_universe::{RefFrame, SimTime};
        let systems = source_systems(Pack::Live);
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
        assert!((f64::from(live.diffuse_gain) * p / DIFFUSE_EXPOSURE - 1.).abs() < 1e-6);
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
        let systems = source_systems(Pack::Live);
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
        // The approach straight to the near face of the frozen pack's moon, with Thalassa beside it.
        let systems = source_systems(Pack::Frozen);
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
        let systems = source_systems(Pack::Live);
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
        let systems = source_systems(Pack::Live);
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
