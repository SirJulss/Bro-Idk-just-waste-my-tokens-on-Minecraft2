//! Compare the map's submitted camera-relative primitives with independent ephemeris projections,
//! and measure U19's image change along the `zoom` route (UNIVERSUM §9, L20, L27).
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    json::Json,
    universe::{
        RouteName, RouteSample, UniverseCamera, UniverseFrameReport, ViewMode, light, maps::MapView,
    },
};
use cp_core::{
    frames::BodyFrame,
    math::{DMat3, DVec2, DVec3, Z_NEAR},
};
use cp_render::{headless::RgbaImage, voxel::DepthImage};
use cp_stream::StreamMode;
use cp_universe::{PARSEC, RefFrame, SoiTable, SystemDef};
use std::ops::Range;

pub(super) fn checkpoint(
    s: &Session,
    world: &crate::universe::Worlds,
    pose: &RouteSample,
    r: &UniverseFrameReport,
) -> Result<Json, Failure> {
    let ViewMode::Map(m) = &pose.view else {
        return Err(failure("expected map checkpoint"));
    };
    let sys = s.scene.system();
    let frames = sys.frames_at(pose.time);
    let cam = displayed(s, pose, r)?;
    let rf = sys.ref_frame(cam.frame, &frames);
    let view = MapView {
        sys,
        frames: &frames,
        camera: cam,
        size: SIZE,
    };
    let mut map = view.overlays(
        m,
        &world.orbit_paths,
        &SoiTable::new(sys),
        r.scene,
        pose.camera,
        pose.time.tick,
        &[],
    );
    s.scene.map_markers(&view, &mut map);
    // A fully suppressed point contributes neither evidence of a map
    // representation nor a silhouette to the residual oracle.
    map.markers.retain(|m| m.rgba[3] > 0.);
    let mut labels = cp_render::overlay::Overlay::default();
    s.scene.checkpoint_labels(&view, m, &mut labels);
    let to_eye = |sys_pos: DVec3| rf.point_to_body(sys_pos) - cam.position;
    let focal = 540. / (cam.fov_y * 0.5).tan();
    let project = |v: DVec3| {
        let p = cam.orientation.conjugate() * v;
        (p.z < -0.1).then(|| DVec2::new(960., 540.) + DVec2::new(p.x, -p.y) * (focal / -p.z))
    };
    let mut residual: Option<f64> = None;
    let mut segments = 0u32;
    for line in map
        .lines
        .iter()
        .filter(|l| l.points.len() == 257 && !l.dashed)
    {
        // Identify the parent and orbit by its epoch point, then test the interiors
        // of the line segments where polygonal approximation error actually occurs.
        let Some((orbit, parent, _)) = sys
            .ids()
            .filter_map(|id| {
                let o = sys.orbit(id)?;
                let p = frames[sys.body(id).parent?.index()].position;
                Some((
                    o,
                    p,
                    to_eye(p + o.state(0.).position).distance_squared(line.points[0]),
                ))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
        else {
            continue;
        };
        for (i, pair) in line.points.windows(2).enumerate() {
            let (Some(a), Some(b)) = (project(pair[0]), project(pair[1])) else {
                continue;
            };
            let d = b - a;
            for sub in [0., 0.25, 0.5, 0.75, 1.] {
                let t = orbit.period() * (i as f64 + sub) / 256.;
                let Some(p) = project(to_eye(parent + orbit.state(t).position)) else {
                    continue;
                };
                if !(0.0..1920.).contains(&p.x) || !(0.0..1080.).contains(&p.y) {
                    continue;
                }
                let nearest = a + d
                    * ((p - a).dot(d) / d.length_squared().max(f64::MIN_POSITIVE)).clamp(0., 1.);
                residual = Some(residual.unwrap_or(0.).max(nearest.distance(p)));
                segments += 1;
            }
        }
    }
    let st = s.scene.stats();
    let light = light::calculate(
        world,
        light::LightInput {
            frames: &frames,
            camera: cam,
            env: r.environment,
            mode: &pose.view,
            width: SIZE.0,
            height: SIZE.1,
            old_exposure: 1.,
            dt: 0.,
            isolate: None,
            perception: true,
        },
    );
    let visible_grids = st.grids.iter().filter(|g| g.draw).count();
    let labels_present = !labels.is_empty();
    let band_ok = if m.distance_m < 1e5 {
        visible_grids > 0 && labels_present
    } else if m.distance_m < 1e9 {
        !map.markers.is_empty() && !map.lines.is_empty() && labels_present
    } else if m.distance_m < 1e15 {
        !map.markers.is_empty() && labels_present && st.stars_drawn > 0
    } else if m.distance_m < 30. * PARSEC {
        st.stars_drawn > 0 && light.sky.volume_weight == 0.
    } else if m.distance_m < 300. * PARSEC {
        st.stars_drawn > 0 && light.sky.volume_weight > 0. && light.sky.volume_weight < 1.
    } else {
        st.stars_drawn == 0
            && light.sky.volume_weight == 1.
            && !map.markers.is_empty()
            && labels_present
    };
    Ok(Json::object()
        .with("distance_m", m.distance_m)
        .with("drawn_grids", visible_grids)
        .with("points", st.points_drawn)
        .with("stars", st.stars_drawn)
        .with("markers", map.markers.len())
        .with("lines", map.lines.len())
        .with("label_instances", labels.len())
        .with("volume_weight", f64::from(light.sky.volume_weight))
        .with("representation_present", band_ok)
        .with("orbit_samples", segments)
        .with("orbit_error_px", residual))
}

pub(super) fn catalogue(
    s: &mut Session,
    pose: &RouteSample,
    distance_pc: f64,
) -> Result<Json, Failure> {
    let mut pose = pose.clone();
    let ViewMode::Map(m) = &mut pose.view else {
        return Err(failure("expected map pose"));
    };
    m.distance_m = distance_pc * PARSEC;
    let map_state = m.clone();
    let frame = s.frame(pose.clone())?;
    let camera = displayed(s, &pose, &frame)?;
    let sys = s.scene.system();
    let frames = sys.frames_at(pose.time);
    let map = map_state.overlay(
        sys,
        &super::super::map::orbit_paths(sys),
        &frames,
        camera,
        SIZE.1,
        &[],
    );
    let home = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).home();
    let expected = sys
        .placement()
        .ok_or_else(|| failure("missing placement"))?
        .from_galaxy(&home.position);
    let c = camera.in_frame(RefFrame::System, sys, &frames);
    let px = |p: DVec3| {
        (p.z < 0.).then(|| {
            DVec2::new(960., 540.) + DVec2::new(p.x, -p.y) * (-540. / ((c.fov_y / 2.).tan() * p.z))
        })
    };
    let a = px(c.orientation.conjugate() * (expected - c.position));
    let b = map
        .markers
        .first()
        .and_then(|m| px(camera.orientation.conjugate() * m.centre));
    let raster = match (a, map.markers.first()) {
        (Some(expected), Some(marker)) => marker_centroid(s, camera, marker.clone(), expected)?,
        _ => None,
    };
    Ok(Json::object()
        .with("distance_pc", distance_pc)
        .with("marker_count", map.markers.len())
        .with("submitted_error_px", a.zip(b).map(|(a, b)| a.distance(b)))
        .with(
            "projection_error_px",
            a.zip(raster).map(|(a, b)| a.distance(b)),
        ))
}

/// Replay the production map marker, then subtract an empty overlay on the same
/// frozen geometry. The centre of its raster footprint is in display pixels.
fn marker_centroid(
    s: &mut Session,
    cam: crate::universe::UniverseCamera,
    marker: cp_render::map::MapMarker,
    expected: DVec2,
) -> Result<Option<DVec2>, Failure> {
    use cp_render::{
        map::{MapFrame, MapOverlay},
        voxel::{FrameInput, Lighting},
    };
    let mut overlay =
        MapOverlay::new(&s.gpu, s.renderer.config().target_format).map_err(failure)?;
    let camera = cam.render();
    let lighting = Lighting::default();
    let replay = |s: &mut Session, overlay: &mut MapOverlay| {
        s.renderer.reset_temporal_history();
        let target = &s
            .float_target
            .as_ref()
            .ok_or_else(|| failure("map inspection requires float target"))?
            .view;
        s.renderer
            .render_with(
                &s.gpu,
                &FrameInput {
                    camera: &camera,
                    lighting: &lighting,
                    target,
                    target_size: SIZE,
                    overlay: None,
                },
                Some(overlay),
            )
            .map_err(failure)?;
        s.image()
    };
    let control = replay(s, &mut overlay)?;
    overlay.set_frame(&MapFrame {
        markers: vec![marker],
        ..Default::default()
    });
    let marked = replay(s, &mut overlay)?;
    let mut sum = DVec2::ZERO;
    let mut weight = 0.;
    for (i, (p, q)) in marked
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(control.pixels.as_chunks::<4>().0)
        .enumerate()
    {
        let xy = DVec2::new(
            (i % SIZE.0 as usize) as f64 + 0.5,
            (i / SIZE.0 as usize) as f64 + 0.5,
        );
        if xy.distance_squared(expected) <= 16. * 16. {
            let w = (0..3).map(|k| f64::from(p[k].abs_diff(q[k]))).sum::<f64>();
            sum += xy * w;
            weight += w;
        }
    }
    Ok((weight > 0.).then(|| sum / weight))
}

/// A channel step above this many display codes is a change (§9 U19: 48/255).
const STEP: u8 = 48;
/// The share of a frame's pixels that may change by more than [`STEP`] (§9 U19: 1 %).
const PIXEL_SHARE: f64 = 0.01;
/// Two depths within this relative margin show the same surface (level of detail, precision).
const DEPTH_TOLERANCE: f64 = 0.01;
/// Moved content counts as still drawn where it went if something lies there at most this
/// much farther (relative); map lines carry interpolated distances.
const CONTENT_TOLERANCE: f64 = 0.1;
/// A previous pixel bounds the reprojected value when it carries more than this share of the
/// bilinear weight; an exact reprojection onto a pixel centre compares with that pixel alone.
const TAP_WEIGHT: f64 = 1.0 / 64.0;
/// At most this many over-limit frames are listed in the report (and written as images).
const LISTED_FRAMES: usize = 64;
/// Pixel classes of [`compare`], drawn by `CP_E4_ZOOM_DUMP`.
const COMPARED: u8 = 0;
const RESIDUAL: u8 = 1;
const OUT_OF_VIEW: u8 = 2;
const OCCLUDED: u8 = 3;

/// U19 on the `zoom` route (§9, L20, L27). Each frame is compared with the one before in three
/// ways. The raw RGB step at the same pixel is reported. The gate counts the residual after each
/// pixel is reprojected into the previous frame with the observed camera motion and its scene
/// depth, on the pixels visible in both frames. Pixels the previous frame did not show (outside
/// its view, or behind nearer geometry that has since moved away) are disocclusions, counted
/// separately. The scene depth is the depth buffer where geometry wrote it; a pixel without
/// geometry lies at infinity or at the distance of what the frame draws there without depth
/// (map overlays, sun, stars) or of a body's limb nearby ([`Candidates`]). The same residual
/// with the depth buffer alone, every pixel without geometry at infinity, is reported too.
///
/// `CP_E4_ZOOM_DUMP=<directory>` writes the classes of each frame over the limit as a PNG:
/// magenta residual, blue outside the previous view, cyan hidden before, grey compared.
pub(super) fn zoom(setup: super::Setup) -> Result<Json, Failure> {
    zoom_session(Session::open_render(
        StreamMode::DETERMINISTIC,
        None,
        true,
        setup,
    )?)
}

pub(super) fn zoom_e5(setup: super::Setup) -> Result<Json, Failure> {
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, true, setup)?;
    session.scene.prepare_catalogue(&session.gpu, SIZE)?;
    zoom_session(session)
}

