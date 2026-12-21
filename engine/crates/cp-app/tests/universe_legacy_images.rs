//! U11 release gate. E2_REFERENCE and E3_REFERENCE contain the same-session
//! L15 reference images from d4f65059, rendered with the same backend and settle.

use std::{
    env, fs,
    io::BufReader,
    path::{Path, PathBuf},
    process::Command,
};

fn cube_reference(dir: &Path, camera: usize) -> PathBuf {
    let standard = dir.join(format!("{camera:02}-cube.png"));
    if standard.is_file() {
        return standard;
    }
    // Older showcase exports use the camera's title after its number.
    let prefix = format!("{camera:02}-");
    let mut candidates = fs::read_dir(dir)
        .expect("read E3_REFERENCE")
        .map(|e| e.expect("read cube reference entry").path())
        .filter(|p| {
            p.extension().is_some_and(|ext| ext == "png")
                && p.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
        });
    let reference = candidates.next().expect("numbered cube reference");
    assert!(
        candidates.next().is_none(),
        "ambiguous cube reference {camera}"
    );
    reference
}

fn pixels(path: &Path) -> (u32, u32, Vec<u8>) {
    let file =
        BufReader::new(fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())));
    let mut reader = png::Decoder::new(file).read_info().expect("PNG header");
    let mut data = vec![0; reader.output_buffer_size().expect("bounded showcase image")];
    let info = reader.next_frame(&mut data).expect("PNG pixels");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    data.truncate(info.buffer_size());
    (info.width, info.height, data)
}

#[test]
#[allow(clippy::print_stderr)] // Archive the measured error for every camera, including successes.
#[ignore = "release showcase, needs the L15 E2/E3 reference images and matching GPU backend"]
fn u11_inactive_showcases() {
    compare_showcases(false);
}

#[test]
#[ignore = "I14: release GPU comparison against all 31 backend-matched L15 references"]
fn i14_live_inactive_showcases() {
    compare_showcases(true);
}

#[allow(clippy::print_stderr)]
fn compare_showcases(live: bool) {
    if cfg!(debug_assertions) {
        panic!("showcase comparisons require release");
    }
    let e2 = env::var_os("E2_REFERENCE").expect("E2_REFERENCE");
    let e3 = env::var_os("E3_REFERENCE").expect("E3_REFERENCE");
    let gate = if live { "I14" } else { "U11" };
    let out = env::temp_dir().join(format!("cpe-{gate}-{}", std::process::id()));
    fs::create_dir_all(&out).expect("create comparison directory");
    // Pin one executable for all cameras even if the workspace is rebuilt during the gate.
    let binary = out.join(format!("cpe{}", env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_cpe"), &binary).expect("pin the renderer executable");
    let mut failures = Vec::new();
    for (scene, cameras) in [("hills", 8), ("structures", 3), ("cube", 20)] {
        for camera in 0..cameras {
            let name = format!("{scene}-{camera}");
            let reference = if scene == "cube" {
                cube_reference(Path::new(&e3), camera)
            } else {
                Path::new(&e2).join(format!("{name}-cur.png"))
            };
            let path = out.join(format!("{name}.png"));
            let (width, height, expected) = pixels(&reference);
            let mut command = Command::new(&binary);
            command.env_remove("CP_DXC").env_remove("CP_E4_I14_SHOTS");
            if live {
                command.env("CP_E4_I14_SHOTS", "1");
            }
            let result = command
                .env("CP_LOG", "info")
                .env(
                    "CP_BACKEND",
                    env::var_os("CP_BACKEND").unwrap_or_else(|| "vulkan".into()),
                )
                .args([
                    "shot",
                    "--scene",
                    scene,
                    "--camera",
                    &camera.to_string(),
                    "--width",
                    &width.to_string(),
                    "--height",
                    &height.to_string(),
                    "--out",
                ])
                .arg(&path)
                .output()
                .expect("run showcase renderer");
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(result.status.success(), "{name}: {} {log}", result.status);
            assert_eq!(
                log.contains("I14: live renderer, universe inactive"),
                live,
                "{name}: wrong shot renderer: {log}"
            );
            assert!(
                log.contains("content pack: frozen"),
                "{name}: the references belong to the frozen pack: {log}"
            );
            let (w, h, actual) = pixels(&path);
            assert_eq!((w, h), (width, height));
            let byte_identical = fs::read(&reference).expect("read reference PNG")
                == fs::read(&path).expect("read rendered PNG");
            let mut changed = 0;
            let mut max = 0;
            for (a, b) in actual
                .as_chunks::<4>()
                .0
                .iter()
                .zip(expected.as_chunks::<4>().0)
            {
                changed += usize::from(a != b);
                for (a, b) in a.iter().zip(b) {
                    max = max.max(a.abs_diff(*b));
                }
            }
            eprintln!(
                "{name}: {changed}/{} pixels, maximum channel difference {max}, PNG byte-identical {byte_identical}",
                width * height
            );
            if changed * 2000 > expected.len() / 4 || max > 2 {
                failures.push(name);
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{gate} failures {failures:?}, images in {}",
        out.display()
    );
    fs::remove_dir_all(out).expect("remove successful comparison directory");
}
