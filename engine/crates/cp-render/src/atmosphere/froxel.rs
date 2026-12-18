//! Camera-relative reprojection and the ping-pong 3D allocation.
use super::Medium;
use crate::{RenderError, frame_graph::FrameGraphError, gpu::GpuContext, scope::capture};
use bytemuck::{Pod, Zeroable};

/// The viewer rebases the old camera before constructing this frame. Previous
/// clip coordinates include the previous jitter and are column-major.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FroxelFrame {
    pub size: [u32; 3],
    pub previous_clip: [[f32; 4]; 4],
    /// Current eye minus previous eye, in metres in the current reference frame.
    pub eye_delta: [f32; 3],
    pub cut: bool,
}

impl FroxelFrame {
    /// Two 8-byte volumes, with two neutral one-texel bindings when disabled.
    #[must_use]
    pub fn bytes(self) -> Option<u64> {
        if self.size == [0; 3] {
            return Some(16);
        }
        if self.size.contains(&0) {
            return None;
        }
        self.size
            .into_iter()
            .try_fold(16u64, |bytes, n| bytes.checked_mul(u64::from(n)))
    }

    pub(super) fn can_reproject(
        self,
        old_size: [u32; 3],
        medium: Medium,
        previous: Option<Medium>,
    ) -> bool {
        !self.cut
            && self.size != [0; 3]
            && self.size == old_size
            && previous == Some(medium)
            && medium != Medium::default()
            && self.eye_delta.iter().all(|v| v.is_finite())
            && self.previous_clip.iter().flatten().all(|v| v.is_finite())
            && self.previous_clip.iter().flatten().any(|v| *v != 0.)
    }
}

#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
#[repr(C, align(16))]
pub(super) struct HistoryUniform {
    previous_clip: [[f32; 4]; 4],
    eye_delta: [f32; 4],
}

impl HistoryUniform {
    pub(super) fn new(frame: FroxelFrame, valid: bool) -> Self {
        if !valid {
            return Self::default();
        }
        let [x, y, z] = frame.eye_delta;
        Self {
            previous_clip: frame.previous_clip,
            eye_delta: [x, y, z, 1.],
        }
    }
}

#[derive(Debug)]
pub(super) struct Volumes {
    pub size: [u32; 3],
    pub views: [wgpu::TextureView; 2],
    pub write: usize,
}

impl Volumes {
    pub fn new(gpu: &GpuContext, frame: FroxelFrame) -> Result<Self, RenderError> {
        let limit = gpu.device.limits().max_texture_dimension_3d;
        if frame.bytes().is_none() || frame.size.into_iter().any(|n| n > limit) {
            return Err(FrameGraphError::InvalidSettings {
                reason: "invalid froxel history extent",
            }
            .into());
        }
        let [width, height, depth] = frame.size.map(|n| n.max(1));
        capture(gpu, "E5 froxel volume", |device| {
            let views = std::array::from_fn(|_| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("E5 integrated froxels"),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: depth,
                        },
                        dimension: wgpu::TextureDimension::D3,
                        format: wgpu::TextureFormat::Rgba16Uint,
                        mip_level_count: 1,
                        sample_count: 1,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            });
            Self {
                size: frame.size,
                views,
                write: 0,
            }
        })
    }
}
