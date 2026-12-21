//! The voxel renderer: the frame from uploads and culling to the output (contract §5.3, §7),
//! over what [`pipelines`](super::pipelines) creates at start-up.

use std::time::Instant;

use cp_core::det;
use cp_core::frames::RelativeTransform;
use thiserror::Error;

use super::camera::{Camera, FrameCamera, Lighting, cloud_anchor};
use super::cull::{CullParams, DrawList};
use super::depth::{DepthImage, PendingDepth, encode_depth_copy, read_rows};
use super::ground::{FaceGroundMaps, GroundMap, GroundTexture};
use super::hiz::{HiZ, HiZLayouts};
#[cfg(test)]
use super::layout::COUNTER_WORDS;
use super::layout::{
    COUNTER_LATE_DRAWS, CULL_WORKGROUP, DRAW_CLASSES, EDGE_OVERLAP_PX, GpuDrawItem, GpuFrame,
    GpuObject, MAX_ITEM_DRAWS, QUAD_BYTES, SEGMENTS,
};
use super::light_frame::LightFrame;
use super::memory::{MemoryReport, texture_bytes};
use super::pipelines::plants::{PlantInstance, PlantRect, Plants};
use super::pipelines::trees::{TREE_PIPELINES, TreeBatch, TreeMesh, Trees};
use super::pipelines::{E5GraphOptions, graph_desc_e5};
use super::pipelines::{
    FrameBuffers, GraphIds, Layouts, Modules, PIPELINE_COUNT, Pipelines, ScratchLayout,
    ScreenUniforms, TransientBindings, bind_group, create_buffers, create_pipelines, graph_desc,
    transient_bindings,
};
use super::scene::{SceneLimits, VoxelError, VoxelScene, pool_quads_for_bytes};
use super::stats::{CountersReadback, FrameStats, VisibleCounts};
use super::taa::{CUT_DISTANCE, GpuTaa, GpuTaaFrame, History, is_cut, jitter_ndc};
use crate::bodies::{MAX_LIGHT_SLOTS, MAX_OCCLUDERS, UniverseData};
use crate::debug_view::{DebugView, DebugViewSet, DebugViewState};
use crate::error::RenderError;
use crate::extension::{ExtrasContext, FrameExtras};
use crate::frame_graph::{FrameGraph, FrameTimings};
use crate::frame_graph::{FrameGraphDesc, FrameGraphError, PassId, TransientId};
use crate::gpu::{DrawPath, GpuCaps, GpuContext, QualityTier};
use crate::material::MaterialTable;
use crate::overlay::{Overlay, OverlayRenderer};
use crate::scope::capture;
use crate::settings::RenderSettings;
use crate::shader::ShaderLibrary;
use crate::texture::{TextureArray, TextureArrayKind};

#[cfg(test)]
#[path = "hook_tests.rs"]
mod hook_tests;

#[cfg(test)]
#[path = "universe_tests.rs"]
mod universe_tests;

struct LightLayout {
    illumination: IlluminationIds,
    desc: FrameGraphDesc,
    ids: GraphIds,
    soft: PassId,
    post: TransientId,
    output: Option<OutputIds>,
    bloom: Option<(PassId, TransientId)>,
}

#[derive(Clone, Copy, Debug)]
struct IlluminationIds {
    rt: Option<[PassId; 3]>,
    #[cfg(feature = "ray-query")]
    rt_views: Option<[TransientId; 2]>,
    bins: PassId,
    exposure: Option<PassId>,
    shadows: Option<(PassId, PassId)>,
    contact: Option<(PassId, TransientId)>,
    gtao: Option<(PassId, TransientId)>,
    soft_half: Option<(PassId, TransientId)>,
    clipmap: Option<PassId>,
    atmosphere: PassId,
    limb: PassId,
    sky: TransientId,
    scatter: TransientId,
    transmission: TransientId,
}

#[derive(Clone, Copy, Debug)]
struct OutputIds {
    material: TransientId,
    depth: TransientId,
    receiver: TransientId,
    hdr: TransientId,
}

impl LightLayout {
    #[cfg(test)]
    fn new(settings: RenderSettings, live: bool) -> Result<Self, FrameGraphError> {
        Self::with_rays(settings, live, None, false, false)
    }
    fn with_rays(
        settings: RenderSettings,
        live: bool,
        rt_scale: Option<f32>,
        plants: bool,
        soft_half: bool,
    ) -> Result<Self, FrameGraphError> {
        let invalid = |reason| FrameGraphError::InvalidSettings { reason };
        if settings.tier.is_none() {
            return Err(invalid("E5 requires an explicit tier"));
        }
        let (desc, ids) = graph_desc_e5(E5GraphOptions {
            rt_scale,
            plants,
            soft_half,
            dynamic_map: true,
            exposure: live,
            // The aerial path shares its pair of outputs with the high-altitude march.
            limb_visible: true,
            ..settings.into()
        })?;
        let soft = PassId(
            desc.passes()
                .iter()
                .position(|p| p.name == "soft")
                .ok_or_else(|| invalid("missing soft pass"))?,
        );
        let post = TransientId(
            desc.transients()
                .iter()
                .position(|t| t.name == "post")
                .ok_or_else(|| invalid("missing post target"))?,
        );
        let target = |name| {
            desc.transients()
                .iter()
                .position(|t| t.name == name)
                .map(TransientId)
                .ok_or_else(|| invalid("missing output-sized E5 target"))
        };
        let (p, q) = settings.scale_ratio().map_err(invalid)?;
        let output = if p != q {
            Some(OutputIds {
                material: target("output_material")?,
                depth: target("output_depth")?,
                receiver: target("receiver_depth")?,
                hdr: target("far_hdr")?,
            })
        } else {
            None
        };
        let bloom = if settings.bloom {
            let pass = desc
                .passes()
                .iter()
                .position(|p| p.name == "bloom")
                .ok_or_else(|| invalid("missing bloom pass"))?;
            Some((PassId(pass), target("bloom")?))
        } else {
            None
        };
        let pass = |name| {
            desc.passes()
                .iter()
                .position(|p| p.name == name)
                .map(PassId)
                .ok_or_else(|| invalid("missing E5 lighting pass"))
        };
        let illumination = IlluminationIds {
            rt: if rt_scale.is_some() {
                Some([pass("rt_build")?, pass("rt_shadows")?, pass("rt_diffuse")?])
            } else {
                None
            },
            #[cfg(feature = "ray-query")]
            rt_views: if rt_scale.is_some() {
                Some([target("rt_shadows")?, target("rt_diffuse")?])
            } else {
                None
            },
            bins: pass("sky_bins")?,
            soft_half: if soft_half && live && rt_scale.is_none() {
                Some((pass("soft_half")?, target("diffuse_atlas")?))
            } else {
                None
            },
            clipmap: (settings.clipmap_levels > 0)
                .then(|| pass("clipmap"))
                .transpose()?,
            gtao: if rt_scale.is_none() && settings.gtao_directions > 0 {
                Some((pass("gtao")?, target("gtao")?))
            } else {
                None
            },
            exposure: live.then(|| pass("exposure")).transpose()?,
            shadows: if rt_scale.is_none() && settings.cascades > 0 {
                Some((pass("shadow_cull")?, pass("shadow_maps")?))
            } else {
                None
            },
            contact: if rt_scale.is_none() && settings.contact_steps > 0 {
                Some((pass("contact")?, target("contact")?))
            } else {
                None
            },
            atmosphere: pass("atmosphere")?,
            limb: pass("limb")?,
            sky: target("sky_view")?,
            scatter: target("limb")?,
            transmission: target("limb_transmission")?,
        };
        Ok(Self {
            desc,
            ids,
            soft,
            post,
            output,
            bloom,
            illumination,
        })
    }
}

/// Whether two settings differ only in what the governor moves while a session runs.
/// None of it shapes a history: the TAA history has the output size, the froxels and
/// the clipmap their own grids.
fn only_governed(old: RenderSettings, new: RenderSettings) -> bool {
    old == RenderSettings {
        render_scale: old.render_scale,
        dynamic_resolution: old.dynamic_resolution,
        shadow_range_m: old.shadow_range_m,
        far_cascade_period: old.far_cascade_period,
        ..new
    }
}

/// RT shares the receiver layout, but only needs the shadow pass's dummy bindings.
fn raster_shadows(settings: RenderSettings, ray_queries: bool) -> RenderSettings {
    if ray_queries {
        RenderSettings {
            cascades: 0,
            shadow_size: 0,
            ..settings
        }
    } else {
        settings
    }
}

// The query mode is fixed at device creation. Construct one set of programs
// at startup, even if the player subsequently changes the quality tier.
fn occlusion_passes<M, S>(
    queries: bool,
    raster: impl FnOnce() -> Result<(M, S), RenderError>,
    placeholder: impl FnOnce() -> Result<S, RenderError>,
) -> Result<(Option<M>, S), RenderError> {
    if queries {
        return Ok((None, placeholder()?));
    }
    let (masks, shadows) = raster()?;
    Ok((Some(masks), shadows))
}

fn lighting_pipeline_count(raster: bool) -> usize {
    if raster {
        E5_PIPELINES
    } else {
        E5_PIPELINES - super::shadow::SHADOW_PIPELINES - super::gtao::GTAO_PIPELINES
    }
}

// The TAA probe reads the depth emitted by that resolve. Only the sky probe
// follows the subsequent hand-over to far terrain and its receiver depth.
fn output_pair<'a, T>(
    native: &'a [T],
    scaled: Option<&'a [T; 4]>,
    history: &'a T,
    receiver: Option<&'a T>,
) -> Option<(&'a T, &'a T)> {
    Some(match (scaled, receiver) {
        (Some([_, _, _, hdr]), Some(depth)) => (hdr, depth),
        (Some([_, depth, _, _]), None) => (history, depth),
        (None, Some(depth)) => (native.get(5)?, depth),
        (None, None) => (history, native.get(3)?),
    })
}

fn composite_scene<'a, T, B>(
    scene: &'a T,
    post: Option<&'a (T, B)>,
    used_post: bool,
) -> Option<&'a T> {
    if used_post {
        post.map(|(view, _)| view)
    } else {
        Some(scene)
    }
}

// Frozen replays can also have automatic exposure. Only the live E5
// pack enables painted ground. Keep the positive airless flag intact.
fn ground_light_tag(painted: bool, airless_eye: bool) -> f32 {
    match (painted, airless_eye) {
        (_, true) => 1.,
        (true, false) => -1.,
        (false, false) => 0.,
    }
}

#[cfg(test)]
mod e5_tests {
    use super::*;
    use crate::settings::{RenderSettings, Tier};

    #[test]
    fn painted_light_is_distinct_from_replays_and_airless_grading() {
        assert_eq!(ground_light_tag(false, false).to_bits(), 0);
        assert_eq!(ground_light_tag(true, false), -1.);
        assert_eq!(ground_light_tag(true, true), 1.);
        assert_eq!(ground_light_tag(false, true), 1.);
    }

    #[test]
    fn foreground_follows_the_resolve_even_at_rounded_native_size() {
        let size = (1920, 1080);
        for (render_scale, scaled) in [(0.9999, true), (0.99999, false), (1., false)] {
            let settings = RenderSettings {
                tier: Some(Tier::High),
                render_scale,
                ..Default::default()
            };
            let layout = LightLayout::new(settings, false).unwrap();
            let light = LightFrame::new(settings, size, 0, None).unwrap();
            assert_eq!(light.sizes, [size.0, size.1, size.0, size.1]);
            assert_eq!(layout.output.is_some(), scaled);
            assert_eq!(light.ranges[2] != 1., scaled);
        }
        let lighting = include_str!("../shader/wgsl/voxel/lighting_e5.wgsl");
        let (_, probe) = lighting.split_once("fn fs_e5_inspect(").unwrap();
        assert!(probe.contains("if light_frame.ranges.z != 1.0 {"));
    }

    #[test]
    fn e5_output_pair_keeps_taa_and_its_depth_in_output_pixels() {
        let native = [0u8; 8];
        let scaled = [0u8; 4];
        for (views, expected) in [(None, &native[3]), (Some(&scaled), &scaled[1])] {
            for history in &[0u8; 2] {
                let (color, depth) = output_pair(&native, views, history, None).unwrap();
                assert!(std::ptr::eq(color, history));
                assert!(std::ptr::eq(depth, expected));
            }
        }
    }

    #[test]
    fn e5_output_pair_matches_the_exact_terrain_and_receiver_passed_to_sky() {
        let native = [0u8; 8];
        let scaled = [0u8; 4];
        let history = 0u8;
        let coverage = 0u8;
        for (views, expected, receiver) in [
            (None, &native[5], &coverage),
            (Some(&scaled), &scaled[3], &scaled[2]),
        ] {
            let (color, depth) = output_pair(&native, views, &history, Some(receiver)).unwrap();
            assert!(std::ptr::eq(depth, receiver));
            assert!(std::ptr::eq(color, expected));
        }
    }

    #[test]
    fn e5_composite_scene_only_uses_the_soft_target_of_the_submitted_frame() {
        let cached = Some(&(2u8, ()));
        assert_eq!(composite_scene(&1, cached, true), Some(&2));
        assert_eq!(composite_scene(&1, cached, false), Some(&1));
        assert_eq!(composite_scene::<_, ()>(&1, None, false), Some(&1));
        assert_eq!(composite_scene::<_, ()>(&1, None, true), None);
    }

    #[test]
    fn e5_rt_placeholder_never_builds_raster_programs_for_a_query_device() {
        let compile = |queries| {
            occlusion_passes(
                queries,
                || Ok(("contact and GTAO", "raster arrays")),
                || Ok("shadow bindings only"),
            )
            .unwrap()
        };
        assert_eq!(compile(false), (Some("contact and GTAO"), "raster arrays"));
        assert_eq!(compile(true), (None, "shadow bindings only"));
        let failed = occlusion_passes::<(), ()>(
            true,
            || panic!("query devices must not fall through to raster"),
            || {
                Err(VoxelError::InvalidConfig {
                    reason: "allocation failed",
                }
                .into())
            },
        );
        assert!(failed.is_err());
    }

    #[test]
    fn e5_rt_placeholder_frees_four_pipeline_slots_including_both_maps() {
        let raster = lighting_pipeline_count(true);
        let queries = lighting_pipeline_count(false);
        assert_eq!(raster, E5_PIPELINES);
        assert_eq!(raster - queries, 4);
        let extras = 7 + 1 + 2; // sky, overlay, catalogue bins
        let far = 2;
        assert_eq!(PIPELINE_COUNT + raster + far + extras, 63);
        // A mixed renderer retains all four E4 variants for the baseline capture.
        let e5_only = PIPELINE_COUNT - 4;
        assert_eq!(e5_only + raster + far + extras, 59);
        assert_eq!(e5_only + raster + far + extras + 1, 60); // live meadow
        assert_eq!(e5_only + raster + far + extras + 2, 61); // meadow and diffuse prepass
        assert_eq!(e5_only + raster + far + extras + 2 + TREE_PIPELINES, 63);
        #[cfg(feature = "ray-query")]
        assert_eq!(
            e5_only + queries + far + extras + crate::ray_query::NativeQueries::PIPELINE_COUNT,
            58
        );
        #[cfg(feature = "ray-query")]
        assert_eq!(
            PIPELINE_COUNT
                + queries
                + far
                + extras
                + crate::ray_query::NativeQueries::PIPELINE_COUNT,
            62
        );
    }

    #[test]
    fn e5_ray_queries_release_the_raster_cascades_and_keep_the_user_preset() {
        let preset = RenderSettings {
            tier: Some(Tier::Maximum),
            cascades: 5,
            shadow_size: 4096,
            shadow_range_m: 768.,
            far_cascade_period: 2,
            ..Default::default()
        };
        assert_eq!(raster_shadows(preset, false), preset);
        let off = raster_shadows(preset, true);
        let full = preset.fixed_bytes().unwrap();
        let idle = off.fixed_bytes().unwrap();
        assert_eq!(full.depth + full.foliage, 400 * 1024 * 1024);
        assert_eq!(idle.depth + idle.foliage, 0);
        assert_eq!(
            off,
            RenderSettings {
                cascades: 0,
                shadow_size: 0,
                ..preset
            }
        );
        off.validate().unwrap();
    }

    #[test]
    fn e5_ray_layout_never_dispatches_the_raster_shadow_or_gtao_pass() {
        let settings = RenderSettings {
            tier: Some(Tier::High),
            cascades: 3,
            shadow_size: 2048,
            shadow_range_m: 384.,
            far_cascade_period: 2,
            gtao_directions: 4,
            contact_range_m: 50.,
            contact_steps: 16,
            clipmap_levels: 4,
            clipmap_size: 128,
            ..Default::default()
        };
        let layout = LightLayout::with_rays(settings, true, Some(0.5), false, true).unwrap();
        assert!(layout.illumination.soft_half.is_none());
        let ids = layout.illumination;
        assert!(ids.shadows.is_none() && ids.contact.is_none() && ids.gtao.is_none());
        assert!(ids.clipmap.is_some());
        let [build, sun, diffuse] = ids.rt.unwrap();
        assert!(build < sun && sun < diffuse && diffuse < ids.atmosphere);
        assert!(LightLayout::with_rays(settings, true, Some(0.), false, false).is_err());
    }

    #[test]
    fn e5_memory_accounts_for_the_clipmap_separately_and_never_charges_e4() {
        let mut report = super::MemoryReport {
            pool: 1,
            targets: 30,
            ..Default::default()
        }
        .summed();
        super::E5Memory::default().add_to(&mut report);
        assert_eq!(report.total, 31);
        let extra = super::E5Memory {
            targets: 9,
            clipmap: 7,
            buffers: 4,
            staging: 2,
        };
        extra.add_to(&mut report);
        assert_eq!(
            (
                report.targets,
                report.textures,
                report.objects,
                report.staging
            ),
            (39, 7, 4, 2)
        );
        assert_eq!(report.total, 53);
        assert_eq!(super::E5_PIPELINES, 24);
    }

