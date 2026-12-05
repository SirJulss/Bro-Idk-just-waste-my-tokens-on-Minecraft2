//! Overlays use the same unjittered, f64 display camera as the terrain and star pass.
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
    pub fn overlays(
        &self,
        state: &MapState,
        orbit_paths: &[Vec<DVec3>],
        soi: &SoiTable,
        scene: Scene,
        eye: UniverseCamera,
        tick: Tick,
    ) -> MapFrame {
        let mut out = state.overlay(self.sys, orbit_paths, self.frames, self.camera, self.size.1);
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
                rgba: [0.39, 0.76, 0.72, 0.48],
                dashed: false,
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
                rgba: [0.95, 0.75, 0.3, 0.8],
                dashed: true,
            });
        }
        out
    }
    pub fn labels(&self, state: &MapState, overlay: &mut Overlay) {
        for l in self.placed_labels(state) {
            overlay.text_panel(
                l.x,
                l.y,
                1,
                &[l.text],
                OverlayColor::WHITE,
                OverlayColor::PANEL,
            );
        }
        let per_px = state.distance_m / self.focal();
        let metres = 10.0_f64.powf((per_px * 120.0).log10().floor());
        let (scale, unit) = if metres >= PARSEC {
            (PARSEC, "pc")
        } else if metres >= 1000.0 {
            (1000.0, "km")
        } else {
            (1.0, "m")
        };
        let y = self.size.1.saturating_sub(12) as i32;
        overlay.rect(
            12,
            y,
            (metres / per_px).round().max(1.0) as u32,
            2,
            OverlayColor::WHITE,
        );
        overlay.text(
            12,
            y - 11,
            1,
            OverlayColor::WHITE,
            &format!("{:.2} {unit}", metres / scale),
        );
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

/// A map label as [`MapView::labels`] draws it: the system-frame point it names and the top left
/// corner of its one-line panel.
pub(super) struct PlacedLabel<'a> {
    pub anchor: DVec3,
    pub x: i32,
    pub y: i32,
    pub text: &'a str,
}
impl<'a> MapView<'a> {
    /// The labels [`Self::labels`] draws, decluttered in priority order: focus, planets, moons.
    pub fn placed_labels(&self, state: &MapState) -> Vec<PlacedLabel<'a>> {
        let mut placed: Vec<PlacedLabel<'a>> = Vec::new();
        let mut label = |anchor: DVec3, text: &'a str| {
            let Some(p) = self.project(anchor) else {
                return;
            };
            let x = p.x as i32 + 6;
            let y = p.y as i32 - 4;
            let end = x + Overlay::measure(text, 1).width as i32;
            if end >= self.size.0 as i32
                || placed.iter().any(|l| {
                    let b = l.x + Overlay::measure(l.text, 1).width as i32;
                    (y - l.y).abs() < 12 && x < b + 4 && end + 4 > l.x
                })
            {
                return;
            }
            placed.push(PlacedLabel { anchor, x, y, text });
        };
        let sys: &'a SystemDef = self.sys;
        if state.distance_m <= 1e12 {
            let mut bodies = sys.ids().collect::<Vec<_>>();
            let focus = match state.focus {
                MapFocus::Body(b) | MapFocus::BodySurface(b, _) => Some(b),
                _ => None,
            };
            bodies.sort_by_key(|b| {
                (
                    Some(*b) != focus,
                    sys.body(*b).parent != Some(sys.root()),
                    *b,
                )
            });
            for b in bodies {
                if Some(b) == focus || state.distance_m >= 20.0 * sys.body(b).reference_radius() {
                    label(self.frames[b.index()].position, &sys.body(b).display_name);
                }
            }
        } else {
            label(
                DVec3::ZERO,
                if state.distance_m >= 1000.0 * PARSEC {
                    "Du bist hier"
                } else {
                    sys.display_name()
                },
            );
        }
        placed
    }
}
