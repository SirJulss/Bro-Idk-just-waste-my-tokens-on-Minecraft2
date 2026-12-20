//! Adapter-gated tests of the voxel pipeline that need the crate's internals: the GPU
//! compaction of draw path A produces exactly the CPU's draw lists, the prefix sum works over
//! more blocks than one workgroup holds, and greedy meshes render without cracks at their
//! T-junctions. They skip (log and return) without a GPU.

use cp_core::face::Face;
use cp_core::ids::MaterialId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_core::quad::PackedQuad;

use super::*;
use crate::debug_view::DebugView;
use crate::gpu::{GpuContext, GpuError, GpuOptions};
use crate::headless::{HeadlessTarget, RgbaImage};
use crate::material::{GpuMaterial, MaterialTable};
use crate::texture::{TextureArray, TextureArrayBuilder, TextureArrayKind};
use crate::voxel::layout::FadeRamp;
use crate::voxel::layout::FadeRole;

fn context_or_skip(test: &str) -> Option<GpuContext> {
    crate::gpu::testing::init_logging();
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            crate::gpu::testing::skip(test, &error);
            None
        }
        Err(error) => panic!("{test}: GPU context creation failed: {error}"),
    }
}

fn white_texture(gpu: &GpuContext) -> TextureArray {
    let mut builder =
        TextureArrayBuilder::new("test white", TextureArrayKind::Albedo, 1, 1).unwrap();
    builder.push_layer(&[&[255, 255, 255, 255]]).unwrap();
    builder.build(gpu).unwrap()
}

fn grey_materials(gpu: &GpuContext) -> MaterialTable {
    let material = GpuMaterial {
        average_color: [0.5, 0.5, 0.5],
        roughness: 0.8,
        ..GpuMaterial::default()
    };
    MaterialTable::new(gpu, &[material; 4]).unwrap()
}

fn renderer(gpu: &GpuContext, max_draw_items: u32) -> VoxelRenderer {
    renderer_for(gpu, max_draw_items, wgpu::TextureFormat::Rgba8UnormSrgb)
}

fn renderer_for(
    gpu: &GpuContext,
    max_draw_items: u32,
    target_format: wgpu::TextureFormat,
) -> VoxelRenderer {
    // Without temporal anti-aliasing: the tests compare single frames pixel by pixel.
    let config = VoxelRendererConfig {
        target_format,
        pool_bytes: 64 << 20,
        max_draw_items,
        max_objects: 4,
        upload_budget_bytes: u64::MAX,
        anisotropy: 1,
        temporal_aa: false,
    };
    VoxelRenderer::new(gpu, &config, grey_materials(gpu), white_texture(gpu)).unwrap()
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// A mesh with `counts[layer][slot]` single-cell quads on each slot's face.
fn mesh(counts: &[[u32; 12]; 3]) -> (Vec<PackedQuad>, [LayerCounts; 3]) {
    let mut quads = Vec::new();
    for slots in counts {
        for (slot, &count) in slots.iter().enumerate() {
            let face = FACE_STORAGE_ORDER[slot % 6];
            for k in 0..count {
                let cell = [(k % 32) as u8, ((k / 32) % 32) as u8, (slot * 2) as u8];
                quads.push(
                    PackedQuad::new(cell, 1, 1, face, MaterialId((k % 4) as u16), 0, false)
                        .unwrap(),
                );
            }
        }
    }
    (quads, counts.map(LayerCounts::from_slots))
}

#[test]
fn gpu_compaction_produces_the_cpu_draw_lists() {
    let test = "gpu_compaction_produces_the_cpu_draw_lists";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = renderer(&gpu, 8192);
    if !renderer.available_draw_modes().contains(&DrawMode::A) {
        crate::gpu::testing::skip(test, &"the device has no draw path A");
        return;
    }
    let mut random = Random(0x5DEE_CE66_D1CE_4E5B);
    let scene = renderer.scene_mut();
    let grids: Vec<ObjectId> = (0..2)
        .map(|k| {
            scene
                .add_object(ObjectDesc {
                    bounds: IAabb::new(IVec3::splat(-8192), IVec3::splat(8192)),
                    pose: GridPose {
                        rotation: cp_core::det::dquat_from_axis_angle(DVec3::Y, 0.4 * f64::from(k)),
                        translation: DVec3::new(f64::from(k) * 37.5, 0.0, 0.0),
                    },
                })
                .unwrap()
        })
        .collect();
    let mut chunks = Vec::new();
    for index in 0..2500_u32 {
        let level = random.below(4) as u8;
        let extent = 32 << level;
        let origin = IVec3::new(
            (random.below(24) as i32 - 12) * extent,
            (random.below(8) as i32 - 4) * extent,
            (random.below(24) as i32 - 12) * extent,
        );
        let mut counts = [[0_u32; 12]; 3];
        for layer in &mut counts {
            if random.below(3) == 0 {
                continue;
            }
            for slot in layer.iter_mut() {
                *slot = if random.below(3) == 0 {
                    0
                } else {
                    random.below(20) as u32
                };
            }
        }
        let (quads, layers) = mesh(&counts);
        let grid = grids[(index % 2) as usize];
        // Several chunks may share an origin; the culling does not care.
        let id = scene
            .insert_chunk(&ChunkUpload {
                quads: &quads,
                layers,
                origin,
                level,
                object: grid,
            })
            .unwrap();
        chunks.push(id);
    }
    for (k, &id) in chunks.iter().enumerate() {
        scene
            .set_wall_mask(id, WallMask::from_bits((k * 7 % 64) as u8))
            .unwrap();
        if k % 9 == 0 {
            scene.set_fade(id, Fade::new(0.5, k % 2 == 0)).unwrap();
        }
        // Ramps at the frame clock below: some keep nothing yet, some all, some a part.
        if k % 11 == 0 {
            let role = if k % 2 == 0 {
                FadeRole::Child
            } else {
                FadeRole::Parent
            };
            let start = 9_000 + (k % 5) as u32 * 70;
            let fade = Fade::ramp(role, FadeRamp::Up, (k % 3) as u8 * 4, start, 250);
            scene.set_fade(id, fade).unwrap();
        }
        if k % 13 == 0 {
            scene.set_fade(id, Fade::HIDDEN).unwrap();
        }
    }
    scene.flush_all_uploads(&gpu);
    let items = renderer.scene().stats().draw_items;
    assert!(items > 2000, "{items}");

    let target = HeadlessTarget::new(&gpu, 96, 64, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let lighting = Lighting::default();
    renderer.set_clock_ms(9_150);
    let mut compared_draws = 0;
    for (eye, look) in [
        (
            DVec3::new(3.25, 40.5, 2.75),
            DVec3::new(100.0, -20.0, -50.0),
        ),
        (DVec3::new(-200.0, 10.0, 150.0), DVec3::new(0.0, 0.0, 0.0)),
        (DVec3::new(0.5, -300.0, 0.5), DVec3::new(10.0, 0.0, 5.0)),
    ] {
        let camera = Camera::look_at(eye, look, DVec3::Y, 1.2);
        renderer.set_draw_mode(DrawMode::A).unwrap();
        let input = FrameInput {
            camera: &camera,
            lighting: &lighting,
            target: target.view(),
            target_size: target.size(),
            overlay: None,
        };
        renderer.render(&gpu, &input).unwrap();
        let lists = renderer.read_back_draw_lists(&gpu).unwrap();
        for class in 0..DRAW_CLASSES as usize {
            let (gpu_args, gpu_buckets) = &lists.gpu[class];
            let (cpu_args, cpu_buckets) = &lists.cpu[class];
            assert_eq!(
                gpu_args.len(),
                cpu_args.len(),
                "class {class} from {eye:?}: draw counts"
            );
            assert_eq!(
                gpu_args, cpu_args,
                "class {class} from {eye:?}: indirect arguments"
            );
            assert_eq!(
                gpu_buckets, cpu_buckets,
                "class {class} from {eye:?}: buckets"
            );
            compared_draws += gpu_args.len() / 5;
        }
        assert_eq!(lists.gpu_quads, lists.cpu_quads);
    }
    assert!(compared_draws > 1000, "{compared_draws}");
    log::info!("{test}: {compared_draws} draws of {items} items identical on GPU and CPU");
}

#[test]
fn the_prefix_sum_spans_many_workgroups() {
    let test = "the_prefix_sum_spans_many_workgroups";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    // 700 blocks per segment: the scan loops three times over its 256 threads.
    let mut renderer = renderer(&gpu, 700 * CULL_WORKGROUP);
    let mut random = Random(99);
    let rows: Vec<Vec<u32>> = (0..SEGMENTS)
        .map(|segment| {
            (0..700)
                .map(|_| {
                    if segment % 5 == 0 {
                        0
                    } else {
                        random.below(1537) as u32
                    }
                })
                .collect()
        })
        .collect();
    let (scanned, totals) = renderer.run_scan(&gpu, &rows).unwrap();
    for (segment, row) in rows.iter().enumerate() {
        let mut sum = 0;
        let expected: Vec<u32> = row
            .iter()
            .map(|&value| {
                let before = sum;
                sum += value;
                before
            })
            .collect();
        assert_eq!(scanned[segment], expected, "segment {segment}");
        assert_eq!(totals[segment], sum, "segment {segment}");
    }
}

#[test]
fn every_pipeline_exists_and_a_frame_renders_in_every_mode() {
    let test = "every_pipeline_exists_and_a_frame_renders_in_every_mode";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    // A unorm target: the composite pass encodes sRGB itself.
    let mut renderer = renderer_for(&gpu, 64, wgpu::TextureFormat::Rgba8Unorm);
    assert_eq!(renderer.pipeline_count(), PIPELINE_COUNT);
    let grid = renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-64), IVec3::splat(64)),
            pose: GridPose::IDENTITY,
        })
        .unwrap();
    let mut counts = [[0; 12]; 3];
    counts[0][1] = 5;
    counts[1][2] = 3;
    let (quads, layers) = mesh(&counts);
    renderer
        .scene_mut()
        .insert_chunk(&ChunkUpload {
            quads: &quads,
            layers,
            origin: IVec3::ZERO,
            level: 0,
            object: grid,
        })
        .unwrap();
    let target = HeadlessTarget::new(&gpu, 32, 32, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    let camera = Camera::look_at(
        DVec3::new(16.5, 30.0, 40.0),
        DVec3::new(16.0, 1.0, 4.0),
        DVec3::Y,
        1.0,
    );
    let lighting = Lighting::default();
    let modes = renderer.available_draw_modes().to_vec();
    for mode in modes {
        renderer.set_draw_mode(mode).unwrap();
        for view in crate::debug_view::DebugView::ALL {
            renderer.debug_view_mut().select(view).unwrap();
            let stats = renderer
                .render(
                    &gpu,
                    &FrameInput {
                        camera: &camera,
                        lighting: &lighting,
                        target: target.view(),
                        target_size: (32, 32),
                        overlay: None,
                    },
                )
                .unwrap();
            assert_eq!(stats.mode, mode);
            assert_eq!(stats.draw_items, 2);
        }
    }
    renderer.wait_for_gpu(&gpu).unwrap();
    let timings = renderer.latest_timings();
    if renderer.frame_graph().gpu_timing_enabled() {
        let timings = timings.expect("timings arrive after a wait");
        assert!(timings.pass(PASS_GBUFFER).is_some());
    }
}

