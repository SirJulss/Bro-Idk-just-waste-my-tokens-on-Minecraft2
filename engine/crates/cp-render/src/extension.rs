//! Optional frame passes for the displayed camera (UNIVERSUM §6.7).

use crate::{RenderError, gpu::GpuContext, voxel::Camera};
use cp_core::math::DMat4;

/// Output-sized views borrowed for one frame. Only sample `resolved` after TAA.
pub struct ExtrasContext<'a> {
    pub gpu: &'a GpuContext,
    pub camera: &'a Camera,
    pub aspect: f32,
    pub size: (u32, u32),
    /// Camera-relative render metres to unjittered clip coordinates.
    pub render_to_clip: DMat4,
    pub jitter_ndc: [f32; 2],
    pub frame_index: u64,
    pub clock_ms: u32,
    /// Reversed Depth32Float, zero on background.
    pub depth: &'a wgpu::TextureView,
    /// Current Rgba16Float TAA destination, with transmittance in alpha.
    pub resolved: &'a wgpu::TextureView,
}

/// Hooks in recording order. An adapter may forward these to several drawers.
pub trait FrameExtras {
    /// Upload frame inputs before any passes are recorded.
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError>;
    /// HDR load/store, before TAA.
    fn record_after_lighting(
        &mut self,
        _pass: &mut wgpu::RenderPass<'_>,
        _ctx: &ExtrasContext<'_>,
    ) {
    }
    /// Unjittered, pre-exposed Rgba16Float target cleared to zero.
    fn record_sky(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}
    /// Composited output with read-only scene depth.
    fn record_overlay_3d(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}
    /// Number of pipelines created at startup.
    fn pipeline_count(&self) -> usize;
}
