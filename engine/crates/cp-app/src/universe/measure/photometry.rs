//! Display-space photometry. Reports label units explicitly where the runtime exports only sRGB.
use super::{
    SIZE, Session, failure, metrics,
    silhouette::{aimed, depth_mask},
};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, RouteSample, UniverseCamera},
};
use cp_core::{math::DVec3, time::Tick};
use cp_render::debug_view::DebugView;
use cp_universe::{RefFrame, SimTime};

pub(super) fn eclipse(s: &mut Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Eclipse)?;
    let pose = route.sample(0.0);
    s.scene.isolate(Some(route.home));
    s.renderer
        .debug_view_mut()
        .select(DebugView::Eclipse)
        .map_err(failure)?;
    s.settle(&pose)?;
    s.warm(&pose, 32)?;
    s.renderer.request_depth_readback();
    s.frame(pose.clone())?;
    let depth = s
        .renderer
        .take_depth(&s.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing eclipse depth"))?;
    let image = s.image()?;
    let sys = s.scene.system();
    let f = sys.frames_at(pose.time);
    let eye = pose.camera.in_frame(RefFrame::System, sys, &f);
    let focal = 0.5 * f64::from(SIZE.1) / (eye.fov_y * 0.5).tan();
    let mut actual = Vec::new();
    let mut predicted = Vec::new();
    let mut umbra = Vec::new();
    let step = 4usize;
    for y in (0..SIZE.1).step_by(step) {
        for x in (0..SIZE.0).step_by(step) {
            let d = depth.at(x, y);
            let shade = if d > 0.0 {
                let z = 0.1 / f64::from(d);
                let dir = DVec3::new(
                    (f64::from(x) + 0.5 - f64::from(SIZE.0) * 0.5) / focal,
                    (f64::from(SIZE.1) * 0.5 - f64::from(y) - 0.5) / focal,
                    -1.0,
                );
                let pt = eye.position + eye.orientation * dir * z;
                let visibility = sys.sun_visibility(&f, pt, Some(route.home));
                if visibility <= 1e-6 {
                    umbra.push((x, y, pt));
                }
                visibility
            } else {
                1.0
            };
            predicted.push(shade <= 1e-6);
            actual.push(d > 0.0 && image.pixel(x, y)[0..3].iter().all(|c| *c <= 1));
        }
    }
    let width = SIZE.0 as usize / step;
    let a = metrics::centroid(&actual, width);
    let p = metrics::centroid(&predicted, width);
    let xmin = predicted
        .iter()
        .enumerate()
        .filter(|(_, v)| **v)
        .map(|(i, _)| i % width)
        .min();
    let xmax = predicted
        .iter()
        .enumerate()
        .filter(|(_, v)| **v)
        .map(|(i, _)| i % width)
        .max();
    let diff = a
        .zip(p)
        .zip(xmin.zip(xmax))
        .map(|(((a, _), (p, _)), (lo, hi))| {
            (a[0] - p[0]).hypot(a[1] - p[1]) / (hi - lo + 1) as f64
        });
    let centre = p
        .ok_or_else(|| failure("no predicted umbra in the orbital capture"))?
        .0;
    let offset = |&(x, y, _): &(u32, u32, DVec3)| {
        (f64::from(x) / step as f64 + 0.5 - centre[0])
            .hypot(f64::from(y) / step as f64 + 0.5 - centre[1])
    };
    let (_, _, pt) = umbra
        .iter()
        .min_by(|a, b| offset(a).total_cmp(&offset(b)))
        .ok_or_else(|| failure("no umbra surface sample"))?;
    let mut meter = super::hdr::Photometer::new(s, 128, 128)?;
    let home = f[route.home.index()];
    let (up, clearance) = meter
        .world
        .world(route.home)
        .ok_or_else(|| failure("missing ground receiver"))?
        .clearance(home.point_to_body(*pt));
    let up = home.direction_to_parent(up);
    let ground_point = *pt - up * clearance;
    let site = ground_point + up * 1.7;
    let ground = aimed(site, f[sys.root().index()].position, 30., pose.time);
    let vis = sys.sun_visibility(&f, site, Some(route.home));
    // The Eclipse debug shader returns the only changing factor of the direct
    // beam at this location, normalized to the uneclipsed beam (1).
    let down = aimed(site, ground_point, 30., pose.time);
    s.settle(&down)?;
    s.warm(&down, 32)?;
    let mask = depth_mask(s, &down)?;
    let frame = s.frame(down.clone())?;
    let centre = (128 / 2) * 128 + 128 / 2;
    let observed = meter.read(s, &down, &frame, route.home.into(), 1.)?[centre][0];
    let control = meter.read(
        s,
        &down,
        &frame,
        super::hdr::Receiver::Unoccluded(route.home),
        1.,
    )?[centre][0];
    let covered = mask[(SIZE.1 / 2 * SIZE.0 + SIZE.0 / 2) as usize];
    let direct = (covered && control > 0.).then(|| observed / control);
    s.renderer
        .debug_view_mut()
        .select(DebugView::Off)
        .map_err(failure)?;
    s.scene.isolate(None);
    s.settle(&ground)?;
    s.warm(&ground, 32)?;
    let sun = s.image()?.pixel(SIZE.0 / 2, SIZE.1 / 2);
    let frame = s.frame(ground.clone())?;
    let ground_sky = meter
        .read(s, &ground, &frame, super::hdr::Receiver::All, 1.)?
        .iter()
        .map(|p| p[1])
        .fold(0., f64::max);
    let sys = s.scene.system();
    let eclipse_tick = (0..=172800u64)
        .step_by(5)
        .find(|sec| {
            let f = sys.frames_at(SimTime::at(Tick(sec * 60)));
            let moon = f[route.moon.index()];
            let r = sys.body(route.moon).reference_radius();
            sys.sun_visibility(&f, moon.position, Some(route.moon)) == 0.0
                && (0u32..8).all(|corner| {
                    let coordinate = |bit: u32| if corner & (1u32 << bit) == 0 { -r } else { r };
                    let p = moon.point_to_parent(DVec3::new(
                        coordinate(0),
                        coordinate(1),
                        coordinate(2),
                    ));
                    sys.sun_visibility(&f, p, Some(route.moon)) == 0.0
                })
        })
        .ok_or_else(|| failure("no lunar umbra during the search interval"))?;
    let lunar_time = SimTime::at(Tick(eclipse_tick * 60));
    let f = sys.frames_at(lunar_time);
    let moon = f[route.moon.index()].position;
    let toward_home = (f[route.home.index()].position - moon).normalize();
    let lunar = aimed(moon + 90000. * toward_home, moon, 60., lunar_time);
    s.scene.isolate(Some(route.moon));
    s.settle(&lunar)?;
    s.warm(&lunar, 32)?;
    let mask = depth_mask(s, &lunar)?;
    let frame = s.frame(lunar.clone())?;
    let mean = |pixels: Vec<[f64; 2]>| {
        let mut sum = 0.;
        let mut count = 0;
        for (i, p) in pixels.iter().enumerate() {
            let x = (SIZE.0 as usize - 128) / 2 + i % 128;
            let y = (SIZE.1 as usize - 128) / 2 + i / 128;
            if mask[y * SIZE.0 as usize + x] {
                sum += p[0];
                count += 1;
            }
        }
        (count > 0).then(|| sum / f64::from(count))
    };
    let shadow = mean(meter.read(s, &lunar, &frame, route.moon.into(), 1.)?);
    let control = mean(meter.read(
        s,
        &lunar,
        &frame,
        super::hdr::Receiver::Unoccluded(route.moon),
        1.,
    )?);
    Ok(Json::object()
        .with("orbit_tick", pose.time.tick.0)
        .with("stride_px", step)
        .with("predicted_umbra_samples", p.map_or(0, |(_, n)| n))
        .with("actual_umbra_samples", a.map_or(0, |(_, n)| n))
        .with("centroid_width_error", diff)
        .with(
            "area_relative_error",
            p.map(|(_, n)| (a.map_or(0, |(_, n)| n) as f64 / n as f64 - 1.0).abs()),
        )
        .with("ground_tick", ground.time.tick.0)
        .with("ground_analytic_visibility", vis)
        .with("ground_depth_observed", covered)
        .with("ground_direct_ratio", direct)
        .with("ground_sky_sun_max", ground_sky)
        .with("lunar_tick", lunar_time.tick.0)
        .with("lunar_luminance", shadow)
        .with("uneclipsed_luminance", control)
        .with(
            "lunar_luminance_ratio",
            shadow
                .zip(control)
                .and_then(|(a, b)| (b > 0.).then(|| a / b)),
        )
        .with(
            "ground_composite_sun_centre_rgb",
            sun[..3]
                .iter()
                .map(|&c| Json::from(u32::from(c)))
                .collect::<Vec<_>>(),
        ))
}

