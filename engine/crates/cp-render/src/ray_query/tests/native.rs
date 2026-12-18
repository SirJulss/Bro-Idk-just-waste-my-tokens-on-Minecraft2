use super::*;

#[test]
fn e5_driver_ray_kernels_match_the_actual_sparse_native_bindings() {
    let source = library()
        .validate("ray_query/illumination.wgsl", &ShaderTarget::ray_query())
        .unwrap();
    let filter = denoise_library()
        .validate("denoise/resolve.wgsl", &ShaderTarget::ray_query())
        .unwrap();
    for (program, entry, layout) in [
        (
            &source,
            "cs_rt_shadows",
            &bindings::query_pass_layout(false)[..],
        ),
        (
            &source,
            "cs_rt_diffuse",
            &bindings::query_pass_layout(true)[..],
        ),
        (&filter, "cs_denoise", &bindings::denoise_layout()[..]),
    ] {
        let required = program.stage_layout(None, entry, false, &[]);
        assert!(!required.is_empty());
        for (group, e) in required {
            assert_eq!(group, 0);
            let declared = layout.iter().find(|b| b.binding == e.binding).unwrap();
            assert_eq!(*declared, e, "{entry}");
        }
    }
}

#[test]
fn ray_tables_survive_motion_and_unchanged_blas_refreshes() {
    let quads = [quad(Face::PosY), quad(Face::NegZ)];
    let mut scene = RayScene::default();
    let mut a = resident(4, &quads);
    let b = resident(2, &quads[1..]);
    let cfg = RaySettings::default();
    let first = scene.prepare(&[a, b], DVec3::ZERO, cfg, 0, 2).unwrap();
    let key = scene.surface_key(43);
    assert_eq!(first.quad_offsets, [0, 1]);
    assert_eq!(
        scene.surface_words(43).unwrap(),
        [[42, 5], [42, 2], [42, 5]]
    );
    scene.release_build_inputs(&first);
    a.pose.translation = DVec3::X;
    let moved = scene.prepare(&[b, a], DVec3::Y, cfg, 1, 1).unwrap();
    assert_ne!(first.instances, moved.instances);
    assert_eq!(key, scene.surface_key(43));
    let cfg = RaySettings {
        as_update: AsUpdate::EveryFrame,
        ..cfg
    };
    let refreshed = scene.prepare(&[a, b], DVec3::Y, cfg, 2, 2).unwrap();
    assert_eq!(refreshed.builds.len(), 2);
    assert_eq!(key, scene.surface_key(43));
    assert_ne!(key, scene.surface_key(42));
    assert!(scene.surface_words(42).is_err());
}

#[test]
fn ray_tables_change_for_same_count_replacements_and_reused_slots() {
    let quads = [quad(Face::PosX), quad(Face::NegX)];
    let mut scene = RayScene::default();
    let mut item = resident(1, &quads[..1]);
    let cfg = RaySettings::default();
    scene.prepare(&[item], DVec3::ZERO, cfg, 0, 1).unwrap();
    let first = scene.surface_key(43);
    item.revision += 1;
    item.quads = &quads[1..];
    scene.prepare(&[item], DVec3::ZERO, cfg, 1, 1).unwrap();
    let second = scene.surface_key(43);
    assert_ne!(first, second);
    assert_eq!(scene.surface_words(43).unwrap(), [[42, 1]]);
    item.chunk.generation += 1;
    scene.prepare(&[item], DVec3::ZERO, cfg, 2, 1).unwrap();
    assert_ne!(second, scene.surface_key(43));
}

#[test]
fn ray_tables_invalidate_at_the_actual_residency_boundary_and_keep_failure_atomic() {
    let quads = [quad(Face::PosX)];
    let mut scene = RayScene::default();
    let mut item = resident(1, &quads);
    let cfg = RaySettings::default();
    scene.prepare(&[item], DVec3::ZERO, cfg, 0, 1).unwrap();
    let first = scene.surface_key(43);
    assert!(
        scene
            .prepare(&[item, item], DVec3::ZERO, cfg, 1, 1)
            .is_err()
    );
    assert_eq!(scene.surface_key(43), first);
    item.revision += 1;
    scene.prepare(&[item], DVec3::ZERO, cfg, 2, 0).unwrap();
    let deferred = scene.surface_key(43);
    assert_ne!(deferred, first);
    assert!(scene.surface_words(43).unwrap().is_empty());
    scene.prepare(&[item], DVec3::ZERO, cfg, 3, 1).unwrap();
    let restored = scene.surface_key(43);
    assert_ne!(restored, deferred);
    scene
        .prepare(&[item], DVec3::splat(1e6), cfg, 4, 0)
        .unwrap();
    assert_ne!(restored, scene.surface_key(43));
    assert!(scene.surface_words(43).unwrap().is_empty());
}

