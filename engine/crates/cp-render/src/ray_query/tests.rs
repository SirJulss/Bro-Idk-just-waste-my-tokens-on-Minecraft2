use super::*;
mod native;
use crate::shader::{ShaderError, ShaderTarget};
use crate::voxel::{ChunkId, CoarseCorners, GridPose, UpMode};
use cp_core::face::Face;
use cp_core::ids::MaterialId;
use cp_core::math::{DQuat, DVec3, IVec3, Vec3};
use cp_core::quad::PackedQuad;

fn quad(face: Face) -> PackedQuad {
    PackedQuad::new([1, 2, 3], 2, 3, face, MaterialId(42), 0, false).unwrap()
}

fn resident(id: u32, quads: &[PackedQuad]) -> ResidentMesh<'_> {
    ResidentMesh {
        chunk: ChunkId {
            index: id,
            generation: 7,
        },
        revision: 1,
        pose: GridPose::IDENTITY,
        origin: IVec3::ZERO,
        level: 0,
        quads,
        corners: Default::default(),
    }
}

#[test]
fn selection_requires_build_runtime_and_vulkan_support() {
    use wgpu::Backend::{Dx12, Vulkan};
    let ray = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let none = wgpu::Features::empty();
    for compiled in [false, true] {
        for requested in [false, true] {
            for supported in [false, true] {
                let features = if supported { ray } else { none };
                let selected = decide(compiled, requested, Vulkan, features);
                let wanted = compiled && requested && supported;
                assert_eq!(selected == Selection::Eligible, wanted);
                assert_eq!(
                    selected.experimental_features(),
                    if wanted { ray } else { none }
                );
                assert_eq!(
                    decide(compiled, requested, Dx12, features).experimental_features(),
                    none
                );
            }
        }
    }
    assert_eq!(
        select(true, Vulkan, ray) == Selection::Eligible,
        cfg!(feature = "ray-query")
    );
    assert_ne!(select(true, Vulkan, none), Selection::Eligible);
    assert_eq!(
        crate::settings::Tier::suggest(crate::gpu::QualityTier::High, false),
        crate::settings::Tier::High
    );
}