pub(super) fn handover(s: &mut Session) -> Result<Json, Failure> {
    let meter = super::hdr::Photometer::new(s, 24, 24)?;
    s.scene.set_fixed_exposure(1.);
    let sys = s.scene.system();
    let ids = [
        "cubeplanet:kiesel",
        "cubeplanet:thalassa",
        "cubeplanet:glacia",
    ]
    .map(|k| sys.find(k));
    let time = SimTime::ZERO;
    let f = sys.frames_at(time);
    let star = f[sys.root().index()].position;
    let focal = 0.5 * f64::from(SIZE.1) / (30f64.to_radians()).tan();
    let mut rows = Vec::new();
    for body in ids {
        let body = body.ok_or_else(|| failure("handover body absent"))?;
        let centre = f[body.index()].position;
        let to_sun = (star - centre).normalize();
        // On the full-phase ray the eye can pass through the star before the
        // planet reaches one pixel. Keep the solar disc outside the aperture
        // for the entire sweep, at a constant 45 degree phase angle.
        let direction = (to_sun + to_sun.any_orthonormal_vector()).normalize();
        let edge = 2.0 * s.scene.system().body(body).reference_radius();
        s.scene.isolate(Some(body));
        let photo = s.scene.system().photometry(body);
        let tint = DVec3::from_array(photo.tint);
        let albedo = meter
            .world
            .backend
            .albedo(cp_core::ids::GridId::Body(body), DVec3::splat(photo.albedo));
        let luminance = DVec3::new(0.2126, 0.7152, 0.0722);
        let face_y = albedo.map(|rgb| (rgb * tint).dot(luminance));
        let mut previous: Option<f64> = None;
        let mut relative_step: Option<f64> = None;
        let mut undefined_steps = 0u32;
        let mut max_error = 0.0_f64;
        let mut samples = Vec::new();
        for i in 0..300 {
            let extent = 8.0 * (1.0 / 8.0f64).powf(f64::from(i) / 299.0);
            let distance = focal * edge / extent;
            let pose = aimed(centre + direction * distance, centre, 60.0, time);
            if i == 0 {
                s.settle(&pose)?;
                s.warm(&pose, 32)?;
            }
            s.frame(pose)?;
            let samples_hdr = meter.readback.submitted(s)?;
            let mut aperture = Vec::new();
            let mut ring = Vec::new();
            for (i, [terrain, sky]) in samples_hdr.into_iter().enumerate() {
                let (x, y) = (i % 24, i / 24);
                let l = terrain + sky;
                if (2..22).contains(&x) && (2..22).contains(&y) {
                    let r2 = (x as f64 - 11.5).powi(2) + (y as f64 - 11.5).powi(2) + focal * focal;
                    aperture.push((l, focal / r2.powf(1.5)))
                } else {
                    ring.push(l)
                }
            }
            ring.sort_by(f64::total_cmp);
            let background = ring[ring.len() / 2];
            let flux: f64 = aperture
                .iter()
                .map(|(l, solid_angle)| (l - background) * solid_angle)
                .sum();
            if let Some(v) = previous {
                if v == 0. && flux != 0. {
                    undefined_steps += 1;
                } else {
                    let change = if v == 0. { 0. } else { (flux / v - 1.).abs() };
                    relative_step = Some(change.max(relative_step.unwrap_or(0.0)));
                }
            }
            previous = Some(flux);
            let sys = s.scene.system();
            let predicted = cp_universe::lambert_cube_flux(
                face_y,
                edge / 2.0,
                f[body.index()].orientation,
                to_sun,
                direction,
                sys.irradiance(&f, centre) * 4. / cp_universe::SOLAR_CONSTANT,
                distance,
            );
            if predicted <= 0.0 || !flux.is_finite() {
                return Err(failure("invalid reference or HDR flux"));
            }
            max_error = max_error.max((flux / predicted - 1.).abs());
            samples.push(
                Json::object()
                    .with("diameter_px", extent)
                    .with("integrated_flux", flux)
                    .with("reference_flux", predicted),
            );
        }
        rows.push(
            Json::object()
                .with("body", body.0)
                .with("samples", samples)
                .with("relative_step_max", relative_step)
                .with("zero_to_nonzero_steps", undefined_steps)
                .with("relative_flux_error_max", max_error),
        );
    }
    Ok(Json::object()
        .with("fixed_exposure", 1.)
        .with("phase_deg", 45.)
        .with("bodies", rows))
}
fn linear(c: u8) -> f64 {
    let x = f64::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}
