//! Overlays use the same unjittered, f64 display camera as the terrain and star pass.
mod guides;
use super::{MapFocus, MapState, UniverseCamera};
use cp_core::{
    frames::BodyFrame,
    math::{DVec2, DVec3},
    time::Tick,
};
use cp_render::{
    map::{MapFrame, MapLine},
    overlay::{Overlay, OverlayColor},
};
use cp_universe::{Conic, PARSEC, RefFrame, Scene, SkyStar, SoiTable, SystemDef};
pub(super) use guides::{GuideBook, separate_moons};

pub(super) struct MapView<'a> {
    pub sys: &'a SystemDef,
    pub frames: &'a [BodyFrame],
    pub camera: UniverseCamera,
    pub size: (u32, u32),
}
impl MapView<'_> {
    fn relative(&self, p: DVec3) -> DVec3 {
        self.sys
            .ref_frame(self.camera.frame, self.frames)
            .point_to_body(p)
            - self.camera.position
    }
    fn focal(&self) -> f64 {
        f64::from(self.size.1) / (2.0 * (self.camera.fov_y / 2.0).tan())
    }
    fn project(&self, p: DVec3) -> Option<DVec2> {
        let v = self.camera.orientation.conjugate() * self.relative(p);
        if v.z >= -0.1 {
            return None;
        }
        let xy = DVec2::new(0.5 * f64::from(self.size.0), 0.5 * f64::from(self.size.1))
            + DVec2::new(v.x, -v.y) * (self.focal() / -v.z);
        (xy.x >= 0.0
            && xy.y >= 0.0
            && xy.x < f64::from(self.size.0)
            && xy.y < f64::from(self.size.1))
        .then_some(xy)
    }
    /// The map's lines and markers. `tints` colours each body's marker (by body index; a body
    /// without one keeps the neutral marker colour).
    #[allow(clippy::too_many_arguments)] // the map's inputs, as the frame has them
    pub fn overlays(
        &self,
        state: &MapState,
        orbit_paths: &[Vec<DVec3>],
        soi: &SoiTable,
        scene: Scene,
        eye: UniverseCamera,
        tick: Tick,
        tints: &[[f32; 3]],
    ) -> MapFrame {
        let mut out = state.overlay(
            self.sys,
            orbit_paths,
            self.frames,
            self.camera,
            self.size.1,
            tints,
        );
        if state.distance_m > 1e12 {
            return out;
        }
        for e in soi.entries() {
            let frame = self.frames[e.body.index()];
            let px =
                2.0 * e.radius * self.focal() / self.relative(frame.position).length().max(1.0);
            if !(8.0..2.0 * f64::from(self.size.1)).contains(&px) {
                continue;
            }
            let points = (0..=128)
                .map(|i| {
                    let (s, c) = (std::f64::consts::TAU * f64::from(i) / 128.0).sin_cos();
                    self.relative(frame.position + DVec3::new(c, 0.0, s) * e.radius)
                })
                .collect();
            out.lines.push(MapLine {
                points,
                rgba: SOI_RGBA,
                dashed: true,
            });
        }
        let centre = soi.centre(scene);
        if state.distance_m < 20.0 * self.sys.body(centre).reference_radius() {
            return out;
        }
        let e = eye.in_frame(RefFrame::Inertial(centre), self.sys, self.frames);
        if let Ok(c) = Conic::from_state(soi.conic_mu(scene), tick, e.position, e.velocity) {
            let mut curve = Vec::new();
            let span = c
                .period()
                .unwrap_or_else(|| state.distance_m / e.velocity.length().max(1.0))
                .min(86400.0);
            c.sample(0.0, span, 128, &mut curve);
            let points = curve
                .into_iter()
                .take_while(|p| {
                    p.is_finite() && p.length() > self.sys.body(centre).reference_radius()
                })
                .map(|p| self.relative(self.frames[centre.index()].position + p))
                .collect();
            out.lines.push(MapLine {
                points,
                rgba: OWN_ORBIT_RGBA,
                dashed: true,
            });
        }
        out
    }
    /// The bitmap font is eight pixels high at scale one. Leave compact
    /// windows at native size, and use whole pixel steps on larger targets.
    fn label_scale(&self) -> u32 {
        if self.size.0 >= 1440 && self.size.1 >= 900 {
            2
        } else {
            1
        }
    }
    /// The labels of one frame placed afresh ([`Self::placed_labels`]) and the scale bar.
    pub fn labels(&self, state: &MapState, overlay: &mut Overlay) {
        let placed = self.placed_labels(state);
        for l in &placed {
            draw_leader(overlay, l.leader, 1.0);
        }
        for l in placed {
            draw_label(overlay, l.text, l.scale, l.x, l.y, 1.0);
        }
        self.scale_bar(state, overlay);
    }
    fn scale_layout(&self, state: &MapState) -> ScaleBar {
        let per_px = state.distance_m / self.focal();
        let (metres, text) = scale_bar(per_px * 120.0);
        let scale = self.label_scale();
        let label = Overlay::measure(&text, scale);
        let length = (metres / per_px).round().max(1.0) as u32;
        let y = self.size.1.saturating_sub(12) as i32;
        ScaleBar {
            text,
            scale,
            length,
            y,
            top: y - label.height as i32 - 3,
            right: 12 + length.max(label.width) as i32,
        }
    }
    /// The scale bar at the bottom left.
    pub fn scale_bar(&self, state: &MapState, overlay: &mut Overlay) {
        let bar = self.scale_layout(state);
        overlay.rect(12, bar.y, bar.length, 2, OverlayColor::WHITE);
        overlay.text(12, bar.top, bar.scale, OverlayColor::WHITE, &bar.text);
    }
    pub fn pick<'a>(
        &self,
        state: &MapState,
        stars: &'a [SkyStar],
        xy: DVec2,
    ) -> Option<(&'a SkyStar, f64)> {
        let place = self.sys.placement()?;
        let limit = 6.5 + 2.5 * (1.0 + state.distance_m / PARSEC).log10();
        if state.distance_m >= 300.0 * PARSEC {
            return None;
        }
        stars
            .iter()
            .filter(|s| s.magnitude <= limit)
            .filter_map(|s| {
                let p = place.direction_from_galaxy(s.direction) * s.distance;
                Some((
                    self.project(p)?.distance_squared(xy),
                    s,
                    self.relative(p).length(),
                ))
            })
            .filter(|(d, _, _)| *d <= 64.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, s, d)| (s, d))
    }
}

/// A map label as [`MapView::labels`] draws it: the system-frame point it names, the top left
/// corner of its one-line panel and, when the panel stands off its anchor to stay clear of other
/// labels, points and rings, the leader line from the anchor's pixel to the panel.
pub(super) struct PlacedLabel<'a> {
    pub anchor: DVec3,
    pub x: i32,
    pub y: i32,
    pub text: &'a str,
    scale: u32,
    pub leader: Option<[(i32, i32); 2]>,
}
impl PlacedLabel<'_> {
    pub fn size(&self) -> (i32, i32) {
        panel_size(self.text, self.scale)
    }
}

