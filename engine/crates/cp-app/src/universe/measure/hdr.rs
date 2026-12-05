//! Fixed-exposure replay of the current streamed geometry through the production light
//! and sky passes. Read linear radiance before the composite, retaining its float bits.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    universe::{RouteSample, UniverseFrameReport, Worlds, light},
};
use cp_core::{
    coords::ChunkKey,
    ids::{BodyId, GridId},
};
use cp_render::{
    RenderError,
    extension::{ExtrasContext, FrameExtras},
    gpu::GpuContext,
    headless::HeadlessTarget,
    scope::capture,
    shader::create_shader_module,
    sky::SkyRenderer,
    voxel::FrameInput,
    wgpu,
};
use cp_stream::{MeshBackend, RootSet};

struct Tap {
    sky: SkyRenderer,
    views: Option<(wgpu::TextureView, wgpu::TextureView)>,
}

impl FrameExtras for Tap {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError> {
        self.views = Some((ctx.depth.clone(), ctx.resolved.clone()));
        self.sky.prepare(gpu, ctx)
    }
    fn pipeline_count(&self) -> usize {
        self.sky.pipeline_count()
    }
}

pub(super) struct Photometer {
    pub world: Worlds,
    tap: Tap,
    sky_target: wgpu::TextureView,
    pub readback: LinearReadback,
}

pub(super) struct LinearReadback {
    output: HeadlessTarget,
    pipeline: wgpu::RenderPipeline,
}
#[derive(Clone, Copy)]
pub(super) enum Receiver {
    Body(BodyId),
    Unoccluded(BodyId),
    NoDirectSun(BodyId),
    All,
}
impl From<BodyId> for Receiver {
    fn from(id: BodyId) -> Self {
        Self::Body(id)
    }
}

fn clear(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            store: wgpu::StoreOp::Store,
        },
    }
}

impl Photometer {
    pub fn new(s: &Session, width: u32, height: u32) -> Result<Self, Failure> {
        let world = s.reference_world()?;
        // The point shader consumes the actual root-face material averages. Build the
        // same eight immutable roots per body so the control is independent of residency.
        let mut mesher = cp_mesh::Mesher::new();
        for w in &world.worlds {
            for lod in RootSet::body(w.cube.root_level()).keys() {
                let padded = w.snapshot.sample_padded(lod);
                let mesh = mesher
                    .mesh(&cp_mesh::MeshInput {
                        cells: padded.cells(),
                        authored: padded.authored(),
                        level: lod.level,
                        tables: s.engine.assets.mesh_tables(),
                    })
                    .map_err(failure)?;
                if !mesh.quads.is_empty() {
                    world
                        .backend
                        .prepare(ChunkKey::new(GridId::Body(w.id), lod), &mesh)
                        .map_err(failure)?;
                }
            }
        }
        let gpu = &s.gpu;
        let sky = crate::universe::sky_data::Extras::load(gpu, &s.engine, s.target.format())?.sky;
        let sky_target = capture(gpu, "E4 isolated sky", |d| {
            d.create_texture(&wgpu::TextureDescriptor {
                label: Some("E4 isolated sky"),
                size: wgpu::Extent3d {
                    width: SIZE.0,
                    height: SIZE.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
        })
        .map_err(failure)?;
        Ok(Self {
            world,
            tap: Tap { sky, views: None },
            sky_target,
            readback: LinearReadback::new(s, width, height)?,
        })
    }

    /// One pair of Rec.709 luminances (scene, isolated sky) per aperture pixel.
    pub fn read(
        &mut self,
        s: &mut Session,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        receiver: Receiver,
        exposure: f64,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        let c = displayed(s, pose, frame)?;
        let f = self.world.sys.frames_at(pose.time);
        let body = match receiver {
            Receiver::Body(b) | Receiver::Unoccluded(b) | Receiver::NoDirectSun(b) => Some(b),
            Receiver::All => None,
        };
        let mut light = light::calculate(
            &self.world,
            light::LightInput {
                frames: &f,
                camera: c,
                env: frame.environment,
                mode: &pose.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: exposure,
                dt: 0.,
                isolate: body,
            },
        );
        if let Receiver::Unoccluded(id) | Receiver::NoDirectSun(id) = receiver {
            let i = self
                .world
                .worlds
                .iter()
                .position(|w| w.id == id)
                .ok_or_else(|| failure("missing control receiver"))?;
            let record = &mut light.data.lights[super::super::slot(i, id, frame.environment)];
            if matches!(receiver, Receiver::NoDirectSun(_)) {
                record.solar_rgb = [0.; 4];
            } else {
                record.occluders = [0; 4];
            }
        }
        self.tap.sky.set_diffuse_gain(light.diffuse_gain);
        self.tap.sky.set_frame(&light.sky);
        s.renderer.set_pre_exposure(light.sky.exposure);
        s.renderer
            .set_universe(&s.gpu, Some(light.data.bytes()))
            .map_err(failure)?;
        s.renderer.reset_temporal_history();
        let cam = c.render();
        let rendered = s
            .renderer
            .render_with(
                &s.gpu,
                &FrameInput {
                    camera: &cam,
                    lighting: &light.lighting,
                    target: s.target.view(),
                    target_size: SIZE,
                    overlay: None,
                },
                Some(&mut self.tap),
            )
            .map_err(failure)?;
        let (depth, resolved) = self
            .tap
            .views
            .as_ref()
            .ok_or_else(|| failure("missing HDR history"))?;
        let aspect = SIZE.0 as f32 / SIZE.1 as f32;
        let ctx = ExtrasContext {
            gpu: &s.gpu,
            camera: &cam,
            aspect,
            size: SIZE,
            render_to_clip: cam.render_to_clip(aspect),
            jitter_ndc: [0.; 2],
            frame_index: rendered.frame,
            clock_ms: s.renderer.clock_ms(),
            depth,
            resolved,
        };
        self.readback
            .pack(s, resolved, &self.sky_target, exposure, |enc| {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(clear(&self.sky_target))],
                    ..Default::default()
                });
                self.tap.sky.record_sky(&mut pass, &ctx);
            })
    }
}

