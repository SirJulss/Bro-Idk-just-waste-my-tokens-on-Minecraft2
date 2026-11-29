//! Gate A13's precision comparison (docs/STREAMING.md §9 A13, §6.7): a cube shot at lattice
//! offset 21,845 against an identical copy at the origin.
//!
//! **The shot.** Heimat's `+X/+Y/+Z` corner lies at lattice coordinate `o + R = 21,845` on
//! every axis (`o` the lattice offset 1,365, `R` the half edge 20,480 m), where an `f32` holds
//! positions in steps of 1.95 mm. The camera stands [`SHOT_HEIGHT_M`] above the `+Z` face,
//! [`CORNER_INSET_M`] from both edges at that corner, and looks straight down with a fixed sun,
//! so that every pixel shows the face's ground (cells, texels, ground cover and grass fringe of
//! level 0) within a few tens of metres and nothing is a silhouette whose far side could reach
//! coarse levels. The stream settles there (Settle mode), and [`SHOT_FRAMES`] frames of
//! temporal anti-aliasing are rendered without stream updates, the clock held: the streamed
//! shot.
//!
//! **The copies.** Every chunk the streamer holds and shows whose box comes within the
//! farthest visible point of the streamed shot (from its depth read-back, plus [`COPY_SLACK`]
//! and [`COPY_MARGIN_M`]) is meshed again from the same snapshot (cp-stream's single-chunk
//! path: padded fill, the mesher with the streamer's tables, the upload ranges of §5.3) and
//! inserted with the display (walls, fade) and up mode the streamed chunk has into a fresh
//! session as one render object, rendered with the same camera, sun, clock and frame count:
//! at its own lattice offset (`C`, the shot at 21,845) and moved by `−S` on every axis (`B`,
//! lattice centre `o − S`, pose translation `−(o − S)`, so that the body frame and the camera
//! stay where they are). `S` is the multiple of the largest copied chunk extent nearest to
//! 21,845 (chunk origins must stay multiples of their extent): the corner lies within half an
//! extent of the lattice origin. The gate reads `B = C`, byte for byte.
//!
//! **Why not the streamed image itself.** A copy cannot repeat the stream's draw order: the
//! scene keeps its items in the order uploads completed and removals swapped them, and the
//! culling pass emits draws in item order. Quads meet with an overlap of a fraction of a pixel
//! (`EDGE_OVERLAP_PX`), where two coplanar quads tie in depth and the first drawn wins, and
//! the two shade a pixel from different cells. So the streamed shot and `C` are reported
//! (`stream_vs_shot_at_offset`) together with `C` against itself inserted in reverse order
//! (`draw_order_sensitivity`): the ties alone. Chunks farther than every visible point produce
//! no visible fragment (depth test; the lighting pass reads only the frame's G-buffer).

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DQuat, DVec3, IAabb, IVec3};
use cp_mesh::{ChunkMesh, MeshInput, MeshTables, Mesher};
use cp_render::debug_view::DebugView;
use cp_render::headless::RgbaImage;
use cp_render::voxel::{GridPose, ObjectDesc, PreparedChunk};
use cp_stream::{Display, FadeCmd, RootSet};
use cp_voxel::PADDED_VOLUME;

use crate::Failure;
use crate::bench::REPORT_SCHEMA;
use crate::bench::stream::{CubeSession, DiskCache, SessionOptions};
use crate::json::Json;
use crate::metrics::{ImageDiff, image_difference};
use crate::probe::unproject;
use crate::scene::cube::{CubeCamera, ROUTE_FOV_Y, SunAt};
use crate::scene::generators::CubeGenerator;
use crate::scene::stream_glue::{chunk_display, up_mode, upload_ranges};

