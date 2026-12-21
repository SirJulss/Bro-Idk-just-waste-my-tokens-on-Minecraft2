//! Fixed showcase cameras and deterministic 60 Hz route histories.
use super::{Session, failure};
use crate::{
    Failure, image,
    universe::{Route, RouteName, RouteSample, options::ShotSource},
    write_file,
};
use cp_stream::StreamMode;
use std::path::Path;

#[test]
fn e5_ui_proof_rejects_missing_panels_wrong_screens_and_blank_readback() {
    use crate::universe::{hud, menu::Menu, options::E5Interface};
    use cp_render::{headless::RgbaImage, overlay::font};
    let settings = super::Settings::measurement(None, None).unwrap();
    let size = (640, 360);
    for (screen, other) in [
        (E5Interface::Flight, E5Interface::Graphics),
        (E5Interface::Graphics, E5Interface::Flight),
    ] {
        let menu = Menu::for_capture(screen, settings, true, false).unwrap();
        let mut overlay = None;
        if screen == E5Interface::Flight {
            hud::draw_flight_hint(size, &mut overlay);
        }
        menu.draw(size, &mut overlay);
        let overlay = overlay.unwrap();
        let mut im = RgbaImage {
            width: size.0,
            height: size.1,
            srgb: true,
            pixels: vec![0; (size.0 * size.1 * 4) as usize],
        };
        assert!(interface_proof(screen, &overlay, &im).is_err());
        // Recreate the opaque ASCII text from the source font rows independently
        // of the readback verifier, leaving all other pixels black.
        for glyph in overlay
            .instances()
            .iter()
            .filter(|g| g.glyph < font::UNKNOWN_GLYPH)
        {
            let rows = font::glyph_rows((b' ' + glyph.glyph as u8) as char);
            for dy in 0..font::GLYPH_HEIGHT * glyph.scale {
                for dx in 0..font::GLYPH_WIDTH * glyph.scale {
                    if rows[(dy / glyph.scale) as usize] & (16 >> (dx / glyph.scale)) != 0 {
                        let x = glyph.rect[0] as u32 + dx;
                        let y = glyph.rect[1] as u32 + dy;
                        let i = ((y * im.width + x) * 4) as usize;
                        im.pixels[i..i + 4].copy_from_slice(&glyph.color.0);
                    }
                }
            }
        }
        assert!(interface_proof(screen, &overlay, &im).is_ok());
        assert!(interface_proof(other, &overlay, &im).is_err());
        assert!(interface_proof(screen, &cp_render::overlay::Overlay::new(), &im).is_err());
        im.pixels.fill(255);
        assert!(interface_proof(screen, &overlay, &im).is_err());
    }
}

#[test]
fn e5_ui_adapter_status_never_assumes_queries_from_the_graphics_tier() {
    use cp_render::wgpu::{Backend, Features};
    let queries = Features::EXPERIMENTAL_RAY_QUERY;
    let empty = Features::empty();
    assert_eq!(
        interface_queries(Backend::Vulkan, empty, empty),
        (false, false)
    );
    assert_eq!(
        interface_queries(Backend::Dx12, queries, queries),
        (false, false)
    );
    let supported = cfg!(feature = "ray-query");
    assert_eq!(
        interface_queries(Backend::Vulkan, queries, empty),
        (supported, false)
    );
    assert_eq!(
        interface_queries(Backend::Vulkan, queries, queries),
        (supported, supported)
    );
}

fn second_path(path: &Path) -> Result<std::path::PathBuf, Failure> {
    suffixed_path(path, "-2")
}

fn suffixed_path(path: &Path, suffix: &str) -> Result<std::path::PathBuf, Failure> {
    let mut name = path
        .file_stem()
        .ok_or_else(|| failure("missing capture file name"))?
        .to_owned();
    name.push(suffix);
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    Ok(path.with_file_name(name))
}

// Query support and a feature enabled at device creation are separate.
// Checking hypothetical availability here never requests a device feature.
fn interface_queries(
    backend: cp_render::wgpu::Backend,
    offered: cp_render::wgpu::Features,
    enabled: cp_render::wgpu::Features,
) -> (bool, bool) {
    let flag = cp_render::wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let available = cfg!(feature = "ray-query")
        && cp_render::ray_query::select(true, backend, offered)
            .experimental_features()
            .contains(flag);
    (available, available && enabled.contains(flag))
}

