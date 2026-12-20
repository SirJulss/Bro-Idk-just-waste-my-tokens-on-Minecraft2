//! E5 map annotations. Catalogue IDs and body positions remain authoritative.
use super::*;
use cp_core::ids::SystemId;

/// Keep all astrometric centres. When a moon and its parent resolve to a
/// single point, let the parent own that point until the moon separates.
pub(in crate::universe) fn separate_moons(view: &MapView, map: &mut MapFrame) {
    for moon in view.sys.ids() {
        let Some(parent) = view.sys.body(moon).parent else {
            continue;
        };
        if parent == view.sys.root() {
            continue;
        }
        let c = view.frames[moon.index()].position;
        let p = view.frames[parent.index()].position;
        let (Some(a), Some(b)) = (view.project(c), view.project(p)) else {
            continue;
        };
        let Some(main) = map.markers.iter().find(|m| m.centre == view.relative(p)) else {
            continue;
        };
        let radius = main.radius_px;
        if let Some(marker) = map
            .markers
            .iter_mut()
            .find(|m| m.centre == view.relative(c))
        {
            let min_distance = f64::from(radius + marker.radius_px) + 1.;
            let separation = a.distance(b);
            marker.rgba[3] *=
                crate::universe::smooth(min_distance, min_distance + 3., separation) as f32;
        }
    }
}

// Local chart names, assigned to the nearest visible neighbours in the
// home catalogue. The simulation always identifies systems by SystemId.
const NAMES: [&str; 40] = [
    "Alder", "Haven", "Quartz", "Rowan", "Swift", "Beacon", "Kestrel", "Frost", "Aspen", "Violet",
    "Silver", "Willow", "Amber", "Dawn", "Sable", "Garnet", "Jade", "Thorn", "Laurel", "Reed",
    "Cedar", "Iris", "Elm", "Raven", "Flint", "Briar", "Clove", "Opal", "Lark", "Birch", "Juniper",
    "Yew", "Indigo", "Ember", "Hazel", "Orchid", "Holly", "Oak", "Dove", "Heron",
];

#[derive(Debug, PartialEq)]
struct Neighbour {
    id: SystemId,
    anchor: DVec3,
    magnitude: f64,
    title: String,
}

pub(in crate::universe) struct GuideBook {
    stars: Vec<Neighbour>,
}

impl GuideBook {
    pub(in crate::universe) fn new(sys: &SystemDef, sky: &[SkyStar]) -> Self {
        let Some(place) = sys.placement() else {
            return Self { stars: Vec::new() };
        };
        let mut candidates: Vec<_> = sky
            .iter()
            .filter(|s| s.distance > 0. && s.distance <= 18. * PARSEC && s.magnitude <= 9.)
            .collect();
        candidates.sort_unstable_by(|a, b| a.distance.total_cmp(&b.distance).then(a.id.cmp(&b.id)));
        let stars = candidates
            .into_iter()
            .zip(NAMES)
            .map(|(s, name)| Neighbour {
                id: s.id,
                anchor: place.direction_from_galaxy(s.direction) * s.distance,
                magnitude: s.magnitude,
                title: format!("{name}  {:.2} pc", s.distance / PARSEC),
            })
            .collect();
        Self { stars }
    }

