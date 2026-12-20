//! Universe-only shading. Bind the E5 inputs separately to preserve E4's layouts.
use super::super::clipmap::{CLIPMAP_FRAME_BYTES, Clipmap};
use super::super::{
    light_frame::LightFrame,
    shadow::{SHADOW_FRAME_BYTES, ShadowMaps},
};
use super::*;
use crate::shader::ShaderLibrary;
use wgpu::{
    ShaderStages as S, TextureSampleType as Sample,
    TextureViewDimension::{D2, D2Array},
};

#[derive(Debug)]
pub(crate) struct Shading {
    /// [tiled eclipse][simple surface]
    pub(crate) variants: [[wgpu::RenderPipeline; 2]; 2],
    pub(crate) layout: wgpu::BindGroupLayout,
    sky_filter: wgpu::Sampler,
    texels: wgpu::Sampler,
    group: Option<([wgpu::TextureView; 7], wgpu::BindGroup)>,
}

fn entries() -> [wgpu::BindGroupLayoutEntry; 15] {
    let float = Sample::Float { filterable: false };
    [
        uniform_entry::<LightFrame>(0, S::FRAGMENT),
        texture_entry(1, float, D2),
        texture_entry(2, Sample::Float { filterable: true }, D2),
        texture_entry(3, float, D2),
        texture_entry(4, Sample::Float { filterable: true }, D2),
        uniform_entry::<[u8; SHADOW_FRAME_BYTES as usize]>(5, S::FRAGMENT),
        texture_entry(6, Sample::Depth, D2Array),
        texture_entry(7, float, D2Array),
        wgpu::BindGroupLayoutEntry {
            binding: 8,
            visibility: S::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        texture_entry(9, float, D2),
        uniform_entry::<[u8; CLIPMAP_FRAME_BYTES as usize]>(10, S::FRAGMENT),
        texture_entry(11, float, wgpu::TextureViewDimension::D3),
        texture_entry(12, Sample::Float { filterable: true }, D2),
        texture_entry(13, Sample::Float { filterable: true }, D2),
        wgpu::BindGroupLayoutEntry {
            binding: 14,
            visibility: S::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
            count: None,
        },
    ]
}

impl Shading {
    pub(crate) fn new(
        gpu: &GpuContext,
        layouts: &Layouts,
        textures: &wgpu::BindGroupLayout,
    ) -> Result<Self, RenderError> {
        let module = ShaderLibrary::builtin().create_module(gpu, "voxel/lighting_e5.wgsl")?;
        capture(gpu, "E5 lighting", |device| {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("E5 lighting"),
                entries: &entries(),
            });
            let sky_filter = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("E5 sky azimuth wrap"),
                address_mode_u: wgpu::AddressMode::Repeat,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            let texels = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("E5 shadow texels"),
                ..Default::default()
            });
            let target = wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::One,
                        dst_factor: wgpu::BlendFactor::One,
                        operation: wgpu::BlendOperation::Min,
                    },
                    alpha: wgpu::BlendComponent::REPLACE,
                }),
                write_mask: wgpu::ColorWrites::ALL,
            };
            let variants = [false, true].map(|eclipse| {
                let groups = [
                    Some(&layouts.lighting),
                    Some(textures),
                    eclipse.then_some(&layouts.eclipse_tiles),
                    Some(&layout),
                ];
                let pipeline_layout =
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("E5 lighting"),
                        bind_group_layouts: &groups,
                        immediate_size: 0,
                    });
                [false, true].map(|simple| {
                    let constants = [
                        ("lighting_mode", if eclipse { 2. } else { 1. }),
                        ("simple_surface", f64::from(simple)),
                    ];
                    let options = wgpu::PipelineCompilationOptions {
                        constants: &constants,
                        ..Default::default()
                    };
                    let depth_stencil = wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(simple),
                        depth_compare: Some(if simple {
                            wgpu::CompareFunction::Always
                        } else {
                            wgpu::CompareFunction::Less
                        }),
                        stencil: Default::default(),
                        bias: Default::default(),
                    };
                    let fragment = if eclipse { "fs_e5_eclipse" } else { "fs_e5" };
                    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some(fragment),
                        layout: Some(&pipeline_layout),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some("vs_universe"),
                            compilation_options: options.clone(),
                            buffers: &[],
                        },
                        primitive: Default::default(),
                        multisample: Default::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some(fragment),
                            compilation_options: options,
                            targets: &[Some(target.clone())],
                        }),
                        depth_stencil: Some(depth_stencil),
                        multiview_mask: None,
                        cache: None,
                    })
                })
            });
            Self {
                variants,
                layout,
                sky_filter,
                texels,
                group: None,
            }
        })
    }

    /// The frame buffer or the shadow array changed when applying settings.
    pub(crate) fn invalidate(&mut self) {
        self.group = None;
    }

    pub(crate) fn bind(
        &mut self,
        gpu: &GpuContext,
        uniform: &wgpu::Buffer,
        shadows: &ShadowMaps,
        clipmap: &Clipmap,
        views: [wgpu::TextureView; 7],
    ) -> Result<(), RenderError> {
        if self.group.as_ref().is_none_or(|(bound, _)| *bound != views) {
            use wgpu::BindingResource::{Sampler, TextureView as View};
            let [contact, sky, scatter, transmission, ao, irradiance, clouds] = &views;
            let group = capture(gpu, "E5 lighting inputs", |device| {
                bind_group(
                    device,
                    "E5 lighting inputs",
                    &self.layout,
                    &[
                        uniform.as_entire_binding(),
                        View(contact),
                        View(sky),
                        View(scatter),
                        View(transmission),
                        shadows.uniform.as_entire_binding(),
                        View(&shadows.depth),
                        View(&shadows.foliage),
                        Sampler(&self.sky_filter),
                        View(ao),
                        clipmap.uniform.as_entire_binding(),
                        View(&clipmap.volume),
                        View(irradiance),
                        View(clouds),
                        Sampler(&self.texels),
                    ],
                )
            })?;
            self.group = Some((views, group));
        }
        Ok(())
    }

    pub(crate) fn bindings(&self) -> &wgpu::BindGroup {
        &self.group.as_ref().expect("E5 receiver inputs prepared").1
    }
}
