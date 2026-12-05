//! The binary `cpe` run as a user runs it: arguments in, exit code, stdout, stderr and files
//! out.

// cp-app is the crate that prints (contract 2.6); a skipped test says so on stderr.
#![allow(clippy::print_stderr)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use cp_app::bench::schema2::{ROUTE_LAYOUT, check_layout};
use cp_app::json::Json;
use cp_content::Registry;

/// Runs `cpe` with `args` and without the environment variables that change its behaviour.
fn cpe(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cpe"))
        .args(args)
        .env_remove("CP_LOG")
        .env_remove("CP_BACKEND")
        .env_remove("CP_DXC")
        .output()
        .expect("cpe starts")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A fresh directory below cargo's scratch directory for this test.
fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cp-app-{test}-{}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("a stale scratch directory can be removed");
    }
    fs::create_dir_all(&dir).expect("the scratch directory can be created");
    dir
}

/// `engine/content/base`; CARGO_MANIFEST_DIR is `engine/crates/cp-app`.
fn base_pack() -> PathBuf {
    let engine = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate lies two levels below the workspace");
    engine.join("content").join("base")
}

#[test]
fn without_arguments_and_with_help_the_usage_is_printed() {
    let plain = cpe(&[]);
    assert_eq!(plain.status.code(), Some(0));
    let text = stdout(&plain);
    for synopsis in [
        "cpe caps [--out <file.md>] [--json <file.json>]",
        "cpe proctex-sheet --out <file.png>",
        "cpe content-check [--pack <dir>]...",
        "cpe run [--scene <name>]",
        "cpe shot --scene <name> --out <file.png>",
        "cpe bench --scene <name> --out <file.json>",
        "cpe probe holes|pop|silhouette",
        "cpe record --scene cube --route <name> --fps <n> --from <s> --to <s>",
    ] {
        assert!(text.contains(synopsis), "{synopsis}\n{text}");
    }
    for spelling in [&["--help"][..], &["-h"], &["help"]] {
        let output = cpe(spelling);
        assert_eq!(output.status.code(), Some(0), "{spelling:?}");
        assert_eq!(stdout(&output), text, "{spelling:?}");
    }
    let one = cpe(&["proctex-sheet", "--help"]);
    assert_eq!(one.status.code(), Some(0));
    assert!(stdout(&one).contains("--scale <n>"));
}