impl LinearReadback {
    pub fn new(s: &Session, width: u32, height: u32) -> Result<Self, Failure> {
        let gpu = &s.gpu;
        let output = HeadlessTarget::new(gpu, width * 2, height, wgpu::TextureFormat::Rgba8Unorm)
            .map_err(failure)?;
        let shader = include_str!("radiance.wgsl")
            .replace("X_OFFSET", &((SIZE.0 - width) / 2).to_string())
            .replace("Y_OFFSET", &((SIZE.1 - height) / 2).to_string());
        let module =
            create_shader_module(gpu, "E4 luminance readback", &shader).map_err(failure)?;
        let pipeline = capture(gpu, "E4 aperture readback", |d| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("E4 pack luminance"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fragment"),
                    targets: &[Some(output.format().into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        })
        .map_err(failure)?;
        Ok(Self { output, pipeline })
    }

    /// Read the production splats of separated sources, with the original frame's
    /// depth, atmospheric extinction, and TAA-resolved cloud transmission.
    pub fn star_field(
        &self,
        s: &Session,
        meter: &Photometer,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        sky: &mut SkyRenderer,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        let c = displayed(s, pose, frame)?;
        let camera = c.render();
        let (resolved, _, depth, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing frame layers"))?;
        let f = meter.world.sys.frames_at(pose.time);
        let mut light = light::calculate(
            &meter.world,
            light::LightInput {
                frames: &f,
                camera: c,
                env: frame.environment,
                mode: &pose.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: gain.into(),
                dt: 0.,
                isolate: None,
            },
        );
        light.sky.points.clear();
        sky.set_frame(&light.sky);
        let aspect = SIZE.0 as f32 / SIZE.1 as f32;
        let ctx = ExtrasContext {
            gpu: &s.gpu,
            camera: &camera,
            aspect,
            size: SIZE,
            render_to_clip: camera.render_to_clip(aspect),
            jitter_ndc: [0.; 2],
            frame_index: frame.render.frame,
            clock_ms: s.renderer.clock_ms(),
            depth,
            resolved,
        };
        sky.prepare(&s.gpu, &ctx).map_err(failure)?;
        self.pack(s, resolved, &meter.sky_target, gain.into(), |enc| {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(clear(&meter.sky_target))],
                ..Default::default()
            });
            sky.record_sky(&mut pass, &ctx);
        })
    }

    /// Read precisely the moving frame the user saw, including its accumulated history.
    pub fn submitted(&self, s: &Session) -> Result<Vec<[f64; 2]>, Failure> {
        let (resolved, sky, _, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("no rendered universe radiance"))?;
        self.pack(s, resolved, sky, gain.into(), |_| {})
    }

    fn pack(
        &self,
        s: &Session,
        resolved: &wgpu::TextureView,
        sky: &wgpu::TextureView,
        exposure: f64,
        prepare: impl FnOnce(&mut wgpu::CommandEncoder),
    ) -> Result<Vec<[f64; 2]>, Failure> {
        capture(&s.gpu, "E4 capture linear scene and sky", |d| {
            let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(resolved),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(sky),
                    },
                ],
            });
            let mut enc = d.create_command_encoder(&Default::default());
            prepare(&mut enc);
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(clear(self.output.view()))],
                    ..Default::default()
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.output.encode_readback(&mut enc);
            s.gpu.queue.submit([enc.finish()]);
        })
        .map_err(failure)?;
        let pixels = self.output.read_pixels(&s.gpu).map_err(failure)?;
        Ok(pixels
            .pixels
            .as_chunks::<8>()
            .0
            .iter()
            .map(|p| {
                let sample = |i| {
                    f64::from(f32::from_le_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])) / exposure
                };
                [sample(0), sample(4)]
            })
            .collect())
    }
}