    #[test]
    fn diffuse_prepass_uses_only_the_two_bound_groups_and_one_storage_output() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "voxel/lighting_e5.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let layout = shader.stage_layout(None, "cs_soft_half", false, &[]);
        let mut writes = 0;
        for (group, entry) in layout {
            assert!(matches!(group, 0 | 3));
            assert_eq!(entry.visibility, wgpu::ShaderStages::COMPUTE);
            if let wgpu::BindingType::StorageTexture { access, format, .. } = entry.ty {
                assert_eq!((group, entry.binding), (3, 15));
                assert_eq!(access, wgpu::StorageTextureAccess::WriteOnly);
                assert_eq!(format, crate::voxel::HDR_FORMAT);
                writes += 1;
            }
        }
        assert_eq!(writes, 1);
    }

    #[test]
    fn e5_lighting_reads_the_new_group_only_on_the_e5_entries() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "voxel/lighting_e5.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        for (entry, active) in [
            ("fs_universe", false),
            ("fs_eclipse", false),
            ("fs_e5", true),
            ("fs_e5_eclipse", true),
        ] {
            let i = shader
                .module
                .entry_points
                .iter()
                .position(|p| p.name == entry)
                .unwrap();
            let info = shader.info.get_entry_point(i);
            let used: std::collections::BTreeSet<_> = shader
                .module
                .global_variables
                .iter()
                .filter(|(h, _)| !info[*h].is_empty())
                .filter_map(|(_, v)| v.binding.as_ref())
                .filter(|b| b.group == 3)
                .map(|b| b.binding)
                .collect();
            if active {
                for id in 0..13 {
                    assert!(used.contains(&id), "missing E5 binding {id} on {entry}");
                }
            } else {
                assert!(used.is_empty());
            }
        }
    }

    #[test]
    fn e5_layout_is_opt_in_and_resolves_post_ids_from_the_validated_graph() {
        let settings = RenderSettings {
            tier: Some(Tier::Low),
            ..Default::default()
        };
        assert!(LightLayout::new(RenderSettings::default(), false).is_err());
        let layout = LightLayout::new(settings, true).unwrap();
        let desc = &layout.desc;
        assert_eq!(desc.passes()[layout.soft.index()].name, "soft");
        assert_eq!(desc.transients()[layout.post.index()].name, "post");
        assert!(
            desc.passes()[layout.ids.composite.index()]
                .reads
                .contains(&layout.post)
        );
        assert!(layout.ids.taa < layout.soft && layout.soft < layout.ids.composite);
        assert!(desc.passes().iter().any(|p| p.name == "exposure"));
        let controlled = LightLayout::new(settings, false).unwrap();
        assert!(
            !controlled
                .desc
                .passes()
                .iter()
                .any(|p| p.name == "exposure")
        );
    }
}

/// How the voxel quads are submitted. All three use the same shaders and produce the same
/// image (contract §9, E2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DrawMode {
    /// GPU culling and compaction, one `multi_draw_indexed_indirect_count` per draw class.
    A,
    /// CPU culling into a compact indirect buffer, one `multi_draw_indexed_indirect` per draw
    /// class.
    B,
    /// CPU culling, one `draw_indexed` per visible bucket (debugging, and devices whose
    /// indirect draws cannot carry a bucket index).
    Direct,
}

impl DrawMode {
    /// Every mode.
    pub const ALL: [Self; 3] = [Self::A, Self::B, Self::Direct];

    /// The number the shaders see (`frame.mode.y`): 0, 1, 2.
    #[must_use]
    pub const fn shader_value(self) -> u32 {
        match self {
            Self::A => 0,
            Self::B => 1,
            Self::Direct => 2,
        }
    }

    /// Stable name: `a`, `b`, `direct`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
            Self::Direct => "direct",
        }
    }

    /// The mode named `id`.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.id() == id)
    }

    /// The default mode of a device: its draw path, path B falling back to direct draws when
    /// indirect draws cannot carry a bucket index.
    #[must_use]
    pub fn for_device(caps: &GpuCaps) -> Self {
        match caps.derived.draw_path {
            DrawPath::A => Self::A,
            DrawPath::B if caps.derived.can_indirect_first_instance => Self::B,
            DrawPath::B => Self::Direct,
        }
    }

    /// Whether the device can draw with this mode.
    #[must_use]
    pub fn is_supported(self, caps: &GpuCaps) -> bool {
        match self {
            Self::A => caps.derived.draw_path == DrawPath::A,
            Self::B => caps.derived.can_indirect_first_instance,
            Self::Direct => true,
        }
    }
}

/// A draw mode was asked for that the device cannot use.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
#[error("draw mode {} is not supported on this device", mode.id())]
pub struct UnsupportedDrawMode {
    /// The mode asked for.
    pub mode: DrawMode,
}

/// Sizes and formats of a renderer, fixed at creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoxelRendererConfig {
    /// Format of the output (window surface or headless target).
    pub target_format: wgpu::TextureFormat,
    /// Bytes of the quad pool; rounded down to whole units of 256 quads (2 KiB). At most the
    /// device's storage binding limit.
    pub pool_bytes: u64,
    /// Draw items (chunk layers) at once.
    pub max_draw_items: u32,
    /// Objects (grids) at once.
    pub max_objects: u32,
    /// Bytes of quads copied into the pool per frame (at least one mesh per frame).
    pub upload_budget_bytes: u64,
    /// Anisotropic filtering of block textures, `1..=16`.
    pub anisotropy: u16,
    /// Temporal anti-aliasing (contract §7): every frame is jittered by a fraction of a pixel
    /// and accumulated with the reprojected history of the earlier ones. Off, every frame is
    /// rendered on its own, unjittered (exact images for tests).
    pub temporal_aa: bool,
}

impl VoxelRendererConfig {
    /// The pool of the high tier: 128 MiB, 16.7 million quads (contract §5.3, §7).
    pub const DEFAULT_POOL_BYTES: u64 = 128 << 20;
    /// Draw items of every tier.
    pub const DEFAULT_MAX_DRAW_ITEMS: u32 = 32_768;
    /// Objects of every tier.
    pub const DEFAULT_MAX_OBJECTS: u32 = 256;
    /// Upload budget of every tier: 4 MiB per frame.
    pub const DEFAULT_UPLOAD_BUDGET: u64 = 4 << 20;

    /// The configuration of a quality tier: pool 128 / 96 / 32 MiB and anisotropy 16 / 8 / 1
    /// for high / medium / low; temporal anti-aliasing on every tier.
    #[must_use]
    pub fn for_tier(tier: QualityTier, target_format: wgpu::TextureFormat) -> Self {
        let (pool_bytes, anisotropy) = match tier {
            QualityTier::High => (Self::DEFAULT_POOL_BYTES, 16),
            QualityTier::Medium => (96 << 20, 8),
            QualityTier::Low => (32 << 20, 1),
        };
        Self {
            target_format,
            pool_bytes,
            max_draw_items: Self::DEFAULT_MAX_DRAW_ITEMS,
            max_objects: Self::DEFAULT_MAX_OBJECTS,
            upload_budget_bytes: Self::DEFAULT_UPLOAD_BUDGET,
            anisotropy,
            temporal_aa: true,
        }
    }
}

/// What one frame shows and where it goes.
#[derive(Clone, Copy, Debug)]
pub struct FrameInput<'a> {
    /// The camera.
    pub camera: &'a Camera,
    /// Sun, sky and fog.
    pub lighting: &'a Lighting,
    /// The output view; its format must be the configured target format.
    pub target: &'a wgpu::TextureView,
    /// Size of the output in pixels.
    pub target_size: (u32, u32),
    /// Text and rectangles drawn last, if any.
    pub overlay: Option<&'a Overlay>,
}

// Receiver variants (4), resolve (2), atmosphere including the moon (5), post and meter (3).
const E5_PIPELINES: usize = 4
    + 2
    + 5
    + 3
    + super::shadow::SHADOW_PIPELINES
    + super::gtao::GTAO_PIPELINES
    + super::clipmap::CLIPMAP_PIPELINES;

#[derive(Debug, Default)]
struct E5Memory {
    targets: u64,
    clipmap: u64,
    buffers: u64,
    staging: u64,
}

impl E5Memory {
    fn add_to(&self, report: &mut MemoryReport) {
        report.targets += self.targets;
        report.textures += self.clipmap;
        report.objects += self.buffers;
        report.staging += self.staging;
        *report = report.summed();
    }
}

#[derive(Debug)]
struct RasterMasks {
    contact: super::shadow::ContactPass,
    gtao: super::gtao::GtaoPass,
}

#[derive(Debug)]
struct LightState {
    settings: RenderSettings,
    live: bool,
    local_rod_weight: f32,
    airless_eye: bool,
    uniform: wgpu::Buffer,
    soft: PassId,
    post: TransientId,
    post_group: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    // Diagnostic frames skip the soft pass while its bind group remains cached.
    used_post: bool,
    process: crate::post::SoftPass,
    glow: crate::post::BloomPass,
    output: Option<OutputIds>,
    // The existing graph views in OutputIds order, moved here on a successful submit.
    submitted_scaled: Option<[wgpu::TextureView; 4]>,
    bloom: Option<(PassId, TransientId)>,
    resolve: super::pipelines::resolve::Resolve,
    groups: Option<[wgpu::BindGroup; 2]>,
    output_frame: Option<wgpu::Buffer>,
    illumination: IlluminationIds,
    shading: super::pipelines::lighting::Shading,
    masks: Option<RasterMasks>,
    clipmap: super::clipmap::Clipmap,
    shadows: super::shadow::ShadowMaps,
    atmosphere: crate::atmosphere::AtmospherePass,
    meter: crate::post::exposure::ExposurePass,
    exposure_input: Option<crate::post::exposure::ExposureInput>,
    reset: bool,
    debug: Option<crate::debug_view::E5DebugView>,
}

/// One isolated control for the fixed-camera measurement. The shader values are pipeline
/// constants so normal draws do not read a diagnostic flag per pixel.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WallProbe {
    #[default]
    None,
    Unfiltered,
    NoReturn,
    LegacyFoot,
    EmptyFringe,
    LegacyRiser,
}

impl WallProbe {
    pub(super) fn shader_value(self) -> f64 {
        match self {
            Self::None | Self::EmptyFringe => 0.,
            Self::Unfiltered => 1.,
            Self::NoReturn => 2.,
            Self::LegacyFoot => 3.,
            Self::LegacyRiser => 4.,
        }
    }
}

/// The GPU-driven voxel renderer of contract §5.3.
#[derive(Debug)]
pub struct VoxelRenderer {
    painted_ground: bool,
    wall_probe: WallProbe,
    light: Option<LightState>,
    plants: Option<Plants>,
    trees: Option<Trees>,
    soft_half: Option<super::pipelines::lighting::SoftHalf>,
    ray_settings: Option<crate::ray_query::RaySettings>,
    #[cfg(feature = "ray-query")]
    queries: Option<crate::ray_query::NativeQueries>,
    #[cfg(feature = "ray-query")]
    ray_bytes: crate::ray_query::RayBudget,
    #[cfg(feature = "ray-query")]
    moon_rgb: [f32; 3],
    emission: f32,
    medium: crate::atmosphere::Medium,
    moon: Option<[f32; 4]>,
    allow_haze: bool,
    config: VoxelRendererConfig,
    scene: VoxelScene,
    graph: FrameGraph,
    ids: GraphIds,
    pipelines: Pipelines,
    has_eclipse: bool,
    /// The analytic far bodies of the sky layer (L17); the universe renderer only.
    far_bodies: Option<super::far_body::FarBodies>,
    #[cfg(test)]
    reference_lighting: bool,
    layouts: Layouts,
    buffers: FrameBuffers,
    scratch: ScratchLayout,
    class_capacity: u32,
    cull_bind_group: wgpu::BindGroup,
    geometry_bind_group: wgpu::BindGroup,
    texture_bind_group: wgpu::BindGroup,
    /// Layout and samplers of the texture bind group, which a new ground map rebuilds.
    texture_layout: wgpu::BindGroupLayout,
    block_sampler: wgpu::Sampler,
    ground_sampler: wgpu::Sampler,
    ground: GroundTexture,
    transient_bindings: Option<TransientBindings>,
    overlay: OverlayRenderer,
    materials: MaterialTable,
    albedo: TextureArray,
    draw_list: DrawList,
    mode: DrawMode,
    modes: Vec<DrawMode>,
    debug: DebugViewState,
    readback: CountersReadback,
    previous: Option<FrameCamera>,
    pre_exposure: f32,
    history_exposure: f32,
    /// Distance the camera moved between the last two frames (m, its frame's coordinates).
    camera_travel: f32,
    /// [`Self::set_still_travel`].
    still_travel: Option<f32>,
    /// The history of temporal anti-aliasing (renderers with it only), at the output size.
    history: Option<History>,
    /// The debug view of the last frame: a new view starts a new history.
    last_view: Option<DebugView>,
    startup_ms: f64,
    /// Edge overlap of the quads in pixels: [`EDGE_OVERLAP_PX`], or what a test set.
    edge_overlap_px: f32,
    hiz_layouts: HiZLayouts,
    /// The Hi-Z pyramid of the output size of the last frame that culled with it.
    hiz: Option<HiZ>,
    /// Whether path A culls in two phases against the Hi-Z pyramid.
    hiz_enabled: bool,
    /// The per-item history of Hi-Z culling must be reset before its next use.
    hiz_reset: bool,
    /// Draw items below which the two phases pause ([`VoxelRenderer::set_hiz_min_items`]).
    hiz_min_items: u32,
    /// Whether the last frame culled in two phases (the hysteresis of `hiz_min_items`).
    hiz_active: bool,
    /// The frame clock of the fades, ms.
    clock_ms: u32,
    /// The space factor and the cloud opacity of the interim orbit lighting.
    space: f32,
    cloud_opacity: f32,
    /// `R + sea level` (m) of the cube body the camera's frame belongs to; 0 on a plane world.
    cube_sea_radius: f32,
    /// The dither threshold every pixel uses instead of the ordered pattern, plus one (0: the
    /// pattern), see [`Self::set_uniform_dither`].
    uniform_dither: u32,
    /// The camera move (m) between two frames above which temporal anti-aliasing cuts.
    taa_cut_distance: f64,
    /// The next frame copies its depth for [`Self::take_depth`].
    depth_requested: bool,
    pending_depth: Option<PendingDepth>,
    inspector: Option<super::inspection::Inspector>,
    inspect_next: bool,
    inspection: Option<super::inspection::PendingInspection>,
}

impl VoxelRenderer {
    /// Select a fixed-camera control once, before creating the E5 lighting pipelines.
    #[doc(hidden)]
    pub fn set_wall_probe(&mut self, probe: WallProbe) {
        assert!(self.light.is_none() && self.soft_half.is_none());
        self.wall_probe = probe;
        if let Some(volume) = &mut self.scene.fringe {
            volume.set_empty_grid(probe == WallProbe::EmptyFringe);
        }
    }

    /// Permit the E5 material neighbourhood for subsequent draws. Off by default.
    pub fn set_painted_ground(&mut self, enabled: bool) {
        self.painted_ground = enabled;
    }

    /// The query path is negotiated once, before the first graph is installed.
    /// A later change of feature or workload needs a new device and a new scene.
    pub fn configure_queries(
        &mut self,
        gpu: &GpuContext,
        rays: Option<crate::ray_query::RaySettings>,
    ) -> Result<(), RenderError> {
        if self.ray_settings == rays {
            return Ok(());
        }
        if self.light.is_some() || self.ray_settings.is_some() {
            return Err(VoxelError::InvalidConfig {
                reason: "restart to change ray tracing",
            }
            .into());
        }
        let Some(work) = rays else {
            return Ok(());
        };
        work.validate()
            .map_err(|reason| VoxelError::InvalidConfig { reason })?;
        if !gpu
            .device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
            || crate::ray_query::select(true, gpu.caps.adapter.backend, gpu.caps.available_features)
                != crate::ray_query::Selection::Eligible
        {
            return Err(VoxelError::InvalidConfig {
                reason: "ray tracing is unavailable on this device",
            }
            .into());
        }
        #[cfg(feature = "ray-query")]
        {
            self.queries = Some(crate::ray_query::NativeQueries::new(gpu, true)?);
        }
        self.ray_settings = rays;
        Ok(())
    }

    /// Ask for one offline E5 frame. Never invoked by a paced benchmark.
    pub fn request_light_readback(&mut self, gpu: &GpuContext) -> Result<(), RenderError> {
        let state = self.light.as_ref().ok_or(VoxelError::InvalidConfig {
            reason: "lighting inspection needs E5",
        })?;
        if self.inspector.is_none() {
            self.inspector = Some(super::inspection::Inspector::new(
                gpu,
                &self.layouts,
                &state.shading.layout,
            )?);
        }
        self.inspection = None;
        self.inspect_next = true;
        Ok(())
    }

    /// Fetch one captured grid. Blocks only when an offline inspection was requested.
    pub fn take_light_readback(
        &mut self,
        gpu: &GpuContext,
    ) -> Result<Option<super::inspection::Inspection>, RenderError> {
        self.inspection
            .take()
            .map(|pending| pending.read(gpu))
            .transpose()
    }

    /// Physical emissive radiance per unit material emission (E5 only).
    pub fn set_emission(&mut self, radiance: f32) -> Result<(), RenderError> {
        if !radiance.is_finite() || radiance < 0. {
            return Err(VoxelError::InvalidConfig {
                reason: "invalid emission strength",
            }
            .into());
        }
        self.emission = radiance;
        Ok(())
    }

    /// Fetch only completed enclosure readbacks. Never block the rendering thread.
    pub fn exposure_reading(&mut self) -> Option<crate::post::exposure::ExposureReading> {
        self.light.as_mut()?.meter.reading()
    }

