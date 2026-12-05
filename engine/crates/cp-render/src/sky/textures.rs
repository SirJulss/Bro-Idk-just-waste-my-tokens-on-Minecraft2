//! Upload physical radiance with a per-channel scale. A night panorama around 2e-8
//! would quantise to zero if the raw bake were rounded directly to binary16.
use super::invalid;
use crate::{RenderError, gpu::GpuContext, scope::capture};

pub(super) struct Bake {
    pub view: wgpu::TextureView,
    pub scale: [f32; 4],
}

/// Round a finite number in [0,1] to binary16, nearest with ties to even.
fn half_unit(value: f32) -> u16 {
    if value < 1.0 / 16384.0 {
        return (value * 16777216.0).round_ties_even() as u16;
    }
    let bits = value.to_bits() - (112 << 23);
    ((bits + 0xfff + ((bits >> 13) & 1)) >> 13) as u16
}

impl Bake {
    pub fn upload<const N: usize>(
        gpu: &GpuContext,
        size: [u32; 3],
        texels: &[[f32; N]],
    ) -> Result<Self, RenderError> {
        let volume = N == 2;
        let label = if volume {
            "galaxy volume"
        } else {
            "sky panorama"
        };
        let limits = &gpu.caps.enabled_limits;
        let limit = if volume {
            limits.max_texture_dimension_3d
        } else {
            limits.max_texture_dimension_2d
        };
        if size.iter().any(|&v| v == 0 || v > limit)
            || size.map(u64::from).iter().product::<u64>() != texels.len() as u64
        {
            return Err(invalid(label, "invalid dimensions or texel count"));
        }
        let mut scale = [0.0_f32; 4];
        for pixel in texels {
            for (i, &v) in pixel.iter().enumerate() {
                if !v.is_finite() || v < 0.0 {
                    return Err(invalid(label, "expected finite, nonnegative bake samples"));
                }
                if v > scale[i] {
                    scale[i] = v;
                }
            }
        }
        // For a constant RG volume the complete chord has an analytic transfer.
        // B is unused by the two-channel texture and travels in the existing uniform.
        if volume && texels.iter().all(|v| v == &texels[0]) {
            scale[2] = 1.0;
        }
        let bytes: Vec<[u16; N]> = texels
            .iter()
            .map(|pixel| {
                std::array::from_fn(|i| {
                    half_unit(if scale[i] > 0.0 {
                        pixel[i] / scale[i]
                    } else {
                        0.0
                    })
                })
            })
            .collect();
        let view = capture(gpu, label, |device| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: size[2],
                },
                dimension: if volume {
                    wgpu::TextureDimension::D3
                } else {
                    wgpu::TextureDimension::D2
                },
                mip_level_count: 1,
                sample_count: 1,
                view_formats: &[],
                format: if volume {
                    wgpu::TextureFormat::Rg16Float
                } else {
                    wgpu::TextureFormat::Rgba16Float
                },
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            });
            gpu.queue.write_texture(
                texture.as_image_copy(),
                bytemuck::cast_slice(bytes.as_flattened()),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * N as u32 * 2),
                    rows_per_image: Some(size[1]),
                },
                texture.size(),
            );
            texture.create_view(&Default::default())
        })?;
        Ok(Self { view, scale })
    }
}