// Validate the submitted glyphs against the same RGBA8 readback used for
// the PNG. Sample the centre of each bitmap cell, both ink and holes. The
// extra menu symbols use a separate atlas, so count them without decoding.
fn interface_proof(
    screen: crate::universe::options::E5Interface,
    overlay: &cp_render::overlay::Overlay,
    im: &cp_render::headless::RgbaImage,
) -> Result<crate::json::Json, Failure> {
    use crate::{json::Json, universe::options::E5Interface};
    use cp_render::overlay::{SOLID, font};
    let mut rectangles = 0u32;
    let mut text = String::new();
    let mut ink_samples = 0u32;
    let mut gaps = 0u32;
    for glyph in overlay.instances() {
        let [x, y, right, bottom] = glyph.rect;
        if !(x >= 0.
            && y >= 0.
            && x < right
            && y < bottom
            && right <= im.width as f32
            && bottom <= im.height as f32)
        {
            return Err(failure("UI instance outside the capture"));
        }
        if glyph.glyph == SOLID {
            rectangles += 1;
            continue;
        }
        if glyph.glyph == font::UNKNOWN_GLYPH {
            return Err(failure("missing UI glyph"));
        }
        if glyph.glyph > font::UNKNOWN_GLYPH {
            continue;
        }
        let scale = glyph.scale;
        if scale == 0
            || glyph.color.0[3] != 255
            || right - x != font::GLYPH_WIDTH as f32 * scale as f32
            || bottom - y != font::GLYPH_HEIGHT as f32 * scale as f32
        {
            return Err(failure("invalid UI text instance"));
        }
        text.push((b' ' + glyph.glyph as u8) as char);
        for row in 0..font::GLYPH_HEIGHT {
            for col in 0..font::GLYPH_WIDTH {
                let px = x as u32 + col * scale + scale / 2;
                let py = y as u32 + row * scale + scale / 2;
                let rgb = im.pixel(px, py);
                // Allow one code value for the sRGB target's round trip.
                let matches_ink = rgb[..3]
                    .iter()
                    .zip(glyph.color.0)
                    .all(|(&c, ink)| c.abs_diff(ink) <= 1);
                if matches_ink != font::glyph_pixel(glyph.glyph, col, row) {
                    return Err(failure(format!("UI readback mismatch at ({px},{py})")));
                }
                if matches_ink {
                    ink_samples += 1;
                } else {
                    gaps += 1;
                }
            }
        }
    }
    let expected = match screen {
        E5Interface::Flight => {
            rectangles == 1
                && text == "Left-clicktolookEsctoreleaseWASDtoflyMMapTTelescopeF10Settings"
        }
        E5Interface::Graphics => {
            rectangles == 2
                && text.starts_with("Quality")
                && text.contains("DynamicresolutionOff")
                && text.contains("Raytracing")
                && text.ends_with("ArrowkeystoselectandeditF1HUD|F2Views|F10Close")
        }
    };
    if !expected {
        return Err(failure(format!("unexpected {} overlay", screen.id())));
    }
    Ok(Json::object()
        .with("instances", overlay.len())
        .with("rectangles", rectangles)
        .with("ascii_glyphs", text.len())
        .with("ink_samples", ink_samples)
        .with("gap_samples", gaps)
        .with("ascii_without_spaces", text))
}

