//! What the voxel renderer creates once at start-up: the bind group layouts and every pipeline,
//! the per-frame buffers, the static index buffer and the frame graph declaration (contract
//! §5.3 "No shader stutter").

pub(crate) mod e5;
pub(crate) mod lighting;
pub(crate) mod plants;
pub(crate) mod resolve;
pub(crate) mod trees;

pub(crate) use e5::{E5GraphOptions, graph_desc_e5};

use cp_core::quad::{QUAD_INDEX_PATTERN, QUAD_VERTICES};

use super::hiz::HiZLayouts;
use super::layout::{
    COUNTER_WORDS, CULL_WORKGROUP, DRAW_CLASSES, GpuFrame, MAX_ITEM_QUADS, SEGMENTS,
};
use super::taa::{GpuTaa, GpuTaaFrame, HISTORY_FORMAT};
use crate::bodies::UniverseData;
use crate::error::RenderError;
use crate::frame_graph::{FrameGraphDesc, PassId, TransientDesc, TransientId, TransientSize};
use crate::gpu::GpuContext;
use crate::scope::capture;

/// G-buffer albedo: sRGB colour; alpha is the fade code for the lighting pass in 255ths (255 an
/// item that keeps every threshold, 1 + level a fading child, 18 + level a fading parent, 0 no
/// geometry; contract §5.3 left it unused).
pub const ALBEDO_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// G-buffer normal (octahedral, rg) and roughness (b).
pub const NORMAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;
/// G-buffer material: metallic (r), emissive strength `e / (1 + e)` (g).
pub const MATERIAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Reversed-Z depth, cleared to 0, compare `Greater`.
pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Scene-linear colour of the lighting pass (contract §7).
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Fragment counts of the overdraw view.
pub const OVERDRAW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;

/// Name of the cull pass (draw path A; the early phase with Hi-Z) in the frame graph and its
/// timings.
pub const PASS_CULL: &str = "cull";
/// Name of the G-buffer pass (the early phase with Hi-Z).
pub const PASS_GBUFFER: &str = "gbuffer";
/// Name of the pass that builds the Hi-Z pyramid from the early depth (path A, Hi-Z on).
pub const PASS_HIZ: &str = "hiz";
/// Name of the cull pass of the late phase (path A, Hi-Z on).
pub const PASS_CULL_LATE: &str = "cull_late";
/// Name of the G-buffer pass of the late phase (path A, Hi-Z on).
pub const PASS_GBUFFER_LATE: &str = "gbuffer_late";
/// Name of the overdraw pass (overdraw view only).
pub const PASS_OVERDRAW: &str = "overdraw";
/// Name of the lighting pass.
pub const PASS_LIGHTING: &str = "lighting";
/// Name of the temporal anti-aliasing pass (renderers with temporal anti-aliasing only).
pub const PASS_TAA: &str = "taa";
/// Name of the tone-mapping and debug-view pass into the output.
pub const PASS_COMPOSITE: &str = "composite";
/// Name of the chunk-bounds pass (chunk-bounds view only).
pub const PASS_BOUNDS: &str = "bounds";
/// Name of the overlay pass (frames with an overlay only).
pub const PASS_OVERLAY: &str = "overlay";

/// Render and compute pipelines of the renderer, the overlay's included; all are created by
/// [`VoxelRenderer::new`](super::VoxelRenderer::new) and none later (contract §5.3 "No shader
/// stutter"; fewer than 64, docs/STREAMING.md §6.1).
pub const PIPELINE_COUNT: usize = 23 + super::far_body::FAR_BODY_PIPELINES;

const _: () = assert!(PIPELINE_COUNT < 64);

/// The transients and passes of the frame graph.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphIds {
    pub(crate) albedo: TransientId,
    pub(crate) normal: TransientId,
    pub(crate) material: TransientId,
    pub(crate) depth: TransientId,
    pub(crate) overdraw: TransientId,
    pub(crate) hdr: TransientId,
    pub(crate) sky: Option<TransientId>,
    pub(crate) velocity: Option<TransientId>,
    pub(crate) cull: PassId,
    pub(crate) gbuffer: PassId,
    pub(crate) hiz: PassId,
    pub(crate) cull_late: PassId,
    pub(crate) gbuffer_late: PassId,
    pub(crate) plants: Option<PassId>,
    pub(crate) overdraw_pass: PassId,
    pub(crate) eclipse: Option<PassId>,
    pub(crate) lighting: PassId,
    pub(crate) after_lighting: Option<PassId>,
    pub(crate) taa: PassId,
    pub(crate) sky_layer: Option<PassId>,
    pub(crate) far_terrain: Option<PassId>,
    pub(crate) composite: PassId,
    pub(crate) bounds: PassId,
    pub(crate) overlay_3d: Option<PassId>,
    pub(crate) overlay: PassId,
}

