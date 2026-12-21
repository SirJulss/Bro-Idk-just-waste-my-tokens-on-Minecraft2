//! The near screen-space supplement to the shadow maps.

use crate::RenderError;
use crate::frame_graph::{Frame, FrameGraphError, PassId};
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::shader::ShaderLibrary;
use crate::voxel::{GpuFrame, light_frame::LightFrame};

/// All views use render size except the packed target at ceil(size/2).
#[derive(Clone, Copy, Debug)]
pub struct ContactInputs<'a> {
    /// Current [`GpuFrame`] including jittered matrices and the sun direction.
    pub frame: &'a wgpu::Buffer,
    /// Effective [`LightFrame`] settings for this frame.
    pub light: &'a wgpu::Buffer,
    /// Shared caster direction, if cascades are enabled.
    pub shadow: Option<&'a wgpu::Buffer>,
    /// Octahedral normal texture.
    pub normal: &'a wgpu::TextureView,
    /// Packed light slot and foliage class in material B.
    pub material: &'a wgpu::TextureView,
    /// Reversed-Z depth, 0 for no surface.
    pub depth: &'a wgpu::TextureView,
    /// Rgba8Unorm storage view, channel = x % 2 + 2 * (y % 2).
    pub target: &'a wgpu::TextureView,
}

#[derive(Debug)]
struct Bindings {
    frame: wgpu::Buffer,
    light: wgpu::Buffer,
    shadow: wgpu::Buffer,
    views: [wgpu::TextureView; 4],
    group: wgpu::BindGroup,
}

/// One startup pipeline and one cached bind group for the current G-buffer.
#[derive(Debug)]
pub struct ContactPass {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::ComputePipeline,
    empty_shadow: wgpu::Buffer,
    cached: Option<Bindings>,
}

impl ContactPass {
    /// Drop references to the previous frame graph when contacts are disabled
    /// or its render targets are replaced. Keep the startup pipeline.
    pub fn invalidate(&mut self) {
        self.cached = None;
    }

