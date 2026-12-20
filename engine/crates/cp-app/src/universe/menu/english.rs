//! Exercise the English strings through the same glyph path used in the live window.
use super::{EN, Menu, SettingsFile, Tier};
use crate::universe::{
    MapState, UniverseCamera,
    camera::look,
    hud,
    maps::{LabelLayout, MapView},
    tests::home,
};
use cp_core::math::DVec3;
use cp_render::{
    debug_view::E5DebugView,
    overlay::{Overlay, OverlayColor, font::UNKNOWN_GLYPH},
};
use cp_universe::{PARSEC, RefFrame, SimTime};
use winit::keyboard::KeyCode;

fn displayed(overlay: &Overlay) -> String {
    assert!(!overlay.instances().iter().any(|i| i.glyph == UNKNOWN_GLYPH));
    // Spaces do not need a glyph, and rectangles, the middle dot and the
    // degree sign lie outside printable ASCII. Preserve punctuation in labels.
    overlay
        .instances()
        .iter()
        .filter(|i| i.glyph > 0 && i.glyph < 95)
        .map(|i| (b' ' + i.glyph as u8) as char)
        .collect()
}

#[test]
fn the_rendered_menu_is_english_on_both_device_paths() {
    let labels = [
        "Quality",
        "Resolution",
        "Dynamic resolution",
        "Frame limit",
        "VSync",
        "Field of view",
        "Shadows",
        "Ambient occlusion",
        "Volumetrics",
        "Clouds",
        "Haze blur",
        "Ray tracing",
        "Rays per pixel",
        "Bounces",
        "Denoising",
        "Ray resolution",
        "Ray range",
        "Scene update",
        "Update interval",
    ];
    assert_eq!(EN.rows.map(|(_, label)| label), labels);
    for supported in [false, true] {
        let profile = SettingsFile::parse("", Tier::High).unwrap();
        let mut menu = Menu::for_device(profile, supported, false);
        menu.key(KeyCode::F10, false).unwrap();
        for size in [(1280, 720), (1920, 1080)] {
            let mut overlay = None;
            menu.draw(size, &mut overlay);
            let visible = displayed(&overlay.unwrap());
            for label in &labels[..menu.row_count()] {
                assert!(
                    visible.contains(&label.replace(' ', "")),
                    "{label}: {visible}"
                );
            }
            assert!(visible.contains("QualityHigh"));
            assert!(visible.contains("FramelimitUnlimited"));
            if supported {
                assert!(visible.contains("RaytracingOff"));
                assert!(visible.contains("DenoisingSpatiotemporal"));
                assert!(visible.contains("SceneupdateOnchange"));
            } else {
                assert!(visible.contains("RaytracingUnavailable"));
                assert!(!visible.contains("Denoising"));
            }
        }
    }
}

#[test]
fn protected_player_warns_on_screen_and_keeps_edits_in_memory() {
    // A directory cannot be read as a profile. No player location is involved.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for available in [false, true] {
        let profile = SettingsFile::load_player_from(path, Tier::High)
            .unwrap()
            .resuggest(Tier::Medium, true)
            .unwrap();
        let mut menu = Menu::for_device(profile, available, false);
        assert!(menu.has_protected_profile());
        menu.arm_profile_notice(std::time::Instant::now());
        for size in [(320, 180), (1280, 720), (1920, 1080)] {
            let mut overlay = None;
            menu.draw(size, &mut overlay);
            let message = displayed(&overlay.unwrap());
            assert!(message.contains("Changesaretemporary"), "{message}");
            if size.0 >= 1280 {
                assert!(message.contains("Couldnotloadsettings"));
            }
        }
        menu.key(KeyCode::F10, false).unwrap();
        let before = menu.settings();
        menu.selected = 4;
        menu.key(KeyCode::ArrowRight, false).unwrap();
        assert_ne!(menu.take_change().unwrap().vsync, before.vsync);
        assert!(menu.edited_profile().is_none());
        for i in 11..menu.row_count() {
            menu.selected = i;
            let value = menu.value(i);
            menu.key(KeyCode::Enter, false).unwrap();
            menu.wheel(-1.).unwrap();
            assert_eq!(menu.value(i), value);
            assert!(menu.take_change().is_none());
        }
        for size in [(640, 360), (1280, 720), (1920, 1080)] {
            let mut overlay = None;
            menu.draw(size, &mut overlay);
            let shown = displayed(&overlay.unwrap());
            assert!(shown.contains("Changesaretemporary"), "{shown}");
            assert!(!shown.contains("restart"));
            if available {
                assert!(shown.contains("Raytracingisread-only"), "{shown}");
            }
        }
        menu.key(KeyCode::Escape, false).unwrap();
        assert!(menu.edited_profile().is_none());
    }
}

#[test]
fn valid_player_uses_the_normal_save_path_without_a_temporary_warning() {
    let mut menu = Menu::new(SettingsFile::parse("", Tier::High).unwrap());
    assert!(!menu.has_protected_profile());
    menu.arm_profile_notice(std::time::Instant::now());
    let mut overlay = None;
    menu.draw((1280, 720), &mut overlay);
    assert!(overlay.is_none());
    menu.key(KeyCode::F10, false).unwrap();
    menu.key(KeyCode::ArrowRight, false).unwrap();
    menu.draw((1280, 720), &mut overlay);
    assert!(!displayed(&overlay.unwrap()).contains("temporary"));
    assert!(menu.edited_profile().is_some());
}

