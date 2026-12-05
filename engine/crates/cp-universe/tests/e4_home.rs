//! E4 body data at the public entry points, using the shipped system.
#[path = "common/home_shadow.rs"]
mod home_shadow;
use core::f64::consts::PI;
use cp_core::{det, hash::Rng, ids::BodyId, math::DVec3, time::Tick};
use cp_universe::*;
use std::path::Path;
const HOME: &str = include_str!("../../../content/base/systems/home.toml");
fn load(text: &str) -> SystemDef {
    SystemDef::from_toml(text, Path::new("home.toml")).expect("valid home fixture")
}

fn direction(rng: &mut Rng) -> DVec3 {
    let y = rng.range_f64(-1.0, 1.0);
    let (s, c) = det::sin_cos(rng.f64() * 2.0 * PI);
    let r = (1.0 - y * y).sqrt();
    DVec3::new(r * c, y, r * s)
}

#[test]
fn u3_air_on_every_home_body() {
    let sys = load(HOME);
    let mut rng = Rng::new(3, 0);
    for (id, reach) in sys
        .ids()
        .zip([0., 41308., 0., 0., 22090., 38505., 22857., 19547., 17335.])
    {
        let field = sys.gravity(id);
        let Some(air) = sys.atmosphere(id) else {
            assert_eq!(reach, 0.0);
            assert_eq!(sys.air_density(id, DVec3::ZERO), 0.0);
            continue;
        };
        let d = air.def();
        assert_eq!(air.density_at_altitude(0.0), d.surface_density);
        assert_eq!(air.column_fraction(0.0), 1.0);
        assert_eq!(air.column_fraction(d.top), 0.0);
        assert!(
            (air.reach() - reach).abs() <= 1.0,
            "{id:?}: {}",
            air.reach()
        );
        assert!(air.reach() <= 0.9 * field.kepler_radius());
        for p in [DVec3::new(1.0, 1.0, 0.0), DVec3::ONE] {
            let at = p * field.reference_radius();
            let den = air.density(field, at);
            assert_eq!(
                den.to_bits(),
                air.density_at_altitude(field.altitude(at)).to_bits()
            );
            // The analytic rounded max lifts an equal pair by w/4 and a triple by 25w/64.
            let rounding = if p == DVec3::ONE { 25.0 / 64.0 } else { 0.25 };
            let offset = rounding * field.reference_radius() * 3.0 / 256.0;
            let ratio = det::exp(-offset / d.scale_height);
            assert!((den / d.surface_density - ratio).abs() < 1e-13);
            let sea = p * (field.reference_radius() - offset);
            assert!(air.density(field, sea) >= 0.95 * d.surface_density);
            if ratio < 0.95 {
                assert_eq!(sys.body(id).key, "cubeplanet:relikt");
            }
            assert_eq!(air.density(field, -at).to_bits(), den.to_bits());
        }
        // Second-order one-sided derivatives; step relative to the profile's own length. The
        // truncation error falls with h²: 1e-5 left 1.6e-9 for C1's Relikt profile, 5e-6 leaves 4e-10.
        let h = d.scale_height * 5e-6;
        let f = |a| air.density_at_altitude(a) / d.surface_density;
        for a in [d.top - d.taper, d.top] {
            let left = (3.0 * f(a) - 4.0 * f(a - h) + f(a - 2.0 * h)) / (2.0 * h);
            let right = (-3.0 * f(a) + 4.0 * f(a + h) - f(a + 2.0 * h)) / (2.0 * h);
            assert!((left - right).abs() * d.scale_height <= 1e-9);
        }
        assert_eq!(air.density_at_altitude(d.top), 0.0);
        for _ in 0..10_000 {
            let dir = direction(&mut rng);
            let mut prev = f64::INFINITY;
            for step in 0..=32 {
                let p = dir * (field.kepler_radius() * f64::from(step) / 32.0);
                let density = sys.air_density(id, p);
                assert!(density <= prev);
                prev = density;
                assert_eq!(air.contains(field, p), density > 0.0);
            }
            assert_eq!(prev, 0.0);
        }
    }
}

