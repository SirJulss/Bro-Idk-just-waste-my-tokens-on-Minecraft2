//! The 32 fixed stills and motion pairs of UNIVERSUM §8.5.
use super::{camera::look, route::camera, *};
use cp_core::{math::DVec3, time::Tick};
use cp_universe::{PARSEC, RefFrame, SimTime};
pub struct ShowcaseShot {
    pub index: usize,
    pub name: &'static str,
}
pub const SHOWCASE: &[ShowcaseShot] = &[
    ShowcaseShot {
        index: 0,
        name: "start-moon",
    },
    ShowcaseShot {
        index: 1,
        name: "dusk-full-moon",
    },
    ShowcaseShot {
        index: 2,
        name: "moonlit-night",
    },
    ShowcaseShot {
        index: 3,
        name: "dark-night",
    },
    ShowcaseShot {
        index: 4,
        name: "crescent-shine",
    },
    ShowcaseShot {
        index: 5,
        name: "eclipse-ground",
    },
    ShowcaseShot {
        index: 6,
        name: "eclipse-orbit",
    },
    ShowcaseShot {
        index: 7,
        name: "lunar-eclipse",
    },
    ShowcaseShot {
        index: 8,
        name: "planets-dusk",
    },
    ShowcaseShot {
        index: 9,
        name: "tele-kiesel-quarter",
    },
    ShowcaseShot {
        index: 10,
        name: "tele-kiesel-detail",
    },
    ShowcaseShot {
        index: 11,
        name: "tele-thalassa",
    },
    ShowcaseShot {
        index: 12,
        name: "tele-points",
    },
    ShowcaseShot {
        index: 13,
        name: "approach-kiesel",
    },
    ShowcaseShot {
        index: 14,
        name: "kiesel-heimat-high",
    },
    ShowcaseShot {
        index: 15,
        name: "kiesel-limb-heimatrise",
    },
    ShowcaseShot {
        index: 16,
        name: "kiesel-night",
    },
    ShowcaseShot {
        index: 17,
        name: "heimat-300km",
    },
    ShowcaseShot {
        index: 18,
        name: "interplanetary",
    },
    ShowcaseShot {
        index: 19,
        name: "thalassa-arrival",
    },
    ShowcaseShot {
        index: 20,
        name: "map-planet",
    },
    ShowcaseShot {
        index: 21,
        name: "map-system",
    },
    ShowcaseShot {
        index: 22,
        name: "map-neighbourhood",
    },
    ShowcaseShot {
        index: 23,
        name: "map-galaxy",
    },
    ShowcaseShot {
        index: 24,
        name: "night-pan-a0",
    },
    ShowcaseShot {
        index: 25,
        name: "night-pan-a1",
    },
    ShowcaseShot {
        index: 26,
        name: "tele-track-b0",
    },
    ShowcaseShot {
        index: 27,
        name: "tele-track-b1",
    },
    ShowcaseShot {
        index: 28,
        name: "zoom-c0",
    },
    ShowcaseShot {
        index: 29,
        name: "zoom-c1",
    },
    ShowcaseShot {
        index: 30,
        name: "transfer-d0",
    },
    ShowcaseShot {
        index: 31,
        name: "transfer-d1",
    },
];
pub(super) fn resolve(scene: &UniverseScene, i: usize) -> Option<RouteSample> {
    SHOWCASE.get(i)?;
    let (route, t) = match i {
        3 | 24 | 25 => (RouteName::Night, if i == 25 { 1.0 / 30.0 } else { 0.0 }),
        5 | 6 => (RouteName::Eclipse, if i == 5 { 26.0 } else { 0.0 }),
        9 | 10 | 11 | 26 | 27 => (
            RouteName::Telescope,
            match i {
                9 => 10.0,
                10 => 40.0,
                11 => 55.0,
                27 => 30.0 + 1.0 / 30.0,
                _ => 30.0,
            },
        ),
        18 | 19 => (
            RouteName::Thalassa,
            if i == 18 { 12.2 } else { 17.0 + 4.0 / 60.0 },
        ),
        28 | 29 => (
            RouteName::Zoom,
            if i == 29 { 11.0 + 1.0 / 30.0 } else { 11.0 },
        ),
        30 | 31 => (RouteName::Transfer, 0.0),
        _ => (RouteName::Kiesel, 0.0),
    };
    // The motion pairs 24-31 show their routes as players see them (§8.5).
    let r = scene.route(route).ok()?;
    let mut s = r.sample(t);
    if let Some(a) = &r.transfer {
        let t = 20.0 + (a.event.seconds() - a.time(20.0).seconds()) / 20.0;
        return Some(r.sample(t + if i == 31 { 1.0 / 30.0 } else { 0.0 }));
    }
    let sys = scene.system();
    let local = RefFrame::Body(r.home);
    let up = sys.gravity(r.home).up(r.ground);
    if matches!(i, 1 | 2 | 4 | 7 | 8) {
        let mut best = f64::INFINITY;
        for sec in (0..172800u64).step_by(if i == 7 { 5 } else { 60 }) {
            let time = SimTime::at(Tick(sec * 60));
            let f = sys.frames_at(time);
            let h = f[r.home.index()];
            let m = f[r.moon.index()];
            let eye = h.point_to_parent(r.ground);
            let dir = (m.position - eye).normalize();
            let sun = (-eye).normalize();
            let elev = h.direction_to_parent(up).dot(sun).asin().to_degrees();
            let moon_e = h.direction_to_parent(up).dot(dir).asin().to_degrees();
            let phase = ((-m.position).normalize().dot(-dir) + 1.0) * 0.5;
            let score = match i {
                1 => (elev - 3.0).abs() + 30.0 * (1.0 - phase) + (moon_e - 10.0).abs() * 0.3,
                2 => (elev + 20.0).abs() + 30.0 * (1.0 - phase) + (moon_e - 50.0).abs() * 0.2,
                4 => (elev + 4.0).abs() + 40.0 * (phase - 0.1).abs() + (-moon_e).max(0.0),
                7 => sys.sun_visibility(&f, m.position, Some(r.moon)) * 100.0 + (-moon_e).max(0.0),
                8 => {
                    (elev + 4.0).abs()
                        + (10.0
                            - h.direction_to_parent(up)
                                .dot((f[r.planet.index()].position - eye).normalize())
                                .asin()
                                .to_degrees())
                        .max(0.0)
                }
                _ => (phase - 0.98).abs(),
            };
            if score < best {
                best = score;
                s.time = time
            }
        }
    }
    // Authored epochs in game seconds: quarter moon and elongation in a dark sky,
    // a sunlit moon horizon, and full Heimat above Kiesel's night side.
    if let Some(sec) = match i {
        5 => Some(134355),
        9 | 10 => Some(118740),
        11 => Some(13140),
        // Relikt and six catalogue stars share the dark 1° eyepiece at this epoch.
        12 => Some(1_675_170),
        15 => Some(158520),
        16 => Some(51135),
        _ => None,
    } {
        s.time = SimTime::at(Tick(sec * 60));
    }
    let f = sys.frames_at(s.time);
    let h = f[r.home.index()];
    let m = f[r.moon.index()];
    let moon_local = h.point_to_body(m.position);
    match i {
        0 | 1 | 2 | 4 | 7 | 8 | 12 => {
            let target = if i == 8 {
                r.planet
            } else if i == 12 {
                sys.find("cubeplanet:relikt")?
            } else {
                r.moon
            };
            s.camera = camera(
                local,
                r.ground,
                h.point_to_body(f[target.index()].position) - r.ground,
                up,
            );
            if i == 2 {
                let moon = (moon_local - r.ground).normalize();
                let azimuth = (moon - up * up.dot(moon)).normalize();
                s.camera.orientation = look(azimuth + up * 21f64.to_radians().tan(), up);
            }
            if i == 12 {
                s.view = ViewMode::Telescope(TelescopeDesc {
                    target: Some(Target::Body(target)),
                    eyepiece_fov_deg: 1.0,
                    ..Default::default()
                })
            }
        }
        5 => {
            let p = scene.surface_eye(
                r.home,
                cp_core::face::Face::NegY,
                -20251.626410,
                -5916.122970,
            )?;
            let up = sys.gravity(r.home).up(p);
            let sun = h.point_to_body(f[sys.root().index()].position) - p;
            let horizontal = (sun - up * up.dot(sun)).normalize();
            s.camera = camera(local, p, horizontal + up * 14f64.to_radians().tan(), up);
        }
        9 | 10 => {
            let ViewMode::Telescope(ref mut t) = s.view else {
                return None;
            };
            t.body_point = TelescopeDesc::terminator(
                m,
                h.point_to_parent(r.ground),
                f[sys.root().index()].position,
                sys.body(r.moon).reference_radius(),
            );
        }
        13..=16 => {
            let p = match i {
                13 => r.landing + DVec3::NEG_X * 20000.0,
                15 => scene.surface_eye(r.moon, cp_core::face::Face::NegZ, -2475., 0.)?,
                16 => scene.surface_eye(r.moon, cp_core::face::Face::NegZ, -2747.25, 1100.)?,
                _ => r.landing,
            };
            let dir = if i == 13 {
                -p
            } else {
                m.point_to_body(h.position) - p
            };
            s.camera = camera(
                RefFrame::Body(r.moon),
                p,
                dir,
                if i == 13 {
                    DVec3::Y
                } else {
                    sys.gravity(r.moon).up(p)
                },
            );
            if i == 16 {
                let up = sys.gravity(r.moon).up(p);
                let horizontal = (dir - up * up.dot(dir)).normalize();
                // Frame the nearly full planet alongside the brightest catalogue
                // stars above the horizon, at the exposure set by Heimatshine.
                s.camera.orientation =
                    cp_core::math::DQuat::from_axis_angle(up, -22f64.to_radians())
                        * look(horizontal + up * 18f64.to_radians().tan(), up);
            }
        }
        17 => {
            let p = DVec3::new(0.7, 0.55, 0.8).normalize() * 320480.0;
            s.camera = camera(local, p, moon_local * 0.14 - p, DVec3::Y)
        }
        18 => {
            // L21: from the physical midpoint no rectilinear view holds both ends (Heimat and
            // Thalassa stand 179° apart, the sun 2.7° beside Thalassa); the system map shows
            // where they are. Look across the flight line, departure off the left edge and
            // destination off the right, towards the galactic centre as far as no sun or
            // planet enters the view or its exposure meter (60° from the axis).
            let c = s.camera.in_frame(RefFrame::System, sys, &f);
            let line = (f[r.planet.index()].position - f[r.home.index()].position).normalize();
            let core = sys
                .placement()
                .map_or(DVec3::NEG_Z, |p| {
                    p.from_galaxy(&cp_core::frames::GalaxyPos::default()) - c.position
                })
                .normalize();
            let u = (core - line * line.dot(core))
                .try_normalize()
                .unwrap_or_else(|| line.any_orthonormal_vector());
            let v = line.cross(u);
            let bodies: Vec<_> = sys
                .ids()
                .map(|id| (f[id.index()].position - c.position).normalize())
                .collect();
            let clearance = |d: DVec3| bodies.iter().map(|b| b.dot(d)).fold(-1.0_f64, f64::max);
            // One-degree steps around the flight line, starting at the galactic centre.
            let across = (0..360)
                .map(|k| {
                    let (sin, cos) = cp_core::det::sin_cos(f64::from(k).to_radians());
                    u * cos + v * sin
                })
                .filter(|d| clearance(*d) < 0.5)
                .max_by(|a, b| a.dot(core).total_cmp(&b.dot(core)))
                .unwrap_or(u);
            s.camera = UniverseCamera {
                orientation: look(across, line.cross(across)),
                ..c
            };
        }
        19 => {
            // From the night side the sun is behind the planet. Stay at the
            // authored approach height and include the limb in the star field.
            let body = f[r.planet.index()];
            let sun = body
                .point_to_body(f[sys.root().index()].position)
                .normalize();
            let sight = (-sun + sun.any_orthonormal_vector() * 0.025).normalize();
            let gravity = sys.gravity(r.planet);
            let mut low = 0.;
            let mut high = 2. * (gravity.reference_radius() + 100000.);
            for _ in 0..40 {
                let mid = 0.5 * (low + high);
                if gravity.altitude(sight * mid) < 100000. {
                    low = mid;
                } else {
                    high = mid;
                }
            }
            let p = sight * high;
            s.camera = camera(RefFrame::Body(r.planet), p, -p, DVec3::Y);
        }
        20..=23 => {
            s.camera = camera(local, r.ground, moon_local - r.ground, up);
            let mut map = MapState::open(s.camera);
            map.distance_m = [200000.0, 5e7, 10.0 * PARSEC, 60000.0 * PARSEC][i - 20];
            s.view = ViewMode::Map(map);
        }
        3 => {
            s.camera.orientation = look(DVec3::new(1.0, 0.6, 0.9), up);
        }
        _ => (),
    }
    Some(s)
}