// ---------------------------------------------------------------------------------------------
// Seams of greedy meshes
// ---------------------------------------------------------------------------------------------

/// The opaque layer of a chunk mesh, regular ranges only.
type Mesh = (Vec<PackedQuad>, [LayerCounts; 3]);

/// Materials of the seam scenes: terrain tops (and the rows), terrain sides.
const TOP: u16 = 0;
const SIDE: u16 = 1;

/// Level-0 chunks per side of the seam terrain.
const SEAM_CHUNKS: i32 = 12;

fn seam_hash(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8DA6_B343)
        ^ (y as u32).wrapping_mul(0xD816_3841)
        ^ (z as u32).wrapping_mul(0xCB1A_B31F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}

/// Column height of the seam terrain in cells (the top face lies at `y = height`): three
/// octaves of bilinear value noise inside the meshed square, `3..=25`; 0 outside it.
fn seam_height(x: i32, z: i32) -> i32 {
    let side = 32 * SEAM_CHUNKS;
    if !(0..side).contains(&x) || !(0..side).contains(&z) {
        return 0;
    }
    let octave = |cell: i32, amplitude: u32, seed: i32| {
        let (cx, cz) = (x.div_euclid(cell), z.div_euclid(cell));
        let (fx, fz) = (x.rem_euclid(cell), z.rem_euclid(cell));
        let corner = |i: i32, k: i32| (seam_hash(i, seed, k) % (amplitude + 1)) as i32;
        let near = corner(cx, cz) * (cell - fx) + corner(cx + 1, cz) * fx;
        let far = corner(cx, cz + 1) * (cell - fx) + corner(cx + 1, cz + 1) * fx;
        (near * (cell - fz) + far * fz) / (cell * cell)
    };
    3 + octave(48, 14, 1) + octave(11, 6, 2) + octave(3, 2, 3)
}

fn opaque_mesh(ranges: [Vec<PackedQuad>; 6]) -> Mesh {
    let mut slots = [0; 12];
    let mut quads = Vec::new();
    for (slot, range) in ranges.into_iter().enumerate() {
        slots[slot] = range.len() as u32;
        quads.extend(range);
    }
    let mut layers = [LayerCounts::EMPTY; 3];
    layers[MeshLayer::Opaque.index()] = LayerCounts::from_slots(slots);
    (quads, layers)
}

