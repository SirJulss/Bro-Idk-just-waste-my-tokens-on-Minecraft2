//! `cpe probe fade` (docs/STREAMING.md §9 A9, "route frames"): the per-frame luminance step of
//! fading families after temporal anti-aliasing, as a share of each family's total change.
//!
//! **Four sessions in lockstep.** The route (default `flight`) is replayed deterministically by
//! four sessions that render every route frame with the same sub-pixel jitter. Two keep the
//! history of temporal anti-aliasing, so that it is that of the flight: `T` shows every family
//! as it fades, `R` shows the measured families in their start state (the parent of a split,
//! the children of a merge, [`Hold`]) from the first frame of their ramp until
//! [`TAIL_FRAMES`] frames after its end. Two start their history anew before every frame, so
//! that each image is that jittered frame alone: `P` shows the measured families in their
//! start state, `C` in their end state. The holds live in the probes' sink, not in the
//! streamer: all four streams stay one function of the frame index (I12), are told `T`'s
//! history cuts, and the probe checks them by comparing their frame reports every frame
//! (`replays_identical`); every session delays the removals of a held family to its release,
//! so that their scenes keep one draw order.
//!
//! **What a family changes.** The sessions differ only where a measured family shows:
//! everywhere else they render the same inputs and give the same bytes, camera motion
//! included (`T` and `R` are compared outside the measured regions: `stray_pixels`). Over the
//! family's screen region, with `Y'` the luma of the display-encoded output (Rec. 709 weights,
//! in 8-bit steps):
//! - `F_k = Y'(T_k) − Y'(R_k)` is what the fade has changed in frame `k` after temporal
//!   anti-aliasing, with the history of the flight, and `Σ F_k` that change of the region's
//!   luminance (steps times pixels): the dither pattern of a fade and the reprojection move
//!   pixels around and leave the sum alone;
//! - `G_k = Y'(C_k) − Y'(P_k)` is the family's whole change at the camera of frame `k`.
//!
//! **The luminance measure (the gate).** The family's total change is what the image shows of
//! it at the end of its window, `Σ F_end` (the mean of the last [`TOTAL_FRAMES`] frames, after
//! the ramp and a tail in which the history takes the end state in); `end = Σ F_end / Σ G_end`
//! is the share of the whole change it shows. The step of frame `k` is the change of `Σ F`
//! less the change the camera's motion brings to the shown change, `end · ΔΣḠ_k` (`Ḡ` the mean
//! of `Σ G` over the [`SMOOTH_FRAMES`] up to `k`, one cycle of the jitter), as a share of
//! `Σ F_end`. The family's value is the largest step over its ramp and the
//! [`JUDGED_AFTER_RAMP`] frames after it (the frame the family ends in, and the history taking
//! that in); later frames only give the total. A fade that pops shows its whole change in one
//! frame, one that dissolves spreads it over the ramp, and one that darkens or flickers on the
//! way takes steps larger than its change. Gate A9: at most [`STEP_LIMIT`] in [`SHARE_LIMIT`]
//! of at least [`MIN_FAMILIES`] measured families.
//!
//! **The projection measure (reported).** `p_k = (F_k · G_k) / (G_k · G_k)`, the share of the
//! whole change the image shows in frame `k` pixel by pixel, its steps as a share of its end
//! value over the same frames: it ignores what the fade changes outside the pattern of the
//! change (a darkening of the whole region), which the luminance measure sees.
//!
//! **Episodes.** Once a held family is released, `R`'s history keeps a trace of its start
//! state, and the histories never become equal again by themselves (a half-float history
//! stops converging a step short of the other). So the probe measures in episodes: after
//! [`WARM_UP_FRAMES`] frames of history, families are picked during [`PICK_WINDOW`] frames;
//! when each of them finished its window, all of them are released together and the histories
//! of `T` and `R` start anew in the same frame (`VoxelRenderer::reset_temporal_history`; the
//! streams are not told), which makes them equal again, and the next warm-up begins.
//!
//! **Families.** A family is picked in the frame its ramp starts (at its start level: 0 for a
//! split, 16 for a merge): its parent box in view and its screen rectangle (the parent box
//! projected over the next [`REGION_LOOKAHEAD`] route frames, which cover the rest of its
//! episode, widened by [`REGION_MARGIN_PX`]) at least [`MIN_REGION_PX`] in area, apart from
//! the other families of its episode, and `T` and `R` equal over it the frame before. The new
//! candidates of a frame are taken largest rectangle first, those of at most half the image
//! before the larger ones (one of those would keep every other family out of the episode), as
//! many as fit apart, at most [`MAX_ACTIVE`] in an episode and `--families` in all. A family
//! whose start and end state give the same bytes over its region in the first frame of its
//! ramp (hidden behind terrain or below ground, or alike at both levels: two thirds of the
//! flight's picks were such) changed nothing in `R` either; it is released at once, is not
//! counted as picked (`released_unseen`), and gives its region back to the later picks of the
//! episode. A picked family is not measured when
//! its ramp reverses, when a family above or below it fades during its window, when the
//! history is cut, when its window outgrows [`MAX_WINDOW`], or when the route ends first; nor
//! when the luminance it shows at the end is below [`resolution`] (a quarter of it would not
//! be four times the rounding noise of the sum), or shows less than [`MIN_FOLLOW`] of the whole
//! change (which then lies in details the anti-aliasing filters out, such as the sparkle of
//! the sun on waves). Those are reported apart.
//!
//! **Routes and passes.** `--route` replays one route once. Without it the probe replays the
//! four flying routes ([`DEFAULT_ROUTES`]), each in [`DEFAULT_PASSES`] passes whose first
//! warm-up is [`PASS_SHIFT_FRAMES`] longer each, so that their pick windows lie elsewhere on the
//! route; a later pass passes over the families an earlier one picked (`skipped_repeats`). The
//! gate counts the families of all of them pooled.
//!
//! For a look at the families, `CP_FADE_DUMP=<dir>` writes their regions in the four images of
//! every frame of their windows as PNG (`CP_FADE_DUMP_FAMILY=<start frame>`: one family only).

use std::collections::BTreeSet;

use cp_core::coords::LodKey;
use cp_core::math::{DAabb, DVec2, DVec3, DVec4};
use cp_render::debug_view::DebugView;
use cp_render::headless::RgbaImage;
use cp_render::voxel::Camera;
use cp_stream::{FamilyId, FamilyInfo, FamilyKind, FrameReport, StreamMode};

use crate::Failure;
use crate::bench::stream::{CubeSession, DiskCache, SessionOptions, header};
use crate::cli::ProbeArgs;
use crate::content_check::{Reader, pack_for};
use crate::json::Json;
use crate::probe::pop::body_box;
use crate::probe::{Driver, Hold, MAX_SETTLE_UPDATES, ProbeInfo, Shows, box_in_view};
use crate::scene::cube::{CubeCamera, ROUTE_HZ, RouteName, SunAt};
use crate::scene::generators::CubeGenerator;
use crate::settings::Settings;
use crate::stats::Summary;

/// Gate A9: the largest per-frame step of a family as a share of its total change.
pub const STEP_LIMIT: f64 = 0.25;
/// Gate A9: the share of the measured families that must keep [`STEP_LIMIT`].
pub const SHARE_LIMIT: f64 = 0.99;
/// Measured families the gate asks for (as A10 does: 99 % of 200 leaves two).
pub const MIN_FAMILIES: usize = 200;
/// Families picked at most by default (`--families`).
pub const DEFAULT_PICKS: u32 = 2_000;
/// Families measured at once (in one episode) at most. Every held family costs only its
/// region's sums per frame (the four sessions render every frame anyway), so the bound is the
/// screen space that keeps the regions apart.
pub const MAX_ACTIVE: usize = 12;
/// Frames of an episode in which families are picked.
pub const PICK_WINDOW: u32 = 24;
/// Frames of history before an episode's picks: after a reset the history of a pixel that
/// stands still blends at least `1 / (frames + 1)` of each frame, the floor of temporal
/// anti-aliasing from 32 frames on.
pub const WARM_UP_FRAMES: u32 = 64;
/// Frames of a family's window (ramp and tail) at most; a longer one is not measured.
pub const MAX_WINDOW: u32 = 64;
/// Frames measured after a family's ramp ended: the history of a moving pixel keeps at most
/// 0.92^32 = 7 % of the frame before the ramp ended.
pub const TAIL_FRAMES: u32 = 32;
/// Frames at the end of a family's window whose mean is its total change.
pub const TOTAL_FRAMES: usize = 4;
/// Route frames over which a picked family's box is projected for its region: the rest of the
/// pick window and the longest window after it, the time it stays held at most.
pub const REGION_LOOKAHEAD: u32 = PICK_WINDOW + MAX_WINDOW + 8;
/// Pixels added around a family's projected box: temporal anti-aliasing reads a pixel's
/// neighbourhood and reprojects its history, the lighting reads a neighbourhood of the depth.
pub const REGION_MARGIN_PX: f64 = 16.0;
/// Smallest region of a candidate (px²).
pub const MIN_REGION_PX: u64 = 64;
/// Smallest `|Σ F|` of a measured family at the end of its window (8-bit luma steps times
/// pixels): a quarter of it is 16 steps.
pub const MIN_TOTAL: f64 = 64.0;
/// A measured family's `|Σ F|` at the end of its window is at least this many times the
/// rounding noise of `Σ F` (half a step per footprint pixel under the square root), so that a
/// quarter of it is four times that noise.
pub const RESOLUTION_SIGMAS: f64 = 16.0;
/// Frames over which `Σ G` is averaged for the motion term of the luminance step: one cycle of
/// the sub-pixel jitter, whose aliasing changes the sum of a single frame.
pub const SMOOTH_FRAMES: usize = 16;
/// Frames after the ramp whose steps still count: the frame in which the family ends (the
/// survivors become static, the others leave) and the frames in which the history takes it
/// in. The rest of the tail gives the total change only; later steps come from the camera's
/// motion and from other transitions.
pub const JUDGED_AFTER_RAMP: usize = 8;
/// Rounding noise of one pixel of a difference of two images (8-bit steps): both round to
/// whole steps.
pub const NOISE_PER_PIXEL: f64 = 0.5;
/// A measured family's `p_end` is at least this: the history shows at least this share of
/// the family's change.
pub const MIN_FOLLOW: f64 = 0.25;
/// Ramps of at most this many frames count as fast fades (66 ms is four frames at 60 Hz).
pub const FAST_FRAMES: usize = 6;
/// Families of the report's worst list.
pub const LISTED_WORST: usize = 12;