    /// Prepare contact shadow dispatches.
    ///
    /// # Errors
    /// Returns shader, device or pipeline creation errors.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        use wgpu::{BindingType, TextureSampleType, TextureViewDimension::D2};
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "voxel/contact.wgsl")?;
        capture(gpu, "contact shadows", |device| {
            let label = Some("contact shadows");
            let uniform = |size: usize| BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size as u64),
            };
            let texture = |sample_type| BindingType::Texture {
                sample_type,
                multisampled: false,
                view_dimension: D2,
            };
            let float = TextureSampleType::Float { filterable: false };
            let types = [
                uniform(size_of::<GpuFrame>()),
                uniform(size_of::<LightFrame>()),
                texture(float),
                texture(float),
                texture(TextureSampleType::Depth),
                BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    view_dimension: D2,
                },
                uniform(super::SHADOW_FRAME_BYTES as usize),
            ];
            let entries: [_; 7] = std::array::from_fn(|i| wgpu::BindGroupLayoutEntry {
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
                module: &shader,
                layout: Some(&pipeline_layout),
                entry_point: Some("cs_contact"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            Self {
                layout,
                pipeline,
                empty_shadow: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("contact without cascades"),
                    size: super::SHADOW_FRAME_BYTES,
                    usage: wgpu::BufferUsages::UNIFORM,
                    mapped_at_creation: false,
                }),
                cached: None,
            }
        })
    }

    /// Encode full-resolution contacts before lighting. The packed target uses
    /// four channels to avoid requiring R8Unorm storage writes on the baseline.
    ///
    /// # Errors
    /// Returns invalid-size, invalid-pass, bind group or device errors.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        inputs: ContactInputs<'_>,
    ) -> Result<(), RenderError> {
        let views = [inputs.normal, inputs.material, inputs.depth, inputs.target];
        let shadow = inputs.shadow.unwrap_or(&self.empty_shadow);
        let size = inputs.depth.texture().size();
        let w = size.width.div_ceil(2);
        let h = size.height.div_ceil(2);
        if self.cached.as_ref().is_none_or(|b| {
            &b.frame != inputs.frame
                || &b.light != inputs.light
                || &b.shadow != shadow
                || b.views.each_ref() != views
        }) {
            if inputs.target.texture().width() != w
                || inputs.target.texture().height() != h
                || inputs.normal.texture().size() != size
                || inputs.material.texture().size() != size
            {
                return Err(FrameGraphError::InvalidSettings {
                    reason: "contact mask must pack 2x2 render pixels per texel",
                }
                .into());
            }
            let group = capture(gpu, "contact bindings", |device| {
                let entries: [_; 7] = std::array::from_fn(|i| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: match i {
                        0 => inputs.frame.as_entire_binding(),
                        1 => inputs.light.as_entire_binding(),
                        6 => shadow.as_entire_binding(),
                        _ => wgpu::BindingResource::TextureView(views[i - 2]),
                    },
                });
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("contact shadows"),
                    layout: &self.layout,
                    entries: &entries,
                })
            })?;
            self.cached = Some(Bindings {
                frame: inputs.frame.clone(),
                light: inputs.light.clone(),
                shadow: shadow.clone(),
                views: views.map(Clone::clone),
                group,
            });
        }
        let cached = self.cached.as_ref().expect("group prepared above");
        let mut compute = frame.begin_compute_pass(pass)?;
        compute.set_pipeline(&self.pipeline);
        compute.set_bind_group(0, &cached.group, &[]);
        compute.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ShadowView, fit::CascadeCache};
    use crate::settings::{RenderSettings, Tier};
    use crate::shader::{ShaderLibrary, ShaderTarget};
    use crate::voxel::{Camera, Lighting};
    use cp_core::math::{DQuat, DVec3, Mat4, Vec3, Z_NEAR, perspective_infinite_reverse_rh};

    struct Fixture {
        depth: Vec<f32>,
        material: Vec<u8>,
        sun: Vec3,
        normal: Vec3,
        projection: Mat4,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                depth: vec![Z_NEAR; 65 * 65],
                material: vec![0; 65 * 65],
                sun: Vec3::new(1., 0., 0.1).normalize(),
                normal: Vec3::Z,
                projection: perspective_infinite_reverse_rh(
                    std::f32::consts::FRAC_PI_2,
                    1.,
                    Z_NEAR,
                ),
            }
        }

        // Independent projection of a ray from row 32 of a 65 × 65 frame.
        fn mask(&self, x: usize, steps: u32) -> f32 {
            let index = 32 * 65 + x;
            let active = |packed: u8| (packed & 15) == packed >> 4;
            let z = self.depth[index];
            if z <= 0.
                || !active(self.material[index])
                || self.material[index] >> 4 == 10
                || self.sun.dot(self.normal) <= 0.
            {
                return 1.;
            }
            let ndc = Vec3::new((x as f32 + 0.5) * 2. / 65. - 1., 0., z);
            let surface = self.projection.inverse().project_point3(ndc);
            if surface.length() > 50. {
                return 1.;
            }
            let start = surface + self.normal * (0.02 + surface.length() * 0.001);
            let mut last = -start.z;
            for i in 1..=steps {
                let t = i as f32 / steps as f32;
                let pos = start + self.sun * (1.5 * t * t);
                let screen = (self.projection.project_point3(pos).x + 1.) * 32.5;
                if -pos.z <= Z_NEAR || !(0. ..65.).contains(&screen) {
                    return 1.;
                }
                let tap = 32 * 65 + screen as usize;
                let packed = self.material[tap];
                let behind = -pos.z - Z_NEAR / self.depth[tap];
                let foliage = (packed >> 4) >= 14;
                let thick = cp_core::det::max(0.6 - 0.004 * pos.z, (-pos.z - last).abs());
                last = -pos.z;
                if active(packed)
                    && packed >> 4 != 10
                    && behind > 0.
                    && behind
                        < if foliage {
                            cp_core::det::max(thick, 3.5)
                        } else {
                            thick
                        }
                {
                    let centre = (screen.floor() - 32.) / 32.5;
                    let hit = Vec3::new(centre, 0., -1.) * (Z_NEAR / self.depth[tap]) - start;
                    if hit.dot(self.normal) <= 0. || hit.dot(self.sun) <= 0. {
                        continue;
                    }
                    let up = Vec3::new(-0.1, 0., 1.).normalize();
                    let h = cp_core::det::clamp((up.dot(self.sun) - 0.05) / 0.35, 0., 1.);
                    let visible = if foliage {
                        0.04 + 0.16 * h * h * (3. - 2. * h)
                    } else {
                        0.
                    };
                    let taper = |t| {
                        let u = cp_core::det::clamp(t, 0., 1.);
                        1. - u * u * (3. - 2. * u)
                    };
                    let reach = cp_core::det::max(hit.length_squared() / 2.25, t * t * t * t);
                    let edge = cp_core::det::min(screen, 65. - screen);
                    let weight = taper((reach - 0.25) / 0.75)
                        * taper((surface.length() - 45.) / 5.)
                        * taper(1. - edge / 2.);
                    if weight > 0. {
                        return 1. - (1. - visible) * weight;
                    }
                }
            }
            1.
        }
    }

    #[test]
    fn contact_sloping_plane_and_step_use_actual_taps_in_sun_and_moonlight() {
        let camera = Camera {
            position: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            fov_y: std::f32::consts::FRAC_PI_2,
        };
        let settings = RenderSettings {
            tier: Some(Tier::High),
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            far_cascade_period: 2,
            ..Default::default()
        };
        for (night, side, column) in [(false, 1., 33), (true, -1., 31)] {
            let mut f = Fixture::new();
            f.normal = Vec3::new(-side, 0., 1.).normalize();
            let source = Vec3::new(side, 0., 1.1).normalize();
            let lighting = Lighting {
                sun_direction: if night { -Vec3::Z } else { source },
                up: Vec3::Z,
                ..Default::default()
            };
            let view = ShadowView {
                camera: &camera,
                lighting: &lighting,
                moon: Some(source.extend(0.04).to_array()),
                item_count: 1,
                reset: false,
            };
            let frame = CascadeCache::default()
                .prepare(settings, view, 1., 0, 1)
                .unwrap();
            f.sun = Vec3::from_array([frame.source[0], frame.source[1], frame.source[2]]);
            assert_eq!(f.sun, source);
            // Intersections with n·(p + 8 Z) = 0. At step 6 the sampled
            // pixel lies on this plane but its depth along the probe's
            // subpixel direction would place it 55 mm above the ray origin.
            for x in 0..65 {
                let slope = (x as f32 - 32.) / 32.5;
                f.depth[32 * 65 + x] = Z_NEAR * (1. + side * slope) / 8.;
            }
            assert_eq!(f.mask(32, 16), 1.);
            f.depth[32 * 65 + column] = Z_NEAR / 7.5;
            assert_eq!(f.mask(32, 16), 0.);
        }
    }

    // Independent scalar segment / unit-voxel intersection in body coordinates.
    // The sample is on the outside of an exposed face, including a positive
    // face whose coordinate belongs to the next half-open voxel.
    fn terrain_support(start: DVec3, light: DVec3, sample: DVec3, normal: DVec3) -> bool {
        let lower = (sample - normal * 0.5).floor();
        let (mut enter, mut exit) = (0.0_f64, 1.5_f64);
        for i in 0..3 {
            let a = lower[i] - start[i];
            let b = a + 1.;
            if light[i] == 0. {
                if a > 0. || b < 0. {
                    return false;
                }
            } else {
                let (u, v) = (a / light[i], b / light[i]);
                enter = cp_core::det::max(enter, cp_core::det::min(u, v));
                exit = cp_core::det::min(exit, cp_core::det::max(u, v));
            }
        }
        enter <= exit
    }

    #[test]
    fn contact_terrain_rejects_a_foreground_riser_beside_the_sun_ray() {
        // G3 pitch, 60 degree FoV and first Halton phase. Axes are right,
        // horizontal forward and up. Intersect the actual screen rays with
        // the floor and the foreground voxel [1,2] x [9,10] x [0,1].
        let eye = DVec3::new(0.5, 0.5, 1.7);
        let forward = DVec3::new(0., 1., -0.65).normalize();
        let vertical = DVec3::X.cross(forward);
        let focal = 540. * 3_f64.sqrt();
        let centre_y = 540. - 1. / 6.;
        let ray = |x: f64, y: f64| {
            forward
                + DVec3::X * ((x + 0.5 - 960.) / focal)
                + vertical * ((centre_y - y - 0.5) / focal)
        };
        let p = ray(1011., 142.);
        let ground = eye - p * (eye.z / p.z);
        let start = ground + DVec3::Z * (0.02 + 0.001 * ground.distance(eye));
        let sun = DVec3::new(0.5, 0., 0.75_f64.sqrt());
        let third = start + sun * (1.5 * 9. / 256.) - eye;
        let depth = third.dot(forward);
        let x = (960. + focal * third.x / depth).floor();
        let y = (centre_y - focal * third.dot(vertical) / depth).floor();
        assert_eq!([x, y], [1014., 134.]);
        let q = ray(x, y);
        let sample_depth = (1. - eye.x) / q.x;
        let sample = eye + q * sample_depth;
        let hit = sample - start;
        // Every old acceptance condition succeeds, yet the complete segment
        // misses the block by over 13 cm even at its nearest point.
        assert!((0. ..0.6).contains(&(depth - sample_depth)));
        assert!(hit.z > 0. && hit.dot(sun) > 0. && hit.length() < 0.75);
        assert!(start.y > 10.13 && sample.y > 9. && sample.y < 10.);
        assert!(!terrain_support(start, sun, sample, -DVec3::X));
        assert!(terrain_support(start, sun, sample + DVec3::Y, -DVec3::X));
        let shader = ShaderLibrary::builtin()
            .validate("voxel/contact.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| { f.name.as_deref() == Some("contact_terrain_support") })
        );
    }

    #[test]
    fn contact_terrain_edge_requires_an_intersection_even_inside_the_overlap() {
        use crate::gpu::{GpuContext, GpuError, GpuOptions, testing};
        use crate::shader;
        use crate::voxel::{EDGE_OVERLAP_PX, GpuFrame, NORMAL_FORMAT};
        use wgpu::BufferUsages as Usage;

        // G3 pitch and first Halton phase as above, this time on the left.
        // Pixel (311,700) on the floor, seventh of 16 taps towards the sun.
        // The probe projects to (212,618) on the exposed +X face of the
        // foreground block [-2,-1] × [1,2] × [0,1], just 12 mm from its edge.
        let eye = DVec3::new(0.5, 0.5, 1.7);
        let forward = DVec3::new(0., 1., -0.65).normalize();
        let vertical = DVec3::X.cross(forward);
        let focal = 540. * 3_f64.sqrt();
        let ray = |x: f64, y: f64| {
            forward
                + DVec3::X * ((x + 0.5 - 960.) / focal)
                + vertical * ((540. - 1. / 6. - y - 0.5) / focal)
        };
        let p = ray(311., 700.);
        let floor = eye - p * (eye.z / p.z);
        let start = floor + DVec3::Z * (0.02 + 0.001 * floor.distance(eye));
        let sun = DVec3::new(-0.5, 0., 0.75_f64.sqrt());
        let probe = start + sun * (1.5 * 49. / 256.) - eye;
        let depth = probe.dot(forward);
        let x = (960. + focal * probe.x / depth).floor();
        let y = (540. - 1. / 6. - focal * probe.dot(vertical) / depth).floor();
        assert_eq!([x, y], [212., 618.]);
        let q = ray(x, y);
        let sample_depth = (-1. - eye.x) / q.x;
        let sample = eye + q * sample_depth;
        let hit = sample - start;
        assert!((0. ..0.6).contains(&(depth - sample_depth)));
        assert!(hit.z > 0. && hit.dot(sun) > 0. && hit.length() < 0.75);
        assert!(start.y > 2.33 && (1.987..1.989).contains(&sample.y));
        let crossing = DVec3::new(-0.85, sample.y, start.z);
        assert!(!terrain_support(start, sun, sample, DVec3::X));
        assert!(terrain_support(crossing, sun, sample, DVec3::X));

        // Exercise the real support function with both rays at the same
        // sampled texel. Rejecting every ambiguous tap loses the second ray.
        const QUERY: &str = r#"
#include "voxel/contact.wgsl"
@group(0) @binding(7) var<storage,read_write> taps: array<vec4f,3>;
@compute @workgroup_size(2)
fn cs_edge(@builtin(local_invocation_index) i: u32) {
    let start = taps[i+1u].xyz;
    let valid = contact_terrain_support(vec2i(0), start, taps[0].xyz - start,
                                        frame.sun_direction.xyz, taps[0].w);
    taps[i+1u].w = select(0., 1., valid);
}
"#;
        let library = ShaderLibrary::builtin();
        let source = shader::preprocess("test/edge.wgsl", |path| match path {
            "test/edge.wgsl" => Some(QUERY),
            _ => library.file(path).map(|file| file.source),
        })
        .unwrap();
        let source = shader::validate(source, &ShaderTarget::baseline()).unwrap();
        testing::init_logging();
        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                testing::skip("contact_terrain_edge", &error);
                return;
            }
            Err(error) => panic!("contact GPU context failed: {error}"),
        };
        let module = shader::create_shader_module(&gpu, "cs_edge", source.source.text()).unwrap();
        let device = &gpu.device;
        let label = Some("contact terrain edge");
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label,
            layout: None,
            module: &module,
            entry_point: Some("cs_edge"),
            compilation_options: Default::default(),
            cache: None,
        });
        let frame = GpuFrame {
            body: eye.as_vec3().extend(20480.).to_array(),
            sun_direction: sun.as_vec3().extend(0.).to_array(),
            light: [0., 0., 0., Z_NEAR],
            raster: [0., 0., focal as f32, EDGE_OVERLAP_PX],
            ..Default::default()
        };
        let mut taps =
            [sample, start, crossing].map(|p| (p - eye).as_vec3().extend(-1.).to_array());
        taps[0][3] = Z_NEAR / sample_depth as f32;
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let uniform = buffer(
            size_of::<GpuFrame>() as u64,
            Usage::UNIFORM | Usage::COPY_DST,
        );
        let bytes = size_of_val(&taps) as u64;
        let data = buffer(bytes, Usage::STORAGE | Usage::COPY_DST | Usage::COPY_SRC);
        let read = buffer(bytes, Usage::MAP_READ | Usage::COPY_DST);
        gpu.queue
            .write_buffer(&uniform, 0, bytemuck::bytes_of(&frame));
        gpu.queue.write_buffer(&data, 0, bytemuck::bytes_of(&taps));
        let normal = device.create_texture(&wgpu::TextureDescriptor {
            label,
            size: wgpu::Extent3d::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: NORMAL_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        // Octahedral +X in RGB10A2, natural terrain in the two alpha bits.
        gpu.queue.write_texture(
            normal.as_image_copy(),
            &(1023_u32 | (512 << 10)).to_le_bytes(),
            Default::default(),
            normal.size(),
        );
        let view = normal.create_view(&Default::default());
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                entry(0, uniform.as_entire_binding()),
                entry(2, wgpu::BindingResource::TextureView(&view)),
                entry(7, data.as_entire_binding()),
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut compute = encoder.begin_compute_pass(&Default::default());
            compute.set_pipeline(&pipeline);
            compute.set_bind_group(0, &group, &[]);
            compute.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&data, 0, &read, 0, bytes);
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        read.map_async(wgpu::MapMode::Read, .., move |r| tx.send(r).unwrap());
        gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.try_recv().unwrap().unwrap();
        taps = bytemuck::pod_read_unaligned(&read.get_mapped_range(..).unwrap());
        read.unmap();
        assert_eq!([taps[1][3], taps[2][3]], [0., 1.]);
    }

    #[test]
    fn contact_terrain_preserves_true_hits_on_all_six_faces_and_checks_reach() {
        let axes = [DVec3::X, DVec3::Y, DVec3::Z];
        for (i, axis) in axes.into_iter().enumerate() {
            for n in [axis, -axis] {
                let tangent = axes[(i + 1) % 3];
                // A metre tile on a larger integer-aligned terrain face.
                let q = DVec3::new(-8., 4., -12.) + (DVec3::ONE - axis) * 0.5;
                let start = q + n * 0.25;
                assert!(terrain_support(start, -n, q, n));
                assert!(!terrain_support(start + tangent, -n, q, n));
                assert!(!terrain_support(start, n, q, n));
                assert!(!terrain_support(q + n * 1.51, -n, q, n));
            }
        }
        let src = include_str!("../../shader/wgsl/voxel/contact.wgsl");
        assert!(src.contains("foliage || contact_terrain_support(q, start, hit, sun, sample_z)"));
        assert!(src.contains("frame.body.w <= 0.0"));
        assert!(src.contains("geometry.w != 0.0"));
        assert!(src.contains("floor(point - axis * 0.5)"));
    }

    #[test]
    fn contact_rejects_foreground_behind_the_ray_but_keeps_marching() {
        let mut f = Fixture::new();
        f.normal = Vec3::new(2., 0., 1.).normalize();
        f.sun = Vec3::new(0.6, 0., -0.8);
        f.depth.fill(0.);
        f.depth[32 * 65 + 32] = Z_NEAR / 4.;
        // The next point is above the receiver plane and inside the
        // depth tolerance, but 17 cm behind the start along the light.
        f.depth[32 * 65 + 33] = Z_NEAR / 3.7;
        assert_eq!(f.mask(32, 16), 1.);
        f.depth[32 * 65 + 34] = Z_NEAR / 4.05;
        assert_eq!(f.mask(32, 16), 0.);
    }

    #[test]
    fn contact_shader_unprojects_depth_at_the_sampled_texel_centre() {
        let shader = ShaderLibrary::builtin()
            .validate("voxel/contact.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("contact_position"))
        );
        let src = include_str!("../../shader/wgsl/voxel/contact.wgsl");
        assert!(src.contains("contact_position(q, sample_z, size) - start"));
        assert!(src.contains("dot(hit, n) > 0.0 && dot(hit, sun) > 0.0"));
        assert!(
            src.contains(
                "select(frame.sun_direction.xyz, caster.source.xyz, caster.control.x > 0u)"
            )
        );
    }

    #[test]
    fn contact_blocks_nearby_geometry_but_not_remote_slots_or_an_empty_pixel() {
        let mut f = Fixture::new();
        assert_eq!(f.mask(32, 16), 1.);
        f.depth[32 * 65 + 36..32 * 65 + 43].fill(Z_NEAR / 0.8);
        assert_eq!(f.mask(32, 16), 0.);
        assert_eq!(f.mask(32, 0), 1.);
        f.material[32 * 65 + 36..32 * 65 + 43].fill(0x54);
        assert_eq!(f.mask(32, 16), 1.);
        f.material.fill(0);
        f.material[32 * 65 + 32] = 0x54;
        assert_eq!(f.mask(32, 16), 1.);
        f.material.fill(0);
        f.depth[32 * 65 + 32] = 0.;
        assert_eq!(f.mask(32, 16), 1.);
    }

    #[test]
    fn contact_passes_through_meadow_ribbons_to_the_first_block() {
        let mut f = Fixture::new();
        let row = 32 * 65;
        f.depth[row + 36..row + 43].fill(Z_NEAR / 0.8);
        f.material[row + 36..row + 43].fill(0xaa);
        assert_eq!(f.mask(32, 16), 1.);
        // A grass block farther along the march still casts on solid receivers.
        f.material[row + 39..row + 43].fill(0x99);
        assert_eq!(f.mask(32, 16), 0.);
        f.material[row + 32] = 0x99;
        assert_eq!(f.mask(32, 16), 0.);
        f.material[row + 32] = 0xaa;
        assert_eq!(f.mask(32, 16), 1.);
    }

    #[test]
    fn contact_leaves_offscreen_rays_lit_and_transmits_through_leaves() {
        let mut f = Fixture::new();
        assert_eq!(f.mask(64, 16), 1.);
        f.depth[32 * 65 + 35..32 * 65 + 49].fill(Z_NEAR / 0.8);
        f.material[32 * 65 + 35..32 * 65 + 49].fill(255);
        assert!((f.mask(32, 16) - 0.04).abs() < 1e-5);
        f.sun = Vec3::new(1., 0., 0.8).normalize();
        assert!((f.mask(32, 16) - 0.2).abs() < 1e-5);
    }

    #[test]
    fn contact_crown_hands_off_to_maps_before_the_last_ray_sample() {
        let mut f = Fixture::new();
        let mut mask = Vec::new();
        for column in [37, 41, 43, 44, 46, 47] {
            f.depth.fill(Z_NEAR / 3.6);
            f.depth[32 * 65 + column..33 * 65].fill(Z_NEAR / 3.25);
            f.material[32 * 65 + column..33 * 65].fill(255);
            mask.push(f.mask(32, 16));
        }
        assert!(mask[..5].windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(&mask[4..], &[1., 1.]);

        // A branch two metres in front of this receiver can only be a map
        // caster. Earlier screen-space thickness accepted up to 3.5 m.
        f.depth.fill(Z_NEAR / 3.6);
        f.depth[32 * 65 + 35..33 * 65].fill(Z_NEAR / 1.6);
        f.material.fill(255);
        assert_eq!(f.mask(32, 16), 1.);
        let shader = ShaderLibrary::builtin()
            .validate("voxel/contact.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("contact_weight"))
        );
    }

    #[test]
    fn contact_shader_packs_four_full_resolution_receivers_into_each_storage_texel() {
        let lib = ShaderLibrary::builtin();
        let shader = lib
            .validate("voxel/contact.wgsl", &ShaderTarget::baseline())
            .unwrap();
        let entry = &shader.module.entry_points[0];
        assert_eq!(entry.name, "cs_contact");
        assert_eq!(entry.workgroup_size, [8, 8, 1]);
        let bindings: Vec<_> = shader
            .module
            .global_variables
            .iter()
            .filter_map(|(_, v)| {
                v.binding
                    .as_ref()
                    .map(|b| (b.group, b.binding, v.name.as_deref().unwrap()))
            })
            .collect();
        assert_eq!(
            bindings,
            [
                (0, 0, "frame"),
                (0, 1, "light"),
                (0, 2, "normal"),
                (0, 3, "material"),
                (0, 4, "depth"),
                (0, 5, "contact_mask"),
                (0, 6, "caster")
            ]
        );
        let sampling = lib
            .validate("voxel/shadow_sample.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            sampling
                .module
                .functions
                .iter()
                .any(|(_, f)| f.name.as_deref() == Some("e5_contact_visibility"))
        );
    }
}