fn zoom_session(mut s: Session) -> Result<Json, Failure> {
    let route = s.scene.route(RouteName::Zoom)?;
    let first = route.sample(0.0);
    s.settle(&first)?;
    s.warm(&first, 31)?;
    // The 32nd warm-up frame also records the depth and camera of the first comparison.
    let (mut last, warm) = Observed::capture(&mut s, &first)?;
    let dump = std::env::var_os("CP_E4_ZOOM_DUMP").map(std::path::PathBuf::from);
    let mut classes = vec![COMPARED; (SIZE.0 * SIZE.1) as usize];
    let mut stats = ZoomStats::default();
    let mut nonfinite = 0u64;
    let mut checkpoints = Vec::new();
    let world = s.reference_world()?;
    // The catalogue as the sky pass loads it (`sky_data.rs`), for the stars' distances.
    let stars = cp_universe::StarCatalogue::new(cp_universe::HOME_SYSTEM_SEED).observed_sky(
        &cp_universe::HOME_POSITION,
        17.0,
        &cp_universe::ColorLut::new(),
    );
    let mut last_candidates = Candidates::new(&s, &world, &first, &warm, &last, &stars);
    let checkpoints_at = [2., 2e7, 2e10, 2e13, PARSEC, 100. * PARSEC, 30000. * PARSEC]
        .map(|distance| (1800. * (distance / 2.).log10() / 21.).round() as u32);
    let mut range = [f64::INFINITY, 0.0_f64];
    let mut end = 0.0;
    let frames = (route.duration_s() * 60.0) as u32 + 1;
    for i in 0..frames {
        let pose = route.sample(f64::from(i) / 60.0);
        let ViewMode::Map(m) = &pose.view else {
            return Err(failure("zoom lost map"));
        };
        end = m.distance_m;
        range[0] = range[0].min(end);
        range[1] = range[1].max(end);
        let (now, frame) = Observed::capture(&mut s, &pose)?;
        nonfinite += now
            .image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 0)
            .count() as u64;
        let candidates = Candidates::new(&s, &world, &pose, &frame, &now, &stars);
        let change = compare(
            &last.raster(),
            &now.raster(),
            &now.motion_from(&last, s.scene.system()),
            SIZE,
            now.focal(),
            Some((&last_candidates, &candidates)),
            dump.is_some().then_some(classes.as_mut_slice()),
        );
        if stats.push(i, end, &change)
            && let Some(dir) = &dump
        {
            write_classes(dir, i, &now.image, &classes)?;
        }
        if checkpoints_at.contains(&i) {
            checkpoints.push(checkpoint(&s, &world, &pose, &frame)?.with("frame", i));
        }
        last = now;
        last_candidates = candidates;
    }
    let mut catalogue_checks = Vec::new();
    for distance in [1000., 30000.] {
        catalogue_checks.push(catalogue(&mut s, &route.sample(30.), distance)?);
    }
    Ok(stats
        .json()
        .with("catalogue", catalogue_checks)
        .with("nonfinite_pixels", nonfinite)
        .with("distance_min_m", range[0])
        .with("distance_max_m", range[1])
        .with("distance_end_m", end)
        .with("checkpoints", checkpoints))
}

/// One frame of the zoom route with everything its comparison needs.
struct Observed {
    image: RgbaImage,
    depth: DepthImage,
    jitter: [f64; 2],
    /// The displayed camera in the frame's render frame.
    camera: UniverseCamera,
    /// The same camera in the system frame, whose axes do not turn with a body.
    system: UniverseCamera,
    frames: Vec<BodyFrame>,
}
impl Observed {
    fn capture(
        s: &mut Session,
        pose: &RouteSample,
    ) -> Result<(Self, UniverseFrameReport), Failure> {
        s.renderer.request_depth_readback();
        let report = s.frame(pose.clone())?;
        let image = s.image()?;
        let depth = s
            .renderer
            .take_depth(&s.gpu)
            .map_err(failure)?
            .ok_or_else(|| failure("missing zoom depth"))?;
        if (image.width, image.height) != SIZE || (depth.width, depth.height) != SIZE {
            return Err(failure("zoom frame size differs from the target"));
        }
        let camera = displayed(s, pose, &report)?;
        let sys = s.scene.system();
        let frames = sys.frames_at(pose.time);
        let system = camera.in_frame(RefFrame::System, sys, &frames);
        // The G-buffer, and with it the depth, carries this frame's sub-pixel jitter.
        let jitter = if s.renderer.temporal_aa() {
            cp_render::voxel::jitter_pixels(report.render.frame).map(f64::from)
        } else {
            [0.0; 2]
        };
        Ok((
            Self {
                image,
                depth,
                jitter,
                camera,
                system,
                frames,
            },
            report,
        ))
    }
    fn raster(&self) -> Raster<'_> {
        Raster {
            rgba: &self.image.pixels,
            depth: &self.depth.depth,
            jitter: self.jitter,
        }
    }
    fn focal(&self) -> f64 {
        0.5 * f64::from(SIZE.1) / (0.5 * self.camera.fov_y).tan()
    }
    /// This frame's camera axes and origin in the camera of `before`. Points use this frame's
    /// render frame at the earlier instant, directions the system frame.
    fn motion_from(&self, before: &Self, sys: &SystemDef) -> Motion {
        let then = before
            .system
            .in_frame(self.camera.frame, sys, &before.frames);
        let back = then.orientation.conjugate();
        Motion {
            rotation: DMat3::from_quat(back * self.camera.orientation),
            translation: back * (self.camera.position - then.position),
            sky: DMat3::from_quat(before.system.orientation.conjugate() * self.system.orientation),
        }
    }
}