#[test]
fn ray_graph_cache_drops_uploaded_triangles_but_preserves_materials_and_limits() {
    let quads = [quad(Face::PosY), quad(Face::PosZ)];
    let item = resident(5, &quads);
    let mut scene = RayScene::default();
    let settings = RaySettings::default();
    let frame = scene.prepare(&[item], DVec3::ZERO, settings, 0, 1).unwrap();
    let original = scene.geometry(item.chunk).unwrap().clone();
    scene.release_build_inputs(&frame);
    let cached = scene.geometry(item.chunk).unwrap();
    assert_eq!(cached.vertices.capacity(), 0);
    assert_eq!(cached.indices.capacity(), 0);
    assert_eq!(cached.surfaces, original.surfaces);
    let unchanged = scene.prepare(&[item], DVec3::ZERO, settings, 1, 1).unwrap();
    assert!(unchanged.builds.is_empty());
    assert_eq!(unchanged.instances, frame.instances);
    let mut limits =
        wgpu::Limits::default().using_minimum_supported_acceleration_structure_values();
    limits.max_blas_primitive_count = 3;
    assert!(RayBudget::for_frame(&scene, &unchanged, settings, (16, 16), &limits).is_err());
    let refresh = RaySettings {
        as_update: AsUpdate::EveryFrame,
        ..settings
    };
    let next = scene.prepare(&[item], DVec3::ZERO, refresh, 2, 1).unwrap();
    assert_eq!(next.builds, [item.chunk]);
    let rebuilt = scene.geometry(item.chunk).unwrap();
    assert_eq!(rebuilt.vertices, original.vertices);
    assert_eq!(rebuilt.indices, original.indices);
}

#[test]
fn ray_graph_budget_uses_combined_scale_and_counts_only_private_histories() {
    let scene = RayScene::default();
    let frame = RayFrame::default();
    let limits = wgpu::Limits::default().using_minimum_supported_acceleration_structure_values();
    let settings = RaySettings {
        resolution: 0.75,
        ..RaySettings::default()
    };
    // Five output pixels × 0.8 = 4 horizontally, three × 0.8 = 2.4 vertically.
    // Graph targets round up only once. The rounded input height is 3.
    let prepared = |size| RayBudget::for_graph(&scene, &frame, settings, (4, 3), size, &limits);
    let usage = prepared((3, 2)).unwrap();
    assert_eq!(usage.size, (3, 2));
    assert_eq!(usage.targets, 3 * 2 * 48);
    assert_eq!(usage.history_bytes(), 3 * 2 * 32);
    let raw = RaySettings {
        denoise: Denoise::Off,
        ..settings
    };
    assert_eq!(
        RayBudget::for_graph(&scene, &frame, raw, (4, 3), (3, 2), &limits)
            .unwrap()
            .history_bytes(),
        0
    );
    for bad in [(0, 2), (3, 1), (3, 4), (4, 3)] {
        assert!(prepared(bad).is_err());
    }
}

#[test]
fn ray_graph_layout_writes_only_the_declared_pass_output() {
    for (diffuse, binding) in [(false, 8), (true, 9)] {
        let entries = bindings::query_pass_layout(diffuse);
        assert_eq!(entries[8].binding, binding);
        assert_eq!(
            entries
                .iter()
                .filter(|e| matches!(e.ty, wgpu::BindingType::StorageTexture { .. }))
                .count(),
            1
        );
    }
}

#[test]
fn ray_graph_denoiser_binds_the_exposure_ratio_after_the_reprojection_prefix() {
    let program = denoise_library()
        .validate("denoise/resolve.wgsl", &ShaderTarget::ray_query())
        .unwrap();
    let module = &program.module;
    let taa = module
        .global_variables
        .iter()
        .find(|(_, v)| v.name.as_deref() == Some("taa"))
        .unwrap()
        .1;
    let wgpu::naga::TypeInner::Struct { members, span } = &module.types[taa.ty].inner else {
        panic!("missing reprojection uniform")
    };
    assert_eq!(*span, 160);
    assert_eq!(members.last().unwrap().name.as_deref(), Some("exposure"));
    assert_eq!(members.last().unwrap().offset, 144);
    let layout = bindings::denoise_layout();
    let wgpu::BindingType::Buffer {
        min_binding_size: Some(size),
        ..
    } = layout[2].ty
    else {
        panic!("missing TAA binding")
    };
    assert_eq!(size.get(), u64::from(*span));
}

