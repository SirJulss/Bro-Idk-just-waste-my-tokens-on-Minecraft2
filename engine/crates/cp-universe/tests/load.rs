//! System files on disk: directory loading, file order, duplicates and I/O errors with real
//! paths.

use std::fs;
use std::path::{Path, PathBuf};

use cp_universe::{SystemDef, UniverseError, load_systems};

/// A directory below cargo's scratch directory for integration tests, removed again on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// `test` must be unique among the tests of this file; the process id keeps concurrent
    /// runs of the test binary apart.
    fn new(test: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cp-universe-{test}-{}", std::process::id()));
        if path.exists() {
            fs::remove_dir_all(&path).expect("a stale test directory can be removed");
        }
        fs::create_dir_all(&path).expect("the test directory can be created");
        Self { path }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, bytes).expect("the file can be written");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A minimal system file: one star.
fn star_system(key: &str) -> String {
    format!(
        "[system]\nkey = \"{key}\"\ndisplay_name = \"Test\"\n\n[[body]]\nkey = \"test:star\"\n\
         display_name = \"Star\"\nkind = \"star\"\nradius_m = 1000.0\n\
         surface_gravity_m_s2 = 10.0\nrotation_period_s = 100.0\naxial_tilt_deg = 0.0\n"
    )
}

#[test]
fn a_directory_loads_in_file_name_order() {
    let dir = TempDir::new("order");
    dir.write("b.toml", star_system("test:second").as_bytes());
    dir.write("a.toml", star_system("test:first").as_bytes());
    dir.write("notes.txt", b"not a system");
    fs::create_dir_all(dir.path.join("sub.toml")).unwrap();
    let systems = load_systems(&dir.path).unwrap();
    let keys: Vec<&str> = systems.iter().map(SystemDef::key).collect();
    assert_eq!(keys, ["test:first", "test:second"]);
    assert_eq!(systems[0].body_count(), 1);
}

#[test]
fn duplicate_system_keys_are_rejected() {
    let dir = TempDir::new("duplicate");
    let first = dir.write("a.toml", star_system("test:same").as_bytes());
    let second = dir.write("b.toml", star_system("test:same").as_bytes());
    match load_systems(&dir.path).unwrap_err() {
        UniverseError::DuplicateSystem {
            key,
            file,
            first_file,
        } => {
            assert_eq!(key, "test:same");
            assert_eq!(file, second);
            assert_eq!(first_file, first);
        }
        other => panic!("expected a duplicate, got {other}"),
    }
}

#[test]
fn errors_name_the_real_file() {
    let dir = TempDir::new("errors");
    let broken = dir.write(
        "broken.toml",
        star_system("test:x")
            .replace("radius_m = 1000.0", "radius_m = -1.0")
            .as_bytes(),
    );
    let error = load_systems(&dir.path).unwrap_err();
    let text = error.to_string();
    assert!(
        text.starts_with(&format!("{}:9: ", broken.display())),
        "{text}"
    );
    assert!(
        text.contains("body `test:star`: `radius_m`: must be positive"),
        "{text}"
    );
    // Not UTF-8, not there.
    let invalid = dir.write("invalid.toml", &[0xff, 0xfe, 0x00]);
    assert!(matches!(
        SystemDef::load(&invalid),
        Err(UniverseError::Io { path, .. }) if path == invalid
    ));
    let missing = dir.path.join("missing.toml");
    assert!(matches!(
        SystemDef::load(&missing),
        Err(UniverseError::Io { path, .. }) if path == missing
    ));
    let gone = dir.path.join("no-such-directory");
    assert!(matches!(
        load_systems(&gone),
        Err(UniverseError::Io { path, .. }) if path == gone
    ));
    // An empty directory holds no systems.
    let empty = TempDir::new("empty");
    assert!(load_systems(&empty.path).unwrap().is_empty());
}

