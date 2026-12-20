//! Tests of the streaming support of the voxel renderer (docs/STREAMING.md §6) against the
//! real GPU, through the public API only.
//!
//! Every test skips with a log line when the machine has no GPU adapter (contract §2.7). The
//! images are written to `engine/target/render-tests/` for inspection.

#[path = "common/png.rs"]
mod png;

use std::path::PathBuf;
use std::sync::Once;

use cp_core::face::Face;
use cp_core::ids::MaterialId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_core::quad::PackedQuad;
use cp_render::debug_view::DebugView;
use cp_render::gpu::{BACKEND_ENV, GpuContext, GpuError, GpuOptions};
use cp_render::headless::{HeadlessTarget, RgbaImage};
use cp_render::material::{GpuMaterial, MaterialTable, TextureTurn, variation};
use cp_render::texture::{TextureArray, TextureArrayBuilder, TextureArrayKind, mip_size};
use cp_render::voxel::{
    Camera, ChunkDisplay, ChunkUpload, DrawMode, FaceGroundMaps, Fade, FadeRamp, FadeRole,
    FrameInput, GridPose, GroundMap, GroupInsert, Lane, LayerCounts, Lighting, MeshLayer,
    ObjectDesc, ObjectId, PIPELINE_COUNT, PreparedChunk, UpMode, UploadGroup, VoxelRenderer,
    VoxelRendererConfig, storage_slot,
};
use cp_render::wgpu;

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

struct TestLogger;

static LOGGER: TestLogger = TestLogger;

impl log::Log for TestLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Error
            || (metadata.level() <= log::Level::Info
                && ["cp_render", "voxel_streaming"]
                    .iter()
                    .any(|prefix| metadata.target().starts_with(prefix)))
    }

    // Contract §2.6 keeps libraries silent; the test binary is where the log is printed.
    #[allow(clippy::print_stderr)]
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn init_logging() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        log::set_logger(&LOGGER).expect("no other logger is installed in this test binary");
        log::set_max_level(log::LevelFilter::Info);
    });
}

fn context_or_skip(test: &str) -> Option<GpuContext> {
    init_logging();
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            log::warn!("{test}: skipped: {error}");
            None
        }
        Err(error) => panic!("{test}: GPU context creation failed: {error}"),
    }
}

fn save(name: &str, image: &RgbaImage) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/render-tests");
    std::fs::create_dir_all(&dir).expect("create target/render-tests");
    let path = dir.join(name);
    let bytes = png::encode_rgba(image.width, image.height, &image.pixels, image.srgb);
    std::fs::write(&path, bytes).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

fn hash(x: i32, y: i32, z: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x8DA6_B343)
        ^ (y as u32).wrapping_mul(0xD816_3841)
        ^ (z as u32).wrapping_mul(0xCB1A_B31F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}

/// A 16x16 albedo array of `layers`, each with a box-filtered mip chain.
fn texture_array(gpu: &GpuContext, layers: &[Vec<u8>]) -> TextureArray {
    let mut builder = TextureArrayBuilder::new("streaming test", TextureArrayKind::Albedo, 16, 16)
        .expect("16x16 layers");
    for layer in layers {
        let mut levels = vec![layer.clone()];
        let mut side = 16_u32;
        while side > 1 {
            let previous = levels.last().expect("the chain starts with level 0");
            let half = side / 2;
            let mut next = vec![0_u8; (half * half * 4) as usize];
            for y in 0..half {
                for x in 0..half {
                    for channel in 0..4 {
                        let sum: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)]
                            .iter()
                            .map(|&(dx, dy)| {
                                u32::from(
                                    previous[(((2 * y + dy) * side + 2 * x + dx) * 4 + channel)
                                        as usize],
                                )
                            })
                            .sum();
                        next[((y * half + x) * 4 + channel) as usize] = (sum / 4) as u8;
                    }
                }
            }
            levels.push(next);
            side = half;
        }
        for (level, data) in (0..).zip(&levels) {
            let (width, height) = mip_size(16, 16, level);
            assert_eq!(data.len(), (width * height * 4) as usize);
        }
        let slices: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
        builder.push_layer(&slices).expect("a full mip chain");
    }
    builder.build(gpu).expect("create the texture array")
}

/// One 16x16 layer from `texel(x, y)`.
fn layer(texel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    (0..16 * 16).flat_map(|i| texel(i % 16, i / 16)).collect()
}

// ---------------------------------------------------------------------------------------------
// A small mesher: one quad per exposed cell face
// ---------------------------------------------------------------------------------------------

type Mesh = (Vec<PackedQuad>, [LayerCounts; 3]);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Block {
    material: u16,
    layer: MeshLayer,
}

/// The mesh of a 32³ chunk whose cells `cell(x, y, z)` returns; cells outside the chunk come
/// from `cell` as well (the halo), so neighbouring chunks of one level close their seams.
fn mesh_chunk(cell: impl Fn(i32, i32, i32) -> Option<Block>) -> Mesh {
    let mut ranges: Vec<Vec<PackedQuad>> = vec![Vec::new(); 36];
    for y in 0..32 {
        for z in 0..32 {
            for x in 0..32 {
                let Some(block) = cell(x, y, z) else {
                    continue;
                };
                for face in Face::ALL {
                    let n = face.normal();
                    let hidden = cell(x + n.x, y + n.y, z + n.z).is_some_and(|other| {
                        other.layer == MeshLayer::Opaque || other.layer == block.layer
                    });
                    if hidden {
                        continue;
                    }
                    let quad = PackedQuad::new(
                        [x as u8, y as u8, z as u8],
                        1,
                        1,
                        face,
                        MaterialId(block.material),
                        0,
                        false,
                    )
                    .expect("test quads lie inside the chunk");
                    ranges[block.layer.index() * 12 + storage_slot(face)].push(quad);
                }
            }
        }
    }
    let mut quads = Vec::new();
    let mut layers = [LayerCounts::EMPTY; 3];
    for (index, counts) in layers.iter_mut().enumerate() {
        let mut slots = [0_u32; 12];
        for (slot, count) in slots.iter_mut().enumerate() {
            let range = &ranges[index * 12 + slot];
            *count = range.len() as u32;
            quads.extend_from_slice(range);
        }
        *counts = LayerCounts::from_slots(slots);
    }
    (quads, layers)
}

fn insert(
    renderer: &mut VoxelRenderer,
    object: ObjectId,
    origin: IVec3,
    level: u8,
    mesh: &Mesh,
) -> cp_render::voxel::ChunkId {
    renderer
        .scene_mut()
        .insert_chunk(&ChunkUpload {
            quads: &mesh.0,
            layers: mesh.1,
            origin,
            level,
            object,
        })
        .expect("insert a test chunk")
}

// ---------------------------------------------------------------------------------------------
// The E2 look: a hillside of grass with ground cover, variants, fringe and tints, a wood, the
// ground map with relief, at the coordinates of the E2 hills cameras
// ---------------------------------------------------------------------------------------------

/// Texture layers of the E2-look scene: the grass top, its variant, then the five cover layers
/// (flowers, blossoms, litter, straw, heather), the grass side, dirt, stone, leaves.
const GRASS_TOP: u32 = 0;
const GRASS_VARIANT: u32 = 1;
const GRASS_SIDE: u32 = 7;
const DIRT: u32 = 8;
const STONE: u32 = 9;
const LEAVES: u32 = 10;

/// Materials of the E2-look scene.
const M_GRASS: u16 = 0;
const M_GRASS_SIDE: u16 = 1;
const M_DIRT: u16 = 2;
const M_STONE: u16 = 3;
const M_LEAVES: u16 = 4;

