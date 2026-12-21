//! H-F2 through the real G-buffer and deferred pass, H-F5 through the TAA resolve.
use super::*;
use crate::bodies::SelfShadow;
use crate::gpu::{GpuError, GpuOptions};
use crate::headless::HeadlessTarget;
use crate::material::GpuMaterial;
use crate::texture::TextureArrayBuilder;
use crate::voxel::{ChunkUpload, FACE_STORAGE_ORDER, GridPose, LayerCounts, ObjectDesc, ObjectId};
use cp_core::ids::MaterialId;
use cp_core::math::{DQuat, DVec3, IAabb, IVec3, Vec3};
use cp_core::quad::PackedQuad;

#[path = "cloud_tests.rs"]
mod cloud_tests;
#[path = "mirror_tests.rs"]
mod mirror_tests;
#[path = "scale_tests.rs"]
mod scale_tests;
#[path = "shade_tests.rs"]
mod shade_tests;
use crate::sky::perf;

fn gpu() -> Option<GpuContext> {
    crate::gpu::testing::init_logging();
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip("voxel universe hooks", &e);
            None
        }
        Err(e) => panic!("{e}"),
    }
}

struct Cube {
    renderer: VoxelRenderer,
    object: ObjectId,
    camera: Camera,
    lighting: Lighting,
    target: HeadlessTarget,
}

#[test]
fn e5_only_startup_counts_real_pipelines_without_e4_surface_variants() {
    let Some(gpu) = gpu() else { return };
    let count = || {
        let report = gpu.instance.generate_report().unwrap().hub;
        report.render_pipelines.num_kept_from_user + report.compute_pipelines.num_kept_from_user
    };
    let config = VoxelRendererConfig {
        pool_bytes: 1 << 20,
        upload_budget_bytes: 1 << 20,
        max_draw_items: 64,
        max_objects: 4,
        ..VoxelRendererConfig::for_tier(gpu.caps.tier, wgpu::TextureFormat::Rgba8UnormSrgb)
    };
    let materials = MaterialTable::new(&gpu, &[GpuMaterial::default()]).unwrap();
    let mut white = TextureArrayBuilder::new("white", TextureArrayKind::Albedo, 1, 1).unwrap();
    white.push_layer(&[&[255; 4]]).unwrap();
    let before = count();
    let mut renderer =
        VoxelRenderer::new_e5(&gpu, &config, materials, white.build(&gpu).unwrap()).unwrap();
    assert_eq!(count() - before, PIPELINE_COUNT - 4);
    assert_eq!(renderer.pipeline_count(), count() - before);
    renderer
        .configure_e5(&gpu, scale_tests::settings(1.), true)
        .unwrap();
    assert_eq!(renderer.pipeline_count(), count() - before);
    assert_eq!(count() - before + 10, 59);
    renderer
        .prepare_plants(&gpu, &[bytemuck::Zeroable::zeroed()], 1)
        .unwrap();
    for tier in [
        crate::settings::Tier::High,
        crate::settings::Tier::Low,
        crate::settings::Tier::High,
    ] {
        let mut settings = scale_tests::settings(1.);
        settings.tier = Some(tier);
        renderer.configure_e5(&gpu, settings, true).unwrap();
        assert_eq!(
            renderer.ids.plants.is_some(),
            tier == crate::settings::Tier::High
        );
        assert_eq!(renderer.pipeline_count(), count() - before);
        assert_eq!(count() - before + 10, 60);
    }
    renderer.prepare_soft_half(&gpu).unwrap();
    renderer.prepare_soft_half(&gpu).unwrap();
    for live in [true, false, true] {
        renderer
            .configure_e5(&gpu, scale_tests::settings(1.), live)
            .unwrap();
        let light = renderer.light.as_ref().unwrap();
        assert_eq!(light.illumination.soft_half.is_some(), live);
        assert_eq!(renderer.pipeline_count(), count() - before);
        assert_eq!(count() - before + 10, 61);
    }
}

impl Cube {
    fn new(gpu: &GpuContext, temporal_aa: bool) -> Self {
        Self::with_material(
            gpu,
            temporal_aa,
            GpuMaterial {
                roughness: 1.,
                average_color: [1.; 3],
                ..Default::default()
            },
        )
    }

    fn with_material(gpu: &GpuContext, temporal_aa: bool, material: GpuMaterial) -> Self {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let config = VoxelRendererConfig {
            temporal_aa,
            target_format: format,
            max_objects: 4,
            max_draw_items: 64,
            pool_bytes: 1 << 20,
            upload_budget_bytes: 1 << 20,
            anisotropy: 1,
        };
        let materials = MaterialTable::new(gpu, &[material]).unwrap();
        let mut white = TextureArrayBuilder::new("white", TextureArrayKind::Albedo, 1, 1).unwrap();
        white.push_layer(&[&[255; 4]]).unwrap();
        let mut renderer =
            VoxelRenderer::new(gpu, &config, materials, white.build(gpu).unwrap()).unwrap();
        let object = Self::add_cube(&mut renderer, GridPose::IDENTITY);
        let eye = DVec3::new(16., 16., 56.);
        Self {
            renderer,
            object,
            camera: Camera::look_at(eye, eye - DVec3::Z, DVec3::Y, 1.),
            lighting: Lighting::default(),
            target: HeadlessTarget::new(gpu, 64, 64, format).unwrap(),
        }
    }

    fn add_cube(renderer: &mut VoxelRenderer, pose: GridPose) -> ObjectId {
        let object = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::ZERO, IVec3::splat(32)),
                pose,
            })
            .unwrap();
        let quads = FACE_STORAGE_ORDER.map(|face| {
            let mut min = [8; 3];
            if !face.is_negative() {
                min[face.axis()] = 23;
            }
            PackedQuad::new(min, 16, 16, face, MaterialId(0), 0, false).unwrap()
        });
        renderer
            .scene_mut()
            .insert_chunk(&ChunkUpload {
                object,
                quads: &quads,
                origin: IVec3::ZERO,
                level: 0,
                layers: [
                    LayerCounts::from_slots([1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0]),
                    LayerCounts::EMPTY,
                    LayerCounts::EMPTY,
                ],
            })
            .unwrap();
        object
    }

    fn render(&mut self, gpu: &GpuContext) -> FrameStats {
        self.renderer
            .render(
                gpu,
                &FrameInput {
                    camera: &self.camera,
                    lighting: &self.lighting,
                    target: self.target.view(),
                    target_size: self.target.size(),
                    overlay: None,
                },
            )
            .unwrap()
    }

    fn hdr(&self, gpu: &GpuContext) -> Vec<[f32; 4]> {
        self.layer(gpu, 5)
    }

    /// The post-TAA sky layer of the last frame with extras.
    fn sky(&self, gpu: &GpuContext) -> Vec<[f32; 4]> {
        self.layer(gpu, 6)
    }

    fn layer(&self, gpu: &GpuContext, index: usize) -> Vec<[f32; 4]> {
        half_float_texels(
            gpu,
            self.renderer.transient_bindings.as_ref().unwrap().views[index].texture(),
        )
    }

    /// The last frame's TAA resolve as `far_terrain` and the sky layer read it (alpha = T).
    fn resolve(&self, gpu: &GpuContext) -> Vec<[f32; 4]> {
        half_float_texels(gpu, self.renderer.taa_resolve().unwrap().0.texture())
    }
}

