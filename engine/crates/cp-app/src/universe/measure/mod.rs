//! Headless tools for the loaded universe (UNIVERSUM §8.4).
pub mod acceptance;
pub mod bench;
mod encode;
mod float_target;
mod generation;
mod hdr;
mod holes;
mod instruments;
mod lighting;
mod map_checks;
pub mod metrics;
mod photometry;
pub mod probe;
mod report;
#[cfg(test)]
mod selection;
pub mod shot;
mod silhouette;
mod star_detection;
mod tracking;
use super::{
    FrameControls, RouteSample, UniverseFrameReport, UniverseOptions, UniverseScene, failure,
    options::UniverseArgs,
};
use crate::{
    Failure,
    shot::SHOT_FORMAT,
    stage::{self, Engine},
};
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
struct Session {
    scene: UniverseScene,
    renderer: VoxelRenderer,
    target: HeadlessTarget,
    float_target: Option<float_target::FloatTarget>,
    gpu: GpuContext,
    engine: Engine,
    settles: u32,
}
impl Session {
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
        )
    }
    fn open(mode: StreamMode) -> Result<Self, Failure> {
        Self::configured(mode, None)
    }
    fn configured(mode: StreamMode, taa: Option<bool>) -> Result<Self, Failure> {
        Self::with_target(mode, taa, false)
    }
    fn with_target(mode: StreamMode, taa: Option<bool>, floating: bool) -> Result<Self, Failure> {
        let gpu = stage::open_headless()?;
        let engine = Engine::new()?;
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
        let mut renderer = stage::make_renderer(&gpu, &engine.assets, &config)?;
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
        let scene = UniverseScene::load(
            &mut renderer,
            &gpu,
            &engine,
            &UniverseOptions {
                mode,
                ..Default::default()
            },
        )?;
        Ok(Self {
            scene,
            renderer,
            target,
            float_target,
            gpu,
            engine,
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
pub(super) fn run_command(args: &UniverseArgs, out: &mut dyn Write) -> Result<(), Failure> {
    match args {
        UniverseArgs::Acceptance => acceptance::run(out),
        UniverseArgs::Probe(name) => {
            write!(out, "{}", encode::report(&probe::measure(*name)?)).map_err(failure)
        }
        UniverseArgs::Bench {
            route,
            check,
            frames,
            out: path,
        } => {
            let report = bench::measure(*route, *check, *frames)?;
            crate::write_file(path, encode::report(&report).as_bytes())?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        UniverseArgs::Shot { source, out: path } => {
            shot::run(source, path)?;
            writeln!(out, "{}", path.display()).map_err(failure)
        }
        _ => Err(Failure::new("expected a measurement command")),
    }
}