/// One deterministic UI diagnostic, separate from the §11 golden set.
/// The last frame uses the same scene overlay as live flight. No timing
/// window or HUD statistics are synthesised for the graphics panel.
pub(super) fn interface(
    screen: crate::universe::options::E5Interface,
    path: &Path,
    settings: super::Settings,
    pack: super::Pack,
    out: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    use crate::{json::Json, universe::menu::Menu};
    let setup = super::Setup::e5(settings, pack);
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    let sample = session
        .scene
        .showcase(0)
        .ok_or_else(|| failure("missing camera 0"))?;
    if !matches!(sample.view, crate::universe::ViewMode::Eye) {
        return Err(failure("camera 0 is not a flight view"));
    }
    let caps = &session.gpu.caps;
    let (available, enabled) = interface_queries(
        caps.adapter.backend,
        caps.available_features,
        caps.enabled_features,
    );
    let menu = Menu::for_capture(screen, settings, available, enabled).map_err(failure)?;
    session.settle(&sample)?;
    session.warm(&sample, 31)?;
    session.scene.hud = false;
    session.scene.menu = Some(menu);
    let frame = session.frame(sample.clone())?;
    session.wait()?;
    let im = session.image()?;
    if (im.width, im.height) != super::SIZE {
        return Err(failure("unexpected UI diagnostic size"));
    }
    let overlay = session
        .scene
        .menu
        .as_mut()
        .and_then(|menu| menu.take_submission(frame.render.frame))
        .ok_or_else(|| failure("missing final UI overlay"))?;
    let proof = interface_proof(screen, &overlay, &im)?;
    let png = image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb).map_err(failure)?;
    let data = Json::object()
        .with("kind", "ui-diagnostic")
        .with("source", screen.id())
        .with("camera", 0u32)
        .with("width", im.width)
        .with("height", im.height)
        .with("tick", sample.time.tick.0)
        .with("fraction", sample.time.frac)
        .with("frame", frame.render.frame)
        .with("overlay", proof)
        .with("warmup_frames", 32u32)
        .with("adapter", crate::bench::adapter_json(&session.gpu))
        .with("ray_query_available", available)
        .with("ray_query_enabled", enabled);
    let mut receipt = path.as_os_str().to_os_string();
    receipt.push(".json");
    write_file(path, &png)?;
    write_file(
        Path::new(&receipt),
        super::encode::report(&super::e5_report(data, settings, pack)).as_bytes(),
    )?;
    writeln!(out, "{}", path.display()).map_err(failure)
}

/// The sky an eye sees that climbs through the air at night (LICHT §6.5), outside the
/// golden set. The sun stands 20 degrees below the horizon as at U16's crossing, where the
/// air near the top is still sunlit. The camera looks towards it, just above the horizon.
pub(super) fn night_air(
    metres: u32,
    path: &Path,
    settings: super::Settings,
    pack: super::Pack,
    out: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    use crate::json::Json;
    use cp_core::{math::DVec3, time::Tick};
    let setup = super::Setup::e5(settings, pack);
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    let mut sample = session.scene.route(RouteName::Night)?.sample(0.);
    sample.time = cp_universe::SimTime::at(Tick(352_883));
    let home = session.scene.world.home;
    let sys = session.scene.system();
    let frames = sys.frames_at(sample.time);
    let gravity = sys.gravity(home);
    let eye = &mut sample.camera;
    let up = gravity.up(eye.position);
    eye.position += up * (f64::from(metres) - 1.7);
    let star = frames[home.index()].point_to_body(frames[sys.root().index()].position);
    let sun = (star - eye.position).normalize();
    let horizon: DVec3 = (sun - up * up.dot(sun)).normalize();
    eye.orientation = crate::universe::camera::look(horizon + up * 0.2, up);
    let altitude = gravity.altitude(eye.position);
    let elevation = cp_core::det::asin(up.dot(sun)).to_degrees();
    session.settle(&sample)?;
    session.warm(&sample, 32)?;
    let im = session.image()?;
    let png = image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb).map_err(failure)?;
    let data = Json::object()
        .with("kind", "night-air-diagnostic")
        .with("tick", sample.time.tick.0)
        .with("altitude_m", altitude)
        .with("sun_elevation_deg", elevation)
        .with("width", im.width)
        .with("height", im.height)
        .with("adapter", crate::bench::adapter_json(&session.gpu));
    let mut receipt = path.as_os_str().to_os_string();
    receipt.push(".json");
    write_file(path, &png)?;
    write_file(
        Path::new(&receipt),
        super::encode::report(&super::e5_report(data, settings, pack)).as_bytes(),
    )?;
    writeln!(out, "{}", path.display()).map_err(failure)
}

