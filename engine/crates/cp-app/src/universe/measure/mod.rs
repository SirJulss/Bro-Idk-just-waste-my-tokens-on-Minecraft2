//! Headless tools for the loaded universe (UNIVERSUM §8.4).
pub mod acceptance;
pub mod bench;
mod ciede2000;
mod coast;
mod colours;
mod encode;
mod float_target;
mod generation;
mod golden;
mod hdr;
mod holes;
mod instruments;
#[cfg(test)]
pub(super) mod light_cost;
#[cfg(test)]
pub(super) use light_cost::meadow_eye;
mod lighting;
mod map_checks;
pub mod metrics;
mod photometry;
pub mod probe;
mod report;
mod rim;
#[cfg(test)]
mod selection;
mod shadows;
pub mod shot;
mod silhouette;
mod star_detection;
#[cfg(test)]
mod sun_drift;
mod tracking;
mod trees;
mod zenith;
use super::{
    FrameControls, RouteSample, UniverseFrameReport, UniverseOptions, UniverseScene, failure,
    options::UniverseArgs, worlds::HomeTerrain,
};
use crate::{
    Failure,
    content_check::Pack,
    shot::SHOT_FORMAT,
    stage::{self, Engine},
};
use crate::{json::Json, settings::Settings};
use cp_render::{
    gpu::GpuContext,
    headless::{HeadlessTarget, RgbaImage},
    voxel::VoxelRenderer,
};
use cp_stream::StreamMode;
use std::io::Write;

const SIZE: (u32, u32) = (1920, 1080);
/// E4 keeps the E3 route sections and adds the universe measurements.
pub const REPORT_SCHEMA: u32 = 3;

#[test]
fn e5_reports_include_effective_settings_and_full_width_fingerprint() {
    let settings = crate::settings::Settings::measurement(None, None).unwrap();
    let report = e5_report(
        crate::json::Json::object().with("schema", REPORT_SCHEMA),
        settings,
        Pack::Frozen,
    );
    let read = crate::json::Json::parse(&encode::report(&report)).unwrap();
    assert_eq!(read.at("renderer").unwrap().as_str(), Some("universe-e5"));
    assert_eq!(read.at("pack").unwrap().as_str(), Some("frozen"));
    assert_eq!(read.at("settings.tier").unwrap().as_str(), Some("high"));
    assert_eq!(read.at("settings.render_scale").unwrap().as_f64(), Some(1.));
    assert_eq!(
        read.at("settings.dynamic_resolution").unwrap().as_bool(),
        Some(false)
    );
    assert_eq!(
        read.at("settings_hash").unwrap().as_str(),
        Some(format!("{:016x}", settings.fingerprint()).as_str())
    );
    assert_eq!(
        read.at("schema").unwrap().as_i64(),
        Some(i64::from(REPORT_SCHEMA))
    );
}
/// What a measurement opens: the renderer (`None` is E4's) and the content pack.
#[derive(Clone, Copy)]
struct Setup {
    settings: Option<Settings>,
    pack: Pack,
}
impl Setup {
    /// E4's renderer with the pack its commands read.
    #[cfg(test)]
    fn e4() -> Self {
        Self {
            settings: None,
            pack: crate::content_check::pack_for(crate::content_check::Reader::UniverseE4, None),
        }
    }
    fn e5(settings: Settings, pack: Pack) -> Self {
        Self {
            settings: Some(settings),
            pack,
        }
    }
}
struct Session {
    scene: UniverseScene,
    renderer: VoxelRenderer,
    target: HeadlessTarget,
    float_target: Option<float_target::FloatTarget>,
    gpu: GpuContext,
    engine: Engine,
    pack: Pack,
    settles: u32,
}
impl Session {
    fn measured_memory(&self) -> cp_render::voxel::MemoryReport {
        full_memory(
            self.renderer.memory(),
            self.scene.sky_memory(),
            self.target.size(),
        )
    }

    /// Includes sky, map and all other pipelines held by this session's instance.
    fn live_pipelines(&self) -> Result<usize, Failure> {
        self.gpu
            .instance
            .generate_report()
            .map(|report| {
                report.hub.render_pipelines.num_kept_from_user
                    + report.hub.compute_pipelines.num_kept_from_user
            })
            .ok_or_else(|| failure("missing E5 pipeline report"))
    }

    // Load the same snapshots and face maps in a separate renderer. This reference
    // does not stream and must not contend for the route's disk-cache writer lock.
    fn reference_world(&self) -> Result<super::Worlds, Failure> {
        let mut renderer =
            stage::make_renderer(&self.gpu, &self.engine.assets, self.renderer.config())?;
        super::Worlds::load(
            &mut renderer,
            &self.gpu,
            &self.engine,
            cp_stream::StreamConfig {
                disk: None,
                ..super::frame::stream_config(StreamMode::DETERMINISTIC)
            },
            HomeTerrain::Authored,
        )
    }
    fn open_render(
        mode: StreamMode,
        taa: Option<bool>,
        floating: bool,
        setup: Setup,
    ) -> Result<Self, Failure> {
        Self::open_on(mode, taa, floating, setup, HomeTerrain::Authored)
    }