/// Height of the camera above the ground of the `+Z` face (m).
pub const SHOT_HEIGHT_M: f64 = 12.0;
/// Distance of the camera from both edges of the `+X/+Y/+Z` corner on the `+Z` face (m).
pub const CORNER_INSET_M: f64 = 40.0;
/// Frames of temporal anti-aliasing of the shot (STREAMING.md §8.6).
pub const SHOT_FRAMES: usize = 32;
/// Relative slack on the farthest visible distance for the copied chunks.
pub const COPY_SLACK: f64 = 0.1;
/// Absolute slack on the farthest visible distance for the copied chunks (m).
pub const COPY_MARGIN_M: f64 = 8.0;

/// The camera of the shot (see the module documentation) and its sun.
#[must_use]
pub fn shot_camera(session: &CubeSession) -> (CubeCamera, SunAt) {
    let terrain = session.world.terrain();
    let face = Face::PosZ;
    let edge = terrain.half_edge - CORNER_INSET_M;
    let (a, b) = (terrain.column_centre(edge), terrain.column_centre(edge));
    let eye = terrain.chart_point(face, a, b, terrain.ground_top(face, a, b) + SHOT_HEIGHT_M);
    let up = session.world.up_at(eye);
    // The image's up points towards the corner.
    let towards = (face.u_dir().as_dvec3() + face.v_dir().as_dvec3()).normalize();
    let camera = CubeCamera::look(eye, -up, towards, DVec3::ZERO, ROUTE_FOV_Y);
    let sun = (up * 0.8 + towards * 0.45 + face.u_dir().as_dvec3() * 0.4).normalize();
    (camera, SunAt::Direction(sun))
}

/// The options of the three sessions: temporal anti-aliasing (a cube shot, §8.6), Hi-Z off,
/// no disk cache, the device's draw path.
fn options(width: u32, height: u32, generator: Option<CubeGenerator>) -> SessionOptions {
    SessionOptions {
        width,
        height,
        path: None,
        hiz: Some(false),
        temporal_aa: true,
        generator,
        disk: DiskCache::Off,
        view: DebugView::Off,
    }
}

/// Renders `frames` frames of `camera` without stream updates and reads the last one back;
/// with `depth`, its depth too.
fn shoot(
    session: &mut CubeSession,
    camera: &CubeCamera,
    sun: SunAt,
    frames: usize,
    depth: bool,
) -> Result<(RgbaImage, Option<cp_render::voxel::DepthImage>), Failure> {
    for frame in 0..frames {
        if depth && frame + 1 == frames {
            session.renderer.request_depth_readback();
        }
        session.render(camera, sun)?;
        session
            .renderer
            .wait_for_gpu(&session.gpu)
            .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    }
    let image = session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the shot back: {error}")))?;
    let depth = if depth {
        session
            .renderer
            .take_depth(&session.gpu)
            .map_err(|error| Failure::new(format!("cannot read the depth back: {error}")))?
    } else {
        None
    };
    Ok((image, depth))
}

/// The farthest distance (m) from the eye of a pixel with geometry in `depth`; 0 without one.
fn farthest(camera: &CubeCamera, depth: &cp_render::voxel::DepthImage) -> f64 {
    let render = camera.render_camera();
    let size = (depth.width, depth.height);
    let mut far = 0.0_f64;
    for y in 0..depth.height {
        for x in 0..depth.width {
            let d = depth.at(x, y);
            if d > 0.0 {
                let point = unproject(&render, size, x, y, d);
                far = far.max(point.distance(render.position));
            }
        }
    }
    far
}

/// A chunk of the copy: its key, what it shows and its mesh as the stream uploads it.
#[derive(Clone)]
struct Copied {
    key: LodKey,
    display: Display,
    quads: Vec<cp_core::quad::PackedQuad>,
    layers: [cp_render::voxel::LayerCounts; 3],
}

