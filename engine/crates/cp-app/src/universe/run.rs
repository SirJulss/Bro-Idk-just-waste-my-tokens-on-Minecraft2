use super::{
    menu::Menu,
    options::{E5Settings, InitialView},
    telescope::EYEPIECES,
    *,
};
use crate::{
    Failure,
    content_check::Pack,
    scene::cube::FlyInput,
    settings::{SettingsFile, default_path},
    stage::{Engine, make_e5_renderer, make_renderer, renderer_config},
};
use cp_core::{math::DVec3, time::Tick};
use cp_render::{
    gpu::{GpuContext, GpuOptions},
    settings::Tier,
    voxel::VoxelRenderer,
    wgpu,
};
use std::{
    collections::BTreeSet,
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{
        DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};
pub(super) fn window(
    route: Option<RouteName>,
    warp: u32,
    tick: Option<Tick>,
    view: InitialView,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    window_with(route, warp, tick, view, None, pack, out)
}

pub(super) fn window_e5(
    route: Option<RouteName>,
    warp: u32,
    tick: Option<Tick>,
    view: InitialView,
    source: &E5Settings,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    window_with(route, warp, tick, view, Some(source.clone()), pack, out)
}

fn live_profile(source: &E5Settings, suggested: Tier) -> Result<SettingsFile, String> {
    match source {
        E5Settings::Default => SettingsFile::load_player(suggested),
        E5Settings::Tier(tier) => SettingsFile::parse(
            &format!("[graphics]\ntier = \"{}\"\n", tier.id()),
            suggested,
        ),
        E5Settings::File(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|why| format!("{}: {why}", path.display()))?;
            SettingsFile::parse(&text, suggested)
                .map_err(|why| format!("{}: {why}", path.display()))
        }
    }
}

fn first_flight(
    source: Option<&E5Settings>,
    route: Option<RouteName>,
    view: InitialView,
    player: Option<&std::path::Path>,
) -> bool {
    matches!(source, Some(E5Settings::Default))
        && route.is_none()
        && view == InitialView::Eye
        && player.is_none_or(|path| matches!(path.try_exists(), Ok(false)))
}

fn live_options(profile: Option<&SettingsFile>) -> GpuOptions {
    GpuOptions {
        ray_query: cfg!(feature = "ray-query")
            && profile.is_some_and(|p| p.settings().ray_tracing.enabled),
        ..Default::default()
    }
}

fn query_available(backend: wgpu::Backend, offered: wgpu::Features) -> bool {
    cfg!(feature = "ray-query")
        && backend == wgpu::Backend::Vulkan
        && offered.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
}

fn window_with(
    route: Option<RouteName>,
    warp: u32,
    tick: Option<Tick>,
    view: InitialView,
    source: Option<E5Settings>,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let event = EventLoop::new().map_err(failure)?;
    event.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        live: None,
        engine: Engine::load(pack)?,
        route,
        warp,
        tick,
        view,
        source,
        error: None,
    };
    event.run_app(&mut app).map_err(failure)?;
    if let Some(e) = app.error {
        return Err(e);
    }
    // Saving on a clean exit keeps disk access out of the frame loop. Explicit
    // CLI profiles are inputs and never replace the player's preferences.
    // A protected fallback never yields a profile to save.
    if matches!(app.source, Some(E5Settings::Default))
        && let Some(live) = &app.live
        && let Some(profile) = live.scene.menu.as_ref().and_then(Menu::edited_profile)
        && let Some(path) = default_path()
    {
        profile.save(&path).map_err(failure)?;
    }
    writeln!(out, "Universe window closed.").map_err(failure)
}
struct App {
    live: Option<Live>,
    engine: Engine,
    route: Option<RouteName>,
    warp: u32,
    tick: Option<Tick>,
    view: InitialView,
    source: Option<E5Settings>,
    error: Option<Failure>,
}
struct Live {
    window: Arc<Window>,
    gpu: GpuContext,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: VoxelRenderer,
    scene: UniverseScene,
    route: Option<(Route, f64)>,
    keys: BTreeSet<KeyCode>,
    last: Instant,
    mouse: (f64, f64),
    captured: bool,
    restore_capture: bool,
    cursor: (f64, f64),
    map_drag: Option<(f64, f64)>,
    warp: u32,
    map_target: f64,
    closing: bool,
}