    /// Set the gain and epoch of the next histogram. Physical probes leave this disabled.
    pub fn set_exposure_input(&mut self, input: Option<crate::post::exposure::ExposureInput>) {
        if let Some(state) = &mut self.light {
            state.exposure_input = input;
        }
    }

    /// Eye adaptation on dim airless terrain. Never alter the HDR history
    /// or the fixed-exposure probes used for physical measurements.
    pub fn set_local_rod_weight(&mut self, weight: f32) {
        if let Some(state) = &mut self.light {
            state.local_rod_weight = if state.live { weight } else { 0. };
        }
    }

    /// Disable the atmospheric golden-hour grade for a live view on an airless body.
    pub fn set_airless_eye(&mut self, airless: bool) {
        if let Some(state) = &mut self.light {
            state.airless_eye = airless;
        }
    }

    /// Camera medium and whether this view may apply atmospheric softening.
    pub fn set_medium(&mut self, medium: crate::atmosphere::Medium, allow_haze: bool) {
        self.medium = medium;
        self.allow_haze = allow_haze;
    }

    /// Select a diagnostic of the E5 receiver. The E4 debug-view identifiers stay unchanged.
    pub fn set_light_debug(
        &mut self,
        debug: Option<crate::debug_view::E5DebugView>,
    ) -> Result<(), RenderError> {
        let state = self.light.as_mut().ok_or(VoxelError::InvalidConfig {
            reason: "lighting diagnostics require E5",
        })?;
        if state.debug != debug {
            state.debug = debug;
            self.reset_temporal_history();
        }
        Ok(())
    }

    /// Opt in at startup only. Fixed exposures and mixed E4/E5 captures keep native shading.
    pub fn prepare_soft_half(&mut self, gpu: &GpuContext) -> Result<(), RenderError> {
        if self
            .pipelines
            .universe
            .as_ref()
            .is_none_or(|u| u.e4.is_some())
        {
            return Err(VoxelError::InvalidConfig {
                reason: "half-size diffuse requires an E5-only session",
            }
            .into());
        }
        if self.soft_half.is_none() && self.ray_settings.is_none() {
            self.soft_half = Some(super::pipelines::lighting::SoftHalf::new(
                gpu,
                &self.layouts,
                self.wall_probe,
            )?);
        }
        Ok(())
    }

    /// Prepare one pipeline at live session startup, also for subsequent tier switches.
    /// No instance storage is allocated until the first nonempty list arrives.
    pub fn prepare_plants(
        &mut self,
        gpu: &GpuContext,
        shapes: &[PlantRect],
        stride: u32,
    ) -> Result<(), RenderError> {
        if self
            .pipelines
            .universe
            .as_ref()
            .is_none_or(|u| u.e4.is_some())
        {
            return Err(VoxelError::InvalidConfig {
                reason: "plants require an E5-only session",
            }
            .into());
        }
        self.plants = Some(Plants::new(
            gpu,
            &self.pipelines.gbuffer_opaque,
            shapes,
            stride,
        )?);
        Ok(())
    }

    /// Replace the list only on a ring change. Time in seconds is held fixed during captures.
    pub fn update_plants(
        &mut self,
        gpu: &GpuContext,
        object: super::ObjectId,
        radius: f32,
        time: f32,
        list: Option<&[PlantInstance]>,
    ) -> Result<(), RenderError> {
        if let Some(plants) = &mut self.plants {
            plants.update(gpu, object.index(), radius, time, list)?;
        }
        Ok(())
    }

    /// Advance the canopy wind in seconds on frames without an update_trees call.
    pub fn tick_trees(&mut self, gpu: &GpuContext, time: f32) {
        if let Some(trees) = &mut self.trees {
            trees.tick(gpu, time);
        }
    }

    /// Persistent instance, shape and clock bytes, included in the item budget.
    pub fn plant_bytes(&self) -> u64 {
        self.plants.as_ref().map_or(0, Plants::bytes)
    }

    /// Install the colour and cascade pipelines once, at live session startup
    /// after choosing the lighting settings, including tiers without grass.
    pub fn prepare_trees(
        &mut self,
        gpu: &GpuContext,
        atlas: TreeMesh<'_>,
        paint: &[u8],
    ) -> Result<(), RenderError> {
        let Some(state) = &self.light else {
            return Err(VoxelError::InvalidConfig {
                reason: "prepare trees after E5 lighting",
            }
            .into());
        };
        if self.trees.is_some()
            || self
                .pipelines
                .universe
                .as_ref()
                .is_none_or(|u| u.e4.is_some())
            || !state.live
            || state.settings.tier.is_none()
            || self.pipeline_count() + TREE_PIPELINES >= 64
        {
            return Err(VoxelError::InvalidConfig {
                reason: "trees require a live E5-only session and two free pipelines",
            }
            .into());
        }
        self.trees = Some(Trees::new(
            gpu,
            &self.pipelines.gbuffer_opaque,
            &state.shadows.uniform,
            atlas,
            paint,
        )?);
        Ok(())
    }

    /// Replace the forest after a placement, distance or branch edit. An empty
    /// list also removes the casters and refreshes the light volume.
    pub fn update_trees(
        &mut self,
        gpu: &GpuContext,
        object: super::ObjectId,
        time: f32,
        batch: TreeBatch<'_>,
    ) -> Result<(), RenderError> {
        let (Some(trees), Some(state)) = (&mut self.trees, &mut self.light) else {
            return Err(VoxelError::InvalidConfig {
                reason: "prepare trees before uploading",
            }
            .into());
        };
        if !batch.records.is_empty() && (!state.live || state.settings.tier.is_none()) {
            return Err(VoxelError::InvalidConfig {
                reason: "trees require live E5 lighting",
            }
            .into());
        }
        trees.update(gpu, &mut state.clipmap, object.index(), time, batch)?;
        // A changed mesh invalidates only occupancy and cached casters.
        // Keep the receiver histories, exposure and atmospheric state.
        state.shadows.invalidate_casters();
        Ok(())
    }

    /// Persistent tree storage, included in the item budget.
    pub fn tree_bytes(&self) -> u64 {
        self.trees.as_ref().map_or(0, Trees::bytes)
    }

    /// Broadleaf field lobes, spruce field lobes and flush rim cards.
    pub fn tree_instances(&self) -> [u32; 3] {
        self.trees.as_ref().map_or([0; 3], Trees::counts)
    }

