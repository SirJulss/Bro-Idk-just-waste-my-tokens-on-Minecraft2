//! Offline E5 light diagnostics. These never run during timed measurements.
use super::{depth::read_rows, pipelines::Layouts};
use crate::{
    error::RenderError, gpu::GpuContext, headless::padded_bytes_per_row, scope::capture,
    shader::ShaderLibrary,
};

/// One native output grid. Each plane is row-major and has one element per output pixel.
#[derive(Debug)]
pub struct Inspection {
    /// Camera-axis depth in metres, zero on the sky.
    pub depth_m: Vec<f32>,
    /// Unit G-buffer normals in the camera's reference frame.
    pub normal: Vec<[f32; 3]>,
    /// Physical body lighting slot. Ignore when the depth is zero.
    pub slot: Vec<u8>,
    /// Natural ground, excluding any border quads used to close LOD transitions.
    pub ground: Vec<bool>,
    /// The lighting pass's direct visibility (sun or moon).
    pub shadow: Vec<f32>,
    /// Linear RGB after resolve, divided by the current pre-exposure.
    pub hdr: Vec<[f32; 3]>,
    /// Sky visibility at the camera from the same clipmap.
    pub eye_visibility: f32,
    /// Render projection displacement in NDC for this sample.
    pub jitter: [f32; 2],
    /// Resolution before resampling to the native output.
    pub render_size: (u32, u32),
    /// True for the scaled resolve, even when both dimensions round to the output size.
    pub scaled_resolve: bool,
    /// Selected foreground texel minus the unjittered centre texel, in render pixels.
    pub render_delta: Vec<[i8; 2]>,
}

fn invalid(reason: &str) -> RenderError {
    RenderError::Readback {
        what: "E5 lighting".into(),
        reason: reason.into(),
    }
}

// The HDR attachment has binary16 precision. Decode without an external dependency.
fn half(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = (bits >> 10) & 31;
    let mantissa = u32::from(bits & 1023);
    match exp {
        0 => f32::from_bits(sign | 0x3380_0000) * mantissa as f32,
        31 => f32::from_bits(sign | 0x7f80_0000 | (mantissa << 13)),
        _ => f32::from_bits(sign | (u32::from(exp + 112) << 23) | (mantissa << 13)),
    }
}

// See e5_inspection_bits. The diagnostics target carries eight marked
// nibbles of the same f32 visibility. A partial read is not a measurement.
fn eye_visibility(raw: &[u32]) -> Result<f32, RenderError> {
    let first = raw
        .get(..32)
        .ok_or_else(|| invalid("missing eye visibility"))?;
    let mut bits = 0;
    for (i, pixel) in first.as_chunks::<4>().0.iter().enumerate() {
        let word = pixel[3];
        if word & (1 << 27) == 0 {
            return Err(invalid("missing eye visibility bits"));
        }
        bits |= (word >> 28) << (4 * i);
    }
    let eye = f32::from_bits(bits);
    if !(0.0..=1.0).contains(&eye) {
        return Err(invalid("invalid eye visibility"));
    }
    Ok(eye)
}

fn render_delta(word: u32) -> Result<[i8; 2], RenderError> {
    let delta = [21, 24].map(|shift| ((word >> shift) & 7) as i8 - 2);
    if delta.iter().any(|&v| v > 2) {
        return Err(invalid("invalid foreground texel offset"));
    }
    Ok(delta)
}

impl Inspection {
    fn unpack(raw: &[u32], exposure: f32) -> Result<Self, RenderError> {
        let count = raw.len() / 4;
        if count == 0 || !raw.len().is_multiple_of(4) || !exposure.is_finite() || exposure <= 0. {
            return Err(invalid("invalid capture dimensions or exposure"));
        }
        let mut result = Self {
            depth_m: Vec::with_capacity(count),
            normal: Vec::with_capacity(count),
            slot: Vec::with_capacity(count),
            shadow: Vec::with_capacity(count),
            hdr: Vec::with_capacity(count),
            eye_visibility: eye_visibility(raw)?,
            ground: Vec::with_capacity(count),
            render_delta: Vec::with_capacity(count),
            jitter: [0.; 2],
            render_size: (0, 0),
            scaled_resolve: false,
        };
        for &[z, packed, rg, blue] in raw.as_chunks::<4>().0 {
            let depth = f32::from_bits(z);
            let colour =
                [half(rg as u16), half((rg >> 16) as u16), half(blue as u16)].map(|v| v / exposure);
            if !depth.is_finite() || depth < 0. || !colour.iter().all(|v| v.is_finite()) {
                return Err(invalid("invalid depth or radiance in the receiver"));
            }
            let x = (packed & 255) as f32 * (2. / 255.) - 1.;
            let y = ((packed >> 8) & 255) as f32 * (2. / 255.) - 1.;
            let z = 1. - x.abs() - y.abs();
            let t = cp_core::det::clamp(-z, 0., 1.);
            result.normal.push(
                cp_core::math::Vec3::new(x - t.copysign(x), y - t.copysign(y), z)
                    .normalize()
                    .to_array(),
            );
            result.depth_m.push(depth);
            result.slot.push(((blue >> 16) & 15) as u8);
            result.ground.push((blue & (1 << 20)) != 0);
            result.render_delta.push(render_delta(blue)?);
            result.shadow.push((packed >> 16) as f32 / 65535.);
            result.hdr.push(colour);
        }
        Ok(result)
    }
}

