//! Parsing and validation of preprocessed WGSL with `wgpu::naga`, exactly as the device does it.

use std::fmt;

use wgpu::naga;

use super::{PreprocessedSource, ShaderError, SourceLine};
use crate::gpu::GpuCaps;

/// What a shader is checked against: the features and downlevel flags of a device, from which
/// the naga capabilities follow, and its number of bind groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderTarget {
    /// Features enabled on the device.
    pub features: wgpu::Features,
    /// Downlevel flags of the adapter.
    pub downlevel: wgpu::DownlevelFlags,
    /// `max_bind_groups` of the device: every `@group` index must be below it.
    pub max_bind_groups: u32,
}

impl ShaderTarget {
    /// The target of a real device: its enabled features and limits.
    pub fn of_device(caps: &GpuCaps) -> Self {
        Self {
            features: caps.enabled_features,
            downlevel: caps.downlevel.flags,
            max_bind_groups: caps.enabled_limits.max_bind_groups,
        }
    }

    /// The weakest device every shader must work on: a WebGPU-compliant adapter without any
    /// optional feature and with the WebGPU default of four bind groups.
    pub fn baseline() -> Self {
        Self {
            features: wgpu::Features::empty(),
            downlevel: wgpu::DownlevelFlags::compliant(),
            max_bind_groups: wgpu::Limits::default().max_bind_groups,
        }
    }

    /// Dedicated offline target for the separately embedded ray-query shaders.
    pub fn ray_query() -> Self {
        Self::baseline().with_features(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
    }

    /// The same target with `features` enabled in addition.
    #[must_use]
    pub fn with_features(mut self, features: wgpu::Features) -> Self {
        self.features |= features;
        self
    }

    /// The naga capabilities a device with this target validates shaders with.
    ///
    /// This is wgpu-core's own mapping (`features_to_naga_capabilities`, re-exported by wgpu
    /// as `wgpu::wgc`), so a shader that passes here passes the device's validation too.
    pub fn capabilities(&self) -> naga::valid::Capabilities {
        wgpu::wgc::device::features_to_naga_capabilities(self.features, self.downlevel)
    }
}

/// Where and why naga rejected a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileFailure {
    /// The program, by its library path.
    pub program: String,
    /// The library file and line of the first span naga reported, if it reported one.
    pub at: Option<SourceLine>,
    /// naga's message with its chain of causes, on one line.
    pub message: String,
    /// naga's full report over the preprocessed text, several lines with source excerpts.
    pub diagnostic: String,
}

impl fmt::Display for CompileFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.at {
            Some(at) => write!(f, "{} at {at}: {}", self.program, self.message),
            None => write!(f, "{}: {}", self.program, self.message),
        }
    }
}

/// A program that passed naga's validation for a [`ShaderTarget`].
#[derive(Debug)]
pub struct ValidatedShader {
    /// The preprocessed source the module was made from.
    pub source: PreprocessedSource,
    /// The parsed module.
    pub module: naga::Module,
    /// What the validator learned about it (uniformity, expression types).
    pub info: naga::valid::ModuleInfo,
}

/// Parses `source` with naga's WGSL front end and validates the module with every validation
/// flag and the capabilities of `target`, the way `wgpu::Device::create_shader_module` does;
/// also checks the bind group indices against the target.
///
/// # Errors
/// [`ShaderError::Parse`] and [`ShaderError::Validation`] with the location mapped back to the
/// library file and line, [`ShaderError::BindGroupOutOfRange`].
pub fn validate(
    source: PreprocessedSource,
    target: &ShaderTarget,
) -> Result<ValidatedShader, ShaderError> {
    let capabilities = target.capabilities();
    let text = source.text();
    let mut options = naga::front::wgsl::Options::new();
    options.capabilities = capabilities;
    let module = naga::front::wgsl::Frontend::new_with_options(options)
        .parse(text)
        .map_err(|error| {
            ShaderError::Parse(Box::new(CompileFailure {
                program: source.program().to_owned(),
                at: error
                    .location(text)
                    .and_then(|location| source.origin(location.line_number)),
                message: one_line(error.message()),
                diagnostic: error.emit_to_string_with_path(text, source.program()),
            }))
        })?;

    for (_, global) in module.global_variables.iter() {
        if let Some(binding) = &global.binding
            && binding.group >= target.max_bind_groups
        {
            return Err(ShaderError::BindGroupOutOfRange {
                program: source.program().to_owned(),
                variable: global.name.clone().unwrap_or_default(),
                group: binding.group,
                limit: target.max_bind_groups,
            });
        }
    }

    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), capabilities)
        .validate(&module)
        .map_err(|error| {
            ShaderError::Validation(Box::new(CompileFailure {
                program: source.program().to_owned(),
                at: error
                    .location(text)
                    .and_then(|location| source.origin(location.line_number)),
                message: one_line(&error_chain(&error)),
                diagnostic: error.emit_to_string_with_path(text, source.program()),
            }))
        })?;

    Ok(ValidatedShader {
        source,
        module,
        info,
    })
}