/// The texels of an `Rgba16Float` texture, rows first.
fn half_float_texels(gpu: &GpuContext, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
    let row = texture.width() * 8;
    assert!(row.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("universe test HDR"),
        size: u64::from(row * texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    let words = read_rows(
        gpu,
        &staging,
        row / 4,
        texture.height(),
        row,
        "universe test HDR",
    )
    .unwrap();
    let half = |bits: u16| {
        let exponent = i32::from((bits >> 10) & 31);
        assert!(
            exponent < 31 && bits & 0x8000 == 0,
            "invalid radiance {bits:x}"
        );
        let significand = (bits & 1023) + if exponent == 0 { 0 } else { 1024 };
        f32::from(significand) * det::powi(2., exponent.max(1) - 25)
    };
    words
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[rg, ba]| [rg as u16, (rg >> 16) as u16, ba as u16, (ba >> 16) as u16].map(half))
        .collect()
}

fn table() -> UniverseData {
    let mut u = UniverseData {
        header: [1, 3, 0, 0],
        exposure_fill: [2., 0., 0., 0.],
        ..Default::default()
    };
    u.air.extinction_day[3] = 1.;
    for light in &mut u.lights[..2] {
        light.centre_radius = [0., 0., -40., 8.];
        light.rotation[3] = 1.;
        light.sun_angle = [0.6, 0., 0.8, 0.009];
        light.shine_dir = [0., 0., 1., 0.];
        light.shadow = SelfShadow {
            outer_shape: [0.1, 1., 2., 1.],
            inner_slab: [2., 0.02, 0.03, 0.],
        };
    }
    u
}

#[test]
fn slot_one_cube_uses_its_table_and_inactive_restores_legacy_rgba() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.render(&gpu);
    let legacy = cube.hdr(&gpu);
    assert!(legacy.iter().all(|px| px[3] == 1.));
    let mut u = table();
    u.lights[1].solar_rgb = [3., 1., 0., 0.];
    u.lights[1].shine_rgb = [0., 0., 2., 0.];
    cube.renderer.set_pre_exposure(2.);
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    assert!(
        cube.renderer
            .set_universe(&gpu, Some(&u.bytes()[1..]))
            .is_err()
    );
    cube.render(&gpu);
    let hdr = cube.hdr(&gpu);
    let face = hdr[32 * 64 + 32];
    for (got, irradiance) in face.into_iter().zip([3. * 0.8, 0.8, 2.]) {
        let want = irradiance * 2. / std::f32::consts::PI;
        assert!(
            (got - want).abs() <= 0.02 * want,
            "slot-1 HDR {face:?}, expected {want}"
        );
    }
    assert_eq!(face[3], 0.);
    assert_eq!(hdr[0], [0., 0., 0., 1.]);

    // The camera's daylight, ambient and fog must contribute nothing to an unlit far face in space.
    u.lights[1].solar_rgb = [0.; 4];
    u.lights[1].shine_rgb = [0.; 4];
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    cube.render(&gpu);
    assert_eq!(cube.hdr(&gpu)[32 * 64 + 32], [0.; 4]);
    for disabled in [Some(UniverseData::default().bytes().as_slice()), None] {
        cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        cube.renderer.set_universe(&gpu, disabled).unwrap();
        cube.render(&gpu);
        assert_eq!(cube.hdr(&gpu), legacy);
    }
}

#[test]
fn near_cube_uses_local_sun_planetshine_and_daylight_ambient() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.lighting = Lighting {
        up: Vec3::Z,
        sun_direction: Vec3::Z,
        sun_color: Vec3::ZERO,
        sky_light: Vec3::Z,
        ground: Vec3::Z,
        ambient: 1.,
        fog_density: 0.,
        ..Lighting::default()
    };
    let mut u = table();
    u.lights[0].sun_angle = [0., 0., 1., 0.009];
    u.lights[0].solar_rgb = [3., 0., 0., 0.];
    u.lights[0].shine_rgb = [0., 2., 0., 0.];
    let centre = 32 * 64 + 32;
    for (sun_z, day) in [(1., true), (-1., false)] {
        u.lights[0].sun_angle[2] = sun_z;
        cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        cube.render(&gpu);
        let [red, green, blue, alpha] = cube.hdr(&gpu)[centre];
        assert_eq!(alpha, 0.);
        assert!(
            (green - 4. / std::f32::consts::PI).abs() < 0.025,
            "planetshine {green}"
        );
        if day {
            assert!(red > 1.8 && blue > 0.95, "direct {red}, ambient {blue}");
        } else {
            assert_eq!([red, blue], [0., 0.]);
        }
    }
}

#[test]
fn universe_debug_views_show_slot_visibility_and_transmission() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    let mut u = table();
    u.star = [0., 0., 10000., 50.];
    u.header[2] = 1;
    u.lights[1].occluders = [1, 0, 0, 0];
    u.occluders[0].centre = [0., 0., 200., 0.];
    u.occluders[0].rotation[3] = 1.;
    u.occluders[0].half_extents = [8., 8., 8., 0.];
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    let centre = 32 * 64 + 32;
    cube.renderer
        .debug_view_mut()
        .select(DebugView::BodySlot)
        .unwrap();
    cube.render(&gpu);
    let hdr = cube.hdr(&gpu);
    assert_eq!(hdr[0], [0., 0., 0., 1.]);
    for (got, want) in hdr[centre].into_iter().zip([0.95, 0.60, 0.15, 0.]) {
        assert!((got - want).abs() < 0.001);
    }
    cube.renderer
        .debug_view_mut()
        .select(DebugView::Eclipse)
        .unwrap();
    cube.render(&gpu);
    assert_eq!(cube.hdr(&gpu)[centre], [0.; 4]);
    u.lights[1].occluders[0] = 0;
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    cube.render(&gpu);
    assert_eq!(cube.hdr(&gpu)[centre], [1., 1., 1., 0.]);
    cube.renderer
        .debug_view_mut()
        .select(DebugView::Transmittance)
        .unwrap();
    cube.render(&gpu);
    let hdr = cube.hdr(&gpu);
    assert_eq!(hdr[0], [1.; 4]);
    assert_eq!(hdr[centre], [0.; 4]);
}

#[test]
fn clouds_transmit_the_sky_and_cover_far_geometry_before_exposure() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.lighting.up = -Vec3::Z;
    cube.lighting.sun_direction = -Vec3::Z;
    cube.lighting.sun_angular_radius = 0.1;
    // At this anchor the zenith ray crosses the edge of a procedural cloud.
    let offset = DVec3::new(1500., 1800., 0.);
    cube.camera.position += offset;
    cube.renderer
        .scene_mut()
        .set_object_pose(
            cube.object,
            GridPose {
                translation: offset,
                ..GridPose::IDENTITY
            },
        )
        .unwrap();
    cube.renderer.set_space(0., 1.);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    let u = table();
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    cube.render(&gpu);
    let geometry = cube.hdr(&gpu);
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    cube.render(&gpu);
    let sky = cube.hdr(&gpu);
    let mut cloudy = 0;
    for (face, bg) in geometry.iter().zip(&sky) {
        if face[3] == 0. {
            // A black receiver plus scatter and cloud must match that ray in the empty sky.
            for i in 0..3 {
                assert!((face[i] - bg[i]).abs() < 0.004, "{face:?} {bg:?}");
            }
            if bg[3] > 0. && bg[3] < 0.99 {
                cloudy += 1;
            }
        }
    }
    assert!(cloudy > 10, "{cloudy} cloud-covered cube pixels");
    cube.renderer.set_universe(&gpu, None).unwrap();
    cube.render(&gpu);
    let legacy = cube.hdr(&gpu);
    let centre = 32 * 64 + 32;
    assert!(legacy[centre][0] > sky[centre][0] + 1., "legacy solar core");
}

#[test]
fn rebasing_a_static_scene_preserves_taa_and_the_image() {
    let Some(gpu) = gpu() else { return };
    let mut control = Cube::new(&gpu, true);
    let mut switched = Cube::new(&gpu, true);
    let second_pose = GridPose {
        rotation: DQuat::from_xyzw(0., 1., 0., 0.),
        translation: DVec3::new(44., 6., 20.),
    };
    let warm = |scene: &mut Cube| {
        // The procedural cloud layer is anchored in F. Here the sky is clear in both frames.
        scene.renderer.set_space(0., 0.);
        let second = Cube::add_cube(&mut scene.renderer, second_pose);
        scene
            .renderer
            .scene_mut()
            .set_object_moving(second, true)
            .unwrap();
        for frame in 0..8 {
            assert_eq!(scene.render(&gpu).taa_cut, frame == 0);
        }
        second
    };
    warm(&mut control);
    let second = warm(&mut switched);
    let change = RelativeTransform {
        // A 120° cyclic permutation of the axes, and a displacement of millions of metres.
        rotation: DQuat::from_xyzw(0.5, 0.5, 0.5, 0.5),
        translation: DVec3::new(9_000_000., -4_000_000., 7_000_000.),
    };
    switched.camera = switched.camera.rebased(&change);
    switched.lighting.up = change
        .transform_direction(switched.lighting.up.as_dvec3())
        .as_vec3();
    switched.lighting.sun_direction = change
        .transform_direction(switched.lighting.sun_direction.as_dvec3())
        .as_vec3();
    let size = switched.target.size();
    assert!(switched.renderer.is_taa_cut(&switched.camera, size));
    switched.renderer.rebase(change);
    assert!(!switched.renderer.is_taa_cut(&switched.camera, size));
    for (id, old) in [(switched.object, GridPose::IDENTITY), (second, second_pose)] {
        assert_eq!(switched.renderer.scene().object(id).unwrap().pose, old);
        switched
            .renderer
            .scene_mut()
            .set_object_pose(id, old.rebased(&change))
            .unwrap();
    }
    assert!(!control.render(&gpu).taa_cut);
    assert!(!switched.render(&gpu).taa_cut);
    for (a, b) in control
        .renderer
        .scene()
        .objects_cpu()
        .iter()
        .zip(switched.renderer.scene().objects_cpu())
    {
        assert_eq!(a.anchor, b.anchor);
        assert_eq!(a.prev_local_to_clip, b.prev_local_to_clip);
    }
    let a = control.target.capture_image(&gpu).unwrap();
    let b = switched.target.capture_image(&gpu).unwrap();
    let pixels = a.pixels.len() / 4;
    let mut exact = 0;
    let mut within_one = 0;
    for (a, b) in a
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0)
    {
        exact += usize::from(a == b);
        within_one += usize::from(a.iter().zip(b).all(|(&x, &y)| x.abs_diff(y) <= 1));
    }
    log::info!("rebase: {exact}/{pixels} pixels identical, {within_one}/{pixels} within 1/255");
    assert!(1000 * within_one >= 999 * pixels, "{within_one}/{pixels}");
    switched.camera.position.x += 1_000_000.;
    assert!(switched.render(&gpu).taa_cut, "a real camera jump cuts");
}

