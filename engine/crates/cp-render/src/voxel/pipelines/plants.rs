//! The eye's plant list uses the voxel object's current and previous anchor-relative
//! transforms. Only the list, shape table and wind clock are specific to this draw.
use super::*;
use crate::shader::ShaderLibrary;
use bytemuck::{Pod, Zeroable};
use cp_core::{face::Face, math::IVec3};
use wgpu::util::DeviceExt;

/// One rooted plant. Integer lattice cells stay exact up to the vertex shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct PlantInstance {
    cell: [i32; 3],
    placement: u32,
    colour: u32,
}

impl PlantInstance {
    /// Offset in metres along face u,v, rotation in radians, size in 1/128,
    /// linear tint multipliers in 1/128. Up to 32 shapes.
    pub fn new(
        cell: IVec3,
        face: Face,
        offset: [f32; 2],
        shape: u8,
        turn: f32,
        size: f32,
        tint: [f32; 3],
    ) -> Self {
        use std::f32::consts::TAU;
        let byte = |v: f32| u32::from((v + 0.5) as u8);
        let angle = if (0.0..TAU).contains(&turn) {
            turn
        } else {
            turn.rem_euclid(TAU)
        };
        let angle = byte(angle * (256. / TAU));
        let [r, g, b] = tint.map(|v| byte(128. * v));
        Self {
            cell: cell.to_array(),
            placement: byte(offset[0] * 255.)
                | byte(offset[1] * 255.) << 8
                | angle << 16
                | (face.index() as u32) << 24
                | u32::from(shape) << 27,
            colour: r | g << 8 | b << 16 | byte(size * 128.) << 24,
        }
    }

    /// Owning voxel in the body's lattice.
    pub fn cell(self) -> IVec3 {
        IVec3::from_array(self.cell)
    }

    /// Row in the plant shape table.
    #[must_use]
    pub fn shape(self) -> u8 {
        (self.placement >> 27) as u8
    }

    /// Scale of the whole plant.
    #[must_use]
    pub fn size(self) -> f32 {
        (self.colour >> 24) as f32 / 128.
    }

    /// Camera-independent thinning order in [0, 1), shared with the vertex shader.
    #[must_use]
    pub fn lod_rank(self) -> f32 {
        f32::from(self.rotation_hash() >> 8) / 256.
    }

    fn rotation_hash(self) -> u16 {
        (self.placement.wrapping_mul(0x9e37_79b9) >> 16) as u16
    }

    /// Nudge the random rotation to place the thinning rank within 0.03 of the
    /// requested rank in [0, 1), modulo one. The packed root stays fixed.
    #[must_use]
    pub fn with_lod_rank(mut self, rank: f32) -> Self {
        // Adding two angle units moves the hash backwards by 3214/65536
        // of a turn (2 × 0x79b9 = 65536 - 3214). Stay within the angle byte.
        let forward = self.placement & (1 << 23) == 0;
        let target = (rank * 65536.) as u16;
        let delta = if forward {
            self.rotation_hash().wrapping_sub(target)
        } else {
            target.wrapping_sub(self.rotation_hash())
        };
        let steps = (u32::from(delta) + 1607) / 3214;
        if forward {
            self.placement += steps << 17;
        } else {
            self.placement -= steps << 17;
        }
        self
    }
}

/// A ribbon in local (u, up, v) metres, tapered about its centre line.
/// The window selects the part of the analytic blade or petal texture to sample.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct PlantRect {
    /// Midpoint at the base, and tip width relative to the base.
    pub root: [f32; 4],
    /// Width vector and wind response.
    pub across: [f32; 4],
    /// Vector to tip and ground tint weight.
    pub along: [f32; 4],
    /// Linear colour and analytic texture index from the plant table.
    pub colour: [f32; 4],
    /// Texture bounds u0, v0, u1, v1.
    pub window: [f32; 4],
}