/// The sessions, by index: `T`, `R`, `P`, `C` (see the module documentation).
const SESSIONS: usize = 4;
/// What each session shows of a measured family.
const SHOWS: [Shows; SESSIONS] = [Shows::Stream, Shows::Start, Shows::Start, Shows::End];
/// Whether each session keeps a history of temporal anti-aliasing. Every session renders
/// with it, so that every frame of all four has the same sub-pixel jitter (its phase is the
/// count of frames a renderer began); `P` and `C` start their history anew before each frame,
/// so that each of their images is that frame alone.
const HISTORY: [bool; SESSIONS] = [true, true, false, false];
/// Their names in messages and dumps.
const NAMES: [&str; SESSIONS] = ["t", "r", "p", "c"];

/// A screen rectangle in pixels, half-open: `x0..x1` × `y0..y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// First column.
    pub x0: u32,
    /// First row.
    pub y0: u32,
    /// One past the last column.
    pub x1: u32,
    /// One past the last row.
    pub y1: u32,
}

impl Rect {
    /// Columns.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.x1.saturating_sub(self.x0)
    }

    /// Rows.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.y1.saturating_sub(self.y0)
    }

    /// Pixels.
    #[must_use]
    pub fn area(&self) -> u64 {
        u64::from(self.width()) * u64::from(self.height())
    }

    /// True when the two share a pixel.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }

    /// True when pixel `(x, y)` lies inside.
    #[must_use]
    pub fn contains(&self, x: u32, y: u32) -> bool {
        (self.x0..self.x1).contains(&x) && (self.y0..self.y1).contains(&y)
    }

    /// The smallest rectangle holding both.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

/// The screen rectangle of the render-frame box `aabb` for `camera` on an output of `size`,
/// widened by `margin` px and clipped to the image; the whole image when a corner lies behind
/// the near plane; `None` when the box is not in view.
#[must_use]
pub fn screen_rect(camera: &Camera, size: (u32, u32), aabb: &DAabb, margin: f64) -> Option<Rect> {
    if !box_in_view(camera, size, aabb) {
        return None;
    }
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let whole = Rect {
        x0: 0,
        y0: 0,
        x1: size.0,
        y1: size.1,
    };
    let to_clip = camera.frame_to_clip(size.0 as f32 / size.1.max(1) as f32);
    let near = f64::from(cp_core::math::Z_NEAR);
    let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
    for corner in 0..8 {
        let point = DVec3::new(
            if corner & 1 == 0 {
                aabb.min.x
            } else {
                aabb.max.x
            },
            if corner & 2 == 0 {
                aabb.min.y
            } else {
                aabb.max.y
            },
            if corner & 4 == 0 {
                aabb.min.z
            } else {
                aabb.max.z
            },
        );
        let clip: DVec4 = to_clip * point.extend(1.0);
        if clip.w <= near {
            return Some(whole);
        }
        let px = (clip.x / clip.w + 1.0) * 0.5 * width;
        let py = (1.0 - clip.y / clip.w) * 0.5 * height;
        lo = lo.min(DVec2::new(px, py));
        hi = hi.max(DVec2::new(px, py));
    }
    let clamp = |value: f64, limit: f64| value.clamp(0.0, limit);
    let rect = Rect {
        x0: clamp((lo.x - margin).floor(), width) as u32,
        y0: clamp((lo.y - margin).floor(), height) as u32,
        x1: clamp((hi.x + margin).ceil(), width) as u32,
        y1: clamp((hi.y + margin).ceil(), height) as u32,
    };
    (rect.area() > 0).then_some(rect)
}

/// The screen rectangles of the box of `parent` for the render cameras
/// `cameras[from..=from + frames]` (one per route frame), united; `None` when it is in view in
/// none.
fn region_over(
    cameras: &[Camera],
    size: (u32, u32),
    parent: LodKey,
    offset: i32,
    from: usize,
    frames: u32,
) -> Option<Rect> {
    let aabb = body_box(parent, offset);
    let end = (from + frames as usize + 1).min(cameras.len());
    cameras
        .get(from..end)?
        .iter()
        .filter_map(|camera| screen_rect(camera, size, &aabb, REGION_MARGIN_PX))
        .reduce(|a, b| a.union(&b))
}

/// The luma of an sRGB-encoded RGBA8 pixel (Rec. 709 weights), in 8-bit steps (0..255).
#[must_use]
pub fn luma(pixel: &[u8]) -> f64 {
    0.2126 * f64::from(pixel[0]) + 0.7152 * f64::from(pixel[1]) + 0.0722 * f64::from(pixel[2])
}

/// The images of one route frame, by session ([`SESSIONS`]); `P` and `C` only while a family
/// is measured.
type Frame = [Option<RgbaImage>; SESSIONS];

/// What one frame of a family's window gave over its region (8-bit luma steps).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameDot {
    /// `F · G`.
    pub fg: f64,
    /// `G · G`.
    pub gg: f64,
    /// `Σ F`: the fade's change of the region's luminance (reported).
    pub f_sum: f64,
    /// `Σ G`: the family's whole change of it (reported).
    pub g_sum: f64,
}

impl FrameDot {
    /// `p_k`, `None` where `G` is 0.
    #[must_use]
    pub fn share(&self) -> Option<f64> {
        (self.gg > 0.0).then(|| self.fg / self.gg)
    }
}

/// `F = Y'(t) − Y'(r)` and `G = Y'(c) − Y'(p)` over `rect` of four RGBA8 images of one size,
/// their products and sums; marks the pixels where `G` is not 0 in `footprint` (one flag per
/// pixel of `rect`, rows top to bottom).
#[must_use]
pub fn region_dot(images: [&RgbaImage; SESSIONS], rect: &Rect, footprint: &mut [bool]) -> FrameDot {
    let [t, r, p, c] = images;
    let width = t.width as usize;
    let mut dot = FrameDot::default();
    let mut flag = 0;
    for y in rect.y0..rect.y1 {
        let row = y as usize * width;
        let (start, end) = ((row + rect.x0 as usize) * 4, (row + rect.x1 as usize) * 4);
        let rows = [
            &t.pixels[start..end],
            &r.pixels[start..end],
            &p.pixels[start..end],
            &c.pixels[start..end],
        ];
        if rows[0] == rows[1] && rows[2] == rows[3] {
            flag += rect.width() as usize;
            continue;
        }
        for x in 0..rect.width() as usize {
            let at = x * 4..x * 4 + 4;
            let f = luma(&rows[0][at.clone()]) - luma(&rows[1][at.clone()]);
            let g = luma(&rows[3][at.clone()]) - luma(&rows[2][at]);
            dot.fg += f * g;
            dot.gg += g * g;
            dot.f_sum += f;
            dot.g_sum += g;
            if g != 0.0
                && let Some(mark) = footprint.get_mut(flag)
            {
                *mark = true;
            }
            flag += 1;
        }
    }
    dot
}

/// True when the two RGBA8 images of one size are equal over `rect`.
#[must_use]
pub fn equal_over(t: &RgbaImage, r: &RgbaImage, rect: &Rect) -> bool {
    let width = t.width as usize;
    (rect.y0..rect.y1).all(|y| {
        let row = y as usize * width;
        let (start, end) = ((row + rect.x0 as usize) * 4, (row + rect.x1 as usize) * 4);
        t.pixels[start..end] == r.pixels[start..end]
    })
}

/// Pixels where two RGBA8 images of one size differ outside every rectangle of `except`.
#[must_use]
pub fn stray_pixels(t: &RgbaImage, r: &RgbaImage, except: &[Rect]) -> u64 {
    let width = t.width as usize;
    let mut count = 0;
    for y in 0..t.height {
        let row = y as usize * width * 4;
        let (a, b) = (
            &t.pixels[row..row + width * 4],
            &r.pixels[row..row + width * 4],
        );
        if a == b {
            continue;
        }
        let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
        for (x, (pa, pb)) in a.iter().zip(b).enumerate() {
            let x = x as u32;
            if pa != pb && !except.iter().any(|rect| rect.contains(x, y)) {
                count += 1;
            }
        }
    }
    count
}

/// A family's progress by one measure: the share of its change that the image shows, frame by
/// frame of its window.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    /// `p_k` per frame of the window.
    pub shares: Vec<f64>,
    /// `p_end`: the mean of `p` over the last [`TOTAL_FRAMES`] frames.
    pub end: f64,
    /// `(p_k − p_{k−1}) / p_end` per frame of the window, from `p = 0` before it.
    pub steps: Vec<f64>,
    /// The largest `|p_k − p_{k−1}| / p_end`.
    pub max_step: f64,
    /// The frame of the window where it lies.
    pub max_step_at: usize,
}

/// The largest `|step|` of the first `judged` frames and the frame where it lies.
fn largest(steps: &[f64], judged: usize) -> (f64, usize) {
    steps
        .iter()
        .take(judged)
        .enumerate()
        .fold((0.0_f64, 0), |(max, at), (k, &step)| {
            if step.abs() > max {
                (step.abs(), k)
            } else {
                (max, at)
            }
        })
}

/// The progress from the shares of the frames of a window; a frame that cannot tell (`None`)
/// keeps the share of the frame before; the largest step is taken over the first `judged`
/// frames. `None` when no frame tells, or with `p_end = 0`.
#[must_use]
pub fn progress(frames: &[Option<f64>], judged: usize) -> Option<Progress> {
    if frames.iter().all(Option::is_none) {
        return None;
    }
    let mut shares = Vec::with_capacity(frames.len());
    let mut previous = 0.0;
    for frame in frames {
        let share = frame.unwrap_or(previous);
        shares.push(share);
        previous = share;
    }
    let tail = shares.len().min(TOTAL_FRAMES);
    let end = shares[shares.len() - tail..].iter().sum::<f64>() / tail as f64;
    if end == 0.0 {
        return None;
    }
    let mut steps = Vec::with_capacity(shares.len());
    let mut previous = 0.0;
    for &share in &shares {
        steps.push((share - previous) / end);
        previous = share;
    }
    let (max_step, max_step_at) = largest(&steps, judged);
    Some(Progress {
        shares,
        end,
        steps,
        max_step,
        max_step_at,
    })
}

/// What the frames of a family's window give.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
    /// The luminance measure, which the gate reads ([`luminance`]).
    pub luminance: Option<Progress>,
    /// The projection measure, reported: `p_k = (F_k · G_k) / (G_k · G_k)`.
    pub projection: Option<Progress>,
    /// `Σ G` at the end of the window (the mean of its last [`TOTAL_FRAMES`] frames): the
    /// family's whole change of the region's luminance (8-bit steps times pixels).
    pub change: f64,
    /// `Σ F` likewise: what the image shows of it.
    pub shown: f64,
    /// The mean `G · G` of the window's frames.
    pub energy: f64,
}