fn aperture(pixels: &[f64], x: usize, y: usize) -> f64 {
    let w = SIZE.0 as usize;
    (y - 2..=y + 2)
        .map(|row| {
            pixels[row * w + x - 2..=row * w + x + 2]
                .iter()
                .sum::<f64>()
        })
        .sum()
}
fn stars(l: &[f64], mask: &[bool]) -> Vec<(usize, usize)> {
    let w = SIZE.0 as usize;
    let mut points = Vec::new();
    for y in 4..SIZE.1 as usize - 4 {
        for x in 4..w - 4 {
            let i = y * w + x;
            let peak = l[i];
            if mask[i] || peak < linear(8) {
                continue;
            }
            let mut sky = true;
            let mut background = 0.0;
            for dy in y - 2..=y + 2 {
                for dx in x - 2..=x + 2 {
                    let j = dy * w + dx;
                    sky &= !mask[j] && (j == i || l[j] < peak || (l[j] == peak && j > i));
                    if dy.abs_diff(y) == 2 || dx.abs_diff(x) == 2 {
                        background += l[j];
                    }
                }
            }
            if sky && peak - background / 16.0 > linear(8) {
                points.push((x, y));
            }
        }
    }
    points
}
fn tracked(a: UniverseCamera, b: UniverseCamera, x: f64, y: f64) -> Option<(usize, usize)> {
    let cx = f64::from(SIZE.0) * 0.5;
    let cy = f64::from(SIZE.1) * 0.5;
    let f = cy / (a.fov_y * 0.5).tan();
    let dir =
        b.orientation.conjugate() * a.orientation * DVec3::new((x - cx) / f, (cy - y) / f, -1.0);
    let px = (cx - f * dir.x / dir.z).floor();
    let py = (cy + f * dir.y / dir.z).floor();
    (dir.z < 0.0 && px >= 2.0 && py >= 2.0 && px < 2.0 * cx - 2.0 && py < 2.0 * cy - 2.0)
        .then_some((px as usize, py as usize))
}
type Matches = std::collections::BTreeMap<(usize, usize), (cp_universe::SkyStar, [f64; 2])>;