    /// Activate the universe-only frame graph. Rejection leaves the last graph usable.
    /// Returns true if the timestamp sequence was restarted.
    pub fn configure_e5(
        &mut self,
        gpu: &GpuContext,
        settings: RenderSettings,
        live: bool,
    ) -> Result<bool, RenderError> {
        let invalid = |reason| VoxelError::InvalidConfig { reason };
        if self.pipelines.universe.is_none() {
            return Err(invalid("E5 requires the universe renderer").into());
        }
        settings.validate().map_err(invalid)?;
        let limits = gpu.device.limits();
        let raster = raster_shadows(settings, self.ray_settings.is_some());
        if raster.shadow_size > limits.max_texture_dimension_2d
            || raster.cascades > limits.max_texture_array_layers
            || settings.clipmap_size > limits.max_texture_dimension_3d
            || settings
                .froxels
                .iter()
                .any(|side| *side > limits.max_texture_dimension_3d)
        {
            return Err(invalid("E5 array or volume exceeds device limits").into());
        }
        if let Some(state) = &mut self.light {
            state.clipmap.validate_settings(gpu, settings)?;
            let mut next = state.settings;
            next.shadow_range_m = settings.shadow_range_m;
            next.far_cascade_period = settings.far_cascade_period;
            let plants =
                self.plants.is_some() && live && settings.tier >= Some(crate::settings::Tier::High);
            let soft_half = self.soft_half.is_some() && live && self.ray_settings.is_none();
            if next == settings
                && state.live == live
                && plants == self.ids.plants.is_some()
                && soft_half == state.illumination.soft_half.is_some()
            {
                if state.settings != settings {
                    state.shadows.set_settings(gpu, raster)?;
                }
                state.settings = settings;
                return Ok(false);
            }
        }
        // A scale step replaces the render-sized targets alone (LICHT §7.2). Every other
        // change of the graph starts the histories anew. GTAO, whose history has the
        // render size, restarts by itself on the new targets.
        let keep = self
            .light
            .as_ref()
            .is_some_and(|state| state.live == live && only_governed(state.settings, settings));
        let reset = !keep || self.light.as_ref().is_some_and(|state| state.reset);
        let tier_changed = self
            .light
            .as_ref()
            .is_some_and(|s| s.settings.tier != settings.tier);
        // Only the first activation builds pipelines. Keep log I/O outside the
        // renderer's existing startup interval. These are CPU wall times for
        // whole constructors, including allocation and any driver waits.
        let mut startup = (self.light.is_none() && log::log_enabled!(log::Level::Info))
            .then(|| (self.pipeline_count(), Vec::with_capacity(12)));
        let start = Instant::now();
        let mut previous = start;
        let mut mark = |phase: &'static str| {
            if let Some((_, phases)) = &mut startup {
                let now = Instant::now();
                phases.push((phase, now.duration_since(previous).as_secs_f64() * 1000.));
                previous = now;
            }
        };
        let LightLayout {
            desc,
            ids,
            soft,
            post,
            output,
            bloom,
            illumination,
        } = LightLayout::with_rays(
            settings,
            live,
            self.ray_settings.map(|rt| rt.resolution),
            self.plants.is_some(),
            self.soft_half.is_some(),
        )?;
        debug_assert_eq!(illumination.rt.is_some(), self.ray_settings.is_some());
        let graph = FrameGraph::new(gpu, desc, self.graph.output_size())?;
        let uniform = capture(gpu, "E5 light frame", |device| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("E5 light frame"),
                size: std::mem::size_of::<LightFrame>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })?;
        let output_frame = output
            .map(|_| {
                capture(gpu, "E5 output viewport", |device| {
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("E5 output viewport"),
                        size: size_of::<GpuFrame>() as u64,
                        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    })
                })
            })
            .transpose()?;
        if let Some(state) = &mut self.light {
            state.shadows.set_settings(gpu, raster)?;
            state.clipmap.set_settings(gpu, settings)?;
            if (!live || settings.tier.is_none())
                && let Some(trees) = &mut self.trees
            {
                trees.clear(gpu, &mut state.clipmap)?;
            }
            state.shading.invalidate();
            if let Some(masks) = &mut state.masks {
                masks.contact.invalidate();
                masks.gtao.invalidate();
            }
            state.glow.invalidate();
            state.process.invalidate();
            state.atmosphere.invalidate();
            state.meter.invalidate();
        }
        let (
            process,
            resolve,
            glow,
            shading,
            (masks, shadows),
            atmosphere,
            debug,
            meter,
            exposure_input,
            clipmap,
        ) = match self.light.take() {
            Some(s) => (
                s.process,
                s.resolve,
                s.glow,
                s.shading,
                (s.masks, s.shadows),
                s.atmosphere,
                s.debug,
                s.meter,
                s.exposure_input,
                s.clipmap,
            ),
            None => {
                mark("frame graph and buffers");
                let process = crate::post::SoftPass::new(gpu)?;
                mark("soft post");
                let resolve = super::pipelines::resolve::Resolve::new(gpu)?;
                mark("resolve");
                let glow = crate::post::BloomPass::new(gpu)?;
                mark("bloom");
                let shading = super::pipelines::lighting::Shading::new(
                    gpu,
                    &self.layouts,
                    &self.texture_layout,
                    self.wall_probe,
                )?;
                mark("lighting");
                let occlusion = occlusion_passes(
                    illumination.rt.is_some(),
                    || {
                        let contact = super::shadow::ContactPass::new(gpu)?;
                        mark("contact");
                        let gtao = super::gtao::GtaoPass::new(gpu)?;
                        mark("GTAO");
                        let maps = super::shadow::ShadowMaps::new(
                            gpu,
                            raster,
                            &self.pipelines.gbuffer_opaque,
                            &self.buffers.frame,
                            self.scene.items_buffer(),
                            self.scene.objects_buffer(),
                        )?;
                        Ok((RasterMasks { contact, gtao }, maps))
                    },
                    || super::shadow::ShadowMaps::placeholder(gpu, raster),
                )?;
                mark(if illumination.rt.is_some() {
                    "shadow placeholders"
                } else {
                    "shadow maps"
                });
                let atmosphere = crate::atmosphere::AtmospherePass::new(gpu)?;
                mark("atmosphere");
                let meter = crate::post::exposure::ExposurePass::new(gpu)?;
                mark("exposure");
                let clipmap = super::clipmap::Clipmap::new(
                    gpu,
                    settings,
                    &self.buffers.frame,
                    [
                        self.scene.items_buffer(),
                        self.scene.objects_buffer(),
                        self.scene.pool_buffer(),
                    ],
                    &self.materials,
                    self.buffers.universe.as_ref().expect("universe renderer"),
                )?;
                mark("clipmap");
                (
                    process, resolve, glow, shading, occlusion, atmosphere, None, meter, None,
                    clipmap,
                )
            }
        };
        if let Some(far) = &mut self.far_bodies {
            far.enable_e5(gpu, &shading.layout)?;
            mark("far bodies");
        }
        if (tier_changed || ids.plants.is_none())
            && let Some(plants) = &mut self.plants
        {
            plants.clear();
        }
        self.light = Some(LightState {
            settings,
            live,
            local_rod_weight: 0.,
            airless_eye: false,
            uniform,
            soft,
            post,
            post_group: None,
            used_post: false,
            process,
            output,
            submitted_scaled: None,
            bloom,
            resolve,
            groups: None,
            output_frame,
            glow,
            illumination,
            shading,
            masks,
            shadows,
            atmosphere,
            reset,
            debug,
            meter,
            exposure_input,
            clipmap,
        });
        self.ids = ids;
        self.graph = graph;
        self.transient_bindings = None;
        if let Some(far) = &mut self.far_bodies {
            far.release_bindings();
        }
        if !keep {
            self.reset_temporal_history();
        }
        self.hiz_reset = true;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.;
        self.startup_ms += elapsed_ms;
        if let Some((before, phases)) = startup {
            let total = self.pipeline_count();
            log::info!(
                "E5 startup added {} pipelines in {elapsed_ms:.1} ms ({total} voxel pipelines total)",
                total - before
            );
            for (phase, ms) in phases {
                log::info!("E5 startup {phase} took {ms:.1} ms");
            }
        }
        Ok(true)
    }

    /// Effective options including any live governor changes.
    pub fn render_settings(&self) -> RenderSettings {
        self.light
            .as_ref()
            .map_or_else(RenderSettings::default, |state| state.settings)
    }

    /// Creates the scene buffers, every pipeline and the frame graph.
    ///
    /// `materials` is indexed by the quads' material ids; `albedo` holds the block textures
    /// (an [`TextureArrayKind::Albedo`] array; all layers share one size).
    ///
    /// # Errors
    /// [`RenderError::Voxel`] with [`VoxelError::InvalidConfig`] for sizes the device cannot
    /// hold, [`RenderError::Shader`] or [`RenderError::Wgpu`] when a shader or pipeline is
    /// rejected (for example a target format that cannot be rendered to),
    /// [`RenderError::Device`] on a lost device.
    pub fn new(
        gpu: &GpuContext,
        config: &VoxelRendererConfig,
        materials: MaterialTable,
        albedo: TextureArray,
    ) -> Result<Self, RenderError> {
        Self::with_universe(gpu, config, materials, albedo, true, false)
    }

    /// Universe renderer for sessions that configure E5 before their first lit frame.
    /// Mixed E4/E5 measurements must use [`Self::new`] instead.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::new`].
    pub fn new_e5(
        gpu: &GpuContext,
        config: &VoxelRendererConfig,
        materials: MaterialTable,
        albedo: TextureArray,
    ) -> Result<Self, RenderError> {
        Self::with_universe(gpu, config, materials, albedo, true, true)
    }

    /// Constructs the fixed E2/E3 renderer, with static geometry and no universe passes.
    ///
    /// # Errors
    /// Returns the same configuration, shader and device errors as [`Self::new`].
    pub fn new_legacy(
        gpu: &GpuContext,
        config: &VoxelRendererConfig,
        materials: MaterialTable,
        albedo: TextureArray,
    ) -> Result<Self, RenderError> {
        Self::with_universe(gpu, config, materials, albedo, false, false)
    }

    fn with_universe(
        gpu: &GpuContext,
        config: &VoxelRendererConfig,
        materials: MaterialTable,
        albedo: TextureArray,
        universe: bool,
        e5_only: bool,
    ) -> Result<Self, RenderError> {
        let started = Instant::now();
        let limits = check_config(&gpu.caps, config, &albedo)?;
        let mut scene = VoxelScene::new(gpu, limits, config.upload_budget_bytes)?;
        // Only the live E5 renderer draws the fringes; the others do not pay for their volume.
        let painted = e5_only && materials.has_fringe();
        if painted {
            scene.init_fringe(gpu)?;
        }
        let class_capacity = MAX_ITEM_DRAWS * config.max_draw_items;
        let scratch = ScratchLayout::new(config.max_draw_items);
        let buffers = create_buffers(
            gpu,
            class_capacity,
            &scratch,
            config.max_draw_items,
            universe,
        )?;
        let library = if universe {
            ShaderLibrary::builtin()
        } else {
            ShaderLibrary::legacy_voxel()
        };
        let cull_module = library.create_module(gpu, "voxel/cull.wgsl")?;
        let hiz_module = library.create_module(gpu, "voxel/hiz.wgsl")?;
        let gbuffer_module = if universe && !painted {
            let source = super::fringe::stock_gbuffer()?;
            let target = crate::shader::ShaderTarget::of_device(&gpu.caps);
            let stock = crate::shader::validate(source, &target)?;
            crate::shader::create_shader_module(gpu, "voxel/gbuffer.wgsl", stock.source.text())?
        } else {
            library.create_module(gpu, "voxel/gbuffer.wgsl")?
        };
        let lighting_module = library.create_module(gpu, "voxel/lighting.wgsl")?;
        // L34 (4): DX12's compiler changes the water path even with the universe
        // disabled. Use the frozen light pass for both renderers in that state.
        let inactive_lighting = universe
            .then(|| ShaderLibrary::legacy_voxel().create_module(gpu, "voxel/lighting.wgsl"))
            .transpose()?;
        let taa_module = library.create_module(gpu, "voxel/taa.wgsl")?;
        let composite_module = library.create_module(gpu, "voxel/composite.wgsl")?;
        let bounds_module = library.create_module(gpu, "voxel/bounds.wgsl")?;
        let far_bodies = if universe {
            Some(super::far_body::FarBodies::new(gpu, &library)?)
        } else {
            None
        };
        let modules = Modules {
            cull: &cull_module,
            hiz: &hiz_module,
            gbuffer: &gbuffer_module,
            lighting: &lighting_module,
            inactive_lighting: inactive_lighting.as_ref().unwrap_or(&lighting_module),
            taa: &taa_module,
            composite: &composite_module,
            bounds: &bounds_module,
        };
        let created = capture(gpu, "voxel pipelines", |device| {
            create_pipelines(
                device,
                &modules,
                config.target_format,
                config.anisotropy,
                universe,
                e5_only,
                painted,
            )
        })?;
        let overlay = OverlayRenderer::new(gpu, config.target_format)?;
        let (graph_desc, ids) = graph_desc(universe);
        let graph = FrameGraph::new(gpu, graph_desc, (1, 1))?;
        let ground = capture(gpu, "voxel ground map", |device| {
            GroundTexture::new(device, &gpu.queue, &GroundMap::empty(), universe)
        })?;
        let (cull_bind_group, geometry_bind_group, texture_bind_group) =
            capture(gpu, "voxel bind groups", |device| {
                let cull = bind_group(
                    device,
                    "voxel cull",
                    &created.cull_layout,
                    &[
                        buffers.frame.as_entire_binding(),
                        scene.items_buffer().as_entire_binding(),
                        scene.objects_buffer().as_entire_binding(),
                        buffers.scratch.as_entire_binding(),
                        buffers.args.as_entire_binding(),
                        buffers.buckets.as_entire_binding(),
                        buffers.counters.as_entire_binding(),
                        buffers.history.as_entire_binding(),
                    ],
                );
                let mut geometry_entries = vec![
                    buffers.frame.as_entire_binding(),
                    scene.items_buffer().as_entire_binding(),
                    scene.objects_buffer().as_entire_binding(),
                    scene.pool_buffer().as_entire_binding(),
                    materials.binding(),
                ];
                if let Some(volume) = &scene.fringe {
                    geometry_entries.push(volume.buffer.as_entire_binding());
                }
                let geometry = bind_group(
                    device,
                    "voxel geometry",
                    &created.geometry_layout,
                    &geometry_entries,
                );
                let textures = texture_bind_group(
                    device,
                    &created.texture_layout,
                    &albedo,
                    [&created.sampler, &created.ground_sampler],
                    &ground,
                );
                (cull, geometry, textures)
            })?;
        let readback = CountersReadback::new(gpu)?;
        let modes: Vec<DrawMode> = DrawMode::ALL
            .into_iter()
            .filter(|mode| mode.is_supported(&gpu.caps))
            .collect();
        let renderer = Self {
            painted_ground: false,
            wall_probe: WallProbe::None,
            light: None,
            plants: None,
            trees: None,
            soft_half: None,
            ray_settings: None,
            #[cfg(feature = "ray-query")]
            queries: None,
            #[cfg(feature = "ray-query")]
            ray_bytes: Default::default(),
            #[cfg(feature = "ray-query")]
            moon_rgb: [0.; 3],
            emission: 4.0,
            medium: Default::default(),
            moon: None,
            allow_haze: true,
            config: *config,
            scene,
            graph,
            ids,
            pipelines: created.pipelines,
            has_eclipse: false,
            far_bodies,
            #[cfg(test)]
            reference_lighting: false,
            layouts: created.layouts,
            buffers,
            scratch,
            class_capacity,
            cull_bind_group,
            geometry_bind_group,
            texture_bind_group,
            texture_layout: created.texture_layout,
            block_sampler: created.sampler,
            ground_sampler: created.ground_sampler,
            ground,
            transient_bindings: None,
            overlay,
            materials,
            albedo,
            draw_list: DrawList::default(),
            mode: DrawMode::for_device(&gpu.caps),
            modes,
            debug: DebugViewState::new(DebugViewSet::ALL),
            readback,
            previous: None,
            pre_exposure: 1.0,
            history_exposure: 1.0,
            camera_travel: 0.0,
            still_travel: None,
            history: None,
            last_view: None,
            startup_ms: started.elapsed().as_secs_f64() * 1.0e3,
            edge_overlap_px: EDGE_OVERLAP_PX,
            hiz_layouts: created.hiz_layouts,
            hiz: None,
            hiz_enabled: false,
            hiz_reset: true,
            hiz_min_items: 0,
            hiz_active: false,
            clock_ms: 0,
            space: 0.0,
            cloud_opacity: 1.0,
            cube_sea_radius: 0.0,
            uniform_dither: 0,
            taa_cut_distance: CUT_DISTANCE,
            depth_requested: false,
            pending_depth: None,
            inspector: None,
            inspect_next: false,
            inspection: None,
        };
        log::info!(
            "voxel renderer: {} pipelines in {:.1} ms, pool {} MiB ({} quads), \
             {} draw items, draw mode {} (available: {:?})",
            renderer.pipeline_count(),
            renderer.startup_ms,
            (renderer.scene.limits().pool_quads * QUAD_BYTES) >> 20,
            renderer.scene.limits().pool_quads,
            config.max_draw_items,
            renderer.mode.id(),
            renderer
                .modes
                .iter()
                .map(|mode| mode.id())
                .collect::<Vec<_>>(),
        );
        Ok(renderer)
    }

    /// The configuration.
    pub fn config(&self) -> &VoxelRendererConfig {
        &self.config
    }

    /// The scene (objects, chunks, uploads).
    pub fn scene(&self) -> &VoxelScene {
        &self.scene
    }

    /// The scene, to change it.
    pub fn scene_mut(&mut self) -> &mut VoxelScene {
        &mut self.scene
    }

    /// The material table, for updates of material parameters (hot reload).
    pub fn materials(&self) -> &MaterialTable {
        &self.materials
    }

    /// The block texture array.
    pub fn albedo(&self) -> &TextureArray {
        &self.albedo
    }

    /// Replaces the ground map that colours grass and leaves and lays ground cover (a new
    /// renderer has an empty one, under which the shaders keep their defaults); replaces face
    /// maps as well.
    ///
    /// # Errors
    /// [`RenderError::Voxel`] with [`VoxelError::InvalidGroundMap`] for a map outside its
    /// ranges, [`RenderError::Wgpu`] when the GPU refuses the texture.
    pub fn set_ground_map(&mut self, gpu: &GpuContext, map: &GroundMap) -> Result<(), RenderError> {
        map.validate()?;
        let universe = self.pipelines.universe.is_some();
        self.bind_ground(gpu, |device| {
            GroundTexture::new(device, &gpu.queue, map, universe)
        })
    }

    /// Replaces the ground map by the per-face maps of a cube body (docs/STREAMING.md §6.8):
    /// items with a [`UpMode::Face`](super::UpMode::Face) or
    /// [`UpMode::PerCell`](super::UpMode::PerCell) mode sample the layer of their up face;
    /// legacy items find no map.
    ///
    /// # Errors
    /// [`RenderError::Voxel`] with [`VoxelError::InvalidGroundMap`] for maps outside their
    /// ranges, [`RenderError::Wgpu`] when the GPU refuses the texture.
    pub fn set_face_ground_maps(
        &mut self,
        gpu: &GpuContext,
        maps: &FaceGroundMaps,
    ) -> Result<(), RenderError> {
        self.set_body_ground_maps(gpu, std::slice::from_ref(maps))
    }

    /// Uploads 1–16 sets of six face maps. Each set retains its texel scale and world extent.
    pub fn set_body_ground_maps(
        &mut self,
        gpu: &GpuContext,
        maps: &[FaceGroundMaps],
    ) -> Result<(), RenderError> {
        if !(1..=16).contains(&maps.len()) {
            return Err(VoxelError::InvalidGroundMap {
                reason: "expected 1 to 16 sets of face maps",
            }
            .into());
        }
        for map in maps {
            map.validate()?;
        }
        let universe = self.pipelines.universe.is_some();
        if !universe && maps.len() > 1 {
            return Err(VoxelError::InvalidGroundMap {
                reason: "multiple ground-map sets require the universe renderer",
            }
            .into());
        }
        self.bind_ground(gpu, |device| {
            GroundTexture::faces(device, &gpu.queue, maps, universe)
        })
    }

    fn bind_ground(
        &mut self,
        gpu: &GpuContext,
        make: impl FnOnce(&wgpu::Device) -> GroundTexture,
    ) -> Result<(), RenderError> {
        let (ground, textures) = capture(gpu, "voxel ground map", |device| {
            let ground = make(device);
            let textures = texture_bind_group(
                device,
                &self.texture_layout,
                &self.albedo,
                [&self.block_sampler, &self.ground_sampler],
                &ground,
            );
            (ground, textures)
        })?;
        self.ground = ground;
        self.texture_bind_group = textures;
        Ok(())
    }

    /// Sets the frame clock (ms, wrapping) of the next frames: the GPU-timed fades ramp with
    /// it, and meshes that complete record it as their resident-since time
    /// (docs/STREAMING.md §6.3). 0 by default.
    pub fn set_clock_ms(&mut self, clock_ms: u32) {
        self.clock_ms = clock_ms;
        self.scene.set_clock_ms(clock_ms);
    }

    /// The frame clock of the next frame, ms.
    pub fn clock_ms(&self) -> u32 {
        self.clock_ms
    }

    /// Switches two-phase Hi-Z occlusion culling of path A on or off (docs/STREAMING.md §6.6).
    /// Off by default: gate A8 makes it the default only if the GPU frame time's P95 with it is
    /// at most the P95 without it on every E3 route, and at the E3 integration it was higher on
    /// `flight` and `lowpass`. Paths B and direct and the Holes view cull by the frustum only.
    pub fn set_hiz(&mut self, enabled: bool) {
        if enabled && !self.hiz_enabled {
            self.hiz_reset = true;
        }
        self.hiz_enabled = enabled;
    }

    /// Pauses two-phase Hi-Z culling while the scene has fewer than `items` draw items (0, the
    /// default: never). The pyramid and the second culling pass cost the same GPU time for any
    /// scene, so below some size they cost more than the draws they save: from orbit a body
    /// has a few hundred items and nothing in front of them. The pause ends at `items` and
    /// begins below three quarters of it; after it every history entry counts as visible, as
    /// after a camera cut, so the images stay those of frustum culling.
    pub fn set_hiz_min_items(&mut self, items: u32) {
        self.hiz_min_items = items;
    }

    /// Whether two-phase Hi-Z culling is on (it runs on path A outside the Holes view).
    pub fn hiz(&self) -> bool {
        self.hiz_enabled
    }

    /// Sets the interim orbit lighting until E5 (docs/STREAMING.md §6.9): `space` (`0..=1`;
    /// 0 on the ground, 1 above the atmosphere) fades the sky, its horizon band, the clouds
    /// and the fog out and takes the hemisphere sky light down to a fifth, the sun disc stays;
    /// `cloud_opacity` (`0..=1`) fades the cloud layer. The defaults (0, 1) keep the E2
    /// image; values outside the ranges are clamped, NaN counts as the default.
    pub fn set_space(&mut self, space: f32, cloud_opacity: f32) {
        let unit = |value: f32, default: f32| {
            if value.is_nan() {
                default
            } else {
                det::clamp(value, 0.0, 1.0)
            }
        };
        self.space = unit(space, 0.0);
        self.cloud_opacity = unit(cloud_opacity, 1.0);
    }

    /// Tells the lighting pass that the camera's reference frame is the body frame of a cube
    /// body whose sea level lies `sea_radius` metres from its centre along every face axis
    /// (`R + sea level`): heights of the fog and of the thin air seen from orbit are then the
    /// cube altitude `max(|x|, |y|, |z|) - sea_radius` of each point instead of its height
    /// along `up`, the sky goes on below the horizon (past an edge there is air, not ground),
    /// and the body gets a glow along its limb. `None` (the default; also any value that is
    /// not finite and positive) keeps the plane world of E2, bit for bit.
    pub fn set_cube_body(&mut self, sea_radius: Option<f32>) {
        self.cube_sea_radius = match sea_radius {
            Some(radius) if radius.is_finite() && radius > 0.0 => radius,
            _ => 0.0,
        };
    }

    /// For a still image of a moving camera (a tool renders the same pose for several
    /// frames): the distance in metres the camera would move per frame. The lighting pass
    /// fades what cannot be accumulated over frames that far apart (the ripples of a cube
    /// body's sea) as it does in the moving image. `None` (the default; also a value that is
    /// not finite or negative) measures the distance between the frames' cameras.
    pub fn set_still_travel(&mut self, metres_per_frame: Option<f32>) {
        self.still_travel = metres_per_frame.filter(|m| m.is_finite() && *m >= 0.0);
    }

    /// A tool switch for crack checks (docs/STREAMING.md §8.7): with `Some(threshold)`
    /// (0..=15) every pixel compares its fades against this one dither threshold instead of
    /// the 4 x 4 ordered pattern, so each fading family shows as its parent or as its children
    /// over the whole image, with the wall masks of the frame. The sixteen images together
    /// show every (pixel, threshold) pair of the frame, and none of them has the pattern's
    /// stipple, which reads as holes wherever a parent's and its children's silhouettes
    /// differ against the sky. `None` (the default) draws the ordered pattern.
    ///
    /// # Panics
    /// If the threshold is above 15.
    pub fn set_uniform_dither(&mut self, threshold: Option<u8>) {
        self.uniform_dither = match threshold {
            Some(threshold) => {
                assert!(threshold < 16, "a dither threshold lies in 0..=15");
                u32::from(threshold) + 1
            }
            None => 0,
        };
    }

    /// `R + sea level` (m) of [`Self::set_cube_body`], `None` on a plane world.
    pub fn cube_body(&self) -> Option<f32> {
        (self.cube_sea_radius > 0.0).then_some(self.cube_sea_radius)
    }

    /// The space factor and the cloud opacity of [`Self::set_space`].
    pub fn space(&self) -> (f32, f32) {
        (self.space, self.cloud_opacity)
    }

    /// Sets how far (m) the camera may move between two frames before temporal anti-aliasing
    /// drops its history (docs/STREAMING.md §6.9; cp-app passes `max(50 m, 0.1 · altitude)`).
    /// [`CUT_DISTANCE`](super::CUT_DISTANCE) by default; a value that is not finite and
    /// positive restores it.
    pub fn set_taa_cut_distance(&mut self, metres: f64) {
        self.taa_cut_distance = if metres.is_finite() && metres > 0.0 {
            metres
        } else {
            CUT_DISTANCE
        };
    }

    /// The camera move (m) above which temporal anti-aliasing cuts.
    pub fn taa_cut_distance(&self) -> f64 {
        self.taa_cut_distance
    }

    /// Whether rendering `camera` into an output of `target_size` next would start the
    /// history of temporal anti-aliasing anew (a TAA cut, docs/STREAMING.md §3.3): the first
    /// frame, a new output size or debug view, a [`Self::reset_temporal_history`] since the
    /// last frame, a camera move beyond the cut distance, a turn beyond the cut angle or a new
    /// lens. Always false without temporal anti-aliasing.
    pub fn is_taa_cut(&self, camera: &Camera, target_size: (u32, u32)) -> bool {
        if !self.config.temporal_aa {
            return false;
        }
        let size = (target_size.0.max(1), target_size.1.max(1));
        let Some(previous) = &self.previous else {
            return true;
        };
        let now = FrameCamera {
            camera: *camera,
            aspect: size.0 as f32 / size.1 as f32,
            jitter: [0.0, 0.0],
        };
        // No history to continue: none of this size, or one that was reset.
        self.history
            .as_ref()
            .is_none_or(|history| history.size != size || history.frames.is_none())
            || self.last_view != Some(self.debug.current())
            || is_cut(&now, previous, self.taa_cut_distance)
    }

    /// Asks the next frame to copy its final depth for [`Self::take_depth`] (tools and probes,
    /// docs/STREAMING.md §6.10).
    pub fn request_depth_readback(&mut self) {
        self.depth_requested = true;
    }

    /// The depth of the last frame that was asked for it with
    /// [`Self::request_depth_readback`], `None` when no frame was. Waits for the GPU (tools
    /// only).
    ///
    /// # Errors
    /// [`RenderError::Device`] on a lost device, [`RenderError::Readback`] when the copy
    /// cannot be mapped.
    pub fn take_depth(&mut self, gpu: &GpuContext) -> Result<Option<DepthImage>, RenderError> {
        match self.pending_depth.take() {
            Some(pending) => pending.read(gpu).map(Some),
            None => Ok(None),
        }
    }

    /// The levels of the Hi-Z pyramid of the last frame that culled with it, mip 0 first, as
    /// reversed-Z depth images; `None` before such a frame. Waits for the GPU (tests and
    /// tools only).
    ///
    /// # Errors
    /// [`RenderError::Device`] on a lost device, [`RenderError::Wgpu`] or
    /// [`RenderError::Readback`] when the copy fails.
    pub fn read_hiz_pyramid(
        &self,
        gpu: &GpuContext,
    ) -> Result<Option<Vec<DepthImage>>, RenderError> {
        let Some(hiz) = &self.hiz else {
            return Ok(None);
        };
        let mut levels = Vec::new();
        for (level, (width, height)) in (0..).zip(super::hiz::hiz_level_sizes(hiz.size)) {
            let padded_row = crate::headless::padded_bytes_per_row(width);
            let buffer = capture(gpu, "voxel hiz read-back", |device| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("voxel hiz read-back"),
                    size: u64::from(padded_row) * u64::from(height),
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut encoder =
                    device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: &hiz.texture,
                        mip_level: level,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded_row),
                            rows_per_image: Some(height),
                        },
                    },
                    wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
                gpu.queue.submit([encoder.finish()]);
                buffer
            })?;
            let words = read_rows(gpu, &buffer, width, height, padded_row, "hiz pyramid")?;
            levels.push(DepthImage {
                width,
                height,
                depth: words.into_iter().map(f32::from_bits).collect(),
            });
        }
        Ok(Some(levels))
    }

    /// The GPU memory of the resources the renderer created, in bytes (docs/STREAMING.md
    /// §6.11).
    pub fn memory(&self) -> MemoryReport {
        let (lists, uniforms, hiz_history) = self.buffers.bytes();
        let mut report = MemoryReport {
            pool: self.scene.pool_buffer().size(),
            items: self.scene.items_buffer().size()
                + lists
                + self.plant_bytes()
                + self.tree_bytes(),
            objects: self.scene.objects_buffer().size()
                + uniforms
                + self.ground.sets.as_ref().map_or(0, wgpu::Buffer::size)
                + self
                    .far_bodies
                    .as_ref()
                    .map_or(0, |far| far.instance_bytes()),
            targets: self.graph.pool_stats().bytes
                + self.transient_bindings.as_ref().map_or(0, |b| {
                    b.coverage
                        .as_ref()
                        .map_or(0, |v| texture_bytes(v.texture()))
                        + b.eclipse.as_ref().map_or(0, |t| t.buffer.size())
                }),
            history: self.history.as_ref().map_or(0, History::bytes),
            hiz: self.hiz.as_ref().map_or(0, |hiz| hiz.bytes) + hiz_history,
            textures: texture_bytes(self.albedo.texture())
                + self.materials.buffer().size()
                + self.scene.fringe.as_ref().map_or(0, |v| v.buffer.size()),
            ground_maps: self.ground.bytes,
            staging: self.readback.bytes()
                + self
                    .pending_depth
                    .as_ref()
                    .map_or(0, |pending| pending.buffer.size()),
            total: 0,
        }
        .summed();
        if let Some(s) = &self.light {
            use crate::{atmosphere::AtmospherePass, post::exposure::ExposurePass};
            E5Memory {
                targets: s.shadows.target_bytes()
                    + s.masks.as_ref().map_or(0, |m| m.gtao.history_bytes())
                    + AtmospherePass::TABLE_BYTES
                    + s.atmosphere.froxel_bytes(),
                clipmap: s.clipmap.bytes(),
                buffers: s.shadows.buffer_bytes()
                    + u64::from(s.masks.is_some()) * super::shadow::SHADOW_FRAME_BYTES
                    + s.uniform.size()
                    + s.output_frame.as_ref().map_or(0, wgpu::Buffer::size)
                    + 16
                    + AtmospherePass::UNIFORM_BYTES
                    + ExposurePass::DEVICE_BYTES,
                staging: ExposurePass::STAGING_BYTES,
            }
            .add_to(&mut report);
        }
        #[cfg(feature = "ray-query")]
        if self.queries.is_some() {
            report.targets += self.ray_bytes.history_bytes();
            report.objects += self.ray_bytes.tables + self.ray_bytes.build_inputs;
            report = report.summed();
        }
        report
    }

    /// Dedicated clipmap bytes included in the texture subtotal of the memory report.
    pub fn clipmap_bytes(&self) -> u64 {
        self.light.as_ref().map_or(0, |s| s.clipmap.bytes())
    }

    /// The draw mode of the next frames.
    pub fn draw_mode(&self) -> DrawMode {
        self.mode
    }

    /// The modes this device supports, in the order A, B, direct.
    pub fn available_draw_modes(&self) -> &[DrawMode] {
        &self.modes
    }

    /// Selects the draw mode of the next frames.
    ///
    /// # Errors
    /// [`UnsupportedDrawMode`] when the device cannot use it; the mode stays.
    pub fn set_draw_mode(&mut self, mode: DrawMode) -> Result<(), UnsupportedDrawMode> {
        if self.modes.contains(&mode) {
            self.mode = mode;
            Ok(())
        } else {
            Err(UnsupportedDrawMode { mode })
        }
    }

    /// The debug view selection (every view of [`DebugView`] is supported).
    pub fn debug_view(&self) -> &DebugViewState {
        &self.debug
    }

    /// The debug view selection, to change it.
    pub fn debug_view_mut(&mut self) -> &mut DebugViewState {
        &mut self.debug
    }

    /// Render and compute pipelines held by this renderer, excluding external sky and map.
    pub fn pipeline_count(&self) -> usize {
        if let Some(universe) = &self.pipelines.universe {
            #[cfg(feature = "ray-query")]
            let ray_count = crate::ray_query::NativeQueries::PIPELINE_COUNT
                * usize::from(self.queries.is_some());
            #[cfg(not(feature = "ray-query"))]
            let ray_count = 0;
            PIPELINE_COUNT - 4 * usize::from(universe.e4.is_none())
                + usize::from(self.plants.is_some())
                + TREE_PIPELINES * usize::from(self.trees.is_some())
                + usize::from(self.soft_half.is_some())
                + self
                    .light
                    .as_ref()
                    .map_or(0, |s| lighting_pipeline_count(s.masks.is_some()))
                + self
                    .far_bodies
                    .as_ref()
                    .map_or(0, |far| far.e5_pipeline_count())
                + usize::from(self.inspector.is_some())
                + ray_count
        } else {
            // Legacy uses neither the seven universe pipelines nor the four body pipelines.
            PIPELINE_COUNT - 7 - super::far_body::FAR_BODY_PIPELINES
        }
    }

    /// CPU time [`Self::new`] took, shader compilation and pipeline creation included, in
    /// milliseconds.
    pub fn startup_ms(&self) -> f64 {
        self.startup_ms
    }

    /// True while the far-body drawer holds a bind group or receiver view of an earlier frame.
    #[cfg(test)]
    pub(crate) fn far_bodies_hold_bindings(&self) -> bool {
        self.far_bodies
            .as_ref()
            .is_some_and(super::far_body::FarBodies::holds_bindings)
    }

    /// The frame graph (transient pool, timing state).
    pub fn frame_graph(&self) -> &FrameGraph {
        &self.graph
    }

    /// GPU times of the newest frame whose timestamps have arrived; passes are named by the
    /// `PASS_*` constants.
    pub fn latest_timings(&self) -> Option<&FrameTimings> {
        self.graph.latest_timings()
    }

    /// The visible counts of the newest path-A frame whose counters have arrived.
    pub fn latest_gpu_counts(&self) -> Option<VisibleCounts> {
        self.readback.latest()
    }

    /// Whether the renderer accumulates frames with temporal anti-aliasing.
    pub fn temporal_aa(&self) -> bool {
        self.config.temporal_aa
    }

    /// Forgets the history of temporal anti-aliasing: the next frame stands alone, as after a
    /// camera cut, and is a TAA cut ([`Self::is_taa_cut`]; it resets the Hi-Z history as well,
    /// docs/STREAMING.md §6.6). The renderer does this itself when the output size or the
    /// debug view changes and when the camera jumps.
    pub fn reset_temporal_history(&mut self) {
        if let Some(history) = &mut self.history {
            history.reset();
        }
    }

    /// Waits until the GPU has finished everything submitted, then takes the timings and
    /// counters that arrived (benchmarks and tests; the frame loop never waits).
    ///
    /// # Errors
    /// [`RenderError::Device`] when the device is lost.
    pub fn wait_for_gpu(&mut self, gpu: &GpuContext) -> Result<(), RenderError> {
        gpu.poll(wgpu::PollType::wait_indefinitely())?;
        self.graph.collect_timings();
        self.readback.collect();
        Ok(())
    }

    /// Renders one frame into `input.target`: uploads within the budget, the object table, the
    /// cull of the draw mode, G-buffer, lighting, tone mapping or the selected debug view,
    /// chunk bounds and the overlay.
    ///
    /// # Errors
    /// [`RenderError::Device`] on a lost device, [`RenderError::Wgpu`] when wgpu rejects the
    /// frame (for example a target of the wrong format), [`RenderError::FrameGraph`] for an
    /// internal sequencing error.
    pub fn render(
        &mut self,
        gpu: &GpuContext,
        input: &FrameInput<'_>,
    ) -> Result<FrameStats, RenderError> {
        self.render_with(gpu, input, None)
    }

    /// Expresses the last rendered camera and object poses in the new render frame.
    /// Supply old F → new F at the previous frame's instant, then submit this frame's
    /// camera and object poses in new F. The TAA history and its jitter stay valid.
    pub fn rebase(&mut self, change: RelativeTransform) {
        if let Some(state) = &mut self.light {
            state.reset = true;
        }
        if let Some(previous) = &mut self.previous {
            previous.camera = previous.camera.rebased(&change);
        }
        self.scene.rebase_previous_poses(&change);
    }

    /// Uploads the 8 KiB body-light table for the displayed eye (§6.7). Supply one
    /// record per drawn slot. `None` and an all-zero table restore legacy lighting.
    /// Invalid lengths, headers or occluder lists leave the current table in effect.
    pub fn set_universe(
        &mut self,
        gpu: &GpuContext,
        data: Option<&[u8]>,
    ) -> Result<(), RenderError> {
        let Some(bytes) = data else {
            self.moon = None;
            self.has_eclipse = false;
            self.scene.universe_lighting = false;
            if let Some(far) = &mut self.far_bodies {
                far.set(None);
            }
            return Ok(());
        };
        let invalid = |reason| VoxelError::InvalidConfig { reason };
        let table = bytemuck::try_pod_read_unaligned::<UniverseData>(bytes)
            .map_err(|_| invalid("universe table must be 8192 bytes"))?;
        let [active, slots, count, map] = table.header;
        if active == 0 {
            if bytes.iter().any(|&b| b != 0) {
                return Err(invalid("inactive universe table must be zero").into());
            }
        } else {
            if active != 1
                || slots >> MAX_LIGHT_SLOTS != 0
                || count > MAX_OCCLUDERS as u32
                || map > 1
            {
                return Err(invalid("invalid universe header").into());
            }
            let exposure = table.exposure_fill[0];
            if !exposure.is_finite() || exposure <= 0. {
                return Err(invalid("universe pre-exposure must be finite and positive").into());
            }
            for (slot, light) in table.lights.iter().enumerate() {
                if slots & (1 << slot) != 0 {
                    let [n, first, second, _] = light.occluders;
                    if n > 2 || (n >= 1 && first >= count) || (n == 2 && second >= count) {
                        return Err(invalid("invalid universe occluder list").into());
                    }
                }
            }
        }
        // The legacy pipeline has no shader reads of binding 5. The next
        // active frame supplies its complete table before drawing.
        if active != 0 {
            let buffer = self
                .buffers
                .universe
                .as_ref()
                .ok_or_else(|| invalid("active lighting requires the universe renderer"))?;
            gpu.queue.write_buffer(buffer, 0, bytes);
        }
        self.has_eclipse = active != 0
            && table
                .lights
                .iter()
                .enumerate()
                .any(|(slot, light)| slots & (1 << slot) != 0 && light.occluders[0] != 0);
        self.scene.universe_lighting = active != 0;
        self.moon = (active != 0
            && slots & 1 != 0
            && table.lights[0].shine_rgb[..3].iter().any(|&v| v > 0.))
        .then_some(table.lights[0].shine_dir);
        #[cfg(feature = "ray-query")]
        {
            self.moon_rgb = if self.moon.is_some() {
                table.lights[0].shine_rgb[..3]
                    .try_into()
                    .expect("three channels")
            } else {
                [0.; 3]
            };
        }
        if let Some(far) = &mut self.far_bodies {
            far.set((active != 0).then_some(&table));
        }
        Ok(())
    }

    /// Records the finite positive multiplier already applied to this frame's radiance (§6.5).
    /// Invalid values leave the previous setting in effect.
    pub fn set_pre_exposure(&mut self, p: f32) {
        if p.is_finite() && p > 0.0 {
            self.pre_exposure = p;
        }
    }

    /// Scene sampled by the last universe composite, before adding the sky.
    /// Read after a successful frame and before the next render or resize.
    pub fn universe_composite_scene(&self) -> Option<&wgpu::TextureView> {
        let physical = self.universe_radiance()?.0;
        let Some(state) = &self.light else {
            return Some(physical);
        };
        composite_scene(physical, state.post_group.as_ref(), state.used_post)
    }

    /// Physical linear scene before E5 post-processing, linear sky, scene
    /// receiver depth (including projected hulls) and pre-exposure. All views
    /// use output pixels. Sample after `render_sky_and_map`, before another frame.
    pub fn universe_radiance(
        &self,
    ) -> Option<(
        &wgpu::TextureView,
        &wgpu::TextureView,
        &wgpu::TextureView,
        f32,
    )> {
        let bindings = self.transient_bindings.as_ref()?;
        bindings.sky.as_ref()?;
        let receiver = self.far_bodies.as_ref().and_then(|far| far.sky_depth());
        let (scene, depth) = self.diagnostic_pair(receiver)?;
        Some((scene, bindings.views.get(6)?, depth, self.pre_exposure))
    }

    /// Whether the last rendered frame recorded the post-TAA `far_terrain` pass (UNIVERSUM §6.6):
    /// the CPU side of that pass's GPU time line, which counts the frames that draw it even when
    /// their timestamps do not arrive (L32 (8)). Read after the frame, before another one.
    pub fn far_terrain_recorded(&self) -> bool {
        self.far_bodies
            .as_ref()
            .is_some_and(|far| far.resolved_terrain)
    }

    /// What the last rendered frame's `far_terrain` pass searched, if it recorded the pass: the
    /// slots it hands over, the pixels of each slot's reach rectangle, of the box around them and
    /// of the hulls' box (UNIVERSUM §8.4, L37 (3)). Read after the frame, before another one.
    pub fn far_terrain_reach(&self) -> Option<&super::far_body::FarTerrainReach> {
        self.far_bodies.as_ref().and_then(|far| far.reach())
    }

    /// Last TAA scene (alpha = T) and corresponding depth, both in output pixels
    /// before `far_terrain`. Sample after the frame for the hand-over diagnostic
    /// (UNIVERSUM §6.6, L32 (8)).
    pub fn taa_resolve(&self) -> Option<(&wgpu::TextureView, &wgpu::TextureView)> {
        self.diagnostic_pair(None)
    }

    fn diagnostic_pair<'a>(
        &'a self,
        receiver: Option<&'a wgpu::TextureView>,
    ) -> Option<(&'a wgpu::TextureView, &'a wgpu::TextureView)> {
        let history = self.history.as_ref()?;
        let bindings = self.transient_bindings.as_ref()?;
        let written = if self.config.temporal_aa {
            history.next ^ 1
        } else {
            history.next
        };
        let scaled = self
            .light
            .as_ref()
            .and_then(|s| s.submitted_scaled.as_ref());
        output_pair(&bindings.views, scaled, &history.views[written], receiver)
    }

    /// Renders a frame with optional HDR, sky and depth-tested output passes (§6.7).
    pub fn render_with(
        &mut self,
        gpu: &GpuContext,
        input: &FrameInput<'_>,
        extras: Option<&mut dyn FrameExtras>,
    ) -> Result<FrameStats, RenderError> {
        self.render_passes(gpu, input, extras, false)
    }

    /// Renders the built-in post-TAA sky and map. The sky's background and additive
    /// splat footprints already clamp their HDR output; neither drawer touches scene HDR.
    pub fn render_sky_and_map(
        &mut self,
        gpu: &GpuContext,
        input: &FrameInput<'_>,
        sky: &mut crate::sky::SkyRenderer,
        map: &mut crate::map::MapOverlay,
    ) -> Result<FrameStats, RenderError> {
        self.render_passes(gpu, input, Some(&mut (sky, map)), true)
    }

    fn render_passes(
        &mut self,
        gpu: &GpuContext,
        input: &FrameInput<'_>,
        extras: Option<&mut dyn FrameExtras>,
        built_in_sky: bool,
    ) -> Result<FrameStats, RenderError> {
        let started = Instant::now();
        if extras.is_some() && self.pipelines.universe.is_none() {
            return Err(VoxelError::InvalidConfig {
                reason: "frame extras require the universe renderer",
            }
            .into());
        }
        let size = (input.target_size.0.max(1), input.target_size.1.max(1));
        let render_size = if let Some(state) = &self.light {
            let shape = state
                .settings
                .render_size(size)
                .map_err(|reason| VoxelError::InvalidConfig { reason })?;
            if shape.0.max(shape.1) > gpu.device.limits().max_texture_dimension_2d {
                return Err(VoxelError::InvalidConfig {
                    reason: "scaled viewport exceeds device limits",
                }
                .into());
            }
            shape
        } else {
            size
        };
        if self.graph.output_size() != size {
            if let Some(state) = &mut self.light {
                state.submitted_scaled = None;
            }
            self.graph.resize(size.0, size.1);
        }
        self.readback.collect();
        let uploads = self.scene.flush_uploads(gpu);
        self.scene.update_fringe(
            gpu,
            input.camera.position,
            self.painted_ground && self.light.is_some(),
        );
        let flush = self.scene.last_flush_cost();
        let aspect = size.0 as f32 / size.1 as f32;
        let debug = self.debug.current();
        let frame_index = self.graph.frames_begun();
        let use_diffuse = self.light.as_ref().is_some_and(|s| {
            s.illumination.soft_half.is_some() && s.debug.is_none() && !self.inspect_next
        });
        if let Some(state) = &self.light {
            let mut uniform = LightFrame::new(state.settings, size, frame_index, state.debug)
                .map_err(|reason| VoxelError::InvalidConfig { reason })?
                .with_live(state.live);
            if use_diffuse {
                uniform.features[0] |= 2;
            }
            uniform.limb[2] = self.emission.to_bits();
            if let Some(settings) = self.ray_settings {
                uniform.limb[3] = settings.range_m.to_bits();
                uniform.shadows[0] = 0;
                uniform.ambient[0] = 0;
                uniform.ambient[1] = 0;
            }
            gpu.queue
                .write_buffer(&state.uniform, 0, bytemuck::bytes_of(&uniform));
        }
        let temporal = self.config.temporal_aa;
        let resolve = temporal || extras.is_some() || self.light.is_some();
        let now = FrameCamera {
            camera: *input.camera,
            aspect,
            jitter: if temporal {
                jitter_ndc(frame_index, render_size)
            } else {
                [0.0, 0.0]
            },
        };
        let prev = self.previous.unwrap_or(now);
        let camera_cut = is_cut(&now, &prev, self.taa_cut_distance);
        // How far the camera moved since the last frame (m), 0 across a cut.
        self.camera_travel = match self.still_travel {
            Some(travel) => travel,
            None if camera_cut => 0.0,
            None => (now.camera.position - prev.camera.position).length() as f32,
        };
        let view_changed = self.last_view != Some(debug);
        // Whether this frame starts the TAA history anew (docs/STREAMING.md §3.3): what
        // `is_taa_cut` told the caller, a reset_temporal_history() since the last frame included.
        let mut taa_cut = false;
        if resolve {
            let resized = self
                .history
                .as_ref()
                .is_none_or(|history| history.size != size);
            if resized {
                self.history = Some(History::new(gpu, size)?);
            }
            if view_changed || camera_cut {
                self.reset_temporal_history();
            }
            taa_cut = temporal
                && self
                    .history
                    .as_ref()
                    .is_some_and(|history| history.frames.is_none());
        }
        self.last_view = Some(debug);
        let mode = self.mode;
        // Two-phase Hi-Z culling: path A only, never in the Holes view (docs/STREAMING.md §6.6).
        let scene_items = self.scene.items_cpu().len() as u32;
        self.hiz_active = if self.hiz_active {
            scene_items >= self.hiz_min_items - self.hiz_min_items / 4
        } else {
            scene_items >= self.hiz_min_items
        };
        let hiz =
            self.hiz_enabled && self.hiz_active && mode == DrawMode::A && debug != DebugView::Holes;
        let mut reset_history = false;
        if hiz {
            if self
                .hiz
                .as_ref()
                .is_none_or(|pyramid| pyramid.size != render_size)
            {
                self.hiz = Some(capture(gpu, "voxel hiz pyramid", |device| {
                    HiZ::new(device, &self.hiz_layouts, render_size)
                })?);
                self.hiz_reset = true;
            }
            // After a resize, a TAA cut (a camera cut, or a reset the caller asked for), a new
            // debug view or a pause of the pyramid, every entry of the history counts as
            // visible again.
            reset_history = self.hiz_reset || camera_cut || view_changed || taa_cut;
            self.hiz_reset = false;
        } else {
            self.hiz_reset = true;
        }
        self.scene.update_objects(gpu, &now, &prev);
        let item_count = self.scene.items_cpu().len() as u32;
        let params = CullParams {
            clock_ms: self.clock_ms,
            two_sided_all: debug == DebugView::Holes,
        };
        let mut cpu_cull_ms = None;
        if mode != DrawMode::A {
            let cull_started = Instant::now();
            self.draw_list.build_with(
                self.scene.items_cpu(),
                self.scene.objects_cpu(),
                self.class_capacity,
                params,
            );
            for class in 0..DRAW_CLASSES {
                let first = u64::from(class * self.class_capacity);
                let args = &self.draw_list.args[class as usize];
                if args.is_empty() {
                    continue;
                }
                if mode == DrawMode::B {
                    gpu.queue.write_buffer(
                        &self.buffers.args,
                        first * 20,
                        bytemuck::cast_slice(args),
                    );
                }
                gpu.queue.write_buffer(
                    &self.buffers.buckets,
                    first * 8,
                    bytemuck::cast_slice(&self.draw_list.buckets[class as usize]),
                );
            }
            cpu_cull_ms = Some(cull_started.elapsed().as_secs_f64() * 1.0e3);
        }
        let uniform = self.frame_uniform(
            input,
            &now,
            render_size,
            item_count,
            frame_index,
            debug,
            hiz,
        );
        if let Some(output) = self
            .light
            .as_ref()
            .and_then(|light| light.output_frame.as_ref())
        {
            let frame = self.frame_uniform(input, &now, size, item_count, frame_index, debug, hiz);
            gpu.queue
                .write_buffer(output, 0, bytemuck::bytes_of(&frame));
        }
        gpu.queue
            .write_buffer(&self.buffers.frame, 0, bytemuck::bytes_of(&uniform));
        if let Some(history) = &self.history
            && resolve
        {
            let base = GpuTaa::new(&now, &prev, history.frames);
            if self.pipelines.universe.is_some() {
                let moving = self
                    .scene
                    .objects_cpu()
                    .iter()
                    .any(|o| o.flags & (1 << 4) != 0);
                let ratio = det::min(
                    f64::from(self.pre_exposure) / f64::from(self.history_exposure),
                    f64::from(f32::MAX),
                ) as f32;
                let taa = GpuTaaFrame {
                    base,
                    exposure: [ratio, f32::from(moving), 0., 0.],
                };
                gpu.queue
                    .write_buffer(&self.buffers.taa, 0, bytemuck::bytes_of(&taa));
            } else {
                gpu.queue
                    .write_buffer(&self.buffers.taa, 0, bytemuck::bytes_of(&base));
            }
        }
        if let Some(overlay) = input.overlay {
            self.overlay.prepare(gpu, overlay, size)?;
        }

        let ids = self.ids;
        let universe = self.pipelines.universe.as_ref();
        let mut frame = self.graph.begin_frame(gpu)?;
        let mut views: Vec<wgpu::TextureView> = [
            ids.albedo,
            ids.normal,
            ids.material,
            ids.depth,
            ids.overdraw,
            ids.hdr,
        ]
        .into_iter()
        .chain(ids.sky)
        .chain(ids.velocity)
        .map(|id| frame.view(id))
        .collect();
        if let Some(history) = self.history.as_ref().filter(|_| resolve) {
            views.extend(history.views.iter().cloned());
        }
        if self
            .transient_bindings
            .as_ref()
            .is_none_or(|bindings| bindings.views != views)
        {
            if let Some(state) = &mut self.light {
                state.post_group = None;
                state.groups = Some(state.resolve.groups(
                    gpu,
                    &self.buffers,
                    &self.layouts.history_sampler,
                    &views,
                )?);
            }
            self.transient_bindings = Some(transient_bindings(
                gpu,
                &self.layouts,
                &ScreenUniforms {
                    frame: &self.buffers.frame,
                    universe: self.buffers.universe.as_ref(),
                    taa: &self.buffers.taa,
                },
                views.clone(),
            )?);
            // The far-body groups bind the replaced views (and the old receiver depth).
            if let Some(far) = &mut self.far_bodies {
                far.release_bindings();
            }
        }
        let bindings = self
            .transient_bindings
            .as_mut()
            .expect("the transient bind groups were created above");
        #[cfg(test)]
        let reference = self.reference_lighting;
        #[cfg(not(test))]
        let reference = false;
        let layered = self.scene.universe_lighting && !reference;
        if layered && self.light.is_none() && universe.is_some_and(|u| u.e4.is_none()) {
            return Err(VoxelError::InvalidConfig {
                reason: "configure E5 before rendering a lit universe",
            }
            .into());
        }
        if (layered || (universe.is_some() && extras.is_some())) && bindings.coverage.is_none() {
            bindings.coverage = Some(capture(gpu, "universe lighting coverage", |device| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some("universe lighting coverage"),
                        size: wgpu::Extent3d {
                            width: render_size.0,
                            height: render_size.1,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Depth32Float,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            })?);
        }
        if self.has_eclipse && bindings.eclipse.is_none() {
            bindings.eclipse = Some(capture(gpu, "eclipse tiles", |device| {
                let tiles = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("8x8 eclipse tiles"),
                    size: 32
                        * u64::from(render_size.0.div_ceil(8))
                        * u64::from(render_size.1.div_ceil(8)),
                    usage: if cfg!(test) {
                        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC
                    } else {
                        wgpu::BufferUsages::STORAGE
                    },
                    mapped_at_creation: false,
                });
                let group = |layout| {
                    bind_group(
                        device,
                        "eclipse tiles",
                        layout,
                        &[tiles.as_entire_binding()],
                    )
                };
                super::pipelines::EclipseTiles {
                    write: group(&self.layouts.eclipse_output),
                    read: group(&self.layouts.eclipse_tiles),
                    buffer: tiles,
                }
            })?);
        }
        let [albedo, normal, material, depth, overdraw, hdr] =
            [0, 1, 2, 3, 4, 5].map(|k| &views[k]);
        let output = self.light.as_ref().and_then(|state| state.output);
        let scaled_views = output
            .map(|ids| [ids.material, ids.depth, ids.receiver, ids.hdr].map(|id| frame.view(id)));
        let output_depth = scaled_views.as_ref().map_or(depth, |v| &v[1]);
        let output_material = scaled_views.as_ref().map_or(material, |v| &v[0]);
        let far_hdr = scaled_views.as_ref().map_or(hdr, |v| &v[3]);
        let mut extras = extras.map(|extra| {
            let history = self
                .history
                .as_ref()
                .expect("frames with extras resolve to history");
            let ctx = ExtrasContext {
                gpu,
                camera: input.camera,
                aspect,
                size,
                render_to_clip: input.camera.render_to_clip(aspect),
                jitter_ndc: now.jitter,
                frame_index,
                clock_ms: self.clock_ms,
                depth: output_depth,
                resolved: &history.views[history.next],
            };
            (extra, ctx)
        });
        if (extras.is_none() || debug != DebugView::Off)
            && let Some(far) = &mut self.far_bodies
        {
            far.skip_frame();
        }
        if let (Some((_, ctx)), Some(far)) = (&extras, &mut self.far_bodies)
            && debug == DebugView::Off
            && let Err(error) = far.prepare(
                gpu,
                input.camera,
                size,
                [
                    ctx.resolved,
                    output_material,
                    output_depth,
                    far_hdr,
                    scaled_views.as_ref().map_or_else(
                        || bindings.coverage.as_ref().expect("E4 receiver depth"),
                        |v| &v[2],
                    ),
                ],
                [
                    self.light
                        .as_ref()
                        .and_then(|s| s.output_frame.as_ref())
                        .unwrap_or(&self.buffers.frame),
                    self.buffers.universe.as_ref().expect("E4 table"),
                ],
                self.scene.light_grids(),
            )
        {
            self.hiz_reset = true;
            return Err(error);
        }
        if let Some((extra, ctx)) = &mut extras {
            // On far_terrain frames `prepare`, `record_sky` and `record_overlay_3d` get its
            // outputs: the receiver depth and the HDR target it writes (§6.7, L32 (7)).
            if let Some(view) = self.far_bodies.as_ref().and_then(|f| f.sky_depth()) {
                ctx.depth = view;
                ctx.resolved = far_hdr;
            }
            if let Err(error) = extra.prepare(gpu, ctx) {
                self.hiz_reset = true;
                return Err(error);
            }
        }

        let mut readback_slot = None;
        if mode == DrawMode::A {
            frame
                .encoder()
                .clear_buffer(&self.buffers.counters, 0, None);
            if reset_history {
                frame.encoder().clear_buffer(&self.buffers.history, 0, None);
            }
            if item_count > 0 {
                let blocks = item_count.div_ceil(CULL_WORKGROUP);
                let mut pass = frame.begin_compute_pass(ids.cull)?;
                pass.set_bind_group(0, &self.cull_bind_group, &[]);
                pass.set_pipeline(&self.pipelines.cull_count);
                pass.dispatch_workgroups(blocks, 1, 1);
                pass.set_pipeline(&self.pipelines.cull_scan);
                pass.dispatch_workgroups(SEGMENTS, 1, 1);
                pass.set_pipeline(&self.pipelines.cull_scatter);
                pass.dispatch_workgroups(blocks, 1, 1);
            }
            readback_slot = self.readback.acquire();
        }
        if let Some(state) = &mut self.light
            && let Some((cull, _)) = state.illumination.shadows
        {
            state.shadows.record_cull(
                gpu,
                &mut frame,
                cull,
                super::shadow::ShadowView {
                    camera: input.camera,
                    lighting: input.lighting,
                    moon: self.moon,
                    item_count,
                    reset: state.reset || camera_cut || taa_cut,
                },
            )?;
        }
        // The count draws of path A cost GPU time per slot of `max_count` on some drivers
        // (about 7.5 ns on the GTX 1080), so they get the scene's bound, not the capacity.
        let bounds = self.scene.draw_bounds();
        let draws = Draws {
            mode,
            buffers: &self.buffers,
            list: &self.draw_list,
            capacity: self.class_capacity,
            max_counts: [0, 1].map(|class: usize| {
                // At most the capacity, which is a u32.
                bounds[class].min(u64::from(self.class_capacity)) as u32
            }),
        };
        // The Holes view draws opaque and fluid items from both sides (docs/STREAMING.md
        // §6.10).
        let class_pipelines = [
            if debug == DebugView::Holes {
                &self.pipelines.gbuffer_holes
            } else {
                &self.pipelines.gbuffer_opaque
            },
            &self.pipelines.gbuffer_cutout,
        ];
        // Low and Medium have no meadow pass. Append the same tree draws
        // to the last block pass so they never enter the Hi-Z pyramid.
        let after_blocks = if ids.plants.is_none() && layered && debug == DebugView::Off {
            self.trees.as_ref().filter(|t| t.drawable())
        } else {
            None
        };
        let gbuffer_pass = |phase: u32, load: bool| {
            let color = |view| {
                if load { loaded(view) } else { cleared(view) }
            };
            (
                [
                    Some(color(albedo)),
                    Some(color(normal)),
                    Some(color(material)),
                    universe.map(|_| color(&views[7])),
                ],
                wgpu::RenderPassDepthStencilAttachment {
                    view: depth,
                    depth_ops: Some(wgpu::Operations {
                        load: if load {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(0.0)
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                },
                phase,
            )
        };
        {
            let (colors, depth_attachment, phase) = gbuffer_pass(0, false);
            let mut pass = frame.begin_render_pass(
                ids.gbuffer,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &colors[..3 + usize::from(universe.is_some())],
                    depth_stencil_attachment: Some(depth_attachment),
                    ..Default::default()
                },
            )?;
            draws.bind(
                &mut pass,
                &self.geometry_bind_group,
                &self.texture_bind_group,
            );
            for class in 0..DRAW_CLASSES {
                pass.set_pipeline(class_pipelines[class as usize]);
                draws.record(&mut pass, class, phase);
            }
            if !hiz && let Some(trees) = after_blocks {
                trees.draw(&mut pass, None);
            }
        }
        if hiz && let Some(pyramid) = &mut self.hiz {
            let layouts = &self.hiz_layouts;
            let depth_group = capture(gpu, "voxel hiz depth group", |device| {
                pyramid.depth_group(device, layouts, depth).clone()
            })?;
            {
                let mut pass = frame.begin_compute_pass(ids.hiz)?;
                pyramid.encode(
                    &mut pass,
                    [&self.pipelines.hiz_depth, &self.pipelines.hiz_reduce],
                    &depth_group,
                );
            }
            if item_count > 0 {
                let blocks = item_count.div_ceil(CULL_WORKGROUP);
                let mut pass = frame.begin_compute_pass(ids.cull_late)?;
                pass.set_bind_group(0, &self.cull_bind_group, &[]);
                pass.set_bind_group(1, &pyramid.cull_group, &[]);
                pass.set_pipeline(&self.pipelines.cull_count_late);
                pass.dispatch_workgroups(blocks, 1, 1);
                pass.set_pipeline(&self.pipelines.cull_scan);
                pass.dispatch_workgroups(SEGMENTS, 1, 1);
                pass.set_pipeline(&self.pipelines.cull_scatter_late);
                pass.dispatch_workgroups(blocks, 1, 1);
            }
            let (colors, depth_attachment, phase) = gbuffer_pass(1, true);
            let mut pass = frame.begin_render_pass(
                ids.gbuffer_late,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &colors[..3 + usize::from(universe.is_some())],
                    depth_stencil_attachment: Some(depth_attachment),
                    ..Default::default()
                },
            )?;
            draws.bind(
                &mut pass,
                &self.geometry_bind_group,
                &self.texture_bind_group,
            );
            for class in 0..DRAW_CLASSES {
                pass.set_pipeline(class_pipelines[class as usize]);
                draws.record(&mut pass, class, phase);
            }
            if let Some(trees) = after_blocks {
                trees.draw(&mut pass, None);
            }
        }
        if let (Some(id), Some(plants)) = (ids.plants, &self.plants)
            && (plants.drawable() || self.trees.as_ref().is_some_and(Trees::drawable))
            && layered
            && debug == DebugView::Off
        {
            let (colors, depth_attachment, _) = gbuffer_pass(1, true);
            let mut pass = frame.begin_render_pass(
                id,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &colors,
                    depth_stencil_attachment: Some(depth_attachment),
                    ..Default::default()
                },
            )?;
            pass.set_bind_group(0, &self.geometry_bind_group, &[]);
            pass.set_bind_group(1, &self.texture_bind_group, &[]);
            if plants.drawable() {
                plants.draw(&mut pass, &self.buffers.indices);
            }
            if let Some(trees) = &self.trees {
                trees.draw(&mut pass, None);
            }
        }
        let record_overdraw = |mut pass: wgpu::RenderPass<'_>| {
            draws.bind(
                &mut pass,
                &self.geometry_bind_group,
                &self.texture_bind_group,
            );
            pass.set_pipeline(&self.pipelines.overdraw);
            for phase in 0..if hiz { 2 } else { 1 } {
                for class in 0..DRAW_CLASSES {
                    draws.record(&mut pass, class, phase);
                }
            }
        };
        if debug == DebugView::Overdraw && universe.is_none() {
            record_overdraw(frame.begin_render_pass(
                ids.overdraw_pass,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(cleared(overdraw))],
                    ..Default::default()
                },
            )?);
        }
        if let Some(state) = &self.light
            && let Some((_, maps)) = state.illumination.shadows
        {
            state.shadows.record_with_trees(
                &mut frame,
                maps,
                &self.geometry_bind_group,
                &self.texture_bind_group,
                &self.buffers.indices,
                self.trees.as_ref(),
            )?;
        }
        let eclipse_groups = bindings.eclipse.as_ref().filter(|_| self.has_eclipse);
        if let Some(tiles) = eclipse_groups {
            let mut pass = frame.begin_compute_pass(ids.eclipse.expect("universe pass"))?;
            pass.set_pipeline(&universe.expect("universe pass").eclipse);
            pass.set_bind_group(0, &bindings.lighting, &[]);
            pass.set_bind_group(1, &tiles.write, &[]);
            pass.dispatch_workgroups(render_size.0.div_ceil(64), render_size.1.div_ceil(64), 1);
        }
        let light_debug = self.light.as_ref().is_some_and(|s| s.debug.is_some());
        let mut aerial = None;
        if let Some(state) = &mut self.light
            && layered
        {
            let work = state.illumination;
            let reset = state.reset || camera_cut || taa_cut;
            if let Some(pass) = work.clipmap {
                state.clipmap.record(
                    gpu,
                    &mut frame,
                    pass,
                    super::clipmap::ClipmapView {
                        camera: input.camera,
                        lighting: input.lighting,
                        item_count,
                        dirty: uploads.chunks > 0 || flush.item_write_bytes > 0,
                        reset,
                        emission: self.emission,
                    },
                )?;
            }
            let sky = frame.view(work.sky);
            let contact = if let Some((pass, target)) = work.contact {
                let mask = frame.view(target);
                let masks = state.masks.as_mut().ok_or(VoxelError::InvalidConfig {
                    reason: "contact pass missing on query device",
                })?;
                masks.contact.record(
                    gpu,
                    &mut frame,
                    pass,
                    super::shadow::ContactInputs {
                        frame: &self.buffers.frame,
                        light: &state.uniform,
                        shadow: work.shadows.map(|_| &state.shadows.uniform),
                        normal,
                        material,
                        depth,
                        target: &mask,
                    },
                )?;
                mask
            } else {
                // This binding is unused for zero steps, reuse an existing float view.
                sky.clone()
            };
            let ao = if let Some((pass, target)) = work.gtao {
                let mask = frame.view(target);
                let masks = state.masks.as_mut().ok_or(VoxelError::InvalidConfig {
                    reason: "GTAO pass missing on query device",
                })?;
                masks.gtao.record(
                    gpu,
                    &mut frame,
                    pass,
                    super::gtao::GtaoInputs {
                        frame: &self.buffers.frame,
                        light: &state.uniform,
                        taa: &self.buffers.taa,
                        normal,
                        material,
                        depth,
                        velocity: &views[7],
                        target: &mask,
                        reset,
                    },
                )?;
                mask
            } else {
                sky.clone()
            };
            #[cfg(feature = "ray-query")]
            let (contact, ao) = if let Some(settings) = self.ray_settings {
                use crate::ray_query::{RayInputs, RayPasses, RayUniform, RayWork};
                let [build, shadows, diffuse] = work.rt.expect("ray passes");
                let [raw_shadow, raw_diffuse] = work.rt_views.expect("ray targets");
                let moon = self.moon.unwrap_or([0.; 4]);
                let [red, green, blue] = self.moon_rgb.map(|v| v * self.pre_exposure);
                let params = RayUniform {
                    moon,
                    moon_emission: [red, green, blue, self.emission * self.pre_exposure],
                    sampling: [0., 0., input.lighting.sun_angular_radius, 0.],
                    control: [0; 4],
                };
                let resident = self.scene.ray_meshes(self.clock_ms, self.cube_sea_radius);
                let output = self.queries.as_mut().expect("query device").record(
                    gpu,
                    &mut frame,
                    RayPasses {
                        build,
                        shadows: (shadows, raw_shadow),
                        diffuse: (diffuse, raw_diffuse),
                    },
                    RayWork {
                        resident: &resident,
                        eye: input.camera.position,
                        frame: frame_index,
                        budget: 64,
                        settings,
                    },
                    RayInputs {
                        frame: &self.buffers.frame,
                        taa: &self.buffers.taa,
                        depth,
                        normal,
                        velocity: &views[7],
                        materials: &self.materials,
                        params,
                        reset,
                    },
                )?;
                self.ray_bytes = output.bytes;
                (output.shadows, output.diffuse)
            } else {
                (contact, ao)
            };
            let scatter = frame.view(work.scatter);
            let transmission = frame.view(work.transmission);
            state.atmosphere.record(
                gpu,
                &mut frame,
                work.atmosphere,
                work.limb,
                crate::atmosphere::AtmosphereInputs {
                    froxels: crate::atmosphere::FroxelFrame {
                        size: state.settings.froxels,
                        previous_clip: prev.render_to_clip().as_mat4().to_cols_array_2d(),
                        eye_delta: (now.camera.position - prev.camera.position)
                            .as_vec3()
                            .to_array(),
                        // The Hi-Z history also restarts with a pyramid of a new size,
                        // which says nothing about the air.
                        cut: reset || view_changed,
                    },
                    shadows: &state.shadows,
                    universe: self.buffers.universe.as_ref().expect("universe renderer"),
                    frame: &self.buffers.frame,
                    light: &state.uniform,
                    medium: self.medium,
                    depth,
                    scatter: &scatter,
                    transmission: &transmission,
                    sky_view: &sky,
                },
            )?;
            let diffuse = work.soft_half.filter(|_| use_diffuse).map(|(id, target)| {
                (
                    id,
                    self.soft_half.as_ref().expect("prepared diffuse pass"),
                    frame.view(target),
                )
            });
            state.shading.bind(
                gpu,
                &state.uniform,
                &state.shadows,
                &state.clipmap,
                [
                    contact,
                    sky,
                    scatter,
                    transmission.clone(),
                    ao,
                    state.atmosphere.table_view().clone(),
                    state.atmosphere.cloud_view().clone(),
                ],
                diffuse
                    .as_ref()
                    .map(|(_, pipeline, view)| (*pipeline, view.clone())),
            )?;
            if let Some((id, pipeline, _)) = diffuse {
                let mut pass = frame.begin_compute_pass(id)?;
                pass.set_pipeline(&pipeline.pipeline);
                pass.set_bind_group(0, &bindings.lighting, &[]);
                pass.set_bind_group(3, state.shading.source_bindings(), &[]);
                pass.dispatch_workgroups(render_size.0.div_ceil(16), render_size.1.div_ceil(16), 1);
            }
            state.reset = false;
            aerial = Some(transmission);
        }
        {
            let mut output = cleared(hdr);
            output.ops.load = wgpu::LoadOp::Clear(wgpu::Color {
                r: 60_000.,
                g: 60_000.,
                b: 60_000.,
                a: 0.,
            });
            let mut pass = frame.begin_render_pass(
                ids.lighting,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(output)],
                    depth_stencil_attachment: bindings.coverage.as_ref().filter(|_| layered).map(
                        |view| wgpu::RenderPassDepthStencilAttachment {
                            view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.),
                                store: wgpu::StoreOp::Discard,
                            }),
                            stencil_ops: None,
                        },
                    ),
                    ..Default::default()
                },
            )?;
            let e5 = self.light.as_ref().filter(|_| layered);
            let variants = e5
                .map(|state| &state.shading.variants)
                .or_else(|| universe.and_then(|u| u.e4.as_ref()));
            let lighting = if self.scene.universe_lighting {
                &variants.expect("universe lighting configured")[usize::from(self.has_eclipse)][0]
            } else {
                &self.pipelines.lighting
            };
            if let Some(state) = e5 {
                pass.set_pipeline(&state.shading.variants[usize::from(self.has_eclipse)][1]);
                pass.set_bind_group(3, state.shading.bindings(), &[]);
            } else if layered {
                pass.set_pipeline(
                    &variants.expect("E4 lighting configured")[usize::from(self.has_eclipse)][1],
                );
            } else {
                pass.set_pipeline(lighting);
            }
            pass.set_bind_group(0, &bindings.lighting, &[]);
            if let Some(tiles) = eclipse_groups {
                pass.set_bind_group(2, &tiles.read, &[]);
            }
            // The relief of the ground map.
            pass.set_bind_group(1, &self.texture_bind_group, &[]);
            pass.draw(0..3, 0..1);
            if layered {
                pass.set_pipeline(lighting);
                pass.draw(0..3, 0..1);
            }
        }
        // Temporal anti-aliasing: resolve into the history texture `next`, which the composite
        // pass then tone-maps.
        if !built_in_sky && let Some((extra, ctx)) = &mut extras {
            // Before TAA the hook gets the scene depth and this frame's TAA destination, also
            // on far_terrain frames: their outputs are written after TAA, and the HDR target
            // is this pass's attachment (§6.7, L32 (7)).
            let history = self
                .history
                .as_ref()
                .expect("frames with extras resolve to history");
            let lit = ExtrasContext {
                size: render_size,
                depth,
                resolved: &history.views[history.next],
                ..*ctx
            };
            let mut pass = frame.begin_render_pass(
                ids.after_lighting.expect("universe pass"),
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(loaded(hdr))],
                    ..Default::default()
                },
            )?;
            extra.record_after_lighting(&mut pass, &lit);
            limit_hdr(
                &mut pass,
                &universe.expect("universe pass").limit_hdr,
                render_size,
            );
        }
        let mut composite_group = &bindings.composite;
        let mut used_post = false;
        let mut post_source = hdr;
        let resolved = match (&self.history, &bindings.temporal) {
            (Some(history), Some(groups)) if resolve => {
                let written = history.next;
                let (resolve, composite) = &groups[written];
                let attachments = [
                    Some(cleared(&history.views[written])),
                    scaled_views.as_ref().map(|v| cleared(&v[0])),
                ];
                let mut pass = frame.begin_render_pass(
                    ids.taa,
                    &wgpu::RenderPassDescriptor {
                        color_attachments: &attachments[..1 + usize::from(output.is_some())],
                        depth_stencil_attachment: scaled_views.as_ref().map(|v| {
                            wgpu::RenderPassDepthStencilAttachment {
                                view: &v[1],
                                depth_ops: Some(wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(0.),
                                    store: wgpu::StoreOp::Store,
                                }),
                                stencil_ops: None,
                            }
                        }),
                        ..Default::default()
                    },
                )?;
                if let Some(state) = &self.light {
                    pass.set_pipeline(if output.is_some() {
                        &state.resolve.scaled
                    } else {
                        &state.resolve.native
                    });
                    pass.set_bind_group(
                        0,
                        &state.groups.as_ref().expect("E5 resolve prepared")[written],
                        &[],
                    );
                } else {
                    pass.set_pipeline(&self.pipelines.taa);
                    pass.set_bind_group(0, resolve, &[]);
                }
                pass.draw(0..3, 0..1);
                composite_group = composite;
                post_source = &history.views[written];
                true
            }
            _ => false,
        };
        if debug == DebugView::Overdraw && universe.is_some() {
            record_overdraw(frame.begin_render_pass(
                ids.overdraw_pass,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(cleared(overdraw))],
                    ..Default::default()
                },
            )?);
        }
        if let Some((extra, ctx)) = &mut extras {
            // Lighting already prepared the group's atmosphere and cloud inputs.
            let shading = self
                .light
                .as_ref()
                .filter(|_| layered)
                .map(|state| state.shading.bindings());
            if let Some(far) = &self.far_bodies
                && far.resolved_terrain
            {
                let mut pass = frame.begin_render_pass(
                    ids.far_terrain.expect("universe pass"),
                    &wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(cleared(far_hdr))],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: ctx.depth,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(0.),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        ..Default::default()
                    },
                )?;
                far.record_terrain(&mut pass, shading);
                composite_group = &bindings.composite;
                post_source = far_hdr;
            }
            if let Some(state) = &self.light
                && extra.uses_sky_bins()
            {
                let mut pass = frame.begin_compute_pass(state.illumination.bins)?;
                extra.record_sky_bins(&mut pass, ctx);
            }
            let mut pass = frame.begin_render_pass(
                ids.sky_layer.expect("universe pass"),
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(cleared(&views[6]))],
                    ..Default::default()
                },
            )?;
            extra.record_sky(&mut pass, ctx);
            if let Some(far) = &self.far_bodies {
                far.record(&mut pass, built_in_sky, shading);
            }
            if !built_in_sky {
                limit_hdr(&mut pass, &universe.expect("universe pass").limit_hdr, size);
            }
        }
        if std::mem::take(&mut self.inspect_next)
            && layered
            && let (Some(inspector), Some(state)) = (&self.inspector, &self.light)
        {
            let mut captured = inspector.record(
                gpu,
                frame.encoder(),
                post_source,
                [&bindings.lighting, state.shading.bindings()],
                size,
                self.pre_exposure,
            )?;
            captured.jitter = now.jitter;
            captured.render_size = render_size;
            captured.scaled_resolve = output.is_some();
            self.inspection = Some(captured);
        }
        if let Some(state) = &mut self.light
            && debug == DebugView::Off
            && !light_debug
        {
            use wgpu::BindingResource::TextureView as View;
            let post = frame.view(state.post);
            if let Some(pass) = state.illumination.exposure {
                state
                    .meter
                    .set_clipmap(Some((&state.clipmap.uniform, &state.clipmap.volume)));
                state.meter.record(
                    gpu,
                    &mut frame,
                    pass,
                    post_source,
                    state.exposure_input.take(),
                )?;
            }
            let bloom = if let Some((pass, target)) = state.bloom {
                state
                    .glow
                    .record(gpu, &mut frame, pass, post_source, target)?;
                Some(frame.view(target))
            } else {
                None
            };
            let inputs = crate::post::SoftInputs {
                light: &state.uniform,
                scene: post_source,
                albedo,
                material,
                depth,
                aerial: aerial.as_ref(),
                bloom: bloom.as_ref(),
                target: &post,
            };
            let mut settings = crate::post::SoftSettings::new(self.pre_exposure);
            settings.haze = state.settings.haze_blur && self.allow_haze;
            settings.local_rod_weight = state.local_rod_weight;
            state
                .process
                .record(gpu, &mut frame, state.soft, inputs, settings)?;
            if state
                .post_group
                .as_ref()
                .is_none_or(|(view, _)| view != &post)
            {
                let group = capture(gpu, "E5 post composite", |device| {
                    bind_group(
                        device,
                        "E5 post composite",
                        &self.layouts.composite,
                        &[
                            self.buffers.frame.as_entire_binding(),
                            View(&post),
                            View(albedo),
                            View(normal),
                            View(depth),
                            View(overdraw),
                        ],
                    )
                })?;
                state.post_group = Some((post, group));
            }
            composite_group = &state.post_group.as_ref().expect("post target bound").1;
            used_post = true;
        }
        {
            let mut pass = frame.begin_render_pass(
                ids.composite,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(cleared(input.target))],
                    ..Default::default()
                },
            )?;
            // These diagnostics already contain the receiver value or background T.
            // Adding the sky would paint stars and the sun into the diagnostic itself.
            let universe_debug = matches!(
                debug,
                DebugView::BodySlot | DebugView::Eclipse | DebugView::Transmittance
            );
            if extras.is_some() && !universe_debug && !light_debug {
                pass.set_pipeline(&universe.expect("universe pass").composite_sky);
                pass.set_bind_group(1, bindings.sky.as_ref().expect("universe sky"), &[]);
            } else {
                pass.set_pipeline(&self.pipelines.composite);
            }
            pass.set_bind_group(0, composite_group, &[]);
            pass.draw(0..3, 0..1);
        }
        if debug == DebugView::ChunkBounds && item_count > 0 {
            let mut pass = frame.begin_render_pass(
                ids.bounds,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(loaded(input.target))],
                    ..Default::default()
                },
            )?;
            pass.set_pipeline(&self.pipelines.bounds);
            pass.set_bind_group(0, &self.geometry_bind_group, &[]);
            pass.draw(0..24, 0..item_count);
        }
        if let Some((extra, ctx)) = extras {
            let mut pass = frame.begin_render_pass(
                ids.overlay_3d.expect("universe pass"),
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(loaded(input.target))],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: output_depth,
                        depth_ops: None,
                        stencil_ops: None,
                    }),
                    ..Default::default()
                },
            )?;
            extra.record_overlay_3d(&mut pass, &ctx);
        }
        if input.overlay.is_some() {
            let mut pass = frame.begin_render_pass(
                ids.overlay,
                &wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(loaded(input.target))],
                    ..Default::default()
                },
            )?;
            self.overlay.draw(&mut pass);
        }
        if let Some(slot) = readback_slot {
            self.readback
                .encode(frame.encoder(), &self.buffers.counters, slot);
        }
        if self.depth_requested {
            let texture = frame.texture(output.map_or(ids.depth, |ids| ids.depth));
            self.pending_depth = Some(encode_depth_copy(gpu, frame.encoder(), &texture, size)?);
            self.depth_requested = false;
        }
        frame.submit()?;
        if let Some(state) = &mut self.light {
            state.used_post = used_post;
            state.submitted_scaled = scaled_views;
        }
        if let Some(slot) = readback_slot {
            self.readback.submitted(slot, frame_index);
        }
        if resolved
            && temporal
            && let Some(history) = &mut self.history
        {
            history.advance();
            self.history_exposure = self.pre_exposure;
        }
        self.previous = Some(now);
        self.scene.commit_poses();

        let scene = self.scene.stats();
        let visible = match mode {
            DrawMode::A => self.readback.latest(),
            DrawMode::B | DrawMode::Direct => Some(VisibleCounts {
                frame: frame_index,
                draws: [self.draw_list.draws(0), self.draw_list.draws(1)],
                late_draws: [0, 0],
                quads: self.draw_list.visible_quads,
                in_frustum_items: self.draw_list.in_frustum_items,
                early_items: self.draw_list.drawn_items,
                hiz_culled_items: 0,
            }),
        };
        Ok(FrameStats {
            frame: frame_index,
            taa_cut,
            mode,
            objects: scene.objects,
            chunks: scene.chunks,
            draw_items: item_count,
            visible,
            cpu_cull_ms,
            cpu_frame_ms: started.elapsed().as_secs_f64() * 1.0e3,
            uploads,
            hiz,
            early_draws: visible.map(|counts| counts.draws),
            late_draws: visible.map(|counts| counts.late_draws),
            in_frustum_items: visible.map(|counts| counts.in_frustum_items),
            hiz_culled_items: visible.map(|counts| counts.hiz_culled_items),
            upload_ms: flush.upload_ms,
            item_write_bytes: flush.item_write_bytes,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn frame_uniform(
        &self,
        input: &FrameInput<'_>,
        now: &FrameCamera,
        size: (u32, u32),
        item_count: u32,
        frame_index: u64,
        debug: DebugView,
        hiz: bool,
    ) -> GpuFrame {
        let aspect = size.0 as f32 / size.1 as f32;
        // With this frame's jitter: the lighting pass reconstructs the points the G-buffer
        // pass rasterised.
        let render_to_clip = now.render_to_clip();
        let clip_to_render = render_to_clip.inverse();
        let light = input.lighting;
        let rgb = |v: cp_core::math::Vec3| [v.x, v.y, v.z, 0.0];
        let rgbw = |v: cp_core::math::Vec3, w: f32| [v.x, v.y, v.z, w];
        let (width, height) = (size.0 as f32, size.1 as f32);
        // Pixels per metre across the view ray at 1 m depth; `y_axis.y` is 1 / tan(fov_y / 2).
        let focal_px = 0.5 * height * input.camera.projection(aspect).y_axis.y;
        let (texture_width, texture_height) = self.albedo.size();
        let sun = light.sun_direction.normalize_or(cp_core::math::Vec3::Y);
        let up = light.up.normalize_or(cp_core::math::Vec3::Y);
        let altitude = input.camera.position.dot(up.as_dvec3()) - f64::from(light.fog_base);
        let anchor = cloud_anchor(input.camera.position);
        let temporal = self.config.temporal_aa;
        GpuFrame {
            render_to_clip: render_to_clip.as_mat4().to_cols_array_2d(),
            clip_to_render: clip_to_render.as_mat4().to_cols_array_2d(),
            sun_direction: [sun.x, sun.y, sun.z, det::cos(light.sun_angular_radius)],
            sun_color: rgbw(light.sun_color, self.cloud_opacity),
            sky_zenith: rgbw(light.sky_zenith, now.jitter[0]),
            sky_horizon: rgbw(light.sky_horizon, now.jitter[1]),
            ground: rgbw(
                light.ground,
                ground_light_tag(
                    self.painted_ground,
                    self.light.as_ref().is_some_and(|s| s.airless_eye),
                ),
            ),
            up: rgbw(up, if hiz { 1.0 } else { 0.0 }),
            tints: light.tints.map(rgb),
            viewport: [width, height, 1.0 / width, 1.0 / height],
            light: [
                light.exposure,
                light.ambient,
                light.fog_density,
                cp_core::math::Z_NEAR,
            ],
            cull: [
                item_count,
                item_count.div_ceil(CULL_WORKGROUP),
                self.scratch.max_blocks,
                self.class_capacity,
            ],
            scratch: [
                self.scratch.block_base,
                self.scratch.total_base,
                // The dither pattern only needs the low bits.
                frame_index as u32,
                self.clock_ms,
            ],
            mode: [
                debug.shader_value(),
                self.mode.shader_value(),
                u32::from(self.config.target_format.is_srgb()),
                self.ground.mode,
            ],
            raster: [
                // Texture sides are at most the device's 2D limit, exact in f32.
                texture_width as f32,
                texture_height as f32,
                focal_px,
                self.edge_overlap_px,
            ],
            sky_sunset: rgbw(light.sky_sunset, self.space),
            atmosphere: [
                light.fog_falloff,
                altitude as f32,
                light.horizon_fade[0],
                light.horizon_fade[1],
            ],
            anchor: [
                anchor.x,
                anchor.y,
                anchor.z,
                if temporal {
                    1.0 + det::clamp(self.camera_travel, 0.0, 1.0e4)
                } else {
                    0.0
                },
            ],
            ground_map: self.ground.uniform,
            sky_light: [
                light.sky_light.x,
                light.sky_light.y,
                light.sky_light.z,
                light.sky_gain,
            ],
            ground_view: {
                let mut view = self.ground.view_uniform(input.camera.position.to_array());
                // Exact in f32 (0..=16).
                view[3] = self.uniform_dither as f32;
                view
            },
            body: [
                input.camera.position.x as f32,
                input.camera.position.y as f32,
                input.camera.position.z as f32,
                self.cube_sea_radius,
            ],
        }
    }

    /// Sets the edge overlap of the quads in pixels (0 shows the cracks the overlap closes).
    #[cfg(test)]
    pub(crate) fn set_edge_overlap_px(&mut self, pixels: f32) {
        self.edge_overlap_px = pixels;
    }

    /// The GPU's draw lists of the last path-A frame and the CPU's for the same items, read
    /// back for tests: `(gpu, cpu)` per class as `(args, buckets)`.
    #[cfg(test)]
    pub(crate) fn read_back_draw_lists(
        &mut self,
        gpu: &GpuContext,
    ) -> Result<DrawListPair, RenderError> {
        let counters: Vec<u32> = read_words(gpu, &self.buffers.counters, 0, COUNTER_WORDS as u64)?;
        let mut gpu_lists = Vec::new();
        for class in 0..DRAW_CLASSES {
            let draws = u64::from(counters[class as usize]);
            let first = u64::from(class * self.class_capacity);
            let args = read_words(gpu, &self.buffers.args, first * 5, draws * 5)?;
            let buckets = read_words(gpu, &self.buffers.buckets, first * 2, draws * 2)?;
            gpu_lists.push((args, buckets));
        }
        self.draw_list.build_with(
            self.scene.items_cpu(),
            self.scene.objects_cpu(),
            self.class_capacity,
            CullParams {
                clock_ms: self.clock_ms,
                two_sided_all: self.debug.current() == DebugView::Holes,
            },
        );
        let cpu_lists = (0..DRAW_CLASSES as usize)
            .map(|class| {
                let args: Vec<u32> = bytemuck::cast_slice(&self.draw_list.args[class]).to_vec();
                let buckets: Vec<u32> =
                    bytemuck::cast_slice(&self.draw_list.buckets[class]).to_vec();
                (args, buckets)
            })
            .collect();
        Ok(DrawListPair {
            gpu: gpu_lists,
            cpu: cpu_lists,
            gpu_quads: u64::from(counters[super::layout::COUNTER_QUADS]),
            cpu_quads: self.draw_list.visible_quads,
        })
    }
}

#[cfg(test)]
impl VoxelRenderer {
    /// Runs the scan dispatch alone over `block_sums[segment][block]` (every row of the same
    /// length, at most the scratch layout's blocks per row) and returns the exclusive prefix
    /// sums per segment and the segment totals, as the GPU computed them.
    pub(crate) fn run_scan(
        &mut self,
        gpu: &GpuContext,
        block_sums: &[Vec<u32>],
    ) -> Result<(Vec<Vec<u32>>, Vec<u32>), RenderError> {
        let blocks = block_sums[0].len() as u32;
        assert!(blocks <= self.scratch.max_blocks && block_sums.len() == SEGMENTS as usize);
        let row_offset =
            |segment: u32| u64::from(self.scratch.block_base + segment * self.scratch.max_blocks);
        for (segment, row) in (0..).zip(block_sums) {
            gpu.queue.write_buffer(
                &self.buffers.scratch,
                row_offset(segment) * 4,
                bytemuck::cast_slice(row),
            );
        }
        let uniform = GpuFrame {
            cull: [0, blocks, self.scratch.max_blocks, self.class_capacity],
            scratch: [self.scratch.block_base, self.scratch.total_base, 0, 0],
            ..GpuFrame::default()
        };
        gpu.queue
            .write_buffer(&self.buffers.frame, 0, bytemuck::bytes_of(&uniform));
        capture(gpu, "test scan", |device| {
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_bind_group(0, &self.cull_bind_group, &[]);
                pass.set_pipeline(&self.pipelines.cull_scan);
                pass.dispatch_workgroups(SEGMENTS, 1, 1);
            }
            gpu.queue.submit([encoder.finish()]);
        })?;
        let mut rows = Vec::new();
        for segment in 0..SEGMENTS {
            rows.push(read_words(
                gpu,
                &self.buffers.scratch,
                row_offset(segment),
                u64::from(blocks),
            )?);
        }
        let totals = read_words(
            gpu,
            &self.buffers.scratch,
            u64::from(self.scratch.total_base),
            u64::from(SEGMENTS),
        )?;
        Ok((rows, totals))
    }
}