fn look_textures() -> Vec<Vec<u8>> {
    let noise = |x: u32, y: u32, seed: i32| (hash(x as i32, y as i32, seed) % 40) as u8;
    let mut layers = Vec::new();
    // Grass tops in near-neutral greys (they take the tint), a variant of them.
    layers.push(layer(|x, y| {
        let n = noise(x, y, 1);
        [150 + n, 156 + n, 146 + n, 255]
    }));
    layers.push(layer(|x, y| {
        let n = noise(x, y, 2);
        [140 + n, 150 + n, 138 + n, 255]
    }));
    // Cover layers: flowers, blossoms, litter, straw, heather (saturated, they keep their
    // colour).
    for (seed, colour) in [
        (3, [230, 200, 40]),
        (4, [220, 90, 150]),
        (5, [120, 80, 40]),
        (6, [200, 180, 110]),
        (7, [150, 70, 160]),
    ] {
        layers.push(layer(move |x, y| {
            let n = noise(x, y, seed);
            if n < 20 {
                [colour[0], colour[1], colour[2], 255]
            } else {
                [150 + n / 2, 156 + n / 2, 146 + n / 2, 255]
            }
        }));
    }
    // The grass side: grass above, soil below.
    layers.push(layer(|x, y| {
        let n = noise(x, y, 8);
        if y < 4 + (x % 3) {
            [150 + n, 156 + n, 146 + n, 255]
        } else {
            [120 + n, 86 + n / 2, 60 + n / 3, 255]
        }
    }));
    layers.push(layer(|x, y| {
        let n = noise(x, y, 9);
        [122 + n, 88 + n / 2, 62 + n / 3, 255]
    }));
    layers.push(layer(|x, y| {
        let n = noise(x, y, 10);
        [120 + n, 118 + n, 114 + n, 255]
    }));
    // Leaves with holes, near-neutral (tinted by the foliage tint).
    layers.push(layer(|x, y| {
        let n = noise(x, y, 11);
        let hole = hash(x as i32 / 2, y as i32 / 2, 77).is_multiple_of(3);
        [120 + n, 140 + n, 110 + n, if hole { 0 } else { 255 }]
    }));
    layers
}

fn look_materials() -> Vec<GpuMaterial> {
    let terrain = variation::TERRAIN;
    vec![
        GpuMaterial {
            average_color: [0.3, 0.45, 0.25],
            roughness: 0.9,
            texture_layer: GRASS_TOP,
            tint_class: 1,
            variation: GpuMaterial::variation_bits(TextureTurn::Free, false, 1)
                | variation::GROUND_COVER
                | terrain,
            variant_layer: GRASS_VARIANT,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.3, 0.42, 0.25],
            roughness: 0.9,
            texture_layer: GRASS_SIDE,
            tint_class: 1,
            variation: GpuMaterial::variation_bits(TextureTurn::Upright, false, 0)
                | variation::TOP_LAYER
                | terrain,
            top_layer: GRASS_TOP,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.36, 0.26, 0.18],
            roughness: 0.95,
            texture_layer: DIRT,
            variation: GpuMaterial::variation_bits(TextureTurn::Free, false, 0) | terrain,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.4, 0.4, 0.38],
            roughness: 0.85,
            texture_layer: STONE,
            variation: GpuMaterial::variation_bits(TextureTurn::Free, false, 0) | terrain,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.25, 0.4, 0.2],
            roughness: 0.8,
            texture_layer: LEAVES,
            tint_class: 2,
            variation: GpuMaterial::variation_bits(TextureTurn::Free, true, 0),
            ..GpuMaterial::default()
        },
    ]
}

/// Grid x and z of the scene's corner: chunk-aligned on levels 0 to 2, about where the E2
/// hills cameras stand.
const LOOK_CORNER: i32 = 2560;

/// Ground height (cells of 1 m, the top face at `y = height`) of column (x, z): a hillside of
/// one-metre terraces.
fn look_height(x: f64, z: f64) -> f64 {
    let dx = x - f64::from(LOOK_CORNER) - 64.0;
    let dz = z - f64::from(LOOK_CORNER) - 64.0;
    let slope = 0.06 * dx + 0.03 * dz;
    let bumps = 3.0 * cp_core::det::sin(dx * 0.05) * cp_core::det::cos(dz * 0.04);
    (12.0 + slope + bumps).floor()
}

fn look_block(x: i32, y: i32, z: i32, size: i32) -> Option<Block> {
    let centre = |v: i32| f64::from(v) + 0.5 * f64::from(size);
    let height = look_height(centre(x), centre(z));
    let top = f64::from(y) + f64::from(size);
    if f64::from(y) + 0.5 * f64::from(size) < height {
        let depth = height - top;
        let material = if depth < 0.5 {
            M_GRASS
        } else if depth < 4.0 {
            M_DIRT
        } else {
            M_STONE
        };
        return Some(Block {
            material,
            layer: MeshLayer::Opaque,
        });
    }
    // Crowns of leaves over a few columns of level 0.
    if size == 1 {
        let (cx, cz) = (x.div_euclid(16) * 16 + 8, z.div_euclid(16) * 16 + 8);
        let ground = look_height(f64::from(cx) + 0.5, f64::from(cz) + 0.5);
        let cy = ground + 6.0;
        let (ex, ey, ez) = (f64::from(x - cx), f64::from(y) - cy, f64::from(z - cz));
        let d = ex * ex + ey * ey * 1.5 + ez * ez;
        if hash(cx, 0, cz).is_multiple_of(3) && d < 10.0 {
            return Some(Block {
                material: M_LEAVES,
                layer: MeshLayer::Cutout,
            });
        }
    }
    None
}

/// Uses the grass side material for the sides of grass cells: the mesher emits one material
/// per cell, so the cells right below the top layer that show a side take it.
fn look_cell(origin: IVec3, level: u8, x: i32, y: i32, z: i32) -> Option<Block> {
    let size = 1 << level;
    let (wx, wy, wz) = (
        origin.x + x * size,
        origin.y + y * size,
        origin.z + z * size,
    );
    let block = look_block(wx, wy, wz, size)?;
    if block.material == M_GRASS {
        // A grass cell with air beside it shows the grass side there; the mesher uses one
        // material per cell, so such cells take the side material and keep the grass top on
        // the cells whose sides are covered.
        let open_side = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(dx, dz)| look_block(wx + dx * size, wy, wz + dz * size, size).is_none());
        if open_side && hash(wx, wy, wz).is_multiple_of(2) {
            return Some(Block {
                material: M_GRASS_SIDE,
                layer: MeshLayer::Opaque,
            });
        }
    }
    Some(block)
}

fn look_ground_map() -> GroundMap {
    let size = 80_u32;
    let texel = 16.0;
    let origin = [
        f64::from(LOOK_CORNER) - 512.0,
        f64::from(LOOK_CORNER) - 512.0,
    ];
    let mut texels = Vec::new();
    let mut relief = Vec::new();
    for j in 0..size {
        for i in 0..size {
            let x = origin[0] + (f64::from(i) + 0.5) * texel;
            let z = origin[1] + (f64::from(j) + 0.5) * texel;
            let dryness = (128.0 + 100.0 * cp_core::det::sin(x * 0.01)) as u8;
            let wood = if (x - 2650.0).abs() < 60.0 { 230 } else { 40 };
            texels.push([dryness, wood, 20, 255]);
            let gx = look_height(x + 8.0, z) - look_height(x - 8.0, z);
            let gz = look_height(x, z + 8.0) - look_height(x, z - 8.0);
            relief.push(GroundMap::relief_texel([-gx / 16.0, 1.0, -gz / 16.0], 0.0));
        }
    }
    GroundMap {
        origin,
        texel_metres: texel,
        size,
        texels,
        relief,
    }
}

/// Builds the E2-look scene into `renderer`: 16 level-0 chunks, a ring of level-1 chunks and a
/// ring of level-2 chunks around them, and the ground map.
fn build_look(renderer: &mut VoxelRenderer, gpu: &GpuContext) {
    let corner = LOOK_CORNER;
    let object = renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(
                IVec3::new(corner - 1024, -128, corner - 1024),
                IVec3::new(corner + 1024, 512, corner + 1024),
            ),
            pose: GridPose::IDENTITY,
        })
        .expect("add the scene object");
    // Level 0: [corner, corner + 128) on x and z.
    for cz in 0..4 {
        for cx in 0..4 {
            let origin = IVec3::new(corner + 32 * cx, 0, corner + 32 * cz);
            let mesh = mesh_chunk(|x, y, z| look_cell(origin, 0, x, y, z));
            insert(renderer, object, origin, 0, &mesh);
        }
    }
    // Level 1: [corner - 128, corner + 256) without the level-0 square.
    for cz in -2..4 {
        for cx in -2..4 {
            if (0..2).contains(&cx) && (0..2).contains(&cz) {
                continue;
            }
            let origin = IVec3::new(corner + 64 * cx, 0, corner + 64 * cz);
            let mesh = mesh_chunk(|x, y, z| look_cell(origin, 1, x, y, z));
            insert(renderer, object, origin, 1, &mesh);
        }
    }
    // Level 2: [corner - 384, corner + 512) without the level-1 square.
    for cz in -3..4 {
        for cx in -3..4 {
            if (-1..2).contains(&cx) && (-1..2).contains(&cz) {
                continue;
            }
            let origin = IVec3::new(corner + 128 * cx, 0, corner + 128 * cz);
            let mesh = mesh_chunk(|x, y, z| look_cell(origin, 2, x, y, z));
            insert(renderer, object, origin, 2, &mesh);
        }
    }
    renderer.scene_mut().flush_all_uploads(gpu);
    renderer
        .set_ground_map(gpu, &look_ground_map())
        .expect("set the ground map");
}