/// Match distinct image peaks to independently projected catalogue entries at the eye.
fn catalogue_matches(
    s: &Session,
    pose: &RouteSample,
    catalogue: &[cp_universe::SkyStar],
    peaks: &[(usize, usize)],
) -> Matches {
    let sys = s.scene.system();
    let c = pose
        .camera
        .in_frame(RefFrame::System, sys, &sys.frames_at(pose.time));
    let Some(place) = sys.placement() else {
        return Matches::new();
    };
    let focal = 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan();
    let detected: std::collections::BTreeSet<_> = peaks.iter().copied().collect();
    let mut matched = Matches::new();
    for star in catalogue {
        let pos = place.direction_from_galaxy(star.direction) * star.distance;
        let v = c.orientation.conjugate() * (pos - c.position);
        if v.z >= 0. {
            continue;
        }
        let x = f64::from(SIZE.0) * 0.5 - focal * v.x / v.z;
        let y = f64::from(SIZE.1) * 0.5 + focal * v.y / v.z;
        if !(2.0..f64::from(SIZE.0) - 2.).contains(&x)
            || !(2.0..f64::from(SIZE.1) - 2.).contains(&y)
        {
            continue;
        }
        let (ix, iy) = (x.floor() as usize, y.floor() as usize);
        let mut nearest = None;
        for py in iy - 1..=iy + 1 {
            for px in ix - 1..=ix + 1 {
                let d = (px as f64 + 0.5 - x).hypot(py as f64 + 0.5 - y);
                if d <= 0.75
                    && detected.contains(&(px, py))
                    && nearest.is_none_or(|(best, _)| d < best)
                {
                    nearest = Some((d, (px, py)));
                }
            }
        }
        if let Some((_, p)) = nearest {
            matched.entry(p).or_insert((*star, [x, y]));
        }
    }
    matched
}