/// The smallest `|Σ F|` at the end of its window of a measured family with `footprint` pixels
/// where `G` is not 0: [`MIN_TOTAL`], and [`RESOLUTION_SIGMAS`] times the rounding noise of
/// `Σ F` (half a step per footprint pixel under the square root), so that a quarter of the
/// change is four times that noise.
#[must_use]
pub fn resolution(footprint: usize) -> f64 {
    MIN_TOTAL.max(RESOLUTION_SIGMAS * NOISE_PER_PIXEL * (footprint as f64).sqrt())
}

/// `values` averaged over the last [`SMOOTH_FRAMES`] up to each frame (fewer at the start).
#[must_use]
pub fn running_mean(values: &[f64]) -> Vec<f64> {
    (0..values.len())
        .map(|k| {
            let part = &values[k + 1 - (k + 1).min(SMOOTH_FRAMES)..=k];
            part.iter().sum::<f64>() / part.len() as f64
        })
        .collect()
}

/// The luminance measure of a family from its frames (see the module documentation): the
/// shares are `Σ F_k / Σ F_end`, `end` is `Σ F_end / Σ G_end` (what the history shows of the
/// change at the end of the window), and the step of frame `k` is
/// `(ΔΣF_k − end · ΔΣḠ_k) / Σ F_end`, `Ḡ` the running mean of `Σ G` over [`SMOOTH_FRAMES`]
/// (`Σ F = 0` before the window, `ΔΣḠ = 0` in its first frame); the largest step is taken over
/// the first `judged` frames. `None` without a change at the end of the window.
#[must_use]
pub fn luminance(frames: &[FrameDot], judged: usize) -> Option<Progress> {
    let tail = frames.len().min(TOTAL_FRAMES);
    if tail == 0 {
        return None;
    }
    let last = &frames[frames.len() - tail..];
    let change = last.iter().map(|frame| frame.g_sum).sum::<f64>() / tail as f64;
    let shown = last.iter().map(|frame| frame.f_sum).sum::<f64>() / tail as f64;
    if change == 0.0 || shown == 0.0 {
        return None;
    }
    let end = shown / change;
    let smooth = running_mean(&frames.iter().map(|frame| frame.g_sum).collect::<Vec<_>>());
    let (mut steps, mut shares) = (Vec::new(), Vec::new());
    let (mut previous_f, mut previous_g) = (0.0, smooth[0]);
    for (frame, &g) in frames.iter().zip(&smooth) {
        steps.push(((frame.f_sum - previous_f) - end * (g - previous_g)) / shown);
        shares.push(frame.f_sum / shown);
        previous_f = frame.f_sum;
        previous_g = g;
    }
    let (max_step, max_step_at) = largest(&steps, judged);
    Some(Progress {
        shares,
        end,
        steps,
        max_step,
        max_step_at,
    })
}

/// Both measures of a family from its frames, their largest steps over the first `judged`
/// frames (see the module documentation).
#[must_use]
pub fn measures(frames: &[FrameDot], judged: usize) -> Measures {
    let projection: Vec<Option<f64>> = frames.iter().map(FrameDot::share).collect();
    let tail = &frames[frames.len() - frames.len().min(TOTAL_FRAMES)..];
    let mean = |values: &mut dyn Iterator<Item = f64>, count: usize| {
        values.sum::<f64>() / count.max(1) as f64
    };
    Measures {
        luminance: luminance(frames, judged),
        projection: progress(&projection, judged),
        change: mean(&mut tail.iter().map(|frame| frame.g_sum), tail.len()),
        shown: mean(&mut tail.iter().map(|frame| frame.f_sum), tail.len()),
        energy: mean(&mut frames.iter().map(|frame| frame.gg), frames.len()),
    }
}

/// Why a picked family is not measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dropped {
    /// Its ramp reversed.
    Reversed,
    /// A family above or below it faded during its window.
    Interfered,
    /// The history was cut during its window.
    Cut,
    /// Its window outgrew [`MAX_WINDOW`].
    TooLong,
    /// The route ended during its window.
    Unfinished,
    /// Its change is too small to resolve a quarter step ([`resolution`]).
    BelowResolution,
    /// The history shows less than [`MIN_FOLLOW`] of its change at the end of its window.
    NotFollowed,
}

impl Dropped {
    /// Every reason, in report order.
    pub const ALL: [Self; 7] = [
        Self::Reversed,
        Self::Interfered,
        Self::Cut,
        Self::TooLong,
        Self::Unfinished,
        Self::BelowResolution,
        Self::NotFollowed,
    ];

    /// Its name in the report.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Reversed => "reversed",
            Self::Interfered => "interfered",
            Self::Cut => "cut",
            Self::TooLong => "too_long",
            Self::Unfinished => "unfinished",
            Self::BelowResolution => "below_resolution",
            Self::NotFollowed => "not_followed",
        }
    }
}

/// One picked family and what it showed.
#[derive(Clone, Debug, PartialEq)]
pub struct FamilyFade {
    /// The route frame of its first ramp frame.
    pub frame: u32,
    /// The parent.
    pub parent: LodKey,
    /// Split or merge.
    pub split: bool,
    /// Frames of its ramp.
    pub ramp_frames: usize,
    /// Frames of its window (ramp and tail).
    pub window_frames: usize,
    /// Its region.
    pub region: Rect,
    /// Pixels of the region where `G` was not 0 in any frame of the window.
    pub footprint: usize,
    /// Both measures of its frames.
    pub measures: Measures,
    /// `(Σ F, Σ G)` of each frame of its window (8-bit steps times pixels).
    pub sums: Vec<(f64, f64)>,
    /// Why it is not measured, if it is not.
    pub dropped: Option<Dropped>,
    /// Its ramp level (0..=16) in each frame of its ramp.
    pub levels: Vec<u8>,
}

impl FamilyFade {
    /// True for a family the gate counts.
    #[must_use]
    pub fn measured(&self) -> bool {
        self.dropped.is_none() && self.measures.luminance.is_some()
    }

    /// Its value: the largest step as a share of its total change.
    #[must_use]
    pub fn max_step(&self) -> Option<f64> {
        self.measures
            .luminance
            .as_ref()
            .map(|progress| progress.max_step)
    }
}

/// A family being watched.
#[derive(Debug)]
struct Watched {
    id: FamilyId,
    parent: LodKey,
    kind: FamilyKind,
    start: u32,
    region: Rect,
    last_level: u8,
    /// The first route frame in which it no longer fades.
    ended: Option<u32>,
    dropped: Option<Dropped>,
    dots: Vec<FrameDot>,
    footprint: Vec<bool>,
    levels: Vec<u8>,
    /// True once its window is complete or it is dropped; it stays held until its episode
    /// ends.
    finished: bool,
}

impl Watched {
    /// The hold of a session that shows `shows`.
    fn hold(&self, shows: Shows) -> Hold {
        Hold {
            parent: self.parent,
            kind: self.kind,
            shows,
        }
    }

    /// Follows the family through `T`'s fading families of route frame `n`.
    fn observe(&mut self, n: u32, fading: &[FamilyInfo]) {
        if self.finished {
            return;
        }
        if self.ended.is_none() {
            match fading.iter().find(|info| info.id == self.id) {
                Some(info) => {
                    let backwards = match self.kind {
                        FamilyKind::Split => info.level < self.last_level,
                        FamilyKind::Merge => info.level > self.last_level,
                    };
                    if backwards || info.kind != self.kind {
                        self.dropped.get_or_insert(Dropped::Reversed);
                    }
                    self.last_level = info.level;
                    if n > self.start {
                        self.levels.push(info.level);
                    }
                }
                None => self.ended = Some(n),
            }
        }
        let related = |key: LodKey| {
            self.hold(Shows::Stream).covers(key)
                || (key.level > self.parent.level
                    && self.parent.ancestor_at(key.level) == Some(key))
        };
        if fading
            .iter()
            .any(|info| info.id != self.id && related(info.parent))
        {
            self.dropped.get_or_insert(Dropped::Interfered);
        }
        if n.saturating_sub(self.start) >= MAX_WINDOW {
            self.dropped.get_or_insert(Dropped::TooLong);
        }
    }

    /// True once its window is complete or it is dropped, after the frames of route frame `n`.
    fn done(&self, n: u32) -> bool {
        self.dropped.is_some() || self.ended.is_some_and(|end| n + 1 >= end + TAIL_FRAMES)
    }

    fn finish(self, dropped: Option<Dropped>) -> FamilyFade {
        let footprint = self.footprint.iter().filter(|&&flag| flag).count();
        let ramp_frames = match self.ended {
            Some(end) => (end - self.start) as usize,
            None => self.dots.len(),
        };
        let measures = measures(&self.dots, ramp_frames + JUDGED_AFTER_RAMP);
        let judged = match &measures.luminance {
            _ if measures.shown.abs() < resolution(footprint) => Some(Dropped::BelowResolution),
            None => Some(Dropped::BelowResolution),
            Some(luminance) if luminance.end < MIN_FOLLOW => Some(Dropped::NotFollowed),
            Some(_) => None,
        };
        FamilyFade {
            frame: self.start,
            parent: self.parent,
            split: self.kind == FamilyKind::Split,
            ramp_frames,
            window_frames: self.dots.len(),
            region: self.region,
            footprint,
            measures,
            sums: self.dots.iter().map(|dot| (dot.f_sum, dot.g_sum)).collect(),
            dropped: dropped.or(self.dropped).or(judged),
            levels: self.levels,
        }
    }
}

/// The fields of a frame report that the replays must share.
fn signature(report: &FrameReport) -> [u64; 9] {
    [
        u64::from(report.resident),
        u64::from(report.drawn),
        u64::from(report.in_frustum),
        u64::from(report.hidden),
        u64::from(report.dormant_resident),
        u64::from(report.open_families),
        u64::from(report.preparing_families),
        u64::from(report.new_transitions),
        report.upload_bytes,
    ]
}

/// The start level of a family's ramp: 0 for a split, 16 for a merge.
fn start_level(kind: FamilyKind) -> u8 {
    match kind {
        FamilyKind::Split => 0,
        FamilyKind::Merge => cp_stream::FADE_LEVELS,
    }
}

/// One session of the probe: temporal anti-aliasing on, Hi-Z off, no disk cache.
fn open(
    width: u32,
    height: u32,
    generator: Option<CubeGenerator>,
    settings: Option<&Settings>,
) -> Result<CubeSession, Failure> {
    let options = SessionOptions {
        width,
        height,
        path: None,
        hiz: Some(false),
        temporal_aa: true,
        generator,
        disk: DiskCache::Off,
        view: DebugView::Off,
    };
    match settings {
        Some(settings) => CubeSession::open_e5(&options, settings.render),
        None => CubeSession::open(&options),
    }
}