#[test]
fn eclipse_tiles_track_exact_pixels_across_depth_slot_and_contact_edges() {
    let Some(gpu) = gpu() else { return };
    let mut scene = Cube::new(&gpu, false);
    scene.camera.position = DVec3::new(16., 24., 32.);
    scene.target = HeadlessTarget::new(&gpu, 512, 291, scene.target.format()).unwrap();
    let other = Cube::add_cube(
        &mut scene.renderer,
        GridPose {
            translation: DVec3::new(9., 7., -18.),
            ..GridPose::IDENTITY
        },
    );
    scene
        .renderer
        .scene_mut()
        .set_object_light(other, 1)
        .unwrap();
    scene
        .renderer
        .debug_view_mut()
        .select(DebugView::Eclipse)
        .unwrap();
    let layout = &scene.renderer.pipelines.lighting;
    let exact = perf::fullscreen(
        &gpu,
        ShaderLibrary::builtin()
            .preprocess("voxel/lighting.wgsl")
            .unwrap()
            .text(),
        "vs_fullscreen",
        "fs_lighting",
        &[
            Some(&layout.get_bind_group_layout(0)),
            Some(&layout.get_bind_group_layout(1)),
        ],
    );
    let active = scene
        .renderer
        .pipelines
        .universe
        .as_ref()
        .unwrap()
        .e4
        .as_ref()
        .unwrap()[0][0]
        .clone();
    let mut partials = 0;
    let mut cached_penumbra = false;
    let mut compare = |scene: &mut Cube, u: &UniverseData, pose: usize| {
        scene.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        scene.renderer.reference_lighting = false;
        scene
            .renderer
            .pipelines
            .universe
            .as_mut()
            .unwrap()
            .e4
            .as_mut()
            .unwrap()[0][0] = active.clone();
        scene.render(&gpu);
        let cached = scene.hdr(&gpu);
        if !cached_penumbra {
            let tiles = &scene
                .renderer
                .transient_bindings
                .as_ref()
                .unwrap()
                .eclipse
                .as_ref()
                .unwrap()
                .buffer;
            let bytes = tiles.size();
            let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("eclipse tile probe"),
                size: bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            enc.copy_buffer_to_buffer(tiles, 0, &staging, 0, bytes);
            gpu.queue.submit([enc.finish()]);
            let words = read_rows(
                &gpu,
                &staging,
                bytes as u32 / 4,
                1,
                bytes as u32,
                "eclipse tiles",
            )
            .unwrap();
            cached_penumbra = words.as_chunks::<8>().0.iter().any(|t| {
                f32::from_bits(t[3]) >= 0.
                    && t[4..].iter().all(|v| {
                        let v = f32::from_bits(*v);
                        v > 0. && v < 1.
                    })
            });
        }
        scene.renderer.reference_lighting = true;
        scene.renderer.has_eclipse = false;
        scene
            .renderer
            .pipelines
            .universe
            .as_mut()
            .unwrap()
            .e4
            .as_mut()
            .unwrap()[0][0] = exact.clone();
        scene.render(&gpu);
        let reference = scene.hdr(&gpu);
        let mut endpoints = [0; 2];
        let mut sum = 0.;
        let mut count = 0;
        for (got, want) in cached.iter().zip(reference) {
            if want[0] == 0. || want[0] == 1. {
                assert_eq!(got[0], want[0], "contact endpoint, pose {pose}");
                if want[3] == 0. {
                    endpoints[want[0] as usize] += 1;
                }
            } else {
                sum += (got[0] - want[0]).abs();
                count += 1;
            }
        }
        partials += count;
        assert!(sum <= 0.02 * count as f32, "pose {pose}: {sum} / {count}");
        endpoints
    };

    let mut u = table();
    u.star = [60000., 0., 80000., 1200.];
    u.header[2] = 2;
    u.lights[0].occluders = [1, 0, 0, 0];
    u.lights[1].occluders = [1, 1, 0, 0];
    for (i, offset) in [-3., -0.5, 0., 0.3, 2., 4.].into_iter().enumerate() {
        u.star_rotation = DQuat::from_rotation_x(i as f64 * 0.21).as_quat().to_array();
        for (j, b) in u.occluders[..2].iter_mut().enumerate() {
            b.centre = [60. + offset + j as f32 * 2., 0., 72., 0.];
            b.half_extents = [2., 2., 2., 0.];
            b.rotation = DQuat::from_rotation_z(i as f64 * 0.17).as_quat().to_array();
        }
        if i >= 4 {
            u.lights[0].occluders = [2, 0, 1, 0];
        }
        compare(&mut scene, &u, i);
    }
    // A tilted view gives the receiver a depth gradient within each tile.
    scene.camera.orientation = DQuat::from_rotation_y(0.13);
    u.lights[0].occluders = [1, 0, 0, 0];
    compare(&mut scene, &u, 6);

    // Reuse the two U14 conjunctions. Scaling all lengths together preserves
    // both silhouettes and fits the receiving planet to the 16 m voxel cube.
    const HOME: [[[f32; 4]; 4]; 2] = include!("../../tests/common/home_eclipses.in");
    scene
        .renderer
        .scene_mut()
        .set_object_fade(other, 0)
        .unwrap();
    for (kind, [star, rotation, blocker, blocker_rotation]) in HOME.into_iter().enumerate() {
        let xyz = |a: [f32; 4]| DVec3::new(a[0].into(), a[1].into(), a[2].into());
        let radius = [20480., 2750.][kind];
        let scale = 8. / radius;
        let ray = xyz(blocker) - xyz(star);
        let (eye, aim, half_height) = if kind == 0 {
            let centre = xyz(blocker) + ray * ((radius - xyz(blocker).z) / ray.z);
            (centre + 60000. * DVec3::Z, centre, 5000.)
        } else {
            (xyz(blocker), -radius * DVec3::X, 3000.)
        };
        let world = |p| DVec3::splat(16.) + p * scale;
        scene.camera = Camera::look_at(
            world(eye),
            world(aim),
            DVec3::Y,
            (2. * det::atan2(half_height, eye.distance(aim))) as f32,
        );
        scene
            .renderer
            .scene_mut()
            .set_object_light(scene.object, kind as u8)
            .unwrap();
        u.star = ((xyz(star) - eye) * scale)
            .as_vec3()
            .extend(star[3] * scale as f32)
            .to_array();
        u.star_rotation = rotation;
        u.lights[kind].centre_radius = (-eye * scale).as_vec3().extend(8.).to_array();
        u.lights[kind].occluders = [1, 0, 0, 0];
        u.occluders[0].centre = ((xyz(blocker) - eye) * scale)
            .as_vec3()
            .extend(0.)
            .to_array();
        u.occluders[0].rotation = blocker_rotation;
        u.occluders[0].half_extents = [blocker[3] * scale as f32; 4];
        u.occluders[0].half_extents[3] = 0.;
        let [umbra, clear] = compare(&mut scene, &u, 7 + kind);
        assert!(umbra > 1000);
        if kind == 0 {
            assert!(clear > 1000);
        }
    }
    assert!(partials > 1000);
    assert!(
        cached_penumbra,
        "the scene must exercise penumbra interpolation"
    );
}

