//! WP-U6: exercise dispatch, the serialized report and pixel measurements.
#![allow(clippy::print_stderr)] // Acceptance archives adapter skips and the measured U23 pixel differences.
use cp_app::{
    cli,
    content_check::Pack,
    json::Json,
    universe::{
        self,
        measure::metrics,
        options::{self, E4Args, ProbeName, RouteName, ShotSource, UniverseArgs},
    },
};
use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
use std::{
    ffi::OsString,
    fs,
    io::BufReader,
    path::{Path, PathBuf},
    sync::Mutex,
};

static GPU: Mutex<()> = Mutex::new(());
fn adapter() -> bool {
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(_) => true,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            assert!(std::env::var_os("CP_U5_REQUIRE_GPU").is_none(), "{e}");
            eprintln!("GPU test skipped: {e}");
            false
        }
        Err(e) => panic!("{e}"),
    }
}
fn dir(name: &str) -> PathBuf {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/wp-u6-tests")
        .join(std::process::id().to_string())
        .join(name);
    fs::create_dir_all(&p).expect("create test output directory");
    p
}
#[test]
fn options_and_errors() {
    let parse = |s: &str| options::parse(s.split_whitespace().map(OsString::from));
    assert_eq!(
        parse("shot --route transfer --time 2.5 --out a.png").unwrap(),
        UniverseArgs::Shot {
            source: ShotSource::Route {
                route: RouteName::Transfer,
                time_s: 2.5
            },
            out: "a.png".into()
        }
    );
    assert_eq!(
        parse("probe holes").unwrap(),
        UniverseArgs::Probe(ProbeName::Holes)
    );
    assert_eq!(
        parse("bench --route kiesel --frames 600 --check --out b").unwrap(),
        UniverseArgs::Bench {
            route: RouteName::Kiesel,
            check: true,
            frames: Some(600),
            out: "b".into()
        }
    );
    // The fixed 32 and the owner set after them; nothing beyond.
    for camera in [0, universe::FIXED_SHOTS, universe::SHOWCASE.len() - 1] {
        assert_eq!(
            parse(&format!("shot --camera {camera} --out p")).unwrap(),
            UniverseArgs::Shot {
                source: ShotSource::Camera(camera),
                out: "p".into()
            }
        );
    }
    let beyond = format!("shot --camera {} --out p", universe::SHOWCASE.len());
    for input in [
        beyond.as_str(),
        "shot --route kiesel --time NaN --out p",
        "shot --camera 0 --route transfer --time 0 --out p",
        "bench --route kiesel --frames 0 --out b",
        "bench --acceptance --check",
        "shot --camera 0 --out p --pack-set live",
        "probe nope",
        "probe switch x",
        "bench --route night --route zoom --out b",
    ] {
        assert!(parse(input).is_err(), "{input}");
    }
}
#[test]
fn evaluates_recorded_pass_fail_and_missing_evidence() {
    use std::collections::BTreeMap;
    let fixtures = BTreeMap::from([
        (
            "u1-tests".into(),
            Json::parse(include_str!(
                "../src/universe/measure/acceptance/fixtures/conic.json"
            ))
            .unwrap(),
        ),
        (
            "e4-transfer".into(),
            Json::parse(include_str!(
                "../src/universe/measure/acceptance/fixtures/transfer.json"
            ))
            .unwrap(),
        ),
    ]);
    let report = universe::measure::acceptance::evaluate(&fixtures);
    let gates = report.get("gates").unwrap().as_array().unwrap();
    assert_eq!(gates.len(), 26);
    for (i, g) in gates.iter().enumerate() {
        assert_eq!(
            g.get("id").unwrap().as_str(),
            Some(format!("U{}", i + 1).as_str())
        );
        assert!(!g.get("threshold").unwrap().as_str().unwrap().is_empty());
    }
    for (n, status) in [(1, "pass"), (2, "not_measurable"), (18, "fail")] {
        assert_eq!(gates[n - 1].get("status").unwrap().as_str(), Some(status));
    }
    let mut partial = fixtures;
    if let Some(Json::Array(results)) = partial.get_mut("u1-tests") {
        results.pop();
    }
    assert_eq!(
        universe::measure::acceptance::evaluate(&partial)
            .at("gates.0.status")
            .and_then(Json::as_str),
        Some("not_measurable")
    );
}
#[test]
fn synthetic_image_metrics() {
    let mask = [false, true, false, true, true, false];
    assert_eq!(
        metrics::centroid(&mask, 3),
        Some(([7.0 / 6.0, 7.0 / 6.0], 3))
    );
    let l = [0.0, 0.2, 0.0, 0.8, 0.7, 0.0];
    assert_eq!(metrics::lit_fraction(&l, &mask, 0.5), Some(2.0 / 3.0));
    assert!((metrics::flux(&l, 0.05) - 1.4).abs() < 1e-12);
    assert_eq!(metrics::shimmer(&[1.0, 3.0]), Some((1.0, Some(0.5))));
    assert_eq!(metrics::luminance_step(&[0.0, 0.25, 1.0]), Some(0.75));
    assert_eq!(metrics::centroid(&[false; 6], 3), None);
}
#[test]
fn kiesel_600_frames_schema_3() {
    let _guard = GPU.lock().unwrap();
    if !adapter() {
        return;
    }
    let path = dir("kiesel").join("report.json");
    let cmd = cli::Command::Universe(E4Args {
        command: UniverseArgs::Bench {
            route: RouteName::Kiesel,
            check: false,
            frames: Some(600),
            out: path.clone(),
        },
        pack_set: Some(Pack::Live),
    });
    cp_app::run(&cmd, &mut Vec::new()).unwrap();
    let report = Json::parse(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(report.at("frames.count").and_then(Json::as_i64), Some(600));
    assert_eq!(report.at("schema").and_then(Json::as_i64), Some(3));
    assert_eq!(report.at("settle_count").and_then(Json::as_i64), Some(1));
    for (field, kind) in cp_app::bench::schema2::ROUTE_LAYOUT.iter().copied().chain([
        ("universe.grids.0.resident.mean", "number"),
        ("universe.grids.0.drawn_by_level", "array"),
        ("universe.grids.0.quantised_frames", "number"),
        ("universe.views.0.kind", "string"),
        ("universe.views.0.lag_share.p99", "number"),
        ("universe.frame_changes", "number"),
        ("universe.environment_changes", "number"),
        ("universe.scene_changes", "number"),
        ("universe.rebases", "number"),
        ("universe.undeclared_cuts", "number"),
        ("universe.declared_cuts", "number"),
        ("universe.hand_over", "array"),
        ("universe.cpu_us.sky_data.p99", "number"),
        ("universe.gpu_ms", "object"),
        ("universe.startup_ms", "number"),
        ("universe.timeline.0.F", "string"),
        ("universe.timeline.0.height_m", "number"),
        ("universe.timeline.0.resident", "number"),
        ("universe.stars_drawn.mean", "number"),
        ("universe.frame_submit_unix_ms", "array"),
        ("universe.frame_submit_unix_ms.0", "number"),
    ]) {
        assert_eq!(report.at(field).map(Json::kind), Some(kind), "{field}");
    }
    // §8.4, L33 (6): the wall-clock submission time of every route frame, paced at 60 Hz.
    let stamps: Vec<i64> = report
        .at("universe.frame_submit_unix_ms")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .map(|stamp| stamp.as_i64().unwrap())
        .collect();
    assert_eq!(stamps.len(), 600);
    assert!(stamps.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(
        stamps[599] - stamps[0] >= 9_900,
        "{} .. {}",
        stamps[0],
        stamps[599]
    );
}
fn decode(path: &Path) -> Vec<u8> {
    let mut r = png::Decoder::new(BufReader::new(
        fs::File::open(path).expect("open route shot"),
    ))
    .read_info()
    .expect("read PNG header");
    let mut image = vec![0; r.output_buffer_size().expect("bounded RGBA8 shot")];
    let info = r.next_frame(&mut image).expect("decode route shot");
    assert_eq!((info.width, info.height), (1920, 1080));
    image.truncate(info.buffer_size());
    image
}
#[test]
fn transfer_repeat() {
    let _guard = GPU.lock().unwrap();
    if !adapter() {
        return;
    }
    let d = dir("transfer");
    let source = ShotSource::Route {
        route: RouteName::Transfer,
        time_s: 1.0,
    };
    let [a, b] = ["a.png", "b.png"].map(|file| {
        let p = d.join(file);
        universe::run_command(
            &E4Args {
                command: UniverseArgs::Shot {
                    source: source.clone(),
                    out: p.clone(),
                },
                pack_set: Some(Pack::Live),
            },
            &mut Vec::new(),
        )
        .unwrap();
        p
    });
    let diff = cp_app::metrics::image_difference(&decode(&a), &decode(&b), 1920, 1080);
    eprintln!(
        "U23: {}/{} pixels, maximum channel difference {}, PNG byte-identical {}",
        diff.pixels,
        diff.total,
        diff.max_channel,
        fs::read(a).unwrap() == fs::read(b).unwrap()
    );
    assert!(diff.total > 0 && diff.share() <= 0.0005 && diff.max_channel <= 2);
}
#[test]
fn additional_moon_streams_for_120_frames() {
    use cp_app::{
        assets::Assets,
        shot::SHOT_FORMAT,
        stage,
        universe::{FrameControls, UniverseOptions, UniverseScene},
    };
    let _guard = GPU.lock().unwrap();
    if !adapter() {
        return;
    }
    let root = cp_app::content_check::default_pack_dir().unwrap();
    let copy = dir("extra-moon");
    fn copy_pack(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let path = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_pack(&entry.path(), &path)
            } else {
                fs::copy(entry.path(), path).unwrap();
            }
        }
    }
    copy_pack(&root, &copy);
    let path = copy.join("systems/home.toml");
    let text = fs::read_to_string(&path).unwrap();
    let moon = text
        .split("[[body]]")
        .find(|s| s.contains("key = \"cubeplanet:kiesel\""))
        .unwrap()
        .replace("cubeplanet:kiesel", "fixture:moon")
        .replace("120_000.0", "320_000.0");
    fs::write(path, format!("{text}\n[[body]]{moon}")).unwrap();
    let mut e = stage::Engine::new().unwrap();
    e.assets = Assets::load(&[copy]).unwrap();
    let g = stage::open_headless().unwrap();
    let mut r =
        stage::make_renderer(&g, &e.assets, &stage::renderer_config(&g, SHOT_FORMAT)).unwrap();
    let target = cp_render::headless::HeadlessTarget::new(&g, 320, 180, SHOT_FORMAT).unwrap();
    let mut scene = UniverseScene::load(
        &mut r,
        &g,
        &e,
        &UniverseOptions {
            mode: cp_stream::StreamMode::DETERMINISTIC,
            ..Default::default()
        },
    )
    .unwrap();
    let id = scene.system().find("fixture:moon").unwrap();
    let pose = scene.showcase(0).unwrap();
    scene.set_sample(&pose);
    scene.settle(&mut r, &g, target.size()).unwrap();
    for _ in 0..120 {
        scene
            .frame(
                &mut r,
                &g,
                target.view(),
                target.size(),
                &FrameControls {
                    dt_s: 1.0 / 60.0,
                    warp: 0,
                    fly: Default::default(),
                    route_sample: Some(pose.clone()),
                },
            )
            .unwrap();
        scene.streamer().validate().unwrap();
        assert_eq!(scene.stats().grids.len(), 9);
        assert!(
            scene
                .stats()
                .grids
                .iter()
                .any(|g| g.grid == cp_core::ids::GridId::Body(id))
        );
        r.wait_for_gpu(&g).unwrap();
    }
}