fn seam_quad(cell: [i32; 3], w: i32, h: i32, face: Face, material: u16) -> PackedQuad {
    let cell = cell.map(|v| u8::try_from(v).expect("a cell of the chunk"));
    PackedQuad::new(cell, w as u8, h as u8, face, MaterialId(material), 0, false)
        .expect("a quad inside the chunk")
}

/// The terrain chunk whose min column is `(ox, oz)`, merged the way a greedy mesher merges:
/// tops into rectangles of one height, the side faces of a column into one quad per side.
/// Corners of one quad end on the edges of others everywhere (inside the chunk, along its
/// borders, where sides meet tops), so the mesh is full of T-junctions.
fn greedy_terrain_chunk(ox: i32, oz: i32) -> Mesh {
    let height = |x: i32, z: i32| seam_height(ox + x, oz + z);
    let mut ranges: [Vec<PackedQuad>; 6] = Default::default();
    let mut used = [[false; 32]; 32];
    for x in 0..32 {
        for z in 0..32 {
            if used[x as usize][z as usize] {
                continue;
            }
            let top = height(x, z);
            let fits = |x: i32, z: i32, used: &[[bool; 32]; 32]| {
                !used[x as usize][z as usize] && height(x, z) == top
            };
            // +Y faces: u is z, v is x.
            let mut width = 1;
            while z + width < 32 && fits(x, z + width, &used) {
                width += 1;
            }
            let mut depth = 1;
            while x + depth < 32 && (z..z + width).all(|k| fits(x + depth, k, &used)) {
                depth += 1;
            }
            for row in &mut used[x as usize..(x + depth) as usize] {
                row[z as usize..(z + width) as usize].fill(true);
            }
            ranges[storage_slot(Face::PosY)].push(seam_quad(
                [x, top - 1, z],
                width,
                depth,
                Face::PosY,
                TOP,
            ));
        }
    }
    for x in 0..32 {
        for z in 0..32 {
            let top = height(x, z);
            for face in [Face::PosX, Face::NegX, Face::PosZ, Face::NegZ] {
                let n = face.normal();
                let low = height(x + n.x, z + n.z);
                if low >= top {
                    continue;
                }
                // The run is along u (y) on ±X faces and along v (y) on ±Z faces.
                let run = top - low;
                let (w, h) = if face.u_axis() == 1 {
                    (run, 1)
                } else {
                    (1, run)
                };
                ranges[storage_slot(face)].push(seam_quad([x, low, z], w, h, face, SIDE));
            }
        }
    }
    opaque_mesh(ranges)
}

/// +Y faces of the cells at y = 0 of a chunk in rows along x: even rows are one quad over the
/// whole row, odd rows 32 single-cell quads, so every corner of an odd row lies on an edge of
/// its neighbour rows (the worst case of greedy meshing).
fn greedy_rows_chunk() -> Mesh {
    let mut ranges: [Vec<PackedQuad>; 6] = Default::default();
    let slot = storage_slot(Face::PosY);
    for x in 0..32 {
        if x % 2 == 0 {
            ranges[slot].push(seam_quad([x, 0, 0], 32, 1, Face::PosY, TOP));
        } else {
            for z in 0..32 {
                ranges[slot].push(seam_quad([x, 0, z], 1, 1, Face::PosY, TOP));
            }
        }
    }
    opaque_mesh(ranges)
}

/// The same faces with one quad per cell face: neighbours share whole edges, corner on
/// corner, so the twin has no T-junction.
fn split_mesh(mesh: &Mesh) -> Mesh {
    let mut ranges: [Vec<PackedQuad>; 6] = Default::default();
    for &quad in &mesh.0 {
        let face = quad.face();
        for cell in quad.covered_cells() {
            let unit = PackedQuad::new(
                cell,
                1,
                1,
                face,
                quad.material(),
                quad.uv_rot(),
                quad.is_authored(),
            )
            .expect("a cell of a valid quad");
            ranges[storage_slot(face)].push(unit);
        }
    }
    opaque_mesh(ranges)
}

/// Cameras over the seam terrain with cells of `cell` metres: high and far, low over the
/// ground, looking across.
fn terrain_cameras(cell: f64) -> Vec<Camera> {
    let low = |x: f64, z: f64| DVec3::new(x, f64::from(seam_height(x as i32, z as i32)) + 1.7, z);
    [
        (DVec3::new(20.3, 40.0, 25.1), DVec3::new(300.0, 8.0, 260.0)),
        (DVec3::new(192.4, 34.2, 10.7), DVec3::new(190.0, 5.0, 300.0)),
        (DVec3::new(370.6, 36.0, 370.2), DVec3::new(50.0, 5.0, 80.0)),
        (low(100.3, 100.6), DVec3::new(300.0, 10.0, 250.0)),
        (low(300.2, 60.9), DVec3::new(60.0, 6.0, 200.0)),
        (DVec3::new(50.7, 70.0, 330.3), DVec3::new(250.0, 0.0, 100.0)),
        (
            low(200.5, 200.5) + DVec3::new(0.0, 10.0, 0.0),
            DVec3::new(230.0, 4.0, 120.0),
        ),
        (DVec3::new(10.2, 28.0, 190.0), DVec3::new(380.0, 6.0, 190.0)),
    ]
    .into_iter()
    .map(|(eye, target)| {
        Camera::look_at(eye * cell, target * cell, DVec3::Y, 60.0_f32.to_radians())
    })
    .collect()
}

/// Cameras just above the rows plane (y = 1), looking along it; the plane meets the view rays
/// at the centre of the image at 0.1° to 0.8°.
fn rows_cameras() -> Vec<Camera> {
    (0..8_u32)
        .map(|k| {
            let f = f64::from(k);
            // Camera 0 is 0.4 m above the plane.
            let height = if k == 0 { 1.4 } else { 2.0 + 0.37 * f };
            Camera::look_at(
                DVec3::new(3.37 + 0.613 * f, height, 5.11 + 0.271 * f),
                DVec3::new(200.0 + 7.0 * f, 1.0, 140.0 - 3.0 * f),
                DVec3::Y,
                60.0_f32.to_radians(),
            )
        })
        .collect()
}

fn chunk_upload(object: ObjectId, origin: IVec3, level: u8, mesh: &Mesh) -> ChunkUpload<'_> {
    ChunkUpload {
        quads: &mesh.0,
        layers: mesh.1,
        origin,
        level,
        object,
    }
}

fn is_background(pixel: &[u8]) -> bool {
    pixel[..3] == [0, 0, 0]
}

