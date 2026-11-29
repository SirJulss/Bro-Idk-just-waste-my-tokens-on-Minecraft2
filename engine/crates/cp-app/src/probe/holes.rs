//! `cpe probe holes` (docs/STREAMING.md §8.7, gate A1): cracks along a route.
//!
//! The route (default `flight`) is replayed deterministically after a deterministic settle at
//! its start ([`Driver::settle_deterministically`]), on
//! draw path A with Hi-Z off and the Holes view: every opaque and fluid item is drawn from both
//! sides, and a back face that wins the depth test is pure magenta, so every crack through which
//! the inside of the geometry shows is a magenta pixel. Every `--every` frames (30) the frame is
//! rendered without temporal anti-aliasing, read back and its depth too: magenta pixels and
//! background pixels the image border cannot reach through background pixels (sky seen through
//! a hole) are counted. The other frames only flush the scene's uploads within their budget.
//!
//! An enclosed background pixel is a hole unless its line of sight passed through cutout
//! (leaf) geometry (STREAMING.md §14 K3, [`crate::probe::enclosed_with_cutout`]): sky seen
//! through the gaps of a crown is reported apart as `enclosed_cutout_pixels`. Every other
//! enclosed pixel counts, also sky that opaque features enclose (far crowns of the coarse
//! levels, a notch of a skyline): the depth rule that let rays above the level-0 ground pass
//! is withdrawn.
//!
//! The test switch `--test-no-walls` shows every chunk without its wall quads: the steps at LOD
//! borders then open, and the probe must find them.

use std::path::{Path, PathBuf};

use cp_render::debug_view::DebugView;
use cp_render::headless::RgbaImage;
use cp_render::voxel::DrawMode;

use crate::bench::stream::{CubeSession, DiskCache, InvariantWatch, SessionOptions, header};
use crate::cli::ProbeArgs;
use crate::json::Json;
use crate::metrics::{CrackUnion, back_face_pixels, back_faces_through};
use crate::probe::{Driver, MAX_SETTLE_UPDATES, ProbeInfo, enclosed_with_cutout};
use crate::scene::cube::{ROUTE_HZ, RouteName, SunAt};
use crate::{Failure, write_file};

/// Frames between two checks by default.
pub const DEFAULT_EVERY: u32 = 30;

/// Hole pixels the report lists per frame (`hole_pixels`), the first in row order.
pub const LISTED_HOLE_PIXELS: usize = 8;

/// One checked frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HoleFrame {
    /// The route frame (`t = frame / 60 s`).
    pub frame: u32,
    /// Magenta (back-face) pixels.
    pub magenta: usize,
    /// Of those, the ones whose depth lies more than [`THROUGH_RATIO`] behind their nearest
    /// non-magenta neighbour: the view goes through a surface (a diagnosis for the lead; the
    /// gate counts every magenta pixel).
    pub through: usize,
    /// Background pixels enclosed by geometry whose line of sight did not pass through cutout
    /// geometry: holes.
    pub enclosed: usize,
    /// Background pixels enclosed by geometry whose line of sight passed through cutout
    /// (leaf) geometry: sky through the gaps of crowns, reported, not a crack (§14 K3).
    pub cutout: usize,
    /// The first [`LISTED_HOLE_PIXELS`] holes as `(x, y)`, for a look at the frame.
    pub hole_pixels: Vec<(u32, u32)>,
}

/// A magenta pixel more than this much (relative view distance) behind its nearest
/// non-magenta neighbour looks through a surface.
pub const THROUGH_RATIO: f64 = 0.05;

/// The totals over the checked frames.
#[must_use]
pub fn totals(frames: &[HoleFrame]) -> Json {
    let worst = frames.iter().max_by_key(|frame| {
        (
            frame.magenta + frame.enclosed,
            std::cmp::Reverse(frame.frame),
        )
    });
    Json::object()
        .with("frames_checked", frames.len())
        .with(
            "magenta_pixels",
            frames.iter().map(|frame| frame.magenta).sum::<usize>(),
        )
        .with(
            "magenta_through_pixels",
            frames.iter().map(|frame| frame.through).sum::<usize>(),
        )
        .with(
            "frames_with_magenta",
            frames.iter().filter(|frame| frame.magenta > 0).count(),
        )
        .with(
            "enclosed_background_pixels",
            frames.iter().map(|frame| frame.enclosed).sum::<usize>(),
        )
        .with(
            "enclosed_cutout_pixels",
            frames.iter().map(|frame| frame.cutout).sum::<usize>(),
        )
        .with(
            "frames_with_enclosed_background",
            frames.iter().filter(|frame| frame.enclosed > 0).count(),
        )
        .with(
            "worst",
            worst
                .filter(|frame| frame.magenta + frame.enclosed > 0)
                .map(|frame| {
                    Json::object()
                        .with("frame", frame.frame)
                        .with("t", f64::from(frame.frame) / ROUTE_HZ)
                        .with("magenta_pixels", frame.magenta)
                        .with("enclosed_background_pixels", frame.enclosed)
                }),
        )
}