/// Reads the frame just rendered back.
fn capture(session: &mut CubeSession) -> Result<RgbaImage, Failure> {
    session
        .renderer
        .wait_for_gpu(&session.gpu)
        .map_err(|error| Failure::new(format!("rendering failed: {error}")))?;
    session
        .target
        .capture_image(&session.gpu)
        .map_err(|error| Failure::new(format!("cannot read the frame back: {error}")))
}

/// What a replay of the probe gives.
#[derive(Debug, Default)]
pub struct FadeRun {
    /// Every picked family.
    pub families: Vec<FamilyFade>,
    /// Route frames replayed.
    pub frames: u32,
    /// New families seen at their start level.
    pub candidates: u32,
    /// New families first seen past their start level (not picked).
    pub mid_ramp: u32,
    /// Candidates passed over because `T` and `R` differed over their region the frame
    /// before.
    pub unclean: u32,
    /// The first route frame whose reports differ between the sessions.
    pub diverged: Option<u32>,
    /// Updates of the deterministic settle of the four sessions in lockstep.
    pub settle_updates: u32,
    /// Episodes that measured a family.
    pub episodes: u32,
    /// Pixels where `T` and `R` differed outside the regions of the held families, over all
    /// frames.
    pub stray_pixels: u64,
    /// The most such pixels in one frame.
    pub stray_max: u64,
    /// Frames whose history was cut.
    pub cut_frames: u32,
    /// Frames rendered by `P` and `C`.
    pub reference_frames: u32,
    /// Picks released in the first frame of their ramp because their start and end state gave
    /// the same pixels over their region then (not counted as picked; see [`measure`]).
    pub unseen: u32,
    /// Candidates of a pick window passed over because an earlier pass of the route picked
    /// them ([`measure_pass`]).
    pub repeats: u32,
}

/// Where the replay stands in its episodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No picks before this route frame.
    WarmUp(u32),
    /// Picks before this route frame, then the episode ends once its families finished.
    Picking(u32),
}

/// The sessions of the probe and their drivers.
struct Replay<'a> {
    sessions: [&'a mut CubeSession; SESSIONS],
    drivers: [Driver; SESSIONS],
}

impl Replay<'_> {
    /// Whether the next frame of `camera` cuts the history of `T`, which every session's
    /// stream is told: the sessions that start their history anew before every frame would
    /// cut every frame, and a cut switches transitions at once.
    fn cut(&self, camera: &CubeCamera) -> bool {
        let t = &self.sessions[0];
        t.renderer.is_taa_cut(&camera.render_camera(), t.size())
    }

    /// The update of the next route frame in every session, with `T`'s cut; true when they
    /// agree.
    fn update(&mut self, camera: &CubeCamera, cut: bool) -> bool {
        let mut first = None;
        let mut agree = true;
        for (session, driver) in self.sessions.iter_mut().zip(&mut self.drivers) {
            let size = session.size();
            let report =
                driver.frame_cut(&mut session.world, &mut session.renderer, camera, size, cut);
            let signature = signature(&report);
            agree &= *first.get_or_insert(signature) == signature;
        }
        agree
    }

    /// Settles every session at `camera` in Deterministic mode in lockstep (as
    /// `Driver::settle_deterministically` does, with `T`'s cuts): updates until `T`'s stream
    /// is settled or [`MAX_SETTLE_UPDATES`] have run, every upload flushed at once. Returns the
    /// updates and whether the sessions agreed in all of them.
    fn settle(&mut self, camera: &CubeCamera) -> (u32, bool) {
        for (session, driver) in self.sessions.iter_mut().zip(&mut self.drivers) {
            driver.set_mode(&mut session.world, StreamMode::DETERMINISTIC);
        }
        let mut agree = true;
        for update in 1..=MAX_SETTLE_UPDATES {
            let cut = self.cut(camera);
            agree &= self.update(camera, cut);
            for session in &mut self.sessions {
                session.renderer.scene_mut().flush_all_uploads(&session.gpu);
            }
            if self.sessions[0].world.streamer().is_settled() {
                return (update, agree);
            }
        }
        log::warn!(
            "fade probe: the stream did not report settled within {MAX_SETTLE_UPDATES} \
             deterministic updates; going on"
        );
        (MAX_SETTLE_UPDATES, agree)
    }

    /// Holds `family` in every session (see [`SHOWS`]).
    fn hold(&mut self, family: &Watched) {
        for ((session, driver), shows) in self.sessions.iter_mut().zip(&mut self.drivers).zip(SHOWS)
        {
            driver.hold(&mut session.renderer, family.hold(shows));
        }
    }

    /// Starts the histories of temporal anti-aliasing of `T` and `R` anew (the streams are
    /// not told: the route goes on as it was).
    fn reset_histories(&mut self) {
        for (index, session) in self.sessions.iter_mut().enumerate() {
            if HISTORY[index] {
                session.renderer.reset_temporal_history();
            }
        }
    }

    /// Ends the hold of `parent` in every session.
    fn release(&mut self, parent: LodKey) {
        for (session, driver) in self.sessions.iter_mut().zip(&mut self.drivers) {
            driver.release(&mut session.renderer, parent);
        }
    }

    /// Renders route time `t` in every session (`P` and `C` without their history, see
    /// [`HISTORY`]) and reads back the frames of `T` and `R`, and of `P` and `C` with
    /// `references`.
    fn render(&mut self, camera: &CubeCamera, t: f64, references: bool) -> Result<Frame, Failure> {
        let mut frame: Frame = [None, None, None, None];
        for (index, session) in self.sessions.iter_mut().enumerate() {
            if !HISTORY[index] {
                session.renderer.reset_temporal_history();
            }
            session.render(camera, SunAt::Clock(t))?;
            if HISTORY[index] || references {
                frame[index] = Some(capture(session)?);
            }
        }
        Ok(frame)
    }

    fn shutdown(&mut self) {
        for (session, driver) in self.sessions.iter_mut().zip(&mut self.drivers) {
            driver.shutdown(&mut session.world, &mut session.renderer);
        }
    }
}

/// Replays `name` over at most `frames` route frames in the four `sessions` (`T`, `R`, `P`,
/// `C`, see [`SHOWS`] and [`HISTORY`]) and measures up to `picks` families (see the module
/// documentation).
///
/// # Errors
/// A [`Failure`] when a frame cannot be rendered or read back.
pub fn measure(
    sessions: [&mut CubeSession; SESSIONS],
    name: RouteName,
    frames: Option<u32>,
    picks: u32,
) -> Result<FadeRun, Failure> {
    measure_pass(sessions, name, frames, picks, 0, &BTreeSet::new())
}

/// [`measure`] with the first episode's warm-up `shift` route frames longer, so that the
/// episodes and their pick windows lie elsewhere on the route; a family of `skip` (parent and
/// first ramp frame: the same family in every replay of the route, I12) is not picked again
/// (`FadeRun::repeats`).
///
/// # Errors
/// A [`Failure`] when a frame cannot be rendered or read back.
pub fn measure_pass(
    sessions: [&mut CubeSession; SESSIONS],
    name: RouteName,
    frames: Option<u32>,
    picks: u32,
    shift: u32,
    skip: &BTreeSet<(LodKey, u32)>,
) -> Result<FadeRun, Failure> {
    let route = sessions[0].world.route(name);
    let frames = frames.map_or(route.frames(), |n| n.min(route.frames()));
    let size = sessions[0].size();
    let offset = sessions[0].world.cube().grid_offset;
    let cameras: Vec<CubeCamera> = (0..frames)
        .map(|n| route.camera(f64::from(n) / ROUTE_HZ))
        .collect();
    let render_cameras: Vec<Camera> = cameras.iter().map(CubeCamera::render_camera).collect();
    let drivers = [0, 1, 2, 3].map(|index| Driver::new(&sessions[index].world));
    let mut replay = Replay { sessions, drivers };
    let start = route.camera(0.0);
    let mut run = FadeRun {
        frames,
        ..FadeRun::default()
    };
    let (settle_updates, settle_agreed) = replay.settle(&start);
    run.settle_updates = settle_updates;
    if !settle_agreed {
        run.diverged = Some(0);
    }
    let mut seen: BTreeSet<u64> = replay.sessions[0]
        .world
        .streamer()
        .fading_families()
        .iter()
        .map(|family| family.id.0)
        .collect();
    let mut picked = 0_u32;
    let mut active: Vec<Watched> = Vec::new();
    // The first episode waits for a history of the flight, as every later one does.
    let mut phase = Phase::WarmUp(WARM_UP_FRAMES + shift);
    let mut previous: Option<(RgbaImage, RgbaImage)> = None;
    // The cut of the frame after a reset of the histories, taken before it: the reset is no
    // cut of the route.
    let mut next_cut: Option<bool> = None;
    let mut outcome = Ok(());
    for n in 0..frames {
        let time = f64::from(n) / ROUTE_HZ;
        let camera = cameras[n as usize];
        let cut = next_cut.take().unwrap_or_else(|| replay.cut(&camera));
        if !replay.update(&camera, cut) && run.diverged.is_none() {
            run.diverged = Some(n);
        }
        let fading = replay.sessions[0].world.streamer().fading_families();
        for family in &mut active {
            family.observe(n, &fading);
        }
        if let Phase::WarmUp(until) = phase
            && n >= until
        {
            phase = Phase::Picking(n + PICK_WINDOW);
        }
        // New families: the picks of this frame.
        let pick = matches!(phase, Phase::Picking(until) if n < until)
            && picked < picks
            && active.len() < MAX_ACTIVE;
        let mut candidates: Vec<(Rect, &FamilyInfo)> = Vec::new();
        for info in &fading {
            if !seen.insert(info.id.0) {
                continue;
            }
            if info.level != start_level(info.kind) {
                run.mid_ramp += 1;
                continue;
            }
            run.candidates += 1;
            if pick && skip.contains(&(info.parent, n)) {
                run.repeats += 1;
                continue;
            }
            if pick
                && let Some(region) = region_over(
                    &render_cameras,
                    size,
                    info.parent,
                    offset,
                    n as usize,
                    REGION_LOOKAHEAD,
                )
                && region.area() >= MIN_REGION_PX
            {
                candidates.push((region, info));
            }
        }
        // The largest of at most half the image first: a larger one keeps every other family
        // out of the episode.
        let half = u64::from(size.0) * u64::from(size.1) / 2;
        candidates.sort_by(|(a, fa), (b, fb)| {
            (a.area() > half)
                .cmp(&(b.area() > half))
                .then(b.area().cmp(&a.area()))
                .then(fa.id.0.cmp(&fb.id.0))
        });
        for (region, info) in candidates {
            if active.len() >= MAX_ACTIVE || picked >= picks {
                break;
            }
            if active.iter().any(|family| family.region.overlaps(&region)) {
                continue;
            }
            if let Some((image_t, image_r)) = &previous
                && !equal_over(image_t, image_r, &region)
            {
                run.unclean += 1;
                continue;
            }
            let family = Watched {
                id: info.id,
                parent: info.parent,
                kind: info.kind,
                start: n,
                region,
                last_level: info.level,
                ended: None,
                dropped: None,
                dots: Vec::new(),
                footprint: vec![false; region.area() as usize],
                levels: vec![info.level],
                finished: false,
            };
            replay.hold(&family);
            active.push(family);
            picked += 1;
        }
        // A cut drops every family whose window it falls into.
        if cut {
            run.cut_frames += 1;
            for family in active.iter_mut().filter(|family| !family.finished) {
                family.dropped.get_or_insert(Dropped::Cut);
            }
        }
        let references = active.iter().any(|family| !family.finished);
        let frame = match replay.render(&camera, time, references) {
            Ok(frame) => frame,
            Err(error) => {
                outcome = Err(error);
                break;
            }
        };
        run.reference_frames += u32::from(references);
        let [Some(image_t), Some(image_r), reference_p, reference_c] = frame else {
            outcome = Err(Failure::new("the fade probe lost an image of T or R"));
            break;
        };
        let except: Vec<Rect> = active.iter().map(|family| family.region).collect();
        let stray = stray_pixels(&image_t, &image_r, &except);
        run.stray_pixels += stray;
        run.stray_max = run.stray_max.max(stray);
        if let (Some(image_p), Some(image_c)) = (&reference_p, &reference_c) {
            let images = [&image_t, &image_r, image_p, image_c];
            for family in active.iter_mut().filter(|family| !family.finished) {
                let dot = region_dot(images, &family.region, &mut family.footprint);
                family.dots.push(dot);
                dump_crops(family, n, images);
            }
            // A family picked in this frame whose start and end state give the same bytes over
            // its region (hidden behind terrain, below ground, or alike at both levels) has
            // changed nothing in `R` either: it is released at once, leaves no trace in `R`'s
            // history, and gives its region back to the picks of the episode's later frames.
            let before = active.len();
            active.retain(|family| {
                let unseen = family.start == n && equal_over(image_p, image_c, &family.region);
                if unseen {
                    replay.release(family.parent);
                }
                !unseen
            });
            let released = (before - active.len()) as u32;
            run.unseen += released;
            picked -= released;
        }
        for family in &mut active {
            family.finished |= family.done(n);
        }
        // The episode ends when its picks are over and every family finished: all holds end
        // together and both histories start anew, so that `T` and `R` agree again.
        if let Phase::Picking(until) = phase
            && n + 1 >= until
            && active.iter().all(|family| family.finished)
        {
            if active.is_empty() {
                phase = Phase::Picking(n + 1 + PICK_WINDOW);
            } else {
                for family in active.drain(..) {
                    replay.release(family.parent);
                    run.families.push(family.finish(None));
                }
                if let Some(next) = cameras.get(n as usize + 1) {
                    next_cut = Some(replay.cut(next));
                }
                replay.reset_histories();
                run.episodes += 1;
                phase = Phase::WarmUp(n + 1 + WARM_UP_FRAMES);
            }
        }
        previous = Some((image_t, image_r));
    }
    for family in active.drain(..) {
        replay.release(family.parent);
        let unfinished = (!family.finished).then_some(Dropped::Unfinished);
        run.families.push(family.finish(unfinished));
    }
    replay.shutdown();
    outcome.map(|()| run)
}