fn present_mode(vsync: bool) -> wgpu::PresentMode {
    if vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    }
}

/// Keep all live-only motion, including map interpolation and route sampling,
/// outside the paused path. Time spent in the menu does not accumulate.
fn frame_controls(paused: bool, active: impl FnOnce() -> FrameControls) -> FrameControls {
    if paused {
        FrameControls {
            dt_s: 0.,
            warp: 0,
            fly: FlyInput::default(),
            route_sample: None,
        }
    } else {
        active()
    }
}

impl App {
    fn open(&self, event: &ActiveEventLoop) -> Result<Live, Failure> {
        let window = Arc::new(
            event
                .create_window(
                    Window::default_attributes()
                        .with_title("Cubeplanet – Universe")
                        .with_inner_size(PhysicalSize::new(1280, 720)),
                )
                .map_err(failure)?,
        );
        // Validate an explicit opt-in before opening the device. Its adapter
        // supplies the final suggested tier for this same snapshot below.
        let profile = self
            .source
            .as_ref()
            .map(|source| live_profile(source, Tier::High))
            .transpose()
            .map_err(failure)?;
        let options = live_options(profile.as_ref());
        let (gpu, surface) =
            GpuContext::with_surface_blocking(&options, |i| i.create_surface(window.clone()))
                .map_err(failure)?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .ok_or_else(|| Failure::new("unsupported window surface"))?;
        if let Some(fmt) = surface
            .get_capabilities(&gpu.adapter)
            .formats
            .into_iter()
            .find(|f| f.is_srgb())
        {
            config.format = fmt
        }
        let menu = profile
            .map(|profile| {
                let suggested = Tier::suggest(
                    gpu.caps.tier,
                    gpu.caps
                        .available_features
                        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
                );
                let player = matches!(self.source, Some(E5Settings::Default));
                let profile = profile.resuggest(suggested, player).map_err(failure)?;
                let available =
                    query_available(gpu.caps.adapter.backend, gpu.caps.available_features);
                let enabled = available
                    && gpu
                        .caps
                        .enabled_features
                        .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
                if profile.settings().ray_tracing.enabled && !enabled {
                    log::warn!("ray queries unavailable, rendering with raster graphics");
                }
                let mut menu = if available {
                    Menu::for_device(profile, true, enabled)
                } else {
                    Menu::new(profile)
                };
                // A restart reads the profile from disk. Explicit CLI profiles
                // and sessions without a player file never write those edits.
                if !player || default_path().is_none() {
                    menu.lock_deferred_edits();
                }
                Ok::<_, Failure>(menu)
            })
            .transpose()?;
        config.present_mode = present_mode(menu.as_ref().is_none_or(|menu| menu.settings().vsync));
        surface.configure(&gpu.device, &config);
        let create = if menu.is_some() {
            make_e5_renderer
        } else {
            make_renderer
        };
        let mut renderer = create(
            &gpu,
            &self.engine.assets,
            &renderer_config(&gpu, config.format),
        )?;
        let mut scene = UniverseScene::load(
            &mut renderer,
            &gpu,
            &self.engine,
            &UniverseOptions {
                start_tick: self.tick.unwrap_or(Tick::ZERO),
                warp: self.warp,
                ..Default::default()
            },
        )?;
        if self.route.is_none()
            && self.view == InitialView::Eye
            && let Some(opening) = showcase::land_opening(&scene, self.tick)
        {
            scene.set_sample(&opening);
        }
        scene.set_view(match self.view {
            InitialView::Eye => ViewMode::Eye,
            InitialView::Map => ViewMode::Map(MapState::open(scene.camera())),
            InitialView::Telescope => scene.telescope(),
        });
        let route = self.route.map(|n| scene.route(n)).transpose()?;
        if let Some(r) = &route {
            scene.set_sample(&r.sample(0.0));
        }
        if let Some(menu) = menu {
            scene.enable_plants(&mut renderer, &gpu, &self.engine, menu.settings())?;
            if !menu.settings().ray_tracing.enabled {
                renderer.prepare_soft_half(&gpu).map_err(failure)?;
            }
            scene.configure_e5(&mut renderer, &gpu, menu.settings(), governor::Mode::Live)?;
            scene.menu = Some(menu);
        }
        scene.settle_interactive(&mut renderer, &gpu, (config.width, config.height))?;
        // Loading time should not consume the player's reading time.
        if let Some(menu) = &mut scene.menu {
            if menu.has_protected_profile() {
                window.set_title("Cubeplanet – Universe (temporary settings)");
                menu.arm_profile_notice(Instant::now());
            } else if first_flight(
                self.source.as_ref(),
                self.route,
                self.view,
                default_path().as_deref(),
            ) {
                menu.arm_flight_hint(Instant::now());
            }
        }
        Ok(Live {
            window,
            gpu,
            surface,
            config,
            renderer,
            scene,
            route: route.map(|r| (r, 0.0)),
            keys: BTreeSet::new(),
            last: Instant::now(),
            mouse: (0.0, 0.0),
            captured: false,
            restore_capture: false,
            cursor: (0.0, 0.0),
            map_drag: None,
            warp: self.warp,
            map_target: 2.0,
            closing: false,
        })
    }
}
impl Live {
    fn menu_open(&self) -> bool {
        self.scene.menu.as_ref().is_some_and(Menu::is_open)
    }