/// Geometry shared by the overlay and label placement.
struct ScaleBar {
    text: String,
    scale: u32,
    length: u32,
    y: i32,
    top: i32,
    right: i32,
}

impl ScaleBar {
    fn overlaps(&self, x: i32, y: i32, w: i32, h: i32) -> bool {
        x < self.right && x + w > 12 && y < self.y + 2 && y + h > self.top
    }
}

/// Match Overlay::text_panel's two font pixels on each side.
fn panel_size(text: &str, scale: u32) -> (i32, i32) {
    let extent = Overlay::measure(text, scale);
    (
        (extent.width + 4 * scale) as i32,
        (extent.height + 4 * scale) as i32,
    )
}

/// The pixels of a leader line, one per step of its longer axis (none without one).
pub(super) fn leader_pixels(leader: Option<[(i32, i32); 2]>) -> Vec<(i32, i32)> {
    let Some([(x0, y0), (x1, y1)]) = leader else {
        return Vec::new();
    };
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    (0..=steps)
        .map(|i| {
            let t = f64::from(i) / f64::from(steps);
            (
                (f64::from(x0) + t * f64::from(x1 - x0)).round() as i32,
                (f64::from(y0) + t * f64::from(y1 - y0)).round() as i32,
            )
        })
        .collect()
}

fn faded(color: OverlayColor, alpha: f32) -> OverlayColor {
    let [r, g, b, a] = color.0;
    OverlayColor([
        r,
        g,
        b,
        (f32::from(a) * alpha.clamp(0.0, 1.0)).round() as u8,
    ])
}

fn draw_leader(overlay: &mut Overlay, leader: Option<[(i32, i32); 2]>, alpha: f32) {
    for (px, py) in leader_pixels(leader) {
        overlay.rect(px, py, 1, 1, faded(LEADER_COLOR, alpha));
    }
}

/// Paint all panels after the leaders, including the two placements of a fading label.
fn draw_label(overlay: &mut Overlay, text: &str, scale: u32, x: i32, y: i32, alpha: f32) {
    overlay.text_panel(
        x,
        y,
        scale,
        &[text],
        faded(OverlayColor::WHITE, alpha),
        faded(OverlayColor::PANEL, alpha),
    );
}

/// How many placements [`candidate`] knows: eight beside the anchor, then 32 on leader lines.
const CANDIDATES: usize = 40;
/// The placements beside the anchor among [`CANDIDATES`].
const BESIDE: usize = 8;

/// Placement `index` of a label whose anchor lies at pixel `(ax, ay)` and whose panel measures
/// `(pw, ph)`: the panel's top left corner and its leader line. Beside the anchor first (right,
/// left, raised and lowered), then above and below (0–7); then off the anchor on a leader line,
/// eight directions, farther out step by step (8–39), the panel's corner or edge nearest the
/// anchor at the offset.
fn candidate(
    index: usize,
    (ax, ay): (i32, i32),
    (pw, ph): (i32, i32),
) -> (i32, i32, Option<[(i32, i32); 2]>) {
    if index < BESIDE {
        let (x, y) = [
            (ax + 6, ay - ph / 2),
            (ax - 6 - pw, ay - ph / 2),
            (ax + 6, ay - ph - 2),
            (ax + 6, ay + 3),
            (ax - 6 - pw, ay - ph - 2),
            (ax - 6 - pw, ay + 3),
            (ax - pw / 2, ay - ph - 6),
            (ax - pw / 2, ay + 6),
        ][index];
        return (x, y, None);
    }
    let j = index - BESIDE;
    let reach = [22, 36, 52, 72][j / 8];
    let (s, c) = (f64::from((j % 8) as u32) * std::f64::consts::FRAC_PI_4).sin_cos();
    let (dx, dy) = ((f64::from(reach) * c) as i32, (f64::from(reach) * s) as i32);
    let x = ax + dx
        - if dx < 0 {
            pw
        } else if dx == 0 {
            pw / 2
        } else {
            0
        };
    let y = ay + dy
        - if dy < 0 {
            ph
        } else if dy == 0 {
            ph / 2
        } else {
            0
        };
    let end = (ax.clamp(x, x + pw - 1), ay.clamp(y, y + ph - 1));
    (x, y, Some([(ax, ay), end]))
}

/// A label as a frame draws it ([`LabelLayout`]): its placement ([`candidate`]'s index and the
/// result) and its opacity, 1 except while the label changes its placement.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DrawnLabel {
    pub anchor: DVec3,
    pub candidate: usize,
    pub x: i32,
    pub y: i32,
    pub text: String,
    scale: u32,
    pub leader: Option<[(i32, i32); 2]>,
    pub alpha: f32,
}
impl DrawnLabel {
    /// Actual background rectangle, also for the scene-depth stamp (L27).
    pub fn size(&self) -> (i32, i32) {
        panel_size(&self.text, self.scale)
    }
    /// The pixels of the leader line, including the player's diamond when present.
    pub fn leader_pixels(&self) -> Vec<(i32, i32)> {
        let mut pixels = leader_pixels(self.leader);
        guides::diamond_strokes(self, |x, y| pixels.extend([(x, y), (x + 1, y)]));
        pixels
    }
}

/// How long (s) a label's placement must stay blocked before the label moves (beauty round 2,
/// O3): a few frames of overlap do not move it.
const LABEL_BLOCKED_S: f64 = 0.1;
/// The least time (s) between two changes of one label's placement.
const LABEL_HOLD_S: f64 = 1.0;
/// How long (s) a label's change of placement cross-fades: the old placement fades out while
/// the new one fades in.
const LABEL_FADE_S: f64 = 0.25;
/// The room (px) a label that has to move looks for around its new placement, beyond the
/// margins of [`MapView::placed_labels`]' test.
const LABEL_ROOM_PX: i32 = 12;
/// The opacity of a label whose placement is blocked while it may not move yet: it stays but
/// recedes behind the labels and points it overlaps.
const LABEL_BLOCKED_ALPHA: f32 = 0.3;
/// How long (s) a label takes to recede when blocked and to return when free.
const LABEL_RECEDE_S: f64 = 0.1;

/// One label's placement over frames.
#[derive(Clone, Copy, Debug)]
struct HeldLabel {
    candidate: usize,
    /// How long the placement has been blocked without a break.
    blocked: f64,
    /// Time since the label last changed its placement ([`LABEL_HOLD_S`] when it appears).
    since: f64,
    /// The placement it is leaving, how far the cross-fade has come (s) and how far the label had
    /// receded when it left.
    leaving: Option<(usize, f64, f64)>,
    /// E5 only. Elapsed time at the last clear position before a blocked move.
    stopped_at: Option<f64>,
    /// How long the label has not been drawn (its anchor outside the frame).
    absent: f64,
    /// How far the label has receded while blocked: 0 drawn fully, 1 at [`LABEL_BLOCKED_ALPHA`].
    receded: f64,
}

