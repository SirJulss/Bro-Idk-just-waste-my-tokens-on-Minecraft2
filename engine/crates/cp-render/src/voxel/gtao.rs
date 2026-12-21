//! Ground-truth ambient occlusion (LICHT §5.1).

use super::{GpuFrame, light_frame::LightFrame, taa::GpuTaaFrame};
use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId};
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::shader::ShaderLibrary;

/// All GTAO work shares one startup compute pipeline.
pub const GTAO_PIPELINES: usize = 1;

/// Inputs to one GTAO pass. Geometry textures have the render dimensions.
#[derive(Clone, Copy, Debug)]
pub struct GtaoInputs<'a> {
    /// Current voxel frame.
    pub frame: &'a wgpu::Buffer,
    /// Effective E5 light frame.
    pub light: &'a wgpu::Buffer,
    /// Reprojection matrices of the current TAA frame.
    pub taa: &'a wgpu::Buffer,
    /// G-buffer normal, octahedrally encoded.
    pub normal: &'a wgpu::TextureView,
    /// G-buffer material, including the transmission class of thin plants.
    pub material: &'a wgpu::TextureView,
    /// Reversed-Z depth, 0 for no geometry.
    pub depth: &'a wgpu::TextureView,
    /// Motion in render pixels or the static geometry sentinel.
    pub velocity: &'a wgpu::TextureView,
    /// Rgba8Unorm, one texel per 2 × 2 AO samples.
    pub target: &'a wgpu::TextureView,
    /// Explicit history invalidation, including camera cuts.
    pub reset: bool,
}

#[derive(Debug)]
struct History {
    uniforms: [wgpu::Buffer; 3],
    views: [wgpu::TextureView; 5],
    groups: [wgpu::BindGroup; 3],
    next: usize,
}

/// Horizon integration and depth-tested temporal filtering.
#[derive(Debug)]
pub struct GtaoPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    history: Option<History>,
}

impl GtaoPass {
    /// Drop the cached G-buffer views and both history textures when ambient
    /// occlusion is disabled or the render targets are replaced.
    pub fn invalidate(&mut self) {
        self.history = None;
    }