/// Every pipeline of the voxel renderer except the overlay's.
#[derive(Debug)]
pub(crate) struct Pipelines {
    pub(crate) cull_count: wgpu::ComputePipeline,
    pub(crate) cull_scan: wgpu::ComputePipeline,
    pub(crate) cull_scatter: wgpu::ComputePipeline,
    pub(crate) cull_count_late: wgpu::ComputePipeline,
    pub(crate) cull_scatter_late: wgpu::ComputePipeline,
    pub(crate) hiz_depth: wgpu::ComputePipeline,
    pub(crate) hiz_reduce: wgpu::ComputePipeline,
    pub(crate) gbuffer_opaque: wgpu::RenderPipeline,
    pub(crate) gbuffer_cutout: wgpu::RenderPipeline,
    /// The Holes view's two-sided pipeline for opaque and fluid items.
    pub(crate) gbuffer_holes: wgpu::RenderPipeline,
    pub(crate) overdraw: wgpu::RenderPipeline,
    pub(crate) lighting: wgpu::RenderPipeline,
    pub(crate) universe: Option<UniversePipelines>,
    pub(crate) taa: wgpu::RenderPipeline,
    pub(crate) composite: wgpu::RenderPipeline,
    pub(crate) bounds: wgpu::RenderPipeline,
}

#[derive(Debug)]
pub(crate) struct UniversePipelines {
    /// Full and simple surfaces, each with and without a tiled eclipse.
    pub(crate) e4: Option<[[wgpu::RenderPipeline; 2]; 2]>,
    pub(crate) eclipse: wgpu::ComputePipeline,
    pub(crate) limit_hdr: wgpu::RenderPipeline,
    pub(crate) composite_sky: wgpu::RenderPipeline,
}

/// The layouts of the bind groups that are made per frame (over transient textures).
#[derive(Debug)]
pub(crate) struct Layouts {
    pub(crate) eclipse_tiles: wgpu::BindGroupLayout,
    pub(crate) eclipse_output: wgpu::BindGroupLayout,
    pub(crate) lighting: wgpu::BindGroupLayout,
    pub(crate) taa: wgpu::BindGroupLayout,
    pub(crate) composite: wgpu::BindGroupLayout,
    pub(crate) sky: wgpu::BindGroupLayout,
    /// Linear filtering, clamped to the edge: the history of temporal anti-aliasing.
    pub(crate) history_sampler: wgpu::Sampler,
}

/// The buffers of the frame: uniform, draw lists of both culling phases, counters, cull
/// scratch, the per-item history of Hi-Z culling, static indices.
#[derive(Debug)]
pub(crate) struct FrameBuffers {
    pub(crate) frame: wgpu::Buffer,
    pub(crate) universe: Option<wgpu::Buffer>,
    pub(crate) taa: wgpu::Buffer,
    /// Indirect arguments: per phase and class `class_capacity` slots of five words.
    pub(crate) args: wgpu::Buffer,
    /// Buckets, one per draw slot.
    pub(crate) buckets: wgpu::Buffer,
    pub(crate) counters: wgpu::Buffer,
    pub(crate) scratch: wgpu::Buffer,
    /// One word per item index: 0 visible, 1 occluded at the last late phase.
    pub(crate) history: wgpu::Buffer,
    pub(crate) indices: wgpu::Buffer,
}

impl FrameBuffers {
    /// Bytes of the buffers sized by the item table (draw lists of both phases, counters,
    /// scratch, indices), of the uniforms, and of the per-item history of Hi-Z culling.
    pub(crate) fn bytes(&self) -> (u64, u64, u64) {
        let lists = self.args.size()
            + self.buckets.size()
            + self.counters.size()
            + self.scratch.size()
            + self.indices.size();
        (
            lists,
            self.frame.size()
                + self.universe.as_ref().map_or(0, wgpu::Buffer::size)
                + self.taa.size(),
            self.history.size(),
        )
    }
}

/// Offsets of the cull scratch buffer, in words: item states `[0, max items)`, then one row of
/// `max_blocks` block sums per segment from `block_base`, then one total per segment from
/// `total_base`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScratchLayout {
    pub(crate) max_blocks: u32,
    pub(crate) block_base: u32,
    pub(crate) total_base: u32,
    pub(crate) words: u64,
}

impl ScratchLayout {
    pub(crate) fn new(max_items: u32) -> Self {
        let max_blocks = max_items.div_ceil(CULL_WORKGROUP);
        let block_base = max_items;
        let total_base = block_base + SEGMENTS * max_blocks;
        Self {
            max_blocks,
            block_base,
            total_base,
            words: u64::from(total_base + SEGMENTS),
        }
    }
}

#[derive(Debug)]
pub(crate) struct EclipseTiles {
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) write: wgpu::BindGroup,
    pub(crate) read: wgpu::BindGroup,
}