pub(super) fn named(
    name: crate::universe::options::E5Shot,
    path: &Path,
    settings: super::Settings,
    pack: super::Pack,
    out: &mut dyn std::io::Write,
) -> Result<(), Failure> {
    use crate::{json::Json, universe::showcase};
    let setup = super::Setup::e5(settings, pack);
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    prepare_still(&mut session, settings)?;
    let fixture = showcase::resolve_e5(&mut session.scene, &session.engine, name)?;
    let mut zenith = None;
    if name == crate::universe::options::E5Shot::Noon {
        let world = &session.scene.world;
        let body = world
            .world(world.home)
            .ok_or_else(|| failure("the zenith needs Home"))?;
        let mut above = fixture.first.clone();
        let up = body.source.start_point().0.normal().as_dvec3();
        above.camera.orientation = crate::universe::camera::look(
            up,
            fixture.first.camera.orientation * cp_core::math::DVec3::NEG_Z,
        );
        session.settle(&above)?;
        session.warm(&above, fixture.warmup_frames)?;
        let image = session.image()?;
        let mut companion = path.as_os_str().to_owned();
        companion.push(".zenith.png");
        write_file(
            Path::new(&companion),
            &image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
                .map_err(failure)?,
        )?;
        zenith = Some(image);
        session.renderer.reset_temporal_history();
    }
    session.settle(&fixture.first)?;
    let mut frames = fixture.warmup_frames.saturating_sub(1);
    session.warm(&fixture.first, frames)?;
    if name == crate::universe::options::E5Shot::Cave {
        // Wait for four consecutive stable histogram updates before the final sample.
        let mut stable = 0;
        while stable < 4 && frames < 255 {
            let before = session.scene.enclosure_gain;
            session.warm(&fixture.first, 1)?;
            frames += 1;
            if (session.scene.enclosure_gain - before).abs() <= before / 256. {
                stable += 1;
            } else {
                stable = 0;
            }
        }
        if stable < 4 {
            return Err(failure("the cave exposure did not settle"));
        }
    }
    use crate::universe::options::E5Shot;
    let moon_ground = matches!(name, E5Shot::KieselGround | E5Shot::KieselHigh);
    let approach = name == E5Shot::NightApproach;
    let inspect =
        super::golden::needed(name) || moon_ground || name == E5Shot::TeleTrack || approach;
    let mut eyepiece = crate::universe::sky::Eyepiece::default();
    let startup_pipelines = session.live_pipelines()?;
    if inspect {
        session
            .renderer
            .request_light_readback(&session.gpu)
            .map_err(failure)?;
    }
    session.warm(&fixture.first, 1)?;
    let mut capture = |session: &mut Session,
                       pose: &RouteSample,
                       dest: &Path,
                       index: u32|
     -> Result<(), Failure> {
        let pixels = session.image()?;
        let assessment = if inspect {
            let raw = session
                .renderer
                .take_light_readback(&session.gpu)
                .map_err(failure)?
                .ok_or_else(|| failure("missing synchronized lighting capture"))?;
            if approach {
                let km = showcase::NIGHT_ALTITUDES_KM[index as usize - 1];
                let radius = session
                    .scene
                    .system()
                    .body(session.scene.world.home)
                    .reference_radius();
                let means = super::golden::night_approach(
                    &pixels,
                    super::golden::Frame::inspection(&raw, None),
                    km,
                    pose.camera.fov_y,
                    radius,
                )?;
                writeln!(out, "{km} km {}", super::encode::report(&means)).map_err(failure)?;
                means
            } else if moon_ground {
                crate::universe::sky::moon_ground(&session.scene, pose, &pixels, &raw)
            } else if name == E5Shot::TeleTrack {
                eyepiece.track(&session.scene, pose, &pixels, &raw)
            } else {
                let data = super::golden::Frame::inspection(&raw, zenith.as_ref());
                super::golden::evaluate(name, session, pose, dest, &pixels, data)?
            }
        } else if name == crate::universe::options::E5Shot::PlanetsDusk {
            crate::universe::sky::planets(&session.scene, pose, &pixels)
        } else if matches!(name, E5Shot::TelePoints | E5Shot::TeleRelief) {
            crate::universe::sky::eyepiece(&session.scene, pose, &pixels)
        } else if matches!(
            name,
            E5Shot::Interplanetary | E5Shot::MapOrbit | E5Shot::MapNeighbours | E5Shot::MapGalaxy
        ) {
            crate::universe::sky::framing(&session.scene, pose, &pixels)
        } else {
            Json::Null
        };
        let png = image::encode_rgba_with(pixels.width, pixels.height, &pixels.pixels, pixels.srgb)
            .map_err(failure)?;
        let vector = |values: &[f64]| values.iter().copied().map(Json::from).collect::<Vec<_>>();
        // Keep the device and effective feature set with every capture. A machine's
        // capabilities alone do not identify the path used for a particular shot.
        let (_, map_pipelines) = session.scene.catalogue_resources();
        let displayed = session.scene.displayed_camera();
        let usage = session.measured_memory();
        let info = Json::object()
            .with("schema", super::REPORT_SCHEMA)
            .with("adapter", crate::bench::adapter_json(&session.gpu))
            .with(
                "enabled_features",
                format!("{:?}", session.gpu.caps.enabled_features),
            )
            .with(
                "build",
                if cfg!(debug_assertions) {
                    "debug"
                } else {
                    "release"
                },
            )
            .with("vram", crate::bench::schema2::memory_json(&usage))
            .with("clipmap_bytes", session.renderer.clipmap_bytes())
            .with("pipelines", startup_pipelines)
            .with("live_pipelines_with_diagnostics", session.live_pipelines()?)
            .with("catalogue_pipelines", map_pipelines)
            .with("source", name.id())
            .with("index", index)
            .with("width", pixels.width)
            .with("height", pixels.height)
            .with("warmup_frames", frames + 1)
            .with("enclosure_gain", session.scene.enclosure_gain)
            .with(
                "pre_exposure",
                session
                    .renderer
                    .universe_radiance()
                    .map_or(Json::Null, |v| Json::from(v.3)),
            )
            .with("golden", assessment)
            .with("tick", pose.time.tick.0)
            .with("fraction", pose.time.frac)
            .with(
                "displayed_system_position",
                vector(&displayed.position.to_array()),
            )
            .with(
                "displayed_system_orientation",
                vector(&displayed.orientation.to_array()),
            )
            .with("displayed_fov_y", displayed.fov_y)
            .with("reference_frame", format!("{:?}", pose.camera.frame))
            .with("position", vector(&pose.camera.position.to_array()))
            .with("orientation", vector(&pose.camera.orientation.to_array()))
            .with("fov_y", pose.camera.fov_y);
        let info = if session.scene.forest.is_some() {
            let [broadleaf, tiers, leaves] = session.renderer.tree_instances();
            info.with("tree_bytes", session.renderer.tree_bytes())
                .with("broadleaf_cores", broadleaf)
                .with("spruce_tiers", tiers)
                .with("leaf_instances", leaves)
        } else {
            info
        };
        let mut receipt = dest.as_os_str().to_owned();
        receipt.push(".json");
        write_file(dest, &png)?;
        write_file(
            Path::new(&receipt),
            super::encode::report(&super::e5_report(info, settings, pack)).as_bytes(),
        )?;
        writeln!(out, "{}", dest.display()).map_err(failure)
    };
    capture(&mut session, &fixture.first, path, 1)?;
    if approach {
        for (index, km) in showcase::NIGHT_ALTITUDES_KM.into_iter().enumerate().skip(1) {
            let pose =
                showcase::night_approach(session.scene.system(), session.scene.world.home, km);
            session.renderer.reset_temporal_history();
            session.settle(&pose)?;
            session.warm(&pose, frames)?;
            session
                .renderer
                .request_light_readback(&session.gpu)
                .map_err(failure)?;
            session.warm(&pose, 1)?;
            let dest = suffixed_path(path, &format!("-{km}km"))?;
            capture(&mut session, &pose, &dest, index as u32 + 1)?;
        }
    }
    if let (Some(between), Some(second)) = (fixture.between, fixture.second) {
        session.frame(between)?;
        session.wait()?;
        if inspect {
            session
                .renderer
                .request_light_readback(&session.gpu)
                .map_err(failure)?;
        }
        session.frame(second.clone())?;
        session.wait()?;
        capture(&mut session, &second, &second_path(path)?, 2)?;
    }
    Ok(())
}

