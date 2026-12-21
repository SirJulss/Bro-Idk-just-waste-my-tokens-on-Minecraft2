//! Sky and aerial compute dispatches. Both use the same physical E4 light
//! table, camera-relative metres and atmosphere. No readback or CPU wait.

use super::{
    FroxelFrame, Medium,
    froxel::{HistoryUniform, Volumes},
};
use crate::{
    RenderError,
    frame_graph::{Frame, FrameGraphError, PassId},
    gpu::GpuContext,
    scope::capture,
    shader::ShaderLibrary,
};

// The adapter-gated test needs the real private compute pipelines.
#[cfg(test)]
#[path = "tests/sky_view.rs"]
mod tests;

#[test]
fn aerial_centres_round_down_after_projection_and_fit_the_supported_sensor() {
    for full in [1u32, 1919, 1920, 3840, 16384, 32768] {
        for divisor in [1u32, 2, 4] {
            let size = full.div_ceil(divisor);
            assert!(aerial_centres_fit(full, size));
            for i in [0, size / 2, size - 1] {
                let mut pixel = ((2 * i + 1) * full) / (2 * size);
                let centre = (f64::from(i) + 0.5) * f64::from(full) / f64::from(size);
                assert_eq!(pixel, centre as u32);
                if divisor == 2 {
                    // Half resolution takes the second pixel of each pair (atmosphere_traced).
                    pixel = (2 * i + 1).min(full - 1);
                    assert_eq!(pixel / 2, i);
                }
                assert!(pixel < full);
            }
        }
    }
    assert!(!aerial_centres_fit(65536, 65536));
    assert!(!aerial_centres_fit(1, u32::MAX));
    assert!(!aerial_centres_fit(1, 0));
}

// The largest numerator in cs_aerial is (2 * size - 1) * full.
// Confirm both numerator and denominator before binding a new target.
fn aerial_centres_fit(full: u32, size: u32) -> bool {
    size.checked_mul(2)
        .and_then(|n| n.checked_sub(1))
        .and_then(|n| n.checked_mul(full))
        .is_some()
}

/// Inputs and outputs recorded by [AtmospherePass::record]. The three target
/// views are distinct Rgba16Float storage textures, also readable by lighting.
#[derive(Clone, Copy, Debug)]
pub struct AtmosphereInputs<'a> {
    /// E4 [crate::bodies::UniverseData], including the 16 column fractions.
    pub universe: &'a wgpu::Buffer,
    /// Render-sized [crate::voxel::GpuFrame] with jittered clip-to-render.
    pub frame: &'a wgpu::Buffer,
    /// Current [crate::voxel::light_frame::LightFrame].
    pub light: &'a wgpu::Buffer,
    /// The environment body's validated optics. Vacuum if there is none.
    pub medium: Medium,
    /// Camera-relative motion, requested grid and explicit cut state.
    pub froxels: FroxelFrame,
    /// The current shadow projections and depth/foliage arrays.
    pub shadows: &'a crate::voxel::shadow::ShadowMaps,
    /// Reversed-Z render-sized receiver depth.
    pub depth: &'a wgpu::TextureView,
    /// Pre-exposed RGB in-scattering, with the clouds in front of terrain. A is the
    /// receiver distance in km, 0 for sky.
    pub scatter: &'a wgpu::TextureView,
    /// Linear RGB transmittance of the air for L·T·A + S and SoftPass, A that of the clouds in
    /// front of terrain. In front of the sky or a distant body RGB holds the cloud layer's
    /// premultiplied light and A its transmittance minus two.
    pub transmission: &'a wgpu::TextureView,
    /// 192 × 108 pre-exposed RGB sky radiance and photopic transmittance.
    pub sky_view: &'a wgpu::TextureView,
}

impl AtmosphereInputs<'_> {
    fn buffers(&self) -> [&wgpu::Buffer; 4] {
        [self.frame, self.light, self.universe, &self.shadows.uniform]
    }
    fn views(&self) -> [&wgpu::TextureView; 6] {
        [
            self.depth,
            self.scatter,
            self.transmission,
            self.sky_view,
            &self.shadows.depth,
            &self.shadows.foliage,
        ]
    }
}

