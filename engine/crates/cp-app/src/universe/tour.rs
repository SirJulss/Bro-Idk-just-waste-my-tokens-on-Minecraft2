//! A photographic inventory of the loaded home system, using the E4 eye camera.
mod ground;
mod poses;
mod sheet;
#[cfg(test)]
mod tests;
// The showcase's owner set fits its body portraits like the tour's orbit views and shows the
// sun from the tour's view.
pub(super) use poses::{orbit, orbit_view};

use super::{FrameControls, RouteSample, UniverseOptions, UniverseScene, ViewMode, failure};
use crate::{
    Failure,
    content_check::{Reader, pack_for, require_pack_dir},
    image,
    shot::SHOT_FORMAT,
    stage::{self, Engine},
    write_file,
};
use cp_core::ids::BodyId;
use cp_render::{
    gpu::GpuContext,
    headless::{HeadlessTarget, RgbaImage},
    voxel::VoxelRenderer,
};
use cp_stream::StreamMode;
use cp_universe::SystemDef;
use std::{io::Write, path::Path};

const SIZE: (u32, u32) = (1920, 1080);

fn short_key(key: &str) -> &str {
    key.split_once(':').expect("validated body key").1
}

pub(super) fn home_system() -> Result<SystemDef, Failure> {
    let pack = require_pack_dir(pack_for(Reader::Tour, None))?;
    crate::scene::cube::load_body(&pack.join("systems"), crate::scene::cube::HEIMAT)
        .map(|(sys, _)| sys)
}

pub(super) fn selection(
    system: &SystemDef,
    keys: Option<&[String]>,
) -> Result<Vec<BodyId>, Failure> {
    let Some(keys) = keys else {
        return Ok(system.ids().collect());
    };
    let mut ids = Vec::new();
    for key in keys {
        let mut matches = system.ids().filter(|&id| {
            let full = &system.body(id).key;
            key == full || key == short_key(full)
        });
        let id = matches.next().ok_or_else(|| {
            let valid = system
                .bodies()
                .iter()
                .map(|b| b.key.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            failure(format!("unknown tour body {key}; valid keys: {valid}"))
        })?;
        if matches.next().is_some() {
            return Err(failure(format!(
                "ambiguous tour body {key}, use namespace:name"
            )));
        }
        if ids.contains(&id) {
            return Err(failure(format!("duplicate tour body {key}")));
        }
        ids.push(id);
    }
    Ok(ids)
}

fn capture(
    scene: &mut UniverseScene,
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    target: &HeadlessTarget,
    sample: RouteSample,
) -> Result<RgbaImage, Failure> {
    let size = target.size();
    scene.set_sample(&sample);
    scene.settle(renderer, gpu, size)?;
    let controls = FrameControls {
        dt_s: 1.0 / 60.0,
        warp: 0,
        fly: Default::default(),
        route_sample: Some(sample),
    };
    for _ in 0..32 {
        scene.frame(renderer, gpu, target.view(), size, &controls)?;
        renderer.wait_for_gpu(gpu).map_err(failure)?;
    }
    target.capture_image(gpu).map_err(failure)
}

/// Each body starts at the same renderer frame, with empty residency and TAA history.
fn capture_body(
    gpu: &GpuContext,
    engine: &Engine,
    target: &HeadlessTarget,
    id: BodyId,
    time: cp_universe::SimTime,
    log: &mut dyn Write,
    mut emit: impl FnMut(usize, &str, &RgbaImage) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let mut renderer = stage::make_renderer(
        gpu,
        &engine.assets,
        &stage::renderer_config(gpu, SHOT_FORMAT),
    )?;
    let mut scene = UniverseScene::load(
        &mut renderer,
        gpu,
        engine,
        &UniverseOptions {
            mode: StreamMode::DETERMINISTIC,
            ..Default::default()
        },
    )?;
    let sys = scene.system();
    let body = sys.body(id);
    let key = body.key.clone();
    let orbit = poses::orbit_view(sys, id, time);
    let mut views = vec![("orbit", orbit)];
    if body.cube().is_some() {
        let sun = sys
            .body_frame_at(id, time)
            .point_to_body(sys.sun_pose(time).centre)
            .normalize();
        let phase = orbit.position.normalize().dot(sun).acos().to_degrees();
        let (lit, _) = poses::illumination(orbit, body.reference_radius(), sun);
        let g = ground::choose(sys, id, time, engine)
            .map_err(|e| failure(format!("{key}-ground: {e}")))?;
        writeln!(
            log,
            "{key}: phase {phase:.2} deg, lit {:.2}%, ground sun {:.2} deg, visible relief {:.1} m",
            lit * 100.,
            g.elevation,
            g.relief
        )
        .map_err(failure)?;
        if g.widened || !(25.0..=40.).contains(&g.elevation) {
            writeln!(
                log,
                "warning: {key} used the fallback ground search (sun {:.2} deg, relief {:.1} m)",
                g.elevation, g.relief
            )
            .map_err(failure)?;
        }
        views.push(("approach", poses::approach(sys, id, time)));
        views.push(("ground", g.camera));
    } else {
        writeln!(
            log,
            "{key}: emitting star; phase, lit share, ground sun and relief inapplicable"
        )
        .map_err(failure)?;
    }
    for (column, (view, camera)) in views.into_iter().enumerate() {
        let sample = RouteSample {
            time,
            camera,
            view: ViewMode::Eye,
            observer: None,
        };
        let im = capture(&mut scene, &mut renderer, gpu, target, sample)
            .map_err(|e| failure(format!("{key}-{view}: {e}")))?;
        emit(column, view, &im)?;
    }
    Ok(())
}

pub(super) fn run(keys: Option<&[String]>, dir: &Path, log: &mut dyn Write) -> Result<(), Failure> {
    let sys = home_system()?;
    let ids = selection(&sys, keys)?;
    let engine = Engine::load(pack_for(Reader::Tour, None))?;
    let (time, fallback) = poses::epoch(&sys, &engine)?;
    writeln!(log, "Tour epoch: tick {}", time.tick.0).map_err(failure)?;
    if let Some(reason) = fallback {
        writeln!(
            log,
            "warning: epoch fallback at tick {}: {reason}",
            time.tick.0
        )
        .map_err(failure)?;
    }
    let gpu = stage::open_headless()?;
    let target = HeadlessTarget::new(&gpu, SIZE.0, SIZE.1, SHOT_FORMAT).map_err(failure)?;
    let mut sheet = sheet::Sheet::new(ids.len());
    let output = sheet::Output::new(dir)?;
    let mut names = Vec::new();
    for (row, id) in ids.into_iter().enumerate() {
        let body = sys.body(id);
        let name = super::hud::name(&body.key, &body.display_name);
        let short = short_key(&body.key);
        let stem = if sys
            .bodies()
            .iter()
            .any(|b| b.key != body.key && short_key(&b.key) == short)
        {
            body.key.replace(':', "-")
        } else {
            short.to_owned()
        };
        capture_body(&gpu, &engine, &target, id, time, log, |column, view, im| {
            let png = image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb)
                .map_err(failure)?;
            let filename = format!("{stem}-{view}.png");
            write_file(&output.staging.join(&filename), &png)?;
            names.push(filename);
            sheet.add(row, column, &format!("{name} / {view}"), im);
            Ok(())
        })?;
    }
    sheet.save(&output.staging.join("tour.png"))?;
    output.publish(dir, &names)?;
    for name in names {
        writeln!(log, "{}", dir.join(name).display()).map_err(failure)?;
    }
    let path = dir.join("tour.png");
    writeln!(log, "{}", path.display()).map_err(failure)
}