/// A frame as [`compare`] reads it.
struct Raster<'a> {
    /// RGBA8 display codes, rows from the top.
    rgba: &'a [u8],
    /// Reversed-Z depths of the G-buffer, 0 where no geometry was drawn.
    depth: &'a [f32],
    /// The G-buffer's sub-pixel offset in pixels, x to the right and y down.
    jitter: [f64; 2],
}

/// From the camera of frame n to the camera of frame n − 1. Geometry and content at a known
/// distance are at rest in frame n's render frame; content at infinity (sky layer, galaxy, and
/// whatever has no known depth) keeps its direction in the system frame (`sky`).
#[derive(Clone, Copy, Debug)]
struct Motion {
    rotation: DMat3,
    translation: DVec3,
    sky: DMat3,
}

/// Pixel counts of one comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Change {
    pixels: u64,
    /// A channel differs by more than [`STEP`] at the same pixel.
    raw: u64,
    /// Visible in both frames.
    compared: u64,
    /// Compared, and a channel lies more than [`STEP`] outside the range of the previous
    /// frame's four pixels around the reprojected position.
    residual: u64,
    /// Compared, and a channel differs by more than [`STEP`] from the bilinear value there.
    bilinear: u64,
    /// Reprojected outside the previous image or behind its camera.
    out_of_view: u64,
    /// Behind nearer geometry in the previous frame that has moved away since.
    occluded: u64,
    /// Behind nearer geometry in the previous frame that should still cover the pixel, so
    /// compared: that geometry vanished, or it is the same surface sampled more steeply.
    hidden_compared: u64,
    /// Without geometry, explained at the distance of content drawn without depth.
    by_content: u64,
    /// Without geometry, explained at the distance of a body's limb nearby.
    by_limb: u64,
    /// Part of `occluded`: background where the previous frame drew content without depth
    /// that has moved away since.
    vacated: u64,
    /// Visible in both frames with the depth buffer alone, every pixel without geometry at
    /// infinity (L27): the comparison without [`Candidates`], reported next to the gate.
    depth_buffer_compared: u64,
    /// Part of `depth_buffer_compared`: a channel lies more than [`STEP`] outside the range of
    /// the previous frame's pixels around the reprojected position.
    depth_buffer_residual: u64,
}
impl std::ops::Add for Change {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self {
            pixels: self.pixels + o.pixels,
            raw: self.raw + o.raw,
            compared: self.compared + o.compared,
            residual: self.residual + o.residual,
            bilinear: self.bilinear + o.bilinear,
            out_of_view: self.out_of_view + o.out_of_view,
            occluded: self.occluded + o.occluded,
            hidden_compared: self.hidden_compared + o.hidden_compared,
            by_content: self.by_content + o.by_content,
            by_limb: self.by_limb + o.by_limb,
            vacated: self.vacated + o.vacated,
            depth_buffer_compared: self.depth_buffer_compared + o.depth_buffer_compared,
            depth_buffer_residual: self.depth_buffer_residual + o.depth_buffer_residual,
        }
    }
}

/// Distances along the view axis (metres) that frame n's pixels without geometry may show,
/// infinity where none: what the frame draws without writing depth, and the nearest geometry
/// within [`LIMB_PX`], whose air glow follows the body's limb.
struct Candidates {
    content: Vec<f32>,
    limb: Vec<f32>,
}
/// How far from a body's silhouette its limb glow may reach, in pixels.
const LIMB_PX: usize = 24;
/// Half the width of the band a map line covers (1.5 px lines with analytic anti-aliasing).
const LINE_PX: f64 = 2.5;
impl Candidates {
    fn new(
        s: &Session,
        world: &crate::universe::Worlds,
        pose: &RouteSample,
        report: &UniverseFrameReport,
        now: &Observed,
        stars: &[cp_universe::SkyStar],
    ) -> Self {
        let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
        let sys = s.scene.system();
        let frames = &now.frames;
        let cam = now.camera;
        let rf = sys.ref_frame(cam.frame, frames);
        let back = cam.orientation.conjugate();
        let eye = |system: DVec3| back * (rf.point_to_body(system) - cam.position);
        let mut stamp = Stamp {
            z: vec![f32::INFINITY; w * h],
            size: (w, h),
            focal: now.focal(),
        };
        if let ViewMode::Map(m) = &pose.view {
            let view = MapView {
                sys,
                frames,
                camera: cam,
                size: SIZE,
            };
            let mut map = view.overlays(
                m,
                &world.orbit_paths,
                &SoiTable::new(sys),
                report.scene,
                pose.camera,
                pose.time.tick,
                &[],
            );
            s.scene.map_markers(&view, &mut map);
            for line in &map.lines {
                for pair in line.points.windows(2) {
                    stamp.segment(back * pair[0], back * pair[1], LINE_PX);
                }
            }
            for marker in map.markers.iter().filter(|m| m.rgba[3] > 0.) {
                if let Some((c, z)) = stamp.project(back * marker.centre) {
                    stamp.disc(c, f64::from(marker.radius_px) + 2.0, z);
                }
            }
            // The labels as the frame drew them, a label changing its place at both places
            // (beauty round 2, O3).
            for label in s.scene.map_labels() {
                if let Some((_, z)) = stamp.project(eye(label.anchor)) {
                    stamp.label(label, z);
                }
            }
        }
        let root = sys.root();
        if let Some((c, z)) = stamp.project(eye(frames[root.index()].position)) {
            let radius = 3f64.sqrt() * sys.body(root).reference_radius() * stamp.focal / z;
            stamp.disc(c, radius.max(16.0) + 2.0, z);
        }
        let light = light::calculate(
            world,
            light::LightInput {
                frames,
                camera: cam,
                env: report.environment,
                mode: &pose.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: 1.,
                dt: 0.,
                isolate: None,
                perception: true,
            },
        );
        let sky = &light.sky;
        for star in stars {
            let relative = star.direction * (star.distance / PARSEC) - sky.eye_from_home_pc;
            let distance = relative.length() * PARSEC;
            // Apparent magnitude at the eye; the splat pass drops what falls below the limit.
            let magnitude = star.magnitude + 5.0 * (distance / star.distance).log10();
            if distance > 0.0 && magnitude <= f64::from(sky.magnitude_limit) + 1.0 {
                let q = back * (sky.galaxy_to_render * relative) * PARSEC;
                if let Some((c, z)) = stamp.project(q) {
                    stamp.disc(c, if magnitude < 1.0 { 18.0 } else { 4.0 }, z);
                }
            }
        }
        // The nearest geometry around each pixel: the largest reversed-Z depth.
        let mut near = now.depth.depth.clone();
        for row in near.chunks_mut(w) {
            let max = window_max(row, LIMB_PX);
            row.copy_from_slice(&max);
        }
        let mut column = vec![0.0; h];
        for x in 0..w {
            for (y, v) in column.iter_mut().enumerate() {
                *v = near[y * w + x];
            }
            for (y, v) in window_max(&column, LIMB_PX).into_iter().enumerate() {
                near[y * w + x] = v;
            }
        }
        let limb = near
            .into_iter()
            .map(|d| if d > 0.0 { Z_NEAR / d } else { f32::INFINITY })
            .collect();
        Self {
            content: stamp.z,
            limb,
        }
    }
}