// A shared Cargo output directory can make the executable resolve a different
// base pack from the one used by the U23 canonical hash tests.
fn verify_home_system(root: &Path) {
    let identity = |base: &Path| {
        let path = base.join("systems/home.toml");
        let text = fs::read_to_string(&path).expect("read home.toml for the U23 identity check");
        cp_universe::SystemDef::from_toml(&text, &path)
            .expect("parse home.toml for the U23 identity check")
            .canonical_hash()
    };
    let expected = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base");
    assert_eq!(
        identity(root),
        identity(&expected),
        "High selected {}",
        root.display()
    );
}

fn high_moon_pack() -> PathBuf {
    fn copy(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create the High fixture directory");
        for entry in fs::read_dir(src).expect("read base pack directory") {
            let item = entry.expect("read base pack entry");
            let path = dst.join(item.file_name());
            if item.file_type().expect("inspect base pack entry").is_dir() {
                copy(&item.path(), &path);
            } else {
                fs::copy(item.path(), path).expect("copy base pack file");
            }
        }
    }
    let root =
        cp_app::content_check::default_pack_dir().expect("resolve base pack for the moon fixture");
    verify_home_system(&root);
    let dst = dir("high-extra-moon");
    copy(&root, &dst);
    let path = dst.join("systems/home.toml");
    let source = fs::read_to_string(&path).expect("read the copied home system");
    let moon = source
        .split("[[body]]")
        .find(|body| body.contains("key = \"cubeplanet:kiesel\""))
        .expect("find the original moon in the fixture")
        .replace("cubeplanet:kiesel", "fixture:moon")
        .replace("120_000.0", "320_000.0");
    fs::write(path, format!("{source}\n[[body]]{moon}")).expect("write the extended home system");
    dst
}