#[derive(Debug)]
struct Bindings {
    buffers: [wgpu::Buffer; 4],
    views: [wgpu::TextureView; 6],
    tables: wgpu::BindGroup,
    moon: wgpu::BindGroup,
    sky: wgpu::BindGroup,
    froxel: [wgpu::BindGroup; 2],
    aerial: [wgpu::BindGroup; 2],
}

impl Bindings {
    fn matches(&self, inputs: &AtmosphereInputs<'_>) -> bool {
        self.buffers.each_ref() == inputs.buffers() && self.views.each_ref() == inputs.views()
    }
}

/// Five startup pipelines, paired 3D volumes, optics and lunar sky textures.
/// The sky and limb targets belong to the frame graph.
#[derive(Debug)]
pub struct AtmospherePass {
    tables: wgpu::ComputePipeline,
    moon: wgpu::ComputePipeline,
    sky: wgpu::ComputePipeline,
    froxel: wgpu::ComputePipeline,
    aerial: wgpu::ComputePipeline,
    params: wgpu::Buffer,
    history: wgpu::Buffer,
    volumes: Option<Volumes>,
    table_view: wgpu::TextureView,
    moon_view: wgpu::TextureView,
    cloud_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    medium: Option<Medium>,
    bindings: Option<Bindings>,
}

impl AtmospherePass {
    /// Persistent table storage excluding the three targets owned by the graph.
    pub const TABLE_BYTES: u64 = (64 * 48 + 2 * 192 * 108) * 8;

    /// Two camera-independent optical rows and the motion transform.
    pub const UNIFORM_BYTES: u64 = (size_of::<Medium>() + size_of::<HistoryUniform>()) as u64;

    /// Current allocation of the 3D history pair, including disabled bindings.
    #[must_use]
    pub fn froxel_bytes(&self) -> u64 {
        self.volumes
            .as_ref()
            .and_then(|v| {
                FroxelFrame {
                    size: v.size,
                    ..Default::default()
                }
                .bytes()
            })
            .unwrap_or_default()
    }