/// Provisional §6.8 comparison, using the same actual geometry and camera in every case.
#[test]
#[ignore = "explicit release GPU timing"]
#[allow(clippy::print_stderr)]
fn integrated_lighting_timing() {
    let Some(gpu) = gpu() else { return };
    let mut scene = Cube::new(&gpu, false);
    if !scene.renderer.frame_graph().gpu_timing_enabled() {
        eprintln!("GPU timestamps unavailable");
        return;
    }
    scene.target = HeadlessTarget::new(&gpu, 1920, 1080, scene.target.format()).unwrap();
    scene.camera.position = DVec3::new(16., 24., 32.);
    let offset = DVec3::new(144., 80., -304.);
    let far = Cube::add_cube(
        &mut scene.renderer,
        GridPose {
            translation: offset,
            ..GridPose::IDENTITY
        },
    );
    scene.renderer.scene_mut().set_object_light(far, 1).unwrap();
    let mut lit = table();
    lit.exposure_fill[0] = 1.;
    lit.star = [60000., 0., 80000., 900.];
    scene.lighting.sun_direction = Vec3::new(0.6, 0., 0.8);
    for (light, translation) in lit.lights[..2].iter_mut().zip([DVec3::ZERO, offset]) {
        light.centre_radius = (DVec3::splat(16.) + translation - scene.camera.position)
            .as_vec3()
            .extend(8.)
            .to_array();
        light.solar_rgb = [3., 3., 3., 0.];
        light.shine_rgb = [0.01; 4];
    }
    let mut eclipse = lit;
    eclipse.header[2] = 1;
    eclipse.lights[0].occluders = [1, 0, 0, 0];
    eclipse.occluders[0].centre = [60., 0., 72., 0.];
    eclipse.occluders[0].rotation[3] = 1.;
    eclipse.occluders[0].half_extents = [2., 2., 2., 0.];
    let current = [
        scene.renderer.pipelines.lighting.clone(),
        scene
            .renderer
            .pipelines
            .universe
            .as_ref()
            .unwrap()
            .e4
            .as_ref()
            .unwrap()[0][0]
            .clone(),
        scene
            .renderer
            .pipelines
            .universe
            .as_ref()
            .unwrap()
            .e4
            .as_ref()
            .unwrap()[1][0]
            .clone(),
    ];
    let mut pipelines = vec![("current", current)];
    for (variable, name) in [
        ("CP_E4_REFERENCE", "round1"),
        ("CP_E3_REFERENCE", "pre-round1"),
    ] {
        let Some(src) = perf::reference_from(variable, "voxel/lighting.wgsl") else {
            continue;
        };
        let layout = &pipelines[0].1[0];
        let reference = perf::fullscreen(
            &gpu,
            &src,
            "vs_fullscreen",
            "fs_lighting",
            &[
                Some(&layout.get_bind_group_layout(0)),
                Some(&layout.get_bind_group_layout(1)),
            ],
        );
        pipelines.insert(0, (name, [reference.clone(), reference.clone(), reference]));
    }
    let mut runs = vec![[Vec::new(), Vec::new(), Vec::new()]; pipelines.len()];
    let mut tile_times = Vec::new();
    // Keep each replay's timestamp ring and attachments. Submit all three
    // consecutive frames before waiting, and rotate their order each round.
    let mut graphs = [(); 3].map(|()| {
        (
            FrameGraph::new(&gpu, graph_desc(true).0, scene.target.size()).unwrap(),
            None,
        )
    });
    let tables = [
        None,
        Some(lit.bytes().as_slice()),
        Some(eclipse.bytes().as_slice()),
    ];
    for frame in 0..110 {
        for offset in 0..pipelines.len() {
            let variant = (frame + offset) % pipelines.len();
            let (label, pipeline) = &pipelines[variant];
            scene.renderer.reference_lighting = *label != "current";
            let e4 = scene
                .renderer
                .pipelines
                .universe
                .as_mut()
                .unwrap()
                .e4
                .as_mut()
                .unwrap();
            [scene.renderer.pipelines.lighting, e4[0][0], e4[1][0]] = pipeline.clone();
            let mut ids = [0; 3];
            for step in 0..3 {
                let mode = (frame + step) % 3;
                let (graph, bindings) = &mut graphs[mode];
                std::mem::swap(&mut scene.renderer.graph, graph);
                std::mem::swap(&mut scene.renderer.transient_bindings, bindings);
                scene.renderer.set_universe(&gpu, tables[mode]).unwrap();
                if *label != "current" {
                    scene.renderer.has_eclipse = false;
                    if tables[mode].is_none() {
                        // The historical shaders select E3 from the uniform.
                        gpu.queue.write_buffer(
                            scene.renderer.buffers.universe.as_ref().unwrap(),
                            0,
                            UniverseData::default().bytes(),
                        );
                    }
                }
                ids[mode] = scene.render(&gpu).frame;
                std::mem::swap(&mut scene.renderer.graph, graph);
                std::mem::swap(&mut scene.renderer.transient_bindings, bindings);
            }
            gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            for (mode, (graph, _)) in graphs.iter_mut().enumerate() {
                graph.collect_timings();
                let timings = graph.latest_timings().unwrap();
                assert_eq!(timings.frame, ids[mode]);
                let tiles = timings.pass("eclipse_tiles");
                assert_eq!(
                    tiles.is_some(),
                    *label == "current" && mode == 2,
                    "{label}, mode {mode}: unexpected eclipse dispatch schedule"
                );
                if frame >= 10 {
                    if let Some(t) = tiles {
                        tile_times.push(t.gpu_ms);
                    }
                    runs[variant][mode].push(
                        timings.pass("lighting").unwrap().gpu_ms + tiles.map_or(0., |p| p.gpu_ms),
                    );
                }
            }
        }
    }
    for ((label, _), samples) in pipelines.iter().zip(runs) {
        let [base, active, eclipse] = samples.map(perf::summary);
        eprintln!(
            "{label} {:?} 1080p n=100 median/P99 ms: inactive {base:.4?}, active {active:.4?}, eclipse {eclipse:.4?}",
            gpu.caps.adapter.backend
        );
    }
    eprintln!(
        "tile prepass median/P99 ms {:.4?}",
        perf::summary(tile_times)
    );
}

/// Extras without any drawer: the frame resolves and the renderer draws its own sky content.
struct NoExtras;

fn body_sky_frame() -> crate::sky::SkyFrame {
    crate::sky::SkyFrame {
        galaxy_to_render: DQuat::IDENTITY,
        eye_from_home_pc: DVec3::ZERO,
        points: vec![],
        sun_centre_m: [0.; 3],
        sun_rotation: [0., 0., 0., 1.],
        sun_half_edge_m: 0.,
        sun_flux_rgb: [0.; 3],
        sun_visible: 1.,
        air: Default::default(),
        exposure: 1.,
        aperture_gain: 1.,
        magnitude_limit: 17.,
        volume_weight: 0.,
    }
}

fn draw_body_sky(
    cube: &mut Cube,
    gpu: &GpuContext,
    table: &UniverseData,
    sky: &mut crate::sky::SkyRenderer,
    frame: &crate::sky::SkyFrame,
) -> Vec<[f32; 4]> {
    sky.set_frame(frame);
    cube.renderer
        .set_universe(gpu, Some(table.bytes()))
        .unwrap();
    cube.renderer
        .render_with(
            gpu,
            &FrameInput {
                camera: &cube.camera,
                lighting: &cube.lighting,
                target: cube.target.view(),
                target_size: cube.target.size(),
                overlay: None,
            },
            Some(sky),
        )
        .unwrap();
    cube.sky(gpu)
}

