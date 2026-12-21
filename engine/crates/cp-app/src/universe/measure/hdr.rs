//! Fixed-exposure replay of the current streamed geometry through the production light
//! and sky passes. Read linear radiance before the composite, retaining its float bits.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    universe::{RouteSample, UniverseFrameReport, Worlds, light},
};
use cp_core::ids::BodyId;
use cp_render::{
    extension::{ExtrasContext, FrameExtras},
    headless::HeadlessTarget,
    scope::capture,
    shader::create_shader_module,
    sky::SkyRenderer,
    voxel::FrameInput,
    wgpu,
};

pub(super) struct Photometer {
    pub world: Worlds,
    sky: SkyRenderer,
    sky_target: wgpu::TextureView,
    pub readback: LinearReadback,
}

pub(super) struct LinearReadback {
    output: HeadlessTarget,
    pipeline: wgpu::RenderPipeline,
    /// The window's top-left pixel in the frame, as the shader reads it (`vec4<u32>`).
    origin: wgpu::Buffer,
    /// The window's size and its origin when centred on the frame.
    size: [u32; 2],
    centred: [u32; 2],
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
        // The point shader consumes the actual root-face material averages. The reference world
        // measures the same eight immutable roots per body at load (§5.5), so the control is
        // independent of residency.
        let world = s.reference_world()?;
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
            sky,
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
        self.read_controlled(s, pose, frame, receiver, exposure, false)
    }

    /// [`Self::read`] with the receiver's rim weight forced to 0: U13 reports its Kiesel pose,
    /// which lies in the rim band, without the hull normalisation as well (§9 U13, L32 (2)).
    pub fn read_without_rim(
        &mut self,
        s: &mut Session,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        receiver: Receiver,
        exposure: f64,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        self.read_controlled(s, pose, frame, receiver, exposure, true)
    }

    fn read_controlled(
        &mut self,
        s: &mut Session,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        receiver: Receiver,
        exposure: f64,
        without_rim: bool,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        let c = displayed(s, pose, frame)?;
        let f = self.world.sys.frames_at(pose.time);
        let body = match receiver {
            Receiver::Body(b) | Receiver::Unoccluded(b) | Receiver::NoDirectSun(b) => Some(b),
            Receiver::All => None,
        };
        let mut controls = Vec::with_capacity(2);
        match receiver {
            Receiver::Unoccluded(id) => controls.push(light::BodyControl::Unoccluded(id)),
            Receiver::NoDirectSun(id) => controls.push(light::BodyControl::NoDirect(id)),
            _ => {}
        }
        if without_rim && let Some(id) = body {
            controls.push(light::BodyControl::NoRim(id));
        }
        let layers = s.scene.layers.as_ref();
        let mut light = light::calculate_controlled(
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
                perception: false,
            },
            &controls,
            layers,
        );
        if let Some(layers) = layers {
            layers.prepare(
                &mut light,
                &self.world,
                frame.environment,
                &pose.view,
                &mut s.renderer,
            )?;
            s.renderer.set_space(light.space, light.clouds);
        }
        // Like a fixed-P scene, the physical photometer excludes the visual
        // stellar surface and solar filter, even with High lighting enabled.
        self.sky.set_e5_sun(false, false);
        light.apply_diffuse(&mut self.sky);
        self.sky.set_frame(&light.sky);
        s.renderer.set_pre_exposure(light.sky.exposure);
        s.renderer
            .set_universe(&s.gpu, Some(light.data.bytes()))
            .map_err(failure)?;
        s.renderer.reset_temporal_history();
        let cam = c.render();
        s.renderer
            .render_with(
                &s.gpu,
                &FrameInput {
                    camera: &cam,
                    lighting: &light.lighting,
                    target: s.target.view(),
                    target_size: SIZE,
                    overlay: None,
                },
                Some(&mut self.sky),
            )
            .map_err(failure)?;
        self.readback.submitted(s)
    }
}

#[cfg(test)]
#[test]
fn u16_panorama_replays_only_the_submitted_sky() {
    let source = include_str!("hdr.rs");
    let (_, body) = source.rsplit_once("fn panorama_field(").unwrap();
    let (body, _) = body.split_once("\n    }").unwrap();
    assert!(body.contains(".universe_radiance()"));
    assert!(body.contains(".displayed_sky()"));
    assert!(body.contains(".record_panorama("));
    for update in [
        "s.frame(",
        ".prepare(",
        "calculate_e5(",
        "set_pre_exposure(",
        "set_frame(",
    ] {
        assert!(!body.contains(update), "panorama replay invokes {update}");
    }
}

