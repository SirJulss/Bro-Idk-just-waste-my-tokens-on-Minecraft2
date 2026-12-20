use super::{UniverseCamera, UniverseScene, menu::Menu};
use cp_core::ids::{BodyId, GridId};
use cp_render::{
    frame_graph::FrameTimings,
    overlay::{
        Overlay, OverlayColor,
        font::{GLYPH_ADVANCE, LINE_HEIGHT},
    },
};
use cp_universe::{RefFrame, Scene};

/// English display strings, independent of content hashes, body keys and save data.
pub(super) fn name<'a>(key: &str, fallback: &'a str) -> &'a str {
    match key {
        "cubeplanet:home" => "Home System",
        "cubeplanet:sonne" => "Sun",
        "cubeplanet:heimat" => "Home",
        "cubeplanet:kiesel" => "Pebble",
        "cubeplanet:relikt" => "Relic",
        _ => fallback,
    }
}

/// Display data from the frame being rendered. Timing queries can be delayed.
pub(super) struct Panel<'a> {
    pub size: (u32, u32),
    pub camera: UniverseCamera,
    pub altitude: f64,
    pub warp: u32,
    pub scene: Scene,
    pub body: Option<BodyId>,
    pub seconds: f64,
    pub timings: Option<&'a FrameTimings>,
    pub scale: f32,
}

pub(super) fn draw(s: &UniverseScene, frame: Panel<'_>, overlay: &mut Option<Overlay>) {
    let menu = s.menu.as_ref();
    if !s.hud && menu.and_then(Menu::debug).is_none() {
        if matches!(s.view(), super::ViewMode::Eye)
            && menu.is_some_and(|m| m.shows_flight_hint(std::time::Instant::now()))
        {
            draw_flight_hint(frame.size, overlay);
        }
        return;
    }
    let mut rows = Vec::new();
    if let Some(menu) = menu {
        rows.push(menu.diagnostic_label());
        if s.hud {
            rows.push(menu.quality_label(frame.scale, s.enclosure_gain));
        }
    }
    if s.hud {
        let c = frame.camera;
        let body_label = |id| {
            let b = s.system().body(id);
            name(&b.key, &b.display_name)
        };
        let location = frame.body.map_or("Space", body_label);
        let scene = match frame.scene {
            Scene::System => "System",
            Scene::Body(b) => body_label(b),
        };
        let coordinates = match c.frame {
            RefFrame::System => "System".to_owned(),
            RefFrame::Body(b) => body_label(b).to_owned(),
            RefFrame::Inertial(b) => format!("{} inertial", body_label(b)),
        };
        rows.push(format!(
            "Location {location} | Scene {scene} | Time {:.2} s | x{}",
            frame.seconds, frame.warp
        ));
        rows.push(format!(
            "Frame {coordinates} | {:.1} m | {:.1} m/s | {:.2} deg",
            frame.altitude,
            c.velocity.length(),
            c.fov_y.to_degrees()
        ));
        rows.push(format!(
            "{} stars | {} points",
            s.stats().stars_drawn,
            s.stats().points_drawn
        ));
        timing_rows(frame.timings, &mut rows);
        for row in &s.stats().grids {
            if let GridId::Body(b) = row.grid {
                rows.push(format!(
                    "{}  {} resident / {} visible",
                    body_label(b),
                    row.resident,
                    row.in_frustum
                ));
            }
        }
    }
    draw_rows(
        frame.size,
        menu.is_some_and(Menu::is_open),
        &rows,
        overlay.get_or_insert_with(Overlay::new),
    );
}

pub(super) fn draw_flight_hint(size: (u32, u32), overlay: &mut Option<Overlay>) {
    const FULL: &str = "Left-click to look    Esc to release    WASD to fly    M Map    T Telescope    F10 Settings";
    for (text, scale) in [
        (FULL, 2),
        (FULL, 1),
        ("Left-click look  Esc release  WASD fly  F10 Settings", 1),
        ("Left-click to look  Esc to release", 1),
        ("Left-click to look", 1),
    ] {
        let extent = Overlay::measure(text, scale);
        let width = extent.width + 4 * scale;
        let height = extent.height + 4 * scale;
        let margin = 10 * scale;
        if width + 4 * scale > size.0 || 2 * (height + margin) >= size.1 {
            continue;
        }
        overlay.get_or_insert_with(Overlay::new).text_panel(
            ((size.0 - width) / 2) as i32,
            (size.1 - height - margin) as i32,
            scale,
            &[text],
            OverlayColor::WHITE,
            OverlayColor([16, 18, 24, 236]),
        );
        break;
    }
}

fn timing_rows(timings: Option<&FrameTimings>, rows: &mut Vec<String>) {
    let Some(t) = timings else {
        rows.push("GPU timings unavailable".to_owned());
        return;
    };
    rows.push(format!("GPU total {:.3} ms", t.gpu_total_ms()));
    for (pass, label) in [
        ("sky_layer", "Sky"),
        ("sky_bins", "Sky bins"),
        ("shadow_cull", "Shadow culling"),
        ("shadow_maps", "Shadow maps"),
        ("contact", "Contact shadows"),
        ("clipmap", "Light clipmap"),
        ("gtao", "Ambient occlusion"),
        ("atmosphere", "Atmosphere"),
        ("limb", "Limb"),
        ("rt_build", "Ray tracing build"),
        ("rt_shadows", "Ray traced shadows"),
        ("rt_diffuse", "Ray traced diffuse"),
        ("taa", "TAA"),
        ("exposure", "Exposure"),
        ("bloom", "Bloom"),
        ("soft", "Post-processing"),
        ("overlay_3d", "3D overlay"),
    ] {
        if let Some(p) = t.pass(pass) {
            rows.push(format!("{label} {:.3} ms", p.gpu_ms));
        }
    }
}