fn look_cameras() -> Vec<Camera> {
    let corner = f64::from(LOOK_CORNER);
    let ground = |x: f64, z: f64| look_height(x, z) + 1.7;
    vec![
        Camera::look_at(
            DVec3::new(
                corner + 40.5,
                ground(corner + 40.5, corner + 30.25),
                corner + 30.25,
            ),
            DVec3::new(corner + 140.0, 10.0, corner + 90.0),
            DVec3::Y,
            60.0_f32.to_radians(),
        ),
        Camera::look_at(
            DVec3::new(corner + 60.25, 45.5, corner + 150.75),
            DVec3::new(corner + 60.0, 8.0, corner + 40.0),
            DVec3::Y,
            60.0_f32.to_radians(),
        ),
    ]
}

fn look_renderer(gpu: &GpuContext, temporal_aa: bool) -> VoxelRenderer {
    let config = VoxelRendererConfig {
        target_format: FORMAT,
        pool_bytes: 64 << 20,
        max_draw_items: 4096,
        max_objects: 8,
        upload_budget_bytes: u64::MAX,
        anisotropy: 16,
        temporal_aa,
    };
    let materials = MaterialTable::new(gpu, &look_materials()).expect("the material table");
    // Gate A18 certifies the renderer the E2/E3 commands build (UNIVERSUM §14 L23).
    VoxelRenderer::new_legacy(
        gpu,
        &config,
        materials,
        texture_array(gpu, &look_textures()),
    )
    .expect("create the renderer")
}

fn render_frames(
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    target: &HeadlessTarget,
    camera: &Camera,
    lighting: &Lighting,
    frames: usize,
) -> RgbaImage {
    for _ in 0..frames {
        renderer
            .render(
                gpu,
                &FrameInput {
                    camera,
                    lighting,
                    target: target.view(),
                    target_size: target.size(),
                    overlay: None,
                },
            )
            .expect("render a frame");
    }
    target.capture_image(gpu).expect("read the frame back")
}

/// The adapter, backend and driver ([`wgpu::AdapterInfo`] `name`, `backend`, `driver_info`)
/// that [`E2_LOOK_HASHES`] were made on. Other adapters and drivers rasterise and filter a
/// little differently, so the hashes are compared on this one only.
const E2_LOOK_ADAPTER: (&str, wgpu::Backend, &str) =
    ("NVIDIA GeForce GTX 1080", wgpu::Backend::Vulkan, "582.53");

/// The E2 renders of the E2-look scene (gate A18): FNV-1a 64 hashes
/// ([`cp_core::hash::hash_bytes`]) of the RGBA pixels of each image of
/// [`legacy_items_keep_the_e2_look`], in its order, as the cp-render of the E2 baseline (commit
/// 23b22379) renders them on [`E2_LOOK_ADAPTER`]. The E3 renderer must draw every pixel alike.
///
/// To pin them again (a new driver, or a change of the E2 scenes the lead accepted): extract
/// `engine/Cargo.toml`, `engine/Cargo.lock` and `engine/crates/{cp-core, cp-render}` at
/// 23b22379 (`git archive`) into a scratch workspace whose only members are those two crates,
/// copy this file from its harness down to `render_frames` into a test of that tree that
/// renders the four images as [`legacy_items_keep_the_e2_look`] does, and pin the hashes of
/// their pixels with the adapter they were rendered on. Never pin renders of the E3 renderer
/// here: the test would then compare E3 with itself.
const E2_LOOK_HASHES: [(&str, u64); 4] = [
    ("legacy_look_0_single", 0x3D9F_5F37_874B_B9D8),
    ("legacy_look_1_single", 0x8E90_B7BB_5EED_C0D9),
    ("legacy_look_0_taa", 0xF356_8861_CC1D_995E),
    ("legacy_look_1_taa", 0x6E1A_E5B3_99FB_5323),
];

#[test]
fn legacy_items_keep_the_e2_look() {
    let test = "legacy_items_keep_the_e2_look";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let lighting = Lighting::default();
    let target = HeadlessTarget::new(&gpu, 640, 360, FORMAT).expect("create the target");
    let mut images = Vec::new();
    for temporal in [false, true] {
        let mut renderer = look_renderer(&gpu, temporal);
        build_look(&mut renderer, &gpu);
        for (index, camera) in look_cameras().iter().enumerate() {
            let frames = if temporal { 32 } else { 1 };
            let image = render_frames(&mut renderer, &gpu, &target, camera, &lighting, frames);
            save(
                &format!(
                    "legacy_look_{index}_{}.png",
                    if temporal { "taa" } else { "single" }
                ),
                &image,
            );
            images.push(image);
        }
    }
    // The scene has content: many colours in every image.
    for image in &images {
        let mut colours: Vec<[u8; 4]> = image
            .pixels
            .chunks(4)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect();
        colours.sort_unstable();
        colours.dedup();
        assert!(colours.len() > 500, "{} colours", colours.len());
    }
    // And it is the E2 image, pixel for pixel, where the E2 renders were pinned.
    let adapter = &gpu.caps.adapter;
    let (name, backend, driver) = E2_LOOK_ADAPTER;
    if adapter.name == name && adapter.backend == backend && adapter.driver_info == driver {
        assert_eq!(images.len(), E2_LOOK_HASHES.len());
        for (image, &(what, pinned)) in images.iter().zip(&E2_LOOK_HASHES) {
            let hash = cp_core::hash::hash_bytes(&image.pixels);
            assert_eq!(
                hash, pinned,
                "{what}: the legacy items render differently from E2 (hash {hash:#018X})"
            );
        }
        log::info!("{test}: all four images equal the E2 renders");
    } else {
        log::warn!(
            "{test}: the E2 renders were pinned on {name} ({backend:?}, driver {driver}), not \
             compared on {} ({:?}, driver {})",
            adapter.name,
            adapter.backend,
            adapter.driver_info
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Small scenes and helpers of the tests below
// ---------------------------------------------------------------------------------------------

/// `VoxelRenderer::new` (the E4 renderer, every hook present and inactive) or
/// `VoxelRenderer::new_legacy` (the renderer of the E2/E3 commands, UNIVERSUM §14 L23).
type Constructor = fn(
    &GpuContext,
    &VoxelRendererConfig,
    MaterialTable,
    TextureArray,
) -> Result<VoxelRenderer, cp_render::RenderError>;

/// A renderer of the tests below whose materials are `materials` on `layers`.
fn small_renderer(
    gpu: &GpuContext,
    temporal_aa: bool,
    materials: &[GpuMaterial],
    layers: &[Vec<u8>],
) -> VoxelRenderer {
    small_renderer_with(VoxelRenderer::new, gpu, temporal_aa, materials, layers)
}

/// [`small_renderer`] from the constructor `build`.
fn small_renderer_with(
    build: Constructor,
    gpu: &GpuContext,
    temporal_aa: bool,
    materials: &[GpuMaterial],
    layers: &[Vec<u8>],
) -> VoxelRenderer {
    let config = VoxelRendererConfig {
        target_format: FORMAT,
        pool_bytes: 32 << 20,
        max_draw_items: 1024,
        max_objects: 8,
        upload_budget_bytes: u64::MAX,
        anisotropy: 1,
        temporal_aa,
    };
    let table = MaterialTable::new(gpu, materials).expect("the material table");
    build(gpu, &config, table, texture_array(gpu, layers)).expect("the renderer")
}

/// One grey material on one solid grey layer.
fn grey(gpu: &GpuContext, temporal_aa: bool) -> VoxelRenderer {
    grey_with(VoxelRenderer::new, gpu, temporal_aa)
}

/// [`grey`] as the E2/E3 commands build it: the fade suite of gate A9 certifies that renderer
/// (UNIVERSUM §14 L23).
fn legacy_grey(gpu: &GpuContext, temporal_aa: bool) -> VoxelRenderer {
    grey_with(VoxelRenderer::new_legacy, gpu, temporal_aa)
}

fn grey_with(build: Constructor, gpu: &GpuContext, temporal_aa: bool) -> VoxelRenderer {
    let material = GpuMaterial {
        average_color: [0.5, 0.5, 0.5],
        roughness: 0.9,
        ..GpuMaterial::default()
    };
    small_renderer_with(
        build,
        gpu,
        temporal_aa,
        &[material],
        &[layer(|_, _| [128, 128, 128, 255])],
    )
}

fn object(renderer: &mut VoxelRenderer, extent: i32) -> ObjectId {
    renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-extent), IVec3::splat(extent)),
            pose: GridPose::IDENTITY,
        })
        .expect("add an object")
}

