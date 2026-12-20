//! Optional frame passes for the displayed camera (UNIVERSUM §6.7).

use crate::{RenderError, gpu::GpuContext, voxel::Camera};
use cp_core::math::DMat4;

/// Output-sized views borrowed for one frame. Only sample `resolved` after TAA.
///
/// On frames where the post-TAA `far_terrain` pass runs (UNIVERSUM §6.6, L32), `prepare`,
/// `record_sky` and `record_overlay_3d` get that pass's outputs in `depth` and `resolved`,
/// while `record_after_lighting`, which records before TAA and before `far_terrain`, gets the
/// scene depth and this frame's TAA destination, as on every other frame (L32 (7)). A callback
/// that samples a view binds it from the context that callback receives, not from the one
/// `prepare` saw.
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
    /// Reversed Depth32Float, zero on background: the scene depth. On `far_terrain` frames,
    /// except in `record_after_lighting`, the receiver depth that pass writes: the scene depth
    /// raised to the front of a far body's bounding sphere wherever its projected hull covers
    /// the pixel.
    pub depth: &'a wgpu::TextureView,
    /// Rgba16Float with transmittance in alpha: this frame's TAA destination. On `far_terrain`
    /// frames, except in `record_after_lighting`, the HDR target that pass writes: the TAA
    /// output after the hand-over and rim correction, its alpha re-cut at the rims and
    /// multiplied by the other bodies' hull transmissions. The TAA history keeps the
    /// unmodified resolve.
    pub resolved: &'a wgpu::TextureView,
}

/// Hooks in recording order. An adapter may forward these to several drawers.
pub trait FrameExtras {
    /// Upload frame inputs before any passes are recorded. On `far_terrain` frames the
    /// context carries that pass's outputs, which are written later in the frame.
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError>;
    /// HDR load/store, before TAA. Always gets the scene depth and this frame's TAA
    /// destination (not yet written), never the `far_terrain` outputs.
    fn record_after_lighting(
        &mut self,
        _pass: &mut wgpu::RenderPass<'_>,
        _ctx: &ExtrasContext<'_>,
    ) {
    }
    /// True only when this frame's sky draws from the E5 map catalogue.
    fn uses_sky_bins(&self) -> bool {
        false
    }
    /// Project the catalogue before drawing the map. Eye and telescope keep their original splats.
    fn record_sky_bins(&mut self, _pass: &mut wgpu::ComputePass<'_>, _ctx: &ExtrasContext<'_>) {}
    /// Unjittered, pre-exposed Rgba16Float target cleared to zero. Gets the `far_terrain`
    /// outputs on frames where that pass runs.
    fn record_sky(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}
    /// Composited output with the read-only scene depth as attachment. The context carries
    /// the `far_terrain` outputs on frames where that pass runs.
    fn record_overlay_3d(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}
    /// Number of pipelines created at startup.
    fn pipeline_count(&self) -> usize;
}