/// The maximum over the window of `radius` values on either side, clamped at the ends.
fn window_max(values: &[f32], radius: usize) -> Vec<f32> {
    let n = values.len();
    let k = 2 * radius + 1;
    // Running maxima from the start and from the end of each block of k values: a window of
    // exactly k values spans the end of one block and the start of the next.
    let mut prefix = values.to_vec();
    let mut suffix = values.to_vec();
    for i in 1..n {
        if i % k != 0 {
            prefix[i] = prefix[i].max(prefix[i - 1]);
        }
    }
    for i in (0..n.saturating_sub(1)).rev() {
        if (i + 1) % k != 0 {
            suffix[i] = suffix[i].max(suffix[i + 1]);
        }
    }
    (0..n)
        .map(|i| {
            if i >= radius && i + radius < n {
                suffix[i - radius].max(prefix[i + radius])
            } else {
                values[i.saturating_sub(radius)..(i + radius + 1).min(n)]
                    .iter()
                    .fold(f32::NEG_INFINITY, |a, &b| a.max(b))
            }
        })
        .collect()
}

/// Rasterises view-axis distances of content drawn without depth; the nearest wins.
struct Stamp {
    z: Vec<f32>,
    size: (usize, usize),
    focal: f64,
}
impl Stamp {
    /// Panel and leader share the anchor depth and the original one-pixel AA margin (L27).
    fn label(&mut self, label: &crate::universe::maps::DrawnLabel, z: f64) {
        let (width, height) = label.size();
        self.rect(
            (label.x - 1, label.y - 1),
            (label.x + width + 1, label.y + height + 1),
            z,
        );
        for (x, y) in label.leader_pixels() {
            self.rect((x - 1, y - 1), (x + 2, y + 2), z);
        }
    }

    /// Camera-space point → pixel position of the unjittered frame and its distance.
    fn project(&self, q: DVec3) -> Option<(DVec2, f64)> {
        let (w, h) = (self.size.0 as f64, self.size.1 as f64);
        (q.z < 0.0).then(|| {
            (
                DVec2::new(
                    0.5 * w + self.focal * q.x / -q.z,
                    0.5 * h - self.focal * q.y / -q.z,
                ),
                -q.z,
            )
        })
    }
    fn rect(&mut self, from: (i32, i32), to: (i32, i32), z: f64) {
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        for y in from.1.max(0)..to.1.min(h) {
            for x in from.0.max(0)..to.0.min(w) {
                let v = &mut self.z[(y * w + x) as usize];
                *v = v.min(z as f32);
            }
        }
    }
    fn disc(&mut self, c: DVec2, r: f64, z: f64) {
        let (w, h) = (self.size.0 as f64, self.size.1 as f64);
        if c.x + r < 0.0 || c.y + r < 0.0 || c.x - r > w || c.y - r > h {
            return;
        }
        let from = ((c.x - r).floor() as i32, (c.y - r).floor() as i32);
        let to = ((c.x + r).ceil() as i32 + 1, (c.y + r).ceil() as i32 + 1);
        let width = self.size.0 as i32;
        for y in from.1.max(0)..to.1.min(self.size.1 as i32) {
            for x in from.0.max(0)..to.0.min(width) {
                let d = DVec2::new(f64::from(x) + 0.5, f64::from(y) + 0.5) - c;
                if d.length_squared() <= r * r {
                    let v = &mut self.z[(y * width + x) as usize];
                    *v = v.min(z as f32);
                }
            }
        }
    }
    /// A band of half-width `r` around the segment between two camera-space points, at the
    /// perspective-correct distance along it.
    fn segment(&mut self, a: DVec3, b: DVec3, r: f64) {
        let (Some((pa, za)), Some((pb, zb))) = (self.project(a), self.project(b)) else {
            return;
        };
        let (w, h) = (self.size.0 as f64, self.size.1 as f64);
        let d = pb - pa;
        // Clip to the image grown by r.
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        for (p, q) in [
            (-d.x, pa.x + r),
            (d.x, w + r - pa.x),
            (-d.y, pa.y + r),
            (d.y, h + r - pa.y),
        ] {
            if p == 0.0 {
                if q < 0.0 {
                    return;
                }
            } else if p < 0.0 {
                t0 = t0.max(q / p);
            } else {
                t1 = t1.min(q / p);
            }
        }
        if t0 > t1 {
            return;
        }
        let steps = (2.0 * d.length() * (t1 - t0)).ceil().max(1.0) as u32;
        for k in 0..=steps {
            let t = t0 + (t1 - t0) * f64::from(k) / f64::from(steps);
            self.disc(pa + d * t, r, 1.0 / ((1.0 - t) / za + t / zb));
        }
    }
}

/// How one pixel of frame n relates to frame n − 1 for one assumed depth.
#[derive(Clone, Copy, Debug)]
enum Verdict {
    OutOfView,
    Occluded,
    /// Visible in both frames: whether nearer geometry of the previous frame should still cover
    /// it, whether a channel lies more than [`STEP`] outside the previous pixels' range, and
    /// whether it differs by more than [`STEP`] from their bilinear value.
    Compared {
        hidden: bool,
        outside: bool,
        off_bilinear: bool,
    },
}

