//! Depth silhouettes against independent ray/box intersections on the camera raster.
use super::{SIZE, Session, failure, metrics};
use crate::{
    Failure,
    json::Json,
    universe::{RouteName, RouteSample, UniverseCamera, ViewMode, route::camera},
};
use cp_core::{
    ids::BodyId,
    math::{DQuat, DVec3},
    time::Tick,
};
use cp_render::debug_view::DebugView;
use cp_universe::{RefFrame, SimTime};

pub(super) fn aimed(position: DVec3, centre: DVec3, fov_deg: f64, time: SimTime) -> RouteSample {
    let mut c = camera(RefFrame::System, position, centre - position, DVec3::Y);
    c.fov_y = fov_deg.to_radians();
    RouteSample {
        time,
        camera: c,
        view: ViewMode::Eye,
        observer: None,
    }
}
pub(super) fn depth_mask(s: &mut Session, sample: &RouteSample) -> Result<Vec<bool>, Failure> {
    Ok(mask_and_jitter(s, sample)?.0)
}

fn mask_and_jitter(
    s: &mut Session,
    sample: &RouteSample,
) -> Result<(Vec<bool>, [f32; 2]), Failure> {
    s.renderer.request_depth_readback();
    let frame = s.frame(sample.clone())?.render.frame;
    let depth = s
        .renderer
        .take_depth(&s.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing silhouette depth"))?;
    let jitter = if s.renderer.temporal_aa() {
        cp_render::voxel::jitter_pixels(frame)
    } else {
        [0.; 2]
    };
    Ok((depth.depth.iter().map(|d| *d > 0.0).collect(), jitter))
}
struct Reference {
    centre: [f64; 2],
    area: usize,
    lit: f64,
    faces: Vec<(usize, usize)>,
}
fn reference(
    c: UniverseCamera,
    centre: DVec3,
    rotation: DQuat,
    r: f64,
    sun: DVec3,
    jitter: [f32; 2],
) -> Option<Reference> {
    let pos = rotation.conjugate() * (c.position - centre);
    let inv = rotation.conjugate() * c.orientation;
    let sun = rotation.conjugate() * sun;
    let focal = 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan();
    let mut total = 0usize;
    let mut lit = 0usize;
    let mut xy = [0.0; 2];
    let mut faces = Vec::new();
    let span = (focal * r * 3f64.sqrt() / (pos.length() - r * 3f64.sqrt()).max(0.01)).ceil() + 2.0;
    let cx = f64::from(SIZE.0) * 0.5 + f64::from(jitter[0]);
    let cy = f64::from(SIZE.1) * 0.5 + f64::from(jitter[1]);
    for y in (cy - span).max(0.0) as u32..(cy + span).min(f64::from(SIZE.1)) as u32 {
        for x in (cx - span).max(0.0) as u32..(cx + span).min(f64::from(SIZE.0)) as u32 {
            let px = f64::from(x) + 0.5;
            let py = f64::from(y) + 0.5;
            let ray = inv * DVec3::new((px - cx) / focal, (cy - py) / focal, -1.0);
            let mut near = 0.0;
            let mut far = f64::INFINITY;
            let mut direct = false;
            let mut face = 0;
            for k in 0..3 {
                if ray[k].abs() < 1e-14 {
                    if pos[k].abs() > r {
                        far = -1.0;
                    }
                    continue;
                }
                let a = (-r - pos[k]) / ray[k];
                let b = (r - pos[k]) / ray[k];
                if a.min(b) > near {
                    near = a.min(b);
                    direct = ray[k] * sun[k] < 0.0;
                    face = 2 * k + usize::from(ray[k] > 0.);
                }
                far = far.min(a.max(b));
            }
            if far >= near {
                total += 1;
                lit += usize::from(direct);
                xy[0] += px;
                xy[1] += py;
                faces.push(((y * SIZE.0 + x) as usize, face));
            }
        }
    }
    (total > 0).then(|| Reference {
        centre: xy.map(|v| v / total as f64),
        area: total,
        lit: lit as f64 / total as f64,
        faces,
    })
}
/// What a pose of [`capture`] reads besides the depth silhouette.
enum Readout<'a> {
    /// U12: the rim band only; [`positions`] measures the displayed coverage after every gated
    /// pose (L32 (2)).
    Positions,
    /// U13: the lit fraction and face ratios on the photometer; in the rim band also with the
    /// rim weight forced to 0 (L32 (2)).
    Phases(&'a mut super::hdr::Photometer),
}

/// The body's place in §6.6's rim band at this pose: edge-on size, root cells across an edge
/// and the rim weight `light.rs` gives a drawn body above the cube band (0 outside the band).
fn rim_band(s: &Session, body: BodyId, pose: &RouteSample) -> Result<(f64, f64, f64), Failure> {
    let sys = s.scene.system();
    let cube = sys
        .body(body)
        .cube()
        .ok_or_else(|| failure("rim band of a body without a cube"))?;
    let centre = sys.frames_at(pose.time)[body.index()].position;
    let size = super::super::represent::pixels(
        2. * cube.half_edge(),
        pose.camera.position.distance(centre),
        pose.camera.fov_y,
        SIZE.1,
    );
    let cells = super::super::light::root_cells(cube);
    let weight = if size < 2. * cells {
        super::super::light::rim_weight(size, cells)
    } else {
        0.
    };
    Ok((size, cells, weight))
}

/// Below this cloud transmission an aperture pixel says nothing about the body behind it.
const CLEAR_SKY: f64 = 0.1;

/// The coverage the viewer sees (§9 U12, L32 (2)): Σ (1 − T/T₀) over a square aperture around
/// the body (the projected circumsphere + 2 px, at least 18 px). T is the transmission that the
/// composite applies to the sky layer, after TAA and `far_terrain`; T₀ the same pixel's T in a
/// render of the same pose without any body, the camera's clouds, which are anchored to the
/// ground and do not move with the frame clock. The area is given only when no aperture pixel
/// lies under clouds with T₀ < 0.1. Reported, not gated.
fn displayed_coverage(
    s: &mut Session,
    body: BodyId,
    pose: &RouteSample,
    size: f64,
    readback: &super::photometry::ResolveReadback,
    reference_pixels: usize,
) -> Result<Json, Failure> {
    s.renderer
        .debug_view_mut()
        .select(DebugView::Off)
        .map_err(failure)?;
    // The silhouette frames ran the albedo view: each render starts a fresh history.
    let transmission = |s: &mut Session, shown: BodyId| {
        s.scene.isolate(Some(shown));
        s.renderer.reset_temporal_history();
        s.warm(pose, 32)?;
        s.frame(pose.clone())?;
        readback.read_displayed(s)
    };
    let with = transmission(s, body)?;
    // The star has no voxel world: isolated, no body is drawn.
    let root = s.scene.system().root();
    let without = transmission(s, root)?;
    s.scene.isolate(Some(body));
    let (w, h) = (
        super::photometry::GHOST_WINDOW.0 as usize,
        super::photometry::GHOST_WINDOW.1 as usize,
    );
    let focal = 0.5 * f64::from(SIZE.1) / (pose.camera.fov_y * 0.5).tan();
    let circumsphere = 0.5 * 3f64.sqrt() * size;
    let half = (circumsphere / (1. - circumsphere / focal) + 2.)
        .ceil()
        .max(18.);
    let (mid_x, mid_y) = (0.5 * (w as f64 - 1.), 0.5 * (h as f64 - 1.));
    if half >= mid_y {
        return Err(failure(
            "displayed coverage: the body does not fit the window",
        ));
    }
    let (mut raw, mut coverage, mut clouded, mut sky) = (0., 0., 0u32, f64::INFINITY);
    for (k, ([t, _], [t0, _])) in with.iter().zip(&without).enumerate() {
        let separation = ((k % w) as f64 - mid_x)
            .abs()
            .max(((k / w) as f64 - mid_y).abs());
        if separation <= half {
            let (t, t0) = (f64::from(*t), f64::from(*t0));
            raw += 1. - t;
            sky = sky.min(t0);
            if t0 < CLEAR_SKY {
                clouded += 1;
            } else {
                coverage += 1. - t / t0;
            }
        }
    }
    let coverage = (clouded == 0).then_some(coverage);
    Ok(Json::object()
        .with("displayed_area_px", coverage)
        .with("displayed_area_raw_px", raw)
        .with("clouded_pixels", clouded)
        .with("sky_transmission_min", sky)
        .with("aperture_half_px", half)
        .with("unjittered_reference_pixels", reference_pixels)
        .with(
            "displayed_area_relative_error",
            coverage.map(|a| (a / reference_pixels as f64 - 1.).abs()),
        ))
}

fn capture(
    s: &mut Session,
    body: BodyId,
    pose: RouteSample,
    readout: Readout<'_>,
) -> Result<Json, Failure> {
    let sys = s.scene.system();
    let f = sys.frames_at(pose.time);
    let b = f[body.index()];
    let sun = (f[sys.root().index()].position - b.position).normalize();
    let radius = sys.body(body).reference_radius();
    let (size, cells, rim) = rim_band(s, body, &pose)?;
    s.scene.isolate(Some(body));
    s.renderer
        .debug_view_mut()
        .select(match readout {
            Readout::Phases(_) => DebugView::Off,
            Readout::Positions => DebugView::Albedo,
        })
        .map_err(failure)?;
    s.settle(&pose)?;
    s.warm(&pose, 32)?;
    let (mask, jitter) = mask_and_jitter(s, &pose)?;
    // The depth buffer contains the jittered G-buffer, before temporal resolve.
    // The independent cube projection must sample that same optical raster.
    let project = |offset| {
        reference(pose.camera, b.position, b.orientation, radius, sun, offset)
            .ok_or_else(|| failure("empty reference silhouette"))
    };
    let expected = project(jitter)?;
    let centroid = metrics::centroid(&mask, SIZE.0 as usize);
    let measured_area = centroid.map_or(0, |(_, n)| n);
    let mut result = Json::object()
        .with("body", body.0)
        .with("tick", pose.time.tick.0)
        .with("reference_pixels", expected.area)
        .with("pixels", measured_area)
        .with(
            "area_relative_error",
            (measured_area as f64 / expected.area as f64 - 1.0).abs(),
        )
        .with(
            "centroid_error_px",
            centroid.map(|(v, _)| (v[0] - expected.centre[0]).hypot(v[1] - expected.centre[1])),
        );
    if jitter != [0.; 2] {
        let control = project([0.; 2])?;
        result = result
            .with("depth_jitter_px", jitter.map(Json::from).to_vec())
            .with(
                "unjittered_reference_error_px",
                centroid.map(|(v, _)| (v[0] - control.centre[0]).hypot(v[1] - control.centre[1])),
            );
    }
    // L32 (2): where the pose lies in the rim band, its report next to the gated values.
    let mut band = Json::object()
        .with("edge_px", size)
        .with("root_cells", cells)
        .with("rim_weight", rim);
    match readout {
        Readout::Positions => {}
        Readout::Phases(meter) => {
            let frame = s.frame(pose.clone())?;
            let l = direct_light(meter, s, &pose, &frame, body, false)?;
            let peak = l
                .iter()
                .zip(&mask)
                .filter(|(_, m)| **m)
                .map(|(v, _)| *v)
                .fold(0.0, f64::max);
            let sys = s.scene.system();
            let albedo = meter.world.backend.albedo(
                cp_core::ids::GridId::Body(body),
                DVec3::from_array(sys.photometry(body).tint) * sys.photometry(body).albedo,
            );
            let local_sun = b.orientation.conjugate() * sun;
            let reference = cp_core::face::Face::ALL.map(|face| {
                local_sun.dot(face.normal().as_dvec3()).max(0.)
                    * albedo[face.index()].dot(DVec3::new(0.2126, 0.7152, 0.0722))
            });
            // A fixed direct-light reference must not turn a dark sliver into
            // a full-phase source when the observer passes the terminator.
            let lit_face =
                reference.into_iter().fold(0., f64::max) * sys.irradiance(&f, b.position) * 4.
                    / (cp_universe::SOLAR_CONSTANT * std::f64::consts::PI);
            let threshold = 0.05 * lit_face;
            let (lit, ratios) = phase_metrics(&l, &mask, &expected.faces, reference, threshold);
            result = result
                .with("face_ratios", ratios)
                .with("lit_fraction", lit)
                .with("reference_lit_fraction", expected.lit)
                .with("lit_fraction_error", lit.map(|v| (v - expected.lit).abs()))
                .with("threshold_linear_radiance", threshold)
                .with(
                    "peak_relative_lit_fraction",
                    metrics::lit_fraction(&l, &mask, 0.05 * peak),
                );
            if rim > 0. {
                let l = direct_light(meter, s, &pose, &frame, body, true)?;
                let (lit, ratios) = phase_metrics(&l, &mask, &expected.faces, reference, threshold);
                let worst = ratios
                    .iter()
                    .filter_map(|r| r.get("relative_error").and_then(Json::as_f64))
                    .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
                band = band.with(
                    "rim_weight_zero",
                    Json::object()
                        .with("lit_fraction", lit)
                        .with("lit_fraction_error", lit.map(|v| (v - expected.lit).abs()))
                        .with("face_ratios", ratios)
                        .with("face_ratio_error_max", worst),
                );
            }
        }
    }
    Ok(result.with("rim_band", band))
}

/// The body's radiance from direct sunlight per photometer pixel: the frame's linear luminance
/// less that of the same frame without the direct sun, optionally with the rim weight forced to 0.
fn direct_light(
    meter: &mut super::hdr::Photometer,
    s: &mut Session,
    pose: &RouteSample,
    frame: &crate::universe::UniverseFrameReport,
    body: BodyId,
    without_rim: bool,
) -> Result<Vec<f64>, Failure> {
    let dark = super::hdr::Receiver::NoDirectSun(body);
    let (lit, no_sun) = if without_rim {
        let no_sun = meter.read_without_rim(s, pose, frame, dark, 1.)?;
        (
            meter.read_without_rim(s, pose, frame, body.into(), 1.)?,
            no_sun,
        )
    } else {
        let no_sun = meter.read(s, pose, frame, dark, 1.)?;
        (meter.read(s, pose, frame, body.into(), 1.)?, no_sun)
    };
    Ok(lit
        .into_iter()
        .zip(no_sun)
        .map(|(p, dark)| (p[0] - dark[0]).max(0.0))
        .collect())
}

/// U13's lit fraction and its face luminance ratios against the brightest lit visible face, on
/// the masked pixels of `l` (lit-face radiance) assigned to faces by the reference raster.
fn phase_metrics(
    l: &[f64],
    mask: &[bool],
    faces: &[(usize, usize)],
    reference: [f64; 6],
    threshold: f64,
) -> (Option<f64>, Vec<Json>) {
    let mut sums = [0.; 6];
    let mut counts = [0u32; 6];
    for &(i, k) in faces {
        if mask[i] {
            sums[k] += l[i];
            counts[k] += 1;
        }
    }
    let lit = metrics::lit_fraction(l, mask, threshold);
    let visible: Vec<_> = (0..6)
        .filter(|&k| counts[k] > 0 && reference[k] > 0.)
        .collect();
    let anchor = visible
        .iter()
        .copied()
        .max_by(|&a, &b| reference[a].total_cmp(&reference[b]));
    let mut ratios = Vec::new();
    if let Some(a) = anchor {
        for k in visible.into_iter().filter(|&k| k != a) {
            let expected_ratio = reference[k] / reference[a];
            let measured = (sums[a] > 0.)
                .then(|| (sums[k] / f64::from(counts[k])) / (sums[a] / f64::from(counts[a])));
            ratios.push(
                Json::object()
                    .with("face", k)
                    .with("reference_face", a)
                    .with("pixels", counts[k])
                    .with("expected", expected_ratio)
                    .with("measured", measured)
                    .with(
                        "relative_error",
                        measured.map(|v| (v / expected_ratio - 1.).abs()),
                    ),
            );
        }
    }
    (lit, ratios)
}
pub(super) fn positions(s: &mut Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Kiesel)?;
    let mut rows = Vec::new();
    let mut points = Vec::new();
    let mut meter = super::hdr::Photometer::new(s, 8, 8)?;
    let mut posed = Vec::new();
    for i in 0..8 {
        let (site, target, pos) = if i < 6 {
            (route.home, route.moon, route.ground)
        } else {
            (route.moon, route.home, route.landing)
        };
        let time = SimTime::at(Tick(i * 36000));
        let f = s.scene.system().frames_at(time);
        let pose = aimed(
            f[site.index()].point_to_parent(pos),
            f[target.index()].position,
            60.0,
            time,
        );
        posed.push((target, pose.clone()));
        rows.push(capture(s, target, pose, Readout::Positions)?);
        let sys = s.scene.system();
        let eye = f[site.index()].point_to_parent(pos);
        let up = f[site.index()].direction_to_parent(sys.gravity(site).up(pos));
        let root = sys.root();
        let candidates = sys
            .ids()
            .filter(|&id| {
                let d = f[id.index()].position - eye;
                id != root
                    && id != site
                    && d.dot(up) > 0.0
                    && super::super::represent::pixels(
                        2.0 * sys.body(id).reference_radius(),
                        d.length(),
                        60f64.to_radians(),
                        SIZE.1,
                    ) < 2.0
                    && !super::super::represent::behind_sun(sys, &f, eye, id)
            })
            .collect::<Vec<_>>();
        for id in candidates {
            let pose = aimed(eye, f[id.index()].position, 60., time);
            s.renderer
                .debug_view_mut()
                .select(DebugView::Off)
                .map_err(failure)?;
            // Read the same linear sky aperture with and without the source. Amplify
            // both before FP16 storage; the photometer converts back to scene radiance.
            s.scene.isolate(Some(id));
            s.settle(&pose)?;
            let frame = s.frame(pose.clone())?;
            let off = meter.read(s, &pose, &frame, root.into(), 65536.)?;
            let on = meter.read(s, &pose, &frame, id.into(), 65536.)?;
            let mut peak = 0.0;
            let mut residual = None;
            for (i, (on, off)) in on.iter().zip(off).enumerate() {
                let signal = on[1] - off[1];
                let distance = ((i % 8) as f64 - 3.5).hypot((i / 8) as f64 - 3.5);
                if signal > 0.0
                    && (signal > peak || signal == peak && residual.is_none_or(|v| distance < v))
                {
                    peak = signal;
                    residual = Some(distance);
                }
            }
            points.push(
                Json::object()
                    .with("body", id.0)
                    .with("site", site.0)
                    .with("tick", time.tick.0)
                    .with("peak_linear_radiance", peak)
                    .with("detected", residual.is_some())
                    .with("brightest_error_px", residual),
            );
        }
    }
    // L32 (2): the displayed coverage of the poses in the rim band. Its renders change the
    // streamed state that a later silhouette would see, so it runs after every gated pose.
    let alpha = super::photometry::ResolveReadback::new(s)?;
    for (row, (target, pose)) in rows.iter_mut().zip(&posed) {
        let (size, _, rim) = rim_band(s, *target, pose)?;
        if rim <= 0. {
            continue;
        }
        let sys = s.scene.system();
        let f = sys.frames_at(pose.time);
        let b = f[target.index()];
        let sun = (f[sys.root().index()].position - b.position).normalize();
        let radius = sys.body(*target).reference_radius();
        let area = reference(pose.camera, b.position, b.orientation, radius, sun, [0.; 2])
            .ok_or_else(|| failure("empty reference silhouette"))?
            .area;
        s.scene.isolate(Some(*target));
        s.settle(pose)?;
        let shown = displayed_coverage(s, *target, pose, size, &alpha, area)?;
        let Json::Object(entries) = row else {
            unreachable!("pose rows are objects")
        };
        if let Some((_, band)) = entries.iter_mut().find(|(k, _)| k == "rim_band") {
            *band = std::mem::replace(band, Json::Null).with("displayed", shown);
        }
    }
    Ok(Json::object().with("poses", rows).with("points", points))
}
pub(super) fn phases(s: &mut Session) -> Result<Json, Failure> {
    let mut meter = super::hdr::Photometer::new(s, SIZE.0, SIZE.1)?;
    let route = s.scene.route(RouteName::Kiesel)?;
    let mut rows = Vec::new();
    // At an axis-aligned illumination angle a cube has only one lit face. Choose
    // a well-conditioned uneclipsed epoch for the face-ratio measurement.
    let sys = s.scene.system();
    let tick = (0..7200)
        .step_by(60)
        .map(|t| Tick(t * 60))
        .filter_map(|t| {
            let f = sys.frames_at(SimTime::at(t));
            let body = f[route.moon.index()];
            let direction = (f[sys.root().index()].position - body.position).normalize();
            let mut components = (body.orientation.conjugate() * direction).abs().to_array();
            components.sort_by(f64::total_cmp);
            (sys.sun_visibility(&f, body.position, Some(route.moon)) >= 0.999)
                .then_some((t, components[1]))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .ok_or_else(|| failure("no uneclipsed Pebble phase epoch"))?
        .0;
    let time = SimTime::at(tick);
    let f = sys.frames_at(time);
    let centre = f[route.moon.index()].position;
    let sun = (f[s.scene.system().root().index()].position - centre).normalize();
    let side = sun.any_orthonormal_vector();
    for n in 0..8 {
        let phase = (f64::from(n) + 0.5) * std::f64::consts::PI / 8.0;
        let dir = sun * phase.cos() + side * phase.sin();
        rows.push(
            capture(
                s,
                route.moon,
                aimed(centre + 120000.0 * dir, centre, 60.0, time),
                Readout::Phases(&mut meter),
            )?
            .with("phase_deg", phase.to_degrees()),
        );
    }
    let sys = s.scene.system();
    let elong = |sec: u64| {
        let f = sys.frames_at(SimTime::at(Tick(sec * 60)));
        let p = f[route.home.index()].point_to_parent(route.ground);
        (f[route.planet.index()].position - p)
            .normalize()
            .dot((f[sys.root().index()].position - p).normalize())
    };
    let t = (0..172800u64)
        .step_by(60)
        .min_by(|a, b| elong(*a).total_cmp(&elong(*b)))
        .ok_or_else(|| failure("no elongation samples"))?;
    let time = SimTime::at(Tick(t * 60));
    let f = sys.frames_at(time);
    let home = f[route.home.index()].position;
    let target = f[route.planet.index()].position;
    let pose = aimed(
        home + (target - home).normalize() * 100000.,
        f[route.planet.index()].position,
        1.0,
        time,
    );
    let thalassa = capture(s, route.planet, pose, Readout::Phases(&mut meter))?;
    Ok(Json::object()
        .with("fixed_exposure", 1.)
        .with("kiesel", rows)
        .with("thalassa", thalassa))
}