/// Disjoint 5x5 apertures including the full 16-pixel glare footprint and pan margin.
/// Every confirmed star is measured, including blended sources in neighbouring groups.
fn separated_fields(
    s: &Session,
    points: &[(usize, usize)],
    matches: &Matches,
) -> Result<Vec<(cp_render::sky::SkyRenderer, Vec<usize>)>, Failure> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, &(x, y)) in points.iter().enumerate() {
        let free = groups.iter_mut().find(|group| {
            group
                .iter()
                .all(|&j| x.abs_diff(points[j].0).max(y.abs_diff(points[j].1)) > 40)
        });
        if let Some(group) = free {
            group.push(i)
        } else {
            groups.push(vec![i])
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let mut sky = cp_render::sky::SkyRenderer::new(&s.gpu).map_err(failure)?;
            let sources: Vec<_> = group
                .iter()
                .map(|&i| crate::universe::sky_data::star_vertex(&matches[&points[i]].0))
                .collect();
            sky.set_stars(&s.gpu, &sources).map_err(failure)?;
            Ok((sky, group))
        })
        .collect()
}
/// Sample the dark side of the first -20° crossing to one simulation tick at which
/// every body in `down` is below the horizon (§8.3's night needs only Kiesel down).
fn twilight_zenith(
    route: &crate::universe::Route,
    down: &[cp_core::ids::BodyId],
) -> Result<(RouteSample, f64), Failure> {
    let sys = &route.sys;
    let local_up = sys.gravity(route.home).up(route.ground);
    let sine = |tick| {
        let home = sys.body_frame_at(route.home, SimTime::at(Tick(tick)));
        let source = sys
            .body_frame_at(sys.root(), SimTime::at(Tick(tick)))
            .position;
        (home.point_to_body(source) - route.ground)
            .normalize()
            .dot(local_up)
    };
    let target = (-20f64).to_radians().sin();
    let mut last = sine(0);
    for hi in (600..=172800 * 60).step_by(600) {
        let next = sine(hi);
        if (last < target) != (next < target) {
            let (mut lo, mut end) = (hi - 600, hi);
            while end - lo > 1 {
                let mid = (lo + end) / 2;
                if (sine(mid) < target) == (last < target) {
                    lo = mid
                } else {
                    end = mid
                }
            }
            let tick = if last < target { lo } else { end };
            let time = SimTime::at(Tick(tick));
            let f = sys.frames_at(time);
            let home = f[route.home.index()];
            let eye = home.point_to_parent(route.ground);
            let up = home.direction_to_parent(local_up);
            if down
                .iter()
                .all(|b| (f[b.index()].position - eye).dot(up) < 0.0)
            {
                return Ok((
                    aimed(eye, eye + up, 60., time),
                    sine(tick).asin().to_degrees(),
                ));
            }
        }
        last = next;
    }
    Err(failure(
        "no moonless astronomical-twilight crossing in the search interval",
    ))
}