#[test]
fn system_body_and_galaxy_labels_are_english_in_the_live_overlay() {
    let (sys, home) = home();
    let mut hud_labels = Vec::new();
    for (key, english) in [
        ("sonne", "Sun"),
        ("heimat", "Home"),
        ("kiesel", "Pebble"),
        ("relikt", "Relic"),
        ("ignis", "Ignis"),
        ("cinder", "Cinder"),
        ("thalassa", "Thalassa"),
        ("glacia", "Glacia"),
        ("zephyr", "Zephyr"),
    ] {
        let key = format!("cubeplanet:{key}");
        let body = sys.body(sys.find(&key).unwrap());
        let shown = hud::name(&body.key, &body.display_name);
        assert_eq!(shown, english);
        assert_eq!(body.key, key);
        hud_labels.push(shown);
    }
    assert_eq!(hud::name("custom:world", "Lark"), "Lark");
    let mut overlay = Overlay::new();
    overlay.text_panel(
        8,
        8,
        1,
        &hud_labels,
        OverlayColor::WHITE,
        OverlayColor::BLACK,
    );
    assert_eq!(
        displayed(&overlay),
        "SunHomePebbleRelicIgnisCinderThalassaGlaciaZephyr"
    );

    let frames = sys.frames_at(SimTime::ZERO);
    let eye = UniverseCamera {
        frame: RefFrame::Body(home),
        position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
        orientation: look(DVec3::X, DVec3::Z),
        velocity: DVec3::ZERO,
        fov_y: std::f64::consts::FRAC_PI_3,
    };
    let mut state = MapState::open(eye);
    for (distance, label) in [(2e12, "HomeSystem"), (2000. * PARSEC, "Youarehere")] {
        state.distance_m = distance;
        let camera = UniverseCamera {
            frame: RefFrame::System,
            position: DVec3::Z * distance,
            orientation: look(-DVec3::Z, DVec3::Y),
            ..eye
        };
        let view = MapView {
            sys: &sys,
            frames: &frames,
            camera,
            size: (1920, 1080),
        };
        let mut layout = LabelLayout::in_game();
        layout.update(&view, &state, 1. / 60.);
        let mut overlay = Overlay::new();
        layout.draw(&view, &state, &mut overlay);
        let text = displayed(&overlay);
        assert!(text.contains(label), "{text}");
    }
}

#[test]
fn the_five_debug_views_have_english_descriptions_in_the_overlay_font() {
    let descriptions = E5DebugView::ALL.map(|view| view.description());
    assert_eq!(
        descriptions,
        [
            "caster light visibility",
            "sky visibility, GTAO, product",
            "emissive block light",
            "shadow cascade",
            "aerial opacity"
        ]
    );
    let mut overlay = Overlay::new();
    overlay.text_panel(
        8,
        8,
        1,
        &descriptions,
        OverlayColor::WHITE,
        OverlayColor::BLACK,
    );
    assert_eq!(displayed(&overlay), descriptions.concat().replace(' ', ""));
}

#[test]
fn diagnostics_cycle_with_or_without_the_graphics_menu_and_never_edit_the_profile() {
    use KeyCode::*;
    let mut menu = Menu::new(SettingsFile::parse("", Tier::High).unwrap());
    let mut show = false;
    let initial = menu.settings();
    for open in [true, false] {
        assert!(menu.window_key(F10, false, &mut show).unwrap());
        for repeat in [false, true] {
            assert!(menu.window_key(F1, repeat, &mut show).unwrap());
            assert_eq!(show, open);
        }
        for view in E5DebugView::ALL {
            for repeat in [false, true] {
                assert!(menu.window_key(F2, repeat, &mut show).unwrap());
                assert_eq!(menu.debug(), Some(view));
                assert_eq!(menu.is_open(), open);
                assert_eq!(show, open);
            }
            let mut overlay = Overlay::new();
            hud::draw_rows((640, 360), open, &[menu.diagnostic_label()], &mut overlay);
            let text = displayed(&overlay);
            assert!(
                text.contains(&format!("F2View{}", view.shader_value())),
                "{text}"
            );
            assert!(
                text.contains(&view.description().replace(' ', "")),
                "{text}"
            );
        }
        assert!(menu.window_key(F2, false, &mut show).unwrap());
        assert_eq!(menu.debug(), None);
        assert!(menu.diagnostic_label().contains("Normal"));
        assert_eq!(menu.window_key(KeyW, false, &mut show).unwrap(), open);
        assert_eq!(menu.settings(), initial);
        assert!(menu.take_change().is_none());
        assert!(menu.edited_profile().is_none());
    }
}

#[test]
fn the_menu_exposes_the_diagnostic_shortcuts_and_current_scale() {
    let mut menu = Menu::new(SettingsFile::parse("", Tier::High).unwrap());
    menu.key(KeyCode::F10, false).unwrap();
    let mut overlay = None;
    menu.draw((640, 360), &mut overlay);
    let text = displayed(&overlay.unwrap());
    assert!(text.contains("F1HUD|F2Views|F10Close"));
    assert!(text.contains("Arrowkeystoselectandedit"));
    assert_eq!(
        menu.quality_label(0.75, 4.),
        "Quality High | Scale 75 % | Eye gain 4.00x | F10 Graphics"
    );
}