/// Meshes the chunks of `keys` again from `session`'s snapshot along cp-stream's single-chunk
/// path; returns them and how many differ from the streamed chunk in their regular quads.
fn remesh(
    session: &CubeSession,
    chunks: &[cp_stream::DrawnChunk],
) -> Result<(Vec<Copied>, usize), Failure> {
    let snapshot = session.world.snapshot();
    let tables = session.world.streamer().tables();
    let never = || false;
    let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice();
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    let mut out = Vec::with_capacity(chunks.len());
    let mut differing = 0;
    for chunk in chunks {
        let padded = snapshot
            .try_sample_padded_with(chunk.key, &never, cells)
            .map_err(|_| Failure::new("the padded fill of a copied chunk was cancelled"))?;
        let input = MeshInput {
            cells: padded.cells(),
            authored: padded.authored(),
            level: chunk.key.level,
            tables: MeshTables {
                flags: &tables.flags,
                render: &tables.render,
                cull_group: &tables.cull_group,
            },
        };
        mesher
            .mesh_into(&input, &mut mesh)
            .map_err(|error| Failure::new(format!("meshing {:?}: {error}", chunk.key)))?;
        let (quads, layers) = upload_ranges(&mesh);
        let regular: u32 = layers
            .iter()
            .map(|counts| counts.regular.iter().sum::<u32>())
            .sum();
        differing += usize::from(regular != chunk.regular_quads);
        out.push(Copied {
            key: chunk.key,
            display: chunk.display,
            quads,
            layers,
        });
        let (_, back, _) = padded.into_parts();
        cells = back;
    }
    Ok((out, differing))
}

/// Inserts `chunks` into `session`'s scene as one render object whose lattice is moved by
/// `−shift` on every axis (see the module documentation) and uploads them.
fn insert_copy(session: &mut CubeSession, chunks: &[Copied], shift: i32) -> Result<(), Failure> {
    let o = session.world.cube().grid_offset;
    let roots = RootSet::body(session.world.cube().root_level()).aabb_voxels();
    let moved = IVec3::splat(shift);
    let scene = session.renderer.scene_mut();
    let object = scene
        .add_object(ObjectDesc {
            bounds: IAabb::new(roots.min - moved, roots.max - moved),
            pose: GridPose {
                rotation: DQuat::IDENTITY,
                translation: DVec3::splat(-f64::from(o - shift)),
            },
        })
        .map_err(|error| Failure::new(format!("the copy's render object: {error}")))?;
    scene
        .set_object_lattice_centre(object, o - shift)
        .map_err(|error| Failure::new(format!("the copy's render object: {error}")))?;
    for chunk in chunks {
        let prepared = PreparedChunk::from_vec(
            chunk.quads.clone(),
            chunk.layers,
            chunk.key.origin_voxel() - moved,
            chunk.key.level,
            object,
        )
        .map_err(|error| Failure::new(format!("copying {:?}: {error}", chunk.key)))?;
        let id = scene.insert_prepared(prepared).map_err(|refused| {
            Failure::new(format!("copying {:?}: {}", chunk.key, refused.error))
        })?;
        scene
            .set_display(id, chunk_display(chunk.display))
            .and_then(|()| scene.set_up_mode(id, up_mode(chunk.key, o)))
            .map_err(|error| Failure::new(format!("copying {:?}: {error}", chunk.key)))?;
    }
    scene.flush_all_uploads(&session.gpu);
    Ok(())
}

/// Renders the copy of `chunks` moved by `shift` in a fresh session (see the module
/// documentation) with `clock_ms` on the renderer's clock.
#[allow(clippy::too_many_arguments)] // the shot's inputs, as `run` has them
fn render_copy(
    width: u32,
    height: u32,
    generator: Option<CubeGenerator>,
    chunks: &[Copied],
    shift: i32,
    camera: &CubeCamera,
    sun: SunAt,
    clock_ms: u32,
) -> Result<RgbaImage, Failure> {
    let mut session = CubeSession::open(&options(width, height, generator))?;
    let shot = insert_copy(&mut session, chunks, shift).and_then(|()| {
        session.renderer.set_clock_ms(clock_ms);
        session
            .world
            .apply_view_settings(&mut session.renderer, camera);
        shoot(&mut session, camera, sun, SHOT_FRAMES, false)
    });
    session.close()?;
    Ok(shot?.0)
}