/// A tool-only pipeline. It samples the same light receiver as the regular shader.
#[derive(Debug)]
pub(crate) struct Inspector {
    pipeline: wgpu::RenderPipeline,
    source: wgpu::BindGroupLayout,
}

#[derive(Debug)]
pub(crate) struct PendingInspection {
    pub(crate) jitter: [f32; 2],
    pub(crate) render_size: (u32, u32),
    pub(crate) scaled_resolve: bool,
    buffer: wgpu::Buffer,
    size: (u32, u32),
    pitch: u32,
    exposure: f32,
}
impl PendingInspection {
    pub(crate) fn read(self, gpu: &GpuContext) -> Result<Inspection, RenderError> {
        let words = read_rows(
            gpu,
            &self.buffer,
            self.size.0 * 4,
            self.size.1,
            self.pitch,
            "E5 inspection",
        )?;
        let mut frame = Inspection::unpack(&words, self.exposure)?;
        validate_foreground(
            &frame.render_delta,
            self.render_size,
            self.size,
            self.scaled_resolve,
        )?;
        frame.jitter = self.jitter;
        frame.render_size = self.render_size;
        frame.scaled_resolve = self.scaled_resolve;
        Ok(frame)
    }
}

fn validate_foreground(
    offsets: &[[i8; 2]],
    render: (u32, u32),
    size: (u32, u32),
    scaled: bool,
) -> Result<(), RenderError> {
    let count = u64::from(size.0) * u64::from(size.1);
    if count == 0 || count != offsets.len() as u64 || render.0 == 0 || render.1 == 0 {
        return Err(invalid("invalid dimensions for foreground offsets"));
    }
    if !scaled {
        if render != size || offsets.iter().any(|&d| d != [0, 0]) {
            return Err(invalid("unexpected resampling in native resolve"));
        }
        return Ok(());
    }
    for (i, &delta) in offsets.iter().enumerate() {
        if delta == [0, 0] {
            continue;
        }
        let x = i as u32 % size.0;
        let y = i as u32 / size.0;
        for (p, extent, output, d) in [
            (x, render.0, size.0, delta[0]),
            (y, render.1, size.1, delta[1]),
        ] {
            let center = (2 * u64::from(p) + 1) * u64::from(extent) / (2 * u64::from(output));
            if !(0..i64::from(extent)).contains(&(center as i64 + i64::from(d))) {
                return Err(invalid("foreground texel outside the render grid"));
            }
        }
    }
    Ok(())
}