/// The bind groups over this frame's transient textures (and the history textures of temporal
/// anti-aliasing), kept while the textures stay.
#[derive(Debug)]
pub(crate) struct TransientBindings {
    pub(crate) coverage: Option<wgpu::TextureView>,
    pub(crate) eclipse: Option<EclipseTiles>,
    /// The transient views, then the two history views if there are any.
    pub(crate) views: Vec<wgpu::TextureView>,
    pub(crate) lighting: wgpu::BindGroup,
    /// The composite pass over the lit image (no temporal anti-aliasing, or no history yet).
    pub(crate) composite: wgpu::BindGroup,
    pub(crate) sky: Option<wgpu::BindGroup>,
    /// Per history texture written: the resolve pass that reads the other one, and the
    /// composite pass over the one written.
    pub(crate) temporal: Option<[(wgpu::BindGroup, wgpu::BindGroup); 2]>,
}

/// Creates the frame buffers and fills the static index buffer. The draw lists hold both
/// culling phases: two times `DRAW_CLASSES` times `class_capacity` slots.
pub(crate) fn create_buffers(
    gpu: &GpuContext,
    class_capacity: u32,
    scratch: &ScratchLayout,
    max_items: u32,
    universe: bool,
) -> Result<FrameBuffers, RenderError> {
    use wgpu::BufferUsages as U;
    let slots = 2 * u64::from(DRAW_CLASSES) * u64::from(class_capacity);
    let buffers = capture(gpu, "voxel frame buffers", |device| {
        let buffer = |label: &str, size: u64, usage: U| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        FrameBuffers {
            frame: buffer(
                "voxel frame",
                size_of::<GpuFrame>() as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            universe: universe.then(|| {
                buffer(
                    "voxel universe lighting",
                    size_of::<UniverseData>() as u64,
                    U::UNIFORM | U::COPY_DST,
                )
            }),
            taa: buffer(
                "voxel taa",
                if universe {
                    size_of::<GpuTaaFrame>()
                } else {
                    size_of::<GpuTaa>()
                } as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            args: buffer(
                "voxel indirect args",
                slots * 20,
                U::STORAGE | U::INDIRECT | U::COPY_DST | U::COPY_SRC,
            ),
            buckets: buffer(
                "voxel buckets",
                slots * 8,
                U::STORAGE | U::VERTEX | U::COPY_DST | U::COPY_SRC,
            ),
            counters: buffer(
                "voxel counters",
                COUNTER_WORDS as u64 * 4,
                U::STORAGE | U::INDIRECT | U::COPY_DST | U::COPY_SRC,
            ),
            scratch: buffer(
                "voxel cull scratch",
                scratch.words * 4,
                U::STORAGE | U::COPY_DST | U::COPY_SRC,
            ),
            history: buffer(
                "voxel hiz history",
                u64::from(max_items) * 4,
                U::STORAGE | U::COPY_DST | U::COPY_SRC,
            ),
            indices: buffer(
                "voxel quad indices",
                u64::from(MAX_ITEM_QUADS) * QUAD_INDEX_PATTERN.len() as u64 * 4,
                U::INDEX | U::COPY_DST,
            ),
        }
    })?;
    let indices: Vec<u32> = (0..MAX_ITEM_QUADS)
        .flat_map(|quad| QUAD_INDEX_PATTERN.map(|index| quad * QUAD_VERTICES + index))
        .collect();
    gpu.queue
        .write_buffer(&buffers.indices, 0, bytemuck::cast_slice(&indices));
    Ok(buffers)
}

/// The shader modules the pipelines are made of.
pub(crate) struct Modules<'a> {
    pub(crate) cull: &'a wgpu::ShaderModule,
    pub(crate) hiz: &'a wgpu::ShaderModule,
    pub(crate) gbuffer: &'a wgpu::ShaderModule,
    pub(crate) lighting: &'a wgpu::ShaderModule,
    pub(crate) inactive_lighting: &'a wgpu::ShaderModule,
    pub(crate) taa: &'a wgpu::ShaderModule,
    pub(crate) composite: &'a wgpu::ShaderModule,
    pub(crate) bounds: &'a wgpu::ShaderModule,
}

/// Everything [`create_pipelines`] makes.
pub(crate) struct Created {
    pub(crate) pipelines: Pipelines,
    pub(crate) layouts: Layouts,
    pub(crate) cull_layout: wgpu::BindGroupLayout,
    pub(crate) geometry_layout: wgpu::BindGroupLayout,
    pub(crate) texture_layout: wgpu::BindGroupLayout,
    pub(crate) hiz_layouts: HiZLayouts,
    /// Block textures: linear, repeating, anisotropic.
    pub(crate) sampler: wgpu::Sampler,
    /// The ground map: linear, clamped to the edge.
    pub(crate) ground_sampler: wgpu::Sampler,
}

fn uniform_entry<T>(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size_of::<T>() as u64),
        },
        count: None,
    }
}