    pub(in crate::universe) fn name(&self, id: SystemId) -> Option<&'static str> {
        self.stars.iter().position(|s| s.id == id).map(|i| NAMES[i])
    }

    pub(in crate::universe) fn append(
        &self,
        layout: &mut LabelLayout,
        view: &MapView,
        state: &MapState,
        eye: UniverseCamera,
    ) {
        let d = state.distance_m;
        if (2. * PARSEC..=30. * PARSEC).contains(&d) {
            let mut shown = 0;
            let limit = 6.5 + 2.5 * (1. + d / PARSEC).log10();
            let alpha = crate::universe::smooth(2., 5., d / PARSEC)
                * (1. - crate::universe::smooth(20., 30., d / PARSEC));
            let mut anchors = Vec::<DVec2>::with_capacity(8);
            for star in &self.stars {
                let Some(p) = view.project(star.anchor) else {
                    continue;
                };
                if star.magnitude > limit || anchors.iter().any(|q| q.distance(p) < 46.) {
                    continue;
                }
                if append_label(layout, view, state, star.anchor, &star.title, alpha as f32) {
                    anchors.push(p);
                    shown += 1;
                    if shown == 8 {
                        break;
                    }
                }
            }
        } else if (50_000.0..=1.0e12).contains(&d) {
            let player = eye
                .in_frame(RefFrame::System, view.sys, view.frames)
                .position;
            append_label(layout, view, state, player, "You are here", 1.);
            if d <= 1.4e6
                && let Some(id) = view.sys.find("cubeplanet:kiesel")
                && let Some(orbit) = view.sys.orbit(id)
                && let Some(parent) = view.sys.body(id).parent
            {
                // Point to the actual sampled conic, avoiding the moon's own marker.
                for step in [64, 192, 128, 0, 32, 96, 160, 224] {
                    let offset = orbit
                        .state(orbit.period() * f64::from(step) / 256.)
                        .position;
                    let point = view.frames[parent.index()].position + offset;
                    if append_label(layout, view, state, point, "Pebble orbit", 1.) {
                        break;
                    }
                }
            }
        }
    }
}

fn append_label(
    labels: &mut LabelLayout,
    view: &MapView,
    state: &MapState,
    anchor: DVec3,
    text: &str,
    alpha: f32,
) -> bool {
    let Some(p) = view.project(anchor) else {
        return false;
    };
    let scale = view.label_scale();
    let (w, h) = panel_size(text, scale);
    let bar = view.scale_layout(state);
    let pixel = (p.x.round() as i32, p.y.round() as i32);
    for index in BESIDE..CANDIDATES {
        let (x, y, leader) = candidate(index, pixel, (w, h));
        if x < 6
            || y < 6
            || x + w + 6 > view.size.0 as i32
            || y + h + 6 > view.size.1 as i32
            || bar.overlaps(x, y, w, h)
        {
            continue;
        }
        let collides = labels.drawn.iter().any(|l| {
            let (lw, lh) = l.size();
            let overlap =
                x < l.x + lw + 5 && x + w + 5 > l.x && y < l.y + lh + 5 && y + h + 5 > l.y;
            let on_point = view.project(l.anchor).is_some_and(|q| {
                let outside = q.clamp(
                    DVec2::new(f64::from(x), f64::from(y)),
                    DVec2::new(f64::from(x + w), f64::from(y + h)),
                );
                outside.distance_squared(q) < 144.
            });
            overlap || on_point
        });
        if collides {
            continue;
        }
        labels.drawn.push(DrawnLabel {
            anchor,
            candidate: index,
            x,
            y,
            text: text.to_owned(),
            scale,
            leader,
            alpha,
        });
        return true;
    }
    false
}

pub(super) fn player_diamond(overlay: &mut Overlay, label: &DrawnLabel) {
    let color = faded(OverlayColor([255, 193, 85, 255]), label.alpha);
    diamond_strokes(label, |x, y| overlay.rect(x, y, 2, 1, color));
}

