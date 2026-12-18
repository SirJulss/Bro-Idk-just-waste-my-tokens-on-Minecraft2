//! WP-U6: exercise dispatch, the serialized report and pixel measurements.
#![allow(clippy::print_stderr)] // Acceptance archives adapter skips and the measured U23 pixel differences.
use cp_app::{
    cli,
    json::Json,
    universe::{
        self,
        measure::metrics,
        options::{self, ProbeName, RouteName, ShotSource, UniverseArgs},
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
    let cmd = cli::Command::Universe(UniverseArgs::Bench {
        route: RouteName::Kiesel,
        check: false,
        frames: Some(600),
        out: path.clone(),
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
            &UniverseArgs::Shot {
                source: source.clone(),
                out: p.clone(),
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
