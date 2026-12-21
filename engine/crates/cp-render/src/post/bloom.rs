//! Six-level scene-only bloom for the E5 universe path (LICHT §7.3).

use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId, TransientId};
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::shader::ShaderLibrary;
use crate::texture::full_mip_level_count;
use crate::voxel::HDR_FORMAT;

fn levels(size: (u32, u32)) -> Vec<(u32, u32)> {
    let (w, h) = (size.0.div_ceil(2), size.1.div_ceil(2));
    (0..full_mip_level_count(w, h).min(6))
        .map(|m| ((w >> m).max(1), (h >> m).max(1)))
        .collect()
}

#[derive(Debug)]
struct Pyramid {
    texture: wgpu::Texture,
    sizes: Vec<(u32, u32)>,
    first: wgpu::TextureView,
    sources: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    reductions: Vec<wgpu::BindGroup>,
}

/// One compute pipeline for up to six dispatches in one timed graph pass.
/// Rgba16Float is the storage-compatible fallback. The renderable packed
/// Rg11b10Ufloat feature permits attachments but does not permit storage writes.
#[derive(Debug)]
pub struct BloomPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    cached: Option<Pyramid>,
}

impl BloomPass {
    /// Release all cached pyramid views when bloom is disabled or resized.
    pub fn invalidate(&mut self) {
        self.cached = None;
    }

    /// Build the pipeline once at E5 startup.
    ///
    /// # Errors
    /// Returns shader validation, allocation or device errors.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "post/bloom.wgsl")?;
        capture(gpu, "E5 bloom pipeline", |device| {
            let label = Some("E5 bloom");
            let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty,
                count: None,
            };
            let view_dimension = wgpu::TextureViewDimension::D2;
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label,
                entries: &[
                    entry(
                        0,
                        wgpu::BindingType::Texture {
                            view_dimension,
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            multisampled: false,
                        },
                    ),
                    entry(
                        1,
                        wgpu::BindingType::StorageTexture {
                            view_dimension,
                            format: HDR_FORMAT,
                            access: wgpu::StorageTextureAccess::WriteOnly,
                        },
                    ),
                ],
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label,
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label,
                module: &shader,
                layout: Some(&pipeline_layout),
                entry_point: Some("cs_bloom"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            Self {
                layout,
                pipeline,
                cached: None,
            }
        })
    }

    /// Downsample the resolved output-sized scene before sky composition into
    /// a half-size Rgba16Float pyramid. Each dispatch reads exactly the previous
    /// mip and writes the next mip. The first dispatch reads the scene instead.
    ///
    /// # Errors
    /// Returns graph errors for a mismatched pyramid or pass order, or a device error.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        scene: &wgpu::TextureView,
        pyramid: TransientId,
    ) -> Result<(), RenderError> {
        let texture = frame.texture(pyramid);
        let bind =
            |device: &wgpu::Device, input: &wgpu::TextureView, output: &wgpu::TextureView| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("E5 bloom level"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(input),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(output),
                        },
                    ],
                })
            };
        if self.cached.as_ref().is_none_or(|p| p.texture != texture) {
            let sizes = levels(frame.output_size());
            if texture.format() != HDR_FORMAT
                || texture.mip_level_count() as usize != sizes.len()
                || (texture.width(), texture.height()) != sizes[0]
            {
                return Err(FrameGraphError::InvalidSettings {
                    reason: "invalid bloom storage pyramid",
                }
                .into());
            }
            self.cached = Some(capture(gpu, "E5 bloom pyramid", |device| {
                let views: Vec<_> = (0..texture.mip_level_count())
                    .map(|mip| {
                        texture.create_view(&wgpu::TextureViewDescriptor {
                            label: Some("E5 bloom single mip"),
                            base_mip_level: mip,
                            mip_level_count: Some(1),
                            ..Default::default()
                        })
                    })
                    .collect();
                let reductions = views
                    .windows(2)
                    .map(|pair| bind(device, &pair[0], &pair[1]))
                    .collect();
                Pyramid {
                    texture,
                    sizes,
                    first: views[0].clone(),
                    sources: Vec::with_capacity(3),
                    reductions,
                }
            })?);
        }
        let cached = self.cached.as_mut().expect("pyramid prepared above");
        let index = if let Some(i) = cached.sources.iter().position(|(view, _)| view == scene) {
            i
        } else {
            // At most the two alternating histories and the far-terrain scene.
            if cached.sources.len() == 3 {
                cached.sources.clear();
            }
            let group = capture(gpu, "E5 bloom scene", |device| {
                bind(device, scene, &cached.first)
            })?;
            cached.sources.push((scene.clone(), group));
            cached.sources.len() - 1
        };
        let mut compute = frame.begin_compute_pass(pass)?;
        compute.set_pipeline(&self.pipeline);
        let groups = std::iter::once(&cached.sources[index].1).chain(&cached.reductions);
        for (&(w, h), group) in cached.sizes.iter().zip(groups) {
            compute.set_bind_group(0, group, &[]);
            compute.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        }
        Ok(())
    }
}