/// Pixels that show the background in `image` although `reference` covers them and their
/// eight neighbours: holes inside the surface, not differences along a silhouette.
fn cracks(image: &RgbaImage, reference: &RgbaImage) -> Vec<(u32, u32)> {
    let width = reference.width;
    let covered: Vec<bool> = reference
        .pixels
        .chunks(4)
        .map(|pixel| !is_background(pixel))
        .collect();
    let at = |x: u32, y: u32| covered[(y * width + x) as usize];
    let mut found = Vec::new();
    for y in 1..reference.height - 1 {
        for x in 1..width - 1 {
            let start = ((y * width + x) * 4) as usize;
            if !is_background(&image.pixels[start..start + 4]) {
                continue;
            }
            if (y - 1..=y + 1).all(|ny| (x - 1..=x + 1).all(|nx| at(nx, ny))) {
                found.push((x, y));
            }
        }
    }
    found
}

#[test]
fn greedy_meshes_render_without_cracks_at_their_t_junctions() {
    let test = "greedy_meshes_render_without_cracks_at_their_t_junctions";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = renderer(&gpu, 4096);
    renderer.debug_view_mut().select(DebugView::Albedo).unwrap();
    let grid = renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-32), IVec3::splat(4 * 32 * SEAM_CHUNKS + 32)),
            pose: GridPose::IDENTITY,
        })
        .unwrap();
    // The resolution of the measurements that found the cracks.
    let target =
        HeadlessTarget::new(&gpu, 1920, 1080, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let lighting = Lighting::default();
    let terrain: Vec<(IVec3, Mesh)> = (0..SEAM_CHUNKS * SEAM_CHUNKS)
        .map(|index| {
            let origin = IVec3::new(32 * (index % SEAM_CHUNKS), 0, 32 * (index / SEAM_CHUNKS));
            (origin, greedy_terrain_chunk(origin.x, origin.z))
        })
        .collect();
    // The same chunks at level 2: 4 m cells, chunk origins 128 voxels apart.
    let coarse: Vec<(IVec3, Mesh)> = terrain
        .iter()
        .map(|(origin, mesh)| (*origin * 4, mesh.clone()))
        .collect();
    let rows: Vec<(IVec3, Mesh)> = (0..64)
        .map(|index| {
            let origin = IVec3::new(32 * (index % 8), 0, 32 * (index / 8));
            (origin, greedy_rows_chunk())
        })
        .collect();
    for (name, level, chunks, cameras) in [
        ("terrain", 0, terrain, terrain_cameras(1.0)),
        ("terrain at level 2", 2, coarse, terrain_cameras(4.0)),
        ("rows", 0, rows, rows_cameras()),
    ] {
        let split: Vec<Mesh> = chunks.iter().map(|(_, mesh)| split_mesh(mesh)).collect();
        let greedy_quads: usize = chunks.iter().map(|(_, mesh)| mesh.0.len()).sum();
        let split_quads: usize = split.iter().map(|mesh| mesh.0.len()).sum();
        assert!(
            greedy_quads * 3 < split_quads * 2,
            "{name}: the greedy mesh hardly merges ({greedy_quads} of {split_quads} quads)"
        );
        let ids: Vec<ChunkId> = chunks
            .iter()
            .map(|(origin, mesh)| {
                renderer
                    .scene_mut()
                    .insert_chunk(&chunk_upload(grid, *origin, level, mesh))
                    .unwrap()
            })
            .collect();
        renderer.scene_mut().flush_all_uploads(&gpu);
        let render_all = |renderer: &mut VoxelRenderer| -> Vec<RgbaImage> {
            cameras
                .iter()
                .map(|camera| {
                    let input = FrameInput {
                        camera,
                        lighting: &lighting,
                        target: target.view(),
                        target_size: target.size(),
                        overlay: None,
                    };
                    renderer.render(&gpu, &input).unwrap();
                    target.capture_image(&gpu).unwrap()
                })
                .collect()
        };
        // The control: without the edge overlap the T-junctions crack.
        renderer.set_edge_overlap_px(0.0);
        let bare = render_all(&mut renderer);
        renderer.set_edge_overlap_px(EDGE_OVERLAP_PX);
        let greedy = render_all(&mut renderer);
        for (&id, ((origin, _), mesh)) in ids.iter().zip(chunks.iter().zip(&split)) {
            renderer
                .scene_mut()
                .replace_chunk(id, &chunk_upload(grid, *origin, level, mesh))
                .unwrap();
        }
        renderer.scene_mut().flush_all_uploads(&gpu);
        let reference = render_all(&mut renderer);
        let mut total = 0;
        let mut control = 0;
        let mut first = None;
        for (k, ((image, bare), reference)) in greedy.iter().zip(&bare).zip(&reference).enumerate()
        {
            let covered = reference
                .pixels
                .chunks(4)
                .filter(|pixel| !is_background(pixel))
                .count();
            assert!(
                covered * 10 > reference.pixels.len() / 4,
                "{name} camera {k}: only {covered} pixels show the surface"
            );
            let found = cracks(image, reference);
            total += found.len();
            if let Some(&pixel) = found.first() {
                first.get_or_insert((k, pixel));
            }
            control += cracks(bare, reference).len();
        }
        log::info!(
            "{test}: {name}: {greedy_quads} greedy and {split_quads} split quads, {} cameras at \
             1920x1080: {control} crack pixels without the edge overlap, {total} with it",
            cameras.len()
        );
        if control == 0 {
            log::warn!(
                "{test}: {name}: no cracks even without the edge overlap on this device, so the \
                 check below shows nothing here"
            );
        }
        assert_eq!(
            total, 0,
            "{name}: background shows through {total} pixels inside the greedy surface; first at \
             camera and pixel {first:?}"
        );
        for id in ids {
            renderer.scene_mut().remove_chunk(id).unwrap();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Streaming support (docs/STREAMING.md §6)
// ---------------------------------------------------------------------------------------------

#[test]
fn every_view_renders_with_hiz_fades_and_up_modes_in_every_mode() {
    let test = "every_view_renders_with_hiz_fades_and_up_modes_in_every_mode";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    const { assert!(PIPELINE_COUNT < 64) };
    let mut renderer = renderer_for(&gpu, 1024, wgpu::TextureFormat::Rgba8Unorm);
    let (grid, chunks) = wall_scene(&mut renderer);
    renderer
        .scene_mut()
        .set_object_lattice_centre(grid, 1365)
        .unwrap();
    for (k, &id) in chunks.iter().enumerate() {
        let scene = renderer.scene_mut();
        scene.set_up_mode(id, UpMode::from_bits(k as u32)).unwrap();
        scene.set_debug_byte(id, (k * 37) as u8).unwrap();
        if k % 3 == 0 {
            let fade = Fade::ramp(FadeRole::Child, FadeRamp::Up, 2, 100, 250);
            scene.set_fade(id, fade).unwrap();
        }
    }
    renderer.scene_mut().flush_all_uploads(&gpu);
    renderer
        .set_face_ground_maps(
            &gpu,
            &FaceGroundMaps {
                half_edge_m: 1024.0,
                texel_m: 64.0,
                size: 32,
                texels: std::array::from_fn(|face| vec![[face as u8 * 40, 200, 0, 255]; 32 * 32]),
                relief: Default::default(),
            },
        )
        .unwrap();
    renderer.set_space(0.4, 0.5);
    renderer.set_clock_ms(200);
    let target = HeadlessTarget::new(&gpu, 64, 48, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    let camera = Camera::look_at(
        DVec3::new(-20.0, 60.0, 80.0),
        DVec3::new(0.0, 20.0, -200.0),
        DVec3::Y,
        1.0,
    );
    let lighting = Lighting::default();
    let modes = renderer.available_draw_modes().to_vec();
    for hiz in [false, true] {
        renderer.set_hiz(hiz);
        for &mode in &modes {
            renderer.set_draw_mode(mode).unwrap();
            for view in crate::debug_view::DebugView::ALL {
                renderer.debug_view_mut().select(view).unwrap();
                renderer.request_depth_readback();
                let stats = renderer
                    .render(
                        &gpu,
                        &FrameInput {
                            camera: &camera,
                            lighting: &lighting,
                            target: target.view(),
                            target_size: (64, 48),
                            overlay: None,
                        },
                    )
                    .unwrap_or_else(|error| panic!("{mode:?} {view} hiz {hiz}: {error}"));
                assert_eq!(
                    stats.hiz,
                    hiz && mode == DrawMode::A && view != crate::debug_view::DebugView::Holes
                );
                let depth = renderer.take_depth(&gpu).unwrap().unwrap();
                assert_eq!((depth.width, depth.height), (64, 48));
            }
        }
    }
    renderer.wait_for_gpu(&gpu).unwrap();
    let memory = renderer.memory();
    assert!(memory.hiz > 0 && memory.ground_maps >= 6 * 32 * 32 * 4);
}

#[test]
fn fade_level_at_on_the_gpu_equals_the_rust_formula() {
    let test = "fade_level_at_on_the_gpu_equals_the_rust_formula";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    use crate::shader::{ShaderFile, ShaderLibrary, ShaderTarget, create_shader_module};
    const PROGRAM: &str = "#include \"voxel/common.wgsl\"\n\
        @group(0) @binding(0) var<storage, read> inputs: array<vec4<u32>>;\n\
        @group(0) @binding(1) var<storage, read_write> outputs: array<u32>;\n\
        @compute @workgroup_size(64)\n\
        fn main(@builtin(global_invocation_id) id: vec3<u32>) {\n\
            if id.x >= arrayLength(&inputs) {\n\
                return;\n\
            }\n\
            let i = inputs[id.x];\n\
            let level = fade_level_at(i.x, i.y, i.z);\n\
            let keeps = fade_keeps_any(fade_is_parent(i.x), level);\n\
            outputs[id.x] = level | (select(0u, 1u, keeps) << 8u)\n\
                | (select(0u, 1u, fade_is_full(i.x)) << 9u);\n\
        }\n";
    let files: &'static [ShaderFile] = Vec::leak(
        crate::shader::BUILTIN_FILES
            .iter()
            .copied()
            .chain([ShaderFile::new("fade_probe.wgsl", PROGRAM)])
            .collect(),
    );
    let validated = ShaderLibrary::new(files)
        .validate("fade_probe.wgsl", &ShaderTarget::of_device(&gpu.caps))
        .unwrap_or_else(|error| panic!("{error}"));
    let module = create_shader_module(&gpu, "fade probe", validated.source.text()).unwrap();
    // Every start level, role and ramp, durations around the steps, clocks around the start
    // and the wrap, and every ramp code with a level above 16 (as the GPU may see a word).
    let mut inputs: Vec<[u32; 4]> = Vec::new();
    for s0 in 0..=17_u32 {
        for role in 0..2_u32 {
            for ramp in 0..4_u32 {
                for duration in [0_u32, 1, 16, 66, 250, 1000, 65_535] {
                    let word = s0 | role << 5 | ramp << 6 | 0xA5 << 8 | duration << 16;
                    for start in [0_u32, 77_777, u32::MAX - 100] {
                        for elapsed in [0_u32, 1, 15, 16, 33, 65, 66, 125, 250, 999, 1 << 31] {
                            inputs.push([word, start, start.wrapping_add(elapsed), 0]);
                            inputs.push([word, start, start.wrapping_sub(elapsed + 1), 0]);
                        }
                    }
                }
            }
        }
    }
    let count = inputs.len() as u64;
    let (input_buffer, output_buffer, pipeline, group) =
        crate::scope::capture(&gpu, "fade probe", |device| {
            use wgpu::util::DeviceExt;
            let input_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("fade probe inputs"),
                contents: bytemuck::cast_slice(&inputs),
                usage: wgpu::BufferUsages::STORAGE,
            });
            let output_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fade probe outputs"),
                size: count * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fade probe"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("fade probe"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: input_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: output_buffer.as_entire_binding(),
                    },
                ],
            });
            let mut encoder =
                device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(count.div_ceil(64) as u32, 1, 1);
            }
            gpu.queue.submit([encoder.finish()]);
            (input_buffer, output_buffer, pipeline, group)
        })
        .unwrap();
    let outputs = super::renderer::read_words(&gpu, &output_buffer, 0, count).unwrap();
    drop((input_buffer, pipeline, group));
    for (input, &output) in inputs.iter().zip(&outputs) {
        let fade = Fade::unpack(input[0], input[1]);
        let level = fade.level_at(input[2]);
        let expected = u32::from(level)
            | u32::from(fade.keeps_any(input[2])) << 8
            | u32::from(fade.is_full()) << 9;
        assert_eq!(
            output, expected,
            "word {:#x} start {} clock {}",
            input[0], input[1], input[2]
        );
    }
    log::info!(
        "{test}: {} fades evaluated alike on the GPU and the CPU",
        inputs.len()
    );
}

