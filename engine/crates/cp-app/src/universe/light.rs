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
    math::{DVec3, Vec3},
};
use cp_render::{
    bodies::{CameraAir, LightRecord, OccluderRecord, SelfShadow, UniverseData},
    sky::{SkyFrame, SkyPoint},
    voxel::Lighting,
};
use cp_universe::{CubeGravityShape, PARSEC, SOLAR_CONSTANT, lambert_cube_flux};
const SCALE: f64 = 4.0 / SOLAR_CONSTANT;
fn row(v: DVec3, w: f64) -> [f32; 4] {
    v.as_vec3().extend(w as f32).to_array()
}
fn air_mass(e: f64) -> f64 {
    let e = e.max(-2.0);
    1.0 / (e.to_radians().sin() + 0.50572 * (e + 6.07995).powf(-1.6364)).max(0.02)
}
pub(super) fn exposure(old: f64, target: f64, dt: f64) -> f64 {
    if old <= 0.0 {
        return target;
    }
    let tau = if target < old { 0.25 } else { 1.5 };
    (target.ln() + (old.ln() - target.ln()) * (-dt.max(0.0) / tau).exp()).exp()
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
    (Vec3::splat(6e-9) + moon) * ((1.0 - mix) as f32)
        + day * (mix * eclipse * irradiance / 4.0) as f32
}

fn sky_lighting(
    sys: &cp_universe::SystemDef,
    objects: &[cp_universe::BodyLight],
    env: Option<BodyId>,
    up: DVec3,
    elevation: f64,
    visible: f64,
    irradiance: f64,
) -> Lighting {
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
        let tint = DVec3::from_array(sys.photometry(obj.body).tint).as_vec3();
        let k = (obj.flux * obj.sun_visible * SCALE / 4.0) as f32;
        let colours = [
            reflected.sky_zenith,
            reflected.sky_horizon,
            reflected.sky_sunset,
            reflected.sky_light,
            reflected.ground,
        ];
        let reflected_gain = k * smooth(0.0, 0.05, up.dot(obj.direction)) as f32;
        // The three sky colours receive moonlight. All reflectors still light terrain.
        let first = if Some(obj.body) == kiesel { 0 } else { 3 };
        for (sum, c) in indirect[first..].iter_mut().zip(&colours[first..]) {
            *sum += *c * tint * reflected_gain;
        }
    }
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
    l
}