    /// Build once for the E5 renderer.
    ///
    /// # Errors
    /// Invalid shaders, a lost device or an unsupported resource allocation.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let library = ShaderLibrary::builtin();
        let sky = library.create_e5_module(gpu, "atmosphere/sky.wgsl")?;
        let aerial = library.create_e5_module(gpu, "atmosphere/aerial.wgsl")?;
        let froxel = library.create_e5_module(gpu, "atmosphere/froxel.wgsl")?;
        capture(gpu, "E5 atmosphere", |device| {
            let pipeline = |module: &wgpu::ShaderModule, entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: None,
                    module,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    cache: None,
                })
            };
            let params = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("E5 atmosphere medium"),
                size: size_of::<Medium>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let history = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("E5 froxel reprojection"),
                size: size_of::<HistoryUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM
                    | wgpu::BufferUsages::COPY_DST
                    | if cfg!(test) {
                        wgpu::BufferUsages::COPY_SRC
                    } else {
                        wgpu::BufferUsages::empty()
                    },
                mapped_at_creation: false,
            });
            let texture = |label, width, height| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width,
                            height,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba16Float,
                        usage: wgpu::TextureUsages::STORAGE_BINDING
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("E5 atmosphere LUT"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            Self {
                tables: pipeline(&sky, "cs_tables"),
                moon: pipeline(&sky, "cs_moon"),
                sky: pipeline(&sky, "cs_sky"),
                froxel: pipeline(&froxel, "cs_froxel"),
                aerial: pipeline(&aerial, "cs_aerial"),
                params,
                history,
                volumes: None,
                table_view: texture("E5 multiple scattering and sky irradiance", 64, 48),
                moon_view: texture("E5 moonlit sky", 192, 108),
                cloud_view: texture("E5 mirrored clouds", 192, 108),
                sampler,
                medium: None,
                bindings: None,
            }
        })
    }

    /// Release cached pool views on a graph or quality change. The optical table and
    /// the froxels do not depend on the render resolution: [`Self::record`] replaces the
    /// volumes with a new grid, and [`FroxelFrame::cut`] ends their history.
    pub fn invalidate(&mut self) {
        self.bindings = None;
    }

    /// The reprojection uniform of the last frame (tests only).
    #[cfg(test)]
    pub(crate) fn history_buffer(&self) -> &wgpu::Buffer {
        &self.history
    }
    /// Packed LUT. The 32 × 32 multiple-scattering table begins at (0,0),
    /// the 64 × 16 unit-irradiance E_sky table at (0,32).
    #[must_use]
    pub fn table_view(&self) -> &wgpu::TextureView {
        &self.table_view
    }

    /// The cloud layer as a rippled sea mirrors it, over the directions of the sky view:
    /// premultiplied pre-exposed RGB, A the transmission. Written while a layer is visible.
    #[must_use]
    pub fn cloud_view(&self) -> &wgpu::TextureView {
        &self.cloud_view
    }

    fn bind(
        &self,
        gpu: &GpuContext,
        inputs: AtmosphereInputs<'_>,
        volumes: &Volumes,
    ) -> Result<Bindings, RenderError> {
        use wgpu::BindingResource::{Sampler, TextureView};
        let scatter = inputs.scatter.texture().size();
        let depth = inputs.depth.texture().size();
        if !aerial_centres_fit(depth.width, scatter.width)
            || !aerial_centres_fit(depth.height, scatter.height)
        {
            return Err(FrameGraphError::InvalidSettings {
                reason: "aerial sample coordinates exceed the supported integer range",
            }
            .into());
        }
        if inputs.transmission.texture().size() != scatter
            || inputs.sky_view.texture().width() != 192
            || inputs.sky_view.texture().height() != 108
            || inputs.scatter.texture() == inputs.transmission.texture()
            || inputs.scatter.texture() == inputs.sky_view.texture()
            || inputs.transmission.texture() == inputs.sky_view.texture()
        {
            return Err(FrameGraphError::InvalidSettings {
                reason:"atmosphere needs a 192x108 sky view and two distinct equally sized S/T targets",
            }.into());
        }
        capture(gpu, "E5 atmosphere bindings", |device| {
            let group = |pipeline: &wgpu::ComputePipeline, entries: &[wgpu::BindGroupEntry<'_>]| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("E5 atmosphere"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries,
                })
            };
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            let params = || entry(2, self.params.as_entire_binding());
            let table = || entry(4, TextureView(&self.table_view));
            let universe = || entry(5, inputs.universe.as_entire_binding());
            let sampler = || entry(9, Sampler(&self.sampler));
            Bindings {
                buffers: inputs.buffers().map(Clone::clone),
                views: inputs.views().map(Clone::clone),
                tables: group(
                    &self.tables,
                    &[
                        params(),
                        universe(),
                        entry(7, TextureView(&self.table_view)),
                    ],
                ),
                moon: group(
                    &self.moon,
                    &[
                        params(),
                        table(),
                        universe(),
                        sampler(),
                        entry(10, TextureView(&self.moon_view)),
                    ],
                ),
                sky: group(
                    &self.sky,
                    &[
                        entry(0, inputs.frame.as_entire_binding()),
                        entry(1, inputs.light.as_entire_binding()),
                        params(),
                        table(),
                        universe(),
                        entry(6, TextureView(inputs.sky_view)),
                        entry(8, TextureView(&self.moon_view)),
                        sampler(),
                        entry(11, TextureView(&self.cloud_view)),
                    ],
                ),
                froxel: std::array::from_fn(|write| {
                    group(
                        &self.froxel,
                        &[
                            entry(0, inputs.frame.as_entire_binding()),
                            entry(1, inputs.light.as_entire_binding()),
                            params(),
                            entry(3, TextureView(inputs.depth)),
                            table(),
                            universe(),
                            entry(8, TextureView(&volumes.views[1 - write])),
                            sampler(),
                            entry(10, self.history.as_entire_binding()),
                            entry(11, TextureView(&volumes.views[write])),
                            entry(12, inputs.shadows.uniform.as_entire_binding()),
                            entry(13, TextureView(&inputs.shadows.depth)),
                            entry(14, TextureView(&inputs.shadows.foliage)),
                        ],
                    )
                }),
                aerial: std::array::from_fn(|write| {
                    group(
                        &self.aerial,
                        &[
                            entry(0, inputs.frame.as_entire_binding()),
                            entry(1, inputs.light.as_entire_binding()),
                            params(),
                            entry(3, TextureView(inputs.depth)),
                            table(),
                            universe(),
                            entry(6, TextureView(inputs.scatter)),
                            entry(7, TextureView(inputs.transmission)),
                            entry(8, TextureView(&volumes.views[write])),
                            sampler(),
                            entry(15, TextureView(inputs.sky_view)),
                        ],
                    )
                }),
            }
        })
    }

    /// Record the neighbouring atmosphere and limb passes in graph order.
    /// Each invocation writes every texel, including identity transport in vacuum.
    ///
    /// # Errors
    /// Invalid views, a lost device or an invalid graph pass.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        atmosphere: PassId,
        limb: PassId,
        inputs: AtmosphereInputs<'_>,
    ) -> Result<(), RenderError> {
        let requested = inputs.froxels;
        let old_size = self.volumes.as_ref().map_or([0; 3], |v| v.size);
        let validity = requested.can_reproject(old_size, inputs.medium, self.medium);
        if self.volumes.is_none() || requested.size != old_size {
            self.volumes = Some(Volumes::new(gpu, requested)?);
            self.bindings = None;
        }
        let Some(volumes) = &self.volumes else {
            return Err(FrameGraphError::InvalidSettings {
                reason: "missing froxel volume",
            }
            .into());
        };
        let write = volumes.write;
        if self.bindings.as_ref().is_none_or(|b| !b.matches(&inputs)) {
            self.bindings = Some(self.bind(gpu, inputs, volumes)?);
        }
        let Some(bindings) = &self.bindings else {
            return Err(FrameGraphError::InvalidSettings {
                reason: "missing atmosphere bindings",
            }
            .into());
        };
        {
            let mut compute = frame.begin_compute_pass(atmosphere)?;
            if self.medium != Some(inputs.medium) {
                gpu.queue
                    .write_buffer(&self.params, 0, bytemuck::bytes_of(&inputs.medium));
                compute.set_pipeline(&self.tables);
                compute.set_bind_group(0, &bindings.tables, &[]);
                compute.dispatch_workgroups(8, 6, 1);
                self.medium = Some(inputs.medium);
            }
            if inputs.medium != Medium::default() {
                compute.set_pipeline(&self.moon);
                compute.set_bind_group(0, &bindings.moon, &[]);
                compute.dispatch_workgroups(24, 14, 1);
            }
            compute.set_pipeline(&self.sky);
            compute.set_bind_group(0, &bindings.sky, &[]);
            compute.dispatch_workgroups(24, 14, 1);
            if requested.size != [0; 3] && inputs.medium != Medium::default() {
                let transform = HistoryUniform::new(requested, validity);
                gpu.queue
                    .write_buffer(&self.history, 0, bytemuck::bytes_of(&transform));
                compute.set_pipeline(&self.froxel);
                compute.set_bind_group(0, &bindings.froxel[write], &[]);
                compute.dispatch_workgroups(
                    requested.size[0].div_ceil(8),
                    requested.size[1].div_ceil(8),
                    1,
                );
            }
        }
        let size = inputs.scatter.texture().size();
        let mut compute = frame.begin_compute_pass(limb)?;
        compute.set_pipeline(&self.aerial);
        compute.set_bind_group(0, &bindings.aerial[write], &[]);
        compute.dispatch_workgroups(size.width.div_ceil(8), size.height.div_ceil(8), 1);
        if let Some(volumes) = &mut self.volumes {
            volumes.write = 1 - write;
        }
        Ok(())
    }
}
