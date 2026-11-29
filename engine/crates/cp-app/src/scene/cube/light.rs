//! The interim lighting of the cube scene until E5 (docs/STREAMING.md §8.1, §6.9).
//!
//! The light is the E2 daylight model ([`daylight`]) for the sun's elevation above the local
//! horizon, with `up` = `−gravity` at the eye and the sun's direction in the body frame (which
//! is the render frame of the cube scene). Above the ground it fades out what assumes a plane:
//!
//! | quantity | rule (altitude `h = ‖q‖∞ − R`) |
//! |---|---|
//! | fog density, falloff | the daylight model's at every altitude: the lighting pass measures the height of every point as its cube altitude above the sea (`VoxelRenderer::set_cube_body`), so the fog thins out with the 300 m scale height above every face and past every edge (beauty review E3, round 1: with the height along the eye's `up`, land past an edge lay kilometres "below" the camera and drowned; above 2 km a uniform sea-level density filled every ray) |
//! | horizon fade | off (the world has no end) |
//! | space factor | `smoothstep(0.5, 1.0, h / atmosphere_height)` (Heimat: from 4 km to 8 km) |
//! | cloud opacity | `1 − smoothstep(2 km, 4 km, h)` |
//! | TAA cut distance | `max(50 m, 0.1 · h)` |
//!
//! The sun comes from the home system's ephemeris at a clock ([`sun_from_clock`],
//! `SystemDef::body_frame`) or is placed relative to the view ([`sun_local`]) for the fixed
//! showcase cameras.

use cp_core::det;
use cp_core::ids::BodyId;
use cp_core::math::{DVec3, Vec3};
use cp_render::voxel::{Lighting, VoxelRenderer};
use cp_universe::SystemDef;

use crate::scene::sky::{Sun, daylight};

/// Altitudes (m) over which the clouds fade out.
pub const CLOUD_FADE_M: (f64, f64) = (2_000.0, 4_000.0);
/// The space factor runs from this share of the atmosphere's height to its top.
pub const SPACE_FROM: f64 = 0.5;
/// Shortest TAA cut distance (m), the renderer's default.
pub const MIN_TAA_CUT_M: f64 = 50.0;
/// The TAA cut distance per metre of altitude.
pub const TAA_CUT_PER_ALTITUDE: f64 = 0.1;

/// Where the sun of a frame stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SunAt {
    /// The home system's sun at this clock (s since the epoch; Heimat's day is 7,200 s).
    Clock(f64),
    /// `elevation_deg` above the local horizon at the eye and `azimuth_deg` clockwise (seen
    /// from above) from the horizontal view direction: the fixed suns of the showcase.
    Local {
        /// Degrees above the horizon.
        elevation_deg: f64,
        /// Degrees clockwise from the view direction.
        azimuth_deg: f64,
    },
    /// A fixed direction towards the sun, body frame (unit): a [`SunAt::Local`] sun kept where
    /// it stood while the camera moves on.
    Direction(DVec3),
}

/// The body quantities the light depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightBody {
    /// Half edge `R` (m).
    pub half_edge: f64,
    /// Sea level above the reference surface (m): the fog's reference level.
    pub sea_level: f64,
    /// Height of the atmosphere above the reference surface (m); 0 for an airless body.
    pub atmosphere_height: f64,
}

/// The light of one frame of the cube scene: the [`Lighting`] for `FrameInput` and the
/// renderer settings of the interim orbit lighting ([`CubeLight::apply`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubeLight {
    /// The frame's lighting (render frame = body frame).
    pub lighting: Lighting,
    /// Unit vector towards the sun, body frame.
    pub sun: DVec3,
    /// Elevation of the sun above the local horizon (degrees).
    pub sun_elevation_deg: f64,
    /// Altitude of the eye above the reference surface, `‖q‖∞ − R` (m).
    pub altitude: f64,
    /// `VoxelRenderer::set_space`: 0 on the ground, 1 above the atmosphere.
    pub space: f32,
    /// `VoxelRenderer::set_space`: 1 on the ground, 0 from 4 km.
    pub cloud_opacity: f32,
    /// `VoxelRenderer::set_taa_cut_distance` (m).
    pub taa_cut_m: f64,
}

impl CubeLight {
    /// Gives the renderer the interim orbit lighting and the TAA cut distance of this light.
    pub fn apply(&self, renderer: &mut VoxelRenderer) {
        renderer.set_space(self.space, self.cloud_opacity);
        renderer.set_taa_cut_distance(self.taa_cut_m);
    }
}

