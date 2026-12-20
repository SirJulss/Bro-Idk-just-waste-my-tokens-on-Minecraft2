//! The sky shader library shares the E3 include namespace.
use crate::shader::{BUILTIN_FILES, ShaderFile, ShaderLibrary};
use std::sync::LazyLock;

macro_rules! file {
    ($name:literal) => {
        ShaderFile::new(
            concat!("sky/", $name),
            include_str!(concat!("wgsl/", $name)),
        )
    };
}
const SKY: &[ShaderFile] = &[
    file!("common.wgsl"),
    file!("solar.wgsl"),
    file!("solar_e5.wgsl"),
    file!("splat.wgsl"),
    file!("background.wgsl"),
    file!("bins.wgsl"),
    file!("map.wgsl"),
];

pub(super) static LIBRARY: LazyLock<ShaderLibrary> =
    LazyLock::new(|| ShaderLibrary::new([BUILTIN_FILES, SKY].concat().leak()));

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::ShaderTarget;
    #[test]
    fn every_sky_shader_validates_on_baseline() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sky/wgsl");
        let mut count = 0;
        for entry in dir.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "wgsl") {
                let name = format!("sky/{}", path.file_name().unwrap().to_str().unwrap());
                LIBRARY.validate(&name, &ShaderTarget::baseline()).unwrap();
                count += 1;
            }
        }
        assert_eq!(count, SKY.len());
    }
}