#[derive(Debug)]
pub(crate) struct Plants {
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
    shapes: wgpu::Buffer,
    clock: wgpu::Buffer,
    instances: Option<wgpu::Buffer>,
    count: u32,
    indices: u32,
    time: f32,
}

impl Plants {
    pub(crate) fn new(
        gpu: &GpuContext,
        opaque: &wgpu::RenderPipeline,
        shapes: &[PlantRect],
        stride: u32,
    ) -> Result<Self, RenderError> {
        if !(1..=64).contains(&stride)
            || shapes.is_empty()
            || !shapes.len().is_multiple_of(stride as usize)
            || shapes.len() > stride as usize * 32
        {
            return Err(super::super::VoxelError::InvalidConfig {
                reason: "invalid plant rectangle table",
            }
            .into());
        }
        let module = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/plants.wgsl")?;
        capture(gpu, "meadow plants", |device| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("plant shapes and wind"),
                entries: &[
                    storage_entry(0, wgpu::ShaderStages::VERTEX, true),
                    uniform_entry::<[u32; 4]>(1, wgpu::ShaderStages::VERTEX),
                ],
            });
            let shapes = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("plant shapes"),
                contents: bytemuck::cast_slice(shapes),
                usage: wgpu::BufferUsages::STORAGE,
            });
            let clock = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("plant clock"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = bind_group(
                device,
                "plant shapes and wind",
                &layout,
                &[shapes.as_entire_binding(), clock.as_entire_binding()],
            );
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("plant g-buffer"),
                bind_group_layouts: &[
                    Some(&opaque.get_bind_group_layout(0)),
                    Some(&opaque.get_bind_group_layout(1)),
                    Some(&layout),
                ],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("plants"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_plant"),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[("stride", f64::from(stride))],
                        ..Default::default()
                    },
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<PlantInstance>() as u64,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &wgpu::vertex_attr_array![0 => Sint32x3, 1 => Uint32x2],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_plant"),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(ALBEDO_FORMAT.into()),
                        Some(NORMAL_FORMAT.into()),
                        Some(MATERIAL_FORMAT.into()),
                        Some(wgpu::TextureFormat::Rg16Float.into()),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            });
            Self {
                pipeline,
                group,
                shapes,
                clock,
                instances: None,
                count: 0,
                indices: stride * 6,
                time: 0.,
            }
        })
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.shapes.size()
            + self.clock.size()
            + self.instances.as_ref().map_or(0, wgpu::Buffer::size)
    }

    pub(crate) fn clear(&mut self) {
        self.instances = None;
        self.count = 0;
    }

    pub(crate) fn update(
        &mut self,
        gpu: &GpuContext,
        object: u32,
        radius: f32,
        time: f32,
        list: Option<&[PlantInstance]>,
    ) -> Result<(), RenderError> {
        if let Some(list) = list {
            let bytes = bytemuck::cast_slice(list);
            let len = bytes.len() as u64;
            if len > self.instances.as_ref().map_or(0, wgpu::Buffer::size) {
                self.instances = Some(capture(gpu, "plant instances", |device| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("plant instances"),
                        size: len.next_multiple_of(65536),
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                })?);
            }
            if len > 0 {
                gpu.queue
                    .write_buffer(self.instances.as_ref().expect("allocated above"), 0, bytes);
            }
            self.count = list.len() as u32;
        }
        gpu.queue.write_buffer(
            &self.clock,
            0,
            bytemuck::bytes_of(&[
                object,
                radius.to_bits(),
                time.to_bits(),
                self.time.to_bits(),
            ]),
        );
        self.time = time;
        Ok(())
    }

    pub(crate) fn drawable(&self) -> bool {
        self.count != 0
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, indices: &wgpu::Buffer) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, &self.group, &[]);
        pass.set_vertex_buffer(0, self.instances.as_ref().expect("nonempty list").slice(..));
        pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..self.indices, 0, 0..self.count);
    }
}