/// A mesh of `quads` single-cell +Y quads in the opaque layer.
fn tops(quads: u32) -> (Vec<PackedQuad>, [LayerCounts; 3]) {
    let mut counts = [[0; 12]; 3];
    counts[0][1] = quads;
    mesh(&counts)
}

#[test]
fn coalesced_item_writes_leave_the_buffer_equal_to_the_cpu_items() {
    let test = "coalesced_item_writes_leave_the_buffer_equal_to_the_cpu_items";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = renderer(&gpu, 4096);
    let grid = renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-4096), IVec3::splat(4096)),
            pose: GridPose::IDENTITY,
        })
        .unwrap();
    let mut random = Random(0xC0A1_E5CE);
    let mut chunks: Vec<ChunkId> = Vec::new();
    let mut writes = 0_u32;
    let mut item_bytes = 0_u64;
    for round in 0..40 {
        let scene = renderer.scene_mut();
        // Inserts, removals (swap-removes move items), display changes and replacements.
        for _ in 0..random.below(60) {
            let origin = IVec3::new(
                32 * (random.below(64) as i32 - 32),
                32 * (random.below(4) as i32),
                32 * (random.below(64) as i32 - 32),
            );
            let mesh = tops(1 + random.below(30) as u32);
            let prepared = PreparedChunk::from_vec(mesh.0, mesh.1, origin, 0, grid).unwrap();
            let lane = if random.below(2) == 0 {
                Lane::Interactive
            } else {
                Lane::Streaming
            };
            chunks.push(scene.insert_prepared_in(prepared, lane).unwrap());
        }
        for _ in 0..random.below(20) {
            if chunks.is_empty() {
                break;
            }
            let id = chunks.swap_remove(random.below(chunks.len() as u64) as usize);
            scene.remove_chunk(id).unwrap();
        }
        for _ in 0..random.below(80) {
            if chunks.is_empty() {
                break;
            }
            let id = chunks[random.below(chunks.len() as u64) as usize];
            let fade = Fade::ramp(
                FadeRole::Parent,
                FadeRamp::Down,
                random.below(17) as u8,
                random.below(1000) as u32,
                250,
            );
            scene
                .set_display(
                    id,
                    ChunkDisplay {
                        walls: WallMask::from_bits(random.below(64) as u8),
                        fade,
                        debug: random.below(256) as u8,
                    },
                )
                .unwrap();
            scene
                .set_up_mode(id, UpMode::from_bits(random.below(8) as u32))
                .unwrap();
        }
        scene.set_upload_budget(if round % 3 == 0 { u64::MAX } else { 4096 });
        scene.flush_uploads(&gpu);
        let cost = scene.last_flush_cost();
        writes += cost.item_writes;
        item_bytes += cost.item_write_bytes;
        let gpu_items = renderer.read_items(&gpu).unwrap();
        assert_eq!(
            gpu_items.as_slice(),
            renderer.scene().items_cpu(),
            "round {round}"
        );
    }
    let items = renderer.scene().items_cpu().len();
    assert!(items > 300, "{items}");
    log::info!(
        "{test}: {items} items equal on GPU and CPU after 40 rounds; {writes} item writes of \
         {item_bytes} bytes"
    );
}