    fn menu_input(&mut self, e: &WindowEvent) -> Result<bool, String> {
        let Some(menu) = &mut self.scene.menu else {
            return Ok(false);
        };
        let open = menu.is_open();
        if matches!(
            e,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } | WindowEvent::MouseWheel { .. }
        ) {
            menu.dismiss_flight_hint();
        }
        let consumed = match e {
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                match event.physical_key {
                    PhysicalKey::Code(key) => {
                        menu.window_key(key, event.repeat, &mut self.scene.hud)?
                    }
                    _ => open,
                }
            }
            WindowEvent::MouseInput { state, button, .. } if open => {
                if state.is_pressed() && *button == MouseButton::Left {
                    let size = self.window.inner_size();
                    menu.click((size.width, size.height), self.cursor)?;
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } if open => {
                menu.wheel(scroll_steps(*delta))?;
                true
            }
            _ => false,
        };
        if open != menu.is_open() {
            self.keys.clear();
            self.map_drag = None;
            self.last = Instant::now();
            if open {
                self.capture(self.restore_capture);
                self.restore_capture = false;
            } else {
                self.restore_capture = self.captured;
                self.capture(false);
            }
        }
        Ok(consumed)
    }

    fn request_next(&self, event: &ActiveEventLoop, started: Instant) {
        if let Some(menu) = &self.scene.menu {
            let size = self.window.inner_size();
            if size.width == 0 || size.height == 0 {
                event.set_control_flow(ControlFlow::Wait);
                return;
            }
            let limit = menu.settings().frame_limit;
            if limit > 0 {
                let deadline = started + Duration::from_secs_f64(1. / f64::from(limit));
                if deadline > Instant::now() {
                    event.set_control_flow(ControlFlow::WaitUntil(deadline));
                    return;
                }
            }
            event.set_control_flow(ControlFlow::Wait);
        }
        self.window.request_redraw();
    }

    fn capture(&mut self, active: bool) {
        self.captured = active
            && [CursorGrabMode::Locked, CursorGrabMode::Confined]
                .into_iter()
                .any(|mode| self.window.set_cursor_grab(mode).is_ok());
        if !self.captured {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
        }
        self.window.set_cursor_visible(!self.captured);
        self.mouse = (0.0, 0.0)
    }
    fn key(&mut self, k: KeyCode) {
        use KeyCode::*;
        match k {
            Digit1 => self.warp = 1,
            Digit2 => self.warp = 10,
            Digit3 => self.warp = 100,
            Digit4 => self.warp = 1000,
            Digit5 => self.warp = 0,
            F1 => self.scene.hud = !self.scene.hud,
            KeyM => {
                self.route = None;
                self.capture(false);
                if matches!(self.scene.view(), ViewMode::Map(_)) {
                    self.closing = true;
                    self.map_target = 2.0;
                    let start = MapState::open(self.scene.camera());
                    if let ViewMode::Map(mut m) = self.scene.view().clone() {
                        m.focus = start.focus;
                        self.scene.focus_map(m);
                    }
                } else {
                    self.scene
                        .set_view(ViewMode::Map(MapState::open(self.scene.camera())));
                    self.map_target = 2.0;
                    self.closing = false;
                }
            }
            KeyT => {
                self.route = None;
                self.scene
                    .set_view(if matches!(self.scene.view(), ViewMode::Telescope(_)) {
                        ViewMode::Eye
                    } else {
                        self.scene.telescope()
                    });
            }
            Tab | KeyF => {
                if let ViewMode::Map(mut m) = self.scene.view().clone() {
                    let sys = self.scene.system();
                    if k == KeyF {
                        m.focus = MapState::open(self.scene.camera()).focus
                    } else {
                        let now = match m.focus {
                            MapFocus::Body(b) | MapFocus::BodySurface(b, _) => Some(b),
                            _ => None,
                        };
                        let id = sys
                            .ids()
                            .filter(|b| sys.body(*b).cube().is_some())
                            .find(|b| now.is_none_or(|old| *b > old))
                            .or_else(|| sys.ids().find(|b| sys.body(*b).cube().is_some()));
                        if let Some(id) = id {
                            m.focus = MapFocus::Body(id)
                        }
                    }
                    self.scene.focus_map(m);
                }
            }
            _ => (),
        }
    }
    fn scroll(&mut self, steps: f64) {
        match self.scene.view().clone() {
            ViewMode::Eye => {
                self.scene.wheel = (self.scene.wheel + steps.signum() as i32).clamp(-6, 0)
            }
            ViewMode::Map(_) => {
                self.map_target = (self.map_target * 1.25f64.powf(-steps)).clamp(2.0, 2e21)
            }
            ViewMode::Telescope(mut t) => {
                let i = EYEPIECES
                    .iter()
                    .position(|v| *v == t.eyepiece_fov_deg)
                    .unwrap_or(1);
                t.eyepiece_fov_deg =
                    EYEPIECES[(i as i32 + steps.signum() as i32).clamp(0, 4) as usize];
                self.scene.set_view(ViewMode::Telescope(t))
            }
        }
    }
    fn redraw(&mut self) -> Result<(), Failure> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        self.gpu.ensure_alive().map_err(failure)?;
        let mut mode = self.config.present_mode;
        if let Some(menu) = &mut self.scene.menu {
            if let Some(settings) = menu.take_change() {
                mode = present_mode(settings.vsync);
                self.scene.configure_e5(
                    &mut self.renderer,
                    &self.gpu,
                    settings,
                    governor::Mode::Live,
                )?;
            } else {
                menu.observe(self.renderer.latest_timings());
            }
        }
        if let Some(menu) = &self.scene.menu {
            self.renderer
                .set_light_debug(menu.debug())
                .map_err(failure)?;
        }
        if mode != self.config.present_mode
            || size.width != self.config.width
            || size.height != self.config.height
        {
            self.config.present_mode = mode;
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.gpu.device, &self.config)
        }
        let texture = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface = self
                    .gpu
                    .instance
                    .create_surface(self.window.clone())
                    .map_err(failure)?;
                self.surface.configure(&self.gpu.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.gpu.device, &self.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Timeout => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(Failure::new("surface validation failed"));
            }
        };
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f64();
        self.last = now;
        let controls = frame_controls(self.menu_open(), || self.motion_controls(dt));
        self.scene.frame(
            &mut self.renderer,
            &self.gpu,
            &texture.texture.create_view(&Default::default()),
            (size.width, size.height),
            &controls,
        )?;
        self.window.pre_present_notify();
        self.gpu.queue.present(texture);
        Ok(())
    }

    fn motion_controls(&mut self, dt: f64) -> FrameControls {
        let (x, y) = std::mem::take(&mut self.mouse);
        let mut yaw = x * 0.0025;
        let mut pitch = -y * 0.0025;
        if let ViewMode::Map(mut m) = self.scene.view().clone() {
            if self.route.is_none() {
                m.yaw -= yaw.clamp(-0.1, 0.1);
                m.pitch = (m.pitch + pitch.clamp(-0.1, 0.1)).clamp(-1.5, 1.5);
                let max: f64 = if m.distance_m < 4e5 { 1.04 } else { 1.08 };
                let change = ((self.map_target / m.distance_m).ln() * (1.0 - (-dt / 0.2).exp()))
                    .clamp(-max.ln(), max.ln());
                m.distance_m *= change.exp();
                if self.closing && m.distance_m <= 2.001 {
                    self.closing = false;
                    self.scene.set_view(ViewMode::Eye)
                } else {
                    self.scene.set_view(ViewMode::Map(m));
                }
            }
            yaw = 0.0;
            pitch = 0.0;
        }
        let axis = |p, n| {
            f64::from(u8::from(self.keys.contains(&p)))
                - f64::from(u8::from(self.keys.contains(&n)))
        };
        use KeyCode::*;
        let motion = if matches!(self.scene.view(), ViewMode::Eye) {
            DVec3::new(axis(KeyD, KeyA), axis(Space, KeyC), axis(KeyW, KeyS))
        } else {
            DVec3::ZERO
        };
        let sample = self.route.as_mut().map(|(r, t)| {
            let s = r.sample(*t);
            *t += dt;
            s
        });
        if self
            .route
            .as_ref()
            .is_some_and(|(r, t)| *t > r.duration_s())
        {
            log::info!("universe route completed");
            self.route = None;
        }
        FrameControls {
            dt_s: dt,
            warp: self.warp,
            fly: FlyInput {
                yaw,
                pitch,
                motion,
                fast: self.keys.contains(&ShiftLeft) || self.keys.contains(&ShiftRight),
            },
            route_sample: sample,
        }
    }
}

