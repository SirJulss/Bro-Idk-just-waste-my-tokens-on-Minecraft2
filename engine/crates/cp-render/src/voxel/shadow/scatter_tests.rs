//! Shadow visibility at unchanged ground points while the camera moves (LICHT §4.1, §12 G3).
//!
//! The canopy is a static pattern fixed in the world, drawn into real cascades fitted by
//! `CascadeCache`. The points never move and the filter rotation is frozen, so any scatter
//! of a point's visibility comes from the choice of cascade or its fit.

use super::fit::{CascadeCache, ShadowFrame, ShadowView};
use crate::gpu::{GpuContext, GpuError, GpuOptions, testing};
use crate::settings::{Penumbra, RenderSettings, Tier};
use crate::voxel::depth::read_rows;
use crate::voxel::{Camera, Lighting};
use cp_core::det;
use cp_core::math::{DMat4, DVec3, Mat4, Vec3};
use wgpu::util::DeviceExt;

const FRAMES: u32 = 64;
const RADII: u32 = 64;
const BEARINGS: u32 = 64;
const POINTS: u32 = RADII * BEARINGS;
const EYE_HEIGHT: f32 = 1.7;
const ASPECT: f32 = 16. / 9.;
/// G3's limit for the standard deviation of a cell.
const LIMIT: f64 = 2. / 255.;

const SCENE: &str = r"
struct View {
    inverse: array<mat4x4f, 3>,
    // The eye relative to the first frame. w: layer being drawn.
    eye: vec4f,
    forward: vec4f,
}
@group(0) @binding(0) var<uniform> shadow: ShadowFrame;
@group(0) @binding(1) var<uniform> view: View;

@vertex fn vs(@builtin(vertex_index) v: u32, @builtin(instance_index) layer: u32) -> Canopy {
    let xy = vec2f(f32((v << 1u) & 2u), f32(v & 2u)) * 2. - 1.;
    return Canopy(vec4f(xy, 0., 1.), xy, layer);
}
struct Canopy {
    @builtin(position) position: vec4f,
    @location(0) xy: vec2f,
    @location(1) @interpolate(flat) layer: u32,
}
struct Caster {
    @location(0) leaf: vec4f,
    @builtin(frag_depth) depth: f32,
}
// An opaque sheet 6 m above the ground with holes of 12.5 cm.
@fragment fn fs(in: Canopy) -> Caster {
    let inverse = view.inverse[in.layer];
    let start = (inverse * vec4f(in.xy, 0., 1.)).xyz + view.eye.xyz;
    let ray = (inverse * vec4f(0., 0., 1., 0.)).xyz;
    let t = (6. - start.z) / ray.z;
    let q = vec2u(vec2i(floor((start.xy + t * ray.xy) * 8.)) + vec2i(1 << 16));
    var h = (q.x * 0x9E3779B1u) ^ (q.y * 0x85EBCA77u);
    h = (h ^ (h >> 15u)) * 0x2C1B3C6Du;
    h ^= h >> 13u;
    if (h & 3u) == 0u { discard; }
    return Caster(vec4f(0.), t);
}
";

const PROBE: &str = r"
struct View {
    inverse: array<mat4x4f, 3>,
    eye: vec4f,
    forward: vec4f,
}
@group(0) @binding(0) var<uniform> shadow: ShadowFrame;
@group(0) @binding(1) var<uniform> view: View;
@group(0) @binding(2) var maps: texture_depth_2d_array;
@group(0) @binding(3) var foliage: texture_2d_array<f32>;
@group(0) @binding(4) var<storage, read> points: array<vec4f>;
@group(0) @binding(5) var<storage, read_write> result: array<vec2f>;
@group(0) @binding(6) var texels: sampler;