/// One +Y quad over the whole top of a chunk's cells at y = 0 (the face at y = 1).
fn floor_mesh() -> Mesh {
    let mut counts = [0_u32; 12];
    counts[storage_slot(Face::PosY)] = 1;
    let quad = PackedQuad::new([0, 0, 0], 32, 32, Face::PosY, MaterialId(0), 0, false)
        .expect("a quad over the chunk");
    let mut layers = [LayerCounts::EMPTY; 3];
    layers[0] = LayerCounts::from_slots(counts);
    (vec![quad], layers)
}

fn frame(
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    target: &HeadlessTarget,
    camera: &Camera,
    lighting: &Lighting,
) -> (RgbaImage, cp_render::voxel::FrameStats) {
    let stats = renderer
        .render(
            gpu,
            &FrameInput {
                camera,
                lighting,
                target: target.view(),
                target_size: target.size(),
                overlay: None,
            },
        )
        .expect("render a frame");
    (
        target.capture_image(gpu).expect("read the frame back"),
        stats,
    )
}

fn assert_identical(reference: &RgbaImage, other: &RgbaImage, what: &str) {
    assert_eq!(
        (reference.width, reference.height),
        (other.width, other.height)
    );
    if reference.pixels == other.pixels {
        return;
    }
    let mut differing = 0;
    let mut first = None;
    for y in 0..reference.height {
        for x in 0..reference.width {
            if reference.pixel(x, y) != other.pixel(x, y) {
                differing += 1;
                first.get_or_insert((x, y, reference.pixel(x, y), other.pixel(x, y)));
            }
        }
    }
    panic!("{what}: {differing} pixels differ, the first at {first:?}");
}

// ---------------------------------------------------------------------------------------------
// Fades (docs/STREAMING.md §6.3, gate A9)
// ---------------------------------------------------------------------------------------------

#[test]
fn a_parent_and_a_child_cover_every_pixel_once_at_every_level_and_rotation() {
    let test = "a_parent_and_a_child_cover_every_pixel_once_at_every_level_and_rotation";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    // Temporal anti-aliasing on: the dither pattern rotates with the frame index; the overdraw
    // view shows each frame's own fragment count.
    let mut renderer = legacy_grey(&gpu, true);
    renderer
        .debug_view_mut()
        .select(DebugView::Overdraw)
        .unwrap();
    let grid = object(&mut renderer, 512);
    let floor = floor_mesh();
    let child = insert(&mut renderer, grid, IVec3::ZERO, 0, &floor);
    let parent = insert(&mut renderer, grid, IVec3::ZERO, 0, &floor);
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 64, 48, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(16.3, 6.0, 16.7),
        DVec3::new(16.3, 0.0, 15.7),
        DVec3::Y,
        1.0,
    );
    let lighting = Lighting::default();
    // The colour of one fragment per pixel: the child alone, full.
    renderer.scene_mut().set_fade(parent, Fade::HIDDEN).unwrap();
    let (single, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
    let once = single.pixel(32, 24);
    assert!(
        single.pixels.chunks(4).all(|p| p == once),
        "the floor fills the view"
    );
    renderer.scene_mut().set_fade(parent, Fade::FULL).unwrap();
    let (double, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
    assert_ne!(double.pixel(32, 24), once, "two fragments look different");
    let modes = renderer.available_draw_modes().to_vec();
    let mut checked = 0;
    for &mode in &modes {
        renderer.set_draw_mode(mode).unwrap();
        // Static pairs at every level, and ramps of both directions at clocks along them.
        let mut cases: Vec<(Fade, Fade, u32)> = (0..=16)
            .map(|level| {
                (
                    Fade::level(FadeRole::Child, level),
                    Fade::level(FadeRole::Parent, level),
                    0,
                )
            })
            .collect();
        for ramp in [FadeRamp::Up, FadeRamp::Down] {
            let start = if ramp == FadeRamp::Up { 0 } else { 16 };
            for clock in [1000, 1030, 1090, 1125, 1200, 1249, 1400] {
                cases.push((
                    Fade::ramp(FadeRole::Child, ramp, start, 1000, 250),
                    Fade::ramp(FadeRole::Parent, ramp, start, 1000, 250),
                    clock,
                ));
            }
        }
        for (child_fade, parent_fade, clock) in cases {
            renderer.scene_mut().set_fade(child, child_fade).unwrap();
            renderer.scene_mut().set_fade(parent, parent_fade).unwrap();
            renderer.set_clock_ms(clock);
            // 16 frames: every rotation of the pattern.
            for rotation in 0..16 {
                let (image, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
                if let Some((index, pixel)) = image
                    .pixels
                    .chunks(4)
                    .enumerate()
                    .find(|(_, pixel)| *pixel != once)
                {
                    panic!(
                        "{mode:?} {child_fade:?} at clock {clock}, frame {rotation}: pixel \
                         {index} shows {pixel:?}, one fragment shows {once:?}"
                    );
                }
                checked += 1;
            }
        }
    }
    log::info!(
        "{test}: {checked} frames on {:?}: every pixel drawn exactly once",
        modes
    );
}

#[test]
fn the_members_of_a_fade_do_not_shade_each_other() {
    let test = "the_members_of_a_fade_do_not_shade_each_other";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    // A parent floor and a child floor one metre above it, as the tops of two LOD levels
    // stand apart. Half-way through their fade they share the pixels in a checkerboard; the
    // sun's screen-space march from a parent pixel then passed behind the child's pixels
    // beside it and found them as occluders (acceptance round 2, gate A9: a level-6 sea
    // darkened for the length of its split and jumped back at the end).
    let mut renderer = legacy_grey(&gpu, false);
    let grid = object(&mut renderer, 512);
    let floor = floor_mesh();
    let mut raised = floor_mesh();
    raised.0[0] = PackedQuad::new([0, 1, 0], 32, 32, Face::PosY, MaterialId(0), 0, false)
        .expect("a quad over the chunk");
    let child = insert(&mut renderer, grid, IVec3::ZERO, 0, &raised);
    let parent = insert(&mut renderer, grid, IVec3::ZERO, 0, &floor);
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 64, 48, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(16.3, 9.0, 16.7),
        DVec3::new(16.3, 0.0, 15.7),
        DVec3::Y,
        1.0,
    );
    let lighting = Lighting::default();
    let mean = |image: &RgbaImage| {
        let sum: u64 = image
            .pixels
            .chunks(4)
            .map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]))
            .sum();
        sum as f64 / (3.0 * f64::from(image.width * image.height))
    };
    let mut shot = |child_fade: Fade, parent_fade: Fade| {
        renderer.scene_mut().set_fade(child, child_fade).unwrap();
        renderer.scene_mut().set_fade(parent, parent_fade).unwrap();
        mean(&frame(&mut renderer, &gpu, &target, &camera, &lighting).0)
    };
    let before = shot(Fade::HIDDEN, Fade::FULL);
    let after = shot(Fade::FULL, Fade::HIDDEN);
    let (low, high) = if before <= after {
        (before, after)
    } else {
        (after, before)
    };
    for level in [4, 8, 12] {
        let mixed = shot(
            Fade::level(FadeRole::Child, level),
            Fade::level(FadeRole::Parent, level),
        );
        assert!(
            mixed >= low - 1.0 && mixed <= high + 1.0,
            "level {level}: the mix shows {mixed:.2}, the parent alone {before:.2}, the child              alone {after:.2}"
        );
    }
    log::info!("{test}: the parent alone {before:.2}, the child alone {after:.2}");
}