/// A scene for the Hi-Z tests: a wall of opaque chunks across the view at z = 0 and a field of
/// chunks behind it, some above its top, some beside it.
fn wall_scene(renderer: &mut VoxelRenderer) -> (ObjectId, Vec<ChunkId>) {
    let scene = renderer.scene_mut();
    let grid = scene
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-2048), IVec3::splat(2048)),
            pose: GridPose::IDENTITY,
        })
        .unwrap();
    let mut chunks = Vec::new();
    // The wall: +Z faces of a full chunk layer at z = 31 of chunks z = -32..0, x -256..256,
    // y 0..96.
    let mut counts = [[0_u32; 12]; 3];
    counts[0][2] = 32 * 32;
    let mut quads = Vec::new();
    for y in 0..32_u8 {
        for x in 0..32_u8 {
            quads.push(
                PackedQuad::new([x, y, 31], 1, 1, Face::PosZ, MaterialId(1), 0, false).unwrap(),
            );
        }
    }
    let wall = (quads, counts.map(LayerCounts::from_slots));
    for cy in 0..3 {
        for cx in -8..8 {
            let id = scene
                .insert_chunk(&ChunkUpload {
                    quads: &wall.0,
                    layers: wall.1,
                    origin: IVec3::new(32 * cx, 32 * cy, -32),
                    level: 0,
                    object: grid,
                })
                .unwrap();
            chunks.push(id);
        }
    }
    // Behind the wall (z < -32): a field of terrain-like chunks, some poking above the wall.
    let mut random = Random(0xB0B);
    for cz in 2..14 {
        for cx in -8..8 {
            let height = if random.below(5) == 0 {
                4
            } else {
                1 + random.below(2) as i32
            };
            for cy in 0..height {
                let mut counts = [[0_u32; 12]; 3];
                for slot in &mut counts[0][..6] {
                    *slot = 1 + random.below(30) as u32;
                }
                let (quads, layers) = mesh(&counts);
                let id = scene
                    .insert_chunk(&ChunkUpload {
                        quads: &quads,
                        layers,
                        origin: IVec3::new(32 * cx, 32 * cy, -32 * cz),
                        level: 0,
                        object: grid,
                    })
                    .unwrap();
                chunks.push(id);
            }
        }
    }
    (grid, chunks)
}

/// The edge-push case of the Hi-Z test: a wall of +Z faces in the plane z = 0 (four level-2
/// chunks, one 128 m quad each) that fills the view of [`push_camera`], and right behind it a
/// level-0 floor of +Y faces at y = 10 over x in [1, 31), z in [-32, -1): its box lies 1 m
/// behind the wall. Seen from 0.5 m above the floor and 101 m from its near edge, whose
/// corners lie 15 m beside the view axis, the vertex shader pushes that edge (gbuffer.wgsl
/// `edge_push`, here bound by the slide of 0.75 px along it) about 5.2 m towards the eye,
/// through the wall: the pixel row below the horizon shows the floor in front of the wall
/// although its box lies behind it. Returns the wall chunks, then the floor.
fn push_scene(renderer: &mut VoxelRenderer) -> Vec<ChunkId> {
    let scene = renderer.scene_mut();
    let grid = scene
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-256), IVec3::splat(256)),
            pose: GridPose::IDENTITY,
        })
        .unwrap();
    let one_quad = |quad: PackedQuad| {
        let mut counts = [[0_u32; 12]; 3];
        counts[0][storage_slot(quad.face())] = 1;
        (vec![quad], counts.map(LayerCounts::from_slots))
    };
    // The +Z faces of the cells at z-cell 31 of level-2 chunks at z = -128: the plane z = 0.
    let wall =
        one_quad(PackedQuad::new([0, 0, 31], 32, 32, Face::PosZ, MaterialId(1), 0, false).unwrap());
    // +Y faces: u runs along z (31 cells), v along x (30 cells).
    let floor =
        one_quad(PackedQuad::new([1, 9, 0], 31, 30, Face::PosY, MaterialId(2), 0, false).unwrap());
    let mut chunks = Vec::new();
    for (origin, level, mesh) in [
        (IVec3::new(-128, -128, -128), 2, &wall),
        (IVec3::new(0, -128, -128), 2, &wall),
        (IVec3::new(-128, 0, -128), 2, &wall),
        (IVec3::new(0, 0, -128), 2, &wall),
        (IVec3::new(0, 0, -32), 0, &floor),
    ] {
        let upload = ChunkUpload {
            quads: &mesh.0,
            layers: mesh.1,
            origin,
            level,
            object: grid,
        };
        chunks.push(scene.insert_chunk(&upload).unwrap());
    }
    chunks
}