impl Inspector {
    pub(crate) fn new(
        gpu: &GpuContext,
        layouts: &Layouts,
        shading: &wgpu::BindGroupLayout,
    ) -> Result<Self, RenderError> {
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/lighting_e5.wgsl")?;
        capture(gpu, "E5 inspection", |device| {
            let label = Some("E5 inspection");
            let source = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label,
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label,
                bind_group_layouts: &[Some(&layouts.lighting), None, Some(&source), Some(shading)],
                immediate_size: 0,
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_universe"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_e5_inspect"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba32Uint,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            Self { pipeline, source }
        })
    }
    pub(crate) fn record(
        &self,
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        hdr: &wgpu::TextureView,
        groups: [&wgpu::BindGroup; 2],
        size: (u32, u32),
        exposure: f32,
    ) -> Result<PendingInspection, RenderError> {
        let pitch = padded_bytes_per_row(size.0 * 4);
        let extent = wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: 1,
        };
        let (source, tex, buffer) = capture(gpu, "E5 probe targets", |device| {
            let label = Some("E5 probe");
            let source = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label,
                layout: &self.source,
                entries: &[wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(hdr),
                }],
            });
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label,
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Uint,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label,
                size: u64::from(pitch) * u64::from(size.1),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (source, tex, buffer)
        })?;
        let view = tex.create_view(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("E5 inspection"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, groups[0], &[]);
            pass.set_bind_group(2, &source, &[]);
            pass.set_bind_group(3, groups[1], &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(size.1),
                },
            },
            extent,
        );
        Ok(PendingInspection {
            buffer,
            size,
            pitch,
            exposure,
            jitter: [0.; 2],
            render_size: size,
            scaled_resolve: false,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn sample(eye: f32, delta: [i8; 2]) -> Vec<u32> {
        let [dx, dy] = delta.map(|v| (v + 2) as u32);
        (0..8)
            .flat_map(|i| {
                let nibble = (eye.to_bits() >> (i * 4)) & 15;
                [
                    4.25f32.to_bits(),
                    128 | (128 << 8) | (32768 << 16),
                    0x3800_3c00,
                    0x0005_4400 | (dx << 21) | (dy << 24) | (1 << 27) | (nibble << 28),
                ]
            })
            .collect()
    }

    #[test]
    fn inspection_preserves_the_device_eye_value_across_the_cave_threshold() {
        for eye in [0., 0.0495_f32, 0.05, 0.0505, 1.] {
            for dx in -2..=2 {
                for dy in -2..=2 {
                    let words = sample(eye, [dx, dy]);
                    let frame = Inspection::unpack(&words, 2.).unwrap();
                    assert_eq!(frame.eye_visibility.to_bits(), eye.to_bits());
                    assert_eq!(frame.render_delta, [[dx, dy]; 8]);
                }
            }
        }
        for eye in [-0.1, f32::NAN, f32::INFINITY, 1.1] {
            assert!(Inspection::unpack(&sample(eye, [0, 0]), 2.).is_err());
        }
        let mut words = sample(0., [0, 0]);
        words[7] &= !(1 << 27);
        assert!(Inspection::unpack(&words, 2.).is_err());
        assert!(Inspection::unpack(&sample(0., [3, 0]), 2.).is_err());
    }

    #[test]
    fn foreground_is_a_standalone_shader_library() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "voxel/foreground.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        assert!(shader.module.global_variables.is_empty());
        assert!(shader.module.entry_points.is_empty());
    }

    #[test]
    fn foreground_offsets_require_the_scaled_pass_and_an_in_bounds_sample() {
        let size = (2, 1);
        let native = [[0, 0]; 2];
        let left = [[0, 0], [-1, 0]];
        assert!(validate_foreground(&left, size, size, true).is_ok());
        assert!(validate_foreground(&left, size, size, false).is_err());
        assert!(validate_foreground(&native, size, size, false).is_ok());
        assert!(validate_foreground(&[[-1, 0]; 2], size, size, true).is_err());
        assert!(validate_foreground(&[[0, -1]; 2], size, size, true).is_err());
        assert!(validate_foreground(&native, (1, 1), size, false).is_err());
        assert!(validate_foreground(&native, (1, 1), size, true).is_ok());
        assert!(validate_foreground(&native[..1], size, size, true).is_err());
    }

    #[test]
    fn scaled_resolve_and_inspection_use_the_same_foreground_function() {
        for (path, entry) in [
            ("voxel/taa_e5.wgsl", "fs_taa_scaled"),
            ("voxel/lighting_e5.wgsl", "fs_e5_inspect"),
        ] {
            let shader = ShaderLibrary::builtin()
                .validate(path, &crate::shader::ShaderTarget::baseline())
                .unwrap();
            let module = &shader.module;
            let pass = module
                .entry_points
                .iter()
                .find(|p| p.name == entry)
                .unwrap();
            for name in ["e5_render_source", "foreground"] {
                let (handle, _) = module
                    .functions
                    .iter()
                    .find(|(_, f)| f.name.as_deref() == Some(name))
                    .unwrap();
                assert!(
                    pass.function.expressions.iter().any(|(_, e)| {
                        matches!(e, wgpu::naga::Expression::CallResult(h) if *h == handle)
                    }),
                    "{entry} must use {name}"
                );
            }
        }
    }

    #[test]
    fn e5_unpack_probe_keeps_shadow_precision_and_hdr_in_physical_units() {
        let mut words = sample(32. / 255., [0, 0]);
        let capture = Inspection::unpack(&words, 2.).unwrap();
        assert_eq!(capture.depth_m, [4.25; 8]);
        assert_eq!(capture.slot, [5; 8]);
        assert_eq!(capture.hdr, [[0.5, 0.25, 2.]; 8]);
        assert!(capture.normal[0][2] > 0.999);
        assert!((capture.shadow[0] - 0.5).abs() < 0.00001);
        assert_eq!(capture.eye_visibility, 32. / 255.);
        assert!(Inspection::unpack(&[0; 3], 1.).is_err());
        assert!(Inspection::unpack(&[0; 4], 0.).is_err());
        assert!(Inspection::unpack(&[f32::NAN.to_bits(), 0, 0, 0], 1.).is_err());
        words[0] = f32::NAN.to_bits();
        assert!(Inspection::unpack(&words, 1.).is_err());
    }
}
