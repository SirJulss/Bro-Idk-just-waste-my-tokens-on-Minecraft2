//! Read-back of the depth buffer for tools and probes (docs/STREAMING.md §6.10): the probes of
//! `cpe probe` and the background-hole check of `cpe bench --check` look at the depth of a
//! frame. [`VoxelRenderer::request_depth_readback`](super::VoxelRenderer::request_depth_readback)
//! asks the next frame to copy its final depth (after both culling phases) into a staging
//! buffer; [`VoxelRenderer::take_depth`](super::VoxelRenderer::take_depth) waits for it.

use std::sync::mpsc;

use crate::error::RenderError;
use crate::gpu::GpuContext;
use crate::headless::padded_bytes_per_row;
use crate::scope::capture;

/// The depth buffer of one frame: `width * height` reversed-Z depths (contract §2.4: 1 at the
/// near plane, 0 at infinity and for pixels without geometry), rows from top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct DepthImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major depths.
    pub depth: Vec<f32>,
}

impl DepthImage {
    /// The depth at column `x`, row `y` (row 0 is the top).
    ///
    /// # Panics
    /// When `x` or `y` is outside the image.
    #[must_use]
    pub fn at(&self, x: u32, y: u32) -> f32 {
        assert!(
            x < self.width && y < self.height,
            "pixel ({x}, {y}) outside the image"
        );
        self.depth[(y as usize) * (self.width as usize) + x as usize]
    }
}

/// A depth copy recorded into a frame and not yet read.
#[derive(Debug)]
pub(crate) struct PendingDepth {
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) padded_row: u32,
}

/// Creates the staging buffer for a depth texture of `size` and records the copy.
pub(crate) fn encode_depth_copy(
    gpu: &GpuContext,
    encoder: &mut wgpu::CommandEncoder,
    depth: &wgpu::Texture,
    size: (u32, u32),
) -> Result<PendingDepth, RenderError> {
    // Depth32Float copies 4 bytes per texel, rows padded to 256 bytes like RGBA8.
    let padded_row = padded_bytes_per_row(size.0);
    let buffer = capture(gpu, "voxel depth read-back", |device| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("voxel depth read-back"),
            size: u64::from(padded_row) * u64::from(size.1),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    })?;
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: depth,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::DepthOnly,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(size.1),
            },
        },
        wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        },
    );
    Ok(PendingDepth {
        buffer,
        width: size.0,
        height: size.1,
        padded_row,
    })
}

/// Maps a staging buffer after everything submitted so far (blocking) and returns its rows of
/// 4-byte texels as words, without the row padding.
pub(crate) fn read_rows(
    gpu: &GpuContext,
    buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
    padded_row: u32,
    what: &str,
) -> Result<Vec<u32>, RenderError> {
    let (sender, receiver) = mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        // The receiver outlives the wait below; a send can only fail after it gave up.
        let _ = sender.send(result);
    });
    gpu.poll(wgpu::PollType::wait_indefinitely())?;
    let failed = |reason: String| RenderError::Readback {
        what: what.to_owned(),
        reason,
    };
    match receiver.try_recv() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(failed(error.to_string())),
        Err(_) => return Err(failed("the mapping did not complete".to_owned())),
    }
    let words = {
        let mapped = buffer
            .get_mapped_range(..)
            .map_err(|error| failed(error.to_string()))?;
        let mut words = Vec::with_capacity((width as usize) * (height as usize));
        for row in mapped.chunks(padded_row as usize).take(height as usize) {
            for texel in row[..(width as usize) * 4].as_chunks::<4>().0 {
                words.push(u32::from_le_bytes(*texel));
            }
        }
        words
    };
    buffer.unmap();
    Ok(words)
}

impl PendingDepth {
    /// Waits for the copy and returns the image (blocking; tools only).
    pub(crate) fn read(self, gpu: &GpuContext) -> Result<DepthImage, RenderError> {
        let words = read_rows(
            gpu,
            &self.buffer,
            self.width,
            self.height,
            self.padded_row,
            "depth buffer",
        )?;
        Ok(DepthImage {
            width: self.width,
            height: self.height,
            depth: words.into_iter().map(f32::from_bits).collect(),
        })
    }
}
