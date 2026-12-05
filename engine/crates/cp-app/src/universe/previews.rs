//! Local owner preview export, using the same displayed scene as the window.
use super::*;
use cp_core::{math::DVec3, time::Tick};
use cp_render::{
    gpu::{GpuContext, GpuOptions},
    headless::HeadlessTarget,
};
use cp_universe::{RefFrame, SimTime};
#[test]
#[ignore = "writes the requested local Vulkan preview images"]
fn owner_previews() {
    let dir = std::env::var_os("CP_UNIVERSE_PREVIEW_DIR").expect("preview output directory");
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    let g = GpuContext::new_blocking(&GpuOptions::default(), None).unwrap();
    let engine = crate::stage::Engine::new().unwrap();
    let format = crate::shot::SHOT_FORMAT;
    let mut renderer = crate::stage::make_renderer(
        &g,
        &engine.assets,
        &crate::stage::renderer_config(&g, format),
    )
    .unwrap();
    let size = (1280, 720);
    let target = HeadlessTarget::new(&g, size.0, size.1, format).unwrap();
    let mut scene = UniverseScene::load(
        &mut renderer,
        &g,
        &engine,
        &UniverseOptions {
            mode: StreamMode::DETERMINISTIC,
            ..Default::default()
        },
    )
    .unwrap();
    for (name, i) in [
        ("heimat-aus-dem-all", 17),
        ("kiesel-nah", 13),
        ("wuerfelsonne-bei-aufgang", 0),
        ("nachthimmel", 3),
    ] {
        let mut sample = scene.showcase(i).unwrap();
        let sys = scene.system();
        if i == 0 {
            let r = scene.route(RouteName::Kiesel).unwrap();
            let home = r.home;
            let p = r.ground + sys.gravity(home).up(r.ground) * 55.0;
            sample.time = SimTime::at(Tick(376698 + 2100));
            let f = sys.body_frame_at(home, sample.time);
            let sun = f.point_to_body(sys.sun_pose(sample.time).centre) - p;
            let up = sys.gravity(home).up(p);
            sample.camera = route::camera(RefFrame::Body(home), p, sun.normalize() - 0.09 * up, up);
            sample.camera.fov_y = 32f64.to_radians();
        }
        if i == 13 {
            sample.camera.position += DVec3::new(10500.0, 4200.0, 6100.0);
            sample.camera.orientation = camera::look(-sample.camera.position, DVec3::Y);
            sample.camera.fov_y = 33_f64.to_radians();
        }
        if i == 17 {
            sample.camera.fov_y = 24_f64.to_radians();
        }
        scene.set_sample(&sample);
        scene.settle(&mut renderer, &g, size).unwrap();
        for _ in 0..32 {
            scene
                .frame(
                    &mut renderer,
                    &g,
                    target.view(),
                    size,
                    &FrameControls {
                        dt_s: 1.0 / 60.0,
                        warp: 0,
                        fly: Default::default(),
                        route_sample: Some(sample.clone()),
                    },
                )
                .unwrap();
            renderer.wait_for_gpu(&g).unwrap();
        }
        let image = target.capture_image(&g).unwrap();
        let png =
            crate::image::encode_rgba_with(image.width, image.height, &image.pixels, image.srgb)
                .unwrap();
        std::fs::write(dir.join(format!("{name}.png")), png).unwrap();
        log::info!("saved {name}");
    }
}