#[test]
fn hidden_items_draw_nothing_on_any_path() {
    let test = "hidden_items_draw_nothing_on_any_path";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = legacy_grey(&gpu, false);
    renderer.debug_view_mut().select(DebugView::Albedo).unwrap();
    let grid = object(&mut renderer, 512);
    let floor = floor_mesh();
    let ids: Vec<_> = (0..4)
        .map(|k| insert(&mut renderer, grid, IVec3::new(32 * k, 0, 0), 0, &floor))
        .collect();
    for &id in &ids {
        renderer.scene_mut().set_fade(id, Fade::HIDDEN).unwrap();
    }
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 64, 48, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(60.0, 30.0, 40.0),
        DVec3::new(60.0, 0.0, 10.0),
        DVec3::Y,
        1.2,
    );
    let lighting = Lighting::default();
    for mode in renderer.available_draw_modes().to_vec() {
        renderer.set_draw_mode(mode).unwrap();
        let (image, stats) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
        renderer.wait_for_gpu(&gpu).unwrap();
        let counts = match mode {
            DrawMode::A => renderer.latest_gpu_counts().unwrap(),
            _ => stats.visible.unwrap(),
        };
        assert_eq!(counts.total_draws(), 0, "{mode:?}");
        assert_eq!((counts.quads, counts.in_frustum_items), (0, 0), "{mode:?}");
        assert!(
            image.pixels.chunks(4).all(|p| p[..3] == [0, 0, 0]),
            "{mode:?}: hidden items drew something"
        );
        assert_eq!(stats.draw_items, 4, "hidden items keep their items");
    }
    // Shown again, they draw.
    renderer.scene_mut().set_fade(ids[0], Fade::FULL).unwrap();
    let (image, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
    assert!(image.pixels.chunks(4).any(|p| p[..3] != [0, 0, 0]));
}

// ---------------------------------------------------------------------------------------------
// Upload lanes and groups (docs/STREAMING.md §6.5)
// ---------------------------------------------------------------------------------------------

#[test]
fn a_group_becomes_visible_in_one_frame_whatever_the_budget() {
    let test = "a_group_becomes_visible_in_one_frame_whatever_the_budget";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = grey(&gpu, false);
    renderer.debug_view_mut().select(DebugView::Albedo).unwrap();
    let grid = object(&mut renderer, 1024);
    let floor = floor_mesh();
    let old = insert(&mut renderer, grid, IVec3::new(0, 0, 0), 0, &floor);
    renderer.scene_mut().flush_all_uploads(&gpu);
    // One byte per frame: single uploads go one per frame.
    renderer.scene_mut().set_upload_budget(1);
    let prepared = |origin: IVec3| {
        let (quads, layers) = floor_mesh();
        PreparedChunk::from_vec(quads, layers, origin, 0, grid).unwrap()
    };
    let streamed: Vec<_> = (1..4)
        .map(|k| {
            renderer
                .scene_mut()
                .insert_prepared(prepared(IVec3::new(32 * k, 0, 0)))
                .unwrap()
        })
        .collect();
    let edit = renderer
        .scene_mut()
        .insert_prepared_in(prepared(IVec3::new(0, 0, 32)), Lane::Interactive)
        .unwrap();
    let group = UploadGroup {
        inserts: (0..4)
            .map(|k| GroupInsert {
                chunk: prepared(IVec3::new(32 * k, 0, 64)),
                display: ChunkDisplay::default(),
                up: UpMode::Legacy,
            })
            .collect(),
        replaces: Vec::new(),
        removes: vec![old],
        displays: Vec::new(),
    };
    let inserted = renderer.scene_mut().apply_group(group).unwrap();
    let target = HeadlessTarget::new(&gpu, 64, 48, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(64.0, 120.0, 140.0),
        DVec3::new(64.0, 0.0, 40.0),
        DVec3::Y,
        1.0,
    );
    let lighting = Lighting::default();
    let (_, stats) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
    // The whole group and its remove in the first frame, and then the interactive lane.
    assert_eq!(stats.uploads.groups, 1);
    for &id in &inserted {
        assert!(renderer.scene().is_resident(id).unwrap());
    }
    assert!(
        renderer.scene().is_resident(old).is_err(),
        "the group removed it"
    );
    assert!(!renderer.scene().is_resident(edit).unwrap());
    assert!(
        streamed
            .iter()
            .all(|&id| !renderer.scene().is_resident(id).unwrap())
    );
    let (_, stats) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
    assert_eq!(stats.uploads.chunks, 1);
    assert!(
        renderer.scene().is_resident(edit).unwrap(),
        "the interactive lane first"
    );
    assert!(
        streamed
            .iter()
            .all(|&id| !renderer.scene().is_resident(id).unwrap())
    );
    for (k, &id) in streamed.iter().enumerate() {
        frame(&mut renderer, &gpu, &target, &camera, &lighting);
        assert!(renderer.scene().is_resident(id).unwrap(), "{k}");
    }
    let cost = renderer.scene().last_flush_cost();
    assert!(cost.item_write_bytes > 0 && cost.upload_ms >= 0.0);
}

// ---------------------------------------------------------------------------------------------
// Precision and six faces (docs/STREAMING.md §6.7, §6.8, gate A13)
// ---------------------------------------------------------------------------------------------

/// Layers of the six-face scenes: a neutral grass top, five solid cover colours, a brown grass
/// side, dirt.
const SIX_COVERS: [[u8; 3]; 5] = [
    [250, 20, 20],
    [20, 20, 250],
    [250, 250, 20],
    [250, 20, 250],
    [20, 250, 250],
];

fn six_layers() -> Vec<Vec<u8>> {
    let mut layers = vec![
        layer(|x, y| {
            let n = (hash(x as i32, y as i32, 3) % 24) as u8;
            [150 + n, 150 + n, 150 + n, 255]
        }),
        layer(|x, y| {
            let n = (hash(x as i32, y as i32, 4) % 24) as u8;
            [140 + n, 140 + n, 140 + n, 255]
        }),
    ];
    for colour in SIX_COVERS {
        layers.push(layer(move |_, _| [colour[0], colour[1], colour[2], 255]));
    }
    // The side: neutral grass above, brown soil below; dirt.
    layers.push(layer(|_, y| {
        if y < 5 {
            [150, 150, 150, 255]
        } else {
            [120, 70, 30, 255]
        }
    }));
    layers.push(layer(|_, _| [110, 70, 35, 255]));
    layers
}

/// Materials: 0 grass top (two variants and the covers), 1 grass side, 2 dirt.
fn six_materials() -> Vec<GpuMaterial> {
    vec![
        GpuMaterial {
            average_color: [0.3, 0.3, 0.3],
            roughness: 0.9,
            texture_layer: 0,
            tint_class: 1,
            variation: GpuMaterial::variation_bits(TextureTurn::Free, false, 1)
                | variation::GROUND_COVER
                | variation::TERRAIN,
            variant_layer: 1,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.3, 0.25, 0.2],
            roughness: 0.9,
            texture_layer: 7,
            tint_class: 1,
            variation: GpuMaterial::variation_bits(TextureTurn::Upright, false, 0)
                | variation::TOP_LAYER
                | variation::TERRAIN,
            top_layer: 0,
            ..GpuMaterial::default()
        },
        GpuMaterial {
            average_color: [0.3, 0.2, 0.1],
            roughness: 0.9,
            texture_layer: 8,
            variation: variation::TERRAIN,
            ..GpuMaterial::default()
        },
    ]
}

/// A lattice position of the cell at face-local `(a, b, h)` of a chunk whose up face is `up`:
/// `h` runs along the outward normal, `a` and `b` along the face's tangent axes.
fn face_cell(up: Face, a: i32, b: i32, h: i32) -> [i32; 3] {
    let mut cell = [0; 3];
    cell[up.axis()] = if up.is_negative() { 31 - h } else { h };
    cell[up.u_axis()] = a;
    cell[up.v_axis()] = b;
    cell
}