fn terminator_times(
    e5: bool,
    index: usize,
    time: cp_universe::SimTime,
) -> Option<[cp_universe::SimTime; 2]> {
    (e5 && index == 14)
        .then(|| [1, 2].map(|step| cp_universe::SimTime::new(time.tick + step, time.frac)))
}

#[test]
fn e5_terminator_pair_keeps_two_steps_of_history_on_camera_fourteen_only() {
    let time = cp_universe::SimTime::new(cp_core::time::Tick(1000), 0.25);
    let frames = terminator_times(true, 14, time).unwrap();
    assert_eq!(
        frames[0],
        cp_universe::SimTime::new(cp_core::time::Tick(1001), 0.25)
    );
    assert_eq!(
        frames[1],
        cp_universe::SimTime::new(cp_core::time::Tick(1002), 0.25)
    );
    assert!(((frames[1].seconds() - time.seconds()) - 1. / 30.).abs() < 1e-12);
    assert!(terminator_times(false, 14, time).is_none());
    assert!(terminator_times(true, 13, time).is_none());
}

#[test]
fn e5_pair_destinations_keep_directory_stem_and_extension() {
    assert_eq!(
        second_path(Path::new("my shots/track.high.png")).unwrap(),
        Path::new("my shots/track.high-2.png")
    );
    assert_eq!(
        second_path(Path::new("telescope")).unwrap(),
        Path::new("telescope-2")
    );
    assert!(second_path(Path::new("")).is_err());
}