pub(super) struct LightFrame {
    pub data: UniverseData,
    pub lighting: Lighting,
    pub diffuse_gain: f32,
    pub sky: SkyFrame,
    pub space: f32,
    pub clouds: f32,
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
}
pub(super) fn calculate(world: &Worlds, input: LightInput<'_>) -> LightFrame {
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
    } = input;
    let sys = &world.sys;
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
    let moon = objects
        .iter()
        .filter(|o| o.body != root && Some(o.body) != env)
        .map(|o| o.flux * SCALE * o.sun_visible * up.dot(o.direction).max(0.0))
        .sum::<f64>();
    let mut l = sky_lighting(sys, &objects, env, up, elevation, visible, irradiance);
    let optical = |d: DVec3| {
        (-ext * (column * air_mass(d.dot(up).clamp(-1.0, 1.0).asin().to_degrees()))).exp()
    };
    l.sun_direction = dir(sun).as_vec3();
    l.up = dir(up).as_vec3();
    l.sun_color = (optical(sun)
        * (irradiance
            * visible
            * smooth(-1.0, 3.0, elevation)
            * (1.0 + 1.5 * (1.0 - smooth(0.0, 15.0, elevation)))))
    .as_vec3();
    let sky_horizontal = atmosphere.map_or(0.0, |_| {
        0.25 * f64::from(
            l.sky_zenith.max_element() + l.sky_horizon.max_element() + l.sky_sunset.max_element(),
        )
    });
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
    let field = if telescope || airless || surface_weight < 1.0 {
        let forward = rf.direction_to_parent(c.orientation * DVec3::NEG_Z);
        let half_fov = c.fov_y * 0.5;
        let axes = ViewAxes {
            forward,
            right: rf.direction_to_parent(c.orientation * DVec3::X),
            up: rf.direction_to_parent(c.orientation * DVec3::Y),
            half_fov,
            aspect: f64::from(width) / f64::from(height.max(1)),
        };
        objects
            .iter()
            .filter(|o| surface_weight < 1.0 || Some(o.body) != env)
            .map(|o| {
                // The eyepiece is round. The eye and the map fill the whole
                // rectangular frame, whose corners lie far outside fov_y / 2.
                let in_view = if telescope {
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
                };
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
                o.flux * SCALE * o.sun_visible * in_view * std::f64::consts::PI
                    / (0.18 * solid_angle.max(1e-20))
            })
            .fold(0.0, f64::max)
    } else {
        0.0
    };
    let ground_exposure = if telescope || airless {
        horizontal.max(field)
    } else {
        horizontal
    };
    let eff = ground_exposure * surface_weight + field * (1.0 - surface_weight) + 6e-9;
    let daylight_gain = if telescope || airless {
        1.0
    } else {
        1.0 + (f64::from(l.exposure) - 1.0) * surface_weight
    };
    let p = exposure(
        old_exposure,
        daylight_gain * (3.0 / eff).powf(0.7).clamp(1.0, 1e6),
        dt,
    ) as f32;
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
    let mut data = UniverseData {
        header: [1, 0, 0, u32::from(matches!(mode, ViewMode::Map(_)))],
        star: row(rel(star.position), r),
        star_rotation: (rf.orientation.conjugate() * star.orientation)
            .as_quat()
            .to_array(),
        air,
        exposure_fill: [
            p,
            if matches!(mode, ViewMode::Map(_)) {
                0.03
            } else {
                0.0
            },
            alt as f32,
            0.0,
        ],
        ..Default::default()
    };
    if let Some(a) = atmosphere {
        for (i, v) in data.columns.iter_mut().flatten().enumerate() {
            *v = a.column_fraction(a.def().top * i as f64 / 15.0) as f32
        }
    }
    let mut indices = Vec::new();
    let mut points = Vec::new();
    for (i, w) in world.worlds.iter().enumerate() {
        let id = w.id;
        let b = f[id.index()];
        let radius = w.cube.half_edge();
        let slot = super::slot(i, id, env);
        let to_sun = (star.position - b.position).normalize();
        let e = sys.irradiance(f, b.position) * SCALE;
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
            solar_rgb: row(DVec3::splat(e), 0.0),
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
        if let Some(a) = sys.atmosphere(id) {
            let ad = a.def();
            rec.extinction_top = row(DVec3::from_array(ad.extinction), ad.top);
            rec.haze = row(
                DVec3::from_array(ad.tint.unwrap_or([0.45, 0.62, 0.90])) * e / 4.0,
                0.1,
            );
        }
        if let Some(shine) = sys
            .sky_objects(f, b.position, Some(id))
            .into_iter()
            .filter(|o| o.body != root)
            .max_by(|a, b| (a.flux * a.sun_visible).total_cmp(&(b.flux * b.sun_visible)))
        {
            rec.shine_dir = row(dir(shine.direction), 0.0);
            rec.shine_rgb = row(
                DVec3::from_array(sys.photometry(shine.body).tint)
                    * (shine.flux * SCALE * shine.sun_visible),
                0.0,
            );
        }
        for o in &world.worlds {
            if o.id == id {
                continue;
            }
            let frame = f[o.id.index()];
            let rr = o.cube.half_edge();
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
            let idx = if let Some(j) = indices.iter().position(|v| *v == o.id) {
                j
            } else {
                let j = indices.len();
                if j >= data.occluders.len() {
                    continue;
                }
                indices.push(o.id);
                data.occluders[j] = OccluderRecord {
                    centre: row(rel(frame.position), 0.0),
                    rotation: (rf.orientation.conjugate() * frame.orientation)
                        .as_quat()
                        .to_array(),
                    half_extents: row(DVec3::splat(rr), 0.0),
                    glow: if sys.atmosphere(o.id).is_some() {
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
        data.lights[slot] = rec;
        data.header[1] |= 1 << slot;
        let distance = b.position.distance(eye);
        let weight = 1.0 - f32::from(fade(pixels(2.0 * radius, distance, c.fov_y, height))) / 16.0;
        if weight > 0.0
            && isolate.is_none_or(|v| v == id)
            && !super::represent::behind_sun(sys, f, eye, id)
        {
            let photo = sys.photometry(id);
            let alb = world
                .backend
                .albedo(GridId::Body(id), DVec3::splat(photo.albedo));
            let toward = (b.position - eye).normalize();
            let vis = objects
                .iter()
                .find(|s| s.body == id)
                .map_or(1.0, |s| s.sun_visible);
            let rgb = DVec3::from_array(core::array::from_fn(|k| {
                lambert_cube_flux(
                    alb.map(|a| a[k]),
                    radius,
                    b.orientation,
                    to_sun,
                    -toward,
                    e,
                    distance,
                )
            })) * DVec3::from_array(photo.tint)
                * optical(toward)
                * (vis * f64::from(p));
            points.push(SkyPoint {
                direction: dir(toward).as_vec3().to_array(),
                depth: (0.1 / distance) as f32,
                flux_rgb: rgb.as_vec3().to_array(),
                weight,
            });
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
            1.0
        },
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
        let colours = |objects: &[cp_universe::BodyLight]| {
            sky_lighting(
                &sys,
                objects,
                Some(home),
                up,
                elevation,
                sys.sun_visibility(&f, eye, Some(home)),
                sys.irradiance(&f, eye) * SCALE,
            )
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