/// The same for metres (the camera), cell corners at integers.
fn face_point(up: Face, a: f64, b: f64, h: f64) -> DVec3 {
    let mut point = [0.0; 3];
    point[up.axis()] = if up.is_negative() { 32.0 - h } else { h };
    point[up.u_axis()] = a;
    point[up.v_axis()] = b;
    DVec3::from_array(point)
}

/// A grass plateau facing `up`: cells with face-local height below 4, below 5 from a = 16 on
/// (one step, its riser facing -a); grass blocks turned so that their tops face `up`.
fn plateau(up: Face) -> Mesh {
    let solid_local = |a: i32, b: i32, h: i32| {
        (0..32).contains(&a) && (0..32).contains(&b) && h >= 0 && h < if a >= 16 { 5 } else { 4 }
    };
    // The face-local coordinates of a lattice cell of the chunk.
    let solid = |cell: [i32; 3]| {
        let n = cell[up.axis()];
        let h = if up.is_negative() { 31 - n } else { n };
        (0..32).contains(&n) && solid_local(cell[up.u_axis()], cell[up.v_axis()], h)
    };
    let mut ranges: Vec<Vec<PackedQuad>> = vec![Vec::new(); 12];
    for h in 0..6 {
        for b in 0..32 {
            for a in 0..32 {
                let cell = face_cell(up, a, b, h);
                if !solid(cell) {
                    continue;
                }
                for face in Face::ALL {
                    let n = face.normal();
                    if solid([cell[0] + n.x, cell[1] + n.y, cell[2] + n.z]) {
                        continue;
                    }
                    let material = if face == up {
                        0
                    } else if face == up.opposite() {
                        2
                    } else {
                        1
                    };
                    let quad = PackedQuad::new(
                        cell.map(|v| v as u8),
                        1,
                        1,
                        face,
                        MaterialId(material),
                        0,
                        false,
                    )
                    .expect("a quad inside the chunk");
                    ranges[storage_slot(face)].push(quad);
                }
            }
        }
    }
    let mut quads = Vec::new();
    let mut counts = [0_u32; 12];
    for (slot, range) in ranges.iter().enumerate() {
        counts[slot] = range.len() as u32;
        quads.extend_from_slice(range);
    }
    let mut layers = [LayerCounts::EMPTY; 3];
    layers[0] = LayerCounts::from_slots(counts);
    (quads, layers)
}

/// Where the plateau of `up` lies: on `up`'s side of the lattice centre 16, far enough out that
/// every cell is owned by `up`.
fn plateau_origin(up: Face) -> IVec3 {
    let mut origin = [0; 3];
    origin[up.axis()] = if up.is_negative() { -128 } else { 96 };
    IVec3::from_array(origin)
}

/// The camera of the plateau of `up`, at face-local height 7.7 looking along +a over the step.
fn plateau_camera(up: Face, origin: IVec3) -> Camera {
    let o = origin.as_dvec3();
    Camera::look_at(
        o + face_point(up, 2.5, 16.3, 7.7),
        o + face_point(up, 30.0, 15.0, 3.5),
        up.normal().as_dvec3(),
        60.0_f32.to_radians(),
    )
}

/// Face maps of 64 m texels around the lattice centre: dense wood (fallen leaves everywhere) or
/// with `dry` a dry heath without trees (straw and heather), no map data on `bare`.
fn six_face_maps(bare: Option<Face>, dry: bool) -> FaceGroundMaps {
    FaceGroundMaps {
        half_edge_m: 512.0,
        texel_m: 64.0,
        size: 16,
        texels: std::array::from_fn(|face| {
            let weight = if bare.is_some_and(|bare| bare.index() == face) {
                0
            } else {
                255
            };
            let texel = if dry {
                [255, 0, 0, weight]
            } else {
                [128, 255, 0, weight]
            };
            vec![texel; 16 * 16]
        }),
        relief: Default::default(),
    }
}

/// Pixels of `image` showing a cover colour, and pixels showing the brown of the side texture.
fn cover_and_soil(image: &RgbaImage) -> (usize, usize) {
    let near = |p: &[u8], c: [u8; 3]| (0..3).all(|k| p[k].abs_diff(c[k]) <= 6);
    let cover = image
        .pixels
        .chunks(4)
        .filter(|p| SIX_COVERS.iter().any(|&c| near(p, c)))
        .count();
    let soil = image
        .pixels
        .chunks(4)
        .filter(|p| {
            let [r, g, b] = [p[0], p[1], p[2]].map(u32::from);
            r > g + 25 && g > b + 15 && r > 80
        })
        .count();
    (cover, soil)
}