fn check_high_transfer_receipt(path: &Path) {
    let mut name = path.as_os_str().to_os_string();
    name.push(".json");
    let report =
        Json::parse(&fs::read_to_string(name).expect("read High transfer capture receipt"))
            .expect("parse High transfer capture receipt");
    let high = cp_app::settings::Settings::measurement(Some(cp_render::settings::Tier::High), None)
        .expect("resolve High capture settings");
    let expected = ShotSource::Route {
        route: RouteName::Transfer,
        time_s: 1.0,
    };
    assert_eq!(
        report.at("source").and_then(Json::as_str),
        Some(format!("{expected:?}").as_str())
    );
    assert_eq!(
        report.at("renderer").and_then(Json::as_str),
        Some("universe-e5")
    );
    assert_eq!(
        report.at("settings.tier").and_then(Json::as_str),
        Some("high")
    );
    assert_eq!(
        report.at("settings_hash").and_then(Json::as_str),
        Some(format!("{:016x}", high.fingerprint()).as_str())
    );
}

#[test]
fn u7_high_extra_moon_120_frames_under_the_gpu_lock() {
    use cp_app::{
        assets::Assets,
        settings::Settings,
        shot::SHOT_FORMAT,
        stage,
        universe::{FrameControls, UniverseOptions, UniverseScene, governor::Mode},
    };
    use cp_render::settings::Tier;
    let _guard = GPU.lock().expect("lock the U7 test GPU");
    if !adapter() {
        return;
    }
    let copy = high_moon_pack();
    let mut engine = stage::Engine::new().expect("open the engine for U7");
    engine.assets = Assets::load(&[copy]).expect("load the extended base pack");
    let gpu = stage::open_headless().expect("open the headless GPU for U7");
    let mut renderer = stage::make_renderer(
        &gpu,
        &engine.assets,
        &stage::renderer_config(&gpu, SHOT_FORMAT),
    )
    .expect("create the U7 universe renderer");
    let target = cp_render::headless::HeadlessTarget::new(&gpu, 320, 180, SHOT_FORMAT)
        .expect("allocate the U7 target");
    let mut scene = UniverseScene::load(
        &mut renderer,
        &gpu,
        &engine,
        &UniverseOptions {
            mode: cp_stream::StreamMode::DETERMINISTIC,
            ..Default::default()
        },
    )
    .expect("load the extended universe scene");
    let settings =
        Settings::measurement(Some(Tier::High), None).expect("resolve the High preset for U7");
    scene
        .configure_e5(&mut renderer, &gpu, settings, Mode::Deterministic)
        .expect("apply the High preset for U7");
    let id = scene
        .system()
        .find("fixture:moon")
        .expect("find the added moon");
    let sample = scene.showcase(0).expect("resolve the first showcase pose");
    scene.set_sample(&sample);
    scene
        .settle(&mut renderer, &gpu, target.size())
        .expect("settle the nine-grid system");
    let controls = FrameControls {
        dt_s: 1.0 / 60.0,
        warp: 0,
        fly: Default::default(),
        route_sample: Some(sample),
    };
    for _ in 0..120 {
        scene
            .frame(&mut renderer, &gpu, target.view(), target.size(), &controls)
            .expect("render the U7 fixture frame");
        scene
            .streamer()
            .validate()
            .expect("validate all stream grids");
        assert_eq!(renderer.render_settings(), settings.render);
        assert_eq!(scene.stats().grids.len(), 9);
        assert!(
            scene
                .stats()
                .grids
                .iter()
                .any(|g| g.grid == cp_core::ids::GridId::Body(id))
        );
        renderer
            .wait_for_gpu(&gpu)
            .expect("finish the U7 fixture frame");
    }
}