/// Developer aid: with `CP_FADE_DUMP` naming a directory, writes the region of a watched
/// family in the four images of route frame `n` as PNG
/// (`fade-<start frame>-<frame>-<t|r|p|c>.png`).
fn dump_crops(family: &Watched, n: u32, images: [&RgbaImage; SESSIONS]) {
    let Some(dir) = std::env::var_os("CP_FADE_DUMP") else {
        return;
    };
    // `CP_FADE_DUMP_FAMILY=<start frame>` keeps the dump to one family.
    if let Some(only) = std::env::var("CP_FADE_DUMP_FAMILY")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        && only != family.start
    {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    let rect = family.region;
    for (side, image) in NAMES.iter().zip(images) {
        let mut pixels = Vec::with_capacity(rect.area() as usize * 4);
        for y in rect.y0..rect.y1 {
            let row = (y as usize * image.width as usize + rect.x0 as usize) * 4;
            pixels.extend_from_slice(&image.pixels[row..row + rect.width() as usize * 4]);
        }
        let name = format!("fade-{:05}-{:05}-{side}.png", family.start, n);
        let written =
            crate::image::encode_rgba_with(rect.width(), rect.height(), &pixels, image.srgb)
                .map_err(Failure::new)
                .and_then(|png| crate::write_file(&dir.join(name), &png));
        if let Err(error) = written {
            log::warn!("fade probe: cannot dump a crop: {error}");
        }
    }
}

/// One measure of a family in the report.
fn progress_json(progress: &Progress) -> Json {
    let round = |value: f64| Json::from((value * 1.0e3).round() / 1.0e3);
    Json::object()
        .with("p_end", progress.end)
        .with("max_step", progress.max_step)
        .with("max_step_at", progress.max_step_at)
        .with(
            "shares",
            progress
                .shares
                .iter()
                .map(|&share| round(share))
                .collect::<Vec<_>>(),
        )
        .with(
            "steps",
            progress
                .steps
                .iter()
                .map(|&step| round(step))
                .collect::<Vec<_>>(),
        )
}

/// One family of the report.
fn family_json(family: &FamilyFade) -> Json {
    let mut entry = Json::object()
        .with("frame", family.frame)
        .with("t", f64::from(family.frame) / ROUTE_HZ)
        .with("level", family.parent.level)
        .with(
            "parent",
            vec![
                Json::from(family.parent.pos.x),
                Json::from(family.parent.pos.y),
                Json::from(family.parent.pos.z),
            ],
        )
        .with("split", family.split)
        .with("ramp_frames", family.ramp_frames)
        .with("window_frames", family.window_frames)
        .with(
            "region",
            vec![
                Json::from(family.region.x0),
                Json::from(family.region.y0),
                Json::from(family.region.width()),
                Json::from(family.region.height()),
            ],
        )
        .with("footprint_px", family.footprint)
        .with("dropped", family.dropped.map(Dropped::id))
        .with(
            "levels",
            family
                .levels
                .iter()
                .map(|&level| Json::from(level))
                .collect::<Vec<_>>(),
        );
    let measures = &family.measures;
    entry = entry
        .with("change", measures.change)
        .with("shown", measures.shown)
        .with("resolution", resolution(family.footprint))
        .with("energy", measures.energy)
        .with(
            "change_per_frame",
            family
                .sums
                .iter()
                .map(|&(_, change)| Json::from(change.round()))
                .collect::<Vec<_>>(),
        )
        .with(
            "shown_per_frame",
            family
                .sums
                .iter()
                .map(|&(shown, _)| Json::from(shown.round()))
                .collect::<Vec<_>>(),
        );
    for (name, progress) in [
        ("luminance", &measures.luminance),
        ("projection", &measures.projection),
    ] {
        entry = entry.with(name, progress.as_ref().map_or(Json::Null, progress_json));
    }
    entry
}

/// The report's summary of `run`.
#[must_use]
pub fn summary_json(run: &FadeRun) -> Json {
    let measured: Vec<&FamilyFade> = run.families.iter().filter(|f| f.measured()).collect();
    let steps: Vec<f64> = measured.iter().filter_map(|f| f.max_step()).collect();
    let within = steps.iter().filter(|&&step| step <= STEP_LIMIT).count();
    let share = if steps.is_empty() {
        0.0
    } else {
        within as f64 / steps.len() as f64
    };
    let summary = Summary::of(&steps);
    let projected: Vec<f64> = measured
        .iter()
        .filter_map(|f| f.measures.projection.as_ref().map(|p| p.max_step))
        .collect();
    let projected_summary = Summary::of(&projected);
    let dropped = Dropped::ALL.iter().fold(Json::object(), |json, &reason| {
        json.with(
            reason.id(),
            run.families
                .iter()
                .filter(|f| f.dropped == Some(reason))
                .count(),
        )
    });
    let fast: Vec<&&FamilyFade> = measured
        .iter()
        .filter(|f| f.ramp_frames <= FAST_FRAMES)
        .collect();
    // Where the steps above the limit lie (a diagnosis for cp-render): in the frame the ramp
    // ends (the dither pattern leaves the neighbourhoods of temporal anti-aliasing at once), or
    // elsewhere in the ramp or after it.
    let above: Vec<&Progress> = measured
        .iter()
        .filter_map(|f| f.measures.luminance.as_ref())
        .filter(|p| p.max_step > STEP_LIMIT)
        .collect();
    let in_end_frame = measured
        .iter()
        .filter(|f| {
            f.measures
                .luminance
                .as_ref()
                .is_some_and(|p| p.max_step > STEP_LIMIT && p.max_step_at == f.ramp_frames)
        })
        .count();
    let above_elsewhere = measured
        .iter()
        .filter(|f| {
            f.measures.luminance.as_ref().is_some_and(|p| {
                p.steps
                    .iter()
                    .take(f.ramp_frames + JUDGED_AFTER_RAMP)
                    .enumerate()
                    .any(|(k, step)| k != f.ramp_frames && step.abs() > STEP_LIMIT)
            })
        })
        .count();
    let mut worst: Vec<&&FamilyFade> = measured.iter().collect();
    worst.sort_by(|a, b| {
        b.max_step()
            .unwrap_or(0.0)
            .total_cmp(&a.max_step().unwrap_or(0.0))
            .then(a.frame.cmp(&b.frame))
    });
    let worst: Vec<Json> = worst
        .iter()
        .take(LISTED_WORST)
        .map(|family| {
            let progress = family.measures.luminance.as_ref();
            Json::object()
                .with("frame", family.frame)
                .with("level", family.parent.level)
                .with("split", family.split)
                .with("max_step", family.max_step())
                .with("max_step_at", progress.map(|p| p.max_step_at))
                .with("ramp_frames", family.ramp_frames)
                .with("p_end", progress.map(|p| p.end))
                .with("footprint_px", family.footprint)
        })
        .collect();
    Json::object()
        .with("families_picked", run.families.len())
        .with("families_measured", measured.len())
        .with("released_unseen", run.unseen)
        .with("skipped_repeats", run.repeats)
        .with("candidates", run.candidates)
        .with("seen_mid_ramp", run.mid_ramp)
        .with("unclean_candidates", run.unclean)
        .with("dropped", dropped.clone())
        .with(
            "below_resolution",
            dropped
                .get(Dropped::BelowResolution.id())
                .cloned()
                .unwrap_or(Json::Null),
        )
        .with("splits", measured.iter().filter(|f| f.split).count())
        .with("merges", measured.iter().filter(|f| !f.split).count())
        .with(
            "families_by_parent_level",
            (0..=10_u8)
                .map(|level| {
                    Json::from(measured.iter().filter(|f| f.parent.level == level).count())
                })
                .collect::<Vec<_>>(),
        )
        .with(
            "max_step",
            Json::object()
                .with("p50", summary.p50)
                .with("p95", summary.p95)
                .with("p99", summary.p99)
                .with("max", summary.max),
        )
        .with("within_limit", within)
        .with("share_within_limit", share)
        .with(
            "above_limit",
            Json::object()
                .with("families", above.len())
                .with("largest_in_ramp_end_frame", in_end_frame)
                .with("with_a_step_above_elsewhere", above_elsewhere),
        )
        .with(
            "projection_max_step",
            Json::object()
                .with("p50", projected_summary.p50)
                .with("p95", projected_summary.p95)
                .with("p99", projected_summary.p99)
                .with("max", projected_summary.max)
                .with(
                    "share_within_limit",
                    if projected.is_empty() {
                        0.0
                    } else {
                        projected.iter().filter(|&&step| step <= STEP_LIMIT).count() as f64
                            / projected.len() as f64
                    },
                ),
        )
        .with("fast_fades", fast.len())
        .with(
            "fast_fades_max_step",
            fast.iter().filter_map(|f| f.max_step()).fold(0.0, f64::max),
        )
        .with("worst", worst)
        .with("step_limit", STEP_LIMIT)
        .with("share_limit", SHARE_LIMIT)
        .with("min_families", MIN_FAMILIES)
        .with("tail_frames", TAIL_FRAMES)
        .with("episodes", run.episodes)
        .with("reference_frames", run.reference_frames)
        .with("stray_pixels", run.stray_pixels)
        .with("stray_pixels_max", run.stray_max)
        .with("cut_frames", run.cut_frames)
        .with("replays_identical", run.diverged.is_none())
        .with("first_diverging_frame", run.diverged)
}

/// The routes the probe replays without `--route`, their families pooled: the four flying
/// routes of the acceptance (STREAMING.md §9 A9 asks for "route frames"; the flight alone gave
/// 174 picked families on 29.11., of which 50 could be measured, fewer than
/// [`MIN_FAMILIES`]).
pub const DEFAULT_ROUTES: [RouteName; 4] = [
    RouteName::Flight,
    RouteName::Lowpass,
    RouteName::Descent,
    RouteName::Edge,
];

/// Replays of each route without `--route`: the pick windows (24 of about 135 frames of an
/// episode) see only a fifth of the route, so a second replay whose first warm-up is
/// [`PASS_SHIFT_FRAMES`] longer picks in other windows, passing over the families the first
/// one picked. With one pass the four routes gave 211 measured families on 29.11., barely
/// above [`MIN_FAMILIES`].
pub const DEFAULT_PASSES: u32 = 2;
/// How much later the episodes of each further pass start (route frames): half of the
/// shortest episode (64 frames of warm-up, 24 of picks, a 15-frame ramp and 32 of tail).
pub const PASS_SHIFT_FRAMES: u32 = (WARM_UP_FRAMES + PICK_WINDOW + 15 + TAIL_FRAMES) / 2;

impl FadeRun {
    /// Adds the families and counts of `other`, the replay of another route; the first
    /// divergence stays.
    fn absorb(&mut self, other: Self) {
        self.families.extend(other.families);
        self.frames += other.frames;
        self.candidates += other.candidates;
        self.mid_ramp += other.mid_ramp;
        self.unclean += other.unclean;
        self.diverged = self.diverged.or(other.diverged);
        self.settle_updates += other.settle_updates;
        self.episodes += other.episodes;
        self.stray_pixels += other.stray_pixels;
        self.stray_max = self.stray_max.max(other.stray_max);
        self.cut_frames += other.cut_frames;
        self.reference_frames += other.reference_frames;
        self.unseen += other.unseen;
        self.repeats += other.repeats;
    }
}

/// The method of the report.
const METHOD: &str = "four sessions replay each route deterministically after a deterministic \
                      settle, all rendering every route frame with the same jitter: T and R \
                      keep their history of temporal anti-aliasing and are read back every \
                      frame, P and C start theirs anew before every frame and are read back \
                      while a family is measured; R and P show the measured families in their \
                      start state (the parent of a split, the children of a merge), C in their \
                      end state, from the first frame of their ramp until 32 frames after its \
                      end, held in the probe's sink with the wall masks of the hold's start \
                      (every session delays the removals of a held family, so their scenes \
                      keep one draw order); over a family's screen region, with Y' the luma of \
                      the sRGB-encoded output (Rec. 709 weights, in 8-bit steps), F = Y'(T) - \
                      Y'(R) and G = Y'(C) - Y'(P); the luminance measure (the gate): total = \
                      sum F at the end of the window (mean of its last 4 frames), end = total / \
                      sum G there, the step of frame k = (dsum F - end * dsum G16) / total with \
                      G16 the mean of sum G over the last 16 frames, the family's value the \
                      largest |step| over its ramp and the 8 frames after it; the projection \
                      measure (reported): p_k = (F . G) / (G . G), its steps as a share of its \
                      end value; in episodes: 64 frames of history, picks during 24 frames (in \
                      the frame their ramp starts, apart from each other, largest region first \
                      with those of at most half the image before the larger ones, as many as \
                      fit apart, T and R equal over the region the frame before, at most 12; a \
                      pick whose P and C images are byte-equal over its region in its first \
                      frame changed nothing and is released at once, not counted as picked: \
                      released_unseen), then, once every family finished its window, all \
                      released together and \
                      the histories of T and R reset in the same frame (the streams are not \
                      told); families whose ramp reversed, near which a family above or below \
                      them faded, whose history was cut, whose window outgrew 64 frames or the \
                      route, whose |total| is below max(64, 8 * sqrt(footprint pixels)), or \
                      whose end is below 0.25 are reported, not measured; without --route the \
                      four flying routes are replayed one after the other, each twice (the \
                      second pass starts its first episode 67 frames later and passes over the \
                      families the first one picked: skipped_repeats), and their families \
                      pooled (summary; per_route has each route's own summary)";

/// Only G4 extends the A9 header. The effective settings are frozen across
/// all sessions and passes and already include the measurement overrides.
fn with_renderer(header: Json, settings: Option<&Settings>) -> Json {
    match settings {
        Some(settings) => {
            let pack = pack_for(Reader::Scene, None);
            crate::universe::measure::e5_report(header, *settings, pack)
        }
        None => header,
    }
}

/// The replay of route `name` in four new sessions with at most `picks` picks,
/// and the report's header from the first of them.
fn measure_route(
    args: &ProbeArgs,
    name: RouteName,
    settings: Option<&Settings>,
    picks: u32,
    shift: u32,
    skip: &BTreeSet<(LodKey, u32)>,
) -> Result<(FadeRun, Json), Failure> {
    let mut opened: Vec<CubeSession> = Vec::with_capacity(SESSIONS);
    for _ in 0..SESSIONS {
        match open(args.width, args.height, args.generator, settings) {
            Ok(session) => opened.push(session),
            Err(error) => {
                for session in opened {
                    session.close()?;
                }
                return Err(error);
            }
        }
    }
    let measured = {
        let [t, r, p, c] = opened.as_mut_slice() else {
            return Err(Failure::new("the fade probe needs four sessions"));
        };
        measure_pass([t, r, p, c], name, args.frames, picks, shift, skip)
    };
    let header = header(&opened[0], "probe-fade", args.route, METHOD).with("probe", "fade");
    let mut closed = Ok(());
    for session in opened {
        closed = closed.and(session.close());
    }
    let run = measured?;
    closed?;
    Ok((run, with_renderer(header, settings)))
}

/// The line of a run's `summary` over `frames` route frames of `routes`.
fn summary_line(routes: &str, summary: &Json, frames: u32, stray: u64) -> String {
    let at = |path: &str| summary.at(path).and_then(Json::as_f64).unwrap_or(f64::NAN);
    let identical = summary
        .at("replays_identical")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    format!(
        "fade on {routes}: {} of {} picked families measured over {frames} frames ({} below \
         the resolution, {} not followed, {} reversed, {} interfered, {} unfinished), largest \
         step per family p50 {:.3} / p99 {:.3} / max {:.3} of the total change, {:.1} % within \
         {STEP_LIMIT}, {stray} stray pixels, replays {}",
        at("families_measured"),
        at("families_picked"),
        at("dropped.below_resolution"),
        at("dropped.not_followed"),
        at("dropped.reversed"),
        at("dropped.interfered"),
        at("dropped.unfinished"),
        at("max_step.p50"),
        at("max_step.p99"),
        at("max_step.max"),
        100.0 * at("share_within_limit"),
        if identical {
            "identical".to_owned()
        } else {
            format!("DIVERGED at frame {}", at("first_diverging_frame"))
        }
    )
}

/// Runs the fade probe of `args`: route `--route` once, or the [`DEFAULT_ROUTES`] in
/// [`DEFAULT_PASSES`] passes each, pooled.
///
/// # Errors
/// A [`Failure`] for GPU or world problems.
pub fn run(args: &ProbeArgs) -> Result<ProbeInfo, Failure> {
    run_with_settings(args, None)
}

pub(super) fn run_with_settings(
    args: &ProbeArgs,
    settings: Option<&Settings>,
) -> Result<ProbeInfo, Failure> {
    let (routes, passes): (Vec<RouteName>, u32) = match args.route {
        Some(route) => (vec![route], 1),
        None => (DEFAULT_ROUTES.to_vec(), DEFAULT_PASSES),
    };
    let picks = args.families.unwrap_or(DEFAULT_PICKS);
    let started = std::time::Instant::now();
    let mut pooled = FadeRun::default();
    let mut header_json: Option<Json> = None;
    let mut per_route: Vec<Json> = Vec::new();
    let mut families: Vec<Json> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for &name in &routes {
        let route_started = std::time::Instant::now();
        let mut route_run = FadeRun::default();
        let mut picked: BTreeSet<(LodKey, u32)> = BTreeSet::new();
        for pass in 0..passes {
            let left =
                picks.saturating_sub((pooled.families.len() + route_run.families.len()) as u32);
            let (run, header) = measure_route(
                args,
                name,
                settings,
                left,
                pass * PASS_SHIFT_FRAMES,
                &picked,
            )?;
            picked.extend(
                run.families
                    .iter()
                    .map(|family| (family.parent, family.frame)),
            );
            families.extend(run.families.iter().map(|family| {
                family_json(family)
                    .with("route", name.id())
                    .with("pass", pass)
            }));
            header_json.get_or_insert(header);
            if pass == 0 {
                route_run = run;
            } else {
                // The route's frames once, however many passes replayed them.
                let frames = route_run.frames;
                route_run.absorb(run);
                route_run.frames = frames;
            }
        }
        let summary = summary_json(&route_run);
        lines.push(summary_line(
            &format!(
                "`{name}` ({passes} pass{})",
                if passes == 1 { "" } else { "es" }
            ),
            &summary,
            route_run.frames,
            route_run.stray_pixels,
        ));
        per_route.push(
            Json::object()
                .with("route", name.id())
                .with("frames", route_run.frames)
                .with("passes", passes)
                .with("settle_updates", route_run.settle_updates)
                .with("wall_seconds", route_started.elapsed().as_secs_f64())
                .with("summary", summary),
        );
        pooled.absorb(route_run);
    }
    let summary = summary_json(&pooled);
    if routes.len() > 1 {
        let names: Vec<String> = routes.iter().map(|route| format!("`{route}`")).collect();
        lines.push(summary_line(
            &format!("{} pooled", names.join(", ")),
            &summary,
            pooled.frames,
            pooled.stray_pixels,
        ));
    }
    let report = header_json
        .ok_or_else(|| Failure::new("the fade probe replayed no route"))?
        .with(
            "routes",
            routes
                .iter()
                .map(|route| Json::from(route.id()))
                .collect::<Vec<_>>(),
        )
        .with("frames", pooled.frames)
        .with("picks", picks)
        .with("settle_updates", pooled.settle_updates)
        .with("summary", summary)
        .with("per_route", per_route)
        .with("families", families)
        .with("wall_seconds", started.elapsed().as_secs_f64());
    Ok(ProbeInfo {
        report,
        lines,
        path: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn g4_records_the_effective_measurement_settings_without_changing_the_a9_header() {
        let legacy = Json::object().with("probe", "fade");
        assert_eq!(with_renderer(legacy.clone(), None), legacy);
        let settings = crate::settings::Settings::measurement(None, None).unwrap();
        let report = with_renderer(legacy.clone(), Some(&settings));
        assert_eq!(report.at("probe"), legacy.at("probe"));
        assert_eq!(
            report.at("renderer").and_then(Json::as_str),
            Some("universe-e5")
        );
        assert_eq!(report.at("settings"), Some(&settings.report()));
        assert_eq!(
            report.at("settings.tier").and_then(Json::as_str),
            Some("high")
        );
        assert_eq!(
            report.at("settings.render_scale").and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(
            report
                .at("settings.dynamic_resolution")
                .and_then(Json::as_bool),
            Some(false)
        );
        assert_eq!(
            report.at("settings_hash").and_then(Json::as_str),
            Some(format!("{:016x}", settings.fingerprint()).as_str())
        );
        assert_eq!(
            DEFAULT_ROUTES,
            [
                RouteName::Flight,
                RouteName::Lowpass,
                RouteName::Descent,
                RouteName::Edge
            ]
        );
        assert_eq!((DEFAULT_PASSES, SESSIONS, MAX_ACTIVE), (2, 4, 12));
        assert_eq!((STEP_LIMIT, SHARE_LIMIT, MIN_FAMILIES), (0.25, 0.99, 200));
    }

    /// Frames whose `F` is `share` times a fixed `G` of 100 pixels of 3 steps.
    fn frames(shares: &[f64]) -> Vec<FrameDot> {
        shares
            .iter()
            .map(|&share| FrameDot {
                fg: share * 900.0,
                gg: 900.0,
                f_sum: share * 300.0,
                g_sum: 300.0,
            })
            .collect()
    }

    #[test]
    fn a_second_pass_picks_in_other_windows() {
        // Half of the shortest episode: the second pass's pick windows start where the first
        // pass's families are in their tails.
        assert_eq!(PASS_SHIFT_FRAMES, 67);
        const { assert!(PASS_SHIFT_FRAMES > PICK_WINDOW) };
        const { assert!(DEFAULT_PASSES >= 2) };
        let mut run = FadeRun {
            repeats: 3,
            unseen: 5,
            ..FadeRun::default()
        };
        run.absorb(FadeRun {
            repeats: 4,
            unseen: 1,
            ..FadeRun::default()
        });
        assert_eq!((run.repeats, run.unseen), (7, 6));
        let json = summary_json(&run);
        assert_eq!(json.at("skipped_repeats").and_then(Json::as_i64), Some(7));
        assert_eq!(json.at("released_unseen").and_then(Json::as_i64), Some(6));
    }

    #[test]
    fn steps_above_the_limit_are_told_by_where_they_lie() {
        let family = |shares: &[f64]| {
            Watched {
                id: FamilyId(9),
                parent: LodKey::new(4, cp_core::math::IVec3::new(1, 1, 1)),
                kind: FamilyKind::Split,
                start: 0,
                region: Rect {
                    x0: 0,
                    y0: 0,
                    x1: 10,
                    y1: 10,
                },
                last_level: 16,
                ended: Some(15),
                dropped: None,
                dots: frames(shares),
                footprint: vec![true; 100],
                levels: Vec::new(),
                finished: true,
            }
            .finish(None)
        };
        // A history that lags the ramp and catches up in the frame it ends (0.6 to 0.95), and
        // a flash in the middle of a ramp.
        let mut lagging: Vec<f64> = (1..=15).map(|k| 0.6 * f64::from(k) / 15.0).collect();
        lagging.extend([0.95; 8]);
        let mut flash: Vec<f64> = (1..=15).map(|k| 0.9 * f64::from(k) / 15.0).collect();
        flash.extend([0.9; 8]);
        flash[6] = 0.9;
        let run = FadeRun {
            families: vec![family(&lagging), family(&flash)],
            ..FadeRun::default()
        };
        assert!(run.families.iter().all(FamilyFade::measured));
        assert_eq!(
            run.families[0]
                .measures
                .luminance
                .as_ref()
                .map(|p| p.max_step_at),
            Some(15)
        );
        let json = summary_json(&run);
        assert_eq!(
            json.at("above_limit.families").and_then(Json::as_i64),
            Some(2)
        );
        assert_eq!(
            json.at("above_limit.largest_in_ramp_end_frame")
                .and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            json.at("above_limit.with_a_step_above_elsewhere")
                .and_then(Json::as_i64),
            Some(1)
        );
    }

    #[test]
    fn a_dissolve_takes_small_steps_and_a_pop_one_large_step() {
        // A ramp over 15 frames whose history follows to 0.8, and a tail.
        let mut dissolve: Vec<f64> = (1..=15).map(|k| 0.8 * f64::from(k) / 15.0).collect();
        dissolve.extend([0.8; 8]);
        let both = measures(&frames(&dissolve), 23);
        for progress in [&both.luminance, &both.projection] {
            let progress = progress.as_ref().expect("a change");
            assert!((progress.end - 0.8).abs() < 1e-9, "{}", progress.end);
            assert_eq!(progress.steps.len(), 23);
            assert!((progress.max_step - 1.0 / 15.0).abs() < 1e-9);
        }
        assert!((both.energy - 900.0).abs() < 1e-9);
        assert!((both.change - 300.0).abs() < 1e-9 && (both.shown - 240.0).abs() < 1e-9);
        // A pop in the third frame does it all at once.
        let pop = measures(&frames(&[0.0, 0.0, 0.9, 0.9, 0.9, 0.9]), 6);
        let luminance = pop.luminance.expect("a change");
        assert!((luminance.max_step - 1.0).abs() < 1e-9);
        assert_eq!(luminance.max_step_at, 2);
        // A flash on the way counts against the total, both ways.
        let mut flash = dissolve.clone();
        flash[5] = -0.4;
        let flash = measures(&frames(&flash), 23).luminance.expect("a change");
        assert!(flash.max_step > 0.8, "{}", flash.max_step);
        // The camera comes closer: the change grows by 20 a frame, and once the fade has ended
        // its contribution grows with it, which is no step of the fade.
        let approach: Vec<FrameDot> = (0..48)
            .map(|k| {
                let change = 300.0 + 20.0 * f64::from(k);
                let share = 0.8 * (f64::from(k + 1) / 15.0).min(1.0);
                FrameDot {
                    fg: 0.0,
                    gg: 1.0,
                    f_sum: share * change,
                    g_sum: change,
                }
            })
            .collect();
        let steps = measures(&approach, 48).luminance.expect("a change").steps;
        assert!(
            steps[31..].iter().all(|step| step.abs() < 1e-9),
            "{steps:?}"
        );
        // No change at all, or none left at the end: nothing to measure.
        assert_eq!(progress(&[None, None], 2), None);
        assert_eq!(
            progress(&[Some(0.5), Some(0.0), Some(0.0), Some(0.0), Some(0.0)], 5),
            None
        );
        assert_eq!(progress(&[], 0), None);
        assert_eq!(measures(&[FrameDot::default(); 3], 3).luminance, None);
        assert_eq!(super::luminance(&[], 0), None);
        // Steps after the judged frames do not count.
        let mut late = dissolve;
        late[17] = 0.1;
        let late = measures(&frames(&late), 15).luminance.expect("a change");
        assert!(
            (late.max_step - 1.0 / 15.0).abs() < 1e-9,
            "{}",
            late.max_step
        );
        assert!(late.steps[17].abs() > 0.8);
    }

    #[test]
    fn the_resolution_follows_the_rounding_noise() {
        // 100 footprint pixels: max(64, 16 * 0.5 * 10).
        assert!((resolution(100) - 80.0).abs() < 1e-9);
        assert!((resolution(4) - MIN_TOTAL).abs() < 1e-9);
        assert!((resolution(10_000) - 800.0).abs() < 1e-9);
        // The running mean takes the frames there are at the start.
        let mean = running_mean(&(0..20).map(f64::from).collect::<Vec<_>>());
        assert_eq!(mean[0], 0.0);
        assert!((mean[3] - 1.5).abs() < 1e-12);
        assert!((mean[19] - 11.5).abs() < 1e-12);
    }

    #[test]
    fn families_below_the_resolution_unfollowed_or_interfered_are_not_counted() {
        let watched = |dots: Vec<FrameDot>, footprint: usize, dropped: Option<Dropped>| Watched {
            id: FamilyId(7),
            parent: LodKey::new(3, cp_core::math::IVec3::new(1, 2, 3)),
            kind: FamilyKind::Split,
            start: 30,
            region: Rect {
                x0: 0,
                y0: 0,
                x1: 40,
                y1: 40,
            },
            last_level: 16,
            ended: Some(45),
            dropped,
            dots,
            footprint: (0..1_600).map(|i| i < footprint).collect(),
            levels: Vec::new(),
            finished: true,
        };
        // A ramp to `end` of a change of `change` (Σ G) over 100 pixels.
        let ramp = |end: f64, change: f64| -> Vec<FrameDot> {
            let mut shares: Vec<f64> = (1..=15).map(|k| end * f64::from(k) / 15.0).collect();
            shares.extend([end; 6]);
            shares
                .iter()
                .map(|&share| FrameDot {
                    fg: share * change * change / 100.0,
                    gg: change * change / 100.0,
                    f_sum: share * change,
                    g_sum: change,
                })
                .collect()
        };
        let measured = watched(ramp(0.9, -300.0), 100, None).finish(None);
        assert!(measured.measured(), "{measured:?}");
        assert!((measured.max_step().unwrap_or(1.0) - 1.0 / 15.0).abs() < 1e-9);
        assert_eq!(measured.ramp_frames, 15);
        // 1,600 footprint pixels need |Σ F| >= 16 * 0.5 * 40 = 320 at the end.
        let faint = watched(ramp(0.9, 300.0), 1_600, None).finish(None);
        assert_eq!(faint.dropped, Some(Dropped::BelowResolution));
        assert!(!faint.measured());
        let unfollowed = watched(ramp(0.2, 3_000.0), 100, None).finish(None);
        assert_eq!(unfollowed.dropped, Some(Dropped::NotFollowed));
        let interfered = watched(ramp(0.9, 300.0), 100, Some(Dropped::Interfered)).finish(None);
        assert_eq!(interfered.dropped, Some(Dropped::Interfered));
        let unfinished = watched(ramp(0.9, 300.0), 100, None).finish(Some(Dropped::Unfinished));
        assert_eq!(unfinished.dropped, Some(Dropped::Unfinished));
        let run = FadeRun {
            families: vec![measured, faint, unfollowed, interfered, unfinished],
            frames: 600,
            ..FadeRun::default()
        };
        let json = summary_json(&run);
        assert_eq!(json.at("families_picked").and_then(Json::as_i64), Some(5));
        assert_eq!(json.at("families_measured").and_then(Json::as_i64), Some(1));
        assert_eq!(json.at("below_resolution").and_then(Json::as_i64), Some(1));
        assert_eq!(
            json.at("dropped.not_followed").and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            json.at("dropped.interfered").and_then(Json::as_i64),
            Some(1)
        );
        assert_eq!(
            json.at("share_within_limit").and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(
            json.at("above_limit.families").and_then(Json::as_i64),
            Some(0)
        );
        assert_eq!(
            json.at("projection_max_step.share_within_limit")
                .and_then(Json::as_f64),
            Some(1.0)
        );
        assert_eq!(
            json.at("replays_identical").and_then(Json::as_bool),
            Some(true)
        );
        let entry = family_json(&run.families[0]);
        assert_eq!(entry.at("region.2").and_then(Json::as_i64), Some(40));
        assert_eq!(entry.at("dropped"), Some(&Json::Null));
        assert_eq!(entry.at("footprint_px").and_then(Json::as_i64), Some(100));
        assert!(
            entry
                .at("luminance.max_step")
                .and_then(Json::as_f64)
                .is_some_and(|step| (step - 1.0 / 15.0).abs() < 1e-9)
        );
        // Pooling another route's replay adds its families and counts; a divergence stays.
        let mut pooled = run;
        let other = FadeRun {
            families: vec![watched(ramp(0.9, -300.0), 100, None).finish(None)],
            frames: 400,
            candidates: 9,
            episodes: 2,
            stray_max: 70,
            diverged: Some(12),
            ..FadeRun::default()
        };
        pooled.absorb(other);
        pooled.absorb(FadeRun {
            diverged: Some(3),
            stray_max: 5,
            ..FadeRun::default()
        });
        assert_eq!(
            (
                pooled.families.len(),
                pooled.frames,
                pooled.candidates,
                pooled.episodes,
                pooled.stray_max,
                pooled.diverged
            ),
            (6, 1_000, 9, 2, 70, Some(12))
        );
        let json = summary_json(&pooled);
        assert_eq!(json.at("families_measured").and_then(Json::as_i64), Some(2));
        assert_eq!(
            json.at("replays_identical").and_then(Json::as_bool),
            Some(false)
        );
    }

    #[test]
    fn a_family_follows_its_ramp_and_notices_its_relatives() {
        let parent = LodKey::new(3, cp_core::math::IVec3::new(2, -1, 5));
        let info = |id: u64, parent: LodKey, level: u8| FamilyInfo {
            id: FamilyId(id),
            grid: cp_core::ids::GridId::Body(cp_core::ids::BodyId(1)),
            parent,
            kind: FamilyKind::Split,
            level,
            members: Vec::new(),
        };
        let mut family = Watched {
            id: FamilyId(9),
            parent,
            kind: FamilyKind::Split,
            start: 100,
            region: Rect {
                x0: 0,
                y0: 0,
                x1: 8,
                y1: 8,
            },
            last_level: 0,
            ended: None,
            dropped: None,
            dots: Vec::new(),
            footprint: vec![false; 64],
            levels: vec![0],
            finished: false,
        };
        // An unrelated family fades next to it: nothing happens.
        let neighbour = LodKey::new(3, cp_core::math::IVec3::new(3, -1, 5));
        family.observe(101, &[info(9, parent, 1), info(4, neighbour, 3)]);
        assert_eq!((family.dropped, family.ended), (None, None));
        assert_eq!(family.levels, vec![0, 1]);
        // Its ramp ends; the window runs on through the tail.
        family.observe(102, &[]);
        assert_eq!(family.ended, Some(102));
        assert!(!family.done(102 + TAIL_FRAMES - 2));
        assert!(family.done(102 + TAIL_FRAMES - 1));
        // A child that splits during the tail spoils the references.
        let child = parent.children()[3];
        family.observe(110, &[info(12, child, 0)]);
        assert_eq!(family.dropped, Some(Dropped::Interfered));
        // So does the grandparent merging, and a reversed ramp.
        let mut other = Watched {
            dropped: None,
            ended: None,
            ..family
        };
        let grandparent = parent.ancestor_at(5).expect("an ancestor");
        other.observe(111, &[info(9, parent, 4), info(13, grandparent, 16)]);
        assert_eq!(other.dropped, Some(Dropped::Interfered));
        let mut reversed = Watched {
            dropped: None,
            ended: None,
            last_level: 6,
            ..other
        };
        reversed.observe(112, &[info(9, parent, 5)]);
        assert_eq!(reversed.dropped, Some(Dropped::Reversed));
    }

    #[test]
    fn screen_rects_follow_the_projected_box() {
        let camera = Camera::look_at(DVec3::ZERO, DVec3::NEG_Z, DVec3::Y, 1.0);
        let size = (200, 100);
        // A box straight ahead: around the image centre.
        let ahead = DAabb::new(DVec3::new(-1.0, -1.0, -11.0), DVec3::new(1.0, 1.0, -9.0));
        let rect = screen_rect(&camera, size, &ahead, 0.0).expect("in view");
        assert!(
            rect.x0 < 100 && rect.x1 > 100 && rect.y0 < 50 && rect.y1 > 50,
            "{rect:?}"
        );
        let wide = screen_rect(&camera, size, &ahead, 4.0).expect("in view");
        assert_eq!((wide.x0 + 4, wide.y0 + 4), (rect.x0, rect.y0));
        // Behind the camera: not in view; around it: the whole image.
        let behind = DAabb::new(DVec3::new(-1.0, -1.0, 9.0), DVec3::new(1.0, 1.0, 11.0));
        assert_eq!(screen_rect(&camera, size, &behind, 0.0), None);
        let around = DAabb::new(DVec3::splat(-5.0), DVec3::splat(5.0));
        assert_eq!(
            screen_rect(&camera, size, &around, 0.0),
            Some(Rect {
                x0: 0,
                y0: 0,
                x1: 200,
                y1: 100
            })
        );
        let a = Rect {
            x0: 0,
            y0: 0,
            x1: 10,
            y1: 10,
        };
        let b = Rect {
            x0: 10,
            y0: 0,
            x1: 20,
            y1: 5,
        };
        assert!(!a.overlaps(&b) && a.overlaps(&a.union(&b)));
        assert_eq!(a.union(&b).area(), 200);
        assert!(a.contains(9, 9) && !a.contains(10, 0));
    }

    #[test]
    fn region_dots_project_the_shown_change_on_the_whole_change() {
        assert_eq!(luma(&[0, 0, 0, 255]), 0.0);
        assert!((luma(&[255, 255, 255, 0]) - 255.0).abs() < 1e-9);
        assert!((luma(&[0, 255, 0, 255]) - 0.7152 * 255.0).abs() < 1e-9);
        let image = |values: [u8; 4]| RgbaImage {
            width: 2,
            height: 2,
            pixels: values.iter().flat_map(|&v| [v, v, v, 255]).collect(),
            srgb: true,
        };
        // The start state 10 everywhere; the end state brighter by 8 in the right column; the
        // fade shows half of it.
        let (p, c) = (image([10, 10, 10, 10]), image([10, 18, 10, 18]));
        let (t, r) = (image([10, 14, 10, 14]), image([10, 10, 10, 10]));
        let right = Rect {
            x0: 1,
            y0: 0,
            x1: 2,
            y1: 2,
        };
        let mut footprint = vec![false; 2];
        let dot = region_dot([&t, &r, &p, &c], &right, &mut footprint);
        assert!((dot.gg - 128.0).abs() < 1e-9, "{dot:?}");
        assert!((dot.share().unwrap_or(0.0) - 0.5).abs() < 1e-9);
        assert!((dot.g_sum - 16.0).abs() < 1e-9 && (dot.f_sum - 8.0).abs() < 1e-9);
        assert_eq!(footprint, vec![true, true]);
        let left = Rect {
            x1: 1,
            x0: 0,
            ..right
        };
        let mut footprint = vec![false; 2];
        let dot = region_dot([&t, &r, &p, &c], &left, &mut footprint);
        assert_eq!(dot, FrameDot::default());
        assert_eq!(dot.share(), None);
        assert_eq!(footprint, vec![false, false]);
        assert!(equal_over(&t, &r, &left) && !equal_over(&t, &r, &right));
        assert_eq!(stray_pixels(&t, &r, &[]), 2);
        assert_eq!(stray_pixels(&t, &r, &[right]), 0);
    }
}