#[test]
fn u4_field_and_level_on_every_home_body() {
    let sys = load(HOME);
    let mut rng = Rng::new(4, 0);
    for id in sys.ids() {
        let g = sys.gravity(id);
        let r = g.reference_radius();
        let rk = sys.kepler_radius(id);
        if id == sys.root() {
            assert_eq!(rk, r)
        } else {
            assert!((rk - 3.0_f64.sqrt() * 1.375 * r).abs() < 1e-10);
            let p = DVec3::ONE.normalize() * (0.99 * rk);
            let k = -p.normalize() * g.mu() / p.length_squared();
            assert!((k - g.field(p).acceleration).length() > 1e-6 * k.length());
        }
        for h in [0.0, 1.0, 20.0, 500.0, r, 2.0 * r] {
            assert_eq!(sys.altitude(id, DVec3::X * (r + h)), h);
        }
        for _ in 0..10_000 {
            let p = direction(&mut rng) * (rk * rng.range_f64(1.0, 3.0));
            let k = -p.normalize() * g.mu() / p.length_squared();
            assert!((k - g.field(p).acceleration).length() <= 1e-14 * k.length());
            assert_eq!(g.level(p), p.length());
        }
        let mut pairs: Vec<_> = (0..100_000)
            .map(|_| {
                let p = direction(&mut rng) * (rk * rng.range_f64(0.01, 2.0));
                (g.level(p), g.field(p).potential)
            })
            .collect();
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(
            pairs
                .windows(2)
                .all(|p| p[0].0 == p[1].0 || p[0].1 < p[1].1)
        );
    }
}