#[test]
fn far_silhouette_orders_stars_panorama_points_and_faces_by_depth() {
    use crate::sky::{SkyPoint, SkyRenderer, StarVertex};
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    // Remove the real mesh. The 3 px silhouette must also work in the holes
    // of the geometry fade, where a native depth test alone cannot hide anything.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    cube.renderer.set_space(1., 0.);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_stars(
        &gpu,
        &[StarVertex {
            offset_pc: [0., 0., -1.],
            flux_rgb: [0.001, 0., 0.],
        }],
    )
    .unwrap();
    sky.set_glow(&gpu, 1, &[[0.25, 0., 0., 0.]]).unwrap();
    let mut f = body_sky_frame();
    let point = SkyPoint {
        direction: [0., 0., -1.],
        depth: 0.1 / 800.,
        flux_rgb: [0., 0.001, 0.],
        weight: 1.,
    };
    f.points.push(point);
    let mut u = table();
    u.header[1] = 7;
    u.lights[2] = u.lights[1];
    u.lights[2].centre_radius = [0., 0., -800., 22.];
    u.lights[2].far = [1., 1., 1., 1.];
    u.far_faces[2] = [[0., 0., 1., 1.]; 6];
    let centre = 32 * 64 + 32;
    let behind = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    // Disable just the farther cube to measure stars, diffuse sky and point independently.
    assert!(behind[2] > 0.99);
    u.lights[2].far = [0.; 4];
    let clear = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    assert!(clear[0] > 0.26 && clear[1] > 0.1);
    u.lights[2].far = [1., 1., 1., 1.];
    u.lights[1].centre_radius = [0., 0., -312., 8.];
    u.lights[1].far = [1., 1., 1., 1.];
    let hidden = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    assert_eq!(hidden[..3], [0.; 3]);
    // In the 4 -> 2 px band the hull's occlusion fades with the geometry weight
    // (L32 (4)): at one half the farther face, the stars, the panorama and the
    // farther point keep one half each.
    u.lights[1].far[2] = 0.5;
    let faded = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    assert!(
        (faded[2] - 0.5 * behind[2]).abs() < 0.002 * behind[2],
        "farther face {faded:?} of {behind:?}"
    );
    u.lights[2].far = [0.; 4];
    let faded = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    for channel in 0..2 {
        assert!(
            (faded[channel] - 0.5 * clear[channel]).abs() < 0.002 * clear[channel],
            "channel {channel}: {faded:?} of {clear:?}"
        );
    }
    u.lights[2].far = [1., 1., 1., 1.];
    // A 10 px cube cannot erase a point that crosses in front of it.
    u.lights[1].far[2] = 1.;
    u.lights[1].centre_radius[2] = -94.;
    f.points[0].depth = 0.1 / 42.;
    let front = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f)[centre];
    assert_eq!(front[1], clear[1]);
    assert_eq!([front[0], front[2]], [0.; 2]);
}

/// A frame that recreates the renderer's transient bindings must not leave the far-body
/// drawer holding the receiver and coverage views of the replaced targets.
#[test]
fn far_body_bindings_end_with_the_transient_bindings() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    // As in the silhouette test below: only the far cube of slot 2 at the centre pixel.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    cube.renderer.set_space(1., 0.);
    let mut sky = crate::sky::SkyRenderer::new(&gpu).unwrap();
    let mut u = table();
    u.header[1] = 7;
    u.lights[2] = u.lights[1];
    u.lights[2].centre_radius = [0., 0., -800., 22.];
    u.lights[2].far = [1., 1., 1., 1.];
    u.far_faces[2] = [[0., 0., 1., 1.]; 6];
    let centre = 32 * 64 + 32;
    let first = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &body_sky_frame())[centre];
    assert!(first[2] > 0.99);
    assert!(cube.renderer.far_bodies_hold_bindings());
    // Without extras the frame does not resolve: other views, new transient bindings.
    cube.renderer
        .render_with(
            &gpu,
            &FrameInput {
                camera: &cube.camera,
                lighting: &cube.lighting,
                target: cube.target.view(),
                target_size: cube.target.size(),
                overlay: None,
            },
            None,
        )
        .unwrap();
    assert!(!cube.renderer.far_bodies_hold_bindings());
    // The next far-body frame binds the new views and draws as before.
    let again = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &body_sky_frame())[centre];
    assert_eq!(again, first);
    assert!(cube.renderer.far_bodies_hold_bindings());
}

/// Records the views each callback receives. Before TAA it also samples both in its pass,
/// bound from the views that callback receives (§6.7).
struct Views {
    pipeline: wgpu::RenderPipeline,
    seen: Vec<(&'static str, wgpu::TextureView, wgpu::TextureView)>,
}

impl Views {
    fn new(gpu: &GpuContext) -> Self {
        let module = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("extras views"),
                source: wgpu::ShaderSource::Wgsl(
                    r#"
                @group(0) @binding(0) var depth: texture_depth_2d;
                @group(0) @binding(1) var resolved: texture_2d<f32>;
                @vertex fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2. - 1., 0., 1.);
                }
                @fragment fn sample(@builtin(position) p: vec4f) -> @location(0) vec4f {
                    let at = vec2i(p.xy);
                    return vec4f(textureLoad(depth, at, 0), textureLoad(resolved, at, 0).a, 0., 0.);
                }
            "#
                    .into(),
                ),
            });
        let pipeline = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("extras views"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vertex"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("sample"),
                    compilation_options: Default::default(),
                    // The image stays as it is: only the bindings are under test.
                    targets: &[Some(wgpu::ColorTargetState {
                        format: super::super::pipelines::HDR_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::empty(),
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
        Self {
            pipeline,
            seen: Vec::new(),
        }
    }

    fn see(&mut self, callback: &'static str, ctx: &crate::extension::ExtrasContext<'_>) {
        self.seen
            .push((callback, ctx.depth.clone(), ctx.resolved.clone()));
    }
}

impl crate::extension::FrameExtras for Views {
    fn prepare(
        &mut self,
        _gpu: &GpuContext,
        ctx: &crate::extension::ExtrasContext<'_>,
    ) -> Result<(), RenderError> {
        self.see("prepare", ctx);
        Ok(())
    }
    fn record_after_lighting(
        &mut self,
        pass: &mut wgpu::RenderPass<'_>,
        ctx: &crate::extension::ExtrasContext<'_>,
    ) {
        self.see("record_after_lighting", ctx);
        // Valid only while neither view is this pass's HDR attachment.
        let group = ctx
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("extras views"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(ctx.depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(ctx.resolved),
                    },
                ],
            });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
    fn record_sky(
        &mut self,
        _pass: &mut wgpu::RenderPass<'_>,
        ctx: &crate::extension::ExtrasContext<'_>,
    ) {
        self.see("record_sky", ctx);
    }
    fn record_overlay_3d(
        &mut self,
        _pass: &mut wgpu::RenderPass<'_>,
        ctx: &crate::extension::ExtrasContext<'_>,
    ) {
        self.see("record_overlay_3d", ctx);
    }
    fn pipeline_count(&self) -> usize {
        1
    }
}

/// §6.7, L32 (7): on frames where `far_terrain` runs, `prepare`, `record_sky` and
/// `record_overlay_3d` get its outputs (the receiver depth and the HDR target it writes),
/// while `record_after_lighting`, which records before TAA, gets the scene depth and this
/// frame's TAA destination and can sample both. Without a far body every callback gets those.
#[test]
fn extras_get_the_far_terrain_outputs_except_before_taa() {
    let Some(gpu) = gpu() else { return };
    for temporal_aa in [false, true] {
        let mut cube = Cube::new(&gpu, temporal_aa);
        cube.renderer.set_space(1., 0.);
        let mut views = Views::new(&gpu);
        // The analytic cube of slot 2 behind the voxel cube, as in the tests above.
        let mut u = table();
        u.header[1] = 7;
        u.lights[2] = u.lights[1];
        u.lights[2].centre_radius = [0., 0., -800., 22.];
        u.far_faces[2] = [[0., 0., 1., 1.]; 6];
        for far_terrain in [true, false, true] {
            u.lights[2].far = if far_terrain { [1.; 4] } else { [0.; 4] };
            cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
            views.seen.clear();
            let input = FrameInput {
                camera: &cube.camera,
                lighting: &cube.lighting,
                target: cube.target.view(),
                target_size: cube.target.size(),
                overlay: None,
            };
            cube.renderer
                .render_with(&gpu, &input, Some(&mut views))
                .unwrap();
            let renderer = &cube.renderer;
            assert_eq!(
                renderer.far_bodies.as_ref().unwrap().resolved_terrain,
                far_terrain
            );
            // The CPU-side count of U22's far_terrain line (L32 (8)).
            assert_eq!(renderer.far_terrain_recorded(), far_terrain);
            let bindings = renderer.transient_bindings.as_ref().unwrap();
            let history = renderer.history.as_ref().unwrap();
            // With TAA the history has advanced past the frame's destination.
            let destination = &history.views[history.next ^ usize::from(temporal_aa)];
            let scene = (&bindings.views[3], destination);
            let outputs = (bindings.coverage.as_ref().unwrap(), &bindings.views[5]);
            let callbacks: Vec<_> = views.seen.iter().map(|seen| seen.0).collect();
            assert_eq!(
                callbacks,
                [
                    "prepare",
                    "record_after_lighting",
                    "record_sky",
                    "record_overlay_3d"
                ]
            );
            for (callback, depth, resolved) in &views.seen {
                let (want_depth, want_resolved) =
                    if far_terrain && *callback != "record_after_lighting" {
                        outputs
                    } else {
                        scene
                    };
                let what = format!("{callback}, far_terrain {far_terrain}, TAA {temporal_aa}");
                assert!(depth == want_depth, "{what}: depth");
                assert!(resolved == want_resolved, "{what}: resolved");
            }
        }
    }
}

#[test]
fn near_hull_rim_transmits_the_uncovered_fraction_of_a_far_cube_on_its_terrain() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer.set_space(1., 0.);
    let mut sky = crate::sky::SkyRenderer::new(&gpu).unwrap();
    let frame = body_sky_frame();
    let mut u = table();
    u.header[1] = 7;
    u.lights[1].far = [1., 1., 1., 0.];
    u.far_faces[1] = [[0., 0., 1., 1.]; 6];
    let centre = 32 * 64 + 32;
    let clear = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][2];
    assert!(clear > 0.99);
    let focal = 32. * cube.camera.render_to_clip(1.).row(0).truncate().length();
    u.lights[2] = u.lights[1];
    // The front-right edge cuts the centre pixel at exactly 1/4, 1/2 and 3/4.
    for covered in [0.25, 0.5, 0.75] {
        u.lights[2].centre_radius = [(covered * 23. / focal - 2.) as f32, 0., -25., 2.];
        let rim = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][2];
        assert!(
            (f64::from(rim / clear) - (1. - covered)).abs() < 0.002,
            "covered {covered}, radiance {rim}/{clear}"
        );
    }
}

