//! Tests of two-phase Hi-Z occlusion culling of draw path A (docs/STREAMING.md §6.6, gate A8)
//! against the real GPU, through the public API only: the pyramid equals a CPU min reference
//! at odd sizes, and images with Hi-Z on and off agree within the A8 tolerance on a scene with
//! a wall in front of most of its chunks, also while chunks come and go (swap-removes move the
//! items to other indices of the history).
//!
//! Every test skips with a log line when the machine has no GPU adapter or no draw path A
//! (contract §2.7). The images are written to `engine/target/render-tests/` for inspection.

#[path = "common/png.rs"]
mod png;

use std::path::PathBuf;
use std::sync::Once;

use cp_core::face::Face;
use cp_core::ids::MaterialId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_core::quad::PackedQuad;
use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
use cp_render::headless::{HeadlessTarget, RgbaImage};
use cp_render::material::{GpuMaterial, MaterialTable};
use cp_render::texture::{TextureArrayBuilder, TextureArrayKind};
use cp_render::voxel::{
    Camera, ChunkId, ChunkUpload, DrawMode, FrameInput, GridPose, LayerCounts, Lighting,
    ObjectDesc, ObjectId, PASS_CULL, PASS_CULL_LATE, PASS_GBUFFER, PASS_GBUFFER_LATE, PASS_HIZ,
    VoxelRenderer, VoxelRendererConfig, hiz_level_sizes, hiz_reference, storage_slot,
};
use cp_render::wgpu;

struct TestLogger;

static LOGGER: TestLogger = TestLogger;

impl log::Log for TestLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Error
            || (metadata.level() <= log::Level::Info
                && ["cp_render", "voxel_hiz"]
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

fn context_or_skip(test: &str) -> Option<GpuContext> {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        log::set_logger(&LOGGER).expect("no other logger is installed in this test binary");
        log::set_max_level(log::LevelFilter::Info);
    });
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

/// A renderer with four flat materials of different colours, without temporal anti-aliasing
/// (single frames compare pixel by pixel), on draw path A; `None` without path A.
fn renderer(gpu: &GpuContext) -> Option<VoxelRenderer> {
    renderer_with(gpu, false)
}