/// An error and all its sources, joined by `": "`.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text.push_str(": ");
        text.push_str(&next.to_string());
        cause = next.source();
    }
    text
}

/// `text` with every run of white space, line breaks included, replaced by one blank.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Exercise the same wgpu-core stage and binding validation used before
// pipeline creation, independently of any adapter or queue.
#[cfg(test)]
impl ValidatedShader {
    pub(crate) fn stage_layout(
        &self,
        vertex: Option<(&str, bool)>,
        entry: &str,
        depth: bool,
        targets: &[wgpu::TextureFormat],
    ) -> Vec<(u32, wgpu::BindGroupLayoutEntry)> {
        use wgpu::wgc::validation::{
            BindingLayoutSource, Interface, InterfaceVar, ShaderStageForValidation as Stage,
            StageIo, check_texture_format,
        };
        use wgpu::{BindingType, BufferBindingType, ShaderStages};
        let limits = wgpu::Limits::default();
        let mut layouts = BindingLayoutSource::new_derived(&limits);
        let interface = Interface::new(&self.module, &self.info, limits.clone());
        let mut sizes = Default::default();
        let mut io = StageIo::default();
        let topology = if matches!(vertex, Some(("far_face_vertex" | "far_screen", _))) {
            wgpu::PrimitiveTopology::TriangleStrip
        } else {
            wgpu::PrimitiveTopology::TriangleList
        };
        if let Some((vs, bucket)) = vertex {
            if matches!(vs, "far_face_vertex" | "vs_tree" | "vs_tree_shadow") {
                let count = if vs == "far_face_vertex" { 5 } else { 2 };
                for i in 0..count {
                    io.varyings.insert(
                        i,
                        InterfaceVar::vertex_attribute(wgpu::VertexFormat::Float32x4),
                    );
                }
            } else if bucket {
                io.varyings.insert(
                    0,
                    InterfaceVar::vertex_attribute(wgpu::VertexFormat::Uint32x2),
                );
            }
            io = interface
                .check_stage(
                    &mut layouts,
                    &mut sizes,
                    vs,
                    Stage::Vertex {
                        topology,
                        compare_function: None,
                    },
                    io,
                    Some(topology),
                )
                .unwrap_or_else(|e| panic!("{vs}: {e}"));
        }
        let kind = if vertex.is_some() {
            Stage::Fragment {
                dual_source_blending: false,
                has_depth_attachment: depth,
            }
        } else {
            Stage::Compute
        };
        let outputs = interface
            .check_stage(
                &mut layouts,
                &mut sizes,
                entry,
                kind,
                io,
                vertex.map(|_| topology),
            )
            .unwrap_or_else(|e| panic!("{entry}: {e}"));
        assert_eq!(outputs.varyings.len(), targets.len(), "{entry}");
        for (i, &format) in targets.iter().enumerate() {
            check_texture_format(format, &outputs.varyings[&(i as u32)].ty)
                .unwrap_or_else(|_| panic!("{entry}: incompatible output {i} for {format:?}"));
        }
        let BindingLayoutSource::Derived(groups) = layouts else {
            unreachable!()
        };
        let mut entries = Vec::new();
        for (i, g) in groups.iter().enumerate() {
            entries.extend(g.values().map(|e| (i as u32, *e)));
        }
        // Per-stage resource ceilings are checked separately when the device
        // builds the actual layout. Include all groups in each stage count.
        for stage in [
            ShaderStages::VERTEX,
            ShaderStages::FRAGMENT,
            ShaderStages::COMPUTE,
        ] {
            let (mut textures, mut images, mut samplers, mut uniforms, mut storage) =
                (0, 0, 0, 0, 0);
            for (_, b) in &entries {
                if !b.visibility.contains(stage) {
                    continue;
                }
                assert!(b.count.is_none(), "{entry}: unexpected binding array");
                match b.ty {
                    BindingType::Texture { .. } => textures += 1,
                    BindingType::StorageTexture { .. } => images += 1,
                    BindingType::Sampler(_) => samplers += 1,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        ..
                    } => uniforms += 1,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { .. },
                        ..
                    } => storage += 1,
                    BindingType::AccelerationStructure { .. } => (),
                    _ => panic!("{entry}: unexpected binding type"),
                }
            }
            assert!(
                textures <= limits.max_sampled_textures_per_shader_stage,
                "{entry}"
            );
            assert!(
                images <= limits.max_storage_textures_per_shader_stage,
                "{entry}"
            );
            assert!(samplers <= limits.max_samplers_per_shader_stage, "{entry}");
            assert!(
                uniforms <= limits.max_uniform_buffers_per_shader_stage,
                "{entry}"
            );
            assert!(
                storage <= limits.max_storage_buffers_per_shader_stage,
                "{entry}"
            );
        }
        entries
    }
}