/// L32 (4), §6.6: a nearer body k transmits T_k = (1 - w_k) t_k + w_k (1 - A_k) with
/// w_k = 1 - (1 - far.x)(1 - rim.x). Its terrain and its hull are never multiplied, the
/// farther face and the stars see the same value, and other hulls multiply in.
#[test]
fn near_body_transmits_the_weighted_sum_of_its_terrain_and_its_hull() {
    use crate::sky::{SkyRenderer, StarVertex};
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer.set_space(1., 0.);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_stars(
        &gpu,
        &[StarVertex {
            offset_pc: [0., 0., -1.],
            flux_rgb: [0.001, 0., 0.],
        }],
    )
    .unwrap();
    sky.set_glow(&gpu, 1, &[[0.25, 0., 0., 0.]]).unwrap();
    let frame = body_sky_frame();
    let mut u = table();
    u.header[1] = 15;
    // The farther body: a blue cube behind the voxel cube of slot 1.
    u.lights[2] = u.lights[1];
    u.lights[2].centre_radius = [0., 0., -800., 22.];
    u.lights[2].far = [1., 1., 1., 1.];
    u.far_faces[2] = [[0., 0., 1., 1.]; 6];
    let centre = 32 * 64 + 32;
    let focal = 32. * cube.camera.render_to_clip(1.).row(0).truncate().length();
    // Without the nearer body: the stars and the panorama in red, the face in blue.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    let face = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][2];
    u.lights[2].far = [0.; 4];
    let stars = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][0];
    assert!(face > 0.99 && stars > 0.26, "face {face}, stars {stars}");
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 16)
        .unwrap();
    // The voxel cube covers the centre pixel in every case: t_k = 0 there. Its projected
    // hull follows the table: the right edge of the front face cuts the pixel at `covered`.
    let hull_at = |covered: f64| [(covered * 32. / focal - 8.) as f32, 0., -40., 8.];
    let mut measure = |u: &mut UniverseData, expected: f64, what: &str| {
        u.lights[2].far = [1., 1., 1., 1.];
        let blue = draw_body_sky(&mut cube, &gpu, u, &mut sky, &frame)[centre][2];
        u.lights[2].far = [0.; 4];
        let red = draw_body_sky(&mut cube, &gpu, u, &mut sky, &frame)[centre][0];
        assert!(
            (f64::from(blue / face) - expected).abs() < 0.002,
            "{what}: farther face {} against {expected}",
            blue / face
        );
        assert!(
            (f64::from(red / stars) - expected).abs() < 0.002,
            "{what}: stars {} against {expected}",
            red / stars
        );
    };
    let weights = [0.25f32, 0.5, 0.75];
    let cases = weights
        .map(|w| (w, 0.))
        .into_iter()
        .chain(weights.map(|w| (0., w)))
        .chain([(0.5, 0.5)]);
    for (far, rim) in cases {
        let w = 1. - (1. - f64::from(far)) * (1. - f64::from(rim));
        u.lights[1].far = [far, 1., 1., 0.];
        u.lights[1].rim = [rim, 0., 0., 0.];
        for covered in [1., 0.5] {
            u.lights[1].centre_radius = hull_at(if covered == 1. { 16. } else { covered });
            measure(
                &mut u,
                w * (1. - covered),
                &format!("far.x {far}, rim.x {rim}, coverage {covered}"),
            );
        }
    }
    // Two nearer hulls at half coverage each, both with far.x = 1: T = 0.5 each. The
    // pixel belongs to slot 1, whose own hull is not applied on top of its T.
    u.lights[1].far = [1., 1., 1., 0.];
    u.lights[1].rim = [0.; 4];
    u.lights[1].centre_radius = hull_at(0.5);
    u.lights[3] = u.lights[1];
    u.lights[3].centre_radius = [(0.5 * 23. / focal - 2.) as f32, 0., -25., 2.];
    measure(&mut u, 0.25, "two nearer hulls");
}

/// L32 (4), §6.6 with TAA: on a silhouette pixel the resolve holds the nearer body's terrain
/// with a transmission t strictly between 0 and 1, and the farther face and the stars both see
/// `T_k = (1 - w_k) t + w_k (1 - A_k)` in every frame. That includes the frames whose jittered
/// sample misses the terrain, where the pixel has no receiver depth of the nearer body, and a
/// nearer body without any weight (T = t); before the review of round 4 the face kept its full
/// light there while the stars were dimmed.
#[test]
fn near_terrain_edge_transmits_its_resolved_share_to_faces_and_stars_under_taa() {
    use crate::sky::{SkyRenderer, StarVertex};
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, true);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer.set_space(1., 0.);
    let focal = 32. * cube.camera.render_to_clip(1.).row(0).truncate().length();
    // The cube's right edge (x = 24 on its front face, 32 m ahead) halves the column of pixel
    // 32: its jittered samples hit the terrain in about half of the frames.
    let eye = DVec3::new(24. - 16. / focal, 16., 56.);
    cube.camera = Camera::look_at(eye, eye - DVec3::Z, DVec3::Y, 1.);
    let mut sky = SkyRenderer::new(&gpu).unwrap();
    sky.set_stars(
        &gpu,
        &[StarVertex {
            offset_pc: [0., 0., -1.],
            flux_rgb: [0.001, 0., 0.],
        }],
    )
    .unwrap();
    sky.set_glow(&gpu, 1, &[[0.25, 0., 0., 0.]]).unwrap();
    let frame = body_sky_frame();
    let mut u = table();
    u.header[1] = 7;
    // The farther body: a blue cube whose face covers the centre pixel.
    u.lights[2] = u.lights[1];
    u.lights[2].centre_radius = [0., 0., -800., 22.];
    u.lights[2].rim = [0.; 4];
    u.far_faces[2] = [[0., 0., 1., 1.]; 6];
    let centre = 32 * 64 + 32;
    // Slot 1's hull, right edge in the centre pixel's column at 32 + `covered`.
    let hull_at = |covered: f64| [(covered * 32. / focal - 8.) as f32, 0., -40., 8.];
    u.lights[1].centre_radius = hull_at(0.5);
    // Without the nearer terrain: the face in blue, the stars and the panorama in red.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    u.lights[2].far = [1., 1., 1., 1.];
    let face = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][2];
    u.lights[2].far = [0.; 4];
    let stars = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][0];
    assert!(face > 0.99 && stars > 0.26, "face {face}, stars {stars}");
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 16)
        .unwrap();
    for _ in 0..16 {
        draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame);
    }
    // (far.x, rim.x, A): no weight at all, w through far.x outside and inside the hull, w
    // through rim.x, and both.
    let cases = [
        (0f32, 0f32, -0.5f64),
        (0.5, 0., -0.5),
        (0.5, 0., 0.25),
        (0., 0.5, 0.25),
        (0.5, 0.5, 0.25),
    ];
    let mut partial = 0;
    // Faces measured with the sample left and right of the pixel's centre.
    let mut sides = [0; 2];
    for (far, rim, covered) in cases {
        let w = 1. - (1. - f64::from(far)) * (1. - f64::from(rim));
        let area = det::max(covered, 0.);
        u.lights[1].far = [far, 1., 1., 0.];
        u.lights[1].rim = [rim, 1., 0., 0.];
        u.lights[1].centre_radius = hull_at(covered);
        // Four consecutive frames each: the jitter's x offset changes sign from one frame to
        // the next, so both see frames whose sample hits the terrain and frames that miss it.
        for (blue, channel, clear) in [(true, 2, face), (false, 0, stars)] {
            u.lights[2].far = if blue { [1., 1., 1., 1.] } else { [0.; 4] };
            for _ in 0..4 {
                let seen = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &frame)[centre][channel];
                let t = f64::from(cube.resolve(&gpu)[centre][3]);
                partial += usize::from(t > 0.05 && t < 0.95);
                if blue {
                    let [x, _] =
                        crate::voxel::jitter_pixels(cube.renderer.graph.frames_begun() - 1);
                    sides[usize::from(x > 0.)] += 1;
                }
                let expected = (1. - w) * t + w * (1. - area);
                let what = if blue { "farther face" } else { "stars" };
                assert!(
                    (f64::from(seen / clear) - expected).abs() < 0.002,
                    "far.x {far}, rim.x {rim}, coverage {area}, t {t}: {what} {} against {expected}",
                    seen / clear
                );
            }
        }
    }
    // The terrain's own share was exercised, not only the opaque or the open pixel, and the
    // faces in frames on both sides of the edge.
    assert!(partial >= 20, "{partial} of 40 frames with 0.05 < t < 0.95");
    assert!(sides[0] >= 5 && sides[1] >= 5, "faces left/right {sides:?}");
}