    fn open_on(
        mode: StreamMode,
        taa: Option<bool>,
        floating: bool,
        setup: Setup,
        terrain: HomeTerrain,
    ) -> Result<Self, Failure> {
        let settings = setup.settings;
        let gpu = if settings.is_some_and(|s| s.ray_tracing.enabled) {
            let options = cp_render::gpu::GpuOptions {
                ray_query: true,
                ..Default::default()
            };
            GpuContext::new_blocking(&options, None).map_err(failure)?
        } else {
            stage::open_headless()?
        };
        let engine = Engine::load(setup.pack)?;
        let mut config = stage::renderer_config(
            &gpu,
            if floating {
                cp_render::wgpu::TextureFormat::Rgba16Float
            } else {
                SHOT_FORMAT
            },
        );
        if let Some(on) = taa {
            config.temporal_aa = on;
        }
        let create = if settings.is_some() {
            stage::make_e5_renderer
        } else {
            stage::make_renderer
        };
        let mut renderer = create(&gpu, &engine.assets, &config)?;
        #[cfg(test)]
        if let Some(probe) = light_cost::probe() {
            renderer.set_wall_probe(probe);
        }
        let target = HeadlessTarget::new(
            &gpu,
            SIZE.0,
            SIZE.1,
            if floating {
                cp_render::wgpu::TextureFormat::Rgba8Unorm
            } else {
                SHOT_FORMAT
            },
        )
        .map_err(failure)?;
        let float_target = floating
            .then(|| float_target::FloatTarget::new(&gpu, &target))
            .transpose()?;
        let mut scene = UniverseScene::load_on(
            &mut renderer,
            &gpu,
            &engine,
            &UniverseOptions {
                mode,
                ..Default::default()
            },
            terrain,
        )?;
        if let Some(settings) = settings {
            use super::governor::Mode;
            let policy = if mode == StreamMode::Realtime {
                Mode::Measurement
            } else {
                Mode::Deterministic
            };
            scene.configure_e5(&mut renderer, &gpu, settings, policy)?;
        } else {
            scene.use_reference_labels();
        }
        Ok(Self {
            scene,
            renderer,
            target,
            float_target,
            gpu,
            engine,
            pack: setup.pack,
            settles: 0,
        })
    }
    fn settle(&mut self, s: &RouteSample) -> Result<(), Failure> {
        self.scene.set_sample(s);
        self.scene.settle(&mut self.renderer, &self.gpu, SIZE)?;
        self.settles += 1;
        Ok(())
    }
    fn frame(&mut self, s: RouteSample) -> Result<UniverseFrameReport, Failure> {
        self.scene.frame(
            &mut self.renderer,
            &self.gpu,
            self.float_target
                .as_ref()
                .map_or_else(|| self.target.view(), |t| &t.view),
            SIZE,
            &FrameControls {
                dt_s: 1.0 / 60.0,
                warp: 0,
                fly: Default::default(),
                route_sample: Some(s),
            },
        )
    }
    fn wait(&mut self) -> Result<(), Failure> {
        self.renderer.wait_for_gpu(&self.gpu).map_err(failure)
    }
    fn image(&self) -> Result<RgbaImage, Failure> {
        if let Some(t) = &self.float_target {
            return t.image(&self.gpu, &self.target);
        }
        self.target.capture_image(&self.gpu).map_err(failure)
    }
    fn warm(&mut self, s: &RouteSample, frames: u32) -> Result<(), Failure> {
        for _ in 0..frames {
            self.frame(s.clone())?;
            self.wait()?;
        }
        Ok(())
    }
}
/// Add the live sky, map and final RGBA8 output that sit outside VoxelRenderer.
/// The headless copy destination is a separate, row-aligned buffer.
fn full_memory(
    mut report: cp_render::voxel::MemoryReport,
    (textures, buffers, bins): (u64, u64, u64),
    (w, h): (u32, u32),
) -> cp_render::voxel::MemoryReport {
    report.textures += textures;
    report.objects += buffers;
    report.targets += bins + u64::from(w) * u64::from(h) * 4;
    report.staging += u64::from(cp_render::headless::padded_bytes_per_row(w)) * u64::from(h);
    report.summed()
}

#[test]
fn e5_memory_records_the_live_sky_once_and_pads_the_headless_rows() {
    let active = cp_render::voxel::MemoryReport {
        targets: 3,
        textures: 5,
        objects: 7,
        staging: 11,
        ..Default::default()
    }
    .summed();
    let report = full_memory(active, (17, 23, 29), (65, 2));
    assert_eq!(report.targets, 3 + 29 + 65 * 2 * 4);
    assert_eq!(report.textures, 5 + 17);
    assert_eq!(report.objects, 7 + 23);
    assert_eq!(report.staging, 11 + 512 * 2);
    assert_eq!(
        report.total,
        active.total + 17 + 23 + 29 + 65 * 2 * 4 + 512 * 2
    );
}
/// The common end of every E5 report: renderer, content pack and effective settings.
pub(crate) fn e5_report(report: Json, settings: Settings, pack: Pack) -> Json {
    report
        .with("pack", pack.id())
        .with("renderer", "universe-e5")
        .with("settings_hash", format!("{:016x}", settings.fingerprint()))
        .with("settings", settings.report())
}