#[test]
fn u5_placed_home_rotates_without_losing_local_precision() {
    let base = HOME
        .lines()
        .filter(|l| {
            !l.trim_start().starts_with("galactic_tilt_deg")
                && !l.trim_start().starts_with("galactic_node_deg")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let sys = load(&base.replace(
        "[system]",
        "[system]\ngalactic_tilt_deg = 60.2\ngalactic_node_deg = 19.5",
    ));
    let p = sys.placement().unwrap();
    let cat = StarCatalogue::new(0).home();
    assert_eq!((p.id, p.position), (cat.id, cat.position));
    assert_ne!(p.direction_to_galaxy(DVec3::Y), DVec3::Y);
    let mut rng = Rng::new(5, 0);
    for _ in 0..10_000 {
        let v = direction(&mut rng) * rng.range_f64(0., 1e8);
        assert!((p.from_galaxy(&p.to_galaxy(v)) - v).length() <= 0.00012);
    }
}

#[test]
fn u6_photometric_scale_and_first_total_lunar_eclipse() {
    let sys = load(HOME);
    let frames = sys.frames(0.0);
    let home = BodyId(1);
    let moon = BodyId(2);
    let p = frames[home.index()].position;
    let e = sys.irradiance(&frames, p);
    assert!((e - 1361.2).abs() < 0.1);
    assert_eq!(sys.irradiance(&frames, 2.0 * p), e / 4.0);
    assert!((apparent_magnitude(e / SOLAR_CONSTANT) + 26.74).abs() < 0.01);
    let full = lambert_cube_flux(
        [sys.photometry(moon).albedo; 6],
        2750.0,
        cp_core::math::DQuat::IDENTITY,
        DVec3::X,
        DVec3::X,
        e,
        99500.,
    );
    assert!((apparent_magnitude(full / SOLAR_CONSTANT) + 16.9).abs() < 0.1);
    let mut found = false;
    for t in (0..10000).step_by(2) {
        let frames = sys.frames(f64::from(t));
        let planet = frames[home.index()].position;
        let away = planet.normalize();
        let delta = frames[moon.index()].position - planet;
        let along = delta.dot(away);
        if along > 0.0
            && (delta - away * along).length()
                < 20480.0 - along * (70000.0 - 20480.0) / planet.length()
        {
            assert!(sys.insolation(&frames, moon, DVec3::ZERO).visible <= 0.01);
            found = true;
            break;
        }
    }
    assert!(found);
    let sky = sys.sky_objects(&frames, p, Some(home));
    assert_eq!(sky.len(), sys.body_count() - 1);
    let sun = sky.iter().find(|b| b.body == sys.root()).unwrap();
    assert_eq!(sun.flux, e);
    assert_eq!(
        sun.angular_radius,
        det::asin(3.0_f64.sqrt() * 70000.0 / sun.distance)
    );
    for phase in 0..64 {
        let time = SimTime::new(Tick(phase * 40500), 0.25);
        let fs = sys.frames_at(time);
        let pose = sys.sun_pose(time);
        assert_eq!(pose.rotation, fs[sys.root().index()].orientation);
        assert_eq!(pose.half_extent, DVec3::splat(70000.0));
        assert_eq!(sys.irradiance(&fs, p).to_bits(), e.to_bits());
    }
    assert!((sun.direction + p.normalize()).length() < 1e-14);
}

#[test]
fn u6_solar_events_against_a_tick_scan_across_a_heimat_year() {
    // Stratify the complete year into 1,000 contiguous observation windows, changing
    // surface site at each boundary. Every tick enters the independent reference.
    let sys = load(HOME);
    let home = BodyId(1);
    let mut rng = Rng::new(6, 0);
    let mut counts = [0usize; 4];
    for site in 0..1000 {
        let face = site % 3;
        let mut pos = DVec3::new(
            rng.range_f64(-20480., 20480.),
            rng.range_f64(-20480., 20480.),
            rng.range_f64(-20480., 20480.),
        );
        pos[face] = if site % 2 == 0 { 20480.0 } else { -20480.0 };
        let n = sys.gravity(home).up(pos);
        let from = Tick(site as u64 * 10368);
        let until = Tick(from.0 + 10368);
        let mut expected = Vec::new();
        let mut actual = Vec::new();
        let sample = |tick: Tick| {
            let frames = sys.frames(tick.seconds());
            let f = frames[home.index()];
            let p = f.point_to_parent(pos);
            (
                sys.sun_pose(SimTime::at(tick))
                    .corners(p)
                    .iter()
                    .any(|c| f.direction_to_parent(n).dot(*c) > 0.0),
                home_shadow::eclipsed(&sys, &frames, p, home),
            )
        };
        let mut prev = sample(from);
        for t in from.0 + 1..=until.0 {
            let tick = Tick(t);
            let now = sample(tick);
            if now.0 != prev.0 {
                expected.push(SunEvent {
                    tick,
                    kind: if now.0 {
                        SunEventKind::Rise
                    } else {
                        SunEventKind::Set
                    },
                })
            }
            if now.1 != prev.1 {
                expected.push(SunEvent {
                    tick,
                    kind: if now.1 {
                        SunEventKind::EclipseBegin
                    } else {
                        SunEventKind::EclipseEnd
                    },
                })
            }
            prev = now;
        }
        sys.sun_events(home, pos, n, from, until, &mut actual);
        assert_eq!(actual, expected, "site {site}");
        for e in actual {
            counts[e.kind as usize] += 1;
        }
    }
    assert!(counts.into_iter().all(|n| n > 0));
}

#[test]
fn u6_a_full_year_at_each_of_one_thousand_sites() {
    // A dense survey of the +X face. Share ephemerides across the tick-by-tick
    // reference, including its broad phase. Near a shadow boundary every site
    // is evaluated separately. The other annual scan covers the other faces.
    let sys = load(HOME);
    let home = BodyId(1);
    let centre = DVec3::X * 20480.0;
    let sites: Vec<_> = (0..1000)
        .map(|i| {
            centre
                + DVec3::new(
                    0.0,
                    ((i % 40) as f64 - 19.5) * 0.05,
                    ((i / 40) as f64 - 12.0) * 0.05,
                )
        })
        .collect();
    let mut expected = vec![Vec::new(); sites.len()];
    let mut prev_eclipse = vec![false; sites.len()];
    let mut prev_common = None;
    let mut prev_day = false;
    let until = Tick(60 * 172800);
    let radius = sys.body(sys.root()).reference_radius();
    for t in 0..=until.0 {
        let tick = Tick(t);
        let frames = sys.frames(tick.seconds());
        let f = &frames[home.index()];
        let point = f.point_to_parent(centre);
        let star = frames[sys.root().index()].position;
        let delta = star - point;
        let source = Obb {
            centre: star,
            rotation: frames[sys.root().index()].orientation,
            half_extent: DVec3::splat(radius),
        };
        let day = source
            .corners(point)
            .iter()
            .any(|c| f.direction_to_parent(DVec3::X).dot(*c) > 0.0);
        if t != 0 && day != prev_day {
            for events in &mut expected {
                events.push(SunEvent {
                    tick,
                    kind: if day {
                        SunEventKind::Rise
                    } else {
                        SunEventKind::Set
                    },
                });
            }
        }
        prev_day = day;
        let dir = delta.normalize();
        let mut common = Some(false);
        for id in sys.ids().filter(|id| *id != home && *id != sys.root()) {
            let body = &frames[id.index()];
            let q = body.position - point;
            let depth = q.dot(dir);
            let half = sys.body(id).reference_radius();
            let bound = 3.0_f64.sqrt() * half + 4.0;
            if depth + bound <= 0.0
                || depth - bound >= delta.length() + 3.0_f64.sqrt() * radius
                || q.cross(dir).length()
                    > bound
                        + (depth + bound) * 3.0_f64.sqrt() * radius
                            / (delta.length() - 3.0_f64.sqrt() * radius)
            {
                continue;
            }
            // Moving the observer by <1.2 m moves a ray to a fixed point on the
            // stellar disc by at most that much between eye and star. A 4 m
            // erosion/dilation encloses all such changes, including disc tilt.
            let overlaps = |pad| {
                home_shadow::intersects(
                    point,
                    &source,
                    &Obb {
                        centre: body.position,
                        rotation: body.orientation,
                        half_extent: DVec3::splat(half + pad),
                    },
                )
            };
            if overlaps(-4.0) {
                common = Some(true);
                break;
            }
            if overlaps(4.0) {
                common = None;
            }
        }
        if t == 0 || common.is_none() || prev_common != common {
            for (i, &site) in sites.iter().enumerate() {
                let eclipse = common.unwrap_or_else(|| {
                    home_shadow::eclipsed(&sys, &frames, f.point_to_parent(site), home)
                });
                if t != 0 && eclipse != prev_eclipse[i] {
                    expected[i].push(SunEvent {
                        tick,
                        kind: if eclipse {
                            SunEventKind::EclipseBegin
                        } else {
                            SunEventKind::EclipseEnd
                        },
                    });
                }
                prev_eclipse[i] = eclipse;
            }
        }
        prev_common = common;
    }
    for (site, events) in sites.into_iter().zip(expected) {
        let mut actual = Vec::new();
        sys.sun_events(home, site, DVec3::X, Tick(0), until, &mut actual);
        assert_eq!(actual, events, "full year at {site}");
    }
}

#[test]
fn u6_grazing_rise_and_set_inside_one_second() {
    let sys = load(HOME);
    let home = BodyId(1);
    let pos = DVec3::X * 20480.;
    let corners = |tick| {
        let t = SimTime::at(Tick(tick));
        let f = sys.body_frame_at(home, t);
        sys.sun_pose(t)
            .corners(f.point_to_parent(pos))
            .map(|p| f.direction_to_body(p))
    };
    // Place a tangent horizon at a local maximum of an actual corner track.
    // Tilt it just enough for the corner to emerge briefly between ticks 0 and 60.
    for start in [0, 6000, 60000, 600000] {
        let m = start + 30;
        let (a, b, c) = (corners(m - 1), corners(m), corners(m + 1));
        for i in 0..8 {
            let tangent = b[i].cross(c[i] - a[i]).normalize();
            for normal in [tangent, -tangent] {
                let n = (normal + b[i].normalize() * 1e-10).normalize();
                let up = |t| corners(t).iter().any(|v| n.dot(*v) > 0.);
                if up(start) || !up(m) || up(start + 60) {
                    continue;
                }
                let mut expected = Vec::new();
                let mut prev = false;
                for t in start + 1..=start + 60 {
                    let now = up(t);
                    if now != prev {
                        expected.push(SunEvent {
                            tick: Tick(t),
                            kind: if now {
                                SunEventKind::Rise
                            } else {
                                SunEventKind::Set
                            },
                        });
                    }
                    prev = now;
                }
                assert_eq!(expected.len(), 2);
                let mut actual = Vec::new();
                sys.sun_events(home, pos, n, Tick(start), Tick(start + 60), &mut actual);
                actual.retain(|e| matches!(e.kind, SunEventKind::Rise | SunEventKind::Set));
                assert_eq!(actual, expected);
                return;
            }
        }
    }
    panic!("no grazing horizon in the fixture");
}
