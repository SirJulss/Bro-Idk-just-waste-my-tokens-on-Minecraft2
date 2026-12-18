//! C18. Measure the live map annotations and projected paths at the captured pose.
use super::*;
use crate::universe::{MapFocus, MapState, RouteSample, ViewMode};
use cp_core::frames::GalaxyPos;
use cp_universe::{PARSEC, galaxy::VOLUME_HALF_EXTENT_PC};
use std::collections::BTreeSet;

struct Viewport {
    camera: UniverseCamera,
    half: DVec2,
    focal: f64,
}
impl Viewport {
    fn new(camera: UniverseCamera, width: u32, height: u32) -> Self {
        let half = DVec2::new(width.into(), height.into()) * 0.5;
        let focal = half.y / det::tan(camera.fov_y * 0.5);
        Self {
            camera,
            half,
            focal,
        }
    }
    fn project(&self, point: DVec3) -> Option<DVec2> {
        let local = self.camera.orientation.conjugate() * (point - self.camera.position);
        (local.z < 0.).then(|| self.half + DVec2::new(local.x, -local.y) * (-self.focal / local.z))
    }
    fn contains(&self, at: DVec2) -> bool {
        at.min_element() >= 0. && (self.half * 2. - at).min_element() > 0.
    }
}

fn parse_name(text: &str) -> Option<&str> {
    let (name, pc) = text.strip_suffix(" pc")?.rsplit_once(' ')?;
    let pc = pc.parse::<f64>().ok()?;
    let name = name.trim();
    (!name.is_empty() && pc.is_finite() && pc > 0.).then_some(name)
}

fn labels(scene: &UniverseScene, image: &RgbaImage) -> Json {
    let mut names = BTreeSet::new();
    let mut rows = Vec::new();
    for label in scene.map_labels() {
        let (w, h) = label.size();
        let inside = label.x >= 0
            && label.y >= 0
            && label.x + w <= image.width as i32
            && label.y + h <= image.height as i32;
        if inside
            && label.alpha > 0.
            && label.leader.is_some()
            && let Some(name) = parse_name(&label.text)
        {
            names.insert(name);
        }
        rows.push(
            Json::object()
                .with("text", label.text.clone())
                .with("alpha", label.alpha)
                .with("x", label.x)
                .with("y", label.y)
                .with("width", w)
                .with("height", h)
                .with("inside_frame", inside)
                .with("leader", label.leader.is_some()),
        );
    }
    Json::object()
        .with("drawn_labels", rows)
        .with("unique_named_distance_labels", names.len())
}

fn orbit(
    scene: &UniverseScene,
    pose: &RouteSample,
    map: &MapState,
    view: &Viewport,
) -> Option<Json> {
    let sys = scene.system();
    let moon = sys.find("cubeplanet:kiesel")?;
    let orbit = scene.world.orbit_paths.get(moon.index())?;
    if orbit.is_empty() {
        return None;
    }
    let frames = sys.frames_at(pose.time);
    let home = frames[scene.world.home.index()].position;
    let visible = orbit
        .iter()
        .filter(|&&v| view.project(home + v).is_some_and(|p| view.contains(p)))
        .count();
    let overlay = map.overlay(
        sys,
        &scene.world.orbit_paths,
        &frames,
        view.camera,
        (view.half.y * 2.) as u32,
        &[],
    );
    let submitted = overlay.lines.iter().any(|line| {
        line.points.len() == orbit.len()
            && line
                .points
                .iter()
                .zip(orbit)
                .all(|(&point, &v)| point == home + v - view.camera.position)
    });
    Some(Json::object()
        .with("method","Reconstructed moon polyline and projected vertices. Occlusion is judged from the image.")
        .with("vertices",orbit.len())
        .with("vertices_inside_frame",visible)
        .with("in_reconstructed_overlay",submitted)
        .with("whole_path_in_frame",submitted && visible==orbit.len()))
}

fn galaxy(scene: &UniverseScene, view: &Viewport, disk: bool) -> Option<Json> {
    let place = scene.system().placement()?;
    let centre = place.from_galaxy(&GalaxyPos::default());
    let core = view.project(centre);
    let pole = place.direction_from_galaxy(DVec3::Y);
    let orientation = view.camera.orientation;
    let latitude =
        det::asin(det::clamp(pole.dot(orientation * DVec3::NEG_Z), -1., 1.)).to_degrees();
    let mut report = Json::object()
        .with(
            "core_px",
            core.map(|p| p.to_array().map(Json::from).to_vec()),
        )
        .with("core_in_frame", core.is_some_and(|p| view.contains(p)))
        .with("axis_latitude_deg", latitude);
    if disk {
        let radius = VOLUME_HALF_EXTENT_PC[0] * PARSEC;
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut inside = 0;
        for i in 0..720 {
            let (s, c) = det::sin_cos(f64::from(i) * std::f64::consts::TAU / 720.);
            let p =
                view.project(centre + place.direction_from_galaxy(DVec3::new(c, 0., s)) * radius)?;
            if view.contains(p) {
                inside += 1;
                left = det::min(left, p.x);
                right = det::max(right, p.x);
            }
        }
        let span = (inside > 0).then(|| (right - left) / (2. * view.half.x));
        report=report
            .with("method","Projected in-frame extent of 720 points on the galactic midplane rim. This measures framing only.")
            .with("disk_radius_pc",VOLUME_HALF_EXTENT_PC[0])
            .with("rim_points_in_frame",inside)
            .with("projected_width_fraction",span)
            .with("at_least_60_percent",span.map(|w|w>=0.6))
            .with("inclination_25_to_60_deg",(25.0..=60.).contains(&latitude.abs()));
    } else {
        let forward = (centre - view.camera.position).normalize();
        let tangent = orientation.conjugate() * pole.cross(forward);
        let angle = det::atan2(tangent.y.abs(), tangent.x.abs()).to_degrees();
        report = report.with("projected_band_angle_deg", angle);
    }
    Some(report)
}

pub(in crate::universe) fn framing(
    scene: &UniverseScene,
    pose: &RouteSample,
    image: &RgbaImage,
) -> Json {
    let view = Viewport::new(scene.displayed_camera(), image.width, image.height);
    let info = Json::object().with("condition", "C18");
    match &pose.view {
        ViewMode::Eye => info.with("galactic_band", galaxy(scene, &view, false)),
        ViewMode::Map(map) => {
            let annotations = labels(scene, image);
            let info = info.with("map_labels", annotations);
            match map.focus {
                MapFocus::Body(_) => info.with("orbit", orbit(scene, pose, map, &view)),
                MapFocus::Galaxy => info.with("galaxy", galaxy(scene, &view, true)),
                _ => info,
            }
        }
        _ => Json::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_eyepiece_framing_distinguishes_screen_bounds_and_distance_labels() {
        let c = UniverseCamera {
            frame: cp_universe::RefFrame::System,
            position: DVec3::ZERO,
            orientation: cp_core::math::DQuat::IDENTITY,
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_2,
        };
        let viewport = Viewport::new(c, 200, 100);
        assert!(viewport.contains(viewport.project(DVec3::NEG_Z).unwrap()));
        assert!(!viewport.contains(viewport.project(DVec3::new(0., 2., -1.)).unwrap()));
        assert!(viewport.project(DVec3::Z).is_none());
        assert_eq!(parse_name("A Name  1.25 pc"), Some("A Name"));
        assert_eq!(parse_name("3 pc"), None);
        assert_eq!(parse_name("A Name -1.0 pc"), None);
        assert_eq!(parse_name("A Name NaN pc"), None);
        assert_eq!(parse_name("You are here"), None);
    }
}