#[test]
fn u7_loads_c1_and_an_additional_moon_from_disk() {
    let source = include_str!("../../../content/frozen/e4/systems/home.toml");
    // Lay the C1 fields over the legacy data even after the content owner lands C1.
    let mut base = String::new();
    let mut skip = false;
    for line in source.lines() {
        let s = line.trim();
        if s.starts_with('[') {
            skip = s == "[body.atmosphere]" || s == "[body.generator_params]";
        }
        let key = s.split_once('=').map(|(k, _)| k.trim());
        if !skip
            && !matches!(
                key,
                Some(
                    "distance_scale"
                        | "galactic_tilt_deg"
                        | "galactic_node_deg"
                        | "temperature_k"
                        | "luminosity_solar"
                        | "albedo"
                        | "tint"
                        | "atmosphere"
                        | "generator_params"
                )
            )
        {
            base.push_str(line);
            base.push('\n');
        }
    }
    let dir = TempDir::new("e4-c1");
    dir.write("system.toml", base.as_bytes());
    let original = load_systems(&dir.path).unwrap().remove(0);
    let mut config = base
        .replace(
            "[system]",
            "[system]\ndistance_scale = 18_261.46\ngalactic_tilt_deg = 60.2",
        )
        .replace(
            "kind = \"star\"",
            "kind = \"star\"\ntemperature_k = 5772.0\nluminosity_solar = 1.0",
        );
    let values = [
        (
            "heimat",
            0.30,
            "6f8f6a",
            Some((1.225, 2500, [0.075, 0.14, 0.30])),
            "",
        ),
        (
            "kiesel",
            0.12,
            "8e8a84",
            None,
            "relief_scale = 0.5\ntree_density = 0.0\npalette = {grass='cubeplanet:gravel',dirt='cubeplanet:gravel',sand='cubeplanet:gravel',snow='cubeplanet:gravel',stone='cubeplanet:basalt',water='cubeplanet:basalt'}",
        ),
        (
            "cinder",
            0.10,
            "5a514b",
            None,
            "tree_density = 0.0\npalette = {grass='cubeplanet:gravel',dirt='cubeplanet:gravel',sand='cubeplanet:gravel',snow='cubeplanet:gravel',stone='cubeplanet:slate',water='cubeplanet:basalt'}",
        ),
        (
            "ignis",
            0.15,
            "8a5a3c",
            Some((2.0, 1200, [0.25, 0.30, 0.40])),
            "tree_density = 0.05\npalette = {grass='cubeplanet:basalt',dirt='cubeplanet:gravel',water='cubeplanet:lava'}",
        ),
        (
            "thalassa",
            0.25,
            "4f6f9a",
            Some((1.6, 3000, [0.12, 0.20, 0.35])),
            "continent_offset_m = 38.0",
        ),
        (
            "glacia",
            0.60,
            "d8e4ee",
            Some((0.6, 1500, [0.05, 0.08, 0.14])),
            "snow_line_m = -200.0\ntree_density = 0.2\npalette = {grass='cubeplanet:snow',dirt='cubeplanet:snow',water='cubeplanet:ice'}",
        ),
        (
            "zephyr",
            0.40,
            "a7b59a",
            Some((1.0, 2000, [0.08, 0.14, 0.26])),
            "tree_density = 0.5",
        ),
        (
            "relikt",
            0.15,
            "7a6a5c",
            Some((0.2, 800, [0.02, 0.03, 0.05])),
            "tree_density = 0.0\npalette = {grass='cubeplanet:gravel',dirt='cubeplanet:clay',stone='cubeplanet:slate',water='cubeplanet:ice'}",
        ),
    ];
    for (name, albedo, tint, air, params) in values {
        let marker = format!("key = \"cubeplanet:{name}\"");
        let start = config.find(&marker).unwrap() + marker.len();
        config.insert_str(start, &format!("\nalbedo = {albedo}\ntint = \"#{tint}\""));
        let orbit = start + config[start..].find("[body.orbit]").unwrap();
        let mut detail = String::new();
        if let Some((density, h, rgb)) = air {
            detail.push_str(&format!("[body.atmosphere]\nsurface_density_kg_m3 = {density}\nscale_height_m = {h}\nextinction = {rgb:?}\n"));
        }
        if !params.is_empty() {
            detail.push_str(&format!("[body.generator_params]\n{params}\n"));
        }
        config.insert_str(orbit, &detail);
    }
    dir.write("system.toml", config.as_bytes());
    let c1 = load_systems(&dir.path).unwrap().remove(0);
    assert_eq!(original.frames(1234.5), c1.frames(1234.5));
    assert_eq!(c1.distance_scale(), 18261.46);
    for (name, albedo, _, air, params) in values {
        let id = c1.find(&format!("cubeplanet:{name}")).unwrap();
        assert_eq!(c1.photometry(id).albedo, albedo);
        assert!(c1.photometry(id).tint.contains(&1.0));
        assert_eq!(
            c1.atmosphere(id).map(|a| (
                a.def().surface_density,
                a.def().scale_height,
                a.def().extinction
            )),
            air.map(|(d, h, rgb)| (d, f64::from(h), rgb))
        );
        assert_eq!(
            c1.details(id).generator_params.iter().next().is_none(),
            params.is_empty()
        );
    }
    let moon = config
        .split("[[body]]")
        .find(|s| s.contains("key = \"cubeplanet:kiesel\""))
        .unwrap();
    let second = moon
        .replace("cubeplanet:kiesel", "fixture:moon")
        .replace("120_000.0", "320_000.0");
    dir.write(
        "system.toml",
        format!("{config}\n[[body]]{second}").as_bytes(),
    );
    let extended = load_systems(&dir.path).unwrap().remove(0);
    let child = extended.find("fixture:moon").unwrap();
    assert_eq!(
        extended.body(child).parent,
        extended.find("cubeplanet:heimat")
    );
    assert_eq!(extended.body_count(), 10);
}