/// The depth stamp and overlay use exactly the same two-pixel strokes.
pub(super) fn diamond_strokes(label: &DrawnLabel, mut draw: impl FnMut(i32, i32)) {
    if label.text != "You are here" {
        return;
    }
    let Some([(x, y), _]) = label.leader else {
        return;
    };
    let r = 4 * label.scale as i32;
    for y_offset in -r..=r {
        let dx = r - y_offset.abs();
        draw(x - dx - 1, y + y_offset);
        draw(x + dx, y + y_offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_universe::{ColorLut, HOME_POSITION, HOME_SYSTEM_SEED, SimTime, StarCatalogue};

    #[test]
    fn e5_moon_marker_keeps_the_home_marker_unobstructed_without_moving_either() {
        let (sys, home) = crate::universe::tests::home();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let frames = sys.frames_at(SimTime::ZERO);
        let state = MapState {
            focus: MapFocus::System,
            distance_m: 120_000_000.,
            yaw: 0.,
            pitch: 0.,
        };
        let camera = UniverseCamera {
            frame: RefFrame::System,
            position: DVec3::Z * state.distance_m,
            orientation: crate::universe::camera::look(-DVec3::Z, DVec3::Y),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let view = MapView {
            sys: &sys,
            frames: &frames,
            camera,
            size: (1920, 1080),
        };
        let mut map = state.overlay(
            &sys,
            &crate::universe::map::orbit_paths(&sys),
            &frames,
            camera,
            1080,
            &[],
        );
        let centres = map.markers.iter().map(|m| m.centre).collect::<Vec<_>>();
        let find = |id: cp_core::ids::BodyId| {
            centres
                .iter()
                .position(|&p| p == view.relative(frames[id.index()].position))
                .unwrap()
        };
        let p = find(home);
        let q = find(moon);
        let initial = map.markers[p].rgba;
        separate_moons(&view, &mut map);
        assert_eq!(map.markers[p].rgba, initial);
        assert_eq!(map.markers[q].rgba[3], 0.);
        assert_eq!(
            map.markers.iter().map(|m| m.centre).collect::<Vec<_>>(),
            centres
        );
    }

    #[test]
    fn e5_neighbour_names_are_stable_english_and_visible_at_three_resolutions() {
        let (sys, home) = crate::universe::tests::home();
        let frames = sys.frames_at(SimTime::ZERO);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            orientation: crate::universe::camera::look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let mut sky = StarCatalogue::new(HOME_SYSTEM_SEED).observed_sky(
            &HOME_POSITION,
            17.,
            &ColorLut::new(),
        );
        let book = GuideBook::new(&sys, &sky);
        sky.reverse();
        assert_eq!(book.stars, GuideBook::new(&sys, &sky).stars);
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            let state = MapState {
                focus: MapFocus::System,
                distance_m: 10. * PARSEC,
                yaw: 0.,
                pitch: 0.,
            };
            let camera = state.camera(eye, &sys, &frames);
            let view = MapView {
                sys: &sys,
                frames: &frames,
                camera,
                size,
            };
            let mut labels = LabelLayout::in_game();
            labels.update(&view, &state, 1. / 60.);
            let original = labels.drawn.len();
            book.append(&mut labels, &view, &state, eye);
            let visible = &labels.drawn[original..];
            assert!(
                (5..=10).contains(&visible.len()),
                "{size:?} {}",
                visible.len()
            );
            for (i, l) in visible.iter().enumerate() {
                let (w, h) = l.size();
                assert!(
                    l.x >= 0 && l.x + w <= size.0 as i32 && l.y >= 0 && l.y + h <= size.1 as i32
                );
                assert!(l.text.ends_with(" pc") && l.leader.is_some() && l.text.is_ascii());
                let star = book.stars.iter().find(|s| s.anchor == l.anchor).unwrap();
                assert!(l.text.starts_with(book.name(star.id).unwrap()));
                for prev in &labels.drawn[..original + i] {
                    let (pw, ph) = prev.size();
                    assert!(
                        l.x + w <= prev.x
                            || prev.x + pw <= l.x
                            || l.y + h <= prev.y
                            || prev.y + ph <= l.y
                    );
                }
            }
        }
        let state = MapState {
            focus: MapFocus::Body(home),
            distance_m: 300_000.,
            yaw: 0.,
            pitch: 0.,
        };
        let view = MapView {
            sys: &sys,
            frames: &frames,
            camera: state.camera(eye, &sys, &frames),
            size: (1920, 1080),
        };
        let mut labels = LabelLayout::in_game();
        labels.update(&view, &state, 1. / 60.);
        book.append(&mut labels, &view, &state, eye);
        assert!(labels.drawn.iter().any(|l| l.text == "You are here"));
        let player = labels
            .drawn
            .iter()
            .find(|l| l.text == "You are here")
            .unwrap();
        let [(x, y), _] = player.leader.unwrap();
        let vertices = player.leader_pixels();
        let r = 4 * player.scale as i32;
        for tip in [(x - r - 1, y), (x + r + 1, y), (x, y - r), (x, y + r)] {
            assert!(
                vertices.contains(&tip),
                "missing player marker edge at {tip:?}"
            );
        }
        assert!(labels.drawn.iter().any(|l| l.text == "Pebble orbit"));
    }
}