#[cfg(test)]
impl VoxelRenderer {
    /// The per-item history of Hi-Z culling as the GPU holds it (tests only).
    pub(crate) fn read_hiz_history(&self, gpu: &GpuContext) -> Result<Vec<u32>, RenderError> {
        let items = self.scene.items_cpu().len() as u64;
        read_words(gpu, &self.buffers.history, 0, items)
    }

    /// The draw items as the GPU holds them (tests only).
    pub(crate) fn read_items(&self, gpu: &GpuContext) -> Result<Vec<GpuDrawItem>, RenderError> {
        let items = self.scene.items_cpu().len() as u64;
        let words = read_words(gpu, self.scene.items_buffer(), 0, items * 16)?;
        Ok(bytemuck::cast_slice(&words).to_vec())
    }
}

/// The draw lists of both sides, for tests.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct DrawListPair {
    pub(crate) gpu: Vec<(Vec<u32>, Vec<u32>)>,
    pub(crate) cpu: Vec<(Vec<u32>, Vec<u32>)>,
    pub(crate) gpu_quads: u64,
    pub(crate) cpu_quads: u64,
}

/// Reads `words` u32 from `buffer` at word `first` (blocking; tests only).
#[cfg(test)]
pub(crate) fn read_words(
    gpu: &GpuContext,
    buffer: &wgpu::Buffer,
    first: u64,
    words: u64,
) -> Result<Vec<u32>, RenderError> {
    if words == 0 {
        return Ok(Vec::new());
    }
    let staging = capture(gpu, "test read-back", |device| {
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test read-back"),
            size: words * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_buffer_to_buffer(buffer, first * 4, &staging, 0, words * 4);
        gpu.queue.submit([encoder.finish()]);
        staging
    })?;
    let (sender, receiver) = std::sync::mpsc::channel();
    staging.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = sender.send(result);
    });
    gpu.poll(wgpu::PollType::wait_indefinitely())?;
    match receiver.try_recv() {
        Ok(Ok(())) => {}
        _ => {
            return Err(RenderError::Readback {
                what: "test buffer".to_owned(),
                reason: "mapping failed".to_owned(),
            });
        }
    }
    let words: Vec<u32> = {
        let bytes = staging
            .get_mapped_range(..)
            .map_err(|error| RenderError::Readback {
                what: "test buffer".to_owned(),
                reason: error.to_string(),
            })?;
        bytemuck::cast_slice(&bytes).to_vec()
    };
    staging.unmap();
    Ok(words)
}

