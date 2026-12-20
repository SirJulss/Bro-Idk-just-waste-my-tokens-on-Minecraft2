//! Selection and CPU preparation for the optional Vulkan query path (LICHT §8.2).
//!
//! Offline shader checks and CPU geometry tests run even in a raster-only build.
//! Selection only reports eligibility. No device is opened or modified here.

use crate::shader::{ShaderFile, ShaderLibrary};

mod geometry;
pub use geometry::{BlasInput, RayFrame, RayScene, ResidentMesh, TlasInput};

mod resources;
pub use resources::RayBudget;

#[cfg(any(test, feature = "ray-query"))]
mod bindings;

#[cfg(feature = "ray-query")]
mod native;
#[cfg(feature = "ray-query")]
pub use native::{NativeQueries, RayInputs, RayOutput, RayPasses, RayWork};

/// Reconstruction is separate from the query library and has no AS binding.
#[must_use]
pub const fn denoise_library() -> ShaderLibrary {
    const FILTER: &[ShaderFile] = &[
        ShaderFile::new(
            "voxel/common.wgsl",
            include_str!("shader/wgsl/voxel/common.wgsl"),
        ),
        ShaderFile::new(
            "common/octahedral.wgsl",
            include_str!("shader/wgsl/common/octahedral.wgsl"),
        ),
        ShaderFile::new(
            "denoise/resolve.wgsl",
            include_str!("ray_query/wgsl/filter.wgsl"),
        ),
    ];
    ShaderLibrary::new(FILTER)
}

/// Result of the three independent opt-ins, before device creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// The binary was built without the ray-query feature.
    NotCompiled,
    /// The player's explicit runtime request is absent.
    NotRequested,
    /// The physical adapter or backend lacks ray query support.
    Unsupported,
    /// All gates passed. Device opt-in and image validation are separate steps.
    #[non_exhaustive]
    Eligible,
}

impl Selection {
    /// Additional feature bits for a future approved device request. Never
    /// part of the ordinary adapter whitelist.
    #[must_use]
    pub fn experimental_features(self) -> wgpu::Features {
        if self == Self::Eligible {
            wgpu::Features::EXPERIMENTAL_RAY_QUERY
        } else {
            wgpu::Features::empty()
        }
    }
}

fn decide(
    compiled: bool,
    requested: bool,
    backend: wgpu::Backend,
    offered: wgpu::Features,
) -> Selection {
    if !compiled {
        Selection::NotCompiled
    } else if !requested {
        Selection::NotRequested
    } else if backend != wgpu::Backend::Vulkan
        || !offered.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
    {
        Selection::Unsupported
    } else {
        Selection::Eligible
    }
}

/// Evaluate the active Cargo build, explicit user request and physical adapter.
/// This returns no experimental features on DX12, including synthetic adapters.
#[must_use]
pub fn select(requested: bool, backend: wgpu::Backend, offered: wgpu::Features) -> Selection {
    decide(cfg!(feature = "ray-query"), requested, backend, offered)
}

/// Requested reconstruction of sparse ray samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Denoise {
    /// Raw results.
    Off,
    /// Temporal history only.
    Temporal,
    /// Reprojected history and a spatial pass.
    #[default]
    Spatiotemporal,
}

/// BLAS refresh policy. New and replaced geometry always takes priority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AsUpdate {
    /// Refresh unchanged geometry every frame if the budget permits.
    EveryFrame,
    /// Minimum interval between refreshes of unchanged geometry, in frames.
    EveryN(u32),
    /// Reuse unchanged chunk geometry indefinitely while in range.
    #[default]
    OnChange,
}

/// Independent ray-tracing workload. The runtime opt-in is handled by [select].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RaySettings {
    /// Average rays per shaded pixel, 0.25 to 4.
    pub rays_per_pixel: f32,
    /// Maximum secondary diffuse reflections, 0 to 4.
    pub bounces: u32,
    /// Requested reconstruction mode.
    pub denoise: Denoise,
    /// Per-axis ray target scale, 0.25 to 1.
    pub resolution: f32,
    /// Query and scene radius in metres, 32 to 2048.
    pub range_m: f32,
    /// Refresh policy for unchanged acceleration structures.
    pub as_update: AsUpdate,
}
impl Default for RaySettings {
    fn default() -> Self {
        Self {
            rays_per_pixel: 1.,
            bounces: 1,
            denoise: Denoise::Spatiotemporal,
            resolution: 0.5,
            range_m: 256.,
            as_update: AsUpdate::OnChange,
        }
    }
}
impl RaySettings {
    /// Check all numeric settings, including non-finite values.
    ///
    /// # Errors
    /// A workload outside the documented limits or a zero refresh period.
    pub fn validate(self) -> Result<(), &'static str> {
        if !(0.25..=4.).contains(&self.rays_per_pixel) {
            return Err("ray count must be between 0.25 and 4");
        }
        if self.bounces > 4 {
            return Err("at most four diffuse bounces are supported");
        }
        if !(0.25..=1.).contains(&self.resolution) {
            return Err("ray scale must be between 0.25 and 1");
        }
        if !(32.0..=2048.).contains(&self.range_m) {
            return Err("ray range must be between 32 and 2048 metres");
        }
        if self.as_update == AsUpdate::EveryN(0) {
            return Err("ray refresh period must be positive");
        }
        Ok(())
    }
}

/// WGSL query parameters. The sun and zenith colours come from the voxel
/// frame. A zero moon illuminance disables the second shadow query.
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct RayUniform {
    /// Direction to the moon and its angular radius in radians.
    pub moon: [f32; 4],
    /// RGB moon illuminance and emissive factor, all multiplied by the
    /// same scene pre-exposure P used for the sun and sky in the voxel frame.
    pub moon_emission: [f32; 4],
    /// Rays per pixel, radius in metres, sun angular radius and resolution.
    pub sampling: [f32; 4],
    /// Secondary bounces, frame number, denoiser mode and history reset flag.
    pub control: [u32; 4],
}

const FILES: &[ShaderFile] = &[
    ShaderFile::new(
        "voxel/common.wgsl",
        include_str!("shader/wgsl/voxel/common.wgsl"),
    ),
    ShaderFile::new(
        "common/material.wgsl",
        include_str!("shader/wgsl/common/material.wgsl"),
    ),
    ShaderFile::new(
        "common/octahedral.wgsl",
        include_str!("shader/wgsl/common/octahedral.wgsl"),
    ),
    ShaderFile::new(
        "ray_query/illumination.wgsl",
        include_str!("ray_query/wgsl/illumination.wgsl"),
    )
    .requiring(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
];

/// Separate library validated against [crate::shader::ShaderTarget::ray_query].
/// The baseline library never includes an experimental extension.
#[must_use]
pub const fn library() -> ShaderLibrary {
    ShaderLibrary::new(FILES)
}

#[cfg(test)]
mod tests;