/// L32 (2), §6.6: the rim clips against the sky only. In front of the disc of a farther
/// body that still shows terrain light, k keeps its relief outside its own hull.
#[test]
fn rim_keeps_relief_in_front_of_a_farther_terrain_disc() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer.set_pre_exposure(2.);
    let focal = 32. * cube.camera.render_to_clip(1.).row(0).truncate().length();
    let mut u = table();
    u.header[1] = 7;
    u.lights[1].solar_rgb = [3., 1., 0.5, 0.];
    // The hull's right edge lies at x = 31: pixel 30 is inside it, pixel 32 is relief
    // outside it. The drawn cube covers both.
    u.lights[1].centre_radius[0] = (-32. / focal - 8.) as f32;
    u.lights[1].far = [0., 1., 1., 0.];
    u.lights[1].rim = [1., 0., 0., 0.];
    let disc = [0., 0., -800., 220.];
    u.lights[2] = u.lights[1];
    u.lights[2].centre_radius = disc;
    u.lights[2].far = [0., 1., 1., 0.];
    u.lights[2].rim = [0.; 4];
    let mut pixels = |u: &UniverseData| {
        cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        let input = FrameInput {
            camera: &cube.camera,
            lighting: &cube.lighting,
            target: cube.target.view(),
            target_size: cube.target.size(),
            overlay: None,
        };
        cube.renderer
            .render_with(&gpu, &input, Some(&mut NoExtras))
            .unwrap();
        let hdr = cube.hdr(&gpu);
        [hdr[32 * 64 + 30], hdr[32 * 64 + 32]]
    };
    let close = |got: [f32; 4], want: [f32; 4], what: &str| {
        for (g, w) in got.into_iter().zip(want) {
            assert!(
                (g - w).abs() <= 0.02 * w + 1e-6,
                "{what}: {got:?}, expected {want:?}"
            );
        }
    };
    // The lit terrain of both pixels without any rim correction.
    u.lights[1].rim[0] = 0.;
    let [plain, lit] = pixels(&u);
    assert!(lit[0] > 0.5 && lit[3] == 0., "lit relief {lit:?}");
    let terrain = |scale: f32, alpha: f32| [lit[0] * scale, lit[1] * scale, lit[2] * scale, alpha];
    // Against the sky the relief outside the hull is removed and the pixel is open.
    u.lights[1].rim[0] = 1.;
    let [inside, outside] = pixels(&u);
    close(inside, plain, "inside the hull");
    assert_eq!(outside, [0., 0., 0., 1.], "clipped against the sky");
    // A drawn terrain disc behind: the relief stays, with its light, and stays opaque.
    u.lights[2].rim[1] = 1.;
    let [kept_inside, kept] = pixels(&u);
    assert_eq!(kept_inside, inside, "inside the hull nothing changes");
    close(kept, terrain(1., 0.), "relief in front of a terrain disc");
    // The disc half handed over to its cube: half of the clip, and the disc's hull
    // transmits one half of what the open half of the pixel lets through.
    u.lights[2].far[0] = 0.5;
    let [half_inside, half] = pixels(&u);
    assert_eq!(half_inside, inside, "inside the hull nothing changes");
    close(half, terrain(0.5, 0.25), "disc in its 20 to 10 px band");
    // The disc entirely handed over shows no terrain light: the clip is the sky's.
    u.lights[2].far[0] = 1.;
    assert_eq!(pixels(&u)[1], [0.; 4], "behind it only the cube's hull");
    // Slot 0 counts as well: its cube share stays 0 and its terrain keeps its light.
    u.lights[2].far[0] = 0.;
    u.lights[2].rim[1] = 0.;
    assert_eq!(pixels(&u)[1], [0., 0., 0., 1.], "a body that is not drawn");
    u.lights[0].centre_radius = disc;
    u.lights[0].rim[1] = 1.;
    close(pixels(&u)[1], terrain(1., 0.), "slot 0 behind");
    u.lights[0] = table().lights[0];
    // A nearer disc is not behind: farther means the centre's distance.
    u.lights[2].rim[1] = 1.;
    u.lights[2].centre_radius = [0., 0., -30., 6.];
    assert_eq!(pixels(&u)[1], [0., 0., 0., 1.], "a nearer disc");
}

#[test]
fn analytic_body_and_own_point_receive_camera_clouds_on_terrain() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    let offset = DVec3::new(1500., 1800., 0.);
    let distance = 300.;
    cube.camera.position += offset + DVec3::Z * (distance - 40.);
    cube.lighting.up = -Vec3::Z;
    cube.renderer
        .scene_mut()
        .set_object_pose(
            cube.object,
            GridPose {
                translation: offset,
                ..GridPose::IDENTITY
            },
        )
        .unwrap();
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    let mut sky = crate::sky::SkyRenderer::new(&gpu).unwrap();
    let mut f = body_sky_frame();
    f.points.push(crate::sky::SkyPoint {
        direction: [0., 0., -1.],
        depth: (0.1 / (distance + 3f64.sqrt() * 8.)) as f32,
        flux_rgb: [det::powi(16. / distance, 2) as f32, 0., 0.],
        weight: 0.5,
    });
    let mut u = table();
    u.lights[1].centre_radius[2] = -distance as f32;
    u.far_faces[1] = [[1., 0., 0., 1.]; 6];
    let [clear, cloudy] = [0., 1.].map(|opacity| {
        cube.renderer.set_space(0., opacity);
        u.lights[1].far = [1., 1., 1., 1.];
        let only_cube = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &body_sky_frame());
        u.lights[1].far[2] = 0.5;
        let both = draw_body_sky(&mut cube, &gpu, &u, &mut sky, &f);
        only_cube
            .iter()
            .zip(both)
            .map(|(face, both)| [face[0], both[0] - 0.5 * face[0]])
            .collect::<Vec<_>>()
    });
    // Independent transmission from the normal Heimat cloud layer on empty sky.
    cube.renderer
        .scene_mut()
        .set_object_fade(cube.object, 0)
        .unwrap();
    cube.renderer
        .set_universe(&gpu, Some(table().bytes()))
        .unwrap();
    cube.render(&gpu);
    let cloud = cube.hdr(&gpu);
    let mut tested = [0; 2];
    for ((a, b), c) in clear.iter().zip(cloudy).zip(cloud) {
        for ch in 0..2 {
            if a[ch] > 0.001 && c[3] < 0.99 {
                assert!(
                    (b[ch] / a[ch] - c[3]).abs() < 0.005,
                    "channel {ch}: {a:?} {b:?} cloud {c:?}"
                );
                tested[ch] += 1;
            }
        }
    }
    assert!(
        tested[0] > 0 && tested[1] > 0,
        "cloud-covered cube and point pixels {tested:?}"
    );
}
impl crate::extension::FrameExtras for NoExtras {
    fn prepare(
        &mut self,
        _gpu: &GpuContext,
        _ctx: &crate::extension::ExtrasContext<'_>,
    ) -> Result<(), RenderError> {
        Ok(())
    }
    fn pipeline_count(&self) -> usize {
        0
    }
}