fn diff_json(diff: &ImageDiff) -> Json {
    Json::object()
        .with("pixels", diff.pixels)
        .with("share", diff.share())
        .with("blocks", diff.blocks)
        .with("max_channel", diff.max_channel)
}

/// The shot and its copies (see the module documentation).
///
/// # Errors
/// A [`Failure`] when a session cannot be opened, the shot does not settle, a chunk cannot be
/// meshed or copied, or a frame cannot be rendered or read back.
pub fn run(width: u32, height: u32, generator: Option<CubeGenerator>) -> Result<Json, Failure> {
    let mut a = CubeSession::open(&options(width, height, generator))?;
    let taken = (|| {
        let (camera, sun) = shot_camera(&a);
        let settled = a.settle(&camera)?;
        let clock_ms = a.world.clock_ms();
        let (image, depth) = shoot(&mut a, &camera, sun, SHOT_FRAMES, true)?;
        let depth = depth.ok_or_else(|| Failure::new("the renderer read no depth back"))?;
        let far = farthest(&camera, &depth);
        let reach = far * (1.0 + COPY_SLACK) + COPY_MARGIN_M;
        let o = a.world.cube().grid_offset;
        let shown: Vec<cp_stream::DrawnChunk> = a
            .world
            .streamer()
            .drawn(a.world.grid())
            .into_iter()
            .filter(|chunk| chunk.resident && chunk.display.fade != FadeCmd::Hidden)
            .filter(|chunk| {
                let aabb = crate::probe::pop::body_box(chunk.key, o);
                let nearest = camera.position.clamp(aabb.min, aabb.max);
                nearest.distance(camera.position) <= reach
            })
            .collect();
        let (copied, differing) = remesh(&a, &shown)?;
        Ok::<_, Failure>((
            camera, sun, settled, clock_ms, image, far, copied, differing,
        ))
    })();
    let half_edge = a.world.cube().half_edge();
    let o = a.world.cube().grid_offset;
    a.close()?;
    let (camera, sun, settled, clock_ms, shot, far, copied, differing) = taken?;
    let level_max = copied
        .iter()
        .map(|chunk| chunk.key.level)
        .max()
        .unwrap_or(0);
    let extent = 32_i64 << level_max;
    let corner = i64::from(o) + half_edge.round() as i64;
    let shift = ((corner as f64 / extent as f64).round() as i64 * extent) as i32;
    let render = |chunks: &[Copied], by: i32| {
        render_copy(width, height, generator, chunks, by, &camera, sun, clock_ms)
    };
    let at_offset = render(&copied, 0)?;
    let at_origin = render(&copied, shift)?;
    let reversed: Vec<Copied> = copied.iter().rev().cloned().collect();
    let at_offset_reversed = render(&reversed, 0)?;
    // Developer aid: CP_LATTICE_DUMP=<dir> writes the images as PNG.
    if let Some(dir) = std::env::var_os("CP_LATTICE_DUMP") {
        let dir = std::path::PathBuf::from(dir);
        for (name, image) in [
            ("stream", &shot),
            ("offset", &at_offset),
            ("origin", &at_origin),
            ("offset-reversed", &at_offset_reversed),
        ] {
            let written = crate::image::encode_rgba_with(
                image.width,
                image.height,
                &image.pixels,
                image.srgb,
            )
            .map_err(Failure::new)
            .and_then(|png| crate::write_file(&dir.join(format!("lattice-{name}.png")), &png));
            if let Err(error) = written {
                log::warn!("lattice: cannot dump the {name} image: {error}");
            }
        }
    }
    let compare =
        |x: &RgbaImage, y: &RgbaImage| image_difference(&x.pixels, &y.pixels, x.width, x.height);
    let same = |diff: &ImageDiff| diff.pixels == 0 && diff.total > 0;
    let gate = compare(&at_offset, &at_origin);
    let stream = compare(&shot, &at_offset);
    let stream_origin = compare(&shot, &at_origin);
    let order = compare(&at_offset, &at_offset_reversed);
    let lattice = |body: DVec3, by: i32| {
        let offset = f64::from(o - by);
        vec![
            Json::from(body.x + offset),
            Json::from(body.y + offset),
            Json::from(body.z + offset),
        ]
    };
    let mut levels = [0_u32; 11];
    for chunk in &copied {
        levels[usize::from(chunk.key.level).min(10)] += 1;
    }
    Ok(Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("mode", "lattice-copy")
        .with(
            "method",
            "the streamed cube shot (Settle, then 32 frames of temporal anti-aliasing without \
             stream updates) 12 m above the +Z face, 40 m from both edges of the +X/+Y/+Z \
             corner, looking straight down; every shown chunk within the farthest visible point \
             (plus 10 % and 8 m) meshed again from the snapshot and drawn in fresh sessions in \
             one insertion order: at its lattice offset (the shot at 21,845) and as an identical \
             copy whose lattice is moved by -shift on every axis (the corner near the origin; \
             lattice centre and pose moved with it; camera, sun, clock and frames the same); \
             identical means equal bytes in every pixel. The streamed shot against the copy at \
             its offset and the copy against itself inserted in reverse order are reported: \
             draw order decides depth ties of coplanar quads",
        )
        .with(
            "eye",
            vec![
                Json::from(camera.position.x),
                Json::from(camera.position.y),
                Json::from(camera.position.z),
            ],
        )
        .with("eye_lattice", lattice(camera.position, 0))
        .with("corner_lattice", corner)
        .with("shift", shift)
        .with("copy_eye_lattice", lattice(camera.position, shift))
        .with("copy_corner_lattice", corner - i64::from(shift))
        .with("settle_updates", settled.frames)
        .with("clock_ms", clock_ms)
        .with("farthest_visible_m", far)
        .with("chunks_copied", copied.len())
        .with(
            "chunks_by_level",
            levels.iter().map(|&n| Json::from(n)).collect::<Vec<_>>(),
        )
        .with("level_max", level_max)
        .with("remeshed_differing_regular_quads", differing)
        .with("identical", same(&gate))
        .with("shot_at_offset_vs_copy_at_origin", diff_json(&gate))
        .with("identical_to_stream", same(&stream))
        .with("stream_vs_shot_at_offset", diff_json(&stream))
        .with("stream_vs_copy_at_origin", diff_json(&stream_origin))
        .with("draw_order_sensitivity", diff_json(&order)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a GPU adapter: the corner shot of A13 at lattice offset 21,845 equals its copy at
    /// the origin at a small size (the acceptance takes it at 1920 x 1080).
    #[test]
    // The test prints what it measured.
    #[allow(clippy::print_stdout)]
    fn the_corner_shot_equals_its_copy_at_the_origin() {
        use cp_render::gpu::{GpuContext, GpuError, GpuOptions};
        match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(_) => {}
            Err(error @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                log::warn!("the_corner_shot_equals_its_copy_at_the_origin: skipped: {error}");
                return;
            }
            Err(error) => panic!("GPU context creation failed: {error}"),
        }
        let report = run(480, 270, None).expect("the shot and its copies render");
        let text = report.render();
        println!("A13 lattice copy at 480 x 270: {text}");
        assert_eq!(
            report.get("identical").and_then(Json::as_bool),
            Some(true),
            "{text}"
        );
        let corner = report.get("copy_corner_lattice").and_then(Json::as_i64);
        assert!(corner.is_some_and(|c| c.abs() <= 1024), "{text}");
        // The copy draws what the stream drew: at most draw-order ties differ.
        let differing = report
            .at("stream_vs_shot_at_offset.share")
            .and_then(Json::as_f64);
        assert!(differing.is_some_and(|share| share < 0.001), "{text}");
    }
}
