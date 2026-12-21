//! The frozen pack of E4, `engine/content/frozen/e4` (GELAENDE.md §8): what the scenes of E2 to E4,
//! their reference images and the old hash pins read while `content/base` changes.

use std::fs;
use std::path::{Path, PathBuf};

use cp_content::Registry;
use cp_core::hash::{hash_bytes, hash_combine, hash_str};

/// Every block of the base pack on 2026-12-20, sorted.
const BLOCKS: [&str; 35] = [
    "air",
    "basalt",
    "clay",
    "core",
    "dirt",
    "grass",
    "gravel",
    "ice",
    "lava",
    "leaves_birch",
    "leaves_cherry",
    "leaves_oak",
    "leaves_spruce",
    "limestone",
    "log_birch",
    "log_cherry",
    "log_oak",
    "log_spruce",
    "mare",
    "moon_dust",
    "moon_rock",
    "ore_coal",
    "ore_copper",
    "ore_iron",
    "ore_tin",
    "planks_birch",
    "planks_cherry",
    "planks_oak",
    "planks_spruce",
    "sand",
    "sandstone",
    "slate",
    "snow",
    "stone",
    "water",
];

fn frozen_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/frozen/e4")
}

/// Adds the files below `dir` with their `/`-separated paths from the pack.
fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let entry = entry.expect("read a pack entry");
        let name = format!(
            "{prefix}{}",
            entry.file_name().to_str().expect("a UTF-8 name")
        );
        if entry.file_type().expect("inspect a pack entry").is_dir() {
            collect(&entry.path(), &format!("{name}/"), files);
        } else {
            files.push((name, fs::read(entry.path()).expect("read a pack file")));
        }
    }
}

#[test]
fn the_frozen_pack_never_changes() {
    let mut files = Vec::new();
    collect(&frozen_dir(), "", &mut files);
    files.retain(|(name, _)| name != "README.md");
    files.sort();
    let hash = files.iter().fold(0, |hash, (name, bytes)| {
        hash_combine(hash_combine(hash, hash_str(name)), hash_bytes(bytes))
    });
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        (files.len(), hash),
        (16, 15_072_887_550_986_080_515),
        "content/frozen/e4 must never change: the reference images, recorded voxels and hash pins \
         of E2 to E4 were made with exactly its bytes. Undo the edit and put new content into \
         content/base. Never renew this pin. Files found: {names:?}"
    );
}

#[test]
fn the_frozen_pack_loads_with_the_blocks_of_e4() {
    let registry = Registry::load(&[&frozen_dir()])
        .unwrap_or_else(|error| panic!("the frozen pack must load: {error}"));
    let expected: Vec<String> = BLOCKS
        .iter()
        .map(|name| format!("cubeplanet:{name}"))
        .collect();
    let actual: Vec<&str> = registry.blocks().iter().map(|b| b.key.as_str()).collect();
    assert_eq!(actual, expected);
    assert_eq!(registry.state_count(), 48);
    assert_eq!(registry.materials().len(), 39);
    assert_eq!(registry.textures().len(), 39);
    assert_eq!(registry.packs().len(), 1);
    assert_eq!(registry.packs()[0].name, "base");
}
