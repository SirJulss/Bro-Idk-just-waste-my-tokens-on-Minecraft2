//! The seven voxel modules of d4f65059 and all their includes (UNIVERSUM L15/L23).
//! FXC optimizes the whole entry point, including code added for inactive E4 hooks.

use super::ShaderFile;

macro_rules! file {
    ($path:literal) => {
        ShaderFile::new($path, include_str!(concat!("legacy/", $path)))
    };
}

pub(super) const FILES: &[ShaderFile] = &[
    file!("common/agx.wgsl"),
    file!("common/color.wgsl"),
    file!("common/debug_view.wgsl"),
    file!("common/fullscreen.wgsl"),
    file!("common/material.wgsl"),
    file!("common/noise.wgsl"),
    file!("common/octahedral.wgsl"),
    file!("voxel/bounds.wgsl"),
    file!("voxel/common.wgsl"),
    file!("voxel/composite.wgsl"),
    file!("voxel/cull.wgsl"),
    file!("voxel/gbuffer.wgsl"),
    file!("voxel/hiz.wgsl"),
    file!("voxel/land.wgsl"),
    file!("voxel/lighting.wgsl"),
    file!("voxel/taa.wgsl"),
];

#[cfg(test)]
mod tests {
    use crate::shader::ShaderLibrary;

    #[test]
    fn legacy_modules_match_the_expanded_l15_sources() {
        let library = ShaderLibrary::legacy_voxel();
        for (module, expected) in [
            ("bounds", 0xa1b9_b91e_025a_2255),
            ("composite", 0xede3_f150_2730_d4ec),
            ("cull", 0x9b43_c609_ca41_0264),
            ("gbuffer", 0x6ed9_1d94_2cce_8ca0),
            ("hiz", 0xbfd5_507a_c8a9_1d29),
            ("lighting", 0x57cb_8c97_4cd7_9977),
            ("taa", 0xe007_c4f1_94c4_3a66),
        ] {
            let source = library.preprocess(&format!("voxel/{module}.wgsl")).unwrap();
            assert_eq!(cp_core::hash::hash_str(source.text()), expected, "{module}");
        }
    }
}