/// The camera of [`push_scene`]: 100 m in front of the wall, 0.5 m above the floor, looking
/// along -z with the horizon between the pixel rows 59 and 60 of a 160 x 120 target (focal
/// length 97.86 px). Points of the floor at depth d lie 48.93 / d px below the horizon: its
/// near edge (d = 101) and the line where its plane meets the wall's (d = 100, 0.489 px) above
/// the centres of row 60 (0.5 px), the pushed edge (d ≈ 95.8, 0.511 px) below them, so that
/// row 60 sees the pushed floor at d ≈ 97.9, in front of the wall.
fn push_camera() -> Camera {
    Camera::look_at(
        DVec3::new(16.0, 10.5, 100.0),
        DVec3::new(16.0, 10.5, -100.0),
        DVec3::Y,
        1.1,
    )
}

/// What [`check_culled_fragments`] saw.
#[derive(Default)]
struct CulledFragments {
    /// Culled items checked: in the frustum and occluded at the late phase.
    items: usize,
    /// Pixels where a culled item has a fragment.
    pixels: usize,
}

/// Renders `camera` with `hiz` (two-phase Hi-Z), then with `probe` (the same scene, built by
/// the same calls, without Hi-Z) only the items that the late phase of `hiz` found occluded:
/// `probe`'s depth then holds the nearest fragment of those items at every pixel, edge push and
/// all, as the G-buffer pass rasterises them. Panics when one of them is nearer than the final
/// depth of `hiz`, so that drawn against it (compare Greater) it would pass (gate A8). Returns
/// the final depth of `hiz`.
fn check_culled_fragments(
    gpu: &GpuContext,
    renderers: [&mut VoxelRenderer; 2],
    target: &HeadlessTarget,
    camera: &Camera,
    what: &str,
    seen: &mut CulledFragments,
) -> DepthImage {
    let [hiz, probe] = renderers;
    let lighting = Lighting::default();
    let input = FrameInput {
        camera,
        lighting: &lighting,
        target: target.view(),
        target_size: target.size(),
        overlay: None,
    };
    hiz.request_depth_readback();
    assert!(hiz.render(gpu, &input).unwrap().hiz, "{what}");
    let depth = hiz.take_depth(gpu).unwrap().expect("a depth read-back");
    let history = hiz.read_hiz_history(gpu).unwrap();
    let items = hiz.scene().items_cpu().to_vec();
    let objects = hiz.scene().objects_cpu().to_vec();
    // The probe's item table is the same, item by item; every chunk of the scenes has one item.
    assert_eq!(probe.scene().items_cpu().len(), items.len(), "{what}");
    for (index, (item, &occluded)) in items.iter().zip(&history).enumerate() {
        let twin = probe.scene().items_cpu()[index];
        assert_eq!(
            (twin.origin, twin.quad_base),
            (item.origin, item.quad_base),
            "{what}: item {index}"
        );
        // Items outside the frustum keep the history of an earlier frame.
        let culled = occluded != 0
            && super::cull::slot_masks(item, &objects[item.object as usize], Default::default()).2;
        seen.items += usize::from(culled);
        let chunk = probe.scene().item_chunk(index).expect("the item's chunk");
        let fade = if culled { Fade::FULL } else { Fade::HIDDEN };
        probe.scene_mut().set_fade(chunk, fade).unwrap();
    }
    probe.request_depth_readback();
    assert!(!probe.render(gpu, &input).unwrap().hiz, "{what}");
    let culled = probe.take_depth(gpu).unwrap().expect("a depth read-back");
    for y in 0..depth.height {
        for x in 0..depth.width {
            let (fragment, front) = (culled.at(x, y), depth.at(x, y));
            seen.pixels += usize::from(fragment > 0.0);
            assert!(
                fragment <= front,
                "{what}: a Hi-Z-culled item has a fragment at pixel ({x}, {y}) of depth \
                 {fragment}, nearer than the final depth {front}"
            );
        }
    }
    depth
}

/// The depth `probe` draws from `camera` with only the chunks for which `shown` holds.
fn depth_of(
    gpu: &GpuContext,
    probe: &mut VoxelRenderer,
    chunks: &[ChunkId],
    shown: impl Fn(usize) -> bool,
    target: &HeadlessTarget,
    camera: &Camera,
) -> DepthImage {
    for (k, &chunk) in chunks.iter().enumerate() {
        let fade = if shown(k) { Fade::FULL } else { Fade::HIDDEN };
        probe.scene_mut().set_fade(chunk, fade).unwrap();
    }
    probe.request_depth_readback();
    probe
        .render(
            gpu,
            &FrameInput {
                camera,
                lighting: &Lighting::default(),
                target: target.view(),
                target_size: target.size(),
                overlay: None,
            },
        )
        .unwrap();
    probe.take_depth(gpu).unwrap().expect("a depth read-back")
}