#[test]
fn u23_high_repeated_transfer_shots_under_the_gpu_lock() {
    use cp_render::settings::Tier;
    use options::{E5Args, E5Command, E5Route, E5Settings, E5ShotSource};
    let _guard = GPU.lock().expect("lock the U23 test GPU");
    if !adapter() {
        return;
    }
    verify_home_system(
        &cp_app::content_check::default_pack_dir().expect("resolve base pack for U23"),
    );
    let directory = dir("high-transfer");
    let source = E5ShotSource::Route {
        route: E5Route::Existing(RouteName::Transfer),
        time_s: 1.0,
    };
    let [a, b] = ["a.png", "b.png"].map(|file| {
        let out = directory.join(file);
        universe::run_e5(
            &E5Args {
                command: E5Command::Shot {
                    source,
                    out: out.clone(),
                },
                settings: E5Settings::Tier(Tier::High),
                scale: Default::default(),
                pack_set: None,
            },
            &mut Vec::new(),
        )
        .expect("capture the High transfer shot");
        check_high_transfer_receipt(&out);
        out
    });
    let diff = cp_app::metrics::image_difference(&decode(&a), &decode(&b), 1920, 1080);
    eprintln!(
        "U23 High: {}/{} pixels, maximum channel difference {}, PNG byte-identical {}",
        diff.pixels,
        diff.total,
        diff.max_channel,
        fs::read(a).expect("read the first High shot")
            == fs::read(b).expect("read the repeated High shot")
    );
    assert!(diff.total > 0 && diff.share() <= 0.0005 && diff.max_channel <= 2);
}