#[test]
fn ray_resources_account_for_geometry_targets_and_history_and_reject_zero_as_limits() {
    let quads = [quad(Face::PosY), quad(Face::PosZ)];
    let item = resident(5, &quads);
    let mut scene = RayScene::default();
    let settings = RaySettings::default();
    let frame = scene.prepare(&[item], DVec3::ZERO, settings, 0, 1).unwrap();
    let baseline = wgpu::Limits::default();
    assert!(RayBudget::for_frame(&scene, &frame, settings, (1921, 1081), &baseline).is_err());
    let mut limits = baseline.using_minimum_supported_acceleration_structure_values();
    let usage = RayBudget::for_frame(&scene, &frame, settings, (1921, 1081), &limits).unwrap();
    assert_eq!(usage.size, (961, 541));
    assert_eq!(usage.targets, 961 * 541 * 48);
    assert_eq!(usage.tables, 64 + 4 + 2 * 8);
    assert_eq!(usage.build_inputs, 2 * (4 * 12 + 6 * 4));
    assert_eq!(usage.instances, 1);
    assert_eq!(usage.triangles, 4);
    let raw = RaySettings {
        denoise: Denoise::Off,
        ..settings
    };
    let frame = scene.prepare(&[item], DVec3::ZERO, raw, 1, 1).unwrap();
    let usage = RayBudget::for_frame(&scene, &frame, raw, (3, 3), &limits).unwrap();
    assert_eq!(usage.size, (2, 2));
    assert_eq!(usage.targets, 2 * 2 * 16);
    assert_eq!(usage.build_inputs, 0);
    assert!(RayBudget::for_frame(&scene, &frame, settings, (0, 1), &limits).is_err());
    limits.max_blas_primitive_count = 3;
    assert!(RayBudget::for_frame(&scene, &frame, settings, (3, 3), &limits).is_err());
    limits.max_blas_primitive_count = 4;
    limits.max_storage_buffer_binding_size = 8;
    assert!(RayBudget::for_frame(&scene, &frame, settings, (3, 3), &limits).is_err());
}

#[test]
fn native_query_layout_has_one_tlas_and_only_write_storage_outputs() {
    let entries = bindings::query_layout();
    assert_eq!(entries.len(), 10);
    for (i, e) in entries.iter().enumerate() {
        assert_eq!(e.binding, i as u32);
    }
    assert!(matches!(
        entries[2].ty,
        wgpu::BindingType::AccelerationStructure {
            vertex_return: false
        }
    ));
    for output in &entries[8..] {
        assert!(matches!(
            output.ty,
            wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: wgpu::TextureFormat::Rgba16Float,
                ..
            }
        ));
    }
}

#[test]
fn denoise_checks_both_histories_depth_and_velocity_on_the_ray_target() {
    let library = denoise_library();
    let program = library
        .validate("denoise/resolve.wgsl", &ShaderTarget::ray_query())
        .unwrap();
    let module = program.module;
    assert_eq!(module.entry_points.len(), 1);
    assert_eq!(module.entry_points[0].name, "cs_denoise");
    let entries = bindings::denoise_layout();
    assert_eq!(entries.len(), 12);
    let active = program.info.get_entry_point(0);
    let names = module
        .global_variables
        .iter()
        .filter(|(h, _)| !active[*h].is_empty())
        .filter_map(|(_, v)| {
            v.binding
                .as_ref()
                .map(|b| (b.binding, v.name.as_deref().unwrap()))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            (0, "frame"),
            (1, "rays"),
            (2, "taa"),
            (3, "depth"),
            (4, "normal"),
            (5, "velocity"),
            (6, "raw_shadow"),
            (7, "raw_diffuse"),
            (8, "old_shadow"),
            (9, "old_diffuse"),
            (10, "next_shadow"),
            (11, "next_diffuse")
        ]
    );
    for e in &entries[10..] {
        assert!(matches!(
            e.ty,
            wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                ..
            }
        ));
    }
}