/// Compares frame n (`now`) with frame n − 1 (`prev`) for cameras of vertical focal length
/// `focal` pixels. A pixel without geometry is first taken at infinity, which is also where the
/// depth buffer alone puts it (counted separately); if that leaves a residual, the candidate
/// depths of frame n are tried (`candidates`: frame n − 1's, frame n's). A residual left where
/// frame n − 1 drew content without depth that has moved away since is a disocclusion. Writes
/// each pixel's class to `classes` when given.
fn compare(
    prev: &Raster<'_>,
    now: &Raster<'_>,
    motion: &Motion,
    size: (u32, u32),
    focal: f64,
    candidates: Option<(&Candidates, &Candidates)>,
    classes: Option<&mut [u8]>,
) -> Change {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(6));
    let rows = h.div_ceil(threads).max(1);
    let bands: Vec<Range<usize>> = (0..h).step_by(rows).map(|y| y..(y + rows).min(h)).collect();
    let slices: Vec<Option<&mut [u8]>> = match classes {
        Some(c) => c.chunks_mut(rows * w).map(Some).collect(),
        None => bands.iter().map(|_| None).collect(),
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = bands
            .into_iter()
            .zip(slices)
            .map(|(band, slice)| {
                scope.spawn(move || {
                    compare_rows(prev, now, motion, size, focal, candidates, band, slice)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("zoom comparison thread"))
            .fold(Change::default(), |a, b| a + b)
    })
}

#[allow(clippy::too_many_arguments)]
fn compare_rows(
    prev: &Raster<'_>,
    now: &Raster<'_>,
    m: &Motion,
    size: (u32, u32),
    focal: f64,
    candidates: Option<(&Candidates, &Candidates)>,
    rows: Range<usize>,
    mut classes: Option<&mut [u8]>,
) -> Change {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (cx, cy) = (0.5 * w as f64, 0.5 * h as f64);
    let inverse = m.rotation.transpose();
    let distance = |r: &Raster<'_>, x: usize, y: usize| {
        let d = r.depth[y * w + x];
        if d > 0.0 {
            f64::from(Z_NEAR) / f64::from(d)
        } else {
            f64::INFINITY
        }
    };
    // Camera-space point → continuous pixel position of an unjittered frame, if in front.
    let project = |q: DVec3| {
        (q.z < 0.0).then(|| DVec2::new(cx + focal * q.x / -q.z, cy - focal * q.y / -q.z))
    };
    let ray = |x: f64, y: f64| DVec3::new((x - cx) / focal, (cy - y) / focal, -1.0);
    let column = |v: f64| (v.max(0.0) as usize).min(w - 1);
    let row = |v: f64| (v.max(0.0) as usize).min(h - 1);
    let inside = |p: DVec2| p.x >= 0.0 && p.y >= 0.0 && p.x < w as f64 && p.y < h as f64;
    // Whether frame n shows something at distance `z` or nearer within a pixel of `p`, in the
    // depth buffer (`depth`) or among the content drawn without depth: what moved away from a
    // pixel must still exist where it went, or it vanished.
    let present = |p: DVec2, z: f64, depth: bool| {
        let (px, py) = if depth {
            (column(p.x + now.jitter[0]), row(p.y + now.jitter[1]))
        } else {
            (column(p.x), row(p.y))
        };
        (py.saturating_sub(1)..=(py + 1).min(h - 1)).any(|ny| {
            (px.saturating_sub(1)..=(px + 1).min(w - 1)).any(|nx| {
                let (found, tolerance) = if depth {
                    (distance(now, nx, ny), DEPTH_TOLERANCE)
                } else {
                    (
                        candidates.map_or(f64::INFINITY, |(_, after)| {
                            f64::from(after.content[ny * w + nx])
                        }),
                        CONTENT_TOLERANCE,
                    )
                };
                found <= z * (1.0 + tolerance)
            })
        })
    };
    let mut c = Change::default();
    for y in rows.clone() {
        for x in 0..w {
            let i = y * w + x;
            let now_rgb = &now.rgba[4 * i..4 * i + 3];
            c.pixels += 1;
            c.raw += u64::from(
                now_rgb
                    .iter()
                    .zip(&prev.rgba[4 * i..4 * i + 3])
                    .any(|(a, b)| a.abs_diff(*b) > STEP),
            );
            let centre = DVec2::new(x as f64 + 0.5, y as f64 + 0.5);
            // How this pixel relates to the previous frame if its content lies at view-axis
            // distance `z` (infinity: at rest in the system frame's directions).
            let assess = |z: f64| {
                let (q, expected) = if z.is_finite() {
                    let q = m.rotation * (ray(centre.x, centre.y) * z) + m.translation;
                    (q, -q.z)
                } else {
                    (m.sky * ray(centre.x, centre.y), f64::INFINITY)
                };
                let Some(p) = project(q)
                    .filter(|p| p.x >= 0.0 && p.y >= 0.0 && p.x < w as f64 && p.y < h as f64)
                else {
                    return Verdict::OutOfView;
                };
                // The previous frame's four pixels around the reprojected position. A depth
                // texel with the same index lies within half a pixel (the jitter).
                let (fx, fy) = (p.x - 0.5, p.y - 0.5);
                let (x0, y0) = (fx.floor(), fy.floor());
                let (ax, ay) = (fx - x0, fy - y0);
                let taps = [
                    (column(x0), row(y0), (1.0 - ax) * (1.0 - ay)),
                    (column(x0 + 1.0), row(y0), ax * (1.0 - ay)),
                    (column(x0), row(y0 + 1.0), (1.0 - ax) * ay),
                    (column(x0 + 1.0), row(y0 + 1.0), ax * ay),
                ];
                // A pixel that carries almost none of the bilinear weight does not bound the
                // value at the reprojected position.
                let bounds = || taps.iter().filter(|&&(_, _, weight)| weight > TAP_WEIGHT);
                let mut same = false;
                let mut occluder: Option<(usize, usize, f64)> = None;
                for &(tx, ty, _) in bounds() {
                    let d = distance(prev, tx, ty);
                    if d == expected || (d - expected).abs() <= DEPTH_TOLERANCE * expected {
                        same = true;
                    } else if d < expected * (1.0 - DEPTH_TOLERANCE)
                        && occluder.is_none_or(|(_, _, o)| d < o)
                    {
                        occluder = Some((tx, ty, d));
                    }
                }
                let mut hidden = false;
                if !same && let Some((tx, ty, d)) = occluder {
                    // Hidden before. A disocclusion only if the nearer geometry has moved off
                    // this pixel since and is still drawn where it went (or left the view);
                    // otherwise it vanished and the pixel is compared.
                    let point = ray(
                        tx as f64 + 0.5 - prev.jitter[0],
                        ty as f64 + 0.5 - prev.jitter[1],
                    ) * d;
                    let back = inverse * (point - m.translation);
                    let moved = match project(back) {
                        None => true,
                        Some(b)
                            if (b.x - centre.x).abs() <= 1.0 && (b.y - centre.y).abs() <= 1.0 =>
                        {
                            -back.z >= z * (1.0 - DEPTH_TOLERANCE)
                        }
                        Some(b) => !inside(b) || present(b, -back.z, true),
                    };
                    if moved {
                        return Verdict::Occluded;
                    }
                    hidden = true;
                }
                let mut outside = false;
                let mut off_bilinear = false;
                for (k, &value) in now_rgb.iter().enumerate() {
                    let tap = |&(px, py, _): &(usize, usize, f64)| prev.rgba[4 * (py * w + px) + k];
                    let lo = bounds().map(tap).min().unwrap_or(value);
                    let hi = bounds().map(tap).max().unwrap_or(value);
                    let mix: f64 = taps.iter().map(|t| t.2 * f64::from(tap(t))).sum();
                    outside |= value.saturating_sub(hi) > STEP || lo.saturating_sub(value) > STEP;
                    off_bilinear |= (f64::from(value) - mix).abs() > f64::from(STEP);
                }
                Verdict::Compared {
                    hidden,
                    outside,
                    off_bilinear,
                }
            };
            let z = distance(now, x, y);
            let mut verdict = assess(z);
            // The depth buffer alone (L27, reported, not gated): no candidate depths.
            if let Verdict::Compared { outside, .. } = verdict {
                c.depth_buffer_compared += 1;
                c.depth_buffer_residual += u64::from(outside);
            }
            // Without geometry the pixel may show content drawn without depth at a known
            // distance (map overlay, star, sun) or a body's air glow along its limb.
            if !z.is_finite()
                && !matches!(verdict, Verdict::Compared { outside: false, .. })
                && let Some((before, after)) = candidates
            {
                let mut explained = false;
                for (alternative, count) in [
                    (after.content[i], &mut c.by_content),
                    (after.limb[i], &mut c.by_limb),
                ] {
                    if alternative.is_finite()
                        && let found @ Verdict::Compared { outside: false, .. } =
                            assess(f64::from(alternative))
                    {
                        verdict = found;
                        *count += 1;
                        explained = true;
                        break;
                    }
                }
                // Background where frame n − 1 drew such content: revealed if that content has
                // moved off this pixel and is drawn where it went (or left the view), a residual
                // if it vanished.
                if !explained
                    && matches!(verdict, Verdict::Compared { outside: true, .. })
                    && let Some(p) = project(m.sky * ray(centre.x, centre.y))
                {
                    let (tx, ty) = (column(p.x - 0.5), row(p.y - 0.5));
                    let (x1, y1) = ((tx + 1).min(w - 1), (ty + 1).min(h - 1));
                    let vacated = [(tx, ty), (x1, ty), (tx, y1), (x1, y1)]
                        .into_iter()
                        .filter_map(|(px, py)| {
                            let d = f64::from(before.content[py * w + px]);
                            d.is_finite().then_some((px, py, d))
                        })
                        .min_by(|a, b| a.2.total_cmp(&b.2))
                        .is_some_and(|(px, py, d)| {
                            let point = ray(px as f64 + 0.5, py as f64 + 0.5) * d;
                            let back = inverse * (point - m.translation);
                            match project(back) {
                                None => true,
                                Some(b)
                                    if (b.x - centre.x).abs() <= 1.0
                                        && (b.y - centre.y).abs() <= 1.0 =>
                                {
                                    false
                                }
                                Some(b) => !inside(b) || present(b, -back.z, false),
                            }
                        });
                    if vacated {
                        c.vacated += 1;
                        verdict = Verdict::Occluded;
                    }
                }
            }
            let class = match verdict {
                Verdict::OutOfView => {
                    c.out_of_view += 1;
                    OUT_OF_VIEW
                }
                Verdict::Occluded => {
                    c.occluded += 1;
                    OCCLUDED
                }
                Verdict::Compared {
                    hidden,
                    outside,
                    off_bilinear,
                } => {
                    c.compared += 1;
                    c.hidden_compared += u64::from(hidden);
                    c.bilinear += u64::from(off_bilinear);
                    if outside {
                        c.residual += 1;
                        RESIDUAL
                    } else {
                        COMPARED
                    }
                }
            };
            if let Some(classes) = classes.as_deref_mut() {
                classes[i - rows.start * w] = class;
            }
        }
    }
    c
}