/// LICHT I6 with `--scale own`: Low renders at its 70 %, not only its receipt.
#[test]
fn own_scale_shot_renders_low_below_native_size_under_the_gpu_lock() {
    use cp_app::settings::ScalePolicy;
    use cp_render::settings::Tier;
    use options::{E5Args, E5Command, E5Route, E5Settings, E5ShotSource};
    let _guard = GPU.lock().expect("lock the own-scale test GPU");
    if !adapter() {
        return;
    }
    let directory = dir("own-scale");
    let [native, own] = [ScalePolicy::Native, ScalePolicy::Own].map(|scale| {
        let out = directory.join(format!("{}.png", scale.id()));
        let args = E5Args {
            command: E5Command::Shot {
                source: E5ShotSource::Route {
                    route: E5Route::Existing(RouteName::Forest),
                    time_s: 1.0,
                },
                out: out.clone(),
            },
            settings: E5Settings::Tier(Tier::Low),
            scale,
            pack_set: None,
        };
        universe::run_e5(&args, &mut Vec::new()).expect("capture the Low forest shot");
        let text = fs::read_to_string(directory.join(format!("{}.png.json", scale.id())))
            .expect("read the Low capture receipt");
        let receipt = Json::parse(&text).expect("parse the Low capture receipt");
        let expected = if scale == ScalePolicy::Own { 0.7 } else { 1. };
        let recorded = receipt.at("settings.render_scale").and_then(Json::as_f64);
        assert!((recorded.expect("recorded scale") - expected).abs() < 1e-6);
        assert_eq!(
            receipt.at("settings.scale_policy").is_some(),
            scale == ScalePolicy::Own
        );
        decode(&out)
    });
    let diff = cp_app::metrics::image_difference(&native, &own, 1920, 1080);
    eprintln!("Low at 70 %: {}/{} pixels differ", diff.pixels, diff.total);
    assert!(diff.share() > 0.01, "the scale did not reach the renderer");
}