#[cfg(test)]
mod e5_interfaces {
    use super::*;
    use crate::shader::ShaderLibrary;
    use crate::voxel::{
        GpuFrame, HDR_FORMAT, MATERIAL_FORMAT, light_frame::LightFrame, shadow::SHADOW_FRAME_BYTES,
    };
    use wgpu::{BindingType, TextureFormat};

    fn shader(path: &str) -> ValidatedShader {
        ShaderLibrary::builtin()
            .validate(path, &ShaderTarget::baseline())
            .unwrap()
    }

    fn binding(
        layout: &[(u32, wgpu::BindGroupLayoutEntry)],
        group: u32,
        slot: u32,
    ) -> wgpu::BindGroupLayoutEntry {
        layout
            .iter()
            .find(|(g, e)| *g == group && e.binding == slot)
            .unwrap_or_else(|| panic!("missing group {group} binding {slot}"))
            .1
    }

    fn uniform(layout: &[(u32, wgpu::BindGroupLayoutEntry)], group: u32, slot: u32, bytes: u64) {
        let b = binding(layout, group, slot);
        let BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            min_binding_size: Some(size),
            ..
        } = b.ty
        else {
            panic!("expected a uniform")
        };
        assert_eq!(size.get(), bytes, "group {group} binding {slot}");
    }

    #[test]
    fn e5_light_frame_gates_are_uniform() {
        let program = shader("voxel/lighting_e5.wgsl");
        let functions = &program.module.functions;
        for (gate, caller) in [
            ("e5_hard_world", "shade_e5"),
            ("e5_crater_world", "shade_voxel"),
            ("e5_sun_frame", "shade_voxel"),
        ] {
            let (handle, function) = functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(gate))
                .unwrap_or_else(|| panic!("missing {gate}"));
            // Naga propagates non-uniformity through loads and calls. In
            // particular, a private receiver field is not a frame constant.
            assert!(function.arguments.is_empty(), "{gate}");
            let (parent, body) = functions
                .iter()
                .find(|(_, f)| f.name.as_deref() == Some(caller))
                .unwrap();
            let mut used = false;
            for (expr, value) in body.expressions.iter() {
                if matches!(value, naga::Expression::CallResult(h) if *h == handle) {
                    used = true;
                    assert_eq!(
                        program.info[parent][expr].uniformity.non_uniform_result, None,
                        "{gate} depends on the fragment"
                    );
                }
            }
            assert!(used, "{caller} must use {gate}");
        }
    }

    #[test]
    fn e5_driver_lighting_and_inspection_keep_distinct_group_two_inputs() {
        let program = shader("voxel/lighting_e5.wgsl");
        for (fs, target, tile) in [
            ("fs_e5", HDR_FORMAT, None),
            ("fs_e5_eclipse", HDR_FORMAT, Some(0)),
            ("fs_e5_inspect", TextureFormat::Rgba32Uint, Some(1)),
        ] {
            let inspection = fs == "fs_e5_inspect";
            let layout =
                program.stage_layout(Some(("vs_universe", false)), fs, !inspection, &[target]);
            uniform(&layout, 3, 0, size_of::<LightFrame>() as u64);
            uniform(&layout, 3, 5, SHADOW_FRAME_BYTES);
            uniform(&layout, 3, 10, crate::voxel::clipmap::CLIPMAP_FRAME_BYTES);
            let mut textures = 0;
            let mut group_two = Vec::new();
            for (g, e) in layout {
                if e.visibility.contains(wgpu::ShaderStages::VERTEX) {
                    assert_eq!((g, e.binding), (0, 5));
                }
                if g == 2 {
                    group_two.push(e.binding);
                }
                if inspection {
                    assert_ne!(g, 1);
                }
                if matches!(e.ty, BindingType::Texture { .. }) {
                    textures += 1;
                }
            }
            assert_eq!(group_two, tile.into_iter().collect::<Vec<_>>(), "{fs}");
            assert!(textures <= 16);
        }
    }

    #[test]
    fn e5_tree_mesh_and_core_casters_agree_on_instance_stride_and_wind() {
        let surface = shader("voxel/trees.wgsl").stage_layout(
            Some(("vs_tree", false)),
            "fs_tree",
            true,
            &[
                crate::voxel::ALBEDO_FORMAT,
                crate::voxel::NORMAL_FORMAT,
                MATERIAL_FORMAT,
                TextureFormat::Rg16Float,
            ],
        );
        let shadow = shader("voxel/tree_shadow.wgsl").stage_layout(
            Some(("vs_tree_shadow", false)),
            "fs_tree_shadow",
            true,
            &[TextureFormat::R8Unorm],
        );
        uniform(&shadow, 2, 2, SHADOW_FRAME_BYTES);
        for layout in [&surface, &shadow] {
            uniform(layout, 2, 1, 16);
            let list = binding(layout, 2, 0);
            assert_eq!(list.visibility, wgpu::ShaderStages::VERTEX);
            let BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                min_binding_size: Some(size),
                ..
            } = list.ty
            else {
                panic!("expected read-only tree instances")
            };
            assert_eq!(size.get(), size_of::<crate::voxel::TreeInstance>() as u64);
        }
    }

    #[test]
    fn e5_driver_shadow_and_taa_match_vertex_attributes_and_colour_formats() {
        let map = shader("voxel/shadow.wgsl").stage_layout(
            Some(("vs_shadow", true)),
            "fs_shadow",
            true,
            &[TextureFormat::R8Unorm],
        );
        uniform(&map, 2, 0, SHADOW_FRAME_BYTES);
        assert_eq!(binding(&map, 0, 4).visibility, wgpu::ShaderStages::FRAGMENT);
        let taa = shader("voxel/taa_e5.wgsl");
        for scaled in [false, true] {
            let outputs = [HDR_FORMAT, MATERIAL_FORMAT];
            let entry = if scaled { "fs_taa_scaled" } else { "fs_taa_e5" };
            let layout = taa.stage_layout(
                Some(("vs_fullscreen", false)),
                entry,
                scaled,
                &outputs[..1 + usize::from(scaled)],
            );
            uniform(&layout, 0, 0, size_of::<GpuFrame>() as u64);
            uniform(&layout, 0, 1, 160);
            assert_eq!(layout.len(), 9);
            assert!(matches!(
                binding(&layout, 0, 4).ty,
                BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    ..
                }
            ));
        }
    }

    #[test]
    fn e5_driver_compute_kernels_fit_uniform_sizes_and_storage_limits() {
        let frame = size_of::<GpuFrame>() as u64;
        let light = size_of::<LightFrame>() as u64;
        for (path, entry, uniforms) in [
            (
                "voxel/gtao.wgsl",
                "cs_gtao",
                &[(0, frame), (1, light), (2, 160)][..],
            ),
            (
                "voxel/contact.wgsl",
                "cs_contact",
                &[(0, frame), (1, light), (6, SHADOW_FRAME_BYTES)],
            ),
            (
                "voxel/shadow_cull.wgsl",
                "cs_shadow_cull",
                &[(0, frame), (3, SHADOW_FRAME_BYTES)],
            ),
            (
                "atmosphere/froxel.wgsl",
                "cs_froxel",
                &[(0, frame), (1, light), (12, SHADOW_FRAME_BYTES)],
            ),
            (
                "atmosphere/aerial.wgsl",
                "cs_aerial",
                &[(0, frame), (1, light)],
            ),
            ("atmosphere/sky.wgsl", "cs_moon", &[]),
            ("atmosphere/sky.wgsl", "cs_sky", &[]),
            ("atmosphere/sky.wgsl", "cs_tables", &[]),
            ("post/bloom.wgsl", "cs_bloom", &[]),
            ("post/exposure.wgsl", "cs_exposure", &[(3, 80)]),
            ("post/soft.wgsl", "cs_soft", &[(0, light)]),
        ] {
            let layout = shader(path).stage_layout(None, entry, false, &[]);
            assert!(!layout.is_empty());
            for &(index, bytes) in uniforms {
                uniform(&layout, 0, index, bytes);
            }
        }
        let clip = shader("voxel/clipmap.wgsl");
        let mut buffers = std::collections::BTreeSet::new();
        for entry in [
            "cs_mark",
            "cs_clear",
            "cs_voxelize",
            "cs_ping",
            "cs_pong",
            "cs_publish",
        ] {
            for (group, b) in clip.stage_layout(None, entry, false, &[]) {
                assert_eq!(group, 0);
                if matches!(
                    b.ty,
                    BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { .. },
                        ..
                    }
                ) {
                    buffers.insert(b.binding);
                }
            }
        }
        assert_eq!(
            buffers.into_iter().collect::<Vec<_>>(),
            [3, 4, 6, 7, 8, 9, 10, 12]
        );
    }
}
