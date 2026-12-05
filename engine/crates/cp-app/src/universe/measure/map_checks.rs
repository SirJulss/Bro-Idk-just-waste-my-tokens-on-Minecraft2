//! Compare the map's submitted camera-relative primitives with independent ephemeris projections.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    json::Json,
    universe::{RouteSample, UniverseFrameReport, ViewMode, light, maps::MapView},
};
use cp_core::math::{DVec2, DVec3};
use cp_universe::{PARSEC, RefFrame, SoiTable};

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
    let map = view.overlays(
        m,
        &world.orbit_paths,
        &SoiTable::new(sys),
        r.scene,
        pose.camera,
        pose.time.tick,
    );
    let mut labels = cp_render::overlay::Overlay::default();
    view.labels(m, &mut labels);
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