impl LinearReadback {
    /// A `width` × `height` window, centred on the frame unless [`Self::submitted_at`] moves it.
    pub fn new(s: &Session, width: u32, height: u32) -> Result<Self, Failure> {
        let gpu = &s.gpu;
        if width > SIZE.0 || height > SIZE.1 {
            return Err(failure("read-back window larger than the frame"));
        }
        let output = HeadlessTarget::new(gpu, width * 2, height, wgpu::TextureFormat::Rgba8Unorm)
            .map_err(failure)?;
        let module =
            create_shader_module(gpu, "E4 luminance readback", include_str!("radiance.wgsl"))
                .map_err(failure)?;
        let origin = capture(gpu, "E4 read-back window", |d| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("E4 read-back window"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
        .map_err(failure)?;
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
        Ok(Self {
            output,
            pipeline,
            origin,
            size: [width, height],
            centred: [(SIZE.0 - width) / 2, (SIZE.1 - height) / 2],
        })
    }

    /// The window's top-left pixel when it is centred on the frame.
    pub fn centred(&self) -> [u32; 2] {
        self.centred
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
        self.isolated_field(s, meter, pose, frame, sky, None)
    }

    /// U16 diagnostic only. Replay the displayed panorama without any splats
    /// on the isolated sky target. The returned second channel retains the
    /// original atmospheric extinction and resolved T in lighting units.
    pub(super) fn panorama_field(
        &self,
        s: &Session,
        meter: &Photometer,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        let (resolved, _, depth, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing submitted sky inputs"))?;
        let sky = s.scene.displayed_sky();
        let pixels = self.pack(
            s,
            resolved,
            &meter.sky_target,
            gain.into(),
            self.centred,
            |enc| {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("U16 held panorama"),
                    color_attachments: &[Some(clear(&meter.sky_target))],
                    ..Default::default()
                });
                sky.record_panorama(&mut pass, resolved, depth)
                    .map_err(failure)
            },
        )?;
        if pixels.len() != SIZE.0 as usize * SIZE.1 as usize {
            return Err(failure("incomplete U16 panorama readback"));
        }
        Ok(pixels)
    }

    /// [`Self::star_field`] for one planetary point: `body`'s own point as the light frame draws
    /// it, with a probe's isolation of `body` (so no other body's point), its depth, extinction
    /// and the resolved T, over the stars `sky` carries (none for U16's points). U16 takes a
    /// point's isolated value from it (L36 (2), (3)).
    pub fn point_field(
        &self,
        s: &Session,
        meter: &Photometer,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        sky: &mut SkyRenderer,
        body: BodyId,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        self.isolated_field(s, meter, pose, frame, sky, Some(body))
    }

    /// The isolated sky field of [`Self::star_field`] (`point` `None`: no body's point) and of
    /// [`Self::point_field`].
    fn isolated_field(
        &self,
        s: &Session,
        meter: &Photometer,
        pose: &RouteSample,
        frame: &UniverseFrameReport,
        sky: &mut SkyRenderer,
        point: Option<BodyId>,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        let c = displayed(s, pose, frame)?;
        let camera = c.render();
        let (resolved, _, depth, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing frame layers"))?;
        let f = meter.world.sys.frames_at(pose.time);
        let layers = s.scene.layers.as_ref();
        let mut light = light::calculate_e5(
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
                isolate: point,
                // The isolated field replays the live frame's sky.
                perception: true,
            },
            layers.map(|v| &v.haze),
            &mut 0.,
        );
        // Only the sky is redrawn. Sample the already submitted scene and
        // receiver depth without changing the renderer's lighting state.
        sky.set_e5_sun(layers.is_some(), false);
        if point.is_none() {
            light.sky.points.clear();
        }
        light.apply_diffuse(sky);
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
        self.pack(
            s,
            resolved,
            &meter.sky_target,
            gain.into(),
            self.centred,
            |enc| {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(clear(&meter.sky_target))],
                    ..Default::default()
                });
                sky.record_sky(&mut pass, &ctx);
                Ok(())
            },
        )
    }

    /// U16's faint/clipped tracks use the actual pair fed into AgX. E5's soft
    /// pass filters the scene after TAA and far terrain, before the sky is added.
    pub fn composite(&self, s: &Session) -> Result<Vec<[f64; 2]>, Failure> {
        let (_, sky, _, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("no rendered universe radiance"))?;
        let source = s
            .renderer
            .universe_composite_scene()
            .ok_or_else(|| failure("no rendered universe composite"))?;
        self.pack(s, source, sky, gain.into(), self.centred, |_| Ok(()))
    }

    /// Physical HDR of the moving frame, including its accumulated history.
    pub fn submitted(&self, s: &Session) -> Result<Vec<[f64; 2]>, Failure> {
        self.submitted_at(s, self.centred)
    }

    /// [`Self::submitted`] in the window whose top-left pixel is `origin`: a window that
    /// follows a moving image (§9 U15's drifting chain pass, L32 (9)).
    pub fn submitted_at(&self, s: &Session, origin: [u32; 2]) -> Result<Vec<[f64; 2]>, Failure> {
        let (resolved, sky, _, gain) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("no rendered universe radiance"))?;
        self.pack(s, resolved, sky, gain.into(), origin, |_| Ok(()))
    }

    fn pack(
        &self,
        s: &Session,
        resolved: &wgpu::TextureView,
        sky: &wgpu::TextureView,
        exposure: f64,
        origin: [u32; 2],
        prepare: impl FnOnce(&mut wgpu::CommandEncoder) -> Result<(), Failure>,
    ) -> Result<Vec<[f64; 2]>, Failure> {
        if origin[0] + self.size[0] > SIZE.0 || origin[1] + self.size[1] > SIZE.1 {
            return Err(failure("read-back window outside the frame"));
        }
        let words = [origin[0], origin[1], 0, 0];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        s.gpu.queue.write_buffer(&self.origin, 0, &bytes);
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
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.origin.as_entire_binding(),
                    },
                ],
            });
            let mut enc = d.create_command_encoder(&Default::default());
            prepare(&mut enc)?;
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
            Ok::<_, Failure>(())
        })
        .map_err(failure)??;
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