/// The frames of one distance decade.
#[derive(Clone, Copy, Debug, Default)]
struct Decade {
    frames: u32,
    raw_over: u32,
    raw_peak: f64,
    depth_buffer_over: u32,
    depth_buffer_peak: f64,
    residual_over: u32,
    residual_peak: f64,
    disoccluded_peak: f64,
}

/// The frame with the largest share of one kind of change; the earliest on a tie.
#[derive(Clone, Copy, Debug)]
struct Worst {
    frame: u32,
    distance: f64,
    share: f64,
}
impl Worst {
    fn update(worst: &mut Option<Self>, frame: u32, distance: f64, share: f64) {
        if worst.is_none_or(|w| share > w.share) {
            *worst = Some(Self {
                frame,
                distance,
                share,
            });
        }
    }
    fn share(worst: Option<Self>) -> f64 {
        worst.map_or(0.0, |w| w.share)
    }
    fn json(self) -> Json {
        Json::object()
            .with("frame", self.frame)
            .with("distance_m", self.distance)
            .with("share", self.share)
    }
}

/// U19's three values per frame: the raw change over all pixels, and the residual over the
/// pixels visible in both frames with the depth buffer alone and with scene depth (gated).
#[derive(Debug, Default)]
struct ZoomStats {
    frames: u32,
    raw_over: u32,
    raw_worst: Option<Worst>,
    depth_buffer_over: u32,
    depth_buffer_worst: Option<Worst>,
    residual_over: u32,
    residual_worst: Option<Worst>,
    bilinear_over: u32,
    disoccluded_peak: f64,
    disoccluded_sum: f64,
    out_of_view_peak: f64,
    occluded_peak: f64,
    visible_min: Option<f64>,
    hidden_compared: u64,
    by_content: u64,
    by_limb: u64,
    vacated_peak: f64,
    decades: [Decade; 22],
    listed: Vec<Json>,
}
impl ZoomStats {
    /// Adds one frame. True when its (gated) residual is over the limit.
    fn push(&mut self, frame: u32, distance: f64, c: &Change) -> bool {
        let pixels = c.pixels.max(1) as f64;
        let compared = c.compared.max(1) as f64;
        let raw = c.raw as f64 / pixels;
        let depth_buffer = c.depth_buffer_residual as f64 / c.depth_buffer_compared.max(1) as f64;
        let residual = c.residual as f64 / compared;
        let bilinear = c.bilinear as f64 / compared;
        let out_of_view = c.out_of_view as f64 / pixels;
        let occluded = c.occluded as f64 / pixels;
        let disoccluded = out_of_view + occluded;
        self.vacated_peak = self.vacated_peak.max(c.vacated as f64 / pixels);
        self.frames += 1;
        self.raw_over += u32::from(raw > PIXEL_SHARE);
        Worst::update(&mut self.raw_worst, frame, distance, raw);
        self.depth_buffer_over += u32::from(depth_buffer > PIXEL_SHARE);
        Worst::update(&mut self.depth_buffer_worst, frame, distance, depth_buffer);
        self.residual_over += u32::from(residual > PIXEL_SHARE);
        Worst::update(&mut self.residual_worst, frame, distance, residual);
        self.bilinear_over += u32::from(bilinear > PIXEL_SHARE);
        self.disoccluded_peak = self.disoccluded_peak.max(disoccluded);
        self.disoccluded_sum += disoccluded;
        self.out_of_view_peak = self.out_of_view_peak.max(out_of_view);
        self.occluded_peak = self.occluded_peak.max(occluded);
        let visible = c.compared as f64 / pixels;
        self.visible_min = Some(self.visible_min.map_or(visible, |v| v.min(visible)));
        self.hidden_compared += c.hidden_compared;
        self.by_content += c.by_content;
        self.by_limb += c.by_limb;
        let decade = &mut self.decades[(distance / 2.).log10().floor().clamp(0., 21.) as usize];
        decade.frames += 1;
        decade.raw_over += u32::from(raw > PIXEL_SHARE);
        decade.raw_peak = decade.raw_peak.max(raw);
        decade.depth_buffer_over += u32::from(depth_buffer > PIXEL_SHARE);
        decade.depth_buffer_peak = decade.depth_buffer_peak.max(depth_buffer);
        decade.residual_over += u32::from(residual > PIXEL_SHARE);
        decade.residual_peak = decade.residual_peak.max(residual);
        decade.disoccluded_peak = decade.disoccluded_peak.max(disoccluded);
        let over = residual > PIXEL_SHARE;
        if over && self.listed.len() < LISTED_FRAMES {
            self.listed.push(
                Json::object()
                    .with("frame", frame)
                    .with("distance_m", distance)
                    .with("residual_share", residual)
                    .with("raw_share", raw)
                    .with("depth_buffer_residual_share", depth_buffer)
                    .with("bilinear_share", bilinear)
                    .with("out_of_view_share", out_of_view)
                    .with("occluded_share", occluded),
            );
        }
        over
    }
    fn json(&self) -> Json {
        let n = f64::from(self.frames.max(1));
        Json::object()
            .with(
                "method",
                "consecutive frames; raw (reported): any RGB channel changes by more than 48 \
                 codes at the same pixel, over all pixels; residual (gated, L20, L27): each \
                 pixel reprojected into the previous frame with the displayed cameras and its \
                 scene depth, geometry at rest in the render frame at its depth-buffer depth; a \
                 pixel without geometry at infinity in the system frame, else at the distance \
                 of what the frame draws there without depth (map lines, markers and labels, \
                 sun, catalogue stars) or of the nearest geometry within 24 px (limb glow); \
                 compared on the pixels visible in both frames, a channel more than 48 codes \
                 outside the range of the previous frame's pixels around the reprojected \
                 position; depth_buffer_residual (reported, L27): the same with every pixel \
                 without geometry at infinity; disoccluded: outside the previous view, behind \
                 nearer geometry that has moved away, or background where the previous frame \
                 drew such depth-less content that has moved away (vacated), counted \
                 separately",
            )
            .with("frames", self.frames)
            .with("over_limit_share", f64::from(self.raw_over) / n)
            .with("max_changed_share", Worst::share(self.raw_worst))
            .with(
                "depth_buffer_residual_over_limit_share",
                f64::from(self.depth_buffer_over) / n,
            )
            .with(
                "depth_buffer_residual_max_share",
                Worst::share(self.depth_buffer_worst),
            )
            .with(
                "residual_over_limit_share",
                f64::from(self.residual_over) / n,
            )
            .with("residual_max_share", Worst::share(self.residual_worst))
            .with(
                "worst_frames",
                Json::object()
                    .with("raw", self.raw_worst.map(Worst::json))
                    .with(
                        "depth_buffer_residual",
                        self.depth_buffer_worst.map(Worst::json),
                    )
                    .with("residual", self.residual_worst.map(Worst::json)),
            )
            .with(
                "bilinear_residual_over_limit_share",
                f64::from(self.bilinear_over) / n,
            )
            .with("disoccluded_share_max", self.disoccluded_peak)
            .with("disoccluded_share_mean", self.disoccluded_sum / n)
            .with("out_of_view_share_max", self.out_of_view_peak)
            .with("occluded_share_max", self.occluded_peak)
            .with("vacated_share_max", self.vacated_peak)
            .with("visible_share_min", self.visible_min)
            .with("hidden_but_compared_pixels", self.hidden_compared)
            .with("explained_at_content_depth_pixels", self.by_content)
            .with("explained_at_limb_depth_pixels", self.by_limb)
            .with("residual_frames_over_limit", self.listed.clone())
            .with(
                "distance_bins",
                self.decades
                    .iter()
                    .enumerate()
                    .map(|(i, d)| {
                        Json::object()
                            .with("from_m", 2. * 10f64.powi(i as i32))
                            .with("frames", d.frames)
                            .with("over_limit", d.raw_over)
                            .with("max_changed_share", d.raw_peak)
                            .with("depth_buffer_residual_over_limit", d.depth_buffer_over)
                            .with("depth_buffer_residual_max_share", d.depth_buffer_peak)
                            .with("residual_over_limit", d.residual_over)
                            .with("residual_max_share", d.residual_peak)
                            .with("disoccluded_max_share", d.disoccluded_peak)
                    })
                    .collect::<Vec<_>>(),
            )
    }
}