/// What the voxel draws of a pass need.
struct Draws<'a> {
    mode: DrawMode,
    buffers: &'a FrameBuffers,
    list: &'a DrawList,
    /// Draw slots per class.
    capacity: u32,
    /// `max_count` of the count draws of path A, per class.
    max_counts: [u32; 2],
}

impl Draws<'_> {
    fn bind(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        geometry: &wgpu::BindGroup,
        textures: &wgpu::BindGroup,
    ) {
        pass.set_bind_group(0, geometry, &[]);
        pass.set_bind_group(1, textures, &[]);
        pass.set_vertex_buffer(0, self.buffers.buckets.slice(..));
        pass.set_index_buffer(self.buffers.indices.slice(..), wgpu::IndexFormat::Uint32);
    }

    /// The draws of `class` of culling phase `phase` (0 early or the only one, 1 late; path A
    /// only) in the pass's current pipeline.
    fn record(&self, pass: &mut wgpu::RenderPass<'_>, class: u32, phase: u32) {
        let first_slot = (phase * DRAW_CLASSES + class) * self.capacity;
        let args_offset = u64::from(first_slot) * 20;
        match self.mode {
            DrawMode::A => {
                let max_count = self.max_counts[class as usize];
                if max_count > 0 {
                    pass.multi_draw_indexed_indirect_count(
                        &self.buffers.args,
                        args_offset,
                        &self.buffers.counters,
                        u64::from(phase * COUNTER_LATE_DRAWS as u32 + class) * 4,
                        max_count,
                    );
                }
            }
            DrawMode::B => {
                // wgpu's indirect validation issues one draw even for a count of zero.
                let count = self.list.draws(class);
                if count > 0 {
                    pass.multi_draw_indexed_indirect(&self.buffers.args, args_offset, count);
                }
            }
            DrawMode::Direct => {
                for (position, args) in (0..).zip(&self.list.args[class as usize]) {
                    let slot = first_slot + position;
                    pass.draw_indexed(0..args.index_count, 0, slot..slot + 1);
                }
            }
        }
    }
}