#[test]
fn bad_command_lines_fail_with_exit_code_2_and_a_message() {
    for args in [
        &["frobnicate"][..],
        &["--verbose"],
        &["caps", "--md", "x.md"],
        &["caps", "--out"],
        &["proctex-sheet"],
        &["proctex-sheet", "--out", "x.png", "--size", "20"],
        &["proctex-sheet", "--out", "x.png", "--scale", "many"],
        &["content-check", "extra"],
        &["help", "frobnicate"],
        &["run", "--scene", "moon"],
        &["shot", "--scene", "hills"],
        &[
            "shot", "--scene", "hills", "--out", "x.png", "--view", "pretty",
        ],
        &["bench", "--out", "x.json"],
        &["bench", "--scene", "cube", "--out", "x.json"],
        &[
            "bench", "--scene", "cube", "--route", "flight", "--hiz", "maybe", "--out", "x.json",
        ],
        &[
            "bench", "--scene", "hills", "--route", "flight", "--out", "x.json",
        ],
        &["shot", "--scene", "cube", "--time", "3", "--out", "x.png"],
        &["run", "--route", "flight"],
        &["probe"],
        &["probe", "cracks"],
        &["probe", "silhouette", "--route", "flight"],
        &[
            "record", "--scene", "cube", "--route", "edge", "--fps", "24", "--from", "0", "--to",
            "1", "--out", "x",
        ],
        &[
            "record", "--scene", "hills", "--route", "edge", "--fps", "30", "--from", "0", "--to",
            "1", "--out", "x",
        ],
    ] {
        let output = cpe(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(stdout(&output).is_empty(), "{args:?}");
        let message = stderr(&output);
        assert!(message.starts_with("error: "), "{args:?}: {message}");
        assert!(!message.contains("panicked"), "{args:?}: {message}");
    }
}

#[test]
fn proctex_sheet_writes_the_contact_sheet() {
    let dir = scratch("sheet");
    let path = dir.join("nested").join("sheet.png");
    let path_text = path.to_str().expect("a Unicode path");
    let output = cpe(&["proctex-sheet", "--out", path_text, "--scale", "1"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("wrote"));

    let (width, height, pixels) = cp_proctex::contact_sheet(16, 1);
    let file = fs::File::open(&path).expect("the sheet exists");
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .expect("a PNG header");
    let mut decoded = vec![0; reader.output_buffer_size().expect("a buffer size")];
    let info = reader.next_frame(&mut decoded).expect("PNG pixels");
    assert_eq!((info.width, info.height), (width, height));
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert!(decoded[..info.buffer_size()] == pixels[..], "pixels differ");
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

#[test]
fn content_check_passes_on_the_base_pack() {
    let output = cpe(&["content-check"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    let registry = Registry::load(&[base_pack().as_path()]).expect("the base pack loads");
    assert!(
        text.contains(&format!("content hash: {:#018x}", registry.content_hash())),
        "{text}"
    );
    assert!(
        text.contains(&format!("{:<14}{}\n", "states:", registry.state_count())),
        "{text}"
    );
    for material in registry.materials() {
        assert!(text.contains(&material.key), "{}", material.key);
    }
    // Naming the base pack explicitly gives the same report.
    let pack = base_pack();
    let explicit = cpe(&["content-check", "--pack", pack.to_str().expect("Unicode")]);
    assert_eq!(explicit.status.code(), Some(0), "{}", stderr(&explicit));
    let hash_line = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("content hash:"))
            .map(str::to_owned)
    };
    assert_eq!(hash_line(&stdout(&explicit)), hash_line(&text));
}

#[test]
fn content_check_fails_when_a_texture_cannot_be_made() {
    let dir = scratch("broken-pack");
    let pack = dir.join("broken");
    fs::create_dir_all(pack.join("textures")).expect("a pack directory");
    fs::write(
        pack.join("pack.toml"),
        "format = 1\nname = \"broken\"\nversion = \"1.0\"\n",
    )
    .expect("pack.toml");
    // Overrides two textures of the base pack: one with a recipe that does not exist, one
    // with a variant its recipe does not know.
    fs::write(
        pack.join("textures").join("broken.toml"),
        "[[texture]]\nkey = \"cubeplanet:stone\"\nprovenance = \"own\"\n\
         procedural = { recipe = \"no_such_recipe\", seed = 1 }\n\n\
         [[texture]]\nkey = \"cubeplanet:ore_coal\"\nprovenance = \"own\"\n\
         procedural = { recipe = \"ore\", seed = 1, params = { style = \"bubbles\" } }\n",
    )
    .expect("a texture file");
    let base = base_pack();
    let output = cpe(&[
        "content-check",
        "--pack",
        base.to_str().expect("Unicode"),
        "--pack",
        pack.to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    let message = stderr(&output);
    assert!(message.contains("2 of"), "{message}");
    assert!(message.contains("`cubeplanet:stone`"), "{message}");
    assert!(message.contains("no_such_recipe"), "{message}");
    assert!(message.contains("`cubeplanet:ore_coal`"), "{message}");
    assert!(message.contains("bubbles"), "{message}");
    assert!(stdout(&output).is_empty());

    // A pack that does not load at all fails as well.
    let missing = dir.join("missing");
    let output = cpe(&[
        "content-check",
        "--pack",
        missing.to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("do not load"),
        "{}",
        stderr(&output)
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

#[test]
fn proctex_sheet_with_a_pack_shows_the_pack_textures() {
    let dir = scratch("pack-sheet");
    let path = dir.join("pack.png");
    let pack = base_pack();
    let output = cpe(&[
        "proctex-sheet",
        "--pack",
        pack.to_str().expect("Unicode"),
        "--scale",
        "4",
        "--out",
        path.to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let (width, height, pixels) = decode(&path);
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
    // Not the contact sheet of the recipes: a different image.
    let (sheet_width, sheet_height, _) = cp_proctex::contact_sheet(16, 4);
    assert_ne!((width, height), (sheet_width, sheet_height));
    // A pack that does not load fails.
    let missing = dir.join("missing");
    let output = cpe(&[
        "proctex-sheet",
        "--pack",
        missing.to_str().expect("Unicode"),
        "--out",
        path.to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("do not load"),
        "{}",
        stderr(&output)
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Width, height and pixels of a PNG file.
fn decode(path: &Path) -> (u32, u32, Vec<u8>) {
    let file = fs::File::open(path).expect("the image exists");
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .expect("a PNG header");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a buffer size")];
    let info = reader.next_frame(&mut pixels).expect("PNG pixels");
    pixels.truncate(info.buffer_size());
    (info.width, info.height, pixels)
}

/// True when the run failed for want of a GPU; the test then skips (contract 2.7).
fn skipped_without_gpu(output: &Output, test: &str) -> bool {
    if output.status.code() == Some(0) {
        return false;
    }
    let message = stderr(output);
    if message.contains("no GPU adapter found") {
        eprintln!("{test}: skipped: no GPU adapter ({message})");
        return true;
    }
    false
}

/// Needs a GPU adapter. Small shots of every scene: a PNG of the asked size, sRGB-tagged, with
/// content.
#[test]
fn shots_of_every_scene_are_written_as_srgb_png() {
    let dir = scratch("shots");
    for (scene, camera) in [("structures", "1"), ("calib", "4"), ("hills", "2")] {
        let path = dir.join(format!("{scene}.png"));
        let output = cpe(&[
            "shot",
            "--scene",
            scene,
            "--camera",
            camera,
            "--width",
            "320",
            "--height",
            "180",
            "--out",
            path.to_str().expect("Unicode"),
        ]);
        if skipped_without_gpu(&output, "shots_of_every_scene_are_written_as_srgb_png") {
            return;
        }
        assert_eq!(
            output.status.code(),
            Some(0),
            "{scene}: {}",
            stderr(&output)
        );
        assert!(stdout(&output).contains("wrote"), "{}", stdout(&output));
        // The measured criteria of the image follow on a line of their own.
        assert!(
            stdout(&output).contains("\nimage: colourfulness "),
            "{}",
            stdout(&output)
        );
        let bytes = fs::read(&path).expect("the shot exists");
        assert!(bytes.windows(4).any(|window| window == b"sRGB"), "{scene}");
        let (width, height, pixels) = decode(&path);
        assert_eq!((width, height), (320, 180), "{scene}");
        let mut colours: Vec<&[u8]> = pixels.chunks(4).collect();
        colours.sort_unstable();
        colours.dedup();
        assert!(colours.len() > 20, "{scene}: {} colours", colours.len());
    }
    // An unknown camera is a failure with a message, not a panic.
    let output = cpe(&[
        "shot",
        "--scene",
        "structures",
        "--camera",
        "9",
        "--out",
        dir.join("none.png").to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("has no camera 9"),
        "{}",
        stderr(&output)
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Needs a GPU adapter. The two evening shots of the beauty review (the valley and the shore
/// cameras of the hills under a sun 8 degrees high in the west-south-west) keep their shadows
/// readable: less than 5 percent of the pixels are dark and over-saturated (mud olive; 37
/// percent of the valley shot were in round 3 of the review of E2) and less than 5 percent
/// near black (15 percent of the shore shot were).
#[test]
fn evening_shots_keep_their_shadows_readable() {
    let dir = scratch("evening");
    for camera in ["0", "2"] {
        let path = dir.join(format!("evening-{camera}.png"));
        let output = cpe(&[
            "shot",
            "--scene",
            "hills",
            "--camera",
            camera,
            "--sun",
            "8,250",
            "--width",
            "320",
            "--height",
            "180",
            "--out",
            path.to_str().expect("Unicode"),
        ]);
        if skipped_without_gpu(&output, "evening_shots_keep_their_shadows_readable") {
            return;
        }
        assert_eq!(
            output.status.code(),
            Some(0),
            "camera {camera}: {}",
            stderr(&output)
        );
        let (width, height, pixels) = decode(&path);
        let metrics = cp_app::metrics::ImageMetrics::measure(width, height, &pixels);
        assert!(
            metrics.dark_saturated < 0.05 && metrics.very_dark < 0.05,
            "camera {camera}: {metrics}"
        );
    }
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Benchmarks refuse to measure a debug build; in a release test run this test has nothing to
/// check.
#[test]
fn bench_refuses_debug_builds() {
    if !cfg!(debug_assertions) {
        return;
    }
    let dir = scratch("bench");
    let path = dir.join("bench.json");
    let output = cpe(&[
        "bench",
        "--scene",
        "calib",
        "--out",
        path.to_str().expect("Unicode"),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("release builds only"),
        "{}",
        stderr(&output)
    );
    assert!(!path.exists());
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Needs a GPU adapter; without one the test only checks that the failure is reported and
/// returns (contract 2.7).
#[test]
fn caps_prints_and_saves_the_report() {
    let dir = scratch("caps");
    let markdown = dir.join("caps.md");
    let json = dir.join("caps.json");
    let output = cpe(&[
        "caps",
        "--out",
        markdown.to_str().expect("Unicode"),
        "--json",
        json.to_str().expect("Unicode"),
    ]);
    if output.status.code() != Some(0) {
        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(1), "{message}");
        assert!(message.contains("no GPU adapter found"), "{message}");
        eprintln!("skipped: no GPU adapter ({message})");
        return;
    }
    let printed = stdout(&output);
    assert!(printed.starts_with("# GPU capability report"));
    assert_eq!(fs::read_to_string(&markdown).expect("caps.md"), printed);
    let json_text = fs::read_to_string(&json).expect("caps.json");
    assert!(json_text.contains("\"schema\": 2"), "{json_text}");
    assert!(json_text.contains("\"draw_path\""));
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// The JSON report at `path`.
fn report(path: &Path) -> Json {
    let text = fs::read_to_string(path).expect("the report exists");
    Json::parse(&text).expect("the report is valid JSON")
}

/// A number of a report.
fn number(report: &Json, path: &str) -> f64 {
    report
        .at(path)
        .and_then(Json::as_f64)
        .unwrap_or_else(|| panic!("`{path}` is missing"))
}

/// Needs a GPU adapter and a release build (benchmarks refuse debug builds). The paced
/// real-time bench of 600 frames of `lowpass` writes a report with every field of schema 2.
#[test]
fn the_cube_bench_writes_a_valid_schema_2_report() {
    if cfg!(debug_assertions) {
        eprintln!(
            "the_cube_bench_writes_a_valid_schema_2_report: skipped: benchmarks measure release \
             builds only (run `cargo test -p cp-app --release`)"
        );
        return;
    }
    let dir = scratch("cube-bench");
    let path = dir.join("lowpass.json");
    let output = cpe(&[
        "bench",
        "--scene",
        "cube",
        "--route",
        "lowpass",
        "--frames",
        "600",
        "--out",
        path.to_str().expect("Unicode"),
    ]);
    if skipped_without_gpu(&output, "the_cube_bench_writes_a_valid_schema_2_report") {
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("lowpass: 600 frames"), "{text}");
    let report = report(&path);
    check_layout(&report, ROUTE_LAYOUT).expect("the report has the layout of schema 2");
    assert_eq!(number(&report, "schema"), 2.0);
    assert_eq!(number(&report, "frames.count"), 600.0);
    assert!(number(&report, "stream.resident.max") > 0.0);
    assert!(number(&report, "stream.resident.max") <= 5_500.0);
    assert_eq!(
        report
            .at("timeline")
            .and_then(Json::as_array)
            .map(<[Json]>::len),
        Some(20)
    );
    eprintln!(
        "lowpass 600 frames: frame_ms p99 {:.2} ms (max {:.2}), GPU p99 {:.2} ms, CPU p99 {:.2} \
         ms, resident max {:.0}, in-frustum max {:.0}, chunks/s mean {:.0}, lag p99 {:.4}",
        number(&report, "frames.frame_ms.p99"),
        number(&report, "frames.frame_ms.max"),
        number(&report, "frames.gpu_total_ms.p99"),
        number(&report, "frames.cpu_frame_ms.p99"),
        number(&report, "stream.resident.max"),
        number(&report, "stream.in_frustum.max"),
        number(&report, "stream.chunks_per_s.mean"),
        number(&report, "stream.lag.share_p99"),
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Needs a GPU adapter. Two processes that shoot `lowpass` at 42 s (a deterministic replay of
/// the 8 s before it) write identical PNG bytes (gate A16).
#[test]
fn two_route_shots_at_42_s_are_identical() {
    let dir = scratch("cube-shots");
    let mut images = Vec::new();
    for run in 0..2 {
        let path = dir.join(format!("lowpass-{run}.png"));
        let output = cpe(&[
            "shot",
            "--scene",
            "cube",
            "--route",
            "lowpass",
            "--time",
            "42",
            "--width",
            "320",
            "--height",
            "180",
            "--out",
            path.to_str().expect("Unicode"),
        ]);
        if skipped_without_gpu(&output, "two_route_shots_at_42_s_are_identical") {
            return;
        }
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        assert!(
            stdout(&output).contains("cube route `lowpass` t = 42 s"),
            "{}",
            stdout(&output)
        );
        images.push(fs::read(&path).expect("the shot exists"));
    }
    let (width, height, pixels) = decode(&dir.join("lowpass-0.png"));
    assert_eq!((width, height), (320, 180));
    let mut colours: Vec<&[u8]> = pixels.chunks(4).collect();
    colours.sort_unstable();
    colours.dedup();
    assert!(colours.len() > 20, "{} colours", colours.len());
    if images[0] != images[1] {
        let (_, _, second) = decode(&dir.join("lowpass-1.png"));
        let diff = cp_app::metrics::image_difference(&pixels, &second, width, height);
        panic!("the two shots differ: {diff:?}");
    }
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Width and height in the baseline frame header (SOF0) of a JPEG file.
fn jpeg_size(bytes: &[u8]) -> Option<(u16, u16)> {
    let mut at = 2;
    while at + 4 <= bytes.len() && bytes[at] == 0xFF {
        let marker = bytes[at + 1];
        let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
        if marker == 0xC0 {
            let body = bytes.get(at + 4..at + 2 + length)?;
            return Some((
                u16::from_be_bytes([body[3], body[4]]),
                u16::from_be_bytes([body[1], body[2]]),
            ));
        }
        at += 2 + length;
    }
    None
}

/// Needs a GPU adapter. A recording of three frames at a tiny size writes `frame_00001.jpg` to
/// `frame_00003.jpg` (baseline JPEGs of that size, a new image each as the camera flies on)
/// and `record.json`, nothing else; a second recording into the same directory is refused
/// before it starts and leaves the frames alone.
#[test]
fn a_recording_writes_three_numbered_jpeg_frames() {
    let dir = scratch("record");
    let out = dir.join("clip");
    let args = [
        "record",
        "--scene",
        "cube",
        "--route",
        "edge",
        "--fps",
        "30",
        "--from",
        "30",
        "--to",
        "30.1",
        "--width",
        "64",
        "--height",
        "36",
        "--out",
        out.to_str().expect("Unicode"),
    ];
    let output = cpe(&args);
    if skipped_without_gpu(&output, "a_recording_writes_three_numbered_jpeg_frames") {
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stdout(&output).starts_with("wrote 3 frames (frame_00001.jpg to frame_00003.jpg)"),
        "{}",
        stdout(&output)
    );
    let mut names: Vec<String> = fs::read_dir(&out)
        .expect("the clip's directory")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "frame_00001.jpg",
            "frame_00002.jpg",
            "frame_00003.jpg",
            "record.json"
        ]
    );
    let frames: Vec<Vec<u8>> = names[..3]
        .iter()
        .map(|name| fs::read(out.join(name)).expect("a frame"))
        .collect();
    for (name, frame) in names.iter().zip(&frames) {
        assert_eq!(&frame[..4], [0xFF, 0xD8, 0xFF, 0xE0], "{name}: SOI, JFIF");
        assert_eq!(&frame[frame.len() - 2..], [0xFF, 0xD9], "{name}: EOI");
        assert_eq!(jpeg_size(frame), Some((64, 36)), "{name}");
    }
    // 200 m/s along the edge: every frame is a new image.
    assert_ne!(frames[0], frames[1]);
    assert_ne!(frames[1], frames[2]);
    let manifest = report(&out.join("record.json"));
    assert_eq!(number(&manifest, "frames"), 3.0);
    assert_eq!(number(&manifest, "fps"), 30.0);
    assert_eq!(number(&manifest, "from_s"), 30.0);
    assert_eq!(manifest.at("route").and_then(Json::as_str), Some("edge"));
    let bytes: usize = frames.iter().map(Vec::len).sum();
    assert_eq!(number(&manifest, "jpeg.bytes"), bytes as f64);
    let again = cpe(&args);
    assert_eq!(again.status.code(), Some(1), "{}", stderr(&again));
    assert!(
        stderr(&again).contains("already holds 3 frames"),
        "{}",
        stderr(&again)
    );
    assert_eq!(
        fs::read(out.join("frame_00001.jpg")).expect("the first frame is still there"),
        frames[0]
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}

/// Needs a GPU adapter. The holes probe over the first second of `lowpass` finds no crack, and
/// with its test switch that draws no wall quads it finds the cracks of the LOD borders.
#[test]
fn the_holes_probe_finds_cracks_only_without_walls() {
    let dir = scratch("holes");
    let mut found = Vec::new();
    for switch in [false, true] {
        let path = dir.join(format!("holes-{switch}.json"));
        let mut args = vec![
            "probe",
            "holes",
            "--route",
            "lowpass",
            "--frames",
            "61",
            "--width",
            "960",
            "--height",
            "540",
            "--out",
            path.to_str().expect("Unicode"),
        ];
        if switch {
            args.push("--test-no-walls");
        }
        let output = cpe(&args);
        if skipped_without_gpu(&output, "the_holes_probe_finds_cracks_only_without_walls") {
            return;
        }
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        let report = report(&path);
        assert_eq!(number(&report, "totals.frames_checked"), 3.0);
        let magenta = number(&report, "totals.magenta_pixels");
        let enclosed = number(&report, "totals.enclosed_background_pixels");
        eprintln!(
            "holes on the first second of lowpass{}: {magenta} magenta, {enclosed} enclosed \
             background pixels",
            if switch { " without walls" } else { "" }
        );
        found.push(magenta + enclosed);
    }
    assert_eq!(found[0], 0.0, "the streamed cut has cracks");
    assert!(
        found[1] > 0.0,
        "without walls the probe must find the LOD borders' cracks"
    );
    fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
}