/// The map labels' placements from frame to frame (beauty round 2, O3): a label keeps the
/// placement of the last frame while it stays free ([`MapView::placed_labels`]' test), and
/// takes the first free placement only after its own has been blocked for [`LABEL_BLOCKED_S`],
/// at most once in [`LABEL_HOLD_S`]; the change cross-fades over [`LABEL_FADE_S`]. While a
/// blocked label may not move yet it recedes to [`LABEL_BLOCKED_ALPHA`] over [`LABEL_RECEDE_S`],
/// so two fully drawn labels overlap at most that long. Each drawn panel and leader line moves
/// with its anchor. A label that is not drawn keeps its placement for [`LABEL_HOLD_S`], then
/// forgets it.
#[derive(Default)]
pub(crate) struct LabelLayout {
    english: bool,
    held: std::collections::BTreeMap<String, HeldLabel>,
    drawn: Vec<DrawnLabel>,
}
impl LabelLayout {
    /// Translate before measuring the text so leader lines and panels use its real width.
    pub(super) fn in_game() -> Self {
        Self {
            english: true,
            ..Default::default()
        }
    }
    /// Forgets every placement (the map closed).
    pub fn clear(&mut self) {
        self.held.clear();
        self.drawn.clear();
    }
    /// The labels of the last [`Self::update`], as the frame draws them.
    pub fn drawn(&self) -> &[DrawnLabel] {
        &self.drawn
    }
    /// Places the labels of one frame `dt` seconds after the last.
    pub fn update(&mut self, view: &MapView, state: &MapState, dt: f64) {
        let dt = dt.max(0.0);
        let mut next = std::collections::BTreeMap::new();
        let mut leaving = Vec::new();
        let mut chosen = Vec::new();
        let placed = view.arrange(state, self.english, |text, keep, free| {
            let count = if keep { CANDIDATES } else { 1 };
            let first = (0..count).find(|&i| free(i, 0));
            let Some(held) = self.held.get(text) else {
                // A new label takes its first free placement at once.
                let first = first.or(keep.then_some(0))?;
                next.insert(
                    text.to_owned(),
                    HeldLabel {
                        candidate: first,
                        blocked: 0.0,
                        // A label that has just appeared may move once its place is blocked.
                        since: LABEL_HOLD_S,
                        leaving: None,
                        stopped_at: None,
                        absent: 0.0,
                        receded: 0.0,
                    },
                );
                chosen.push(first);
                return Some(first);
            };
            let mut held = *held;
            held.since += dt;
            held.absent = 0.0;
            held.leaving = held
                .leaving
                .map(|(c, t, r)| (c, t + dt, r))
                .filter(|&(_, t, _)| t < LABEL_FADE_S);
            let step = dt / LABEL_RECEDE_S;
            if free(held.candidate, 0) {
                held.blocked = 0.0;
                held.receded = (held.receded - step).max(0.0);
            } else {
                held.blocked += dt;
                // A label that moves takes a placement with room to spare where it has one, so
                // that it stays free for longer.
                let roomy = (0..count).find(|&i| free(i, LABEL_ROOM_PX)).or(first);
                if held.blocked >= LABEL_BLOCKED_S
                    && held.since >= LABEL_HOLD_S
                    && let Some(to) = roomy.filter(|&c| c != held.candidate)
                {
                    held.leaving = Some((held.candidate, 0.0, held.receded));
                    held.stopped_at = None;
                    held.candidate = to;
                    held.blocked = 0.0;
                    held.since = 0.0;
                    held.receded = 0.0;
                } else if !keep && held.blocked >= LABEL_BLOCKED_S && held.since >= LABEL_HOLD_S {
                    // A moon's label that has no free place leaves (it has no leader line).
                    return None;
                } else {
                    held.receded = (held.receded + step).min(1.0);
                }
            }
            if let Some((c, t, r)) = held.leaving {
                leaving.push((text.to_owned(), c, t, r));
            }
            next.insert(text.to_owned(), held);
            chosen.push(held.candidate);
            Some(held.candidate)
        });
        let opacity = |text: &str| {
            next.get(text).map_or(1.0, |h: &HeldLabel| {
                1.0 - (1.0 - LABEL_BLOCKED_ALPHA) * h.receded as f32
            })
        };
        self.drawn.clear();
        for (l, &index) in placed.iter().zip(&chosen) {
            let fading = leaving.iter().find(|(text, _, _, _)| text == l.text);
            let blend = fading.map_or(1.0, |&(_, _, t, _)| {
                super::smooth(0., LABEL_FADE_S, t) as f32
            });
            let alpha = blend * opacity(l.text);
            if let Some(&(_, old, _, receded)) = fading
                && let Some(p) = view.project(l.anchor)
            {
                let (pw, ph) = l.size();
                let (x, y, leader) =
                    candidate(old, (p.x.round() as i32, p.y.round() as i32), (pw, ph));
                self.drawn.push(DrawnLabel {
                    anchor: l.anchor,
                    candidate: old,
                    x,
                    y,
                    text: l.text.to_owned(),
                    scale: l.scale,
                    leader,
                    alpha: (1.0 - blend) * (1.0 - (1.0 - LABEL_BLOCKED_ALPHA) * receded as f32),
                });
            }
            self.drawn.push(DrawnLabel {
                anchor: l.anchor,
                candidate: index,
                x: l.x,
                y: l.y,
                text: l.text.to_owned(),
                scale: l.scale,
                leader: l.leader,
                alpha,
            });
        }
        // Labels not drawn this frame keep their placement for a while.
        for (text, held) in &self.held {
            if !next.contains_key(text) && held.absent + dt < LABEL_HOLD_S {
                next.insert(
                    text.clone(),
                    HeldLabel {
                        since: held.since + dt,
                        absent: held.absent + dt,
                        blocked: 0.0,
                        leaving: None,
                        ..*held
                    },
                );
            }
        }
        self.held = next;
        if self.english && !leaving.is_empty() {
            self.move_panels(view, state, dt);
        }
    }