// Scalar, double-precision reference for one channel of the GPU pyramid.
// Check integrated flux separately from quantisation of the HDR storage format.
#[cfg(test)]
fn reference(size: (u32, u32), source: &[f64]) -> Vec<f64> {
    fn footprint(i: u32, src: u32, dst: u32) -> impl Iterator<Item = (u32, f64)> {
        let left = i * src;
        let right = left + src;
        (left / dst..right.div_ceil(dst)).map(move |x| {
            let overlap = right.min((x + 1) * dst) - left.max(x * dst);
            (x, f64::from(overlap) / f64::from(src))
        })
    }

    fn linear(i: u32, full: u32, reduced: u32) -> [(u32, f64); 2] {
        let ratio = f64::from(full) / f64::from(reduced);
        let x = f64::from(i) + 0.5;
        let boundary = (x / ratio + 0.5).floor();
        let w = cp_core::det::clamp((x - boundary * ratio) / ratio.floor() + 0.5, 0., 1.);
        let k = boundary as u32;
        [(k.saturating_sub(1), 1. - w), (k.min(reduced - 1), w)]
    }

    let mut previous = source.to_vec();
    let mut result: Vec<f64> = source.iter().map(|value| 0.96 * value).collect();
    let (mut width, mut height) = size;
    let sizes = levels(size);
    let share = 0.04 / sizes.len() as f64;
    for (w, h) in sizes {
        let mut mip = vec![0.; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                for (j, weight_y) in footprint(y, height, h) {
                    for (i, weight_x) in footprint(x, width, w) {
                        mip[(y * w + x) as usize] +=
                            weight_x * weight_y * previous[(j * width + i) as usize];
                    }
                }
            }
        }
        for y in 0..size.1 {
            for x in 0..size.0 {
                for (j, weight_y) in linear(y, size.1, h) {
                    for (i, weight_x) in linear(x, size.0, w) {
                        result[(y * size.0 + x) as usize] +=
                            share * weight_x * weight_y * mip[(j * w + i) as usize];
                    }
                }
            }
        }
        previous = mip;
        (width, height) = (w, h);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader::{ShaderLibrary, ShaderTarget};

    #[test]
    fn bloom_mips_match_the_frame_graph_for_odd_small_and_one_pixel_outputs() {
        assert_eq!(
            levels((1921, 1081)),
            [
                (961, 541),
                (480, 270),
                (240, 135),
                (120, 67),
                (60, 33),
                (30, 16)
            ]
        );
        assert_eq!(levels((1, 9)), [(1, 5), (1, 2), (1, 1)]);
        assert_eq!(levels((1, 1)), [(1, 1)]);
    }

    #[test]
    fn bloom_preserves_integrated_flux_for_border_and_centre_impulses() {
        for (w, h) in [(2, 1), (32, 16), (39, 67), (101, 57), (1, 9)] {
            let size = (w, h);
            let mut input = vec![0.; (w * h) as usize];
            for i in [0, (w - 1) as usize, input.len() / 2, input.len() - 1] {
                input[i] = 100.;
                let result = reference(size, &input);
                assert!((result.iter().sum::<f64>() - 100.).abs() < 1e-6);
                assert!((96.0..100.0).contains(&result[i]));
                assert!(result.iter().enumerate().any(|(j, &v)| j != i && v > 0.));
                input[i] = 0.;
            }
        }
    }

    #[test]
    fn bloom_keeps_constant_hdr_constant_at_every_size() {
        for (w, h) in [(1, 1), (5, 3), (64, 64), (97, 23)] {
            let input = vec![5000.; (w * h) as usize];
            let result = reference((w, h), &input);
            assert!(result.iter().all(|v| (v - 5000.).abs() < 1e-6));
        }
    }

    #[test]
    fn bloom_writes_one_level_and_samples_one_source_per_dispatch() {
        let shader = ShaderLibrary::builtin()
            .validate("post/bloom.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let module = &shader.module;
        assert_eq!(module.entry_points.len(), 1);
        let entry = &module.entry_points[0];
        assert_eq!(entry.name, "cs_bloom");
        assert_eq!(entry.stage, wgpu::naga::ShaderStage::Compute);
        assert_eq!(entry.workgroup_size, [8, 8, 1]);
        let bindings = module
            .global_variables
            .iter()
            .filter_map(|(_, v)| {
                v.binding
                    .as_ref()
                    .map(|b| (b.group, b.binding, v.name.as_deref().unwrap()))
            })
            .collect::<Vec<_>>();
        assert_eq!(bindings, [(0, 0, "source"), (0, 1, "target_level")]);
    }
}