fn scroll_steps(delta: MouseScrollDelta) -> f64 {
    match delta {
        MouseScrollDelta::LineDelta(_, y) => f64::from(y),
        MouseScrollDelta::PixelDelta(p) => p.y / 50.0,
    }
}

impl ApplicationHandler for App {
    fn new_events(&mut self, event: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. })
            && let Some(live) = &self.live
        {
            event.set_control_flow(ControlFlow::Wait);
            live.window.request_redraw();
        }
    }

    fn resumed(&mut self, event: &ActiveEventLoop) {
        if self.live.is_none() {
            match self.open(event) {
                Ok(l) => {
                    l.window.request_redraw();
                    self.live = Some(l)
                }
                Err(e) => {
                    self.error = Some(e);
                    event.exit()
                }
            }
        }
    }
    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, e: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = e
            && let Some(l) = &mut self.live
            && l.captured
            && !l.menu_open()
        {
            l.mouse.0 += delta.0;
            l.mouse.1 += delta.1;
        }
    }
    fn window_event(&mut self, event: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let Some(l) = self.live.as_mut() else { return };
        match l.menu_input(&e) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                log::warn!("graphics setting rejected: {error}");
                return;
            }
        }
        match e {
            WindowEvent::CloseRequested => event.exit(),
            WindowEvent::Resized(size)
                if l.scene.menu.is_some() && size.width != 0 && size.height != 0 =>
            {
                l.window.request_redraw();
            }
            WindowEvent::Focused(false) => {
                l.keys.clear();
                l.map_drag = None;
                l.restore_capture = false;
                l.capture(false)
            }
            WindowEvent::CursorMoved { position, .. } => {
                let next = (position.x, position.y);
                if l.map_drag.is_some() {
                    l.mouse.0 += next.0 - l.cursor.0;
                    l.mouse.1 += next.1 - l.cursor.1;
                }
                l.cursor = next;
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } if matches!(l.scene.view(), ViewMode::Map(_)) => {
                if state == ElementState::Pressed {
                    l.map_drag = Some(l.cursor)
                } else if let Some((x, y)) = l.map_drag.take()
                    && (x - l.cursor.0).hypot(y - l.cursor.1) <= 4.0
                {
                    l.scene
                        .pick_star((l.config.width, l.config.height), l.cursor);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => l.capture(true),
            WindowEvent::MouseWheel { delta, .. } => l.scroll(scroll_steps(delta)),
            WindowEvent::KeyboardInput { event: key, .. } => {
                if let PhysicalKey::Code(k) = key.physical_key {
                    if key.state == ElementState::Pressed {
                        // A key held across a menu transition needs a fresh press.
                        if key.repeat && l.scene.menu.is_some() && !l.keys.contains(&k) {
                            return;
                        }
                        l.keys.insert(k);
                        if !key.repeat {
                            if k == KeyCode::Escape {
                                if l.captured {
                                    l.capture(false)
                                } else {
                                    event.exit()
                                }
                            } else {
                                l.key(k)
                            }
                        }
                    } else {
                        l.keys.remove(&k);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                let started = Instant::now();
                if let Err(e) = l.redraw() {
                    self.error = Some(e);
                    event.exit()
                } else {
                    l.request_next(event, started);
                }
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_render::settings::Tier;

    #[test]
    fn e5_flight_hint_is_exclusive_to_profile_free_manual_eye_starts() {
        use InitialView::{Eye, Map, Telescope};
        let profile = E5Settings::Default;
        let known = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let missing = known.with_file_name("nonexistent-player-for-hint.toml");
        assert!(first_flight(Some(&profile), None, Eye, None));
        assert!(first_flight(Some(&profile), None, Eye, Some(&missing)));
        assert!(!first_flight(Some(&profile), None, Eye, Some(&known)));
        assert!(!first_flight(None, None, Eye, None));
        assert!(!first_flight(
            Some(&E5Settings::File(missing)),
            None,
            Eye,
            None
        ));
        assert!(!first_flight(
            Some(&E5Settings::Tier(Tier::High)),
            None,
            Eye,
            None
        ));
        assert!(!first_flight(
            Some(&profile),
            Some(RouteName::Night),
            Eye,
            None
        ));
        for mode in [Map, Telescope] {
            assert!(!first_flight(Some(&profile), None, mode, None));
        }
    }

    #[test]
    fn device_creation_needs_a_runtime_request_and_a_ray_query_build() {
        let request = "[graphics.ray_tracing]\nenabled=true\n";
        let profile = SettingsFile::parse(request, Tier::High).unwrap();
        assert_eq!(
            live_options(Some(&profile)).ray_query,
            cfg!(feature = "ray-query")
        );
        assert!(!live_options(None).ray_query);
        for tier in Tier::ALL {
            let off = live_profile(&options::E5Settings::Tier(tier), Tier::High).unwrap();
            assert!(!live_options(Some(&off)).ray_query);
        }
        let suggested = profile.resuggest(Tier::Medium, false).unwrap();
        assert!(suggested.settings().ray_tracing.enabled);
        assert_eq!(suggested.settings().render.tier, Some(Tier::Medium));
        assert_eq!(suggested.to_toml().unwrap(), request);
        let ray = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        for backend in [wgpu::Backend::Dx12, wgpu::Backend::Vulkan] {
            for supported in [wgpu::Features::empty(), ray] {
                assert_eq!(
                    query_available(backend, supported),
                    cfg!(feature = "ray-query")
                        && backend == wgpu::Backend::Vulkan
                        && supported.contains(ray)
                );
            }
        }
    }

    #[test]
    fn pausing_suppresses_motion_and_does_not_sample_the_route() {
        let paused = frame_controls(true, || panic!("paused route advanced"));
        assert_eq!(paused.dt_s, 0.);
        assert_eq!(paused.warp, 0);
        assert_eq!(paused.fly, FlyInput::default());
        assert!(paused.route_sample.is_none());
    }

    #[test]
    fn explicit_live_tiers_keep_their_own_dynamic_resolution_and_reject_missing_files() {
        let profile = live_profile(&options::E5Settings::Tier(Tier::High), Tier::Low).unwrap();
        assert_eq!(profile.settings().render.tier, Some(Tier::High));
        assert!(profile.settings().render.dynamic_resolution);
        let missing = options::E5Settings::File(std::path::PathBuf::new());
        assert!(live_profile(&missing, Tier::High).is_err());
    }
}