fn storage_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    read_only: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(
    binding: u32,
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

pub(crate) fn bind_group(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    resources: &[wgpu::BindingResource<'_>],
) -> wgpu::BindGroup {
    let entries: Vec<wgpu::BindGroupEntry<'_>> = (0..)
        .zip(resources)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

pub(crate) fn create_pipelines(
    device: &wgpu::Device,
    modules: &Modules<'_>,
    target_format: wgpu::TextureFormat,
    anisotropy: u16,
    universe: bool,
    e5_only: bool,
    painted: bool,
) -> Created {
    use wgpu::ShaderStages as S;
    let float = wgpu::TextureSampleType::Float { filterable: false };
    let d2 = wgpu::TextureViewDimension::D2;
    let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(label),
            entries,
        })
    };
    let cull_layout = layout(
        "voxel cull",
        &[
            uniform_entry::<GpuFrame>(0, S::COMPUTE),
            storage_entry(1, S::COMPUTE, true),
            storage_entry(2, S::COMPUTE, true),
            storage_entry(3, S::COMPUTE, false),
            storage_entry(4, S::COMPUTE, false),
            storage_entry(5, S::COMPUTE, false),
            storage_entry(6, S::COMPUTE, false),
            storage_entry(7, S::COMPUTE, false),
        ],
    );
    let hiz_layouts = HiZLayouts::new(device);
    let geometry_entries = [
        uniform_entry::<GpuFrame>(0, S::VERTEX_FRAGMENT),
        storage_entry(1, S::VERTEX, true),
        storage_entry(2, S::VERTEX, true),
        storage_entry(3, S::VERTEX, true),
        // The fragments read their material from the table (voxel/gbuffer.wgsl).
        storage_entry(4, S::VERTEX_FRAGMENT, true),
        storage_entry(5, S::FRAGMENT, true),
    ];
    let geometry_layout = layout(
        "voxel geometry",
        &geometry_entries[..5 + usize::from(painted)],
    );
    let filtering_sampler = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: S::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    };
    // Block textures and their sampler; the ground map (one layer, or six face maps) and its
    // sampler; the relief of the ground map (same sampler). The lighting pass binds the same
    // group for the relief.
    let d2_array = wgpu::TextureViewDimension::D2Array;
    let filterable = wgpu::TextureSampleType::Float { filterable: true };
    let texture_entries = [
        texture_entry(0, filterable, d2_array),
        filtering_sampler(1),
        texture_entry(2, filterable, d2_array),
        filtering_sampler(3),
        texture_entry(4, filterable, d2_array),
        uniform_entry::<[[[f32; 4]; 2]; 16]>(5, S::FRAGMENT),
    ];
    let texture_layout = layout(
        "voxel textures",
        &texture_entries[..5 + usize::from(universe)],
    );
    let mut lighting_entries = [
        uniform_entry::<GpuFrame>(0, S::FRAGMENT | S::COMPUTE),
        texture_entry(1, float, d2),
        texture_entry(2, float, d2),
        wgpu::BindGroupLayoutEntry {
            visibility: S::FRAGMENT | S::COMPUTE,
            ..texture_entry(3, float, d2)
        },
        wgpu::BindGroupLayoutEntry {
            visibility: S::FRAGMENT | S::COMPUTE,
            ..texture_entry(4, wgpu::TextureSampleType::Depth, d2)
        },
        uniform_entry::<UniverseData>(5, S::VERTEX_FRAGMENT | S::COMPUTE),
    ];
    if e5_only {
        // The diffuse prepass also reads albedo and normal.
        lighting_entries[1].visibility |= S::COMPUTE;
        lighting_entries[2].visibility |= S::COMPUTE;
    }
    let lighting_layout = layout(
        "voxel lighting",
        &lighting_entries[..5 + usize::from(universe)],
    );
    let composite_layout = layout(
        "voxel composite",
        &[
            uniform_entry::<GpuFrame>(0, S::FRAGMENT),
            texture_entry(1, float, d2),
            texture_entry(2, float, d2),
            texture_entry(3, float, d2),
            texture_entry(4, wgpu::TextureSampleType::Depth, d2),
            texture_entry(5, float, d2),
        ],
    );
    let taa_entries = [
        uniform_entry::<GpuFrame>(0, S::FRAGMENT),
        if universe {
            uniform_entry::<GpuTaaFrame>(1, S::FRAGMENT)
        } else {
            uniform_entry::<GpuTaa>(1, S::FRAGMENT)
        },
        texture_entry(2, float, d2),
        texture_entry(3, wgpu::TextureSampleType::Depth, d2),
        texture_entry(4, wgpu::TextureSampleType::Float { filterable: true }, d2),
        wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: S::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        texture_entry(6, float, d2),
    ];
    let taa_layout = layout("voxel taa", &taa_entries[..6 + usize::from(universe)]);
    let pipeline_layout = |label: &str, groups: &[Option<&wgpu::BindGroupLayout>]| {
        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(label),
            bind_group_layouts: groups,
            immediate_size: 0,
        })
    };
    let cull_pipeline_layout = pipeline_layout("voxel cull", &[Some(&cull_layout)]);
    let cull_late_pipeline_layout = pipeline_layout(
        "voxel cull late",
        &[Some(&cull_layout), Some(&hiz_layouts.cull)],
    );
    let hiz_depth_layout = pipeline_layout("voxel hiz depth", &[Some(&hiz_layouts.depth)]);
    let hiz_reduce_layout = pipeline_layout("voxel hiz reduce", &[Some(&hiz_layouts.reduce)]);
    let geometry_pipeline_layout = pipeline_layout(
        "voxel geometry",
        &[Some(&geometry_layout), Some(&texture_layout)],
    );
    let bounds_pipeline_layout = pipeline_layout("voxel bounds", &[Some(&geometry_layout)]);
    let lighting_pipeline_layout = pipeline_layout(
        "voxel lighting",
        &[Some(&lighting_layout), Some(&texture_layout)],
    );
    let eclipse_tiles = layout("read eclipse tiles", &[storage_entry(0, S::FRAGMENT, true)]);
    let eclipse_output = layout(
        "write eclipse tiles",
        &[storage_entry(0, S::COMPUTE, false)],
    );
    let eclipse_compute_layout = pipeline_layout(
        "classify eclipse tiles",
        &[Some(&lighting_layout), Some(&eclipse_output)],
    );
    let eclipse_render_layout = pipeline_layout(
        "shade eclipse tiles",
        &[
            Some(&lighting_layout),
            Some(&texture_layout),
            Some(&eclipse_tiles),
        ],
    );
    let taa_pipeline_layout = pipeline_layout("voxel taa", &[Some(&taa_layout)]);
    let composite_pipeline_layout = pipeline_layout("voxel composite", &[Some(&composite_layout)]);
    let sky_layout = layout("sky layer", &[texture_entry(0, float, d2)]);
    let sky_pipeline_layout = pipeline_layout(
        "composite with sky",
        &[Some(&composite_layout), Some(&sky_layout)],
    );

    let compute_in = |entry: &str, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: Some(layout),
            module,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        })
    };
    let compute = |entry: &str| compute_in(entry, &cull_pipeline_layout, modules.cull);

    let bucket_attributes = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Uint32x2,
        offset: 0,
        shader_location: 0,
    }];
    let bucket_buffers = [Some(wgpu::VertexBufferLayout {
        array_stride: 8,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &bucket_attributes,
    })];
    let quad_primitive = wgpu::PrimitiveState {
        topology: wgpu::PrimitiveTopology::TriangleList,
        strip_index_format: None,
        front_face: wgpu::FrontFace::Ccw,
        cull_mode: Some(wgpu::Face::Back),
        unclipped_depth: false,
        polygon_mode: wgpu::PolygonMode::Fill,
        conservative: false,
    };
    // The cutout pipeline draws both sides: foliage shows the inside of its crown through the
    // gaps of its leaves (`fs_cutout` discards the back faces of everything else).
    let two_sided_primitive = wgpu::PrimitiveState {
        cull_mode: None,
        ..quad_primitive
    };
    let depth = wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::Greater),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    };
    let gbuffer_targets = [
        Some(ALBEDO_FORMAT.into()),
        Some(NORMAL_FORMAT.into()),
        Some(MATERIAL_FORMAT.into()),
        Some(wgpu::TextureFormat::Rg16Float.into()),
    ];
    let additive = wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    };
    let overdraw_targets = [Some(wgpu::ColorTargetState {
        format: if universe {
            wgpu::TextureFormat::Rg16Float
        } else {
            OVERDRAW_FORMAT
        },
        blend: Some(wgpu::BlendState {
            color: additive,
            alpha: additive,
        }),
        write_mask: wgpu::ColorWrites::ALL,
    })];
    let voxel = |label: &str,
                 fragment: &str,
                 primitive: wgpu::PrimitiveState,
                 targets: &[Option<wgpu::ColorTargetState>],
                 depth_stencil: Option<wgpu::DepthStencilState>| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&geometry_pipeline_layout),
            vertex: wgpu::VertexState {
                module: modules.gbuffer,
                entry_point: Some("vs_voxel"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &bucket_buffers,
            },
            primitive,
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: modules.gbuffer,
                entry_point: Some(fragment),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets,
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let target = [Some(wgpu::ColorTargetState::from(target_format))];
    // Lighting covers the whole target once. MIN against a 60,000 clear value caps
    // each radiance channel at the attachment, before the next pass can sample it.
    let hdr_target = wgpu::ColorTargetState {
        format: HDR_FORMAT,
        blend: Some(wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Min,
            },
            alpha: wgpu::BlendComponent::REPLACE,
        }),
        write_mask: wgpu::ColorWrites::ALL,
    };
    let screen_with_options =
        |label: &str,
         module: &wgpu::ShaderModule,
         layout: &wgpu::PipelineLayout,
         vertex: &str,
         fragment: &str,
         topology: wgpu::PrimitiveTopology,
         targets: &[Option<wgpu::ColorTargetState>],
         constants: &[(&str, f64)],
         depth_stencil: Option<wgpu::DepthStencilState>| {
            let options = wgpu::PipelineCompilationOptions {
                constants,
                ..Default::default()
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vertex),
                    compilation_options: options.clone(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..wgpu::PrimitiveState::default()
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fragment),
                    compilation_options: options,
                    targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
    let screen = |label,
                  module,
                  layout: &wgpu::PipelineLayout,
                  vertex,
                  fragment,
                  topology,
                  targets: &[Option<wgpu::ColorTargetState>]| {
        screen_with_options(
            label,
            module,
            layout,
            vertex,
            fragment,
            topology,
            targets,
            &[],
            None,
        )
    };
    let lighting = |label, mode: u8, simple: bool| {
        let eclipse = mode == 2;
        let constants = [
            ("lighting_mode", f64::from(mode)),
            ("simple_surface", f64::from(simple)),
        ];
        let coverage = (mode != 0).then_some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(simple),
            depth_compare: Some(if simple {
                wgpu::CompareFunction::Always
            } else {
                wgpu::CompareFunction::Less
            }),
            stencil: Default::default(),
            bias: Default::default(),
        });
        screen_with_options(
            label,
            if mode == 0 {
                modules.inactive_lighting
            } else {
                modules.lighting
            },
            if eclipse {
                &eclipse_render_layout
            } else {
                &lighting_pipeline_layout
            },
            if mode == 0 {
                "vs_fullscreen"
            } else {
                "vs_universe"
            },
            match mode {
                0 => "fs_lighting",
                2 => "fs_eclipse",
                _ => "fs_universe",
            },
            wgpu::PrimitiveTopology::TriangleList,
            &[Some(hdr_target.clone())],
            if mode == 0 { &[] } else { &constants },
            coverage,
        )
    };
    let pipelines = Pipelines {
        cull_count: compute("cull_count"),
        cull_scan: compute("cull_scan"),
        cull_scatter: compute("cull_scatter"),
        cull_count_late: compute_in("cull_count_late", &cull_late_pipeline_layout, modules.cull),
        cull_scatter_late: compute("cull_scatter_late"),
        hiz_depth: compute_in("hiz_depth", &hiz_depth_layout, modules.hiz),
        hiz_reduce: compute_in("hiz_reduce", &hiz_reduce_layout, modules.hiz),
        gbuffer_opaque: voxel(
            "voxel g-buffer opaque",
            "fs_opaque",
            quad_primitive,
            &gbuffer_targets[..3 + usize::from(universe)],
            Some(depth.clone()),
        ),
        gbuffer_cutout: voxel(
            "voxel g-buffer cutout",
            "fs_cutout",
            two_sided_primitive,
            &gbuffer_targets[..3 + usize::from(universe)],
            Some(depth.clone()),
        ),
        gbuffer_holes: voxel(
            "voxel g-buffer holes",
            "fs_holes",
            two_sided_primitive,
            &gbuffer_targets[..3 + usize::from(universe)],
            Some(depth),
        ),
        overdraw: voxel(
            "voxel overdraw",
            "fs_overdraw",
            quad_primitive,
            &overdraw_targets,
            None,
        ),
        lighting: lighting("voxel lighting", 0, false),
        universe: universe.then(|| UniversePipelines {
            e4: (!e5_only).then(|| {
                [
                    [
                        lighting("universe lighting", 1, false),
                        lighting("simple universe lighting", 1, true),
                    ],
                    [
                        lighting("eclipse lighting", 2, false),
                        lighting("simple eclipse lighting", 2, true),
                    ],
                ]
            }),
            eclipse: compute_in(
                "classify_eclipse",
                &eclipse_compute_layout,
                modules.lighting,
            ),
            limit_hdr: screen(
                "limit HDR after extras",
                modules.taa,
                &pipeline_layout("limit HDR", &[]),
                "vs_fullscreen",
                "fs_limit_hdr",
                wgpu::PrimitiveTopology::TriangleList,
                &[Some(wgpu::ColorTargetState {
                    write_mask: wgpu::ColorWrites::COLOR,
                    ..hdr_target
                })],
            ),
            composite_sky: screen(
                "composite with sky",
                modules.composite,
                &sky_pipeline_layout,
                "vs_fullscreen",
                "fs_composite_sky",
                wgpu::PrimitiveTopology::TriangleList,
                &target,
            ),
        }),
        taa: screen(
            "voxel taa",
            modules.taa,
            &taa_pipeline_layout,
            "vs_fullscreen",
            if universe { "fs_taa_frame" } else { "fs_taa" },
            wgpu::PrimitiveTopology::TriangleList,
            &[Some(HISTORY_FORMAT.into())],
        ),
        composite: screen(
            "voxel composite",
            modules.composite,
            &composite_pipeline_layout,
            "vs_fullscreen",
            "fs_composite",
            wgpu::PrimitiveTopology::TriangleList,
            &target,
        ),
        bounds: screen(
            "voxel bounds",
            modules.bounds,
            &bounds_pipeline_layout,
            "vs_bounds",
            "fs_bounds",
            wgpu::PrimitiveTopology::LineList,
            &target,
        ),
    };
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("voxel block textures"),
        address_mode_u: wgpu::AddressMode::Repeat,
        address_mode_v: wgpu::AddressMode::Repeat,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        lod_min_clamp: 0.0,
        lod_max_clamp: 32.0,
        compare: None,
        anisotropy_clamp: anisotropy,
        border_color: None,
    });
    let ground_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("voxel ground map"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..wgpu::SamplerDescriptor::default()
    });
    let history_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("voxel taa history"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..wgpu::SamplerDescriptor::default()
    });
    Created {
        pipelines,
        layouts: Layouts {
            eclipse_tiles,
            eclipse_output,
            lighting: lighting_layout,
            taa: taa_layout,
            composite: composite_layout,
            sky: sky_layout,
            history_sampler,
        },
        cull_layout,
        geometry_layout,
        texture_layout,
        hiz_layouts,
        sampler,
        ground_sampler,
    }
}