#[test]
fn every_face_renders_like_the_turned_up_face() {
    let test = "every_face_renders_like_the_turned_up_face";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = small_renderer(&gpu, false, &six_materials(), &six_layers());
    renderer.debug_view_mut().select(DebugView::Albedo).unwrap();
    renderer
        .set_face_ground_maps(&gpu, &six_face_maps(Some(Face::NegZ), false))
        .unwrap();
    let grid = object(&mut renderer, 1024);
    renderer
        .scene_mut()
        .set_object_lattice_centre(grid, 16)
        .unwrap();
    let target = HeadlessTarget::new(&gpu, 320, 200, FORMAT).unwrap();
    let lighting = Lighting::default();
    let mut counts = Vec::new();
    for up in Face::ALL {
        let origin = plateau_origin(up);
        let id = insert(&mut renderer, grid, origin, 0, &plateau(up));
        renderer.scene_mut().flush_all_uploads(&gpu);
        let camera = plateau_camera(up, origin);
        let mut images = Vec::new();
        for mode in [UpMode::Face(up), UpMode::PerCell, UpMode::Legacy] {
            renderer.scene_mut().set_up_mode(id, mode).unwrap();
            let (image, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
            images.push(image);
        }
        save(&format!("six_faces_{}.png", up.index()), &images[0]);
        // Every cell of the plateau is owned by its face: per cell is the same as the face.
        assert_identical(&images[0], &images[1], &format!("{up:?}: per cell vs face"));
        // Legacy items find no map under face maps (VoxelRenderer::set_face_ground_maps): they
        // render as under the empty plane map, with the shader's defaults.
        renderer
            .set_ground_map(&gpu, &GroundMap::empty())
            .expect("the empty map");
        let (bare, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
        renderer
            .set_face_ground_maps(&gpu, &six_face_maps(Some(Face::NegZ), false))
            .unwrap();
        assert_identical(
            &bare,
            &images[2],
            &format!("{up:?}: legacy items under face maps vs no map"),
        );
        let face = cover_and_soil(&images[0]);
        let legacy = cover_and_soil(&images[2]);
        log::info!("{test}: {up:?}: cover and soil pixels {face:?}, legacy {legacy:?}");
        counts.push((up, face, legacy));
        renderer.scene_mut().remove_chunk(id).unwrap();
    }
    let reference = counts[Face::PosY.index()].1;
    assert!(reference.0 > 500 && reference.1 > 50, "{reference:?}");
    for &(up, (cover, soil), (legacy_cover, _)) in &counts {
        let within = |value: usize, of: usize| value * 10 >= of * 6 && value * 10 <= of * 16;
        if up == Face::NegZ {
            // Its face map holds no data: no ground cover.
            assert_eq!(cover, 0, "{up:?}");
        } else {
            assert!(within(cover, reference.0), "{up:?}: {cover} cover pixels");
        }
        assert!(within(soil, reference.1), "{up:?}: {soil} soil pixels");
        // Legacy shading lays ground cover on +Y faces only (the E2 behaviour), and under face
        // maps none at all: it finds no map there (checked against the empty map above).
        if up != Face::PosY {
            assert_eq!(legacy_cover, 0, "{up:?}: legacy cover");
        }
    }
}

#[test]
fn planet_items_render_alike_at_the_lattice_offset_of_heimat_and_at_the_origin() {
    let test = "planet_items_render_alike_at_the_lattice_offset_of_heimat_and_at_the_origin";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let lighting = Lighting {
        fog_density: 0.0,
        ..Lighting::default()
    };
    let target = HeadlessTarget::new(&gpu, 480, 270, FORMAT).unwrap();
    // 21,760 m: on the +Z face of Heimat (21,845) the f32 spacing is 1.95 mm; a multiple of
    // the chunk extents of levels 0 to 2.
    let offset = IVec3::new(21_760, 0, 21_760);
    let mut images = Vec::new();
    for (copy, shift) in [IVec3::ZERO, offset].into_iter().enumerate() {
        let mut renderer = small_renderer(&gpu, false, &six_materials(), &six_layers());
        // A heath without trees: no canopy, whose sun flecks follow the camera's absolute
        // position in the lighting pass.
        renderer
            .set_face_ground_maps(&gpu, &six_face_maps(None, true))
            .unwrap();
        // No sky and no clouds, which follow the camera's absolute position too.
        renderer.set_space(1.0, 0.0);
        let grid = object(&mut renderer, 1 << 20);
        renderer
            .scene_mut()
            .set_object_lattice_centre(grid, 16 + shift.x)
            .unwrap();
        // The lattice centre is the same on every axis: shift y by as much as well.
        let shift = IVec3::new(shift.x, shift.x, shift.z);
        let origin = plateau_origin(Face::PosY) + shift;
        let mut ids = Vec::new();
        for (k, step) in [IVec3::ZERO, IVec3::new(32, 0, 0), IVec3::new(0, 0, 32)]
            .into_iter()
            .enumerate()
        {
            let id = insert(&mut renderer, grid, origin + step, 0, &plateau(Face::PosY));
            let mode = if k == 1 {
                UpMode::PerCell
            } else {
                UpMode::Face(Face::PosY)
            };
            renderer.scene_mut().set_up_mode(id, mode).unwrap();
            ids.push(id);
        }
        renderer.scene_mut().flush_all_uploads(&gpu);
        let camera = plateau_camera(Face::PosY, origin);
        let camera = Camera::look_at(
            camera.position,
            camera.position + DVec3::new(30.0, -4.0, 14.0),
            DVec3::Y,
            1.0,
        );
        for view in [DebugView::Off, DebugView::Albedo] {
            renderer.debug_view_mut().select(view).unwrap();
            let (image, _) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
            save(
                &format!("precision_planet_{copy}_{}.png", view.id()),
                &image,
            );
            images.push(image);
        }
    }
    assert_identical(&images[0], &images[2], "the lit plateau 21,760 m out");
    assert_identical(
        &images[1],
        &images[3],
        "the albedo of the plateau 21,760 m out",
    );
    let (cover, _) = cover_and_soil(&images[1]);
    assert!(
        cover > 200,
        "the compared image shows ground cover: {cover}"
    );
}

// ---------------------------------------------------------------------------------------------
// Debug views, read-back, TAA cut, memory, pipelines
// ---------------------------------------------------------------------------------------------

/// A closed box of 6 x 6 x 6 cells: every face of its surface as one quad per cell; `crack`
/// leaves out the quad of the +Z face at the cell (3, 3).
fn box_mesh(crack: bool) -> Mesh {
    let inside = |x: i32, y: i32, z: i32| {
        (4..10).contains(&x) && (4..10).contains(&y) && (4..10).contains(&z)
    };
    let mut ranges: Vec<Vec<PackedQuad>> = vec![Vec::new(); 12];
    for z in 0..32 {
        for y in 0..32 {
            for x in 0..32 {
                if !inside(x, y, z) {
                    continue;
                }
                for face in Face::ALL {
                    let n = face.normal();
                    if inside(x + n.x, y + n.y, z + n.z) {
                        continue;
                    }
                    if crack && face == Face::PosZ && (x, y) == (7, 7) {
                        continue;
                    }
                    let quad = PackedQuad::new(
                        [x as u8, y as u8, z as u8],
                        1,
                        1,
                        face,
                        MaterialId(0),
                        0,
                        false,
                    )
                    .expect("a quad inside the chunk");
                    ranges[storage_slot(face)].push(quad);
                }
            }
        }
    }
    let mut quads = Vec::new();
    let mut counts = [0_u32; 12];
    for (slot, range) in ranges.iter().enumerate() {
        counts[slot] = range.len() as u32;
        quads.extend_from_slice(range);
    }
    let mut layers = [LayerCounts::EMPTY; 3];
    layers[0] = LayerCounts::from_slots(counts);
    (quads, layers)
}

#[test]
fn the_holes_view_shows_cracks_and_nothing_else() {
    let test = "the_holes_view_shows_cracks_and_nothing_else";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = grey(&gpu, false);
    if !renderer.available_draw_modes().contains(&DrawMode::A) {
        log::warn!("{test}: skipped: the Holes view is a view of draw path A");
        return;
    }
    renderer.set_draw_mode(DrawMode::A).unwrap();
    renderer.set_hiz(true);
    renderer.debug_view_mut().select(DebugView::Holes).unwrap();
    let grid = object(&mut renderer, 512);
    let target = HeadlessTarget::new(&gpu, 320, 240, FORMAT).unwrap();
    let lighting = Lighting::default();
    let camera = Camera::look_at(
        DVec3::new(7.3, 7.6, 16.0),
        DVec3::new(7.4, 7.5, 7.0),
        DVec3::Y,
        0.9,
    );
    let mut magenta = Vec::new();
    for crack in [false, true] {
        let id = insert(&mut renderer, grid, IVec3::ZERO, 0, &box_mesh(crack));
        renderer.scene_mut().flush_all_uploads(&gpu);
        let (image, stats) = frame(&mut renderer, &gpu, &target, &camera, &lighting);
        assert!(!stats.hiz, "the Holes view culls without Hi-Z");
        save(&format!("holes_{crack}.png"), &image);
        let count = image
            .pixels
            .chunks(4)
            .filter(|p| p[0] > 240 && p[1] < 15 && p[2] > 240)
            .count();
        let covered = image
            .pixels
            .chunks(4)
            .filter(|p| p[..3] != [0, 0, 0])
            .count();
        assert!(covered > 10_000, "the box fills the view: {covered}");
        magenta.push(count);
        renderer.scene_mut().remove_chunk(id).unwrap();
    }
    log::info!(
        "{test}: magenta pixels: watertight {}, cracked {}",
        magenta[0],
        magenta[1]
    );
    assert_eq!(magenta[0], 0, "a watertight box shows no back face");
    assert!(
        magenta[1] > 100,
        "the crack shows the inside: {}",
        magenta[1]
    );
}

#[test]
fn the_depth_of_a_known_quad_reads_back() {
    let test = "the_depth_of_a_known_quad_reads_back";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = grey(&gpu, false);
    let grid = object(&mut renderer, 512);
    insert(&mut renderer, grid, IVec3::ZERO, 0, &floor_mesh());
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 63, 47, FORMAT).unwrap();
    // 9 m above the face at y = 1, looking straight down at its middle; the view reaches past
    // the quad's edges on the right.
    let camera = Camera::look_at(
        DVec3::new(28.5, 10.0, 16.25),
        DVec3::new(28.5, 0.0, 16.25),
        DVec3::NEG_Z,
        1.2,
    );
    assert!(renderer.take_depth(&gpu).unwrap().is_none());
    for mode in renderer.available_draw_modes().to_vec() {
        renderer.set_draw_mode(mode).unwrap();
        renderer.request_depth_readback();
        frame(&mut renderer, &gpu, &target, &camera, &Lighting::default());
        let depth = renderer
            .take_depth(&gpu)
            .unwrap()
            .expect("the requested depth");
        assert_eq!((depth.width, depth.height), (63, 47));
        // Reversed Z: near / distance at the middle of the quad.
        let expected = cp_core::math::Z_NEAR / 9.0;
        let middle = depth.at(31, 23);
        assert!(
            (middle - expected).abs() <= expected * 1e-4,
            "{mode:?}: {middle} vs {expected}"
        );
        // Beyond the quad's edge (x > 32 m) nothing is drawn: depth 0.
        assert_eq!(depth.at(62, 23), 0.0, "{mode:?}");
        // A frame without a request leaves nothing to take.
        frame(&mut renderer, &gpu, &target, &camera, &Lighting::default());
        assert!(renderer.take_depth(&gpu).unwrap().is_none());
    }
}

#[test]
fn taa_cuts_follow_the_cut_distance() {
    let test = "taa_cuts_follow_the_cut_distance";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = grey(&gpu, true);
    let grid = object(&mut renderer, 512);
    insert(&mut renderer, grid, IVec3::ZERO, 0, &floor_mesh());
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 32, 32, FORMAT).unwrap();
    let size = target.size();
    let at = |x: f64| {
        Camera::look_at(
            DVec3::new(x, 10.0, 16.0),
            DVec3::new(x, 0.0, 12.0),
            DVec3::Y,
            1.0,
        )
    };
    let lighting = Lighting::default();
    assert_eq!(renderer.taa_cut_distance(), cp_render::voxel::CUT_DISTANCE);
    assert!(
        renderer.is_taa_cut(&at(0.0), size),
        "the first frame starts the history"
    );
    frame(&mut renderer, &gpu, &target, &at(0.0), &lighting);
    assert!(!renderer.is_taa_cut(&at(0.0), size));
    assert!(!renderer.is_taa_cut(&at(49.0), size));
    assert!(
        renderer.is_taa_cut(&at(51.0), size),
        "beyond the default 50 m"
    );
    // cp-app passes max(50 m, 0.1 · altitude): at 2 km altitude 200 m.
    renderer.set_taa_cut_distance(200.0);
    assert!(!renderer.is_taa_cut(&at(150.0), size));
    assert!(renderer.is_taa_cut(&at(201.0), size));
    frame(&mut renderer, &gpu, &target, &at(150.0), &lighting);
    assert!(!renderer.is_taa_cut(&at(150.0), size));
    // A reset the caller asks for (after a short teleport, a scene reload) cuts too, until a
    // frame has started the history anew (docs/STREAMING.md §3.3: cp-stream then switches
    // fades at once).
    renderer.reset_temporal_history();
    assert!(
        renderer.is_taa_cut(&at(150.0), size),
        "a reset history starts anew"
    );
    frame(&mut renderer, &gpu, &target, &at(150.0), &lighting);
    assert!(!renderer.is_taa_cut(&at(150.0), size));
    // A turn, a new size and a new debug view cut as well.
    let turned = Camera::look_at(
        DVec3::new(150.0, 10.0, 16.0),
        DVec3::new(160.0, 10.0, 16.0),
        DVec3::Y,
        1.0,
    );
    assert!(renderer.is_taa_cut(&turned, size));
    assert!(renderer.is_taa_cut(&at(150.0), (64, 32)));
    renderer.debug_view_mut().select(DebugView::Fade).unwrap();
    assert!(renderer.is_taa_cut(&at(150.0), size));
    // Values that are not finite and positive restore the default.
    renderer.set_taa_cut_distance(f64::NAN);
    assert_eq!(renderer.taa_cut_distance(), cp_render::voxel::CUT_DISTANCE);
    renderer.set_taa_cut_distance(-3.0);
    assert_eq!(renderer.taa_cut_distance(), cp_render::voxel::CUT_DISTANCE);
    // Without temporal anti-aliasing nothing is cut.
    let plain = grey(&gpu, false);
    assert!(!plain.is_taa_cut(&at(0.0), size));
}

