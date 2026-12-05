//! U11 release gate. E2_REFERENCE and E3_REFERENCE contain the same-session
//! L15 reference images from d4f65059, rendered with the same backend and settle.

use std::{env, fs, io::BufReader, path::Path, process::Command};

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
    let e2 = env::var_os("E2_REFERENCE").expect("E2_REFERENCE");
    let e3 = env::var_os("E3_REFERENCE").expect("E3_REFERENCE");
    let out = env::temp_dir().join(format!("cpe-u11-{}", std::process::id()));
    fs::create_dir_all(&out).unwrap();
    // Pin one executable for all cameras even if the workspace is rebuilt during the gate.
    let binary = out.join(format!("cpe{}", env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_cpe"), &binary).unwrap();
    let mut failures = Vec::new();
    for (scene, cameras) in [("hills", 8), ("structures", 3), ("cube", 20)] {
        for camera in 0..cameras {
            let name = format!("{scene}-{camera}");
            let reference = if scene == "cube" {
                let prefix = format!("{camera:02}-");
                fs::read_dir(&e3)
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| {
                        p.extension().is_some_and(|ext| ext == "png")
                            && p.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with(&prefix)
                    })
                    .expect("numbered cube reference")
            } else {
                Path::new(&e2).join(format!("{name}-cur.png"))
            };
            let path = out.join(format!("{name}.png"));
            let (width, height, expected) = pixels(&reference);
            let status = Command::new(&binary)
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
                .status()
                .unwrap();
            assert!(status.success(), "{name}: {status}");
            let (w, h, actual) = pixels(&path);
            assert_eq!((w, h), (width, height));
            let byte_identical = fs::read(&reference).unwrap() == fs::read(&path).unwrap();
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
        "U11 failures {failures:?}, images in {}",
        out.display()
    );
    fs::remove_dir_all(out).unwrap();
}
