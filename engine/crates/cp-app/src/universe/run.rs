use super::{options::InitialView, telescope::EYEPIECES, *};
use crate::{
    Failure,
    scene::cube::FlyInput,
    stage::{Engine, make_renderer, renderer_config},
};
use cp_core::{math::DVec3, time::Tick};
use cp_render::{
    gpu::{GpuContext, GpuOptions},
    voxel::VoxelRenderer,
    wgpu,
};
use std::{collections::BTreeSet, io::Write, sync::Arc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{DeviceEvent, DeviceId, ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};
pub(super) fn window(
    route: Option<RouteName>,
    warp: u32,
    tick: Tick,
    view: InitialView,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let event = EventLoop::new().map_err(failure)?;
    event.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        live: None,
        engine: Engine::new()?,
        route,
        warp,
        tick,
        view,
        error: None,
    };
    event.run_app(&mut app).map_err(failure)?;
    if let Some(e) = app.error {
        return Err(e);
    }
    writeln!(out, "Universe window closed.").map_err(failure)
}
struct App {
    live: Option<Live>,
    engine: Engine,
    route: Option<RouteName>,
    warp: u32,
    tick: Tick,
    view: InitialView,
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
    cursor: (f64, f64),
    map_drag: Option<(f64, f64)>,
    warp: u32,
    map_target: f64,
    closing: bool,
}
impl App {
    fn open(&self, event: &ActiveEventLoop) -> Result<Live, Failure> {
        let window = Arc::new(
            event
                .create_window(
                    Window::default_attributes()
                        .with_title("Cubeplanet – Universum")
                        .with_inner_size(PhysicalSize::new(1280, 720)),
                )
                .map_err(failure)?,
        );
        let (gpu, surface) = GpuContext::with_surface_blocking(&GpuOptions::default(), |i| {
            i.create_surface(window.clone())
        })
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
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&gpu.device, &config);
        let mut renderer = make_renderer(
            &gpu,
            &self.engine.assets,
            &renderer_config(&gpu, config.format),
        )?;
        let mut scene = UniverseScene::load(
            &mut renderer,
            &gpu,
            &self.engine,
            &UniverseOptions {
                start_tick: self.tick,
                warp: self.warp,
                ..Default::default()
            },
        )?;
        scene.set_view(match self.view {
            InitialView::Eye => ViewMode::Eye,
            InitialView::Map => ViewMode::Map(MapState::open(scene.camera())),
            InitialView::Telescope => scene.telescope(),
        });
        let route = self.route.map(|n| scene.route(n)).transpose()?;
        if let Some(r) = &route {
            scene.set_sample(&r.sample(0.0));
        }
        scene.settle_interactive(&mut renderer, &gpu, (config.width, config.height))?;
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
            cursor: (0.0, 0.0),
            map_drag: None,
            warp: self.warp,
            map_target: 2.0,
            closing: false,
        })
    }
}
impl Live {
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
        if size.width != self.config.width || size.height != self.config.height {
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
        self.scene.frame(
            &mut self.renderer,
            &self.gpu,
            &texture.texture.create_view(&Default::default()),
            (size.width, size.height),
            &FrameControls {
                dt_s: dt,
                warp: self.warp,
                fly: FlyInput {
                    yaw,
                    pitch,
                    motion,
                    fast: self.keys.contains(&ShiftLeft) || self.keys.contains(&ShiftRight),
                },
                route_sample: sample,
            },
        )?;
        self.window.pre_present_notify();
        self.gpu.queue.present(texture);
        Ok(())
    }
}
impl ApplicationHandler for App {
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
        {
            l.mouse.0 += delta.0;
            l.mouse.1 += delta.1;
        }
    }
    fn window_event(&mut self, event: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        let Some(l) = self.live.as_mut() else { return };
        match e {
            WindowEvent::CloseRequested => event.exit(),
            WindowEvent::Focused(false) => {
                l.keys.clear();
                l.map_drag = None;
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
            WindowEvent::MouseWheel { delta, .. } => l.scroll(match delta {
                MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                MouseScrollDelta::PixelDelta(p) => p.y / 50.0,
            }),
            WindowEvent::KeyboardInput { event: key, .. } => {
                if let PhysicalKey::Code(k) = key.physical_key {
                    if key.state == ElementState::Pressed {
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
                if let Err(e) = l.redraw() {
                    self.error = Some(e);
                    event.exit()
                } else {
                    l.window.request_redraw();
                }
            }
            _ => (),
        }
    }
}
