//! Verify candidate catalogue peaks against the same sky with catalogue splats disabled.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    universe::{RouteSample, UniverseFrameReport, Worlds, light, sky_data::Extras},
};
use cp_render::voxel::FrameInput;

pub(super) fn confirmed(
    s: &mut Session,
    world: &Worlds,
    pose: &RouteSample,
    frame: &UniverseFrameReport,
    peaks: &[(usize, usize)],
) -> Result<Vec<(usize, usize)>, Failure> {
    let c = displayed(s, pose, frame)?;
    let f = world.sys.frames_at(pose.time);
    let light = light::calculate(
        world,
        light::LightInput {
            frames: &f,
            camera: c,
            env: frame.environment,
            mode: &pose.view,
            width: SIZE.0,
            height: SIZE.1,
            old_exposure: 0.,
            dt: 0.,
            isolate: None,
        },
    );
    let camera = c.render();
    let mut extras = Extras::load(&s.gpu, &s.engine, s.target.format())?;
    extras.sky.set_frame(&light.sky);
    s.renderer.set_pre_exposure(light.sky.exposure);
    s.renderer.set_space(light.space, light.clouds);
    s.renderer
        .set_universe(&s.gpu, Some(light.data.bytes()))
        .map_err(failure)?;
    let replay = |s: &mut Session, extras: &mut Extras| {
        s.renderer.reset_temporal_history();
        s.renderer
            .render_sky_and_map(
                &s.gpu,
                &FrameInput {
                    camera: &camera,
                    lighting: &light.lighting,
                    target: s.target.view(),
                    target_size: SIZE,
                    overlay: None,
                },
                &mut extras.sky,
                &mut extras.map,
            )
            .map_err(failure)?;
        s.image()
    };
    let visible = replay(s, &mut extras)?;
    extras.sky.set_stars(&s.gpu, &[]).map_err(failure)?;
    let background = replay(s, &mut extras)?;
    Ok(peaks
        .iter()
        .copied()
        .filter(|&(x, y)| {
            let a = visible.pixel(x as u32, y as u32);
            let b = background.pixel(x as u32, y as u32);
            // Same eight-display-code detection floor as the local peak finder.
            0.2126 * (f64::from(a[0]) - f64::from(b[0]))
                + 0.7152 * (f64::from(a[1]) - f64::from(b[1]))
                + 0.0722 * (f64::from(a[2]) - f64::from(b[2]))
                >= 8.
        })
        .collect())
}
