//! Exact layouts for the two query entries and the temporal filter.
use super::RayUniform;
use crate::voxel::{GpuFrame, GpuTaa};
use wgpu::{BindingType, BufferBindingType, TextureSampleType, TextureViewDimension::D2};

fn buffer(ty: BufferBindingType, size: usize) -> BindingType {
    BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: wgpu::BufferSize::new(size as u64),
    }
}
fn texture(sample_type: TextureSampleType) -> BindingType {
    BindingType::Texture {
        sample_type,
        view_dimension: D2,
        multisampled: false,
    }
}
fn output() -> BindingType {
    BindingType::StorageTexture {
        access: wgpu::StorageTextureAccess::WriteOnly,
        format: wgpu::TextureFormat::Rgba16Float,
        view_dimension: D2,
    }
}
fn entries<const N: usize>(types: [BindingType; N]) -> [wgpu::BindGroupLayoutEntry; N] {
    std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
        binding: i as u32,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: types[i],
        count: None,
    })
}
pub(super) fn query_layout() -> [wgpu::BindGroupLayoutEntry; 10] {
    use BufferBindingType::{Storage, Uniform};
    let read = Storage { read_only: true };
    entries([
        buffer(Uniform, size_of::<GpuFrame>()),
        buffer(Uniform, size_of::<RayUniform>()),
        BindingType::AccelerationStructure {
            vertex_return: false,
        },
        texture(TextureSampleType::Depth),
        texture(TextureSampleType::Float { filterable: false }),
        buffer(read, size_of::<crate::material::GpuMaterial>()),
        buffer(read, 4),
        buffer(read, 8),
        output(),
        output(),
    ])
}
pub(super) fn query_pass_layout(diffuse: bool) -> [wgpu::BindGroupLayoutEntry; 9] {
    let entries = query_layout();
    // Both programs share the inputs. Bind only the output that this pass
    // owns, so the first dispatch cannot touch a later graph allocation.
    std::array::from_fn(|i| entries[i + usize::from(diffuse && i == 8)])
}
pub(super) fn denoise_layout() -> [wgpu::BindGroupLayoutEntry; 12] {
    use BufferBindingType::Uniform;
    let float = texture(TextureSampleType::Float { filterable: false });
    entries([
        buffer(Uniform, size_of::<GpuFrame>()),
        buffer(Uniform, size_of::<RayUniform>()),
        buffer(Uniform, size_of::<GpuTaa>() + size_of::<[f32; 4]>()),
        texture(TextureSampleType::Depth),
        float,
        float,
        float,
        float,
        float,
        float,
        output(),
        output(),
    ])
}