/// GELAENDE.md §8: the scenes of E2 and E3 and E4's renderer read nothing of `content/base`, not
/// even its graphics tiers or clouds. The program runs beside a live pack whose files are all
/// broken, so a single read would end the command. Their built-in copies are reached only by the
/// same two readers.
#[test]
fn frozen_scenes_read_nothing_of_the_live_pack_under_the_gpu_lock() {
    fn copy(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create the pack directory");
        for entry in fs::read_dir(src).expect("read the frozen pack") {
            let entry = entry.expect("read a pack entry");
            let path = dst.join(entry.file_name());
            if entry.file_type().expect("inspect a pack entry").is_dir() {
                copy(&entry.path(), &path);
            } else {
                fs::copy(entry.path(), path).expect("copy a pack file");
            }
        }
    }
    fn break_files(dir: &Path) {
        for entry in fs::read_dir(dir).expect("read the live copy") {
            let path = entry.expect("read a live entry").path();
            if path.is_dir() {
                break_files(&path);
            } else {
                fs::write(path, "broken on purpose =").expect("break a live file");
            }
        }
    }
    let _guard = GPU.lock().expect("lock the frozen pack test GPU");
    if !adapter() {
        return;
    }
    let root = dir("broken-live-pack");
    let frozen = cp_app::content_check::pack_dir(Pack::Frozen).expect("find the frozen pack");
    copy(&frozen, &root.join("content/frozen/e4"));
    copy(&frozen, &root.join("content/base"));
    break_files(&root.join("content/base"));
    let program = root.join(format!("cpe{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_cpe"), &program).expect("copy the program beside the packs");
    let run = |line: &str| {
        std::process::Command::new(&program)
            .args(line.split_whitespace())
            .current_dir(&root)
            .output()
            .expect("start the program")
    };
    for line in [
        "shot --scene structures --width 320 --height 180 --out e2.png",
        "shot --scene cube --width 320 --height 180 --out e3.png",
        "universe shot --camera 0 --out e4.png",
    ] {
        let output = run(line);
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{line}: {log}");
    }
    // The trap works: the game and the override do read the live pack.
    for line in [
        "universe shot --camera 0 --e5 --out live.png",
        "universe shot --camera 0 --e5 --pack-set frozen --out live.png",
        "universe shot --camera 0 --pack-set live --out live.png",
    ] {
        let output = run(line);
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{line} ignored the broken pack");
        assert!(!log.contains("panicked"), "{line}: {log}");
    }
    fs::remove_dir_all(root).expect("remove the broken pack");
}

#[test]
fn high_measurements_use_the_u23_home_system() {
    let root = cp_app::content_check::default_pack_dir().expect("resolve the active base pack");
    verify_home_system(&root);
}