#[test]
fn ray_settings_reject_invalid_workloads_and_zero_update_period() {
    let settings = RaySettings::default();
    assert_eq!(settings.rays_per_pixel, 1.);
    assert_eq!(settings.bounces, 1);
    assert_eq!(settings.resolution, 0.5);
    assert_eq!(settings.range_m, 256.);
    assert_eq!(settings.denoise, Denoise::Spatiotemporal);
    assert_eq!(settings.as_update, AsUpdate::OnChange);
    assert!(settings.validate().is_ok());
    for bad in [
        RaySettings {
            rays_per_pixel: 0.1,
            ..settings
        },
        RaySettings {
            rays_per_pixel: 4.01,
            ..settings
        },
        RaySettings {
            bounces: 5,
            ..settings
        },
        RaySettings {
            resolution: f32::NAN,
            ..settings
        },
        RaySettings {
            resolution: 1.1,
            ..settings
        },
        RaySettings {
            range_m: 31.,
            ..settings
        },
        RaySettings {
            range_m: 2049.,
            ..settings
        },
        RaySettings {
            as_update: AsUpdate::EveryN(0),
            ..settings
        },
    ] {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn half_cell_rays_follow_the_exact_face_and_both_insets() {
    let q = PackedQuad::new_half([1, 0, 2], 2, 1, Face::PosZ, MaterialId(42), 0, false).unwrap();
    assert!(BlasInput::new(&[q], 3).is_err());
    let input = BlasInput::new(&[q], 4).unwrap();
    assert_eq!(
        input.vertices,
        [[8., 0., 24.], [24., 0., 24.], [24., 8., 24.], [8., 8., 24.],]
    );
}

#[test]
fn blas_has_two_ccw_float32x3_triangles_per_face_and_material() {
    let cases = [
        (Face::PosX, [2., 2., 3.], Vec3::X),
        (Face::NegX, [1., 2., 3.], -Vec3::X),
        (Face::PosY, [1., 3., 3.], Vec3::Y),
        (Face::NegY, [1., 2., 3.], -Vec3::Y),
        (Face::PosZ, [1., 2., 4.], Vec3::Z),
        (Face::NegZ, [1., 2., 3.], -Vec3::Z),
    ];
    let quads = cases.map(|(face, _, _)| quad(face));
    let input = BlasInput::new(&quads, 2).unwrap();
    let desc = input.descriptor();
    assert_eq!(desc.vertex_format, wgpu::VertexFormat::Float32x3);
    assert_eq!(desc.vertex_count, 24);
    assert_eq!(desc.index_format, Some(wgpu::IndexFormat::Uint32));
    assert_eq!(desc.index_count, Some(36));
    assert_eq!(size_of::<[f32; 3]>(), 12);
    for (i, (_, corner, normal)) in cases.into_iter().enumerate() {
        assert_eq!(
            Vec3::from_array(input.vertices[4 * i]),
            4. * Vec3::from_array(corner)
        );
        assert_eq!(input.surfaces[i], [42, i as u32]);
        let (triangles, rest) = input.indices[6 * i..6 * i + 6].as_chunks::<3>();
        assert!(rest.is_empty());
        for tri in triangles {
            let point = |k: usize| Vec3::from_array(input.vertices[tri[k] as usize]);
            let cross = (point(1) - point(0)).cross(point(2) - point(0));
            assert_eq!(cross, normal * 96.);
        }
    }
    let corrupt = PackedQuad { w0: 7 << 25, w1: 0 };
    assert!(BlasInput::new(&[corrupt], 0).is_err());
    assert!(BlasInput::new(&quads, 21).is_err());
}

#[test]
fn tlas_is_row_major_camera_relative_and_reuses_geometry_after_motion() {
    let quads = [quad(Face::PosY)];
    let mut scene = RayScene::default();
    let base = (1_u64 << 40) as f64;
    let mut item = resident(5, &quads);
    item.origin = IVec3::new(32, -64, 0);
    item.pose = GridPose {
        rotation: DQuat::from_xyzw(0., 0., 1., 0.),
        translation: DVec3::splat(base),
    };
    let settings = RaySettings {
        range_m: 32.,
        ..Default::default()
    };
    let eye = DVec3::splat(base) + DVec3::new(-32.25, 64.5, 0.125);
    let frame = scene.prepare(&[item], eye, settings, 0, 1).unwrap();
    assert_eq!(frame.builds, [item.chunk]);
    let first = frame.instances[0];
    assert_eq!(
        first.transform,
        [-1., 0., 0., 0.25, 0., -1., 0., -0.5, 0., 0., 1., -0.125]
    );
    assert_eq!(first.custom_data, 0);
    assert_eq!(first.mask, 0xff);
    let later = scene
        .prepare(&[item], eye + DVec3::X, settings, 1, 0)
        .unwrap();
    assert!(later.builds.is_empty());
    assert_eq!(later.instances[0].transform[3], -0.75);
    // A quarter-turn distinguishes the two matrix conventions even away
    // from the translation column. The chunk intersects the range sphere
    // although its grid-local origin lies outside that sphere.
    let s = std::f64::consts::FRAC_1_SQRT_2;
    item.pose.rotation = DQuat::from_xyzw(0., 0., s, s);
    let rotated_eye = DVec3::splat(base) + DVec3::new(33., 63., 31.);
    let quarter = scene.prepare(&[item], rotated_eye, settings, 2, 0).unwrap();
    assert!(quarter.builds.is_empty());
    let expected = [0., -1., 0., 31., 1., 0., 0., -31., 0., 0., 1., -31.];
    for (x, y) in quarter.instances[0].transform.into_iter().zip(expected) {
        assert!((x - y).abs() < 1e-5);
    }
    let far = scene
        .prepare(&[item], eye + 100. * DVec3::Y, settings, 3, 1)
        .unwrap();
    assert!(far.instances.is_empty());
    assert!(scene.geometry(item.chunk).is_none());
}

#[test]
fn budget_and_updates_never_expose_removed_or_stale_instances() {
    let quads = [quad(Face::NegZ), quad(Face::PosY)];
    let mut scene = RayScene::default();
    let mut a = resident(1, &quads);
    let b = resident(2, &quads[..1]);
    let settings = RaySettings::default();
    let first = scene.prepare(&[b, a], DVec3::ZERO, settings, 0, 1).unwrap();
    assert_eq!(first.builds, [a.chunk]);
    assert_eq!(first.deferred, 1);
    let both = scene.prepare(&[a, b], DVec3::ZERO, settings, 1, 1).unwrap();
    assert_eq!(both.builds, [b.chunk]);
    assert_eq!(both.quad_offsets, [0, 2]);
    assert_eq!(both.instances[1].custom_data, 1);
    a.revision += 1;
    let pending = scene.prepare(&[a], DVec3::ZERO, settings, 2, 0).unwrap();
    assert!(pending.instances.is_empty());
    assert!(scene.geometry(a.chunk).is_none());
    assert!(scene.geometry(b.chunk).is_none());
    assert!(scene.prepare(&[a, a], DVec3::ZERO, settings, 3, 2).is_err());
    let periodic = RaySettings {
        as_update: AsUpdate::EveryN(2),
        ..settings
    };
    for frame in 4..=6 {
        let update = scene
            .prepare(&[a], DVec3::ZERO, periodic, frame, 1)
            .unwrap();
        assert_eq!(update.builds.len(), usize::from(frame != 5));
    }
    let always = RaySettings {
        as_update: AsUpdate::EveryFrame,
        ..settings
    };
    for frame in 7..=10 {
        let current = scene
            .prepare(&[b, a], DVec3::ZERO, always, frame, 1)
            .unwrap();
        assert_eq!(
            current.builds,
            [if frame.is_multiple_of(2) {
                a.chunk
            } else {
                b.chunk
            }]
        );
        assert_eq!(current.instances.len(), 2);
    }
    // A failed replacement must not commit an earlier item in its batch.
    let bad_words = [PackedQuad { w0: 6 << 25, w1: 0 }];
    let bad = ResidentMesh {
        revision: 3,
        quads: &bad_words,
        ..b
    };
    let changed = ResidentMesh {
        revision: 3,
        quads: &quads[..1],
        ..a
    };
    assert!(
        scene
            .prepare(&[changed, bad], DVec3::ZERO, always, 11, 2)
            .is_err()
    );
    assert_eq!(scene.geometry(a.chunk).unwrap().surfaces.len(), 2);
}

/// The top of Heimat's sea at level 4 (21,856 m) is drawn at 21,845 m while the camera belongs to
/// Heimat. The structure follows the G-buffer, and a change of the frame's body rebuilds it.
#[test]
fn coarse_water_is_traced_where_the_g_buffer_draws_it() {
    let up = UpMode::Face(Face::PosZ);
    let top = PackedQuad::new([0, 0, 21], 1, 1, Face::PosZ, MaterialId(42), 0, false).unwrap();
    let quads = [top];
    let item = |sea| ResidentMesh {
        origin: IVec3::new(0, 0, 21_504),
        level: 4,
        corners: CoarseCorners::new(4, 1365, 0, up, 1).with_sea(sea),
        ..resident(1, &quads)
    };
    let eye = DVec3::new(0., 0., 21_900.);
    let settings = RaySettings::default();
    let mut scene = RayScene::default();
    for (frame, sea, height) in [(0, 20_480., 341.), (1, 20_480., 341.), (2, 0., 352.)] {
        let update = scene
            .prepare(&[item(sea)], eye, settings, frame, 1)
            .unwrap();
        assert_eq!(update.builds.len(), usize::from(frame != 1));
        let geometry = scene.geometry(item(sea).chunk).unwrap();
        assert!(geometry.vertices.iter().all(|v| v[2] == height));
    }
}

/// Heimat's far levels draw a chunk below a negative face up to 170 m further in. The pickup
/// range counts from there, 100 m from the eye, not from the lattice box 270 m away.
#[test]
fn the_pickup_range_counts_from_the_box_a_mirrored_chunk_is_drawn_in() {
    let quads = [quad(Face::PosZ)];
    let item = |flags| ResidentMesh {
        origin: IVec3::new(0, 0, -32_768),
        level: 8,
        corners: CoarseCorners::new(8, 1365, flags, UpMode::Face(Face::NegZ), 0),
        ..resident(1, &quads)
    };
    let eye = DVec3::new(100., 100., -24_576. + 270.);
    let count = |flags| {
        let settings = RaySettings::default();
        assert_eq!(settings.range_m, 256.);
        let frame = RayScene::default().prepare(&[item(flags)], eye, settings, 0, 1);
        frame.unwrap().instances.len()
    };
    assert_eq!([count(0), count(75 << 20 | 9 << 28)], [0, 1]);
}

#[test]
fn ray_query_programs_require_the_dedicated_naga_target() {
    let library = library();
    let target = ShaderTarget::ray_query();
    assert!(
        target
            .capabilities()
            .contains(wgpu::naga::valid::Capabilities::RAY_QUERY)
    );
    let programs = library
        .files()
        .iter()
        .filter(|f| f.path.starts_with("ray_query/"))
        .collect::<Vec<_>>();
    assert!(!programs.is_empty());
    let mut entries = Vec::new();
    for file in programs {
        assert!(matches!(
            library.validate(file.path, &ShaderTarget::baseline()),
            Err(ShaderError::MissingFeatures { .. })
        ));
        let checked = library.validate(file.path, &target).unwrap();
        let module = checked.module;
        assert!(module.special_types.ray_desc.is_some());
        assert!(module.special_types.ray_intersection.is_some());
        let (scene, _) = module
            .global_variables
            .iter()
            .find(|(_, v)| v.name.as_deref() == Some("scene"))
            .unwrap();
        for i in 0..module.entry_points.len() {
            assert!(!checked.info.get_entry_point(i)[scene].is_empty());
        }
        assert!(
            module
                .functions
                .iter()
                .any(
                    |(_, f)| f.expressions.iter().any(|(_, expression)| matches!(
                        expression,
                        wgpu::naga::Expression::RayQueryGetIntersection {
                            committed: true,
                            ..
                        }
                    ))
                )
        );
        let uniform = module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("RayUniform"))
            .unwrap()
            .1;
        assert!(
            matches!(uniform.inner, wgpu::naga::TypeInner::Struct {span,..} if span as usize == size_of::<RayUniform>())
        );
        entries.extend(module.entry_points.into_iter().map(|ep| ep.name));
    }
    entries.sort();
    assert_eq!(entries, ["cs_rt_diffuse", "cs_rt_shadows"]);
}
