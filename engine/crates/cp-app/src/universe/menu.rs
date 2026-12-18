//! E5 live graphics menu. All layout, editing and timing logic can run without a GPU.

use super::options::E5Interface;
use crate::settings::{AsUpdate, Denoise, RayTracing, Settings, SettingsFile};
use cp_render::{
    debug_view::E5DebugView,
    frame_graph::FrameTimings,
    overlay::{Overlay, OverlayColor, font::GLYPH_ADVANCE},
    settings::Tier,
};
use std::collections::VecDeque;
use toml::Value;
use winit::keyboard::KeyCode;

#[cfg(test)]
mod english;

const BASE_ROWS: usize = 12;

struct Language {
    rows: [(&'static str, &'static str); BASE_ROWS + 7],
    levels: [&'static str; 5],
    custom: &'static str,
    off: &'static str,
    on: &'static str,
    unlimited: &'static str,
    unavailable: &'static str,
    restart: &'static str,
    edit_hint: &'static str,
    shortcuts: &'static str,
    denoise: [&'static str; 3],
    update: [&'static str; 3],
}

const EN: Language = Language {
    rows: [
        ("tier", "Quality"),
        ("render_scale", "Resolution"),
        ("dynamic_resolution", "Dynamic resolution"),
        ("frame_limit", "Frame limit"),
        ("vsync", "VSync"),
        ("fov_deg", "Field of view"),
        ("shadows", "Shadows"),
        ("ambient_occlusion", "Ambient occlusion"),
        ("volumetrics", "Volumetrics"),
        ("clouds", "Clouds"),
        ("haze_blur", "Haze blur"),
        ("ray_tracing.enabled", "Ray tracing"),
        ("ray_tracing.rays_per_pixel", "Rays per pixel"),
        ("ray_tracing.bounces", "Bounces"),
        ("ray_tracing.denoise", "Denoising"),
        ("ray_tracing.resolution", "Ray resolution"),
        ("ray_tracing.range_m", "Ray range"),
        ("ray_tracing.as_update", "Scene update"),
        ("ray_tracing.n", "Update interval"),
    ],
    levels: ["Low", "Medium", "High", "Ultra", "Maximum"],
    custom: "Custom",
    off: "Off",
    on: "On",
    unlimited: "Unlimited",
    unavailable: "Unavailable",
    restart: "restart",
    edit_hint: "Arrow keys to select and edit",
    shortcuts: "F1 HUD | F2 Views | F10 Close",
    denoise: ["Off", "Temporal", "Spatiotemporal"],
    update: ["Every frame", "Every N frames", "On change"],
};

const DENOISE: [Denoise; 3] = [Denoise::Off, Denoise::Temporal, Denoise::Spatiotemporal];
const UPDATE: [AsUpdate; 3] = [AsUpdate::EveryFrame, AsUpdate::EveryN, AsUpdate::OnChange];

fn next<T: Copy + PartialOrd>(values: &[T], current: T, delta: i32) -> T {
    if delta > 0 {
        values
            .iter()
            .copied()
            .find(|&v| v > current)
            .unwrap_or(values[0])
    } else {
        values
            .iter()
            .rev()
            .copied()
            .find(|&v| v < current)
            .unwrap_or(values[values.len() - 1])
    }
}

fn index_of<T: PartialEq>(items: &[T], value: T) -> usize {
    items.iter().position(|v| *v == value).unwrap_or_default()
}

fn level_index(tier: Tier) -> usize {
    index_of(&Tier::ALL, tier)
}

fn step(index: usize, delta: i32, count: usize) -> usize {
    (index as i32 + delta).rem_euclid(count as i32) as usize
}

fn next_limit(current: u32, delta: i32) -> u32 {
    const LIMITS: [u32; 10] = [0, 30, 60, 75, 90, 120, 144, 165, 240, 360];
    next(&LIMITS, current, delta)
}

/// Queues a validated settings snapshot for the next redraw. Input itself never
/// performs file I/O, configures the surface or acquires a texture.
pub(super) struct Menu {
    profile: SettingsFile,
    // The headless measurement policy locks scale and the governor, even
    // if the selected quality preset normally enables adaptive resolution.
    capture: Option<Settings>,
    submitted: Option<(u64, Overlay)>,
    available: bool,
    deferred_locked: bool,
    active: RayTracing,
    debug: Option<E5DebugView>,
    flight_hint_until: Option<std::time::Instant>,
    profile_notice_until: Option<std::time::Instant>,
    open: bool,
    selected: usize,
    changed: bool,
    edited: bool,
    costs: Costs,
}

impl Menu {
    pub(super) fn new(profile: SettingsFile) -> Self {
        Self::for_device(profile, false, false)
    }

    pub(super) fn for_device(profile: SettingsFile, available: bool, enabled: bool) -> Self {
        let deferred_locked = profile.is_protected();
        let mut active = profile.settings().ray_tracing;
        active.enabled &= available && enabled;
        Self {
            profile,
            capture: None,
            submitted: None,
            available,
            deferred_locked,
            active,
            debug: None,
            flight_hint_until: None,
            profile_notice_until: None,
            open: false,
            selected: 0,
            changed: false,
            edited: false,
            costs: Costs::default(),
        }
    }

    /// Prepare a read-only UI fixture from the base preset, without loading or
    /// saving a player file. The same key handler opens the graphics panel.
    pub(super) fn for_capture(
        screen: E5Interface,
        settings: Settings,
        available: bool,
        enabled: bool,
    ) -> Result<Self, String> {
        let tier = settings
            .render
            .tier
            .ok_or("UI capture requires an E5 preset")?;
        let profile = SettingsFile::parse("", tier)?;
        let mut menu = Self::for_device(profile, available, enabled);
        let mut expected = menu.settings();
        expected.render.render_scale = 1.;
        expected.render.dynamic_resolution = false;
        if expected != settings {
            return Err("UI capture settings differ from the measured preset".into());
        }
        menu.capture = Some(settings);
        match screen {
            E5Interface::Flight => menu.arm_flight_hint(std::time::Instant::now()),
            E5Interface::Graphics => {
                let mut hud = false;
                menu.window_key(KeyCode::F10, false, &mut hud)?;
            }
        }
        Ok(menu)
    }

    pub(super) fn arm_flight_hint(&mut self, now: std::time::Instant) {
        self.flight_hint_until = Some(now + std::time::Duration::from_secs(7));
    }

    pub(super) fn has_protected_profile(&self) -> bool {
        self.profile.is_protected()
    }

    pub(super) fn arm_profile_notice(&mut self, now: std::time::Instant) {
        self.profile_notice_until = self
            .has_protected_profile()
            .then(|| now + std::time::Duration::from_secs(8));
    }

    pub(super) fn lock_deferred_edits(&mut self) {
        self.deferred_locked = true;
    }

    // Keep ownership of the exact instance list passed to the renderer, only
    // for headless UI captures. Live frames retain no extra buffers.
    pub(super) fn record_submission(&mut self, frame: u64, overlay: Option<Overlay>) {
        if self.capture.is_some() {
            self.submitted = overlay.map(|list| (frame, list));
        }
    }

    pub(super) fn take_submission(&mut self, frame: u64) -> Option<Overlay> {
        self.submitted
            .take()
            .filter(|(id, _)| *id == frame)
            .map(|(_, list)| list)
    }

    pub(super) fn dismiss_flight_hint(&mut self) {
        self.flight_hint_until = None;
    }

    pub(super) fn shows_flight_hint(&self, now: std::time::Instant) -> bool {
        !self.open
            && self.debug.is_none()
            // A capture samples the first instant, regardless of GPU latency.
            && self.flight_hint_until.is_some_and(|until| self.capture.is_some() || now < until)
    }

    pub(super) fn debug(&self) -> Option<E5DebugView> {
        self.debug
    }

    pub(super) fn diagnostic_label(&self) -> String {
        match self.debug {
            Some(view) => format!(
                "F2 View {} | {} | F1 HUD",
                view.shader_value(),
                view.description()
            ),
            None => "F2 View Normal | F1 HUD".to_owned(),
        }
    }

    pub(super) fn quality_label(&self, scale: f32, gain: f32) -> String {
        format!(
            "Quality {} | Scale {:.0} % | Eye gain {gain:.2}x | F10 Graphics",
            self.value(0),
            100. * scale
        )
    }

    /// Handle diagnostics before the graphics menu captures gameplay keys.
    /// These are transient viewer modes, independent of the saved settings.
    pub(super) fn window_key(
        &mut self,
        key: KeyCode,
        repeat: bool,
        hud: &mut bool,
    ) -> Result<bool, String> {
        if !repeat {
            self.dismiss_flight_hint();
        }
        match key {
            KeyCode::F1 if !repeat => *hud = !*hud,
            KeyCode::F2 if !repeat => {
                let next = self
                    .debug
                    .map_or(0, |view| index_of(&E5DebugView::ALL, view) + 1);
                self.debug = E5DebugView::ALL.get(next).copied();
            }
            KeyCode::F1 | KeyCode::F2 => {}
            _ => return self.key(key, repeat),
        }
        Ok(true)
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn settings(&self) -> Settings {
        // A live edit never switches device features or the ray pipeline.
        // Other settings continue to apply immediately.
        let mut settings = self.capture.unwrap_or_else(|| self.profile.settings());
        settings.ray_tracing = self.active;
        settings
    }

    fn row_count(&self) -> usize {
        if self.available {
            EN.rows.len()
        } else {
            BASE_ROWS
        }
    }

    fn layout(&self, size: (u32, u32)) -> Layout {
        if self.available {
            Layout::with_count(size, self.row_count())
        } else {
            Layout::new(size)
        }
    }

    pub(super) fn take_change(&mut self) -> Option<Settings> {
        std::mem::take(&mut self.changed).then(|| self.settings())
    }

    pub(super) fn edited_profile(&self) -> Option<&SettingsFile> {
        (self.edited && !self.has_protected_profile()).then_some(&self.profile)
    }

    /// Returns true if the menu consumed the key, including gameplay keys
    /// pressed while open. Holding F10 must not rapidly reopen the panel.
    pub(super) fn key(&mut self, key: KeyCode, repeat: bool) -> Result<bool, String> {
        use KeyCode::*;
        if key == F10 {
            if !repeat {
                self.open = !self.open;
            }
        } else if self.open {
            match key {
                Escape => self.open = false,
                ArrowUp => self.selected = step(self.selected, -1, self.row_count()),
                ArrowDown => self.selected = step(self.selected, 1, self.row_count()),
                ArrowLeft => self.change(-1)?,
                ArrowRight | Enter | NumpadEnter => self.change(1)?,
                _ => {}
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn click(&mut self, size: (u32, u32), point: (f64, f64)) -> Result<(), String> {
        if self.open
            && let Some(row) = self.layout(size).hit(point)
        {
            if self.selected == row {
                self.change(1)?;
            } else {
                self.selected = row;
            }
        }
        Ok(())
    }

    pub(super) fn wheel(&mut self, steps: f64) -> Result<(), String> {
        if self.open && steps.is_finite() && steps != 0. {
            self.change(steps.signum() as i32)?;
        }
        Ok(())
    }

    fn change(&mut self, delta: i32) -> Result<(), String> {
        let s = self.settings();
        let r = s.render;
        let rt = self.profile.settings().ray_tracing;
        let key = EN.rows[self.selected].0;
        if self.deferred_locked && key.starts_with("ray_tracing.") {
            return Ok(());
        }
        let tier = r.tier.ok_or("menu requires an E5 tier")?;
        let value = match key {
            "tier" => {
                let next = step(level_index(tier), delta, Tier::ALL.len());
                Value::from(Tier::ALL[next].id())
            }
            "render_scale" => {
                let percent = (r.render_scale * 100.).round() as i32;
                let scale = (percent + 5 * delta).clamp(50, 200);
                Value::Float(f64::from(scale) / 100.)
            }
            "dynamic_resolution" => Value::Boolean(!r.dynamic_resolution),
            "frame_limit" => Value::Integer(i64::from(next_limit(s.frame_limit, delta))),
            "vsync" => Value::Boolean(!s.vsync),
            "fov_deg" => {
                Value::Float((f64::from(s.fov_deg) + 5. * f64::from(delta)).clamp(50., 100.))
            }
            "shadows" | "ambient_occlusion" | "volumetrics" => {
                let selection = self.profile.group_selection(key);
                let current = if selection == "off" {
                    0
                } else {
                    1 + level_index(selection.parse().unwrap_or(tier))
                };
                let next = step(current, delta, 1 + Tier::ALL.len());
                Value::from(if next == 0 {
                    "off"
                } else {
                    Tier::ALL[next - 1].id()
                })
            }
            "clouds" => Value::Boolean(!r.clouds),
            "haze_blur" => Value::Boolean(!r.haze_blur),
            "ray_tracing.enabled" if self.available => Value::Boolean(!rt.enabled),
            "ray_tracing.rays_per_pixel" => {
                let values: [f32; 16] = std::array::from_fn(|i| (i + 1) as f32 * 0.25);
                Value::Float(f64::from(next(&values, rt.rays_per_pixel, delta)))
            }
            "ray_tracing.bounces" => Value::Integer(step(rt.bounces as usize, delta, 5) as i64),
            "ray_tracing.denoise" => {
                let i = step(index_of(&DENOISE, rt.denoise), delta, DENOISE.len());
                Value::from(DENOISE[i].id())
            }
            "ray_tracing.resolution" => Value::Float(f64::from(next(
                &[0.25, 0.5, 0.75, 1.],
                rt.resolution,
                delta,
            ))),
            "ray_tracing.range_m" => Value::Float(f64::from(next(
                &[32., 64., 128., 256., 512., 1024., 2048.],
                rt.range_m,
                delta,
            ))),
            "ray_tracing.as_update" => {
                let i = step(index_of(&UPDATE, rt.as_update), delta, UPDATE.len());
                Value::from(UPDATE[i].id())
            }
            "ray_tracing.n" => Value::Integer(i64::from(next(
                &[1, 2, 3, 4, 8, 16, 32],
                rt.n.unwrap_or(2),
                delta,
            ))),
            _ => return Ok(()),
        };
        self.profile.set_graphics(key, value)?;
        // A manual selection beyond the governor's 70–100 % range would
        // otherwise take effect only after a second, unrelated edit.
        if key == "render_scale"
            && r.dynamic_resolution
            && !(0.7..=1.0).contains(&self.settings().render.render_scale)
        {
            self.profile
                .set_graphics("dynamic_resolution", Value::Boolean(false))?;
        }
        self.edited = true;
        if s != self.settings() {
            self.changed = true;
            self.costs.clear();
        }
        Ok(())
    }

    fn value(&self, index: usize) -> String {
        let s = self.capture.unwrap_or_else(|| self.profile.settings());
        let r = s.render;
        let rt = s.ray_tracing;
        let key = EN.rows[index].0;
        let toggle = |on| if on { EN.on } else { EN.off };
        let level = |tier| EN.levels[level_index(tier)];
        match key {
            "tier" if r.custom => EN.custom,
            "tier" => r.tier.map_or(EN.custom, level),
            "render_scale" => return format!("{:.0} %", 100. * r.render_scale),
            "dynamic_resolution" => toggle(r.dynamic_resolution),
            "frame_limit" if s.frame_limit == 0 => EN.unlimited,
            "frame_limit" => return format!("{} FPS", s.frame_limit),
            "vsync" => toggle(s.vsync),
            "fov_deg" => return format!("{:.0}°", s.fov_deg),
            "shadows" | "ambient_occlusion" | "volumetrics" => {
                match self.profile.group_selection(key) {
                    "off" => EN.off,
                    name => name.parse().map_or(EN.custom, level),
                }
            }
            "clouds" => toggle(r.clouds),
            "haze_blur" => toggle(r.haze_blur),
            "ray_tracing.enabled" if self.available => {
                if self.deferred_locked {
                    return format!("{} (read-only)", toggle(self.active.enabled));
                }
                let label = toggle(rt.enabled);
                if self.active.enabled != rt.enabled || (self.active.enabled && self.active != rt) {
                    return format!("{label} ({})", EN.restart);
                }
                label
            }
            "ray_tracing.rays_per_pixel" => return format!("{:.2}", rt.rays_per_pixel),
            "ray_tracing.bounces" => return rt.bounces.to_string(),
            "ray_tracing.denoise" => EN.denoise[index_of(&DENOISE, rt.denoise)],
            "ray_tracing.resolution" => return format!("{:.0} %", 100. * rt.resolution),
            "ray_tracing.range_m" => return format!("{} m", rt.range_m),
            "ray_tracing.as_update" => EN.update[index_of(&UPDATE, rt.as_update)],
            "ray_tracing.n" => return rt.n.unwrap_or(2).to_string(),
            _ => EN.unavailable,
        }
        .to_owned()
    }
}
// LICHT §3.2 attributes shadow_cull to visibility. A row without a dedicated
// timing (e.g. clouds inside another pass) must not report that entire pass.
const WINDOW: usize = 120;
const TOTAL: usize = 0;
const SHADOWS: usize = 1;
const AO: usize = 2;
const VOLUME: usize = 3;
const HAZE: usize = 4;
const RAY_SHADING: usize = 5;
const RAY_BUILD: usize = 6;
const GROUPS: usize = 7;
type Sample = [Option<f64>; GROUPS];

#[derive(Default)]
struct Costs {
    last: Option<u64>,
    samples: VecDeque<Sample>,
}

impl Costs {
    fn clear(&mut self) {
        self.samples.clear();
    }

    fn push<'a>(&mut self, frame: u64, passes: impl IntoIterator<Item = (&'a str, f64)>) {
        if self.last == Some(frame) {
            return;
        }
        // A replaced graph starts numbering its frames at zero.
        if self.last.is_some_and(|last| frame < last) {
            self.clear();
        }
        self.last = Some(frame);
        let mut sample: Sample = [None; GROUPS];
        for (name, ms) in passes {
            if !ms.is_finite() || ms < 0. {
                self.clear();
                return;
            }
            *sample[TOTAL].get_or_insert(0.) += ms;
            let group = match name {
                "shadow_maps" | "contact" => SHADOWS,
                "gtao" => AO,
                "atmosphere" | "limb" => VOLUME,
                "soft" => HAZE,
                "rt_shadows" | "rt_diffuse" => RAY_SHADING,
                "rt_build" => RAY_BUILD,
                _ => continue,
            };
            *sample[group].get_or_insert(0.) += ms;
        }
        if self.samples.len() == WINDOW {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    fn median(&self, index: usize) -> Option<f64> {
        if self.samples.len() != WINDOW {
            return None;
        }
        let group = match EN.rows[index].0 {
            "tier" => TOTAL,
            "shadows" => SHADOWS,
            "ambient_occlusion" => AO,
            "volumetrics" => VOLUME,
            "haze_blur" => HAZE,
            "ray_tracing.enabled" => RAY_SHADING,
            "ray_tracing.as_update" => RAY_BUILD,
            _ => return None,
        };
        let mut times = [0.; WINDOW];
        for (time, sample) in times.iter_mut().zip(&self.samples) {
            *time = sample[group]?;
        }
        // Nearest rank P50 of the per-frame sums, not the sum of pass medians.
        Some(
            *times
                .select_nth_unstable_by(WINDOW / 2 - 1, f64::total_cmp)
                .1,
        )
    }
}

/// Physical pixels in the final, unscaled render target, like winit cursor events.
struct Layout {
    count: usize,
    width: u32,
    start: u32,
    row: u32,
    scale: u32,
}

impl Layout {
    fn new(size: (u32, u32)) -> Self {
        Self::with_count(size, BASE_ROWS)
    }

    fn with_count((width, height): (u32, u32), rows: usize) -> Self {
        let width = width / 3;
        let count = rows as u32;
        let scale = (width / (35 * GLYPH_ADVANCE))
            .min(height / (count * 15))
            .clamp(1, 4);
        let row = (height / (count + 2)).min(scale * 24).max(1);
        let start = height.saturating_sub(row * count) / 2;
        Self {
            count: rows,
            width,
            start,
            row,
            scale,
        }
    }

    fn top(&self, index: usize) -> u32 {
        self.start + self.row * index as u32
    }

    fn hit(&self, (x, y): (f64, f64)) -> Option<usize> {
        if !(0. ..f64::from(self.width)).contains(&x)
            || !(f64::from(self.start)..f64::from(self.top(self.count))).contains(&y)
        {
            return None;
        }
        Some(((y as u32 - self.start) / self.row) as usize)
    }
}

impl Menu {
    pub(super) fn observe(&mut self, timings: Option<&FrameTimings>) {
        if let Some(t) = timings {
            self.costs.push(
                t.frame,
                t.passes.iter().map(|p| (p.name.as_str(), p.gpu_ms)),
            );
        }
    }

    fn draw_profile_notice(size: (u32, u32), hud: &mut Option<Overlay>) {
        const FULL: &str = "Could not load settings. Changes are temporary.";
        for (text, scale) in [(FULL, 2), (FULL, 1), ("Changes are temporary", 1)] {
            let extent = Overlay::measure(text, scale);
            let width = extent.width + 4 * scale;
            let height = extent.height + 4 * scale;
            let margin = 10 * scale;
            if width + 4 * scale > size.0 || 2 * (height + margin) >= size.1 {
                continue;
            }
            hud.get_or_insert_with(Overlay::new).text_panel(
                ((size.0 - width) / 2) as i32,
                (size.1 - height - margin) as i32,
                scale,
                &[text],
                OverlayColor::rgb(255, 215, 145),
                OverlayColor::rgb(15, 20, 27),
            );
            break;
        }
    }

    pub(super) fn draw(&self, size: (u32, u32), hud: &mut Option<Overlay>) {
        if !self.open {
            if self
                .profile_notice_until
                .is_some_and(|until| std::time::Instant::now() < until)
            {
                Self::draw_profile_notice(size, hud);
            }
            return;
        }
        let layout = self.layout(size);
        let overlay = hud.get_or_insert_with(Overlay::new);
        overlay.rect(0, 0, layout.width, size.1, OverlayColor::rgb(15, 20, 27));
        let scale = layout.scale;
        let advance = scale * GLYPH_ADVANCE;
        let columns = (layout.width / advance).saturating_sub(1) as usize;
        let margin = ((layout.width - columns as u32 * advance) / 2) as i32;
        for (i, &(_, label)) in EN.rows[..self.row_count()].iter().enumerate() {
            let top = layout.top(i);
            let selected = i == self.selected;
            if selected {
                overlay.rect(
                    0,
                    top as i32,
                    layout.width,
                    layout.row,
                    OverlayColor::rgb(37, 61, 78),
                );
            }
            let color = if selected {
                OverlayColor::WHITE
            } else {
                OverlayColor::rgb(196, 209, 218)
            };
            let y = top + layout.row.saturating_sub(8 * scale) / 2;
            let value = self.value(i);
            let cost = self
                .costs
                .median(i)
                .map_or_else(|| "–".to_owned(), |ms| format!("{ms:.2} ms"));
            let value_width = value.chars().count();
            let cost_width = cost.chars().count();
            let label_width = label.chars().count();
            let extra = columns.saturating_sub(label_width + value_width + cost_width + 6);
            let left = label_width + extra.min(20_usize.saturating_sub(label_width));
            let right = columns.saturating_sub(left + 6 + cost_width);
            let mut line = format!("{label:<left$} · {value:<right$} · {cost}");
            if line.chars().count() > columns {
                line = format!("{label}·{value}·{cost}");
            }
            if line.chars().count() > columns {
                line.retain(|ch| ch != ' ');
            }
            if let Some((end, _)) = line.char_indices().nth(columns) {
                line.truncate(end);
            }
            overlay.menu_text(margin, y as i32, scale, color, &line);
        }
        let bottom = layout.top(layout.count);
        let room = size.1.saturating_sub(bottom);
        let height = cp_render::overlay::font::GLYPH_HEIGHT * scale;
        let hint = if self.deferred_locked && self.available && self.selected >= BASE_ROWS - 1 {
            "Ray tracing is read-only"
        } else {
            EN.edit_hint
        };
        if hint.chars().count() <= columns && layout.start >= height + 2 {
            overlay.menu_text(
                margin,
                ((layout.start - height) / 2) as i32,
                scale,
                OverlayColor::rgb(161, 181, 196),
                hint,
            );
        }
        let (footer, color) = if self.has_protected_profile() {
            let warning = ["Changes are temporary | F10 Close", "Changes are temporary"]
                .into_iter()
                .find(|text| text.len() <= columns)
                .unwrap_or("Temporary");
            (warning, OverlayColor::rgb(255, 215, 145))
        } else {
            (EN.shortcuts, OverlayColor::rgb(161, 181, 196))
        };
        if footer.chars().count() <= columns && room >= height + 2 {
            let y = bottom + (room - height) / 2;
            overlay.menu_text(margin, y as i32, scale, color, footer);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;
    use cp_render::overlay::{SOLID, font::UNKNOWN_GLYPH};

    fn menu() -> Menu {
        Menu::new(SettingsFile::parse("", Tier::High).unwrap())
    }

    #[test]
    fn e5_session_only_profiles_lock_deferred_edits_and_still_apply_live_settings() {
        for enabled in [false, true] {
            let profile = SettingsFile::parse(
                &format!("[graphics.ray_tracing]\nenabled = {enabled}\n"),
                Tier::High,
            )
            .unwrap();
            let mut menu = Menu::for_device(profile, true, enabled);
            menu.lock_deferred_edits();
            menu.key(F10, false).unwrap();
            let first = menu.settings();
            assert_eq!(first.ray_tracing.enabled, enabled);
            for i in 11..menu.row_count() {
                menu.selected = i;
                let before = menu.value(i);
                menu.key(ArrowRight, false).unwrap();
                menu.wheel(1.).unwrap();
                assert_eq!(before, menu.value(i));
                assert!(menu.edited_profile().is_none());
            }
            assert_eq!(
                menu.value(11),
                if enabled {
                    "On (read-only)"
                } else {
                    "Off (read-only)"
                }
            );
            let mut overlay = None;
            menu.draw((1280, 720), &mut overlay);
            let shown: String = overlay
                .unwrap()
                .instances()
                .iter()
                .filter(|i| i.glyph < UNKNOWN_GLYPH)
                .map(|i| (b' ' + i.glyph as u8) as char)
                .collect();
            assert!(shown.contains("Raytracingisread-only"));
            assert!(!shown.contains("restart"));
            assert_eq!(menu.settings(), first);
            assert!(menu.take_change().is_none());
            menu.selected = 4;
            menu.key(ArrowRight, false).unwrap();
            assert_ne!(menu.take_change().unwrap().vsync, first.vsync);
        }
    }

    #[test]
    fn e5_ui_submission_is_consumed_once_and_bound_to_its_frame() {
        let settings = Settings::measurement(Some(Tier::High), None).unwrap();
        let mut menu = Menu::for_capture(E5Interface::Graphics, settings, false, false).unwrap();
        let mut overlay = None;
        menu.draw((1920, 1080), &mut overlay);
        menu.record_submission(19, overlay);
        assert!(menu.take_submission(20).is_none());
        let mut overlay = None;
        menu.draw((1920, 1080), &mut overlay);
        menu.record_submission(21, overlay);
        assert!(menu.take_submission(21).is_some());
        assert!(menu.take_submission(21).is_none());
        let mut live = Menu::new(SettingsFile::parse("", Tier::High).unwrap());
        live.record_submission(19, Some(Overlay::new()));
        assert!(live.take_submission(19).is_none());
    }

    #[test]
    fn e5_ui_flight_freezes_the_hint_without_opening_a_menu_or_touching_the_profile() {
        let settings = Settings::measurement(Some(Tier::High), None).unwrap();
        let mut menu = Menu::for_capture(E5Interface::Flight, settings, false, false).unwrap();
        let later = std::time::Instant::now() + std::time::Duration::from_secs(90);
        assert!(menu.shows_flight_hint(later));
        assert!(menu.edited_profile().is_none());
        assert_eq!(menu.settings(), settings);
        assert!(!menu.is_open());
        let mut overlay = None;
        menu.draw((1920, 1080), &mut overlay);
        assert!(overlay.is_none());
        menu.dismiss_flight_hint();
        assert!(!menu.shows_flight_hint(later));
    }

    #[test]
    fn e5_ui_graphics_draws_the_effective_settings_and_real_device_status() {
        for tier in Tier::ALL {
            let settings = Settings::measurement(Some(tier), None).unwrap();
            for available in [false, true] {
                let menu =
                    Menu::for_capture(E5Interface::Graphics, settings, available, false).unwrap();
                assert!(menu.is_open());
                assert!(!menu.shows_flight_hint(std::time::Instant::now()));
                assert!(menu.edited_profile().is_none());
                assert_eq!(menu.settings(), settings);
                assert_eq!(menu.value(0), EN.levels[level_index(tier)]);
                assert_eq!(menu.value(1), "100 %");
                assert_eq!(menu.value(2), "Off");
                let mut overlay = None;
                menu.draw((1920, 1080), &mut overlay);
                let overlay = overlay.unwrap();
                let text: String = overlay
                    .instances()
                    .iter()
                    .filter(|i| i.glyph > 0 && i.glyph < 95)
                    .map(|i| (b' ' + i.glyph as u8) as char)
                    .collect();
                assert!(text.contains("F10Close"));
                assert!(text.contains("Arrowkeystoselectandedit"));
                assert!(text.contains(if available {
                    "RaytracingOff"
                } else {
                    "RaytracingUnavailable"
                }));
                assert!(!text.contains("ms"));
                assert!(menu.costs.median(0).is_none());
                assert!(!overlay.instances().iter().any(|i| i.glyph == UNKNOWN_GLYPH));
            }
        }
    }

    #[test]
    fn ray_shading_and_build_times_are_kept_separate() {
        let mut costs = Costs::default();
        for frame in 0..120 {
            costs.push(
                frame,
                [
                    ("rt_shadows", 0.75),
                    ("rt_diffuse", 1.25),
                    ("rt_build", 0.375),
                ],
            );
        }
        assert_eq!(costs.median(11), Some(2.));
        assert_eq!(costs.median(17), Some(0.375));
        assert_eq!(costs.median(0), Some(2.375));
        assert_eq!(costs.median(12), None);
    }

    #[test]
    fn supported_devices_offer_all_ray_options_and_defer_changes_until_restart() {
        let initial =
            SettingsFile::parse("[graphics.ray_tracing]\nextra=\"future\"\n", Tier::High).unwrap();
        let startup = initial.settings();
        let mut menu = Menu::for_device(initial, true, false);
        assert_eq!(menu.row_count(), 19);
        assert_eq!(menu.value(11), "Off");
        menu.key(F10, false).unwrap();
        for _ in 0..11 {
            menu.key(ArrowDown, false).unwrap();
        }
        for row in 11..19 {
            assert_eq!(menu.selected, row);
            let before = menu.value(row);
            menu.key(ArrowRight, false).unwrap();
            assert_ne!(before, menu.value(row), "row {row}");
            assert_eq!(menu.settings(), startup);
            assert!(menu.take_change().is_none());
            menu.key(ArrowDown, false).unwrap();
        }
        assert_eq!(menu.selected, 0);
        assert_eq!(menu.value(11), "On (restart)");
        for size in [(640, 360), (1280, 720), (1920, 1080)] {
            let mut hud = None;
            menu.draw(size, &mut hud);
            let overlay = hud.unwrap();
            assert!(overlay.instances().iter().all(|i| i.glyph != UNKNOWN_GLYPH));
            let hit = menu.layout(size);
            for row in 0..19 {
                let point = (5., f64::from(hit.top(row)) + 0.5);
                assert_eq!(hit.hit(point), Some(row));
            }
        }
        let profile = menu.edited_profile().unwrap();
        let requested = profile.settings().ray_tracing;
        assert!(requested.enabled);
        let source = profile.to_toml().unwrap();
        assert!(source.contains("future"));
        let saved = SettingsFile::parse(&source, Tier::High).unwrap();
        assert_eq!(saved.settings().ray_tracing, requested);
        let mut live = Menu::for_device(saved, true, true);
        assert_eq!(live.settings().ray_tracing, requested);
        assert_eq!(live.value(11), "On");
        live.key(F10, false).unwrap();
        live.selected = 11;
        live.key(Enter, false).unwrap();
        assert_eq!(live.value(11), "Off (restart)");
        assert!(live.settings().ray_tracing.enabled);
        assert!(live.take_change().is_none());
        live.selected = 4;
        live.key(Enter, false).unwrap();
        let changed = live.take_change().unwrap();
        assert_eq!(changed.ray_tracing, requested);
        assert_ne!(changed.vsync, startup.vsync);
    }

    #[test]
    fn ray_rows_cycle_in_both_directions_and_every_n_is_always_valid() {
        let initial = SettingsFile::parse("", Tier::High).unwrap();
        let mut menu = Menu::for_device(initial, true, false);
        menu.key(F10, false).unwrap();
        for (row, count) in [
            (12, 16),
            (13, 5),
            (14, 3),
            (15, 4),
            (16, 7),
            (17, 3),
            (18, 7),
        ] {
            menu.selected = row;
            let before = menu.value(row);
            for _ in 0..count {
                menu.key(ArrowRight, false).unwrap();
                let rt = menu.profile.settings().ray_tracing;
                if rt.as_update == crate::settings::AsUpdate::EveryN {
                    assert!(rt.n.is_some_and(|n| n > 0));
                }
            }
            assert_eq!(before, menu.value(row));
            menu.key(ArrowLeft, false).unwrap();
            assert_ne!(before, menu.value(row));
            menu.key(NumpadEnter, false).unwrap();
            assert_eq!(before, menu.value(row));
        }
    }

    #[test]
    fn manual_scale_beyond_the_governor_range_is_effective_next_frame() {
        let mut menu = menu();
        menu.key(F10, false).unwrap();
        menu.key(ArrowDown, false).unwrap();
        menu.key(ArrowRight, false).unwrap();
        let change = menu.take_change().unwrap();
        assert_eq!(change.render.render_scale, 1.05);
        assert!(!change.render.dynamic_resolution);
        let saved = menu.edited_profile().unwrap().to_toml().unwrap();
        let reloaded = SettingsFile::parse(&saved, Tier::High).unwrap();
        assert_eq!(reloaded.settings(), change);
    }

    #[test]
    fn a_saved_rt_request_survives_menu_edits_but_stays_inactive() {
        let source = "[graphics.ray_tracing]\nenabled = true\n";
        let mut menu = Menu::new(SettingsFile::parse(source, Tier::High).unwrap());
        assert!(!menu.settings().ray_tracing.enabled);
        assert!(menu.edited_profile().is_none());
        menu.key(F10, false).unwrap();
        menu.key(Enter, false).unwrap();
        assert!(
            menu.edited_profile()
                .unwrap()
                .settings()
                .ray_tracing
                .enabled
        );
        assert!(!menu.take_change().unwrap().ray_tracing.enabled);
    }

    #[test]
    fn e5_flight_hint_ends_on_input_or_timeout_and_does_not_save_a_profile() {
        use KeyCode::*;
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let new = || Menu::new(SettingsFile::parse("", Tier::High).unwrap());
        let mut menu = new();
        assert!(!menu.shows_flight_hint(now));
        menu.arm_flight_hint(now);
        assert!(menu.shows_flight_hint(now + Duration::from_secs(2)));
        assert!(!menu.shows_flight_hint(now + Duration::from_secs(9)));
        menu.dismiss_flight_hint();
        assert!(!menu.shows_flight_hint(now));
        for key in [KeyW, KeyM, KeyT, F1, F2, F10] {
            let mut menu = new();
            let mut hud = false;
            menu.arm_flight_hint(now);
            menu.window_key(key, false, &mut hud).unwrap();
            assert!(!menu.shows_flight_hint(now));
            if key == F10 {
                menu.window_key(Escape, false, &mut hud).unwrap();
                assert!(!menu.shows_flight_hint(now));
            }
            assert!(menu.edited_profile().is_none());
        }
    }

    #[test]
    fn compact_row_keeps_the_label_value_and_milliseconds() {
        let mut menu = menu();
        menu.key(F10, false).unwrap();
        menu.selected = 7;
        menu.key(Enter, false).unwrap();
        menu.key(Enter, false).unwrap();
        for frame in 0..120 {
            menu.costs.push(frame, [("gtao", 12.25)]);
        }
        let mut hud = None;
        menu.draw((1280, 720), &mut hud);
        let hud = hud.unwrap();
        let top = Layout::new((1280, 720)).top(7) as f32;
        let next = Layout::new((1280, 720)).top(8) as f32;
        let row: String = hud
            .instances()
            .iter()
            .filter(|i| i.glyph <= 94 && i.rect[1] >= top && i.rect[1] < next)
            .map(|i| (i.glyph as u8 + b' ') as char)
            .collect();
        assert!(row.starts_with("AmbientocclusionMaximum"), "{row}");
        assert!(row.ends_with("12.25ms"), "{row}");
    }

    #[test]
    fn keyboard_captures_gameplay_only_while_open_and_steps_each_available_row() {
        let mut menu = menu();
        assert!(!menu.key(Escape, false).unwrap());
        assert!(!menu.key(KeyW, false).unwrap());
        assert!(menu.key(F10, false).unwrap());
        assert!(menu.key(F10, true).unwrap());
        assert!(menu.is_open());
        assert!(menu.key(KeyW, false).unwrap());
        assert!(menu.take_change().is_none());
        for index in 0..12 {
            assert_eq!(menu.selected, index);
            let before = menu.settings();
            assert!(menu.key(ArrowRight, false).unwrap());
            if index == 11 {
                assert_eq!(before, menu.settings());
                assert!(menu.take_change().is_none());
                assert_eq!(menu.value(index), "Unavailable");
            } else {
                assert_ne!(before, menu.settings(), "row {index}");
                assert_eq!(menu.take_change(), Some(menu.settings()));
                assert_eq!(menu.take_change(), None);
            }
            assert!(menu.key(ArrowDown, false).unwrap());
        }
        assert_eq!(menu.selected, 0);
        menu.key(ArrowUp, false).unwrap();
        assert_eq!(menu.selected, 11);
        menu.key(Escape, false).unwrap();
        assert!(!menu.is_open());
        assert!(!menu.key(ArrowDown, false).unwrap());
    }

    #[test]
    fn enter_cycles_tiers_and_scale_and_fov_stay_in_range() {
        let mut menu = menu();
        menu.key(F10, false).unwrap();
        for tier in [
            Tier::Ultra,
            Tier::Maximum,
            Tier::Low,
            Tier::Medium,
            Tier::High,
        ] {
            menu.key(Enter, false).unwrap();
            assert_eq!(menu.settings().render.tier, Some(tier));
        }
        for index in [1, 5] {
            menu.selected = index;
            for _ in 0..40 {
                menu.key(ArrowLeft, false).unwrap();
            }
            let low = menu.settings();
            for _ in 0..40 {
                menu.key(ArrowRight, false).unwrap();
            }
            let high = menu.settings();
            if index == 1 {
                assert_eq!(
                    (low.render.render_scale, high.render.render_scale),
                    (0.5, 2.0)
                );
            } else {
                assert_eq!((low.fov_deg, high.fov_deg), (50.0, 100.0));
            }
        }
        assert!(menu.key(F10, false).unwrap());
        assert!(!menu.is_open());
    }

    #[test]
    fn panel_uses_original_glyphs_and_clicks_follow_the_same_coordinates() {
        let mut menu = menu();
        let mut hud = None;
        menu.draw((1280, 720), &mut hud);
        assert!(hud.is_none());
        menu.key(F10, false).unwrap();
        for size in [(640, 360), (1280, 720), (1920, 1080), (3840, 2160)] {
            let mut hud = None;
            menu.draw(size, &mut hud);
            let overlay = hud.unwrap();
            let instances = overlay.instances();
            let panel = instances[0];
            assert_eq!(panel.glyph, SOLID);
            assert_eq!(panel.rect, [0., 0., (size.0 / 3) as f32, size.1 as f32]);
            assert_eq!(panel.color.0[3], 255);
            assert!(instances.len() > 160);
            assert!(instances.iter().all(|i| i.glyph != UNKNOWN_GLYPH
                && i.rect[2] <= panel.rect[2]
                && i.rect[3] <= panel.rect[3]));
            let layout = Layout::new(size);
            let point = (5., f64::from(layout.top(4) + 1));
            menu.selected = 0;
            let vsync = menu.settings().vsync;
            menu.click(size, point).unwrap();
            assert_eq!(menu.selected, 4);
            assert_eq!(menu.settings().vsync, vsync);
            menu.click(size, point).unwrap();
            assert_ne!(menu.settings().vsync, vsync);
            menu.wheel(-1.).unwrap();
            assert_eq!(menu.settings().vsync, vsync);
            menu.click(size, (f64::from(size.0) - 1., point.1)).unwrap();
            assert_eq!(menu.settings().vsync, vsync);
        }
    }

    #[test]
    fn only_a_complete_window_of_distinct_gpu_samples_has_a_stage_cost() {
        let mut costs = Costs::default();
        for i in 0..119 {
            costs.push(
                i,
                [("shadow_maps", 1.5), ("contact", 0.25), ("shadow_cull", 9.)],
            );
            costs.push(i, [("shadow_maps", 12.)]);
        }
        assert_eq!(costs.median(6), None);
        costs.push(119, [("shadow_maps", 8.)]);
        assert_eq!(costs.median(6), Some(1.75));
        assert_eq!(costs.median(7), None);
        for i in 120..240 {
            costs.push(i, [("gtao", 0.5)]);
        }
        assert_eq!(costs.median(7), Some(0.5));
        assert_eq!(costs.median(6), None);
    }
}