/// The bind group of the G-buffer pass's textures: the block textures and the ground map,
/// each with its sampler, and the ground map's relief (with the ground map's sampler), which
/// the lighting pass binds as well.
fn texture_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    albedo: &TextureArray,
    [block_sampler, ground_sampler]: [&wgpu::Sampler; 2],
    ground: &GroundTexture,
) -> wgpu::BindGroup {
    let mut resources = vec![
        wgpu::BindingResource::TextureView(albedo.view()),
        wgpu::BindingResource::Sampler(block_sampler),
        wgpu::BindingResource::TextureView(&ground.view),
        wgpu::BindingResource::Sampler(ground_sampler),
        wgpu::BindingResource::TextureView(&ground.relief_view),
    ];
    resources.extend(ground.sets.as_ref().map(wgpu::Buffer::as_entire_binding));
    bind_group(device, "voxel textures", layout, &resources)
}

fn cleared(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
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

fn limit_hdr(pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline, size: (u32, u32)) {
    pass.set_viewport(0., 0., size.0 as f32, size.1 as f32, 0., 1.);
    pass.set_scissor_rect(0, 0, size.0, size.1);
    pass.set_pipeline(pipeline);
    pass.draw(0..3, 0..1);
}

fn loaded(view: &wgpu::TextureView) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        },
    }
}