pub(crate) fn graph_desc(universe: bool) -> (FrameGraphDesc, GraphIds) {
    let mut desc = FrameGraphDesc::new();
    let mut transient = |name: &str, format, usage| {
        desc.transient(TransientDesc::new(name, format, TransientSize::FULL).with_usage(usage))
    };
    let none = wgpu::TextureUsages::empty();
    let probe = if cfg!(test) {
        wgpu::TextureUsages::COPY_SRC
    } else {
        none
    };
    let albedo = transient("voxel.albedo", ALBEDO_FORMAT, probe);
    let normal = transient("voxel.normal", NORMAL_FORMAT, none);
    let material = transient("voxel.material", MATERIAL_FORMAT, probe);
    // The depth can be read back for the probes (docs/STREAMING.md §6.10).
    let depth = transient("voxel.depth", DEPTH_FORMAT, wgpu::TextureUsages::COPY_SRC);
    // Motion is consumed by TAA before E4 draws the optional overdraw view.
    let velocity =
        universe.then(|| transient("voxel.velocity", wgpu::TextureFormat::Rg16Float, probe));
    let overdraw = velocity.unwrap_or_else(|| transient("voxel.overdraw", OVERDRAW_FORMAT, none));
    let hdr = transient("voxel.hdr", HDR_FORMAT, probe);
    let sky = universe.then(|| transient("sky", HDR_FORMAT, probe));
    let cull = desc.compute_pass(PASS_CULL, &[], &[]);
    let mut gbuffer_targets = vec![albedo, normal, material, depth];
    gbuffer_targets.extend(velocity);
    let gbuffer = desc.render_pass(PASS_GBUFFER, &[], &gbuffer_targets);
    // Two-phase culling (docs/STREAMING.md §6.6): the pyramid of the early depth, the late
    // cull, and the late G-buffer pass, which loads what the early one wrote.
    let hiz = desc.compute_pass(PASS_HIZ, &[depth], &[]);
    let cull_late = desc.compute_pass(PASS_CULL_LATE, &[], &[]);
    let gbuffer_late = desc.render_pass(PASS_GBUFFER_LATE, &gbuffer_targets, &gbuffer_targets);
    let legacy_overdraw = (!universe).then(|| desc.render_pass(PASS_OVERDRAW, &[], &[overdraw]));
    let eclipse = universe.then(|| desc.compute_pass("eclipse_tiles", &[material, depth], &[]));
    let lighting = desc.render_pass(PASS_LIGHTING, &[albedo, normal, material, depth], &[hdr]);
    // The history textures of temporal anti-aliasing live outside the transient pool.
    let after_lighting =
        universe.then(|| desc.render_pass("after_lighting", &[hdr, depth], &[hdr]));
    let mut taa_inputs = vec![hdr, depth];
    taa_inputs.extend(velocity);
    let taa = desc.render_pass(PASS_TAA, &taa_inputs, &[]);
    let overdraw_pass =
        legacy_overdraw.unwrap_or_else(|| desc.render_pass(PASS_OVERDRAW, &[], &[overdraw]));
    let far_terrain = universe.then(|| desc.render_pass("far_terrain", &[depth, material], &[hdr]));
    let sky_layer = sky.map(|sky| desc.render_pass("sky_layer", &[depth, material, hdr], &[sky]));
    let mut composite_inputs = vec![hdr, albedo, normal, depth, overdraw];
    composite_inputs.extend(sky);
    let composite = desc.render_pass(PASS_COMPOSITE, &composite_inputs, &[]);
    let bounds = desc.render_pass(PASS_BOUNDS, &[], &[]);
    let overlay_3d = universe.then(|| desc.render_pass("overlay_3d", &[depth], &[]));
    let overlay = desc.render_pass(PASS_OVERLAY, &[], &[]);
    let ids = GraphIds {
        eclipse,
        albedo,
        normal,
        material,
        depth,
        overdraw,
        hdr,
        sky,
        velocity,
        sky_layer,
        far_terrain,
        after_lighting,
        overlay_3d,
        cull,
        gbuffer,
        hiz,
        cull_late,
        gbuffer_late,
        plants: None,
        overdraw_pass,
        lighting,
        taa,
        composite,
        bounds,
        overlay,
    };
    (desc, ids)
}