#[test]
fn the_memory_report_sums_the_resources() {
    let test = "the_memory_report_sums_the_resources";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let mut renderer = grey(&gpu, true);
    let before = renderer.memory();
    assert_eq!(before.pool, 32 << 20);
    assert_eq!(
        before.hiz,
        1024 * 4,
        "the per-item history before any Hi-Z frame"
    );
    assert_eq!(before.targets, 0, "no frame yet");
    let sum = |m: &cp_render::voxel::MemoryReport| {
        m.pool
            + m.items
            + m.objects
            + m.targets
            + m.history
            + m.hiz
            + m.textures
            + m.ground_maps
            + m.staging
    };
    assert_eq!(before.total, sum(&before));
    // 1024 items of 64 bytes plus the draw lists of both phases: six draws per item, two
    // classes, 20 bytes of arguments and 8 of bucket each.
    assert!(
        before.items >= 1024 * 64 + 2 * 2 * 6 * 1024 * 28,
        "{}",
        before.items
    );
    let grid = object(&mut renderer, 512);
    insert(&mut renderer, grid, IVec3::ZERO, 0, &floor_mesh());
    renderer.scene_mut().flush_all_uploads(&gpu);
    renderer.set_hiz(true);
    renderer
        .set_face_ground_maps(&gpu, &six_face_maps(None, false))
        .unwrap();
    let target = HeadlessTarget::new(&gpu, 200, 100, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(16.0, 10.0, 30.0),
        DVec3::new(16.0, 0.0, 10.0),
        DVec3::Y,
        1.0,
    );
    renderer.request_depth_readback();
    frame(&mut renderer, &gpu, &target, &camera, &Lighting::default());
    let after = renderer.memory();
    assert_eq!(after.total, sum(&after));
    // The TAA history: two Rgba16Float textures of the output.
    assert_eq!(after.history, 2 * 200 * 100 * 8);
    // The pyramid on path A (100 x 50 and its levels).
    if renderer.draw_mode() == DrawMode::A {
        assert!(after.hiz > 100 * 50 * 4 + 1024 * 4, "{}", after.hiz);
    }
    assert!(
        after.targets >= 200 * 100 * (4 + 4 + 4 + 4 + 2 + 8),
        "{}",
        after.targets
    );
    assert_eq!(
        after.ground_maps,
        6 * 16 * 16 * 4 + 4,
        "face maps and the empty relief"
    );
    // A pending depth read-back counts as staging until it is taken.
    assert!(after.staging >= 256 * 100);
    renderer.take_depth(&gpu).unwrap();
    assert!(renderer.memory().staging < after.staging);
    log::info!("{test}: {after:?}");
}

#[test]
fn every_pipeline_is_created_at_start_up_and_hiz_frames_run_on_each_backend() {
    let test = "every_pipeline_is_created_at_start_up_and_hiz_frames_run_on_each_backend";
    init_logging();
    const { assert!(PIPELINE_COUNT < 64) };
    let mut backends = 0;
    for backend in [wgpu::Backends::VULKAN, wgpu::Backends::DX12] {
        if std::env::var_os(BACKEND_ENV).is_some() && backends > 0 {
            break;
        }
        let options = if std::env::var_os(BACKEND_ENV).is_some() {
            GpuOptions::default()
        } else {
            GpuOptions {
                backends: Some(backend),
                ..GpuOptions::default()
            }
        };
        let gpu = match GpuContext::new_blocking(&options, None) {
            Ok(gpu) => gpu,
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("{test}: {backend:?} skipped: {error}");
                continue;
            }
            Err(error) => panic!("{test}: {backend:?}: {error}"),
        };
        backends += 1;
        let mut renderer = grey(&gpu, true);
        assert_eq!(renderer.pipeline_count(), PIPELINE_COUNT);
        renderer.set_hiz(true);
        let grid = object(&mut renderer, 512);
        let id = insert(&mut renderer, grid, IVec3::ZERO, 0, &floor_mesh());
        renderer
            .scene_mut()
            .set_fade(id, Fade::ramp(FadeRole::Child, FadeRamp::Up, 0, 0, 250))
            .unwrap();
        renderer.scene_mut().flush_all_uploads(&gpu);
        let target = HeadlessTarget::new(&gpu, 48, 32, FORMAT).unwrap();
        let camera = Camera::look_at(
            DVec3::new(16.0, 10.0, 30.0),
            DVec3::new(16.0, 0.0, 10.0),
            DVec3::Y,
            1.0,
        );
        for mode in renderer.available_draw_modes().to_vec() {
            renderer.set_draw_mode(mode).unwrap();
            for view in DebugView::ALL {
                renderer.debug_view_mut().select(view).unwrap();
                renderer.set_clock_ms(100);
                let (_, stats) = frame(&mut renderer, &gpu, &target, &camera, &Lighting::default());
                assert_eq!(stats.hiz, mode == DrawMode::A && view != DebugView::Holes);
            }
        }
        log::info!(
            "{test}: {}: {PIPELINE_COUNT} pipelines in {:.1} ms",
            gpu.caps.adapter.backend,
            renderer.startup_ms()
        );
    }
}