/// Checks a configuration against the device and returns the scene limits.
fn check_config(
    caps: &GpuCaps,
    config: &VoxelRendererConfig,
    albedo: &TextureArray,
) -> Result<SceneLimits, VoxelError> {
    let invalid = |reason| Err(VoxelError::InvalidConfig { reason });
    let limits = &caps.enabled_limits;
    let binding = limits
        .max_storage_buffer_binding_size
        .min(limits.max_buffer_size);
    let pool_quads = pool_quads_for_bytes(config.pool_bytes);
    if pool_quads == 0 {
        return invalid("the quad pool must hold at least one unit of 256 quads (2 KiB)");
    }
    if pool_quads * QUAD_BYTES > binding {
        return invalid("the quad pool exceeds the storage buffer binding limit of the device");
    }
    if pool_quads > u64::from(u32::MAX) {
        return invalid("the quad pool must hold fewer than 2^32 quads");
    }
    if config.max_draw_items == 0 || config.max_draw_items > 1 << 20 {
        return invalid("max_draw_items must be in 1..=2^20");
    }
    let class_capacity = u64::from(MAX_ITEM_DRAWS) * u64::from(config.max_draw_items);
    // The draw lists of both culling phases.
    let args_bytes = 2 * u64::from(DRAW_CLASSES) * class_capacity * 20;
    let items_bytes = u64::from(config.max_draw_items) * size_of::<GpuDrawItem>() as u64;
    if args_bytes > binding || items_bytes > binding {
        return invalid("max_draw_items needs buffers beyond the storage binding limit");
    }
    if config.max_objects == 0 || config.max_objects > 1 << 16 {
        return invalid("max_objects must be in 1..=65536");
    }
    if u64::from(config.max_objects) * size_of::<GpuObject>() as u64 > binding {
        return invalid("max_objects needs a buffer beyond the storage binding limit");
    }
    if !(1..=16).contains(&config.anisotropy) {
        return invalid("anisotropy must be in 1..=16");
    }
    if albedo.kind() != TextureArrayKind::Albedo {
        return invalid("the block texture array must be an albedo (sRGB) array");
    }
    Ok(SceneLimits {
        pool_quads,
        max_draw_items: config.max_draw_items,
        max_objects: config.max_objects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_modes_have_stable_ids_and_shader_values() {
        for mode in DrawMode::ALL {
            assert_eq!(DrawMode::from_id(mode.id()), Some(mode));
        }
        assert_eq!(DrawMode::ALL.map(DrawMode::shader_value), [0, 1, 2]);
        assert_eq!(DrawMode::from_id("c"), None);
        assert_eq!(
            UnsupportedDrawMode { mode: DrawMode::A }.to_string(),
            "draw mode a is not supported on this device"
        );
    }

    #[test]
    fn tiers_scale_the_pool_and_the_anisotropy() {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let high = VoxelRendererConfig::for_tier(QualityTier::High, format);
        assert_eq!(high.pool_bytes, 128 << 20);
        assert_eq!(high.anisotropy, 16);
        let low = VoxelRendererConfig::for_tier(QualityTier::Low, format);
        assert!(low.pool_bytes < high.pool_bytes);
        assert_eq!(low.anisotropy, 1);
    }
}