/// The dither thresholds a check frame is rendered with: all sixteen while a family fades
/// (each image shows every family as its parent or as its children, see
/// `VoxelRenderer::set_uniform_dither`), one otherwise (no item compares a threshold then).
#[must_use]
pub fn check_thresholds(fading: bool) -> std::ops::Range<u8> {
    0..if fading { 16 } else { 1 }
}

/// Renders the stream's current frame of `camera` (route time `t`, route frame `n`) once per
/// dither threshold of [`check_thresholds`] and counts the pixels that are magenta or holes in
/// at least one of the images. Returns the image with the most.
fn check_frame(
    session: &mut CubeSession,
    camera: &crate::scene::cube::CubeCamera,
    t: f64,
    n: u32,
) -> Result<(HoleFrame, RgbaImage), Failure> {
    let report = session.world.last_report();
    let fading = report.open_families + report.preparing_families > 0;
    let mut union = CrackUnion::default();
    let mut through_max = 0;
    let mut worst: Option<(usize, RgbaImage)> = None;
    let mut outcome = Ok(());
    for threshold in check_thresholds(fading) {
        session.renderer.set_uniform_dither(Some(threshold));
        let checked = render_check(session, camera, t).and_then(|(image, depth)| {
            let split = enclosed_with_cutout(session, camera, SunAt::Clock(t), &depth)?;
            Ok((image, depth, split))
        });
        match checked {
            Ok((image, depth, split)) => {
                let (through, magenta) = back_faces_through(
                    &image.pixels,
                    &depth.depth,
                    depth.width,
                    depth.height,
                    THROUGH_RATIO,
                );
                debug_assert_eq!(magenta, back_face_pixels(&image.pixels));
                through_max = through_max.max(through);
                let (magenta, holes, _) =
                    union.add_classified(Some(&image.pixels), &split.enclosed, &split.cutout);
                let score = magenta + holes;
                if worst.as_ref().is_none_or(|(best, _)| score > *best) {
                    worst = Some((score, image));
                }
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    session.renderer.set_uniform_dither(None);
    outcome?;
    let width = session.size().0.max(1);
    let frame = HoleFrame {
        frame: n,
        magenta: union.magenta(),
        through: through_max,
        enclosed: union.enclosed(),
        cutout: union.cutout(),
        hole_pixels: union
            .enclosed_pixels()
            .take(LISTED_HOLE_PIXELS)
            .map(|index| (index as u32 % width, index as u32 / width))
            .collect(),
    };
    let (_, image) = worst.ok_or_else(|| Failure::new("no check image was rendered"))?;
    Ok((frame, image))
}

/// One image of [`check_frame`] with its depth.
fn render_check(
    session: &mut CubeSession,
    camera: &crate::scene::cube::CubeCamera,
    t: f64,
) -> Result<(RgbaImage, cp_render::voxel::DepthImage), Failure> {
    session.renderer.request_depth_readback();
    session.render(camera, SunAt::Clock(t))?;
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    let image = session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))?;
    let depth = session
        .renderer
        .take_depth(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the depth back: {error}")))?
        .ok_or_else(|| Failure::new("the renderer read no depth back"))?;
    Ok((image, depth))
}

/// Where the worst checked frame of a report written to `out` goes: `<stem>-worst.png` next
/// to it.
#[must_use]
pub fn worst_image_path(out: &Path) -> PathBuf {
    let stem = out.file_stem().map_or_else(
        || "holes".into(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    out.with_file_name(format!("{stem}-worst.png"))
}

/// The report entry of a checked frame with something to show.
fn frame_json(frame: &HoleFrame) -> Json {
    Json::object()
        .with("frame", frame.frame)
        .with("t", f64::from(frame.frame) / ROUTE_HZ)
        .with("magenta_pixels", frame.magenta)
        .with("magenta_through_pixels", frame.through)
        .with("enclosed_background_pixels", frame.enclosed)
        .with("enclosed_cutout_pixels", frame.cutout)
        .with(
            "hole_pixels",
            frame
                .hole_pixels
                .iter()
                .map(|&(x, y)| Json::Array(vec![Json::from(x), Json::from(y)]))
                .collect::<Vec<_>>(),
        )
}

/// Runs the holes probe of `args`; the worst frame is written next to `out` (see
/// [`worst_image_path`]) when `out` is given.
///
/// # Errors
/// A [`Failure`] without draw path A, and for GPU or world problems.
pub fn run(args: &ProbeArgs) -> Result<ProbeInfo, Failure> {
    let name = args.route.unwrap_or(RouteName::Flight);
    let every = args.every.unwrap_or(DEFAULT_EVERY).max(1);
    let mut session = CubeSession::open(&SessionOptions {
        width: args.width,
        height: args.height,
        path: None,
        hiz: Some(false),
        temporal_aa: false,
        generator: args.generator,
        disk: DiskCache::Off,
        view: DebugView::Holes,
    })?;
    if !session
        .renderer
        .available_draw_modes()
        .contains(&DrawMode::A)
    {
        return Err(Failure::new(
            "the holes probe needs draw path A (the Holes view), which this device lacks",
        ));
    }
    session
        .renderer
        .set_draw_mode(DrawMode::A)
        .map_err(|error| Failure::new(error.to_string()))?;
    let route = session.world.route(name);
    let frames = args
        .frames
        .map_or(route.frames(), |n| n.min(route.frames()));
    let size = session.size();
    let mut driver = Driver::new(&session.world);
    driver.no_walls = args.no_walls;
    let mut watch = InvariantWatch::new(&session.world);
    let started = std::time::Instant::now();
    let settle_started = std::time::Instant::now();
    let settled = driver.settle_deterministically_with(
        &mut session.world,
        &mut session.renderer,
        &session.gpu,
        &route.camera(0.0),
        size,
        MAX_SETTLE_UPDATES,
        |world, frame| watch.observe(world, frame, None),
    );
    let settle_seconds = settle_started.elapsed().as_secs_f64();
    let mut checked = Vec::new();
    let mut worst_image: Option<(usize, RgbaImage)> = None;
    let mut outcome = Ok(());
    for n in 0..frames {
        let t = f64::from(n) / ROUTE_HZ;
        let camera = route.camera(t);
        let report = driver.frame(&mut session.world, &mut session.renderer, &camera, size);
        watch.observe(&session.world, report.frame, Some(n));
        if !n.is_multiple_of(every) {
            session.renderer.scene_mut().flush_uploads(&session.gpu);
            continue;
        }
        match check_frame(&mut session, &camera, t, n) {
            Ok((frame, image)) => {
                let score = frame.magenta + frame.enclosed;
                if score > 0 && worst_image.as_ref().is_none_or(|(best, _)| score > *best) {
                    worst_image = Some((score, image));
                }
                checked.push(frame);
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    let stats = *session.world.streamer().stats();
    driver.shutdown(&mut session.world, &mut session.renderer);
    let method = "deterministic replay after a deterministic settle at the route's start; draw \
                  path A, Hi-Z off, no temporal anti-aliasing, the Holes view (opaque and fluid \
                  items from both sides, a back face that wins the depth test pure magenta); \
                  every n-th frame read back: magenta pixels (r > 240, g < 15, b > 240) and \
                  background pixels not connected to the image border through background pixels \
                  (4-neighbourhood). While a family fades the frame is rendered once per dither \
                  threshold, all pixels using that threshold (each family then shows as its \
                  parent or as its children, with the frame's wall masks), and a pixel counts \
                  once when it is a crack pixel in at least one of the sixteen images. An \
                  enclosed background pixel is a hole unless its line of sight passed through \
                  cutout (leaf) geometry (STREAMING.md 14 K3): the same frame and threshold \
                  rendered in the Overdraw view, which counts every front face without the \
                  alpha test, covers it; those are enclosed_cutout_pixels. No other enclosed \
                  pixel is excused";
    let report = header(&session, "probe-holes", Some(name), method)
        .with("probe", "holes")
        .with("test_no_walls", args.no_walls)
        .with("every", every)
        .with("frames", frames)
        .with(
            "settle",
            Json::object()
                .with("deterministic_updates", settled.updates)
                .with("settled", settled.settled)
                .with("seconds", settle_seconds),
        )
        .with("totals", totals(&checked))
        .with(
            "checked",
            checked
                .iter()
                .filter(|frame| frame.magenta + frame.enclosed + frame.cutout > 0)
                .map(frame_json)
                .collect::<Vec<_>>(),
        )
        .with(
            "stream",
            Json::object()
                .with("invariant_failures", stats.invariant_failures)
                .with("first_error", watch.first_error())
                .with("completed", stats.completed),
        )
        .with("wall_seconds", started.elapsed().as_secs_f64());
    session.close()?;
    outcome?;
    // The worst frame, for a look at what the probe found.
    if let (Some(out), Some((_, image))) = (&args.out, &worst_image) {
        let png =
            crate::image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
                .map_err(|reason| {
                    Failure::new(format!("cannot encode the worst frame: {reason}"))
                })?;
        write_file(&worst_image_path(out), &png)?;
    }
    let magenta: usize = checked.iter().map(|frame| frame.magenta).sum();
    let through: usize = checked.iter().map(|frame| frame.through).sum();
    let enclosed: usize = checked.iter().map(|frame| frame.enclosed).sum();
    let cutout: usize = checked.iter().map(|frame| frame.cutout).sum();
    let worst = checked
        .iter()
        .max_by_key(|frame| frame.magenta + frame.enclosed)
        .filter(|frame| frame.magenta + frame.enclosed > 0);
    let line = format!(
        "holes on `{name}`{}: {} of {frames} frames checked, {magenta} magenta pixels \
         ({through} through a surface), {enclosed} enclosed background pixels ({cutout} more \
         through cutout geometry, not counted){}",
        if args.no_walls {
            " (test switch: no walls)"
        } else {
            ""
        },
        checked.len(),
        worst.map_or_else(String::new, |frame| format!(
            "; worst frame {} (t = {:.2} s): {} magenta, {} enclosed",
            frame.frame,
            f64::from(frame.frame) / ROUTE_HZ,
            frame.magenta,
            frame.enclosed
        ))
    );
    Ok(ProbeInfo {
        report,
        lines: vec![line],
        path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(frame: u32, magenta: usize, enclosed: usize, cutout: usize) -> HoleFrame {
        HoleFrame {
            frame,
            magenta,
            through: magenta.min(1),
            enclosed,
            cutout,
            hole_pixels: Vec::new(),
        }
    }

    #[test]
    fn totals_name_the_worst_frame() {
        let frames = [frame(0, 0, 0, 0), frame(30, 4, 1, 7), frame(60, 0, 5, 0)];
        let json = totals(&frames);
        assert_eq!(json.at("frames_checked").and_then(Json::as_i64), Some(3));
        assert_eq!(json.at("magenta_pixels").and_then(Json::as_i64), Some(4));
        assert_eq!(
            json.at("frames_with_magenta").and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            json.at("enclosed_background_pixels").and_then(Json::as_i64),
            Some(6)
        );
        // Sky through leaves is reported apart and does not make a frame the worst.
        assert_eq!(
            json.at("enclosed_cutout_pixels").and_then(Json::as_i64),
            Some(7)
        );
        // A tie goes to the earlier frame.
        assert_eq!(json.at("worst.frame").and_then(Json::as_i64), Some(30));
        let clean = totals(&frames[..1]);
        assert_eq!(clean.at("worst"), Some(&Json::Null));
        assert_eq!(clean.at("magenta_pixels").and_then(Json::as_i64), Some(0));
        let only_leaves = totals(&[frame(90, 0, 0, 12)]);
        assert_eq!(only_leaves.at("worst"), Some(&Json::Null));
        let entry = frame_json(&HoleFrame {
            hole_pixels: vec![(3, 4)],
            ..frame(120, 0, 1, 0)
        });
        assert_eq!(entry.at("hole_pixels.0.1").and_then(Json::as_i64), Some(4));
        assert_eq!(entry.at("t").and_then(Json::as_f64), Some(2.0));
    }
}