fn write_classes(
    dir: &std::path::Path,
    frame: u32,
    image: &RgbaImage,
    classes: &[u8],
) -> Result<(), Failure> {
    let mut pixels = image.pixels.clone();
    for (p, class) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(classes) {
        let grey = ((u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2])) / 3) as u8;
        *p = match *class {
            RESIDUAL => [255, 0, 255, 255],
            OUT_OF_VIEW => [0, 0, 128 + grey / 2, 255],
            OCCLUDED => [0, 128 + grey / 2, 128 + grey / 2, 255],
            _ => [grey / 2, grey / 2, grey / 2, 255],
        };
    }
    std::fs::create_dir_all(dir).map_err(failure)?;
    let bytes = crate::image::encode_rgba(image.width, image.height, &pixels).map_err(failure)?;
    crate::write_file(&dir.join(format!("zoom-{frame:04}.png")), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (96, 64);
    const FOCAL: f64 = 55.4;

    #[test]
    fn scaled_map_panels_and_leaders_stamp_the_anchor_depth() {
        use crate::universe::{MapState, camera::look, maps::LabelLayout, tests::home};
        use cp_render::overlay::Overlay;
        let (sys, home) = home();
        let frames = sys.frames_at(cp_universe::SimTime::ZERO);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            orientation: look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let mut state = MapState::open(eye);
        state.distance_m = 2e12;
        for (size, scale) in [((1280, 720), 1), ((1920, 1080), 2), ((2560, 1440), 2)] {
            let view = MapView {
                sys: &sys,
                frames: &frames,
                camera: state.camera(eye, &sys, &frames),
                size,
            };
            let mut layout = LabelLayout::default();
            layout.update(&view, &state, 1. / 60.);
            let label = &layout.drawn()[0];
            assert_eq!(label.anchor, DVec3::ZERO);
            let mut stamp = Stamp {
                z: vec![f32::INFINITY; (size.0 * size.1) as usize],
                size: (size.0 as usize, size.1 as usize),
                focal: 0.5 * f64::from(size.1) / (view.camera.fov_y * 0.5).tan(),
            };
            let camera = view.camera;
            let frame = sys.ref_frame(camera.frame, &frames);
            let point = frame.point_to_body(label.anchor) - camera.position;
            let (_, z) = stamp
                .project(camera.orientation.conjugate() * point)
                .unwrap();
            stamp.label(label, z);
            let depth = |x: i32, y: i32| stamp.z[y as usize * stamp.size.0 + x as usize];
            let text = Overlay::measure(&label.text, scale);
            let right = label.x + (text.width + 4 * scale) as i32;
            let bottom = label.y + (text.height + 4 * scale) as i32;
            assert_eq!(depth(label.x - 1, label.y - 1), z as f32);
            assert_eq!(depth(right, bottom), z as f32);
            assert!(depth(right + 1, bottom + 1).is_infinite());
            let leader = label.leader_pixels();
            assert!(!leader.is_empty());
            assert!(leader.iter().all(|&(x, y)| depth(x, y) == z as f32));
        }
    }

    /// A rectangle facing the camera at height `z` with a procedural texture.
    struct Plane {
        z: f64,
        min: DVec2,
        max: DVec2,
        colour: fn(DVec2) -> [u8; 3],
    }

    /// Renders planes for an unrotated camera at `eye` looking along −Z; `sky` colours the
    /// directions that hit no plane.
    fn render(eye: DVec3, planes: &[Plane], sky: fn(DVec3) -> [u8; 3]) -> (Vec<u8>, Vec<f32>) {
        let (w, h) = (SIZE.0 as usize, SIZE.1 as usize);
        let mut rgba = Vec::with_capacity(4 * w * h);
        let mut depth = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let ray = DVec3::new(
                    (x as f64 + 0.5 - 0.5 * w as f64) / FOCAL,
                    (0.5 * h as f64 - y as f64 - 0.5) / FOCAL,
                    -1.0,
                );
                let hit = planes
                    .iter()
                    .filter(|plane| eye.z > plane.z)
                    .filter_map(|plane| {
                        let along = eye.z - plane.z;
                        let p = DVec2::new(eye.x + ray.x * along, eye.y + ray.y * along);
                        (p.cmpge(plane.min).all() && p.cmplt(plane.max).all())
                            .then(|| (along, (plane.colour)(p)))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let (d, rgb) = match hit {
                    Some((along, rgb)) => (Z_NEAR / along as f32, rgb),
                    None => (0.0, sky(ray.normalize())),
                };
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                depth.push(d);
            }
        }
        (rgba, depth)
    }

    fn raster<'a>(frame: &'a (Vec<u8>, Vec<f32>)) -> Raster<'a> {
        Raster {
            rgba: &frame.0,
            depth: &frame.1,
            jitter: [0.0; 2],
        }
    }

    /// Unrotated cameras: frame n at `now`, frame n − 1 at `before`.
    fn moved(before: DVec3, now: DVec3) -> Motion {
        Motion {
            rotation: DMat3::IDENTITY,
            translation: now - before,
            sky: DMat3::IDENTITY,
        }
    }

    fn checker(p: DVec2) -> [u8; 3] {
        if ((p.x / 0.7).floor() + (p.y / 0.7).floor()).rem_euclid(2.0) < 1.0 {
            [30, 40, 50]
        } else {
            [220, 210, 200]
        }
    }

    fn grey(_: DVec2) -> [u8; 3] {
        [90, 90, 90]
    }

    fn black(_: DVec3) -> [u8; 3] {
        [0, 0, 0]
    }

    fn ground() -> Plane {
        Plane {
            z: 0.0,
            min: DVec2::splat(-1e3),
            max: DVec2::splat(1e3),
            colour: checker,
        }
    }

    #[test]
    fn a_dolly_over_stable_detail_changes_raw_pixels_but_leaves_no_residual() {
        // L20: the zoom route's step of 10^(21/1800) over a fixed textured plane.
        let before = DVec3::new(0.3, 0.2, 10.0);
        let now = DVec3::new(0.3, 0.2, 10.0 * 10f64.powf(21.0 / 1800.0));
        let a = render(before, &[ground()], black);
        let b = render(now, &[ground()], black);
        let c = compare(
            &raster(&a),
            &raster(&b),
            &moved(before, now),
            SIZE,
            FOCAL,
            None,
            None,
        );
        assert_eq!(c.pixels, 96 * 64);
        assert!(c.raw as f64 > 0.05 * c.pixels as f64, "{c:?}");
        // Backing away shows new ground in a ring about 1.3 px wide along the edges.
        assert!((200..=400).contains(&c.out_of_view), "{c:?}");
        assert_eq!(c.occluded, 0, "{c:?}");
        assert!(c.residual as f64 <= 0.002 * c.compared as f64, "{c:?}");
        // Comparing with the bilinear value instead flags the edges of the sharp texture.
        assert!(c.bilinear as f64 > 0.05 * c.compared as f64, "{c:?}");
    }

    #[test]
    fn a_pop_in_place_counts_as_residual() {
        let eye = DVec3::new(0.0, 0.0, 10.0);
        let a = render(eye, &[ground()], black);
        let mut b = a.clone();
        let mut changed = 0;
        for (i, p) in b.0.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 96, i / 96);
            if (20..40).contains(&x) && (10..30).contains(&y) {
                *p = [p[0].wrapping_add(128), p[1], p[2], 255];
                changed += 1;
            }
        }
        let c = compare(
            &raster(&a),
            &raster(&b),
            &moved(eye, eye),
            SIZE,
            FOCAL,
            None,
            None,
        );
        assert_eq!(
            (c.raw, c.residual, c.compared),
            (changed, changed, c.pixels)
        );
    }

    #[test]
    fn revealed_background_is_a_disocclusion_and_a_vanished_occluder_is_not() {
        let near = || Plane {
            z: 6.0,
            min: DVec2::new(-0.5, -0.5),
            max: DVec2::new(0.5, 0.5),
            colour: grey,
        };
        // The camera slides sideways: the occluder (4 m away) moves 8.3 px, the ground behind
        // it (10 m) 3.3 px, so a strip of ground about 5 px wide appears beside the occluder.
        let before = DVec3::new(0.0, 0.0, 10.0);
        let now = DVec3::new(0.6, 0.0, 10.0);
        let a = render(before, &[ground(), near()], black);
        let b = render(now, &[ground(), near()], black);
        let mut classes = vec![COMPARED; 96 * 64];
        let c = compare(
            &raster(&a),
            &raster(&b),
            &moved(before, now),
            SIZE,
            FOCAL,
            None,
            Some(&mut classes),
        );
        assert!((40..=90).contains(&c.occluded), "{c:?}");
        assert_eq!(c.hidden_compared, 0, "{c:?}");
        assert_eq!(
            classes.iter().filter(|&&k| k == OCCLUDED).count() as u64,
            c.occluded
        );
        assert_eq!(
            classes.iter().filter(|&&k| k == RESIDUAL).count() as u64,
            c.residual
        );
        // Only the edge of the strip, where the previous pixels mix occluder and ground.
        assert!(c.residual <= 14, "{c:?}");
        // The occluder disappears without moving: every pixel it covered is compared.
        let gone = render(before, &[ground()], black);
        let c = compare(
            &raster(&a),
            &raster(&gone),
            &moved(before, before),
            SIZE,
            FOCAL,
            None,
            None,
        );
        assert_eq!(c.occluded, 0, "{c:?}");
        assert!(c.hidden_compared > 150 && c.residual > 150, "{c:?}");
        assert_eq!(c.compared, c.pixels);
        // Nor is one that vanishes while the camera moves: it is not drawn where it went.
        let gone = render(now, &[ground()], black);
        let c = compare(
            &raster(&a),
            &raster(&gone),
            &moved(before, now),
            SIZE,
            FOCAL,
            None,
            None,
        );
        assert!(c.occluded <= 14 && c.residual > 150, "{c:?}");
    }

    #[test]
    fn content_without_depth_moves_at_its_distance_and_vacates_the_background() {
        // A map marker 6 m away, drawn without depth; the camera slides 0.6 m sideways, so it
        // moves 5.5 px across a sky at infinity that does not move.
        let marker = || Plane {
            z: 4.0,
            min: DVec2::new(-0.6, -0.6),
            max: DVec2::new(0.6, 0.6),
            colour: grey,
        };
        let flat = |eye: DVec3| {
            let (rgba, depth) = render(eye, &[marker()], black);
            let content = depth
                .iter()
                .map(|&d| if d > 0.0 { Z_NEAR / d } else { f32::INFINITY })
                .collect();
            let limb = vec![f32::INFINITY; depth.len()];
            ((rgba, vec![0.0; depth.len()]), Candidates { content, limb })
        };
        let before = DVec3::new(0.0, 0.0, 10.0);
        let now = DVec3::new(0.6, 0.0, 10.0);
        let (a, at_a) = flat(before);
        let (b, at_b) = flat(now);
        let motion = moved(before, now);
        let plain = compare(&raster(&a), &raster(&b), &motion, SIZE, FOCAL, None, None);
        assert!(plain.residual > 100, "{plain:?}");
        let c = compare(
            &raster(&a),
            &raster(&b),
            &motion,
            SIZE,
            FOCAL,
            Some((&at_a, &at_b)),
            None,
        );
        assert!(c.by_content > 50 && c.vacated > 50, "{c:?}");
        assert!(c.residual <= 4, "{c:?}");
        // The depth buffer alone (L27) keeps every pixel without geometry at infinity: the
        // counts of the comparison without candidates, reported next to the gated ones.
        for d in [plain, c] {
            assert_eq!(
                (d.depth_buffer_compared, d.depth_buffer_residual),
                (plain.compared, plain.residual),
                "{d:?}"
            );
        }
        // Content that vanishes in place stays a residual.
        let gone = render(before, &[], black);
        let nothing = Candidates {
            content: vec![f32::INFINITY; 96 * 64],
            limb: vec![f32::INFINITY; 96 * 64],
        };
        let c = compare(
            &raster(&a),
            &raster(&gone),
            &moved(before, before),
            SIZE,
            FOCAL,
            Some((&at_a, &nothing)),
            None,
        );
        assert!(c.residual > 100 && c.vacated == 0, "{c:?}");
        // And so does content that vanishes while the camera moves.
        let gone = render(now, &[], black);
        let c = compare(
            &raster(&a),
            &raster(&gone),
            &motion,
            SIZE,
            FOCAL,
            Some((&at_a, &nothing)),
            None,
        );
        assert!(c.residual > 100 && c.vacated == 0, "{c:?}");
    }

    #[test]
    fn content_entering_the_view_is_out_of_view_and_the_sky_turns_without_residual() {
        fn bands(d: DVec3) -> [u8; 3] {
            if (d.x / d.z * 7.0).floor().rem_euclid(2.0) < 1.0 {
                [10, 10, 10]
            } else {
                [200, 200, 200]
            }
        }
        let eye = DVec3::ZERO;
        let a = render(eye, &[], bands);
        // Turn the camera by about four pixels to the right: render the turned frame by
        // shifting the band function, with the matching rotation.
        let angle = 4.0 / FOCAL;
        let turn = DMat3::from_rotation_y(-angle);
        let b: (Vec<u8>, Vec<f32>) = {
            let (w, h) = (96usize, 64usize);
            let mut rgba = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let ray = DVec3::new(
                        (x as f64 + 0.5 - 48.0) / FOCAL,
                        (32.0 - y as f64 - 0.5) / FOCAL,
                        -1.0,
                    );
                    let rgb = bands((turn * ray).normalize());
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
            }
            (rgba, vec![0.0; w * h])
        };
        let motion = Motion {
            rotation: turn,
            translation: DVec3::ZERO,
            sky: turn,
        };
        let c = compare(&raster(&a), &raster(&b), &motion, SIZE, FOCAL, None, None);
        assert!(c.raw > 100, "{c:?}");
        // Seven columns on the right (448 pixels, magnified by the perspective) and about 100
        // pixels at the top and bottom on the left, where the turned view is taller.
        assert!((500..=600).contains(&c.out_of_view), "{c:?}");
        assert!(c.residual <= 2, "{c:?}");
    }

    #[test]
    fn the_report_keeps_the_raw_depth_buffer_and_gated_values_apart() {
        // 1,000 pixels per frame, every one visible in both frames with either depth.
        let frame = |raw, depth_buffer, residual| Change {
            pixels: 1000,
            raw,
            compared: 1000,
            residual,
            depth_buffer_compared: 1000,
            depth_buffer_residual: depth_buffer,
            ..Change::default()
        };
        let mut stats = ZoomStats::default();
        // Over 1 %: the raw change only; raw and depth buffer; depth buffer and the gate; none.
        assert!(!stats.push(0, 5.0, &frame(250, 5, 3)));
        assert!(!stats.push(1, 50.0, &frame(30, 40, 2)));
        assert!(stats.push(2, 5e7, &frame(5, 60, 11)));
        assert!(!stats.push(3, 5e17, &frame(0, 0, 0)));
        let j = stats.json();
        let value = |path: &str| j.at(path).and_then(Json::as_f64);
        assert_eq!(value("over_limit_share"), Some(0.5));
        assert_eq!(value("depth_buffer_residual_over_limit_share"), Some(0.5));
        assert_eq!(value("residual_over_limit_share"), Some(0.25));
        assert_eq!(value("max_changed_share"), Some(0.25));
        assert_eq!(value("depth_buffer_residual_max_share"), Some(0.06));
        assert_eq!(value("residual_max_share"), Some(0.011));
        assert_eq!(value("worst_frames.raw.frame"), Some(0.0));
        assert_eq!(value("worst_frames.depth_buffer_residual.frame"), Some(2.0));
        assert_eq!(value("worst_frames.residual.distance_m"), Some(5e7));
        // Only the gated residual lists its frames over the limit.
        assert_eq!(
            j.at("residual_frames_over_limit")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(1)
        );
        assert_eq!(
            value("residual_frames_over_limit.0.depth_buffer_residual_share"),
            Some(0.06)
        );
        // Decades from 2 m, 20 m, 200 m, ...
        for (bin, over) in [(0, 0.0), (1, 1.0), (7, 1.0), (17, 0.0)] {
            assert_eq!(
                value(&format!(
                    "distance_bins.{bin}.depth_buffer_residual_over_limit"
                )),
                Some(over)
            );
        }
    }
}
