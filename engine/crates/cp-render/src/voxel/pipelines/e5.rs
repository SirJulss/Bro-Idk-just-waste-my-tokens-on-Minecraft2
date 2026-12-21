//! Universe frame graph with E5 stages enabled (LICHT §3.1).

use super::*;
use crate::frame_graph::FrameGraphError;
use crate::settings::RenderSettings;

/// Effective settings plus frame and adapter decisions made by the universe renderer.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct E5GraphOptions {
    pub(crate) settings: RenderSettings,
    /// Only the map accumulates star splats in a flux buffer.
    pub(crate) map: bool,
    /// One persistent live graph can switch from eye to map and back.
    pub(crate) dynamic_map: bool,
    /// Disable distance haze in the telescope, just as on the map.
    pub(crate) telescope: bool,
    /// The planetshine source is up and the sun is below −6°.
    pub(crate) moonlit: bool,
    /// Geometry beyond 8 km or camera above half the environment body's air top.
    pub(crate) limb_visible: bool,
    /// Record the enclosure histogram only for live frames.
    pub(crate) exposure: bool,
    /// Only interactive sessions and explicitly paired diagnostics prepare a plant draw.
    pub(crate) plants: bool,
    /// Prepare diffuse receivers on a half-size grid in interactive E5 raster sessions.
    pub(crate) soft_half: bool,
    /// The device enabled RG11B10UFLOAT_RENDERABLE.
    pub(crate) bloom_packed: bool,
    /// The selected ray renderer's fraction of render size in 0.25..=1.
    pub(crate) rt_scale: Option<f32>,
}

impl From<RenderSettings> for E5GraphOptions {
    fn from(settings: RenderSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }
}

/// Objects outside the transient pool, in producer order. Textures in the pool live
/// for one frame only and can neither retain a far cascade nor hold a volume.
#[derive(Clone, Debug, Default)]
pub(crate) struct E5Resources(pub(crate) Vec<Resource>);

/// A pass output and its consumers in the same frame. Histories also feed their
/// producer on the next frame, after a cut or resize has been handled.
#[derive(Clone, Debug)]
pub(crate) struct Resource {
    pub(crate) name: &'static str,
    pub(crate) storage: Storage,
    pub(crate) writer: PassId,
    pub(crate) readers: Vec<PassId>,
}

/// Fixed textures, histories, buffers and resources sized by scene data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Storage {
    /// Texels in x/y, then layers (D2) or depth (D3), per array or volume.
    Texture {
        dimension: wgpu::TextureDimension,
        extent: [u32; 3],
        format: wgpu::TextureFormat,
        copies: u32,
    },
    /// A pair of alternating views at the given size relative to the output.
    History {
        size: TransientSize,
        format: wgpu::TextureFormat,
    },
    /// Fixed length storage buffer, in bytes.
    Buffer { bytes: u64 },
    /// Per-cascade indirect arguments sized by the resident draw capacity.
    ShadowDraws { cascades: u32 },
    /// E4's 32 bytes per 8 × 8 tile of the render surface.
    EclipseTiles { size: TransientSize },
    /// Integer atomic flux bins at output size (LICHT §9).
    SkyFlux,
    /// The frame's TLAS and the resident meshes' BLAS.
    RayScene,
}

impl E5Resources {
    fn add(
        &mut self,
        name: &'static str,
        storage: Storage,
        writer: PassId,
        readers: impl IntoIterator<Item = PassId>,
    ) {
        self.0.push(Resource {
            name,
            storage,
            writer,
            readers: readers.into_iter().collect(),
        });
    }