// The selection before the fix, by the depth along the camera axis.
fn by_axial_depth(position: vec3f, normal: vec3f) -> f32 {
    let z = dot(position, view.forward.xyz);
    var layer = 0u;
    while layer < shadow.control.x && z > shadow.layers[layer].metrics.y { layer++; }
    if layer == shadow.control.x { return 1.; }
    let turn = mat2x2f(1., 0., 0., 1.);
    let split = shadow.layers[layer].metrics.xy;
    let weight = smoothstep(mix(split.x, split.y, 0.9), split.y, z);
    let current = e5_shadow_one(shadow.layers[layer], shadow.source.w, shadow.control.w & 3u,
        maps, foliage, texels, layer, position, normal, turn, 0., 2u);
    if weight == 0. || layer + 1u == shadow.control.x { return current; }
    return mix(current,
        e5_shadow_one(shadow.layers[layer + 1u], shadow.source.w, shadow.control.w & 3u,
            maps, foliage, texels, layer + 1u, position, normal, turn, 0., 2u), weight);
}

@compute @workgroup_size(64) fn probe(@builtin(global_invocation_id) id: vec3u) {
    let up = vec3f(0., 0., 1.);
    let position = points[id.x].xyz - view.eye.xyz;
    let layer = e5_shadow_layer(
        vec4f(shadow.layers[0].metrics.y, shadow.layers[1].metrics.y,
              shadow.layers[2].metrics.y, shadow.layers[3].metrics.y),
        shadow.layers[4].metrics.y, shadow.control.x, position);
    let visibility = e5_shadow_visibility(shadow.layers[min(layer, 4u)], shadow.layers[min(layer + 1u, 4u)],
        shadow.source, shadow.control, maps, foliage, texels, position, up, vec2u(0u), 0u, up, layer, 1., false);
    result[id.x] = vec2f(visibility.x, by_axial_depth(position, up));
}
";

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct View {
    inverse: [[[f32; 4]; 4]; 3],
    eye: [f32; 4],
    forward: [f32; 4],
}

fn gpu() -> Option<GpuContext> {
    testing::init_logging();
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            testing::skip("shadow scatter", &e);
            None
        }
        Err(e) => panic!("{e}"),
    }
}

fn high() -> RenderSettings {
    RenderSettings {
        tier: Some(Tier::High),
        cascades: 3,
        shadow_size: 2048,
        shadow_range_m: 384.,
        far_cascade_period: 2,
        penumbra: Penumbra::Blocker,
        ..Default::default()
    }
}

/// Ground points relative to the first eye, 4 to 60 m away and all ahead of both camera paths.
fn ground() -> Vec<[f32; 4]> {
    (0..POINTS)
        .map(|i| {
            let radius = 4. + 56. * (f64::from(i / BEARINGS) + 0.5) / f64::from(RADII);
            let bearing =
                (40. * (f64::from(i % BEARINGS) + 0.5) / f64::from(BEARINGS)).to_radians();
            let (sin, cos) = det::sin_cos(bearing);
            [
                (radius * cos) as f32,
                (radius * sin) as f32,
                -EYE_HEIGHT,
                1.,
            ]
        })
        .collect()
}

struct Lab {
    gpu: GpuContext,
    frame: wgpu::Buffer,
    view: wgpu::Buffer,
    result: wgpu::Buffer,
    readback: wgpu::Buffer,
    layers: Vec<[wgpu::TextureView; 2]>,
    draw: wgpu::RenderPipeline,
    draw_group: wgpu::BindGroup,
    probe: wgpu::ComputePipeline,
    probe_group: wgpu::BindGroup,
}