/// `VoxelRenderer::set_cube_body` of `body`: the distance of its sea level from the centre
/// along a face axis, `R + sea level` (m), which makes the lighting pass measure the heights of
/// the fog as cube altitudes; `None` for an airless body, which has no fog, sky or limb glow.
#[must_use]
pub fn cube_body(body: &LightBody) -> Option<f32> {
    (body.atmosphere_height > 0.0).then_some((body.half_edge + body.sea_level) as f32)
}

/// `smoothstep(edge0, edge1, x)`.
fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = det::clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Altitude of a body point above the reference surface, `‖q‖∞ − R` (m).
#[must_use]
pub fn altitude(half_edge: f64, point: DVec3) -> f64 {
    let q = point.abs();
    det::max(det::max(q.x, q.y), q.z) - half_edge
}

/// The TAA cut distance at `altitude` (m): `max(50 m, 0.1 · altitude)`.
#[must_use]
pub fn taa_cut_distance(altitude: f64) -> f64 {
    det::max(MIN_TAA_CUT_M, TAA_CUT_PER_ALTITUDE * altitude)
}

/// The space factor at `altitude` (m) under an atmosphere of `height` m:
/// `smoothstep(0.5, 1.0, altitude / height)`; 1 everywhere without an atmosphere.
#[must_use]
pub fn space_factor(altitude: f64, height: f64) -> f64 {
    if height > 0.0 {
        smoothstep(SPACE_FROM, 1.0, altitude / height)
    } else {
        1.0
    }
}

/// The opacity of the cloud layer at `altitude` (m): `1 − smoothstep(2 km, 4 km, altitude)`.
#[must_use]
pub fn cloud_opacity(altitude: f64) -> f64 {
    1.0 - smoothstep(CLOUD_FADE_M.0, CLOUD_FADE_M.1, altitude)
}

/// The unit vector towards the sun in the body frame of `body` at `t` (s since the epoch):
/// the root star's position relative to the body, turned into body axes
/// (`SystemDef::body_frame`).
#[must_use]
pub fn sun_from_clock(system: &SystemDef, body: BodyId, t: f64) -> DVec3 {
    let frame = system.body_frame(body, t);
    let star = system.body_frame(system.root(), t);
    let towards = (star.position - frame.position)
        .try_normalize()
        .unwrap_or(DVec3::Y);
    (frame.orientation.inverse() * towards).normalize()
}

/// The sun `elevation_deg` above the horizon of `up` and `azimuth_deg` clockwise (seen from
/// above, i.e. from `up`) from the horizontal part of `forward`.
#[must_use]
pub fn sun_local(up: DVec3, forward: DVec3, elevation_deg: f64, azimuth_deg: f64) -> DVec3 {
    let ahead = (forward - up * forward.dot(up))
        .try_normalize()
        .unwrap_or_else(|| up.any_orthonormal_vector());
    // Clockwise seen from above: from ahead towards the right.
    let right = ahead.cross(up);
    let (sin_a, cos_a) = det::sin_cos(azimuth_deg.to_radians());
    let (sin_e, cos_e) = det::sin_cos(elevation_deg.to_radians());
    ((ahead * cos_a + right * sin_a) * cos_e + up * sin_e).normalize()
}