fn show_meadow(settings: super::Settings, pack: super::Pack) -> bool {
    pack == super::Pack::Live
        && settings.plants.is_some()
        && settings.render.tier >= Some(cp_render::settings::Tier::High)
}

#[test]
fn live_high_stills_prepare_a_meadow_before_settling() {
    use cp_render::settings::Tier;
    let high = super::Settings::measurement(Some(Tier::High), None).unwrap();
    let low = super::Settings::measurement(Some(Tier::Low), None).unwrap();
    assert!(show_meadow(high, super::Pack::Live));
    assert!(!show_meadow(high, super::Pack::Frozen));
    assert!(!show_meadow(low, super::Pack::Live));
}

fn prepare_still(session: &mut Session, settings: super::Settings) -> Result<(), Failure> {
    // The live graph sees the plant pass only if its buffers already exist.
    // Settle then waits for both the streaming cut and the planting ring.
    if show_meadow(settings, session.pack) {
        session.scene.enable_plants(
            &mut session.renderer,
            &session.gpu,
            &session.engine,
            settings,
        )?;
    }
    session
        .scene
        .enable_capture_meter(&mut session.renderer, &session.gpu)
}

/// Renders a 1080p sRGB PNG, including 32 settled TAA frames for a fixed pose.
pub(super) fn with_setup(
    source: &ShotSource,
    path: &Path,
    setup: super::Setup,
) -> Result<(), Failure> {
    let settings = setup.settings;
    let mut session = Session::open_render(StreamMode::DETERMINISTIC, None, false, setup)?;
    let mut follow_up = None;
    match *source {
        ShotSource::Camera(index) => {
            let sample = session
                .scene
                .showcase(index)
                .ok_or_else(|| failure(format!("cannot resolve showcase camera {index}")))?;
            let motion = match index {
                24..=25 => Some(RouteName::Night),
                26..=27 => Some(RouteName::Telescope),
                28..=29 => Some(RouteName::Zoom),
                30..=31 => Some(RouteName::Transfer),
                _ => None,
            };
            if let Some(name) = motion {
                let route = session.scene.route(name)?;
                // Invert the route's monotone game clock, including the transfer's warp.
                // The authored pose supplies the exact final sample of each pair.
                let mut lo = 0.0;
                let mut hi = route.duration_s();
                for _ in 0..56 {
                    let mid = (lo + hi) * 0.5;
                    if route.sample(mid).time.seconds() < sample.time.seconds() {
                        lo = mid
                    } else {
                        hi = mid
                    }
                }
                replay(
                    &mut session,
                    &route,
                    if sample.time == route.sample(0.).time {
                        0.
                    } else {
                        hi
                    },
                    sample,
                )?;
            } else {
                if let Some(exposure) = crate::universe::showcase::fixed_exposure(index) {
                    match crate::universe::showcase::solar_filter(index) {
                        Some(tint) => session.scene.set_solar_filter(exposure, tint),
                        None => session.scene.set_fixed_exposure(exposure),
                    }
                } else if let Some(settings) = settings
                    && (show_meadow(settings, setup.pack) || session.scene.forest.is_some())
                {
                    prepare_still(&mut session, settings)?;
                }
                session.settle(&sample)?;
                if matches!(index, 4 | 5 | 11)
                    && let Some(settings) = settings
                {
                    session.warm(&sample, 31)?;
                    session
                        .renderer
                        .request_light_readback(&session.gpu)
                        .map_err(failure)?;
                    session.warm(&sample, 1)?;
                    let raw = session
                        .renderer
                        .take_light_readback(&session.gpu)
                        .map_err(failure)?
                        .ok_or_else(|| failure("missing eyepiece or rim readback"))?;
                    if index == 11 {
                        super::coast::record(
                            &session,
                            &sample,
                            &raw,
                            session.target.size(),
                            settings,
                            path,
                        )?;
                    } else {
                        super::rim::record(&session, &sample, &raw, index, settings, path)?;
                    }
                } else {
                    session.warm(&sample, 32)?;
                }
                if let Some(times) = terminator_times(settings.is_some(), index, sample.time) {
                    follow_up = Some((sample, times));
                }
            }
        }
        ShotSource::Route { route, time_s } => {
            let route = session.scene.route(route)?;
            if !(0.0..=route.duration_s()).contains(&time_s) {
                return Err(failure("shot time outside route"));
            }
            replay(&mut session, &route, time_s, route.sample(time_s))?;
        }
    }
    let im = session.image()?;
    if let Some(settings) = settings
        && matches!(source, ShotSource::Camera(5))
    {
        crate::universe::sky::corona(&session.scene, &im, path, (settings, setup.pack))?;
    }
    if let Some(settings) = settings
        && matches!(source, ShotSource::Camera(16))
    {
        crate::universe::sky::original_ground(&session.scene, &im, path, (settings, setup.pack))?;
    }
    if let Some((mut pose, times)) = follow_up
        && let Some(settings) = settings
    {
        let start = pose.time;
        for time in times {
            pose.time = time;
            session.frame(pose.clone())?;
            session.wait()?;
        }
        let second = session.image()?;
        let dest = second_path(path)?;
        write_file(
            &dest,
            &image::encode_rgba_with(second.width, second.height, &second.pixels, second.srgb)
                .map_err(failure)?,
        )?;
        let evidence = crate::json::Json::object()
            .with("source", "Camera(14)")
            .with("first_tick", start.tick.0)
            .with("second_tick", pose.time.tick.0)
            .with("fraction", pose.time.frac)
            .with("elapsed_s", pose.time.seconds() - start.seconds())
            .with("width", second.width)
            .with("height", second.height)
            .with("adapter", crate::bench::adapter_json(&session.gpu));
        let mut receipt = dest.as_os_str().to_owned();
        receipt.push(".json");
        write_file(
            Path::new(&receipt),
            super::encode::report(&super::e5_report(evidence, settings, setup.pack)).as_bytes(),
        )?;
    }
    write_file(
        path,
        &image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb).map_err(failure)?,
    )?;
    if let Some(settings) = settings
        && matches!(source, ShotSource::Camera(47))
    {
        super::zenith::companion(&mut session, settings, path)?;
    }
    Ok(())
}
fn replay(
    session: &mut Session,
    route: &Route,
    time_s: f64,
    final_sample: RouteSample,
) -> Result<(), Failure> {
    use crate::shot::replay::{renders_step, route_steps};
    let (_, steps) = route_steps(time_s);
    // Keep an authored surface feature in the same eyepiece throughout its history.
    let tracked = if let crate::universe::ViewMode::Telescope(t) = &final_sample.view {
        (t.body_point != cp_core::math::DVec3::ZERO).then_some((
            t.target,
            t.body_point,
            t.eyepiece_fov_deg,
        ))
    } else {
        None
    };
    for k in 0..=steps {
        let mut sample = if k == steps {
            final_sample.clone()
        } else {
            route.sample(time_s - f64::from(steps - k) / 60.)
        };
        if let (Some((target, point, fov)), crate::universe::ViewMode::Telescope(t)) =
            (tracked, &mut sample.view)
            && t.target == target
            && t.eyepiece_fov_deg == fov
        {
            t.body_point = point;
        }
        let streamed = session.scene.stream_step(
            &mut session.renderer,
            &session.gpu,
            super::SIZE,
            &sample,
            k == 0 || k == steps,
        )?;
        if renders_step(k, steps) {
            session.scene.frame_after_stream(
                &mut session.renderer,
                &session.gpu,
                session.target.view(),
                super::SIZE,
                &crate::universe::FrameControls {
                    dt_s: 1. / 30.,
                    warp: 0,
                    fly: Default::default(),
                    route_sample: Some(sample),
                },
                Some(streamed),
            )?;
            session.wait()?;
        } else {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
        }
    }
    Ok(())
}
