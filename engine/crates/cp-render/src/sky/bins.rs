//! Map-only catalogue bins and bounded fixed-point accumulation (LICHT §9).
#[cfg(test)]
mod gpu;
#[cfg(test)]
mod tests;

use super::{SkyRenderer, invalid, library::LIBRARY};
use crate::{RenderError, gpu::GpuContext, scope::capture};
use wgpu::util::DeviceExt;

const STORAGE_BYTES: u64 = 16;
const PROJECTED_BYTES: u64 = 32;
const RANK_BYTES: u64 = 16 + 256 * 4;
const PIPELINES: usize = 2;
const WORKGROUP: u32 = 256;

fn bin_bytes(size: (u32, u32), stars: u32) -> Option<u64> {
    let pixels = u64::from(size.0) * u64::from(size.1);
    if pixels == 0 {
        return None;
    }
    pixels
        .checked_mul(STORAGE_BYTES)?
        .checked_add(u64::from(stars.max(1)) * PROJECTED_BYTES + RANK_BYTES + 64)
}

impl SkyRenderer {
    /// Only E5 map frames request the compute pass. Keep the allocation across view changes.
    pub fn set_map_bins(&mut self, enabled: bool) {
        self.use_bins = enabled;
    }

    /// Prewarm with the output, not the scaled scene, dimensions before zoom timing.
    pub fn prepare_map_bins(
        &mut self,
        gpu: &GpuContext,
        size: (u32, u32),
    ) -> Result<(), RenderError> {
        if self.map_bins.as_ref().is_none_or(|b| b.size != size) {
            self.map_bins = Some(MapBins::new(gpu, self, size)?);
        }
        Ok(())
    }

    /// Resident logical buffer bytes specific to the map (the catalogue is shared).
    pub fn map_bin_bytes(&self) -> u64 {
        self.map_bins.as_ref().map_or(0, |b| b.bytes)
    }

    /// Both map pipelines are lazy. E4 allocates neither.
    pub fn map_bin_pipeline_count(&self) -> usize {
        usize::from(self.map_bins.is_some()) * PIPELINES
    }

    // At 300 pc the existing galaxy-only march needs neither a clear nor a bin read.
    pub(super) fn active_map_bins(&self) -> Option<&MapBins> {
        self.map_bins
            .as_ref()
            .filter(|_| self.use_bins && self.stats.stars_drawn > 0)
    }
}

pub(super) struct MapBins {
    size: (u32, u32),
    bytes: u64,
    compute: wgpu::ComputePipeline,
    phases: [(wgpu::BindGroup, u32); 4],
    pub(super) background: wgpu::RenderPipeline,
    pub(super) read: wgpu::BindGroup,
}

impl MapBins {
    pub(super) fn record(&self, pass: &mut wgpu::ComputePass<'_>, frame: &wgpu::BindGroup) {
        pass.set_pipeline(&self.compute);
        pass.set_bind_group(0, frame, &[]);
        for (group, workgroups) in &self.phases {
            pass.set_bind_group(1, group, &[]);
            pass.dispatch_workgroups(*workgroups, 1, 1);
        }
    }

    fn new(gpu: &GpuContext, sky: &SkyRenderer, size: (u32, u32)) -> Result<Self, RenderError> {
        use wgpu::*;
        let count = sky.peaks.len() as u32;
        let bytes =
            bin_bytes(size, count).ok_or_else(|| invalid("map sky", "invalid map bin extent"))?;
        let pixels = u64::from(size.0) * u64::from(size.1);
        let projected = u64::from(count.max(1)) * PROJECTED_BYTES;
        let limits = &gpu.caps.enabled_limits;
        let max_binding = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        if (pixels * STORAGE_BYTES)
            .max(projected)
            .max(sky.stars.size())
            > max_binding
            || pixels
                .max(u64::from(count))
                .max(256 * 33)
                .div_ceil(u64::from(WORKGROUP))
                > u64::from(limits.max_compute_workgroups_per_dimension)
        {
            return Err(invalid("map sky", "map bins exceed the device limits"));
        }
        let cs = LIBRARY.create_module(gpu, "sky/bins.wgsl")?;
        let fs = LIBRARY.create_module(gpu, "sky/map.wgsl")?;
        capture(gpu, "map sky bins", |device| {
            let storage = |label, size| {
                device.create_buffer(&BufferDescriptor {
                    label: Some(label),
                    size,
                    usage: BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            };
            let bins = storage("map RGB Q26 and carries", pixels * STORAGE_BYTES);
            let stars = storage("map splats", projected);
            let rank = storage("map glare", RANK_BYTES);
            let entry = |binding, visibility, ty| BindGroupLayoutEntry {
                binding,
                visibility,
                ty: BindingType::Buffer {
                    ty,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            };
            let ro = BufferBindingType::Storage { read_only: true };
            let rw = BufferBindingType::Storage { read_only: false };
            let stage = ShaderStages::COMPUTE;
            let write_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("map scatter"),
                entries: &[
                    entry(0, stage, BufferBindingType::Uniform),
                    entry(1, stage, ro),
                    entry(2, stage, rw),
                    entry(3, stage, rw),
                    entry(4, stage, rw),
                ],
            });
            let read_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("map gather"),
                entries: &[entry(0, ShaderStages::FRAGMENT, ro)],
            });
            let pipeline = |layout| {
                device.create_pipeline_layout(&PipelineLayoutDescriptor {
                    label: Some("map sky"),
                    bind_group_layouts: &[Some(&sky.pipelines.layout), Some(layout)],
                    immediate_size: 0,
                })
            };
            let compute = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("sky_bins"),
                layout: Some(&pipeline(&write_layout)),
                module: &cs,
                entry_point: Some("cs_bins"),
                compilation_options: Default::default(),
                cache: None,
            });
            let background = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("map sky"),
                layout: Some(&pipeline(&read_layout)),
                vertex: VertexState {
                    module: &fs,
                    entry_point: Some("fullscreen"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(FragmentState {
                    module: &fs,
                    entry_point: Some("map_background"),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            let read = device.create_bind_group(&BindGroupDescriptor {
                label: Some("map read bins"),
                layout: &read_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: bins.as_entire_binding(),
                }],
            });
            let jobs = [
                (pixels as u32).max(count),
                WORKGROUP,
                count.max(1),
                256 * 33,
            ];
            let phases = std::array::from_fn(|i| {
                let control = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("map phase"),
                    contents: bytemuck::bytes_of(&[i as u32, count, pixels as u32, 0]),
                    usage: BufferUsages::UNIFORM,
                });
                let entries = [&control, &sky.stars, &stars, &rank, &bins];
                let entries: [BindGroupEntry<'_>; 5] =
                    std::array::from_fn(|binding| BindGroupEntry {
                        binding: binding as u32,
                        resource: entries[binding].as_entire_binding(),
                    });
                let group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("map scatter"),
                    layout: &write_layout,
                    entries: &entries,
                });
                (group, jobs[i].div_ceil(WORKGROUP))
            });
            Self {
                size,
                bytes,
                compute,
                phases,
                background,
                read,
            }
        })
    }
}