/// The light at the eye `eye` (body m) with the local `up` (unit, `−gravity`) and the sun
/// direction `sun` (unit, body frame), for `body`.
#[must_use]
pub fn interim(body: &LightBody, eye: DVec3, up: DVec3, sun: DVec3) -> CubeLight {
    let altitude = altitude(body.half_edge, eye);
    let elevation_deg = det::asin(det::clamp(sun.dot(up), -1.0, 1.0)).to_degrees();
    // The daylight model's colours depend on the elevation alone.
    let mut lighting = daylight(Sun {
        elevation_deg,
        azimuth_deg: 0.0,
    });
    let vec = |v: DVec3| Vec3::new(v.x as f32, v.y as f32, v.z as f32);
    lighting.up = vec(up);
    lighting.sun_direction = vec(sun);
    // The renderer measures the camera's height above the fog's reference level as
    // `eye · up − fog_base`: here the altitude above the sea level.
    lighting.fog_base = (eye.dot(up) - (altitude - body.sea_level)) as f32;
    lighting.horizon_fade = [0.0, 0.0];
    CubeLight {
        lighting,
        sun,
        sun_elevation_deg: elevation_deg,
        altitude,
        space: space_factor(altitude, body.atmosphere_height) as f32,
        cloud_opacity: cloud_opacity(altitude) as f32,
        taa_cut_m: taa_cut_distance(altitude),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEIMAT: LightBody = LightBody {
        half_edge: 20_480.0,
        sea_level: 0.0,
        atmosphere_height: 8_000.0,
    };

    #[test]
    fn the_interim_rules_follow_the_altitude() {
        let sun = DVec3::new(0.3, 0.2, 0.9).normalize();
        let at = |height: f64| {
            let eye = DVec3::new(100.0, -50.0, 20_480.0 + height);
            interim(&HEIMAT, eye, DVec3::Z, sun)
        };
        let ground = at(2.0);
        let noon = daylight(Sun {
            elevation_deg: ground.sun_elevation_deg,
            azimuth_deg: 0.0,
        });
        assert_eq!(ground.space, 0.0);
        assert_eq!(ground.cloud_opacity, 1.0);
        assert_eq!(ground.taa_cut_m, 50.0);
        assert_eq!(ground.lighting.fog_falloff, noon.fog_falloff);
        assert!((ground.lighting.fog_density - noon.fog_density).abs() < 1e-12);
        assert_eq!(ground.lighting.horizon_fade, [0.0, 0.0]);
        assert_eq!(ground.lighting.up, Vec3::Z);
        // The renderer's camera height above the sea: eye · up − fog_base.
        let eye = DVec3::new(100.0, -50.0, 20_482.0);
        let height = eye.dot(DVec3::Z) - f64::from(ground.lighting.fog_base);
        assert!((height - 2.0).abs() < 0.01, "{height}");
        // The fog keeps its density at the sea and its scale height at every altitude: the
        // lighting pass thins it out with the cube altitude of every point.
        let three = at(3_000.0);
        assert_eq!(three.lighting.fog_falloff, noon.fog_falloff);
        assert_eq!(three.lighting.fog_density, noon.fog_density);
        assert_eq!(cube_body(&HEIMAT), Some(20_480.0));
        assert_eq!(
            cube_body(&LightBody {
                atmosphere_height: 0.0,
                ..HEIMAT
            }),
            None
        );
        assert!((three.cloud_opacity - 0.5).abs() < 1e-6);
        assert_eq!(three.space, 0.0);
        let six = at(6_000.0);
        assert!(six.space > 0.0 && six.space < 1.0);
        assert_eq!(six.cloud_opacity, 0.0);
        let orbit = at(19_520.0);
        assert_eq!(orbit.space, 1.0);
        assert!((orbit.taa_cut_m - 1_952.0).abs() < 1e-9);
        // The sun's elevation decides the colours, not its compass direction.
        assert!((ground.sun_elevation_deg - det::asin(sun.z).to_degrees()).abs() < 1e-9);
    }

    #[test]
    fn local_suns_stand_where_they_are_told() {
        let up = DVec3::X;
        let forward = DVec3::new(0.2, 0.0, -1.0).normalize();
        let high = sun_local(up, forward, 45.0, 0.0);
        assert!((high.dot(up) - 0.5_f64.sqrt()).abs() < 1e-12);
        let ahead = DVec3::NEG_Z;
        assert!(high.dot(ahead) > 0.7);
        // 90° clockwise seen from above is to the right of the view.
        let right = sun_local(up, forward, 0.0, 90.0);
        assert!((right - ahead.cross(up)).length() < 1e-12, "{right}");
        assert!(sun_local(up, forward, -10.0, 180.0).dot(up) < 0.0);
    }

    #[test]
    fn heimat_sees_the_sun_45_degrees_high_at_the_epoch() {
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems");
        let mut systems = cp_universe::load_systems(&dir).expect("the home system loads");
        let system = systems.remove(0);
        let heimat = system.find("cubeplanet:heimat").expect("Heimat");
        let sun = sun_from_clock(&system, heimat, 0.0);
        let elevation = det::asin(sun.z).to_degrees();
        assert!((elevation - 45.0).abs() < 5.0, "{elevation}");
        // A quarter of the 7,200 s day later the sun stands elsewhere.
        let later = sun_from_clock(&system, heimat, 1_800.0);
        assert!(later.angle_between(sun) > 1.0);
        assert!((sun.length() - 1.0).abs() < 1e-12);
    }
}