/// The uniform buffers the screen passes bind.
pub(crate) struct ScreenUniforms<'a> {
    pub(crate) frame: &'a wgpu::Buffer,
    pub(crate) universe: Option<&'a wgpu::Buffer>,
    pub(crate) taa: &'a wgpu::Buffer,
}

/// The eight transients followed by the two history views when resolving.
pub(crate) fn transient_bindings(
    gpu: &GpuContext,
    layouts: &Layouts,
    uniforms: &ScreenUniforms<'_>,
    views: Vec<wgpu::TextureView>,
) -> Result<TransientBindings, RenderError> {
    let [albedo, normal, material, depth, overdraw, hdr] = [0, 1, 2, 3, 4, 5].map(|k| &views[k]);
    let world_targets = if uniforms.universe.is_some() { 8 } else { 6 };
    let history = (views.len() == world_targets + 2)
        .then(|| [&views[world_targets], &views[world_targets + 1]]);
    let (lighting, composite, temporal, sky) =
        capture(gpu, "voxel screen bind groups", |device| {
            use wgpu::BindingResource::TextureView as View;
            let frame = uniforms.frame;
            let mut resources = vec![
                frame.as_entire_binding(),
                View(albedo),
                View(normal),
                View(material),
                View(depth),
            ];
            resources.extend(uniforms.universe.map(wgpu::Buffer::as_entire_binding));
            let lighting = bind_group(device, "voxel lighting", &layouts.lighting, &resources);
            let composite_over = |label: &str, color: &wgpu::TextureView| {
                bind_group(
                    device,
                    label,
                    &layouts.composite,
                    &[
                        frame.as_entire_binding(),
                        View(color),
                        View(albedo),
                        View(normal),
                        View(depth),
                        View(overdraw),
                    ],
                )
            };
            let composite = composite_over("voxel composite", hdr);
            let temporal = history.map(|history| {
                [0, 1].map(|written: usize| {
                    let mut resources = vec![
                        frame.as_entire_binding(),
                        uniforms.taa.as_entire_binding(),
                        View(hdr),
                        View(depth),
                        View(history[1 - written]),
                        wgpu::BindingResource::Sampler(&layouts.history_sampler),
                    ];
                    if uniforms.universe.is_some() {
                        resources.push(View(&views[7]));
                    }
                    let resolve = bind_group(device, "voxel taa", &layouts.taa, &resources);
                    (
                        resolve,
                        composite_over("voxel composite of the history", history[written]),
                    )
                })
            });
            let sky = uniforms
                .universe
                .map(|_| bind_group(device, "sky layer", &layouts.sky, &[View(&views[6])]));
            (lighting, composite, temporal, sky)
        })?;
    Ok(TransientBindings {
        coverage: None,
        eclipse: None,
        views,
        lighting,
        composite,
        temporal,
        sky,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_graph_declaration_is_valid() {
        let (legacy, _) = graph_desc(false);
        legacy.validate().unwrap();
        assert_eq!(legacy.passes().len(), 11);
        let (desc, ids) = graph_desc(true);
        desc.validate().unwrap();
        assert_eq!(desc.passes().len(), 16);
        assert!(ids.cull < ids.gbuffer && ids.gbuffer < ids.hiz && ids.hiz < ids.cull_late);
        assert!(ids.cull_late < ids.gbuffer_late && ids.gbuffer_late < ids.lighting);
        assert!(ids.lighting < ids.taa && ids.taa < ids.composite && ids.composite < ids.bounds);
        assert!(
            desc.usage(ids.depth)
                .contains(wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC)
        );
        let names: Vec<&str> = desc
            .passes()
            .iter()
            .map(|pass| pass.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                PASS_CULL,
                PASS_GBUFFER,
                PASS_HIZ,
                PASS_CULL_LATE,
                PASS_GBUFFER_LATE,
                "eclipse_tiles",
                PASS_LIGHTING,
                "after_lighting",
                PASS_TAA,
                PASS_OVERDRAW,
                "far_terrain",
                "sky_layer",
                PASS_COMPOSITE,
                PASS_BOUNDS,
                "overlay_3d",
                PASS_OVERLAY
            ]
        );
    }

    #[test]
    fn the_scratch_layout_has_room_for_every_block() {
        let layout = ScratchLayout::new(32_768);
        assert_eq!(layout.max_blocks, 128);
        assert_eq!(layout.block_base, 32_768);
        assert_eq!(layout.total_base, 32_768 + 42 * 128);
        assert_eq!(layout.words, u64::from(layout.total_base) + 42);
        let small = ScratchLayout::new(1);
        assert_eq!(small.max_blocks, 1);
    }
}