/// Linear zenith radiance before pre-exposure, or None if terrain covers the aperture.
fn zenith_radiance(
    s: &mut Session,
    meter: &mut super::hdr::Photometer,
    zenith: &RouteSample,
) -> Result<Option<f64>, Failure> {
    s.settle(zenith)?;
    s.warm(zenith, 32)?;
    s.renderer.request_depth_readback();
    let frame = s.frame(zenith.clone())?;
    let depth = s
        .renderer
        .take_depth(&s.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing zenith depth"))?;
    let aperture_clear = (SIZE.1 / 2 - 2..SIZE.1 / 2 + 2)
        .all(|y| (SIZE.0 / 2 - 2..SIZE.0 / 2 + 2).all(|x| depth.at(x, y) == 0.0));
    if !aperture_clear {
        return Ok(None);
    }
    // Amplify before binary16 storage, then undo the fixed gain in the readback.
    let mut l: Vec<_> = meter
        .read(s, zenith, &frame, super::hdr::Receiver::All, 65536.)?
        .iter()
        .map(|p| p[0] + p[1])
        .collect();
    l.sort_by(f64::total_cmp);
    Ok(Some(0.5 * (l[7] + l[8])))
}

pub(super) fn shimmer(s: &mut Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Night)?;
    let initial = route.sample(0.0);
    s.settle(&initial)?;
    s.warm(&initial, 32)?;
    let mask = depth_mask(s, &initial)?;
    let first = metrics::luminance(&s.image()?);
    let catalogue = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
        &cp_universe::HOME_POSITION,
        6.5,
        &cp_universe::ColorLut::new(),
    );
    let matches = catalogue_matches(s, &initial, &catalogue, &stars(&first, &mask));
    let points: Vec<_> = matches.keys().copied().collect();
    let night_candidates = points.len();
    let mut meter = super::hdr::Photometer::new(s, 4, 4)?;
    let frame = s.frame(initial.clone())?;
    let points = super::star_detection::confirmed(s, &meter.world, &initial, &frame, &points)?;
    s.warm(&initial, 32)?;
    let camera = |s: &Session, p: &RouteSample| {
        p.camera.in_frame(
            RefFrame::System,
            s.scene.system(),
            &s.scene.system().frames_at(p.time),
        )
    };
    let original = camera(s, &initial);
    let mut still = vec![Vec::new(); points.len()];
    let mut pan = still.clone();
    let mut display_pan = still.clone();
    let sky_meter = super::hdr::LinearReadback::new(s, SIZE.0, SIZE.1)?;
    let mut fields = separated_fields(s, &points, &matches)?;
    for i in 0..96 {
        let pose = if i < 32 {
            initial.clone()
        } else {
            route.sample(f64::from(i - 32) / 60.0)
        };
        let c = camera(s, &pose);
        let frame = s.frame(pose.clone())?;
        let im = s.image()?;
        if i < 32 {
            for (samples, &(x, y)) in still.iter_mut().zip(&points) {
                let [r, g, b, _] = im.pixel(x as u32, y as u32);
                samples.push(
                    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0,
                );
            }
        } else {
            let l = metrics::luminance(&im);
            for (sky, group) in &mut fields {
                let isolated: Vec<_> = sky_meter
                    .star_field(s, &meter, &pose, &frame, sky)?
                    .into_iter()
                    .map(|p| p[1])
                    .collect();
                for &j in group.iter() {
                    let [x, y] = matches[&points[j]].1;
                    if let Some((x, y)) = tracked(original, c, x, y) {
                        pan[j].push(aperture(&isolated, x, y));
                        display_pan[j].push(aperture(&l, x, y));
                    }
                }
            }
        }
    }
    drop(sky_meter);
    let sys = s.scene.system();
    let elevation = |sec: u64| {
        let f = sys.frames_at(SimTime::at(Tick(sec * 60)));
        let h = f[route.home.index()];
        let sun = h.point_to_body(f[sys.root().index()].position) - route.ground;
        sun.normalize()
            .dot(sys.gravity(route.home).up(route.ground))
    };
    let noon = (0..7200)
        .step_by(10)
        .max_by(|a, b| elevation(*a).total_cmp(&elevation(*b)))
        .ok_or_else(|| failure("no noon sample"))?;
    let mut pose = initial.clone();
    pose.time = SimTime::at(Tick(noon * 60));
    s.settle(&pose)?;
    s.warm(&pose, 32)?;
    let mask = depth_mask(s, &pose)?;
    let noon_candidates = catalogue_matches(
        s,
        &pose,
        &catalogue,
        &stars(&metrics::luminance(&s.image()?), &mask),
    );
    let frame = s.frame(pose.clone())?;
    let noon_count = super::star_detection::confirmed(
        s,
        &meter.world,
        &pose,
        &frame,
        &noon_candidates.keys().copied().collect::<Vec<_>>(),
    )?
    .len();
    // §8.3's night needs only Kiesel down, so planets may light the zenith (gated).
    let (zenith, solar_elevation) = twilight_zenith(&route, &[route.moon])?;
    let zenith_l = zenith_radiance(s, &mut meter, &zenith)?
        .ok_or_else(|| failure("the zenith aperture intersects terrain"))?;
    // Reported only: the first crossing with every reflecting body down (proposed L25).
    let reflecting: Vec<_> = s
        .scene
        .system()
        .ids()
        .filter(|&b| b != route.home && b != s.scene.system().root())
        .collect();
    let planet_free = match twilight_zenith(&route, &reflecting) {
        Ok((pose, elevation)) => {
            zenith_radiance(s, &mut meter, &pose)?.map(|l| (pose.time.tick.0, elevation, l))
        }
        Err(_) => None,
    };
    // The planetary points belong to the route's own night (§9 U16: "points the same").
    let sys = s.scene.system();
    let point_time = initial.time;
    let f = sys.frames_at(point_time);
    let home = f[route.home.index()];
    let eye = home.point_to_parent(route.ground);
    let up = home.direction_to_parent(sys.gravity(route.home).up(route.ground));
    let bodies: Vec<_> = sys
        .ids()
        .filter(|&b| {
            let d = f[b.index()].position - eye;
            sys.body(b).cube().is_some()
                && b != route.home
                && d.dot(up) > 0.
                && super::super::represent::pixels(
                    sys.body(b).reference_radius() * 2.,
                    d.length(),
                    60f64.to_radians(),
                    SIZE.1,
                ) < 2.
                && !super::super::represent::behind_sun(sys, &f, eye, b)
        })
        .map(|body| (body, f[body.index()].position))
        .collect();
    let mut point_stats = Vec::new();
    for (b, target) in bodies {
        let start = aimed(eye, target, 60., point_time);
        s.scene.isolate(Some(s.scene.system().root()));
        s.settle(&start)?;
        s.warm(&start, 32)?;
        let background = s.image()?;
        s.scene.isolate(Some(b));
        s.warm(&start, 32)?;
        let source = s.image()?;
        let mut contrast = 0u8;
        for y in SIZE.1 / 2 - 1..=SIZE.1 / 2 {
            for x in SIZE.0 / 2 - 1..=SIZE.0 / 2 {
                let a = source.pixel(x, y);
                let c = background.pixel(x, y);
                for k in 0..3 {
                    contrast = contrast.max(a[k].saturating_sub(c[k]));
                }
            }
        }
        let mut still = Vec::new();
        let mut pan = Vec::new();
        let focal = 540. / (start.camera.fov_y / 2.).tan();
        for i in 0..96 {
            let mut pose = start.clone();
            let offset = f64::from((i - 32i32).max(0)) * 0.3;
            pose.camera.orientation *=
                cp_core::math::DQuat::from_rotation_y((offset / focal).atan());
            s.frame(pose)?;
            let image = s.image()?;
            if i < 32 {
                let [r, g, b, _] = image.pixel(SIZE.0 / 2, SIZE.1 / 2);
                still.push(
                    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.,
                );
            } else {
                let x = (f64::from(SIZE.0) / 2. + offset).floor() as u32;
                let mut sum = 0.;
                for y in SIZE.1 / 2 - 2..=SIZE.1 / 2 + 2 {
                    for x in x - 2..=x + 2 {
                        let [r, g, b, _] = image.pixel(x, y);
                        sum += 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
                    }
                }
                pan.push(sum);
            }
        }
        point_stats.push(
            Json::object()
                .with("body", b.0)
                .with("source_contrast_codes", u32::from(contrast))
                .with("still_std", metrics::shimmer(&still).map(|p| p.0))
                .with("pan_relative_std", metrics::shimmer(&pan).and_then(|p| p.1)),
        );
    }
    Ok(Json::object()
        .with("zenith_radiance", zenith_l)
        .with("zenith_tick", zenith.time.tick.0)
        .with("zenith_sun_elevation_deg", solar_elevation)
        .with(
            "planet_free_zenith_radiance",
            planet_free.map_or(Json::Null, |p| p.2.into()),
        )
        .with(
            "planet_free_zenith_tick",
            planet_free.map_or(Json::Null, |p| p.0.into()),
        )
        .with(
            "planet_free_zenith_sun_elevation_deg",
            planet_free.map_or(Json::Null, |p| p.1.into()),
        )
        .with("planetary_point_tick", point_time.tick.0)
        .with("planetary_points", point_stats)
        .with("night_detections", points.len())
        .with("noon_detections", noon_count)
        .with("night_candidate_peaks", night_candidates)
        .with("noon_candidate_peaks", noon_candidates.len())
        .with("catalogue_on_off_min_display_codes", 8)
        .with("catalogue_magnitude_limit", 6.5)
        .with("matching_radius_px", 0.75)
        .with(
            "pan_display_relative_std_max",
            display_pan
                .iter()
                .filter(|v| v.len() == 64)
                .filter_map(|v| metrics::shimmer(v)?.1)
                .max_by(f64::total_cmp),
        )
        .with(
            "still_std_max",
            still
                .iter()
                .filter_map(|v| metrics::shimmer(v).map(|j| j.0))
                .max_by(f64::total_cmp),
        )
        .with(
            "pan_relative_std_max",
            pan.iter()
                .filter(|v| v.len() == 64)
                .filter_map(|v| metrics::shimmer(v)?.1)
                .max_by(f64::total_cmp),
        )
        .with("pan_tracks", pan.iter().filter(|v| v.len() == 64).count()))
}