pub(super) fn offset(width: u32, open: bool) -> i32 {
    if open { (width / 3) as i32 } else { 0 }
}

pub(super) fn draw_rows(size: (u32, u32), open: bool, rows: &[String], overlay: &mut Overlay) {
    // At scale 1, text_panel adds 2 px on each side inside the 8 px outer margin.
    let x = offset(size.0, open) + 8;
    let columns = (size.0.saturating_sub(x as u32 + 12) / GLYPH_ADVANCE) as usize;
    let limit = (size.1.saturating_sub(20) / LINE_HEIGHT) as usize;
    if columns == 0 || limit == 0 || rows.is_empty() {
        return;
    }
    let lines = rows
        .iter()
        .take(limit)
        .map(|row| {
            let end = row
                .char_indices()
                .nth(columns)
                .map_or(row.len(), |(i, _)| i);
            &row[..end]
        })
        .collect::<Vec<_>>();
    overlay.text_panel(x, 8, 1, &lines, OverlayColor::WHITE, OverlayColor::PANEL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e5_flight_hint_is_one_centered_english_line_and_fits_narrow_windows() {
        use cp_render::overlay::font::UNKNOWN_GLYPH;
        for (size, expected) in [
            (
                (1920, 1080),
                "Left-clicktolookEsctoreleaseWASDtoflyMMapTTelescopeF10Settings",
            ),
            (
                (1280, 720),
                "Left-clicktolookEsctoreleaseWASDtoflyMMapTTelescopeF10Settings",
            ),
            ((320, 180), "Left-clicklookEscreleaseWASDflyF10Settings"),
            ((120, 80), "Left-clicktolook"),
        ] {
            let mut overlay = None;
            draw_flight_hint(size, &mut overlay);
            let overlay = overlay.unwrap();
            let (panel, letters) = overlay.instances().split_first().unwrap();
            let [x, y, right, bottom] = panel.rect;
            assert!(x >= 0. && right <= size.0 as f32 && (x + right - size.0 as f32).abs() <= 1.);
            assert!(y > size.1 as f32 * 0.5 && bottom < size.1 as f32);
            assert!(panel.color.0[3] >= 230);
            let mut text = String::new();
            for glyph in letters {
                assert_ne!(glyph.glyph, UNKNOWN_GLYPH);
                assert_eq!(glyph.rect[1], letters[0].rect[1]);
                assert!(glyph.rect[0] >= x && glyph.rect[2] <= right && glyph.rect[3] <= bottom);
                text.push((b' ' + glyph.glyph as u8) as char);
            }
            assert_eq!(text, expected);
        }
        let mut tiny = None;
        draw_flight_hint((32, 14), &mut tiny);
        assert!(tiny.is_none());
    }

    #[test]
    fn f1_reports_only_measured_e5_passes_and_marks_missing_queries() {
        use cp_render::frame_graph::{FrameGraphDesc, PassTiming};
        let mut graph = FrameGraphDesc::new();
        let passes = [
            "sky_bins",
            "shadow_maps",
            "gtao",
            "clipmap",
            "atmosphere",
            "limb",
            "rt_build",
            "rt_shadows",
            "rt_diffuse",
            "exposure",
        ]
        .map(|name| PassTiming {
            pass: graph.compute_pass(name, &[], &[]),
            name: name.to_owned(),
            gpu_ms: 0.125,
        });
        let times = FrameTimings {
            frame: 2,
            cpu_encode_ms: 0.,
            passes: passes.into(),
        };
        let mut rows = Vec::new();
        timing_rows(None, &mut rows);
        assert_eq!(rows, ["GPU timings unavailable"]);
        rows.clear();
        timing_rows(Some(&times), &mut rows);
        assert_eq!(
            rows,
            [
                "GPU total 1.250 ms",
                "Sky bins 0.125 ms",
                "Shadow maps 0.125 ms",
                "Light clipmap 0.125 ms",
                "Ambient occlusion 0.125 ms",
                "Atmosphere 0.125 ms",
                "Limb 0.125 ms",
                "Ray tracing build 0.125 ms",
                "Ray traced shadows 0.125 ms",
                "Ray traced diffuse 0.125 ms",
                "Exposure 0.125 ms"
            ]
        );
    }

    #[test]
    fn hud_avoids_the_graphics_panel_and_stays_inside_the_window() {
        let lines = vec!["Shadow maps 1.234 ms".repeat(12); 125];
        for size in [(640, 360), (1280, 720), (1920, 1080)] {
            for open in [true, false] {
                let mut overlay = Overlay::new();
                draw_rows(size, open, &lines, &mut overlay);
                let x = 8. + if open { (size.0 / 3) as f32 } else { 0. };
                assert_eq!(overlay.instances()[0].rect[0], x);
                for i in overlay.instances() {
                    let [left, top, right, bottom] = i.rect;
                    assert!(left >= x && top >= 0.);
                    assert!(right > left && right <= size.0 as f32);
                    assert!(bottom > top && bottom <= size.1 as f32);
                }
            }
        }
    }
}
