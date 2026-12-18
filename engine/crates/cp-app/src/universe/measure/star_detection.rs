//! Verify candidate catalogue peaks against the same sky with catalogue splats disabled.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    universe::{RouteSample, UniverseFrameReport, Worlds, light, sky_data::Extras},
};
use cp_core::ids::BodyId;
use cp_render::{headless::HeadlessTarget, wgpu};
use cp_render::{headless::RgbaImage, voxel::FrameInput};

/// Read the exact resolved alpha the splat pass fetched. The history is sampleable,
/// but production histories do not have COPY_SRC usage.
pub(super) struct Transmission {
    target: HeadlessTarget,
    pack: wgpu::RenderPipeline,
}

impl Transmission {
    pub fn new(s: &Session) -> Result<Self, Failure> {
        let target = HeadlessTarget::new(&s.gpu, SIZE.0, SIZE.1, wgpu::TextureFormat::Rgba8Unorm)
            .map_err(failure)?;
        let shader = cp_render::shader::create_shader_module(
            &s.gpu,
            "U16 resolved transmission",
            r#"
@group(0) @binding(0) var history: texture_2d<f32>;
@vertex fn vertex(@builtin(vertex_index) v:u32)->@builtin(position) vec4f {
    return vec4f(vec2f(f32((v<<1u)&2u),f32(v&2u))*2.-1.,0.,1.);
}
@fragment fn fragment(@builtin(position) p:vec4f)->@location(0) vec4f {
    return unpack4x8unorm(bitcast<u32>(clamp(textureLoad(history,vec2i(p.xy),0).a,0.,1.)));
}"#,
        )
        .map_err(failure)?;
        let pack = cp_render::scope::capture(&s.gpu, "U16 transmission readback", |d| {
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("U16 transmission"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fragment"),
                    targets: &[Some(target.format().into())],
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
        Ok(Self { target, pack })
    }

    pub fn read(&self, s: &Session) -> Result<RgbaImage, Failure> {
        let (resolved, _, _, _) = s
            .renderer
            .universe_radiance()
            .ok_or_else(|| failure("missing submitted transmission"))?;
        let d = &s.gpu.device;
        let group = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pack.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(resolved),
            }],
        });
        let mut enc = d.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: self.target.view(),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pack);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.target.encode_readback(&mut enc);
        s.gpu.queue.submit([enc.finish()]);
        self.target.read_pixels(&s.gpu).map_err(failure)
    }
}

pub(super) fn confirmed(
    s: &mut Session,
    world: &Worlds,
    pose: &RouteSample,
    frame: &UniverseFrameReport,
    peaks: &[(usize, usize)],
) -> Result<Vec<(usize, usize)>, Failure> {
    let (visible, background) = on_off(s, world, pose, frame, None)?;
    Ok(peaks
        .iter()
        .copied()
        .filter(|&(x, y)| {
            let a = visible.pixel(x as u32, y as u32);
            let b = background.pixel(x as u32, y as u32);
            // Same eight-display-code detection floor as the local peak finder.
            0.2126 * (f64::from(a[0]) - f64::from(b[0]))
                + 0.7152 * (f64::from(a[1]) - f64::from(b[1]))
                + 0.0722 * (f64::from(a[2]) - f64::from(b[2]))
                >= 8.
        })
        .collect())
}

/// Replay the complete scene twice, removing either the catalogue or a single
/// unresolved planet. Keep foreground depth, other sources and measured exposure.
pub(super) fn on_off(
    s: &mut Session,
    world: &Worlds,
    pose: &RouteSample,
    frame: &UniverseFrameReport,
    point: Option<BodyId>,
) -> Result<(RgbaImage, RgbaImage), Failure> {
    let c = displayed(s, pose, frame)?;
    let f = world.sys.frames_at(pose.time);
    let layers = s.scene.layers.as_ref();
    let mut light = light::calculate_e5(
        world,
        light::LightInput {
            frames: &f,
            camera: c,
            env: frame.environment,
            mode: &pose.view,
            width: SIZE.0,
            height: SIZE.1,
            old_exposure: f64::from(
                s.renderer
                    .universe_radiance()
                    .ok_or_else(|| failure("missing submitted exposure"))?
                    .3,
            ),
            dt: 0.,
            isolate: None,
            // The live frame's light, as the shot draws it.
            perception: true,
        },
        layers.map(|v| &v.haze),
        &mut 0.,
    );
    if let Some(layers) = layers {
        layers.prepare(
            &mut light,
            world,
            frame.environment,
            &pose.view,
            &mut s.renderer,
        )?;
    }
    let camera = c.render();
    let mut extras = Extras::load(&s.gpu, &s.engine, s.target.format())?;
    extras.sky.set_e5_sun(layers.is_some(), false);
    light.apply_diffuse(&mut extras.sky);
    extras.sky.set_frame(&light.sky);
    s.renderer.set_pre_exposure(light.sky.exposure);
    s.renderer.set_space(light.space, light.clouds);
    s.renderer
        .set_universe(&s.gpu, Some(light.data.bytes()))
        .map_err(failure)?;
    let replay = |s: &mut Session, extras: &mut Extras| {
        s.renderer.reset_temporal_history();
        s.renderer
            .render_sky_and_map(
                &s.gpu,
                &FrameInput {
                    camera: &camera,
                    lighting: &light.lighting,
                    target: s.target.view(),
                    target_size: SIZE,
                    overlay: None,
                },
                &mut extras.sky,
                &mut extras.map,
            )
            .map_err(failure)?;
        s.image()
    };
    let visible = replay(s, &mut extras)?;
    if let Some(id) = point {
        let camera_frame = world.sys.ref_frame(c.frame, &f);
        let delta = f[id.index()].position - camera_frame.point_to_parent(c.position);
        // Use the same coordinates and conversion order as the light-frame upload.
        let direction = camera_frame
            .direction_to_body(delta.normalize())
            .as_vec3()
            .to_array();
        let depth = (0.1 / delta.length()) as f32;
        let before = light.sky.points.len();
        light
            .sky
            .points
            .retain(|p| p.direction != direction || p.depth != depth);
        let removed = before - light.sky.points.len();
        if removed != 1 {
            return Err(failure(format!(
                "point-off for {id:?} removed {removed} points, expected exactly one"
            )));
        }
        extras.sky.set_frame(&light.sky);
    } else {
        extras.sky.set_stars(&s.gpu, &[]).map_err(failure)?;
    }
    let background = replay(s, &mut extras)?;
    Ok((visible, background))
}