impl Lab {
    fn new(gpu: GpuContext) -> Self {
        let d = &gpu.device;
        use wgpu::BufferUsages as U;
        let buffer = |size, usage| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow scatter"),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let frame = buffer(size_of::<ShadowFrame>() as u64, U::UNIFORM | U::COPY_DST);
        let view = buffer(size_of::<View>() as u64, U::UNIFORM | U::COPY_DST);
        let bytes = u64::from(POINTS) * 8;
        let result = buffer(bytes, U::STORAGE | U::COPY_SRC);
        let readback = buffer(bytes * u64::from(FRAMES), U::MAP_READ | U::COPY_DST);
        let points = d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&ground()),
            usage: U::STORAGE,
        });
        let array = |format| {
            d.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: high().shadow_size,
                    height: high().shadow_size,
                    depth_or_array_layers: high().cascades,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let depth = array(wgpu::TextureFormat::Depth32Float);
        let foliage = array(wgpu::TextureFormat::R8Unorm);
        let layers = (0..high().cascades)
            .map(|i| {
                [&foliage, &depth].map(|t| {
                    t.create_view(&wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2),
                        base_array_layer: i,
                        array_layer_count: Some(1),
                        ..Default::default()
                    })
                })
            })
            .collect();
        let [foliage, depth] = [foliage, depth].map(|t| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        });
        let shared = include_str!("../../shader/wgsl/voxel/shadow_sample.wgsl");
        let module = |source: &str| {
            d.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl([shared, source].join("\n").into()),
            })
        };
        let canopy = module(SCENE);
        let draw = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &canopy,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &canopy,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::R8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let probe = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module(PROBE),
            entry_point: Some("probe"),
            compilation_options: Default::default(),
            cache: None,
        });
        let draw_group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &draw.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 1,
                resource: view.as_entire_binding(),
            }],
        });
        let texels = d.create_sampler(&Default::default());
        let resources = [
            frame.as_entire_binding(),
            view.as_entire_binding(),
            wgpu::BindingResource::TextureView(&depth),
            wgpu::BindingResource::TextureView(&foliage),
            points.as_entire_binding(),
            result.as_entire_binding(),
            wgpu::BindingResource::Sampler(&texels),
        ];
        let entries: Vec<_> = resources
            .into_iter()
            .enumerate()
            .map(|(i, resource)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource,
            })
            .collect();
        let probe_group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &probe.get_bind_group_layout(0),
            entries: &entries,
        });
        Self {
            frame,
            view,
            result,
            readback,
            layers,
            draw,
            draw_group,
            probe,
            probe_group,
            gpu,
        }
    }

    /// Standard deviation over the path per point, with the shared rule and the axial one.
    /// Frames in which a point lies outside the image are left out, as in G3.
    fn scatter(&self, path: impl Fn(f64) -> Camera) -> [Vec<f64>; 2] {
        let lighting = Lighting {
            sun_direction: Vec3::new(0.38, 0.32, 0.87).normalize(),
            up: Vec3::Z,
            ..Default::default()
        };
        let first = path(0.).position;
        let points = ground();
        let mut cache = CascadeCache::default();
        let mut seen = Vec::new();
        for i in 0..FRAMES {
            let camera = path(f64::from(i) / f64::from(FRAMES - 1));
            let input = ShadowView {
                camera: &camera,
                lighting: &lighting,
                moon: None,
                item_count: 0,
                reset: i == 0,
            };
            let data = cache
                .prepare(high(), input, ASPECT, u64::from(i), 1)
                .unwrap();
            let eye = camera.position - first;
            let clip = camera.render_to_clip(ASPECT);
            seen.push(
                points
                    .iter()
                    .map(|p| {
                        let at = DVec3::new(p[0].into(), p[1].into(), p[2].into()) - eye;
                        let c = clip * at.extend(1.);
                        c.w > 0. && c.x.abs() < c.w && c.y.abs() < c.w
                    })
                    .collect::<Vec<_>>(),
            );
            // The canopy shader measures heights from the ground, the points from the eye.
            let lift = DMat4::from_translation(DVec3::Z * f64::from(EYE_HEIGHT));
            let view = View {
                inverse: std::array::from_fn(|k| {
                    let m = Mat4::from_cols_array_2d(&data.layers[k].matrix).as_dmat4();
                    (lift * m.inverse()).as_mat4().to_cols_array_2d()
                }),
                eye: eye.as_vec3().extend(0.).to_array(),
                forward: (camera.orientation * DVec3::NEG_Z)
                    .as_vec3()
                    .extend(0.)
                    .to_array(),
            };
            let queue = &self.gpu.queue;
            queue.write_buffer(&self.frame, 0, bytemuck::bytes_of(&data));
            queue.write_buffer(&self.view, 0, bytemuck::bytes_of(&view));
            let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
            for layer in 0..data.control[1] {
                let [foliage, depth] = &self.layers[layer as usize];
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: foliage,
                        resolve_target: None,
                        depth_slice: None,
                        ops: Default::default(),
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                pass.set_pipeline(&self.draw);
                pass.set_bind_group(0, &self.draw_group, &[]);
                pass.draw(0..3, layer..layer + 1);
            }
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.probe);
            pass.set_bind_group(0, &self.probe_group, &[]);
            pass.dispatch_workgroups(POINTS.div_ceil(64), 1, 1);
            drop(pass);
            let bytes = self.result.size();
            encoder.copy_buffer_to_buffer(
                &self.result,
                0,
                &self.readback,
                u64::from(i) * bytes,
                bytes,
            );
            queue.submit([encoder.finish()]);
        }
        let words = read_rows(
            &self.gpu,
            &self.readback,
            POINTS * 2,
            FRAMES,
            POINTS * 8,
            "shadow scatter",
        )
        .unwrap();
        [0, 1].map(|rule| {
            (0..POINTS as usize)
                .filter_map(|p| {
                    let values: Vec<f64> = (0..FRAMES as usize)
                        .filter(|&i| seen[i][p])
                        .map(|i| {
                            f64::from(f32::from_bits(words[(i * POINTS as usize + p) * 2 + rule]))
                        })
                        .collect();
                    let n = values.len() as f64;
                    let mean = values.iter().sum::<f64>() / n;
                    (n > 1.).then(|| {
                        (values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt()
                    })
                })
                .collect()
        })
    }
}