    /// Check the same-frame edges which FrameGraphDesc cannot see.
    fn validate(&self, desc: &FrameGraphDesc) -> Result<(), FrameGraphError> {
        let pass = |id: PassId| {
            desc.passes()
                .get(id.index())
                .ok_or(FrameGraphError::UnknownPass { index: id.index() })
        };
        let mut names = std::collections::BTreeSet::new();
        for resource in &self.0 {
            if !names.insert(resource.name)
                || desc.transients().iter().any(|t| t.name == resource.name)
            {
                return Err(FrameGraphError::DuplicateName {
                    what: "resources",
                    name: resource.name.into(),
                });
            }
            if let Storage::Texture {
                extent,
                copies,
                format,
                ..
            } = resource.storage
            {
                let bytes = extent.into_iter().chain([copies]).try_fold(
                    u64::from(format.block_copy_size(None).unwrap_or(4)),
                    |n, side| n.checked_mul(u64::from(side)),
                );
                if matches!(bytes, None | Some(0)) {
                    return Err(invalid("empty or overflowing array or volume"));
                }
            }
            let writer = pass(resource.writer)?;
            for &id in &resource.readers {
                let reader = pass(id)?;
                if id <= resource.writer {
                    return Err(FrameGraphError::OutOfOrder {
                        pass: reader.name.clone(),
                        previous: writer.name.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

fn invalid(reason: &'static str) -> FrameGraphError {
    FrameGraphError::InvalidSettings { reason }
}

/// Build the validated graph for the universe renderer, keeping E4's ids for shared work.
pub(crate) fn graph_desc_e5(
    options: E5GraphOptions,
) -> Result<(FrameGraphDesc, GraphIds), FrameGraphError> {
    let (desc, ids, _) = layout_e5(options)?;
    Ok((desc, ids))
}

/// Same declaration including the pass bindings for objects outside the 2D pool.
/// The caller has already checked the device features for packed bloom and ray queries.
pub(crate) fn layout_e5(
    options: E5GraphOptions,
) -> Result<(FrameGraphDesc, GraphIds, E5Resources), FrameGraphError> {
    let settings = options.settings;
    settings.validate().map_err(invalid)?;
    let (base, mut ids) = graph_desc(true);
    let mut resources = E5Resources::default();
    if settings.tier.is_none() {
        base.validate()?;
        return Ok((base, ids, resources));
    }

    let (numerator, denominator) = settings.scale_ratio().map_err(invalid)?;
    let scaled = |divisor| TransientSize::Relative {
        numerator,
        denominator: denominator * divisor,
    };
    let render = scaled(1);
    let mut desc = FrameGraphDesc::new();
    let far_hdr = scene_targets(&mut desc, &base, &mut ids, render, numerator == denominator);
    let velocity = ids.velocity.expect("universe motion vectors");

    let shadows = settings.cascades != 0 && options.rt_scale.is_none();
    ids.cull = desc.compute_pass(PASS_CULL, &[], &[]);
    let shadow_cull = shadows.then(|| desc.compute_pass("shadow_cull", &[], &[]));
    let gbuffer = [ids.albedo, ids.normal, ids.material, ids.depth, velocity];
    ids.gbuffer = desc.render_pass(PASS_GBUFFER, &[], &gbuffer);
    ids.hiz = desc.compute_pass(PASS_HIZ, &[ids.depth], &[]);
    ids.cull_late = desc.compute_pass(PASS_CULL_LATE, &[], &[]);
    ids.gbuffer_late = desc.render_pass(PASS_GBUFFER_LATE, &gbuffer, &gbuffer);
    ids.plants =
        (options.plants && options.exposure && settings.tier >= Some(crate::settings::Tier::High))
            .then(|| desc.render_pass("plants", &gbuffer, &gbuffer));

    let shadow_maps = shadow_cull.map(|cull| {
        let maps = desc.render_pass("shadow_maps", &[], &[]);
        resources.add(
            "shadow_draws",
            Storage::ShadowDraws {
                cascades: settings.cascades,
            },
            cull,
            [maps],
        );
        maps
    });
    let eclipse = desc.compute_pass("eclipse_tiles", &[ids.material, ids.depth], &[]);
    ids.eclipse = Some(eclipse);
    let clipmap = (settings.clipmap_levels > 0).then(|| desc.compute_pass("clipmap", &[], &[]));
    let build = options
        .rt_scale
        .map(|scale| (desc.compute_pass("rt_build", &[], &[]), scale));
    let mut light_inputs = vec![ids.albedo, ids.normal, ids.material, ids.depth];
    let geometry = [ids.depth, ids.normal, ids.material];
    let mut shadow_inputs = Vec::new();
    if let Some((build, scale)) = build {
        if !(0.25..=1.0).contains(&scale) {
            return Err(invalid("ray resolution outside 0.25..=1.0"));
        }
        let size = TransientSize::Relative {
            numerator: numerator * (f64::from(scale) * 10000.).round() as u32,
            denominator: denominator * 10000,
        };
        let mut queries = Vec::new();
        for name in ["rt_shadows", "rt_diffuse"] {
            let id = desc.transient(TransientDesc::new(name, HDR_FORMAT, size));
            let mut reads = geometry.to_vec();
            if name == "rt_diffuse" {
                reads.extend_from_slice(&shadow_inputs);
                reads.push(velocity);
            }
            queries.push(desc.compute_pass(name, &reads, &[id]));
            light_inputs.push(id);
            if name == "rt_shadows" {
                shadow_inputs.push(id);
            }
        }
        resources.add("ray_scene", Storage::RayScene, build, queries);
    } else {
        // R8Unorm storage writes are not part of the baseline. One invocation
        // writes a 2 × 2 mask tile as RGBA8, with odd edges padded to a whole tile.
        let mask = wgpu::TextureFormat::Rgba8Unorm;
        if settings.contact_steps > 0 {
            let contact = desc.transient(TransientDesc::new("contact", mask, scaled(2)));
            desc.compute_pass("contact", &geometry, &[contact]);
            light_inputs.push(contact);
        }
        if settings.gtao_directions > 0 {
            let size = scaled(if settings.gtao_half { 4 } else { 2 });
            let ao = desc.transient(TransientDesc::new("gtao", mask, size));
            let inputs = [ids.depth, ids.normal, ids.material, velocity];
            desc.compute_pass("gtao", &inputs, &[ao]);
            light_inputs.push(ao);
        }
    }

    let view_size = TransientSize::Fixed {
        width: 192,
        height: 108,
    };
    let mut sky_views = vec![desc.transient(TransientDesc::new("sky_view", HDR_FORMAT, view_size))];
    if options.moonlit {
        sky_views.push(desc.transient(TransientDesc::new("moon_view", HDR_FORMAT, view_size)));
    }
    // The froxel columns end at the ground.
    shadow_inputs.push(ids.depth);
    let atmosphere = desc.compute_pass("atmosphere", &shadow_inputs, &sky_views);
    light_inputs.extend_from_slice(&sky_views);
    let limb_targets = options.limb_visible.then(|| {
        let size = scaled(if settings.limb_steps == 0 {
            4
        } else {
            settings.limb_divisor
        });
        let scattering = desc.transient(TransientDesc::new("limb", HDR_FORMAT, size));
        let transmission =
            desc.transient(TransientDesc::new("limb_transmission", HDR_FORMAT, size));
        light_inputs.extend([scattering, transmission]);
        sky_views.push(ids.depth);
        let pass = desc.compute_pass("limb", &sky_views, &[scattering, transmission]);
        (pass, [scattering, transmission])
    });
    let limb = limb_targets.map(|(pass, _)| pass);
    let soft_half =
        (options.soft_half && options.exposure && options.rt_scale.is_none()).then(|| {
            // Four half-resolution planes interleaved as 2x2 tiles, one sampled texture.
            let atlas = desc.transient(TransientDesc::new("diffuse_atlas", HDR_FORMAT, render));
            let pass = desc.compute_pass("soft_half", &light_inputs, &[atlas]);
            light_inputs.push(atlas);
            pass
        });
    ids.lighting = desc.render_pass(PASS_LIGHTING, &light_inputs, &[ids.hdr]);
    light_inputs.push(ids.hdr);
    let after = desc.render_pass("after_lighting", &light_inputs, &[ids.hdr]);
    ids.after_lighting = Some(after);

    let (exposure, haze) = output_passes(
        &mut desc,
        &mut ids,
        &mut resources,
        options,
        far_hdr,
        sky_views[0],
        limb_targets.map(|(_, pair)| pair),
    );

    let lighting = [ids.lighting, after];
    let receivers = soft_half.into_iter().chain(lighting);
    if let Some(maps) = shadow_maps {
        for (name, format) in [
            ("shadow_depth", DEPTH_FORMAT),
            ("shadow_foliage", wgpu::TextureFormat::R8Unorm),
        ] {
            let storage = Storage::Texture {
                dimension: wgpu::TextureDimension::D2,
                extent: [
                    settings.shadow_size,
                    settings.shadow_size,
                    settings.cascades,
                ],
                format,
                copies: 1,
            };
            resources.add(
                name,
                storage,
                maps,
                std::iter::once(atmosphere).chain(receivers.clone()),
            );
        }
    }
    resources.add(
        "eclipse_tiles",
        Storage::EclipseTiles { size: render },
        eclipse,
        lighting,
    );
    if let Some(pass) = clipmap {
        clipmap_bindings(&mut resources, settings, pass, receivers.clone(), exposure)?;
    }
    for (name, extent) in [
        ("multiple_scattering", [32, 32, 1]),
        ("sky_irradiance", [64, 16, 1]),
    ] {
        let table = Storage::Texture {
            dimension: wgpu::TextureDimension::D2,
            extent,
            format: HDR_FORMAT,
            copies: 1,
        };
        resources.add(
            name,
            table,
            atmosphere,
            limb.into_iter().chain(receivers.clone()),
        );
    }
    if settings.froxels != [0; 3] {
        let volume = Storage::Texture {
            dimension: wgpu::TextureDimension::D3,
            extent: settings.froxels,
            format: HDR_FORMAT,
            copies: 2,
        };
        resources.add(
            "froxels",
            volume,
            atmosphere,
            lighting.into_iter().chain(haze),
        );
    }
    resources.0.sort_by_key(|r| r.writer);
    desc.validate()?;
    resources.validate(&desc)?;
    Ok((desc, ids, resources))
}

fn scene_targets(
    desc: &mut FrameGraphDesc,
    base: &FrameGraphDesc,
    ids: &mut GraphIds,
    render: TransientSize,
    native: bool,
) -> TransientId {
    // Import E4's probe flags, names and formats in declaration order. The sky is
    // drawn after TAA and therefore always follows the size of the output.
    for (index, mut texture) in base.transients().iter().cloned().enumerate() {
        if Some(TransientId(index)) != ids.sky {
            texture.size = render;
        }
        desc.transient(texture);
    }
    // TAA finishes with the motion vectors and lit HDR, so overdraw and far terrain
    // can reuse these slots at native resolution. At other scales they cannot.
    if native {
        ids.hdr
    } else {
        ids.overdraw = desc.transient(TransientDesc::new(
            "voxel.overdraw",
            wgpu::TextureFormat::Rg16Float,
            TransientSize::FULL,
        ));
        desc.transient(TransientDesc::new(
            "far_hdr",
            HDR_FORMAT,
            TransientSize::FULL,
        ))
    }
}

/// The output-sized part of LICHT §3.1. Return the optional consumers of
/// clipmap visibility and atmospheric transmittance for the external bindings.
fn output_passes(
    desc: &mut FrameGraphDesc,
    ids: &mut GraphIds,
    resources: &mut E5Resources,
    options: E5GraphOptions,
    far_hdr: TransientId,
    sky_view: TransientId,
    limb: Option<[TransientId; 2]>,
) -> (Option<PassId>, Option<PassId>) {
    let settings = options.settings;
    let sky = ids.sky.expect("universe sky layer");
    let velocity = ids.velocity.expect("universe motion vectors");
    // At native size the receiver reuses the separate depth buffer allocated
    // for coverage in the lighting pass. Upscaling also needs a full-size
    // writable attachment, distinct from the sampled TAA depth.
    let mut taa_targets = Vec::new();
    let mut far_targets = vec![far_hdr];
    let scaled = far_hdr != ids.hdr;
    let (depth, material) = if scaled {
        let depth = desc.transient(
            TransientDesc::new("output_depth", DEPTH_FORMAT, TransientSize::FULL)
                .with_usage(wgpu::TextureUsages::COPY_SRC),
        );
        let material = desc.transient(TransientDesc::new(
            "output_material",
            MATERIAL_FORMAT,
            TransientSize::FULL,
        ));
        let receiver = desc.transient(TransientDesc::new(
            "receiver_depth",
            DEPTH_FORMAT,
            TransientSize::FULL,
        ));
        taa_targets.extend([material, depth]);
        far_targets.push(receiver);
        (depth, material)
    } else {
        (ids.depth, ids.material)
    };
    // TAA samples the fade code and the light slot before the optional overdraw
    // alias is written. Its plain resolve survives the post passes in the history.
    ids.taa = desc.render_pass(
        PASS_TAA,
        &[ids.hdr, ids.depth, velocity, ids.albedo, ids.material],
        &taa_targets,
    );
    ids.overdraw_pass = desc.render_pass(PASS_OVERDRAW, &[], &[ids.overdraw]);
    let mut far_inputs = vec![depth, material, sky_view];
    if let Some(pair) = limb {
        far_inputs.extend(pair);
    }
    let far = desc.render_pass("far_terrain", &far_inputs, &far_targets);
    ids.far_terrain = Some(far);
    let bins =
        (options.map || options.dynamic_map).then(|| desc.compute_pass("sky_bins", &[], &[]));
    let mut sky_inputs = vec![depth, material];
    sky_inputs.extend_from_slice(&far_targets);
    let layer = desc.render_pass("sky_layer", &sky_inputs, &[sky]);
    ids.sky_layer = Some(layer);

    // On frames that skip far_terrain these stages consume the history view
    // directly. The sky's glare never enters the histogram, bloom or blur.
    let exposure = options
        .exposure
        .then(|| desc.compute_pass("exposure", &[far_hdr], &[]));
    let bloom = settings.bloom.then(|| {
        let format = if options.bloom_packed {
            wgpu::TextureFormat::Rg11b10Ufloat
        } else {
            HDR_FORMAT
        };
        let pyramid = desc
            .transient(TransientDesc::new("bloom", format, TransientSize::HALF).with_mip_levels(6));
        let pass = if options.bloom_packed {
            desc.render_pass("bloom", &[far_hdr], &[pyramid])
        } else {
            desc.compute_pass("bloom", &[far_hdr], &[pyramid])
        };
        (pass, pyramid)
    });
    let post = desc.transient(TransientDesc::new("post", HDR_FORMAT, TransientSize::FULL));
    let haze = settings.haze_blur && !options.map && !options.telescope;
    let mut soft_inputs = vec![far_hdr, ids.albedo, ids.depth, ids.material];
    if !options.bloom_packed {
        soft_inputs.extend(bloom.map(|(_, id)| id));
    }
    if haze {
        soft_inputs.extend(limb.map(|pair| pair[1]));
    }
    let soft = desc.compute_pass("soft", &soft_inputs, &[post]);
    let mut composite = vec![post, ids.albedo, ids.normal, ids.depth, ids.overdraw, sky];
    composite.extend(bloom.map(|(_, id)| id));
    ids.composite = desc.render_pass(PASS_COMPOSITE, &composite, &[]);
    ids.bounds = desc.render_pass(PASS_BOUNDS, &[], &[]);
    ids.overlay_3d = Some(desc.render_pass("overlay_3d", &[depth], &[]));
    ids.overlay = desc.render_pass(PASS_OVERLAY, &[], &[]);
    resources.add(
        "taa_history",
        Storage::History {
            size: TransientSize::FULL,
            format: HISTORY_FORMAT,
        },
        ids.taa,
        [
            Some(far),
            Some(layer),
            exposure,
            bloom.map(|(p, _)| p),
            Some(soft),
        ]
        .into_iter()
        .flatten(),
    );
    if let Some(bins) = bins {
        resources.add("sky_flux", Storage::SkyFlux, bins, [layer]);
    }
    if let Some(exposure) = exposure {
        resources.add("histogram", Storage::Buffer { bytes: 64 * 4 }, exposure, []);
    }
    (exposure, haze.then_some(soft))
}

fn clipmap_bindings(
    resources: &mut E5Resources,
    settings: RenderSettings,
    clipmap: PassId,
    lighting: impl Iterator<Item = PassId>,
    exposure: Option<PassId>,
) -> Result<(), FrameGraphError> {
    let cells = settings.fixed_bytes().map_err(invalid)?.clipmap_rgba / 4;
    resources.add(
        "occupancy",
        Storage::Buffer {
            bytes: cells.div_ceil(32) * 4,
        },
        clipmap,
        [],
    );
    let volume = |copies| Storage::Texture {
        dimension: wgpu::TextureDimension::D3,
        extent: [settings.clipmap_size; 3],
        format: wgpu::TextureFormat::Rgba8Unorm,
        copies,
    };
    resources.add(
        "block_scratch",
        volume(settings.clipmap_levels.min(2)),
        clipmap,
        [],
    );
    resources.add(
        "clipmap_light",
        volume(settings.clipmap_levels),
        clipmap,
        lighting.chain(exposure),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Tier;

    fn high() -> E5GraphOptions {
        E5GraphOptions {
            settings: RenderSettings {
                tier: Some(Tier::High),
                cascades: 3,
                shadow_size: 2048,
                shadow_range_m: 384.0,
                far_cascade_period: 2,
                contact_steps: 16,
                contact_range_m: 50.0,
                gtao_directions: 4,
                gtao_half: true,
                clipmap_levels: 4,
                clipmap_size: 128,
                froxels: [160, 90, 64],
                limb_divisor: 2,
                limb_steps: 48,
                bloom: true,
                haze_blur: true,
                render_scale: 1.0,
                ..RenderSettings::default()
            },
            limb_visible: true,
            exposure: true,
            bloom_packed: true,
            ..E5GraphOptions::default()
        }
    }

    fn names(desc: &FrameGraphDesc) -> Vec<&str> {
        desc.passes()
            .iter()
            .map(|pass| pass.name.as_str())
            .collect()
    }

    fn texture(desc: &FrameGraphDesc, name: &str) -> TransientId {
        TransientId(
            desc.transients()
                .iter()
                .position(|t| t.name == name)
                .unwrap(),
        )
    }

    #[test]
    fn soft_light_is_an_opt_in_live_raster_prepass() {
        for (requested, exposure, rt) in [
            (true, false, None),
            (false, true, None),
            (true, true, Some(0.5)),
            (true, true, None),
        ] {
            let (desc, ids) = graph_desc_e5(E5GraphOptions {
                soft_half: requested,
                exposure,
                rt_scale: rt,
                ..high()
            })
            .unwrap();
            let pass = names(&desc).iter().position(|name| *name == "soft_half");
            let active = requested && exposure && rt.is_none();
            assert_eq!(pass.is_some(), active);
            assert_eq!(
                desc.transients().iter().any(|t| t.name == "diffuse_atlas"),
                active
            );
            if let Some(i) = pass {
                let id = texture(&desc, "diffuse_atlas");
                assert_eq!(i + 1, ids.lighting.index());
                assert!(desc.passes()[i].writes.contains(&id));
                assert!(desc.passes()[i].reads.contains(&texture(&desc, "gtao")));
                assert!(desc.passes()[i + 1].reads.contains(&id));
                assert!(desc.usage(id).contains(
                    wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING
                ));
                assert_eq!(
                    desc.transients()[id.index()].size.resolve((1919, 1079)),
                    (1919, 1079)
                );
            }
        }
    }

    #[test]
    fn plants_follow_late_geometry_only_on_live_high_and_above() {
        for tier in Tier::ALL {
            for (plants, exposure) in [(true, false), (false, true), (true, true)] {
                let mut options = high();
                options.settings.tier = Some(tier);
                options.plants = plants;
                options.exposure = exposure;
                let (desc, ids) = graph_desc_e5(options).unwrap();
                assert_eq!(
                    ids.plants.is_some(),
                    plants && exposure && tier >= Tier::High
                );
                if let Some(id) = ids.plants {
                    assert_eq!(id.index(), ids.gbuffer_late.index() + 1);
                    assert_eq!(names(&desc)[id.index() + 1], "shadow_maps");
                }
            }
        }
    }

    #[test]
    fn e4_keeps_the_entire_universe_descriptor_even_on_the_map() {
        let (desc, ids) = graph_desc_e5(E5GraphOptions {
            map: true,
            settings: RenderSettings::default(),
            ..high()
        })
        .unwrap();
        let (e4, e4_ids) = graph_desc(true);
        assert_eq!(desc, e4);
        assert_eq!(ids.composite, e4_ids.composite);
    }

    #[test]
    fn high_orders_passes_and_routes_only_scene_colour_through_post() {
        let (desc, ids) = graph_desc_e5(E5GraphOptions {
            map: true,
            ..high()
        })
        .unwrap();
        desc.validate().unwrap();
        assert_eq!(
            names(&desc),
            [
                "cull",
                "shadow_cull",
                "gbuffer",
                "hiz",
                "cull_late",
                "gbuffer_late",
                "shadow_maps",
                "eclipse_tiles",
                "clipmap",
                "contact",
                "gtao",
                "atmosphere",
                "limb",
                "lighting",
                "after_lighting",
                "taa",
                "overdraw",
                "far_terrain",
                "sky_bins",
                "sky_layer",
                "exposure",
                "bloom",
                "soft",
                "composite",
                "bounds",
                "overlay_3d",
                "overlay",
            ]
        );
        let passes = desc.passes();
        for mask in ["contact", "gtao", "limb"] {
            let id = texture(&desc, mask);
            assert!(desc.usage(id).contains(
                wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING
            ));
            assert!(passes[ids.lighting.index()].reads.contains(&id));
        }
        let taa = &passes[ids.taa.index()];
        for id in [
            ids.albedo,
            ids.material,
            ids.depth,
            ids.hdr,
            ids.velocity.unwrap(),
        ] {
            assert!(taa.reads.contains(&id));
        }
        let sky = ids.sky.unwrap();
        for pass in passes
            .iter()
            .filter(|p| matches!(p.name.as_str(), "exposure" | "bloom" | "soft"))
        {
            assert!(!pass.reads.contains(&sky));
        }
        let composite = &passes[ids.composite.index()];
        let bloom = texture(&desc, "bloom");
        assert_eq!(
            desc.transients()[bloom.index()].format,
            wgpu::TextureFormat::Rg11b10Ufloat
        );
        assert_eq!(desc.transients()[bloom.index()].mip_level_count, 6);
        assert!(composite.reads.contains(&bloom));
        assert!(composite.reads.contains(&texture(&desc, "post")));
        assert!(composite.reads.contains(&sky));
    }

    #[test]
    fn e5_unpacked_bloom_has_storage_and_reaches_the_pre_sky_colour() {
        let (desc, _) = graph_desc_e5(E5GraphOptions {
            bloom_packed: false,
            ..high()
        })
        .unwrap();
        let id = texture(&desc, "bloom");
        assert_eq!(desc.transients()[id.index()].format, HDR_FORMAT);
        assert!(
            desc.usage(id)
                .contains(wgpu::TextureUsages::STORAGE_BINDING)
        );
        let soft = desc.passes().iter().find(|p| p.name == "soft").unwrap();
        assert!(soft.reads.contains(&id));
    }

    #[test]
    fn e5_far_and_live_soft_passes_keep_air_inputs_with_optional_map_bins() {
        for scale in [1.0, 0.7] {
            let mut opts = high();
            opts.settings.render_scale = scale;
            opts.dynamic_map = true;
            let (desc, ids) = graph_desc_e5(opts).unwrap();
            let passes = desc.passes();
            let far = &passes[ids.far_terrain.unwrap().index()];
            assert!(passes.iter().any(|p| p.name == "sky_bins"));
            for name in ["sky_view", "limb", "limb_transmission"] {
                assert!(far.reads.contains(&texture(&desc, name)), "{name}");
            }
            let soft = passes.iter().find(|p| p.name == "soft").unwrap();
            assert!(soft.reads.contains(&texture(&desc, "limb_transmission")));
        }
    }

    #[test]
    fn e5_scaled_resolve_supplies_native_receivers_to_every_output_pass() {
        let mut options = high();
        options.settings.render_scale = 0.7;
        let (desc, ids) = graph_desc_e5(options).unwrap();
        let passes = desc.passes();
        let material = texture(&desc, "output_material");
        let depth = texture(&desc, "output_depth");
        let receiver = texture(&desc, "receiver_depth");
        let far = &passes[ids.far_terrain.unwrap().index()];
        let sky = &passes[ids.sky_layer.unwrap().index()];
        let taa = &passes[ids.taa.index()];
        for id in [depth, material] {
            assert!(taa.writes.contains(&id));
            assert!(far.reads.contains(&id));
            assert!(sky.reads.contains(&id));
        }
        assert!(far.writes.contains(&receiver));
        assert!(sky.reads.contains(&receiver));
        assert!(
            passes[ids.overlay_3d.unwrap().index()]
                .reads
                .contains(&depth)
        );
        for id in [depth, material, receiver, texture(&desc, "far_hdr")] {
            assert_eq!(desc.transients()[id.index()].size, TransientSize::FULL);
        }
        assert!(desc.usage(depth).contains(wgpu::TextureUsages::COPY_SRC));
        let (native, _) = graph_desc_e5(high()).unwrap();
        assert!(
            !native
                .transients()
                .iter()
                .any(|t| t.name.starts_with("output_"))
        );
    }

    #[test]
    fn scales_the_scene_and_packed_masks_but_keeps_output_sized_post_and_sky() {
        let mut options = high();
        for (scale, scene) in [(0.7, (1345, 757)), (1.0, (1921, 1081)), (2.0, (3842, 2162))] {
            options.settings.render_scale = scale;
            let (desc, ids) = graph_desc_e5(options).unwrap();
            let output = (1921, 1081);
            let size = |id: TransientId| desc.transients()[id.index()].size.resolve(output);
            for id in [
                ids.albedo,
                ids.normal,
                ids.depth,
                ids.material,
                ids.hdr,
                ids.velocity.unwrap(),
            ] {
                assert_eq!(size(id), scene);
            }
            assert_eq!(size(ids.sky.unwrap()), output);
            assert_eq!(size(texture(&desc, "post")), output);
            assert_eq!(size(texture(&desc, "bloom")), (961, 541));
            let half = (scene.0.div_ceil(2), scene.1.div_ceil(2));
            assert_eq!(size(texture(&desc, "limb")), half);
            assert_eq!(size(texture(&desc, "contact")), half);
            assert_eq!(
                size(texture(&desc, "gtao")),
                (scene.0.div_ceil(4), scene.1.div_ceil(4))
            );
        }
    }

    #[test]
    fn disabling_optional_work_removes_its_inputs_but_not_sky_or_band_blur() {
        let settings = RenderSettings {
            cascades: 0,
            shadow_size: 0,
            shadow_range_m: 0.0,
            contact_steps: 0,
            contact_range_m: 0.0,
            gtao_directions: 0,
            clipmap_levels: 0,
            froxels: [0; 3],
            bloom: false,
            haze_blur: false,
            ..high().settings
        };
        let (desc, _) = graph_desc_e5(settings.into()).unwrap();
        desc.validate().unwrap();
        let passes = names(&desc);
        for absent in [
            "shadow_cull",
            "shadow_maps",
            "clipmap",
            "contact",
            "gtao",
            "limb",
            "sky_bins",
            "exposure",
            "bloom",
        ] {
            assert!(!passes.contains(&absent));
            assert!(!desc.transients().iter().any(|t| t.name == absent));
        }
        assert!(passes.contains(&"atmosphere"));
        assert!(passes.contains(&"soft"));
    }

    #[test]
    fn rt_replaces_raster_shadowing_and_ao_keeps_the_block_light_clipmap() {
        let (desc, ids) = graph_desc_e5(E5GraphOptions {
            rt_scale: Some(0.5),
            ..high()
        })
        .unwrap();
        let passes = names(&desc);
        for absent in ["shadow_cull", "shadow_maps", "contact", "gtao"] {
            assert!(!passes.contains(&absent));
        }
        assert!(passes.contains(&"rt_build"));
        assert!(passes.contains(&"clipmap"));
        for present in ["rt_shadows", "rt_diffuse"] {
            let id = texture(&desc, present);
            assert!(desc.passes()[ids.lighting.index()].reads.contains(&id));
            assert_eq!(
                desc.transients()[id.index()].size.resolve((1920, 1080)),
                (960, 540)
            );
        }
    }

    #[test]
    fn refuses_invalid_sizes_before_constructing_a_pool() {
        let mut options = high();
        for scale in [f32::NAN, 0.49, 2.01] {
            options.settings.render_scale = scale;
            assert!(graph_desc_e5(options).is_err());
        }
        assert!(
            graph_desc_e5(E5GraphOptions {
                rt_scale: Some(0.0),
                ..high()
            })
            .is_err()
        );
    }

    #[test]
    fn persistent_resources_are_typed_and_produced_before_their_consumers() {
        let options = E5GraphOptions {
            map: true,
            ..high()
        };
        let (desc, ids, mut resources) = layout_e5(options).unwrap();
        let resource = |name| resources.0.iter().find(|r| r.name == name).unwrap();
        let shadow = resource("shadow_depth");
        assert_eq!(desc.passes()[shadow.writer.index()].name, "shadow_maps");
        assert!(shadow.readers.contains(&ids.lighting));
        assert!(matches!(
            shadow.storage,
            Storage::Texture {
                format: DEPTH_FORMAT,
                dimension: wgpu::TextureDimension::D2,
                extent: [2048, 2048, 3],
                ..
            }
        ));
        assert!(matches!(
            resource("froxels").storage,
            Storage::Texture {
                dimension: wgpu::TextureDimension::D3,
                extent: [160, 90, 64],
                copies: 2,
                ..
            }
        ));
        assert!(matches!(
            resource("clipmap_light").storage,
            Storage::Texture {
                extent: [128, 128, 128],
                copies: 4,
                ..
            }
        ));
        let bins = resource("sky_flux");
        assert_eq!(desc.passes()[bins.writer.index()].name, "sky_bins");
        assert_eq!(bins.readers, [ids.sky_layer.unwrap()]);
        assert_eq!(resource("taa_history").writer, ids.taa);
        assert!(matches!(
            resource("histogram").storage,
            Storage::Buffer { bytes: 256 }
        ));
        resources.0[0].readers.push(ids.cull);
        assert!(matches!(
            resources.validate(&desc),
            Err(FrameGraphError::OutOfOrder { .. })
        ));
    }

    #[test]
    fn low_atmosphere_retains_sky_without_froxels_and_full_ao_has_four_times_the_texels() {
        let mut options = high();
        options.settings.gtao_half = false;
        options.settings.froxels = [0; 3];
        options.settings.limb_divisor = 4;
        options.bloom_packed = false;
        let (desc, _, resources) = layout_e5(options).unwrap();
        let t = |name| &desc.transients()[texture(&desc, name).index()];
        assert!(
            !resources
                .0
                .iter()
                .any(|r| r.name == "froxels" || r.name == "sky_flux")
        );
        assert_eq!(t("sky_view").size.resolve((1, 1)), (192, 108));
        assert_eq!(t("gtao").size.resolve((1920, 1080)), (960, 540));
        assert_eq!(t("limb").size.resolve((1920, 1080)), (480, 270));
        assert_eq!(t("bloom").format, HDR_FORMAT);
    }

    #[test]
    fn moonlight_and_haze_have_independent_frame_conditions() {
        for (map, telescope, haze) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let (desc, ids, resources) = layout_e5(E5GraphOptions {
                map,
                telescope,
                moonlit: true,
                ..high()
            })
            .unwrap();
            let moon = texture(&desc, "moon_view");
            let passes = desc.passes();
            assert!(passes[ids.lighting.index()].reads.contains(&moon));
            let soft = PassId(names(&desc).iter().position(|&n| n == "soft").unwrap());
            assert_eq!(
                passes[soft.index()]
                    .reads
                    .contains(&texture(&desc, "limb_transmission")),
                haze
            );
            let froxels = resources.0.iter().find(|r| r.name == "froxels").unwrap();
            assert_eq!(froxels.readers.contains(&soft), haze);
        }
        let (desc, _) = graph_desc_e5(high()).unwrap();
        assert!(!desc.transients().iter().any(|t| t.name == "moon_view"));
    }
}