#[test]
fn e5_executable_and_tests_find_the_matching_home_system_and_presets() {
    let active = crate::content_check::pack_dir(crate::content_check::pack_for(
        crate::content_check::Reader::UniverseE5,
        None,
    ))
    .unwrap();
    let compiled = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base");
    for file in [
        "systems/home.toml",
        "render/tiers.toml",
        "render/clouds.toml",
    ] {
        let runtime = std::fs::read(active.join(file)).unwrap();
        let expected = std::fs::read(compiled.join(file)).unwrap();
        assert!(
            runtime == expected,
            "runtime content differs from the E5 build: {}",
            active.join(file).display()
        );
    }
}

pub(super) fn run_e5(
    command: &super::options::E5Command,
    settings: Settings,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    use super::options::{E5Command, E5ShotSource};
    if matches!(command, E5Command::Acceptance) {
        return acceptance::e5_guarded(out);
    }
    if let E5Command::Probe(super::options::E5Probe::Inspection(name)) = command {
        let data = instruments::inspect(*name, settings, pack)?;
        return out
            .write_all(encode::report(&e5_report(data, settings, pack)).as_bytes())
            .map_err(failure);
    }
    if matches!(command, E5Command::Probe(super::options::E5Probe::Shadows)) {
        let data = shadows::probe(settings, pack)?;
        return out
            .write_all(encode::report(&e5_report(data, settings, pack)).as_bytes())
            .map_err(failure);
    }
    if let E5Command::Shot {
        source: E5ShotSource::Interface(screen),
        out: path,
    } = command
    {
        return shot::interface(*screen, path, settings, pack, out);
    }
    if let E5Command::Shot {
        source: E5ShotSource::NightAir(metres),
        out: path,
    } = command
    {
        return shot::night_air(*metres, path, settings, pack, out);
    }
    if let E5Command::Shot {
        source: E5ShotSource::Colours,
        out: path,
    } = command
    {
        return colours::shot(path, settings, pack, out);
    }
    if let E5Command::Shot {
        source: source @ (E5ShotSource::Trees { .. } | E5ShotSource::TreeSolo(_)),
        out: path,
    } = command
    {
        return trees::shot(*source, path, settings, pack, out);
    }
    if let E5Command::Shot {
        source: E5ShotSource::Named(name),
        out: path,
    } = command
    {
        return shot::named(*name, path, settings, pack, out);
    }
    // Reuse a numbered pose or route, preserving the E5 configuration across every control session.
    let args = command
        .clone()
        .into_runtime()
        .map_err(|_| failure("this E5 fixture is not installed"))?;
    let setup = Setup::e5(settings, pack);
    let report = |item| encode::report(&e5_report(item, settings, pack));
    match args {
        UniverseArgs::Probe(name) => {
            let data = probe::with_setup(name, setup)?;
            let data = acceptance::with_conditions(data);
            out.write_all(report(data).as_bytes()).map_err(failure)
        }
        UniverseArgs::Bench {
            route,
            check,
            frames,
            out: path,
        } => {
            let data = bench::with_setup(route, check, frames, setup)?;
            let data = acceptance::with_conditions(data);
            crate::write_file(&path, report(data).as_bytes())?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        UniverseArgs::Shot { source, out: path } => {
            shot::with_setup(&source, &path, setup)?;
            let mut receipt = path.as_os_str().to_os_string();
            receipt.push(".json");
            let data = Json::object()
                .with("source", format!("{source:?}"))
                .with("width", SIZE.0)
                .with("height", SIZE.1);
            crate::write_file(std::path::Path::new(&receipt), report(data).as_bytes())?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        _ => Err(failure("expected an E5 measurement command")),
    }
}

pub(super) fn run_command(
    args: &UniverseArgs,
    pack: Pack,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let setup = Setup {
        settings: None,
        pack,
    };
    match args {
        UniverseArgs::Acceptance => acceptance::run(pack, out),
        UniverseArgs::Probe(name) => {
            let report = probe::with_setup(*name, setup)?.with("pack", pack.id());
            write!(out, "{}", encode::report(&report)).map_err(failure)
        }
        UniverseArgs::Bench {
            route,
            check,
            frames,
            out: path,
        } => {
            let report = bench::with_setup(*route, *check, *frames, setup)?.with("pack", pack.id());
            crate::write_file(path, encode::report(&report).as_bytes())?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        UniverseArgs::Shot { source, out: path } => {
            shot::with_setup(source, path, setup)?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        _ => Err(Failure::new("expected a measurement command")),
    }
}