/// L17: the analytic far cube puts each face's radiance times its exact pixel coverage
/// into the sky layer. The sum over the footprint equals radiance times the projected
/// area at every size and sub-pixel position; nearer opaque geometry hides it.
#[test]
fn far_cube_faces_carry_their_exact_projected_area() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    // Look away from the voxel cube: the far body stands alone against the sky.
    let eye = cube.camera.position;
    cube.camera = Camera::look_at(eye, eye + DVec3::Z, DVec3::Y, 1.);
    let clip = cube.camera.render_to_clip(1.);
    let rotation = DQuat::from_euler(cp_core::math::EulerRot::XYZ, 0.37, -0.61, 0.23);
    let radiance = [[0.5f32, 0.25, 1.0], [2.0, 1.0, 0.5], [1.0, 3.0, 0.25]];
    for (half_edge, offset) in [
        (0.5, DVec3::new(0.013, -0.007, 100.)),
        (2.6, DVec3::new(-3.21, 1.87, 100.)),
        (8.0, DVec3::new(5.43, -6.02, 100.)),
        (8.0, DVec3::new(14.3, 2.2, 60.)),
    ] {
        let mut u = table();
        u.header[1] = 2;
        u.lights[1].centre_radius = [offset.x as f32, offset.y as f32, offset.z as f32, half_edge];
        u.lights[1].rotation = rotation.as_quat().to_array();
        u.lights[1].far = [1., 0., 1., 0.];
        for (face, out) in u.far_faces[1].iter_mut().enumerate() {
            *out = [
                radiance[face / 2][0],
                radiance[face / 2][1],
                radiance[face / 2][2],
                1.,
            ];
        }
        cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        let input = FrameInput {
            camera: &cube.camera,
            lighting: &cube.lighting,
            target: cube.target.view(),
            target_size: cube.target.size(),
            overlay: None,
        };
        cube.renderer
            .render_with(&gpu, &input, Some(&mut NoExtras))
            .unwrap();
        let sky = cube.sky(&gpu);
        // Independent reference: the shoelace area of every face turned to the eye.
        let pixel = |local: DVec3| {
            let p = clip * (offset + rotation * local).extend(1.);
            (32. + 32. * p.x / p.w, 32. - 32. * p.y / p.w)
        };
        let mut expected = [0f64; 3];
        for axis in 0..3 {
            for sign in [1., -1.] {
                let mut normal = DVec3::ZERO;
                normal[axis] = sign;
                if (rotation * normal).dot(offset + rotation * (normal * f64::from(half_edge)))
                    >= 0.
                {
                    continue;
                }
                let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
                let corners = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)].map(|(x, y)| {
                    let mut local = normal;
                    local[a] = x;
                    local[b] = y;
                    pixel(local * f64::from(half_edge))
                });
                let mut area = 0.;
                for i in 0..4 {
                    let (p, q) = (corners[i], corners[(i + 1) % 4]);
                    area += p.0 * q.1 - q.0 * p.1;
                }
                for (sum, value) in expected.iter_mut().zip(radiance[axis]) {
                    *sum += 0.5 * area.abs() * f64::from(value);
                }
            }
        }
        for (channel, want) in expected.into_iter().enumerate() {
            let got: f64 = sky.iter().map(|px| f64::from(px[channel])).sum();
            assert!(got > 0. && want > 0.);
            assert!(
                (got - want).abs() <= 2e-3 * want,
                "half edge {half_edge}, channel {channel}: summed {got}, projected {want}"
            );
        }
        // Nothing outside the body's bounding circle.
        let centre = pixel(DVec3::ZERO);
        let reach = 3f64.sqrt() * f64::from(half_edge) * 58.6 / (offset.z - 14.) + 1.5;
        for (i, px) in sky.iter().enumerate() {
            let d = det::hypot(
                (i % 64) as f64 + 0.5 - centre.0,
                (i / 64) as f64 + 0.5 - centre.1,
            );
            assert!(
                d <= reach || px[..3] == [0.; 3],
                "light {d} px from the body"
            );
        }
    }

    // Behind N's opaque terrain (T = 0, nearer depth) the cube adds nothing.
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    let mut u = table();
    u.lights[1].centre_radius = [0., 0., -400., 100.];
    u.lights[1].far = [1., 0., 1., 0.];
    u.far_faces[1] = [[1., 1., 1., 1.]; 6];
    cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
    let input = FrameInput {
        camera: &cube.camera,
        lighting: &cube.lighting,
        target: cube.target.view(),
        target_size: cube.target.size(),
        overlay: None,
    };
    cube.renderer
        .render_with(&gpu, &input, Some(&mut NoExtras))
        .unwrap();
    let sky = cube.sky(&gpu);
    assert_eq!(sky[32 * 64 + 32][..3], [0.; 3], "hidden by the near cube");
    assert_eq!(sky[14 * 64 + 14][..3], [1.; 3], "visible beside it");
    assert_eq!(sky[2 * 64 + 2][..3], [0.; 3], "nothing outside the face");

    // At a coarse root LOD the native surface may project in front of the
    // reference bound. Only the identity of that native receiver changes.
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer
        .render_with(&gpu, &input, Some(&mut NoExtras))
        .unwrap();
    assert_eq!(cube.sky(&gpu)[32 * 64 + 32][..3], [1.; 3]);
}

/// L17 in the lighting pass: the far share dims a far body's terrain and opens its
/// transmission to the sky layer; the footprint prefilter shades the reference face
/// instead of a sample that the LOD drew below the self-shadow slab.
#[test]
fn far_share_and_prefilter_shade_the_mean_surface_of_a_far_body() {
    let Some(gpu) = gpu() else { return };
    let mut cube = Cube::new(&gpu, false);
    cube.renderer.set_space(1., 0.);
    cube.renderer
        .scene_mut()
        .set_object_light(cube.object, 1)
        .unwrap();
    cube.renderer.set_pre_exposure(2.);
    let mut u = table();
    u.lights[1].solar_rgb = [3., 1., 0.5, 0.];
    let lit = [3., 1., 0.5].map(|e: f32| e * 0.8 * 2. / std::f32::consts::PI);
    let mut face = |u: &UniverseData| {
        cube.renderer.set_universe(&gpu, Some(u.bytes())).unwrap();
        let input = FrameInput {
            camera: &cube.camera,
            lighting: &cube.lighting,
            target: cube.target.view(),
            target_size: cube.target.size(),
            overlay: None,
        };
        cube.renderer
            .render_with(&gpu, &input, Some(&mut NoExtras))
            .unwrap();
        cube.hdr(&gpu)[32 * 64 + 32]
    };
    let close = |got: [f32; 4], want: [f32; 3], what: &str| {
        for (g, w) in got.into_iter().zip(want) {
            assert!(
                (g - w).abs() <= 0.02 * w + 1e-6,
                "{what}: {got:?}, expected {want:?}"
            );
        }
    };
    close(face(&u), lit, "resolved terrain");
    u.lights[1].far = [0.25, 0., 0., 0.];
    let shared = face(&u);
    close(
        shared,
        lit.map(|v| 0.75 * v),
        "three quarters stay with the terrain",
    );
    assert!(shared[3] == 0., "transmission {}", shared[3]);
    u.lights[1].far = [1., 0., 0., 0.];
    assert_eq!(face(&u), [0.; 4]);

    // The reference cube is 2 m larger than the drawn one: the sample lies below the slab.
    u.lights[1].far = [0.; 4];
    u.lights[1].centre_radius[3] = 10.;
    assert_eq!(face(&u), [0.; 4], "self-shadowed without the prefilter");
    u.lights[1].far = [0., 1., 0., 0.];
    close(face(&u), lit, "prefiltered onto the reference face");
}