    /// Create once for the E5 renderer.
    ///
    /// # Errors
    /// Shader, layout and device errors.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        use wgpu::{BindingType, TextureSampleType, TextureViewDimension::D2};
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/gtao.wgsl")?;
        capture(gpu, "GTAO", |device| {
            let label = Some("GTAO");
            let uniform = |bytes: usize| BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(bytes as u64),
            };
            let texture = |sample_type| BindingType::Texture {
                sample_type,
                view_dimension: D2,
                multisampled: false,
            };
            let storage = |format| BindingType::StorageTexture {
                format,
                view_dimension: D2,
                access: wgpu::StorageTextureAccess::WriteOnly,
            };
            let float = TextureSampleType::Float { filterable: false };
            let types = [
                uniform(size_of::<GpuFrame>()),
                uniform(size_of::<LightFrame>()),
                uniform(size_of::<GpuTaaFrame>()),
                texture(float),
                texture(TextureSampleType::Depth),
                texture(float),
                texture(TextureSampleType::Uint),
                storage(wgpu::TextureFormat::R32Uint),
                storage(wgpu::TextureFormat::Rgba8Unorm),
                texture(float),
            ];
            let entries: [_; 10] = std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: types[i],
                count: None,
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label,
                entries: &entries,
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
                entry_point: Some("cs_gtao"),
                compilation_options: Default::default(),
                cache: None,
            });
            Self {
                layout,
                pipeline,
                history: None,
            }
        })
    }

    /// Cached AO/depth ping-pong and the single reset texel in bytes.
    pub fn history_bytes(&self) -> u64 {
        self.history.as_ref().map_or(0, |h| {
            let t = h.views[3].texture();
            4 + 2 * 4 * 4 * u64::from(t.width()) * u64::from(t.height())
        })
    }

    /// Record one compute pass. Each frame samples the previous texture and
    /// writes the other one, with a separate immutable reset binding for cuts.
    ///
    /// # Errors
    /// Incompatible targets, device or graph errors.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        inputs: GtaoInputs<'_>,
    ) -> Result<(), RenderError> {
        let uniforms = [inputs.frame, inputs.light, inputs.taa];
        let views = [
            inputs.normal,
            inputs.depth,
            inputs.velocity,
            inputs.target,
            inputs.material,
        ];
        let t = inputs.target.texture();
        let (w, h) = (t.width(), t.height());
        if self
            .history
            .as_ref()
            .is_none_or(|old| old.uniforms.each_ref() != uniforms || old.views.each_ref() != views)
        {
            let size = inputs.depth.texture().size();
            if inputs.normal.texture().size() != size
                || inputs.velocity.texture().size() != size
                || inputs.material.texture().size() != size
                || ![2, 4]
                    .into_iter()
                    .any(|d| (w, h) == (size.width.div_ceil(d), size.height.div_ceil(d)))
            {
                return Err(FrameGraphError::InvalidSettings {
                    reason: "invalid GTAO dimensions",
                }
                .into());
            }
            self.history = Some(capture(gpu, "GTAO history", |device| {
                let texture = |width, height| {
                    device
                        .create_texture(&wgpu::TextureDescriptor {
                            label: Some("GTAO visibility and depth"),
                            size: wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::R32Uint,
                            usage: wgpu::TextureUsages::STORAGE_BINDING
                                | wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        })
                        .create_view(&Default::default())
                };
                let slots = [texture(2 * w, 2 * h), texture(2 * w, 2 * h)];
                let empty = texture(1, 1);
                let groups = std::array::from_fn(|i| {
                    use wgpu::BindingResource::TextureView as View;
                    let previous = if i == 2 { &empty } else { &slots[1 - i] };
                    let next = &slots[i % 2];
                    let entries: [_; 10] = std::array::from_fn(|j| wgpu::BindGroupEntry {
                        binding: j as u32,
                        resource: match j {
                            0..=2 => uniforms[j].as_entire_binding(),
                            3..=5 => View(views[j - 3]),
                            6 => View(previous),
                            7 => View(next),
                            8 => View(inputs.target),
                            _ => View(inputs.material),
                        },
                    });
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GTAO"),
                        layout: &self.layout,
                        entries: &entries,
                    })
                });
                History {
                    uniforms: uniforms.map(Clone::clone),
                    views: views.map(Clone::clone),
                    groups,
                    next: 2,
                }
            })?);
        }
        let history = self.history.as_mut().expect("history prepared above");
        let index = if inputs.reset { 2 } else { history.next };
        let mut compute = frame.begin_compute_pass(pass)?;
        compute.set_pipeline(&self.pipeline);
        compute.set_bind_group(0, &history.groups[index], &[]);
        compute.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        history.next = 1 - index % 2;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::shader::{ShaderLibrary, ShaderTarget};

    fn slice_visibility(cos_left: f32, cos_right: f32, angle: f32) -> f32 {
        use cp_core::det;
        // Evaluate the analytic cosine-weighted arc on each side of the eye ray.
        let arc = |cosine: f32, offset: f32| {
            let theta = det::min(det::acos(cosine), std::f32::consts::FRAC_PI_2 + offset);
            let sine = det::sin(theta);
            0.5 * (det::cos(offset) * sine * sine
                + det::sin(offset) * (theta - sine * det::cos(theta)))
        };
        (arc(cos_left, -angle) + arc(cos_right, angle)) / (arc(-1., -angle) + arc(-1., angle))
    }

    fn history(current: f32, previous: f32, z: f32, old_z: f32) -> f32 {
        if old_z <= 0. || (z - old_z).abs() > z * 0.02 {
            current
        } else {
            current + 0.8 * (previous - current)
        }
    }

    #[test]
    fn gtao_preserves_the_plane_and_darkens_the_foot_of_a_step() {
        use cp_core::det;
        assert!((slice_visibility(0., 0., 0.) - 1.).abs() < 1e-5);
        assert!((slice_visibility(-1., -1., 0.4) - 1.).abs() < 1e-5);
        let step = slice_visibility(0., 0.8, 0.);
        assert!((step - 0.68).abs() < 1e-5);
        assert!(slice_visibility(0., 0.95, 0.) < step);
        assert!((step - slice_visibility(0.8, 0., 0.)).abs() < 1e-5);

        // Independent midpoint quadrature of the visible cosine-weighted
        // hemisphere, including a tilted receiver on either side of the step.
        let integrate = |horizon: f32, tilt: f32| -> f32 {
            let width = det::acos(horizon) / 1024.;
            let mut sum = 0.;
            for i in 0..1024 {
                let theta = (i as f32 + 0.5) * width;
                sum += det::max(0., det::cos(theta - tilt)) * det::sin(theta);
            }
            sum * width
        };
        for angle in [-0.5, 0., 0.5] {
            let reference = (integrate(0., -angle) + integrate(0.8, angle))
                / (integrate(-1., -angle) + integrate(-1., angle));
            assert!((slice_visibility(0., 0.8, angle) - reference).abs() < 1e-5);
        }
    }

    #[test]
    fn gtao_rejects_disoccluded_history() {
        assert_eq!(history(0.2, 0.9, 0.3, 0.), 0.2);
        assert_eq!(history(0.2, 0.9, 0.3, 0.5), 0.2);
        let accumulated = history(0.2, 0.9, 0.3, 0.3001);
        assert!(accumulated > 0.2 && accumulated < 0.9);
    }

    #[test]
    fn gtao_wgsl_has_separate_history_and_mask_outputs() {
        let lib = ShaderLibrary::builtin();
        let module = lib
            .validate("voxel/gtao.wgsl", &ShaderTarget::baseline())
            .unwrap()
            .module;
        assert_eq!(module.entry_points.len(), 1);
        assert_eq!(module.entry_points[0].name, "cs_gtao");
        assert_eq!(module.entry_points[0].workgroup_size, [8, 8, 1]);
        let names = module
            .global_variables
            .iter()
            .filter_map(|(_, v)| {
                v.binding
                    .as_ref()
                    .map(|b| (b.binding, v.name.as_deref().unwrap()))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                (0, "frame"),
                (1, "light"),
                (2, "taa"),
                (3, "normal"),
                (4, "depth"),
                (5, "velocity"),
                (6, "previous_ao"),
                (7, "next_ao"),
                (8, "ao_mask"),
                (9, "material"),
            ]
        );
        let sampling = lib
            .validate("voxel/ambient_sample.wgsl", &ShaderTarget::baseline())
            .unwrap()
            .module;
        for name in ["e5_gtao_visibility", "e5_multi_bounce"] {
            assert!(
                sampling
                    .functions
                    .iter()
                    .any(|(_, f)| f.name.as_deref() == Some(name))
            );
        }
    }
}