    // UNIVERSUM §7.2 keeps the original two-panel cross-fade for the E4
    // reference. E5 uses its same two anchor-relative endpoints and 0.25 s
    // clock, but emits only one panel. Both drawing and U19/L27 consume this
    // final list, including the interpolated leader and its anchor depth.
    fn move_panels(&mut self, view: &MapView, state: &MapState, dt: f64) {
        let mut i = 0;
        while i + 1 < self.drawn.len() {
            let source = &self.drawn[i];
            let destination = &self.drawn[i + 1];
            if source.text != destination.text || source.anchor != destination.anchor {
                i += 1;
                continue;
            }
            let Some(held) = self.held.get_mut(&source.text) else {
                i += 1;
                continue;
            };
            let Some((_, elapsed, receded)) = held.leaving else {
                i += 1;
                continue;
            };
            let old = self.drawn.remove(i);
            let target = &self.drawn[i];
            let clear =
                held.stopped_at.is_none() && view.slide_clear(state, &old, target, &self.drawn);
            let (fraction, visibility) = label_motion(&mut held.stopped_at, elapsed, dt, clear);
            let target = &mut self.drawn[i];
            let source_alpha = 1. - (1. - LABEL_BLOCKED_ALPHA) * receded as f32;
            let end_alpha = 1. - (1. - LABEL_BLOCKED_ALPHA) * held.receded as f32;
            target.alpha =
                (source_alpha + (end_alpha - source_alpha) * fraction as f32) * visibility;
            if fraction < 1. {
                let offset = |a: i32, b: i32| a + (f64::from(b - a) * fraction).round() as i32;
                target.x = offset(old.x, target.x);
                target.y = offset(old.y, target.y);
                if fraction == 0. {
                    target.candidate = old.candidate;
                    target.leader = old.leader;
                } else if let Some([start, _]) = target.leader.or(old.leader) {
                    let (w, h) = target.size();
                    let end = (
                        start.0.clamp(target.x, target.x + w - 1),
                        start.1.clamp(target.y, target.y + h - 1),
                    );
                    target.leader = Some([start, end]);
                }
            }
            i += 1;
        }
        // A completely transparent panel has no pixels to stamp.
        self.drawn.retain(|l| (255. * l.alpha).round() > 0.);
    }
    /// Each label's placement, by text.
    #[cfg(test)]
    fn placements(&self) -> Vec<(String, usize)> {
        self.held
            .iter()
            .map(|(text, held)| (text.clone(), held.candidate))
            .collect()
    }
    /// Draws the labels of the last [`Self::update`] and the scale bar.
    pub fn draw(&self, view: &MapView, state: &MapState, overlay: &mut Overlay) {
        for l in &self.drawn {
            draw_leader(overlay, l.leader, l.alpha);
            guides::player_diamond(overlay, l);
        }
        for l in &self.drawn {
            draw_label(overlay, &l.text, l.scale, l.x, l.y, l.alpha);
        }
        view.scale_bar(state, overlay);
    }
}

// Once an obstacle enters the path, finish by fading out at the last
// position and in at the destination. A moving obstacle cannot restart the
// slide or reset its clock. At the position switch the opacity is zero.
fn label_motion(stopped_at: &mut Option<f64>, elapsed: f64, dt: f64, clear: bool) -> (f64, f32) {
    if !clear {
        stopped_at.get_or_insert((elapsed - dt).max(0.));
    }
    let progress = |t| super::smooth(0., LABEL_FADE_S, t);
    let Some(start) = *stopped_at else {
        return (progress(elapsed), 1.);
    };
    let switch = (start + LABEL_FADE_S) * 0.5;
    if elapsed < switch {
        (
            progress(start),
            1. - super::smooth(start, switch, elapsed) as f32,
        )
    } else {
        (1., super::smooth(switch, LABEL_FADE_S, elapsed) as f32)
    }
}

/// The colour of a label's leader line.
const LEADER_COLOR: OverlayColor = OverlayColor([200, 200, 200, 200]);
/// The map's line kinds in plain colours that tell them apart (beauty round 1): the planets'
/// orbits blue-grey (`map.rs`), spheres of influence a dashed muted green, the player's own conic
/// a dashed orange.
pub(super) const SOI_RGBA: [f32; 4] = [0.46, 0.72, 0.40, 0.55];
/// See [`SOI_RGBA`].
pub(super) const OWN_ORBIT_RGBA: [f32; 4] = [0.95, 0.62, 0.22, 0.9];

/// The scale bar for about `target` metres: the largest length of 1, 2 or 5 times a power of ten
/// in the unit its range takes (m, km, AU, pc, kpc) that is not longer, and its text with at
/// most three digits before a thin-space thousands separator (beauty round 1: "10000.00 km" read
/// as 10,000 km and "10000000000000.00 km" as 0.3 pc).
pub(super) fn scale_bar(target: f64) -> (f64, String) {
    const AU: f64 = 149_597_870_700.0;
    let (unit, name) = if target < 1e3 {
        (1.0, "m")
    } else if target < 1e9 {
        (1e3, "km")
    } else if target < 1e15 {
        (AU, "AU")
    } else if target < 1e3 * PARSEC {
        (PARSEC, "pc")
    } else {
        (1e3 * PARSEC, "kpc")
    };
    let value = target / unit;
    let power = 10f64.powf(value.log10().floor());
    let step = [5.0, 2.0, 1.0]
        .into_iter()
        .map(|m| m * power)
        .find(|v| *v <= value * (1.0 + 1e-12))
        .unwrap_or(power);
    let text = if step >= 1.0 {
        let digits = format!("{}", step.round() as u64);
        let mut grouped = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                grouped.push(' ');
            }
            grouped.push(c);
        }
        grouped
    } else {
        let decimals = (-step.log10()).ceil() as usize;
        format!("{step:.decimals$}")
    };
    (step * unit, format!("{text} {name}"))
}

impl<'a> MapView<'a> {
    // A conservative swept rectangle prevents tunnelling during a fast zoom.
    // Use actual panel bounds here: a lost placement margin alone may trigger
    // a move even though the bitmap can still travel without covering a point.
    fn slide_clear(
        &self,
        state: &MapState,
        from: &DrawnLabel,
        to: &DrawnLabel,
        labels: &[DrawnLabel],
    ) -> bool {
        let (w, h) = to.size();
        let (x, y) = (from.x.min(to.x), from.y.min(to.y));
        let (right, bottom) = (from.x.max(to.x) + w, from.y.max(to.y) + h);
        if x < 0
            || y < 0
            || right > self.size.0 as i32
            || bottom > self.size.1 as i32
            || self
                .scale_layout(state)
                .overlaps(x, y, right - x, bottom - y)
            || labels.iter().any(|other| {
                let (ow, oh) = other.size();
                other.text != to.text
                    && other.x < right
                    && other.x + ow > x
                    && other.y < bottom
                    && other.y + oh > y
            })
        {
            return false;
        }
        let lo = DVec2::new(f64::from(x), f64::from(y));
        let hi = DVec2::new(f64::from(right), f64::from(bottom));
        let near = |p: DVec2| p.distance(p.clamp(lo, hi));
        if state.distance_m > 1e12 {
            return self.project(DVec3::ZERO).is_none_or(|p| near(p) > 16.);
        }
        for id in self.sys.ids() {
            let sun = id == self.sys.root();
            if (sun || state.distance_m > 20. * self.sys.body(id).reference_radius())
                && let Some(p) = self.project(self.frames[id.index()].position)
                && near(p) <= if sun { 16. } else { 4. }
            {
                return false;
            }
        }
        for entry in SoiTable::new(self.sys).entries() {
            let position = self.frames[entry.body.index()].position;
            let r = entry.radius * self.focal() / self.relative(position).length().max(1.);
            if (4.0..f64::from(self.size.1)).contains(&r)
                && let Some(p) = self.project(position)
                && near(p) <= r + 2.
                && (lo - p).abs().max((hi - p).abs()).length() >= r - 2.
            {
                return false;
            }
        }
        true
    }

