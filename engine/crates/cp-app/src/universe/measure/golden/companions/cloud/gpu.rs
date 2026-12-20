//! Dispatch the same WGSL functions and the same 8 KiB universe uniform as
//! production. The probe entry only supplies rays and gathers float samples.
use super::super::{Failure, GpuContext, capture, failure, readback, upload, validate, wgpu};
use cp_render::{bodies::UniverseData, shader::create_shader_module};

pub(super) struct Probe(wgpu::ComputePipeline);

pub(super) fn bytes(marks: &[super::Coordinates]) -> Vec<u8> {
    marks
        .iter()
        .flatten()
        .flatten()
        .copied()
        .flat_map(f32::to_le_bytes)
        .collect()
}

impl Probe {
    pub fn new(gpu: &GpuContext) -> Result<Self, Failure> {
        let source = super::probe_shader()?;
        validate(&source)?;
        let shader =
            create_shader_module(gpu, "G1 C26 cloud diagnostics", &source).map_err(failure)?;
        capture(gpu, "G1 C26 cloud diagnostics", |d| {
            Self(d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("G1 C26 cloud samples"),
                layout: None,
                module: &shader,
                entry_point: Some("cs_cloud_fixture"),
                compilation_options: Default::default(),
                cache: None,
            }))
        })
        .map_err(failure)
    }

    pub fn read(
        &self,
        gpu: &GpuContext,
        light: &UniverseData,
        marks: &[super::Coordinates],
    ) -> Result<Vec<[f32; 16]>, Failure> {
        let size = 64 * marks.len() as u64;
        let points = bytes(marks);
        let data = readback(gpu, size, |enc, dest| {
            let uniform = upload(gpu, light.bytes(), wgpu::BufferUsages::UNIFORM);
            let input = upload(gpu, &points, wgpu::BufferUsages::STORAGE);
            let output = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("G1 C26 results"),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let bindings = [(0, &input), (1, &output), (5, &uniform)].map(|(binding, buf)| {
                wgpu::BindGroupEntry {
                    binding,
                    resource: buf.as_entire_binding(),
                }
            });
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("G1 C26 samples"),
                layout: &self.0.get_bind_group_layout(0),
                entries: &bindings,
            });
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.0);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups((marks.len() as u32).div_ceil(32), 1, 1);
            }
            enc.copy_buffer_to_buffer(&output, 0, dest, 0, size);
        })?;
        Ok(data
            .as_chunks::<64>()
            .0
            .iter()
            .map(|row| {
                let words = row.as_chunks::<4>().0;
                std::array::from_fn(|i| f32::from_le_bytes(words[i]))
            })
            .collect())
    }
}