/// [`renderer`] with or without temporal anti-aliasing.
fn renderer_with(gpu: &GpuContext, temporal_aa: bool) -> Option<VoxelRenderer> {
    let mut builder =
        TextureArrayBuilder::new("hiz test", TextureArrayKind::Albedo, 1, 1).expect("1x1 layers");
    builder
        .push_layer(&[&[255, 255, 255, 255]])
        .expect("one layer");
    let albedo = builder.build(gpu).expect("the texture");
    let materials: Vec<GpuMaterial> = [
        [0.6, 0.55, 0.5],
        [0.3, 0.5, 0.25],
        [0.45, 0.45, 0.6],
        [0.7, 0.3, 0.2],
    ]
    .into_iter()
    .map(|average_color| GpuMaterial {
        average_color,
        roughness: 0.9,
        ..GpuMaterial::default()
    })
    .collect();
    let config = VoxelRendererConfig {
        target_format: FORMAT,
        pool_bytes: 64 << 20,
        max_draw_items: 8192,
        max_objects: 4,
        upload_budget_bytes: u64::MAX,
        anisotropy: 1,
        temporal_aa,
    };
    let table = MaterialTable::new(gpu, &materials).expect("the materials");
    let mut renderer = VoxelRenderer::new(gpu, &config, table, albedo).expect("the renderer");
    if renderer.set_draw_mode(DrawMode::A).is_err() {
        return None;
    }
    Some(renderer)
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

type Mesh = (Vec<PackedQuad>, [LayerCounts; 3]);

/// The mesh of the cells of a chunk where `solid(x, y, z)` holds (outside the chunk counts as
/// empty), one quad per exposed face, materials by height.
fn mesh(solid: impl Fn(i32, i32, i32) -> bool) -> Mesh {
    let mut ranges: Vec<Vec<PackedQuad>> = vec![Vec::new(); 12];
    for z in 0..32 {
        for y in 0..32 {
            for x in 0..32 {
                if !solid(x, y, z) {
                    continue;
                }
                for face in Face::ALL {
                    let n = face.normal();
                    let (nx, ny, nz) = (x + n.x, y + n.y, z + n.z);
                    let inside =
                        (0..32).contains(&nx) && (0..32).contains(&ny) && (0..32).contains(&nz);
                    if inside && solid(nx, ny, nz) {
                        continue;
                    }
                    let material = MaterialId((y / 8) as u16 % 4);
                    let quad = PackedQuad::new(
                        [x as u8, y as u8, z as u8],
                        1,
                        1,
                        face,
                        material,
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

/// The chunks of the wall scene: a wall of full chunks across the view at z in [-32, 0), and
/// behind it a field of hills, some of them rising above the wall's top; `(origin, mesh)`.
fn wall_scene_chunks() -> Vec<(IVec3, Mesh)> {
    let mut chunks = Vec::new();
    let wall = mesh(|_, _, _| true);
    for cy in 0..3 {
        for cx in -6..6 {
            chunks.push((IVec3::new(32 * cx, 32 * cy, -32), wall.clone()));
        }
    }
    let mut random = Random(0xA8);
    for cz in 2..12 {
        for cx in -6..6 {
            let peak = 8 + random.below(24) as i32;
            let tall = random.below(4) == 0;
            for cy in 0..if tall { 5 } else { 1 } {
                let base = cy * 32;
                let column = mesh(move |x, y, z| {
                    let d = ((x - 16).abs() + (z - 16).abs()) / 2;
                    let top = if tall { peak + 128 } else { peak };
                    base + y < top - d
                });
                if !column.0.is_empty() {
                    chunks.push((IVec3::new(32 * cx, 32 * cy, -32 * cz), column));
                }
            }
        }
    }
    chunks
}

fn insert(renderer: &mut VoxelRenderer, object: ObjectId, origin: IVec3, mesh: &Mesh) -> ChunkId {
    renderer
        .scene_mut()
        .insert_chunk(&ChunkUpload {
            quads: &mesh.0,
            layers: mesh.1,
            origin,
            level: 0,
            object,
        })
        .expect("insert a chunk")
}

fn object(renderer: &mut VoxelRenderer) -> ObjectId {
    renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::splat(-2048), IVec3::splat(2048)),
            pose: GridPose::IDENTITY,
        })
        .expect("add the object")
}

fn render(
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    target: &HeadlessTarget,
    camera: &Camera,
) -> cp_render::voxel::FrameStats {
    renderer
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
        .expect("render a frame")
}

#[test]
fn the_pyramid_equals_a_cpu_min_reference_at_odd_sizes() {
    let test = "the_pyramid_equals_a_cpu_min_reference_at_odd_sizes";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let Some(mut renderer) = renderer(&gpu) else {
        log::warn!("{test}: skipped: no draw path A");
        return;
    };
    renderer.set_hiz(true);
    let grid = object(&mut renderer);
    for (origin, mesh) in wall_scene_chunks() {
        insert(&mut renderer, grid, origin, &mesh);
    }
    renderer.scene_mut().flush_all_uploads(&gpu);
    assert!(renderer.read_hiz_pyramid(&gpu).unwrap().is_none());
    for (width, height) in [(1919, 1079), (333, 77), (1, 1)] {
        let target = HeadlessTarget::new(&gpu, width, height, FORMAT).unwrap();
        let camera = Camera::look_at(
            DVec3::new(-30.5, 70.25, 50.0),
            DVec3::new(20.0, 10.0, -250.0),
            DVec3::Y,
            1.1,
        );
        // The first frame of a size resets the history: everything in the frustum is drawn
        // early, so the pyramid of the early depth is the pyramid of the final depth.
        renderer.request_depth_readback();
        let stats = render(&mut renderer, &gpu, &target, &camera);
        assert!(stats.hiz);
        let depth = renderer.take_depth(&gpu).unwrap().expect("the depth");
        let levels = renderer
            .read_hiz_pyramid(&gpu)
            .unwrap()
            .expect("the pyramid");
        let reference = hiz_reference(width, height, &depth.depth);
        let sizes = hiz_level_sizes((width, height));
        assert_eq!(levels.len(), sizes.len());
        assert_eq!(levels.len(), reference.len());
        for (k, ((level, expected), &(w, h))) in
            levels.iter().zip(&reference).zip(&sizes).enumerate()
        {
            assert_eq!((level.width, level.height), (w, h), "level {k}");
            assert_eq!(&level.depth, expected, "{width}x{height} level {k}");
        }
        let covered = depth.depth.iter().filter(|&&d| d > 0.0).count();
        log::info!(
            "{test}: {width}x{height}: {} levels equal the CPU reference ({covered} covered \
             pixels)",
            levels.len()
        );
        if width > 1 {
            assert!(covered > (width * height / 4) as usize);
        }
    }
}

/// Pixels that differ between two images, and whether any 2 x 2 block differs completely.
fn differences(a: &RgbaImage, b: &RgbaImage) -> (usize, bool) {
    let differs = |x: u32, y: u32| a.pixel(x, y) != b.pixel(x, y);
    let mut count = 0;
    let mut block = false;
    for y in 0..a.height {
        for x in 0..a.width {
            if differs(x, y) {
                count += 1;
                if x + 1 < a.width && y + 1 < a.height {
                    block |= differs(x + 1, y) && differs(x, y + 1) && differs(x + 1, y + 1);
                }
            }
        }
    }
    (count, block)
}

#[test]
fn hiz_on_and_off_render_alike_while_chunks_come_and_go() {
    let test = "hiz_on_and_off_render_alike_while_chunks_come_and_go";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let (Some(mut with), Some(mut without)) = (renderer(&gpu), renderer(&gpu)) else {
        log::warn!("{test}: skipped: no draw path A");
        return;
    };
    with.set_hiz(true);
    let scene = wall_scene_chunks();
    let mut ids = Vec::new();
    for renderer in [&mut with, &mut without] {
        let grid = object(renderer);
        ids.push((
            grid,
            scene
                .iter()
                .map(|(origin, mesh)| insert(renderer, grid, *origin, mesh))
                .collect::<Vec<_>>(),
        ));
        renderer.scene_mut().flush_all_uploads(&gpu);
    }
    let (width, height) = (480, 270);
    let target = HeadlessTarget::new(&gpu, width, height, FORMAT).unwrap();
    let mut random = Random(77);
    let mut worst = 0.0_f64;
    let mut culled = 0;
    let mut late = 0;
    let mut removed: Vec<usize> = Vec::new();
    for frame in 0..60 {
        // Churn: remove and put back chunks; both renderers get the same operations, so their
        // item tables stay the same while indices move by swap-removes.
        if frame % 5 == 4 {
            for _ in 0..6 {
                let index = random.below(scene.len() as u64) as usize;
                if removed.contains(&index) {
                    continue;
                }
                removed.push(index);
                for (renderer, (_, chunks)) in [&mut with, &mut without].into_iter().zip(&ids) {
                    renderer.scene_mut().remove_chunk(chunks[index]).unwrap();
                }
            }
        }
        if frame % 7 == 6 {
            for index in removed.drain(..) {
                for (renderer, (grid, chunks)) in
                    [&mut with, &mut without].into_iter().zip(ids.iter_mut())
                {
                    let (origin, mesh) = &scene[index];
                    chunks[index] = insert(renderer, *grid, *origin, mesh);
                    renderer.scene_mut().flush_all_uploads(&gpu);
                }
            }
        }
        let t = f64::from(frame);
        let camera = Camera::look_at(
            DVec3::new(-60.0 + 2.0 * t, 45.0 + 0.8 * t, 70.0 - 0.5 * t),
            DVec3::new(-20.0 + 1.5 * t, 20.0, -300.0),
            DVec3::Y,
            1.0,
        );
        let stats = render(&mut with, &gpu, &target, &camera);
        assert!(stats.hiz);
        let on = target.capture_image(&gpu).unwrap();
        render(&mut without, &gpu, &target, &camera);
        let off = target.capture_image(&gpu).unwrap();
        let (count, block) = differences(&on, &off);
        let share = count as f64 / f64::from(width * height);
        worst = if share > worst { share } else { worst };
        if frame == 30 {
            save("hiz_on.png", &on);
            save("hiz_off.png", &off);
        }
        assert!(
            share <= 0.00005 && !block,
            "frame {frame}: {count} pixels differ ({:.4} %), a 2x2 block: {block}",
            100.0 * share
        );
        with.wait_for_gpu(&gpu).unwrap();
        let counts = with.latest_gpu_counts().unwrap();
        culled += counts.hiz_culled_items;
        late += counts.late_draws[0] + counts.late_draws[1];
    }
    with.wait_for_gpu(&gpu).unwrap();
    let timings = with.latest_timings().map(|timings| {
        [
            PASS_CULL,
            PASS_GBUFFER,
            PASS_HIZ,
            PASS_CULL_LATE,
            PASS_GBUFFER_LATE,
        ]
        .map(|pass| timings.pass(pass).map_or(0.0, |timing| timing.gpu_ms))
    });
    log::info!(
        "{test}: 60 frames at {width}x{height}: worst share of differing pixels {:.5} %, {culled} \
         items culled by Hi-Z, {late} late draws; GPU ms cull, gbuffer, hiz, cull_late, \
         gbuffer_late of the last frame (debug build, other jobs running): {timings:?}",
        100.0 * worst
    );
    assert!(culled > 1000, "the wall hides chunks: {culled}");
}

#[test]
fn a_taa_reset_the_caller_asks_for_resets_the_hiz_history() {
    let test = "a_taa_reset_the_caller_asks_for_resets_the_hiz_history";
    let Some(gpu) = context_or_skip(test) else {
        return;
    };
    let Some(mut renderer) = renderer_with(&gpu, true) else {
        log::warn!("{test}: skipped: no draw path A");
        return;
    };
    renderer.set_hiz(true);
    let grid = object(&mut renderer);
    for (origin, mesh) in wall_scene_chunks() {
        insert(&mut renderer, grid, origin, &mesh);
    }
    renderer.scene_mut().flush_all_uploads(&gpu);
    let target = HeadlessTarget::new(&gpu, 320, 180, FORMAT).unwrap();
    let camera = Camera::look_at(
        DVec3::new(-20.0, 50.0, 60.0),
        DVec3::new(0.0, 20.0, -300.0),
        DVec3::Y,
        1.0,
    );
    // Items the late phase skipped because the early phase drew them: 0 when the history was
    // reset (everything in the frustum counts as visible and is drawn early).
    let culled = |renderer: &mut VoxelRenderer| {
        render(renderer, &gpu, &target, &camera);
        renderer.wait_for_gpu(&gpu).unwrap();
        renderer
            .latest_gpu_counts()
            .expect("the counters of the frame")
            .hiz_culled_items
    };
    assert_eq!(
        culled(&mut renderer),
        0,
        "the first frame starts the history"
    );
    let steady = culled(&mut renderer);
    assert!(steady > 20, "the wall hides chunks: {steady}");
    // A TAA cut resets the Hi-Z history (docs/STREAMING.md §6.6), also one the caller asks
    // for with reset_temporal_history (§3.3).
    renderer.reset_temporal_history();
    let cut = renderer.is_taa_cut(&camera, target.size());
    assert_eq!(
        culled(&mut renderer),
        0,
        "the reset frame draws everything early"
    );
    assert!(cut, "the reset is a TAA cut");
    let again = culled(&mut renderer);
    assert!(again > 20, "the history builds up again: {again}");
    log::info!("{test}: {steady} items culled before the reset, {again} after it");
}
