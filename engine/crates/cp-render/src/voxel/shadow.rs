//! Universe shadows (LICHT §4).

mod contact;
mod fit;
mod maps;
#[cfg(test)]
mod scatter_tests;

pub use contact::{ContactInputs, ContactPass};
pub use fit::ShadowView;
pub use maps::ShadowMaps;

/// Bytes of the ShadowFrame uniform in voxel/shadow_sample.wgsl.
pub const SHADOW_FRAME_BYTES: u64 = size_of::<fit::ShadowFrame>() as u64;
/// Contact, caster culling and the depth/foliage pipeline.
pub const SHADOW_PIPELINES: usize = 3;

const _: () = assert!(SHADOW_FRAME_BYTES == 432);
