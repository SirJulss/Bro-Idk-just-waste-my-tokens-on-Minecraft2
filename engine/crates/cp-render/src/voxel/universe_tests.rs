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

#[path = "mirror_tests.rs"]
mod mirror_tests;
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
        let texture = self.renderer.transient_bindings.as_ref().unwrap().views[5].texture();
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
        .lighting_active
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
            .lighting_active = active.clone();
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
            .lighting_active = exact.clone();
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
            .lighting_active
            .clone(),
        scene
            .renderer
            .pipelines
            .universe
            .as_ref()
            .unwrap()
            .lighting_eclipse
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
            let universe = scene.renderer.pipelines.universe.as_mut().unwrap();
            [
                scene.renderer.pipelines.lighting,
                universe.lighting_active,
                universe.lighting_eclipse,
            ] = pipeline.clone();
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