#[test]
fn hiz_culls_only_items_the_final_depth_hides() {
    let test = "hiz_culls_only_items_the_final_depth_hides";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut hiz = renderer(&gpu, 4096);
    if !hiz.available_draw_modes().contains(&DrawMode::A) {
        crate::gpu::testing::skip(test, &"the device has no draw path A");
        return;
    }
    hiz.set_draw_mode(DrawMode::A).unwrap();
    hiz.set_hiz(true);
    let mut probe = renderer(&gpu, 4096);
    probe.set_draw_mode(DrawMode::A).unwrap();
    let (_, mut chunks) = wall_scene(&mut hiz);
    let (_, mut twins) = wall_scene(&mut probe);
    hiz.scene_mut().flush_all_uploads(&gpu);
    probe.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 320, 200, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let mut wall = CulledFragments::default();
    let mut late_total = 0;
    let mut random = Random(5);
    for frame in 0..20 {
        // Churn: swap-removes move items to other indices between the frames; the probe gets
        // the same calls, so its item table stays the same.
        if frame % 4 == 3 && chunks.len() > 40 {
            for _ in 0..5 {
                let index = random.below(chunks.len() as u64) as usize;
                hiz.scene_mut()
                    .remove_chunk(chunks.swap_remove(index))
                    .unwrap();
                probe
                    .scene_mut()
                    .remove_chunk(twins.swap_remove(index))
                    .unwrap();
            }
        }
        let t = f64::from(frame);
        let camera = Camera::look_at(
            DVec3::new(-40.0 + 4.0 * t, 40.0 + 2.0 * t, 60.0),
            DVec3::new(10.0 * cp_core::det::sin(t * 0.3), 30.0, -200.0),
            DVec3::Y,
            1.1,
        );
        check_culled_fragments(
            &gpu,
            [&mut hiz, &mut probe],
            &target,
            &camera,
            &format!("wall scene, frame {frame}"),
            &mut wall,
        );
        hiz.wait_for_gpu(&gpu).unwrap();
        let counts = hiz.latest_gpu_counts().unwrap();
        late_total += counts.late_draws[0] + counts.late_draws[1];
    }
    assert!(
        wall.items > 100 && wall.pixels > 1000,
        "only {} culled items with fragments at {} pixels were checked",
        wall.items,
        wall.pixels
    );
    // The edge push reaches out of an item's box towards the eye: a floor 1 m behind a wall
    // shows through it (docs/STREAMING.md §6.6; cull.wgsl `hiz_occluded`).
    let mut hiz = renderer(&gpu, 64);
    hiz.set_draw_mode(DrawMode::A).unwrap();
    hiz.set_hiz(true);
    let mut probe = renderer(&gpu, 64);
    probe.set_draw_mode(DrawMode::A).unwrap();
    push_scene(&mut hiz);
    let twins = push_scene(&mut probe);
    hiz.scene_mut().flush_all_uploads(&gpu);
    probe.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 160, 120, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let camera = push_camera();
    let floor = twins.len() - 1;
    let walls = depth_of(&gpu, &mut probe, &twins, |k| k != floor, &target, &camera);
    let alone = depth_of(&gpu, &mut probe, &twins, |k| k == floor, &target, &camera);
    let through = walls
        .depth
        .iter()
        .zip(&alone.depth)
        .filter(|&(behind, front)| front > behind)
        .count();
    assert!(
        through > 20,
        "the pushed edge of the floor shows in front of the wall at {through} pixels only"
    );
    let both = depth_of(&gpu, &mut probe, &twins, |_| true, &target, &camera);
    let mut push = CulledFragments::default();
    for frame in 0..3 {
        let what = format!("push scene, frame {frame}");
        let depth = check_culled_fragments(
            &gpu,
            [&mut hiz, &mut probe],
            &target,
            &camera,
            &what,
            &mut push,
        );
        assert!(
            depth.depth == both.depth,
            "{what}: Hi-Z on and off leave different depths"
        );
    }
    log::info!(
        "{test}: {} Hi-Z-culled items over 20 frames, drawn alone, have fragments at {} pixels, \
         none nearer than the final depth; {late_total} late draws; the push scene's floor \
         shows through its wall at {through} pixels, {} of its items culled",
        wall.items,
        wall.pixels,
        push.items
    );
}

/// The plane above a negative face at which a far level draws one cell (UNIVERSUM.md L29, U12):
/// Heimat's lattice, an eye straight above it, every draw mode of the device.
#[test]
fn far_levels_draw_the_planes_above_negative_faces_further_in() {
    let test = "far_levels_draw_the_planes_above_negative_faces_further_in";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    const CENTRE: i32 = 1365;
    let mut renderer = renderer(&gpu, 64);
    let grid = renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-32_768), IVec3::splat(32_768)),
            pose: GridPose {
                translation: DVec3::splat(-f64::from(CENTRE)),
                ..GridPose::IDENTITY
            },
        })
        .unwrap();
    renderer
        .scene_mut()
        .set_object_lattice_centre(grid, CENTRE)
        .unwrap();
    let target = HeadlessTarget::new(&gpu, 64, 48, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let mut drawn_at = |level: u8, face: Face, plane: i32, above: f64, mirror| {
        let size = 1_i32 << level;
        let out = face.normal().as_dvec3();
        let mut min = IVec3::ZERO;
        min[face.axis()] = if face.is_negative() {
            plane
        } else {
            plane - size
        };
        let origin = min.map(|c| c.div_euclid(32 * size) * 32 * size);
        let cell = ((min - origin) / size).to_array().map(|c| c as u8);
        let mut counts = [0; 12];
        counts[storage_slot(face)] = 1;
        let mut layers = [LayerCounts::EMPTY; 3];
        layers[MeshLayer::Opaque as usize] = LayerCounts::from_slots(counts);
        let scene = renderer.scene_mut();
        scene.set_object_far_mirror(grid, mirror).unwrap();
        let chunk = scene
            .insert_chunk(&ChunkUpload {
                object: grid,
                quads: &[PackedQuad::new(cell, 1, 1, face, MaterialId(0), 0, false).unwrap()],
                origin,
                level,
                layers,
            })
            .unwrap();
        scene.set_up_mode(chunk, UpMode::Face(face)).unwrap();
        scene.flush_all_uploads(&gpu);
        // The eye `above` metres above the lattice plane, over the middle of the cell.
        let mut eye = min.as_dvec3() + 0.5 * f64::from(size) - f64::from(CENTRE);
        eye[face.axis()] = f64::from(plane - CENTRE) + above * out[face.axis()];
        let up = if face.axis() == 1 { DVec3::X } else { DVec3::Y };
        let camera = Camera::look_at(eye, eye - out, up, 0.02);
        let mut seen = Vec::new();
        for mode in renderer.available_draw_modes().to_vec() {
            renderer.set_draw_mode(mode).unwrap();
            renderer.request_depth_readback();
            renderer
                .render(
                    &gpu,
                    &FrameInput {
                        camera: &camera,
                        lighting: &Lighting::default(),
                        target: target.view(),
                        target_size: target.size(),
                        overlay: None,
                    },
                )
                .unwrap();
            let depth = f64::from(renderer.take_depth(&gpu).unwrap().unwrap().at(32, 24));
            seen.push((depth > 0.0).then(|| {
                let d = f64::from(cp_core::math::Z_NEAR) / depth - above;
                (d * 100.0).round() / 100.0
            }));
        }
        renderer.scene_mut().remove_chunk(chunk).unwrap();
        assert!(seen.iter().all(|s| *s == seen[0]), "{seen:?}");
        seen[0]
    };
    // Heimat: from the plane -75 * 256 m outwards, on levels 8 and 9.
    let mirror = Some((75, 9));
    for face in Face::ALL {
        let outer = |cells: i32, level: u8| {
            let plane = cells << level;
            if face.is_negative() { -plane } else { plane }
        };
        let moved = if face.is_negative() { 170.0 } else { 0.0 };
        for (cells, level, want) in [
            (75, 8, moved),
            (76, 8, moved),
            (38, 9, moved),
            // The planes below the surface, and the levels on either side.
            (74, 8, 0.0),
            (37, 9, 0.0),
            (150, 7, 0.0),
            (19, 10, 0.0),
        ] {
            let plane = outer(cells, level);
            assert_eq!(
                drawn_at(level, face, plane, 900.0, mirror),
                Some(want),
                "{face:?} level {level} plane {plane}"
            );
            assert_eq!(drawn_at(level, face, plane, 900.0, None), Some(0.0));
        }
    }
    // An eye below the lattice plane and above the drawn one still sees it.
    assert_eq!(
        drawn_at(8, Face::NegZ, -19_200, -100.0, mirror),
        Some(170.0)
    );
    assert_eq!(drawn_at(8, Face::NegZ, -19_200, -100.0, None), None);
}

#[path = "sea_tests.rs"]
mod sea_tests;