/// L32 (2): the rim control zeroes the rim weight of its body and nothing else (U13's Kiesel pose
/// at 120 km lies in the rim band), and a moved read-back window reads the frame's own pixels.
#[test]
fn rim_control_and_moved_window() {
    use crate::universe::{RouteName, represent::pixels};
    let setup = super::Setup {
        pack: super::Pack::Live,
        ..super::Setup::e4()
    };
    let mode = cp_stream::StreamMode::DETERMINISTIC;
    let mut s = Session::open_render(mode, Some(false), false, setup).unwrap();
    let route = s.scene.route(RouteName::Kiesel).unwrap();
    let time = cp_universe::SimTime::ZERO;
    let sys = s.scene.system();
    let f = sys.frames_at(time);
    let centre = f[route.moon.index()].position;
    let sun = (f[sys.root().index()].position - centre).normalize();
    let side = (sun + sun.any_orthonormal_vector()).normalize();
    let pose = super::silhouette::aimed(centre + 120_000. * side, centre, 60., time);
    let world = s.reference_world().unwrap();
    let calculate = |controls: &[light::BodyControl]| {
        light::calculate_controlled(
            &world,
            light::LightInput {
                frames: &f,
                camera: pose.camera,
                env: None,
                mode: &pose.view,
                width: SIZE.0,
                height: SIZE.1,
                old_exposure: 1.,
                dt: 0.,
                isolate: None,
                perception: false,
            },
            controls,
            None,
        )
        .data
    };
    let slot = 1 + world
        .worlds
        .iter()
        .position(|w| w.id == route.moon)
        .unwrap();
    let cube = sys.body(route.moon).cube().unwrap();
    let size = pixels(2. * cube.half_edge(), 120_000., pose.camera.fov_y, SIZE.1);
    let weight = light::rim_weight(size, light::root_cells(cube));
    let full = calculate(&[]);
    let mut zero = calculate(&[light::BodyControl::NoRim(route.moon)]);
    assert!((42.5..43.5).contains(&size), "{size} px");
    assert!(weight > 0.998 && weight < 1., "{weight}");
    assert!((f64::from(full.lights[slot].rim[0]) - weight).abs() < 1e-6);
    assert_eq!(zero.lights[slot].rim[0], 0.);
    zero.lights[slot].rim[0] = full.lights[slot].rim[0];
    assert_eq!(zero.bytes(), full.bytes());
    // The same frame through a centred window and through one moved by (+5, −3) pixels.
    s.settle(&pose).unwrap();
    s.frame(pose.clone()).unwrap();
    let readback = LinearReadback::new(&s, 64, 48).unwrap();
    let [x0, y0] = readback.centred();
    let centred = readback.submitted(&s).unwrap();
    // Without E5 post-processing the scene before AgX is the physical scene.
    assert_eq!(readback.composite(&s).unwrap(), centred);
    let moved = readback.submitted_at(&s, [x0 + 5, y0 - 3]).unwrap();
    // Row r of the moved window is frame row y0 − 3 + r, column c frame column x0 + 5 + c.
    let mut body = 0;
    for y in 0..45 {
        for x in 0..59 {
            assert_eq!(
                moved[(y + 3) * 64 + x],
                centred[y * 64 + x + 5],
                "({x}, {y})"
            );
            body += usize::from(centred[y * 64 + x + 5][0] > 0.);
        }
    }
    assert!(body > 100, "{body} pixels of Kiesel");
    assert!(readback.submitted_at(&s, [SIZE.0 - 63, 0]).is_err());
}