    /// The labels [`Self::labels`] draws, decluttered in priority order: focus, the star and the
    /// planets, then moons. A label goes right of its anchor; where that panel would overlap an
    /// earlier label, another body's point or its sphere-of-influence ring, it tries the other
    /// sides and then stands off on a leader line. Every planet and the star keep their label;
    /// a moon's label that does not fit right of its anchor is dropped. The candidate order is
    /// fixed, so a label keeps its place while the view does not change. Frames keep each
    /// label's placement over time through [`LabelLayout`].
    pub fn placed_labels(&self, state: &MapState) -> Vec<PlacedLabel<'a>> {
        self.arrange(state, false, |_, keep, free| {
            let count = if keep { CANDIDATES } else { 1 };
            // Nowhere free: right of the anchor all the same.
            (0..count).find(|&i| free(i, 0)).or(keep.then_some(0))
        })
    }
    /// The labels in priority order, each at the placement `pick` chooses: it gets the label's
    /// text, whether the label must stay (the focus, the star and the planets; a moon's label
    /// may only stand right of its anchor, placement 0, or be dropped) and the test whether a
    /// placement of [`candidate`] is free of the labels placed before it, the other bodies'
    /// points and their rings; `None` drops the label.
    pub(super) fn arrange(
        &self,
        state: &MapState,
        english: bool,
        mut pick: impl FnMut(&'a str, bool, &dyn Fn(usize, i32) -> bool) -> Option<usize>,
    ) -> Vec<PlacedLabel<'a>> {
        let sys: &'a SystemDef = self.sys;
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        // Points and rings the labels must leave visible.
        let mut points: Vec<(cp_core::ids::BodyId, DVec2)> = Vec::new();
        let mut rings: Vec<(cp_core::ids::BodyId, DVec2, f64)> = Vec::new();
        if state.distance_m <= 1e12 {
            for id in sys.ids() {
                let position = self.frames[id.index()].position;
                if (id == sys.root() || state.distance_m > 20.0 * sys.body(id).reference_radius())
                    && let Some(p) = self.project(position)
                {
                    points.push((id, p));
                }
            }
            for e in SoiTable::new(sys).entries() {
                let position = self.frames[e.body.index()].position;
                let px = 2.0 * e.radius * self.focal() / self.relative(position).length().max(1.0);
                if (8.0..2.0 * f64::from(self.size.1)).contains(&px)
                    && let Some(p) = self.project(position)
                {
                    rings.push((e.body, p, 0.5 * px));
                }
            }
        } else if let Some(p) = self.project(DVec3::ZERO) {
            // The system marker replaces the individual bodies on the star map.
            points.push((sys.root(), p));
        }
        let bar = self.scale_layout(state);
        let mut placed: Vec<PlacedLabel<'a>> = Vec::new();
        let mut label =
            |anchor: DVec3, text: &'a str, body: Option<cp_core::ids::BodyId>, keep: bool| {
                let Some(p) = self.project(anchor) else {
                    return;
                };
                let scale = self.label_scale();
                let (pw, ph) = panel_size(text, scale);
                let (ax, ay) = (p.x.round() as i32, p.y.round() as i32);
                let chosen = {
                    let free = |index: usize, margin: i32| {
                        let (x, y, _) = candidate(index, (ax, ay), (pw, ph));
                        if x < margin || y < margin || x + pw + margin > w || y + ph + margin > h {
                            return false;
                        }
                        let (x, y, pw, ph) =
                            (x - margin, y - margin, pw + 2 * margin, ph + 2 * margin);
                        if bar.overlaps(x - 2, y - 2, pw + 4, ph + 4) {
                            return false;
                        }
                        let (lo, hi) = (
                            DVec2::new(f64::from(x - 2), f64::from(y - 2)),
                            DVec2::new(f64::from(x + pw + 2), f64::from(y + ph + 2)),
                        );
                        let nearest = |c: DVec2| c.clamp(lo, hi).distance(c);
                        let farthest = |c: DVec2| {
                            [lo, hi, DVec2::new(lo.x, hi.y), DVec2::new(hi.x, lo.y)]
                                .into_iter()
                                .map(|q| q.distance(c))
                                .fold(0.0, f64::max)
                        };
                        placed.iter().all(|l| {
                            let (lw, lh) = l.size();
                            x + pw + 2 <= l.x
                                || l.x + lw + 2 <= x
                                || y + ph + 2 <= l.y
                                || l.y + lh + 2 <= y
                        }) && points.iter().all(|&(id, c)| {
                            // The sun's splat extends 16 px. Even its own panel
                            // must stay clear of that light (O6).
                            if id == sys.root() {
                                nearest(c) > 16.0
                            } else {
                                Some(id) == body || nearest(c) > 4.0
                            }
                        }) && rings.iter().all(|&(id, c, r)| {
                            Some(id) == body || nearest(c) > r + 2.0 || farthest(c) < r - 2.0
                        })
                    };
                    pick(text, keep, &free)
                };
                if let Some(index) = chosen {
                    let (x, y, leader) = candidate(index, (ax, ay), (pw, ph));
                    placed.push(PlacedLabel {
                        anchor,
                        x,
                        y,
                        text,
                        scale,
                        leader,
                    });
                }
            };
        if state.distance_m <= 1e12 {
            let mut bodies = sys.ids().collect::<Vec<_>>();
            let focus = match state.focus {
                MapFocus::Body(b) | MapFocus::BodySurface(b, _) => Some(b),
                _ => None,
            };
            let major =
                |b: cp_core::ids::BodyId| b == sys.root() || sys.body(b).parent == Some(sys.root());
            bodies.sort_by_key(|b| (Some(*b) != focus, !major(*b), *b));
            for b in bodies {
                if Some(b) == focus || state.distance_m >= 20.0 * sys.body(b).reference_radius() {
                    label(
                        self.frames[b.index()].position,
                        if english {
                            super::hud::name(&sys.body(b).key, &sys.body(b).display_name)
                        } else {
                            &sys.body(b).display_name
                        },
                        Some(b),
                        Some(b) == focus || major(b),
                    );
                }
            }
        } else {
            label(
                DVec3::ZERO,
                if state.distance_m >= 1000.0 * PARSEC {
                    if english {
                        "You are here"
                    } else {
                        "Du bist hier"
                    }
                } else if english {
                    super::hud::name(sys.key(), sys.display_name())
                } else {
                    sys.display_name()
                },
                None,
                true,
            );
        }
        placed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::universe::camera::look;
    use cp_universe::SimTime;

    #[test]
    fn in_game_english_labels_fit_the_map_and_keep_the_source_keys() {
        let (sys, home) = crate::universe::tests::home();
        assert_eq!(
            super::super::hud::name(sys.key(), sys.display_name()),
            "Home System"
        );
        for (key, expected) in [
            ("cubeplanet:heimat", "Home"),
            ("cubeplanet:sonne", "Sun"),
            ("cubeplanet:kiesel", "Pebble"),
            ("cubeplanet:relikt", "Relic"),
            ("cubeplanet:zephyr", "Zephyr"),
        ] {
            let body = sys.body(sys.find(key).unwrap());
            assert_eq!(
                super::super::hud::name(&body.key, &body.display_name),
                expected
            );
            assert_eq!(body.key, key);
        }
        let f = sys.frames_at(SimTime::ZERO);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            orientation: look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let mut state = MapState::open(eye);
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            for (distance, expected) in [(2e12, "Home System"), (2000. * PARSEC, "You are here")] {
                state.distance_m = distance;
                // This fixture targets the system marker. The normal galaxy zoom
                // pans toward the galactic centre and can leave it off screen.
                let camera = UniverseCamera {
                    frame: RefFrame::System,
                    position: DVec3::Z * distance,
                    orientation: look(-DVec3::Z, DVec3::Y),
                    ..eye
                };
                let view = MapView {
                    sys: &sys,
                    frames: &f,
                    camera,
                    size,
                };
                assert!(view.project(DVec3::ZERO).is_some());
                let mut layout = LabelLayout::in_game();
                layout.update(&view, &state, 1. / 60.);
                assert!(layout.drawn().iter().any(|label| label.text == expected));
            }
        }
    }

    #[test]
    fn e5_label_travel_is_continuous_or_fades_once_when_blocked() {
        let duration = LABEL_FADE_S;
        let mut stop = None;
        let mut sample = |time: f64, dt: f64, free: bool| {
            label_motion(&mut stop, time * duration, dt * duration, free)
        };
        assert_eq!(sample(0., 0., true), (0., 1.));
        let previous = sample(0.25, 0.25, true);
        assert!(previous.0 > 0. && previous.0 < 0.25 && previous.1 == 1.);
        // The camera is still zooming. A new obstacle locks the remaining
        // transition even if the corridor clears again a frame later.
        let dim = sample(0.375, 0.125, false);
        assert_eq!(dim.0, previous.0);
        assert!(dim.1 > 0. && dim.1 < 1.);
        assert_eq!(sample(0.625, 0.25, true).1, 0.);
        let arrived = sample(0.75, 0.125, true);
        assert_eq!(arrived.0, 1.);
        assert!(arrived.1 > 0. && arrived.1 < 1.);
        assert_eq!(sample(1., 0.25, true), (1., 1.));
        let mut blocked = None;
        assert_eq!(label_motion(&mut blocked, 0., 0., false), (0., 1.));
        assert_eq!(label_motion(&mut blocked, duration * 0.5, 0., false).1, 0.);
        assert_eq!(label_motion(&mut blocked, duration, 0., false), (1., 1.));
    }

    #[test]
    fn e5_map_motion_checks_the_swept_panel_and_moves_its_leader_in_lockstep() {
        let (sys, _) = crate::universe::tests::home();
        let f = sys.frames_at(SimTime::ZERO);
        let state = MapState {
            focus: MapFocus::System,
            distance_m: 2e12,
            yaw: 0.,
            pitch: 0.,
        };
        let camera = UniverseCamera {
            frame: RefFrame::System,
            position: DVec3::Z * state.distance_m,
            velocity: DVec3::ZERO,
            orientation: look(-DVec3::Z, DVec3::Y),
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let view = MapView {
            sys: &sys,
            frames: &f,
            camera,
            size: (1920, 1080),
        };
        let panel = |index| {
            let (x, y, leader) = candidate(index, (960, 540), panel_size("Home System", 2));
            DrawnLabel {
                anchor: DVec3::ZERO,
                candidate: index,
                text: "Home System".into(),
                scale: 2,
                x,
                y,
                leader,
                alpha: 0.5,
            }
        };
        let from = panel(8);
        let to = panel(16);
        assert!(view.slide_clear(&state, &from, &to, &[]));
        assert!(!view.slide_clear(&state, &from, &panel(12), &[]));
        let mut layout = LabelLayout::in_game();
        layout.held.insert(
            from.text.clone(),
            HeldLabel {
                candidate: 16,
                since: 0.125,
                leaving: Some((8, 0.125, 0.)),
                stopped_at: None,
                blocked: 0.,
                absent: 0.,
                receded: 0.,
            },
        );
        layout.drawn = vec![from, to];
        layout.move_panels(&view, &state, 1. / 60.);
        let [label] = layout.drawn() else {
            panic!("expected exactly one panel")
        };
        assert_eq!(label.x, 960 + (22 + 36) / 2);
        assert_eq!(label.leader, Some([(960, 540), (label.x, 540)]));
        let mut overlay = Overlay::new();
        layout.draw(&view, &state, &mut overlay);
        let instances = overlay.instances();
        for (i, (x, y)) in label.leader_pixels().iter().enumerate() {
            assert_eq!(instances[i].rect[..2], [*x as f32, *y as f32]);
        }
        assert_eq!(
            instances[label.leader_pixels().len()].rect[..2],
            [label.x as f32, label.y as f32]
        );
    }

    #[test]
    fn e5_zoom_uses_one_panel_per_name_including_the_shot_28_and_29_transitions() {
        use crate::universe::{clock::instant, route::camera};
        let engine = crate::stage::Engine::new().unwrap();
        let (sys, home) = crate::universe::tests::home();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        let (source, _) = crate::universe::generators::build(&sys, home, &engine).unwrap();
        let (face, a, b) = source.start_point();
        let cube = sys.body(home).cube().unwrap();
        let ground = crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7);
        let up = sys.gravity(home).up(ground);
        let mut live = LabelLayout::in_game();
        let mut reference = LabelLayout::default();
        let mut reference_twins = false;
        let mut visible = std::collections::BTreeSet::new();
        let mut stops = std::collections::BTreeMap::new();
        let mut transitions = 0;
        let dt = 1. / 60.;
        for i in 0..=780 {
            let t = f64::from(i) * dt;
            let f = sys.frames_at(instant(Tick::ZERO, t));
            let eye = camera(
                RefFrame::Body(home),
                ground,
                f[home.index()].point_to_body(f[moon.index()].position) - ground,
                up,
            );
            let mut state = MapState::open(eye);
            state.distance_m = 2. * cp_core::det::exp(cp_core::det::ln(1e21) * (t / 30.));
            let view = MapView {
                sys: &sys,
                frames: &f,
                camera: state.camera(eye, &sys, &f),
                size: (1920, 1080),
            };
            live.update(&view, &state, dt);
            reference.update(&view, &state, dt);
            for (name, held) in &live.held {
                if let Some((_, elapsed, _)) = held.leaving {
                    if elapsed == 0. {
                        stops.remove(name);
                    }
                    if let Some(&stop) = stops.get(name) {
                        assert_eq!(held.stopped_at, Some(stop), "restarted {name} at {t}");
                    } else if let Some(stop) = held.stopped_at {
                        stops.insert(name.clone(), stop);
                    }
                }
            }
            let mut names = std::collections::BTreeSet::new();
            for label in live.drawn() {
                assert!(
                    names.insert(label.text.as_str()),
                    "duplicate {} at {t}",
                    label.text
                );
                assert!((0.0..=1.0).contains(&label.alpha));
                if let Some([start, end]) = label.leader {
                    let p = view.project(label.anchor).unwrap();
                    let (w, h) = label.size();
                    assert_eq!(start, (p.x.round() as i32, p.y.round() as i32));
                    assert!((label.x..label.x + w).contains(&end.0));
                    assert!((label.y..label.y + h).contains(&end.1));
                }
            }
            if (660..=662).contains(&i) {
                visible.extend(names.into_iter().map(str::to_owned));
                reference_twins |= reference.drawn().windows(2).any(|p| p[0].text == p[1].text);
            }
            transitions += live.held.values().filter(|h| h.leaving.is_some()).count();
        }
        assert!(reference_twins);
        for name in ["Zephyr", "Glacia", "Sun", "Home"] {
            assert!(visible.contains(name), "missing {name} during shots 28/29");
        }
        assert!(transitions > 0);
    }

    #[test]
    fn the_scale_bar_takes_one_two_five_steps_in_the_unit_of_its_range() {
        assert_eq!(scale_bar(1.3e7), (1e7, "10 000 km".to_string()));
        assert_eq!(scale_bar(0.9e3).1, "500 m");
        assert_eq!(scale_bar(2.6e4).1, "20 km");
        assert_eq!(scale_bar(4.1e16).1, "1 pc");
        assert_eq!(scale_bar(0.4 * PARSEC).1, "0.2 pc");
        assert_eq!(scale_bar(6.0e3 * PARSEC).1, "5 kpc");
        assert_eq!(scale_bar(3.0e10).1, "0.2 AU");
        for exponent in -1..21 {
            let target = 10f64.powi(exponent) * 3.7;
            let (metres, text) = scale_bar(target);
            assert!(
                metres <= target * (1. + 1e-12) && metres > 0.19 * target,
                "{target}"
            );
            assert!(text.chars().count() <= 12, "{text}");
        }
    }

    /// Beauty round 2, O3: along the `zoom` route (§8.3) at 60 Hz, no label changes its placement
    /// more than once a second, a change cross-fades, and every drawn panel and leader line moves
    /// with its anchor, at most 2 px a frame beyond the anchor's motion (here 1 px: the rounding
    /// of the anchor's pixel). Labels whose placement stayed blocked are still drawn there.
    #[test]
    fn labels_keep_their_place_along_the_zoom_route() {
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            check_zoom_layout(size);
        }
    }

    fn check_zoom_layout(size: (u32, u32)) {
        use crate::universe::{clock::instant, route::camera};
        use cp_core::time::Tick;
        let engine = crate::stage::Engine::new().unwrap();
        let (sys, home) = crate::universe::tests::home();
        let moon = sys.find("cubeplanet:kiesel").unwrap();
        // The route's eye at S, as `Route::build` finds it.
        let (source, _) = crate::universe::generators::build(&sys, home, &engine).unwrap();
        let (face, a, b) = source.start_point();
        let cube = sys.body(home).cube().unwrap();
        let ground = crate::universe::worlds::surface_point(cube, &source, face, a, b, 1.7);
        let up = sys.gravity(home).up(ground);
        let mut layout = LabelLayout::default();
        // The last frame's drawn labels and their anchors' pixels.
        type Frame = (Vec<DrawnLabel>, Vec<(String, DVec2)>);
        let mut last: Option<Frame> = None;
        let mut changes: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
        let mut previous: std::collections::BTreeMap<String, usize> = Default::default();
        let mut fades = 0;
        // Overlapping pairs of labels drawn at more than half their opacity: how many frames in
        // a row each pair has overlapped, and the longest run.
        let mut overlapping: std::collections::BTreeMap<(String, String), u32> = Default::default();
        let mut longest = 0;
        let dt = 1.0 / 60.0;
        for i in 0..=3900u32 {
            let t = f64::from(i) * dt;
            // `Route::sample` of `RouteName::Zoom`.
            let f = sys.frames_at(instant(Tick::ZERO, t));
            let h = f[home.index()];
            let eye = camera(
                RefFrame::Body(home),
                ground,
                h.point_to_body(f[moon.index()].position) - ground,
                up,
            );
            let mut state = MapState::open(eye);
            let u = if t < 30.0 {
                t / 30.0
            } else if t < 35.0 {
                1.0
            } else {
                (65.0 - t) / 30.0
            };
            state.distance_m = 2.0 * cp_core::det::exp(cp_core::det::ln(1e21) * u);
            let view = MapView {
                sys: &sys,
                frames: &f,
                camera: state.camera(eye, &sys, &f),
                size,
            };
            layout.update(&view, &state, dt);
            let drawn = layout.drawn().to_vec();
            if drawn
                .windows(2)
                .any(|l| l[0].text == l[1].text && l[1].leader.is_some())
            {
                // During a hand-over the new leader can cross the old name (shot 29).
                let mut overlay = Overlay::new();
                layout.draw(&view, &state, &mut overlay);
                let lines: usize = drawn.iter().map(|l| l.leader_pixels().len()).sum();
                assert!(
                    overlay.instances()[..lines].iter().all(|i| {
                        let [x, y, right, bottom] = i.rect;
                        right - x == 1. && bottom - y == 1.
                    }),
                    "leader painted over text at {size:?}, t = {t}"
                );
            }
            // A change of placement of a label drawn in both frames (not its appearance).
            let mut now = std::collections::BTreeMap::new();
            for (text, placement) in layout.placements() {
                if !drawn.iter().any(|l| l.text == text) {
                    continue;
                }
                if previous.get(&text).is_some_and(|p| *p != placement) {
                    changes.entry(text.clone()).or_default().push(t);
                }
                now.insert(text, placement);
            }
            previous = now;
            fades += drawn.iter().filter(|l| l.alpha < 1.0).count();
            let shown: Vec<_> = drawn.iter().filter(|l| l.alpha > 0.5).collect();
            let mut now_overlapping = std::collections::BTreeMap::new();
            for (j, a) in shown.iter().enumerate() {
                let (aw, ah) = a.size();
                for b in &shown[j + 1..] {
                    let (bw, bh) = b.size();
                    if !(a.x + aw <= b.x || b.x + bw <= a.x || a.y + ah <= b.y || b.y + bh <= a.y) {
                        let pair = (a.text.clone(), b.text.clone());
                        let run = overlapping.get(&pair).copied().unwrap_or(0) + 1;
                        longest = longest.max(run);
                        now_overlapping.insert(pair, run);
                    }
                }
            }
            overlapping = now_overlapping;
            let anchors: Vec<(String, DVec2)> = drawn
                .iter()
                .filter_map(|l| Some((l.text.clone(), view.project(l.anchor)?)))
                .collect();
            if let Some((before, anchors_before)) = &last {
                for l in &drawn {
                    // The same instance in the last frame: the same label at the same placement
                    // (a placement fading in has none).
                    let Some(old) = before
                        .iter()
                        .find(|o| o.text == l.text && o.candidate == l.candidate)
                    else {
                        continue;
                    };
                    let (Some((_, a0)), Some((_, a1))) = (
                        anchors_before.iter().find(|(t, _)| *t == l.text),
                        anchors.iter().find(|(t, _)| *t == l.text),
                    ) else {
                        continue;
                    };
                    let moved = DVec2::new(f64::from(l.x - old.x), f64::from(l.y - old.y));
                    let beyond = (moved - (*a1 - *a0)).abs().max_element();
                    assert!(
                        beyond <= 2.0,
                        "{} moved {beyond} px beyond its anchor at {t}",
                        l.text
                    );
                }
            }
            last = Some((drawn, anchors));
        }
        for (text, times) in &changes {
            for pair in times.windows(2) {
                assert!(
                    pair[1] - pair[0] >= LABEL_HOLD_S - 1e-9,
                    "{text} changed its place at {} and {}",
                    pair[0],
                    pair[1]
                );
            }
        }
        // Changes cross-fade.
        assert_eq!(fades > 0, !changes.is_empty(), "{changes:?}");
        // A blocked label recedes within LABEL_RECEDE_S: no two fully drawn labels overlap for
        // longer.
        assert!(
            f64::from(longest) * dt <= LABEL_RECEDE_S + 1e-9,
            "labels overlapped for {longest} frames"
        );
    }

    #[test]
    fn map_text_is_legible_and_keeps_the_solar_glare_clear() {
        for distance in [5e7, 2e12] {
            check_solar_clearance(distance);
        }
    }

    fn check_solar_clearance(distance: f64) {
        let (sys, home) = crate::universe::tests::home();
        let f = sys.frames_at(SimTime::ZERO);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            orientation: look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let mut state = MapState::open(eye);
        state.distance_m = distance;
        for (size, scale) in [((1280, 720), 1), ((1920, 1080), 2), ((2560, 1440), 2)] {
            let view = MapView {
                sys: &sys,
                frames: &f,
                camera: state.camera(eye, &sys, &f),
                size,
            };
            let mut overlay = Overlay::new();
            view.labels(&state, &mut overlay);
            let mut layout = LabelLayout::default();
            layout.update(&view, &state, 1. / 60.);
            let mut held = Overlay::new();
            layout.draw(&view, &state, &mut held);
            assert_eq!(overlay.instances(), held.instances());
            let glyphs: Vec<_> = overlay
                .instances()
                .iter()
                .filter(|i| i.glyph != cp_render::overlay::SOLID)
                .collect();
            assert!(!glyphs.is_empty());
            assert!(glyphs.iter().all(|i| i.scale == scale));
            let sun = view.project(f[sys.root().index()].position).unwrap();
            let placed = view.placed_labels(&state);
            assert!(!placed.is_empty());
            if distance > 1e12 {
                assert_eq!(placed[0].text, sys.display_name());
            }
            for l in placed {
                let (w, h) = l.size();
                let lo = DVec2::new(f64::from(l.x), f64::from(l.y));
                let hi = lo + DVec2::new(f64::from(w), f64::from(h));
                assert!(
                    sun.distance(sun.clamp(lo, hi)) >= 16.,
                    "glare behind {}",
                    l.text
                );
                assert!(
                    overlay.instances().iter().any(|i| {
                        i.rect == [l.x as f32, l.y as f32, (l.x + w) as f32, (l.y + h) as f32]
                    }),
                    "panel bounds differ for {}",
                    l.text
                );
            }
        }
    }

    #[test]
    fn zephyr_label_clears_the_scale_bar_on_a_rotated_map() {
        let (sys, home) = crate::universe::tests::home();
        let f = sys.frames_at(SimTime::ZERO);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: DVec3::Z * (sys.body(home).reference_radius() + 1.7),
            orientation: look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        let mut state = MapState::open(eye);
        state.distance_m = 16_000_000.;
        state.yaw = 0.28;
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            let view = MapView {
                sys: &sys,
                frames: &f,
                camera: state.camera(eye, &sys, &f),
                size,
            };
            let mut overlay = Overlay::new();
            view.scale_bar(&state, &mut overlay);
            let bar = overlay.instances();
            let bottom = size.1 as f32 - 12.;
            assert_eq!(bar[0].rect[0..2], [12., bottom]);
            assert_eq!(bar[0].rect[3], bottom + 2.);
            assert!(bar[0].rect[2] > 12. && bar[0].rect[2] <= 132.);
            assert!(bar.len() > 1 && bar[1..].iter().all(|i| i.rect[3] < bottom));
            let labels = view.placed_labels(&state);
            assert!(labels.iter().any(|label| label.text == "Zephyr"));
            for label in labels {
                let (w, h) = label.size();
                for item in bar {
                    let [left, top, right, bottom] = item.rect.map(|v| v as i32);
                    assert!(
                        label.x + w <= left
                            || label.x >= right
                            || label.y + h <= top
                            || label.y >= bottom,
                        "{} overlaps scale bar at {size:?}",
                        label.text
                    );
                }
            }
        }
    }

    #[test]
    fn the_star_and_every_planet_keep_a_label_on_the_system_map() {
        for size in [(1280, 720), (1920, 1080), (2560, 1440)] {
            check_system_labels(size);
        }
    }

    fn check_system_labels(size: (u32, u32)) {
        let (sys, home) = crate::universe::tests::home();
        let f = sys.frames_at(SimTime::ZERO);
        let ground = DVec3::Z * (sys.body(home).reference_radius() + 1.7);
        let eye = UniverseCamera {
            frame: RefFrame::Body(home),
            position: ground,
            orientation: look(DVec3::X, DVec3::Z),
            velocity: DVec3::ZERO,
            fov_y: std::f64::consts::FRAC_PI_3,
        };
        for distance in [5e7, 3e7, 2e7] {
            let mut state = MapState::open(eye);
            state.distance_m = distance;
            let view = MapView {
                sys: &sys,
                frames: &f,
                camera: state.camera(eye, &sys, &f),
                size,
            };
            let labels = view.placed_labels(&state);
            for id in sys.ids() {
                let major = id == sys.root() || sys.body(id).parent == Some(sys.root());
                if major && view.project(f[id.index()].position).is_some() {
                    let name = sys.body(id).display_name.as_str();
                    assert!(
                        labels.iter().any(|l| l.text == name),
                        "{name} at {distance}"
                    );
                }
            }
            for (i, a) in labels.iter().enumerate() {
                let (aw, ah) = a.size();
                for b in &labels[i + 1..] {
                    let (bw, bh) = b.size();
                    let apart =
                        a.x + aw <= b.x || b.x + bw <= a.x || a.y + ah <= b.y || b.y + bh <= a.y;
                    assert!(apart, "{} and {} overlap at {distance}", a.text, b.text);
                }
            }
        }
    }
}