/// Maximum, root mean square and share of points above G3's limit.
fn summary(scatter: &[f64]) -> [f64; 3] {
    let n = scatter.len() as f64;
    [
        scatter.iter().fold(0., |a, &v| det::max(a, v)),
        (scatter.iter().map(|v| v * v).sum::<f64>() / n).sqrt(),
        scatter.iter().filter(|&&v| v > LIMIT).count() as f64 / n,
    ]
}

#[test]
fn high_ground_points_keep_their_shadow_while_the_camera_turns() {
    let Some(gpu) = gpu() else { return };
    let lab = Lab::new(gpu);
    let eye = DVec3::new(-680.5, 3856.5, 20506.7);
    let look = |bearing: f64, shift: f64| {
        let (sin, cos) = det::sin_cos(bearing.to_radians());
        let position = eye + DVec3::new(0., shift, 0.);
        let ahead = DVec3::new(cos, sin, -0.3);
        Camera::look_at(
            position,
            position + ahead,
            DVec3::Z,
            std::f32::consts::FRAC_PI_3,
        )
    };
    // The yaw of G3, 40 degrees in 64 frames, and its sideways move of 2 m.
    let [fixed, axial] = lab.scatter(|f| look(40. * f, 0.)).map(|s| summary(&s));
    let [slide, slide_axial] = lab.scatter(|f| look(0., 2. * f)).map(|s| summary(&s));
    log::info!("yaw {fixed:?}, axial {axial:?}; slide {slide:?}, axial {slide_axial:?}");
    // Control: the same points and maps do scatter when the camera axis picks the cascade.
    assert!(axial[0] > 10. * LIMIT && axial[2] > 0.05, "{axial:?}");
    // A blocker tap exactly on a texel border may still flip with the f32 rounding of the fit.
    assert!(fixed[2] < 0.001 && fixed[1] < 0.05 * axial[1], "{fixed:?}");
    // A move changes the distance itself. The blend between two cascades must stay gradual.
    assert!(slide[1] < 0.5 * axial[1], "{slide:?}");
}
