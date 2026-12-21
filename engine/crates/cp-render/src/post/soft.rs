//! One compute dispatch into the output-sized post target, after TAA (LICHT §7.4).

use bytemuck::{Pod, Zeroable};

use super::SoftSettings;
use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId};
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::shader::ShaderLibrary;
use crate::voxel::{HDR_FORMAT, light_frame::LightFrame};

/// Bindings for the current frame. The sky layer is deliberately absent.
#[derive(Clone, Copy, Debug)]
pub struct SoftInputs<'a> {
    /// The frame's [`LightFrame`] uniform buffer.
    pub light: &'a wgpu::Buffer,
    /// Output-sized linear scene HDR after TAA and any far terrain.
    pub scene: &'a wgpu::TextureView,
    /// Render-sized albedo including the fade code in alpha.
    pub albedo: &'a wgpu::TextureView,
    /// Render-sized material including the packed light slot in B.
    pub material: &'a wgpu::TextureView,
    /// Render-sized reversed-Z depth.
    pub depth: &'a wgpu::TextureView,
    /// Optional RGB transmission along the ray to the surface. None disables haze.
    pub aerial: Option<&'a wgpu::TextureView>,
    /// Full sampled view of the completed bloom chain, or None for no bloom.
    pub bloom: Option<&'a wgpu::TextureView>,
    /// Output-sized Rgba16Float storage view distinct from all inputs.
    pub target: &'a wgpu::TextureView,
}

#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
struct SoftUniform {
    night_weight: f32,
    band: u32,
    haze: u32,
    /// Bit 0 sharpen, bit 1 mix the bloom chain, upper 16 bits local adaptation (unorm).
    effects: u32,
}

fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 10] {
    use wgpu::{BindingType, TextureSampleType, TextureViewDimension::D2};
    let uniform = |size| BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: wgpu::BufferSize::new(size as u64),
    };
    let texture = |sample_type| BindingType::Texture {
        sample_type,
        view_dimension: D2,
        multisampled: false,
    };
    let float = TextureSampleType::Float { filterable: false };
    let types = [
        uniform(size_of::<LightFrame>()),
        uniform(size_of::<SoftUniform>()),
        texture(float),
        texture(float),
        texture(float),
        texture(TextureSampleType::Depth),
        texture(float),
        BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: HDR_FORMAT,
            view_dimension: D2,
        },
        texture(TextureSampleType::Float { filterable: true }),
        BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
    ];
    std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
        binding: i as u32,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: types[i],
        count: None,
    })
}

#[derive(Debug)]
struct Bindings {
    light: wgpu::Buffer,
    views: [wgpu::TextureView; 7],
    group: wgpu::BindGroup,
}

/// One startup pipeline, one parameter buffer and cached groups for the two
/// alternating history views and the optional far-terrain view.
#[derive(Debug)]
pub struct SoftPass {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    bloom_sampler: wgpu::Sampler,
    groups: Vec<Bindings>,
}

impl SoftPass {
    /// Release cached views and bind groups from the previous frame graph.
    pub fn invalidate(&mut self) {
        self.groups.clear();
    }

    /// Create once for an E5 renderer.
    ///
    /// # Errors
    /// Returns shader validation, allocation or device errors.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "post/soft.wgsl")?;
        capture(gpu, "E5 soft pipeline", |device| {
            let label = Some("E5 soft");
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label,
                entries: &layout_entries(),
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label,
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label,
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some("cs_soft"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label,
                size: size_of::<SoftUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bloom_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("E5 bloom reconstruction"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            Self {
                pipeline,
                layout,
                params,
                bloom_sampler,
                groups: Vec::with_capacity(3),
            }
        })
    }

    fn bindings(&mut self, gpu: &GpuContext, inputs: SoftInputs<'_>) -> Result<usize, RenderError> {
        // Disabled inputs reuse a readable float view. Neither branch samples
        // its fallback when the corresponding option is absent.
        let views = [
            inputs.scene,
            inputs.albedo,
            inputs.material,
            inputs.depth,
            inputs.aerial.unwrap_or(inputs.scene),
            inputs.target,
            inputs.bloom.unwrap_or(inputs.scene),
        ];
        if let Some(index) = self
            .groups
            .iter()
            .position(|cached| &cached.light == inputs.light && cached.views.each_ref() == views)
        {
            return Ok(index);
        }
        if self.groups.len() >= 3
            || self
                .groups
                .first()
                .is_some_and(|b| &b.views[5] != inputs.target)
        {
            self.groups.clear();
        }
        let group = capture(gpu, "E5 soft bindings", |device| {
            let entries: [_; 10] = std::array::from_fn(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: match i {
                    0 => inputs.light.as_entire_binding(),
                    1 => self.params.as_entire_binding(),
                    9 => wgpu::BindingResource::Sampler(&self.bloom_sampler),
                    _ => wgpu::BindingResource::TextureView(views[i - 2]),
                },
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("E5 soft"),
                layout: &self.layout,
                entries: &entries,
            })
        })?;
        let index = self.groups.len();
        self.groups.push(Bindings {
            light: inputs.light.clone(),
            views: views.map(Clone::clone),
            group,
        });
        Ok(index)
    }

    /// Encode the declared soft pass once, with one invocation per output pixel.
    ///
    /// # Errors
    /// Returns errors for invalid exposure, bad views, an invalid pass or a lost device.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        inputs: SoftInputs<'_>,
        settings: SoftSettings,
    ) -> Result<(), RenderError> {
        if !settings.pre_exposure.is_finite() || settings.pre_exposure <= 0. {
            return Err(FrameGraphError::InvalidSettings {
                reason: "post pre-exposure must be finite and positive",
            }
            .into());
        }
        // A disabled aerial input may already alias the post storage view.
        // Remove it before binding, even though its WGSL branch is disabled.
        let inputs = SoftInputs {
            aerial: inputs.aerial.filter(|_| settings.haze),
            ..inputs
        };
        let params = SoftUniform {
            night_weight: settings.night_weight(),
            band: u32::from(settings.band),
            haze: u32::from(inputs.aerial.is_some()),
            effects: settings.effects(inputs.bloom.is_some()),
        };
        let index = self.bindings(gpu, inputs)?;
        let (w, h) = frame.output_size();
        let mut compute = frame.begin_compute_pass(pass)?;
        gpu.queue
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        compute.set_pipeline(&self.pipeline);
        compute.set_bind_group(0, &self.groups[index].group, &[]);
        compute.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        Ok(())
    }
}
