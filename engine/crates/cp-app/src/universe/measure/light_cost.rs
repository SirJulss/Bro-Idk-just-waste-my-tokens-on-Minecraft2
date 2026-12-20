//! Attribution of the E5 lighting row (LICHT §3.2) at fixed cameras, for the working day: a few
//! seconds per view, no route and no verdict. Run in release through the machine-wide GPU lock:
//!
//! ```text
//! CP_LIGHT_COST_OUT=<folder> [CP_LIGHT_COST_VIEWS=thalassa@40,showcase@44] \
//! [CP_LIGHT_COST_OFF=none,clouds,shadows] \
//!     <cp-app test binary> --exact universe::measure::light_cost::fixed_cameras --ignored
//! ```
//!
//! A view is a route with a time in seconds, held still, a numbered showcase camera, or `sun@12`:
//! the sun from where its edge spans twelve degrees. Each
//! case adds the median and the P95 of every pass to `passes.csv` and writes the tone-mapped
//! image after 32 frames as raw RGBA8, so two builds can be compared pixel by pixel. The frame
//! number enters the jitter: compare runs with the same list of views only. The G2 timing stays
//! with the guarded routes.
use super::{SIZE, Session};
use crate::{
    settings::Settings,
    universe::{RouteName, RouteSample, ViewMode, camera::look},
};
use cp_core::math::DVec3;
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::{collections::BTreeMap, fmt::Write as _, path::Path};

const VIEWS: &str = "thalassa@40,thalassa@99,thalassa@110,kiesel@2,kiesel@12,showcase@17";
/// Frames before the image, as in the E5 captures, then frames whose passes are timed.
const WARM: u32 = 32;
const TIMED: usize = 90;

fn list(name: &str, default: &str) -> Vec<String> {
    std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

fn pose(session: &Session, view: &str) -> RouteSample {
    let (name, at) = view.split_once('@').expect("a view reads name@number");
    if name == "showcase" {
        let index = at.parse().expect("showcase index");
        return session.scene.showcase(index).expect("showcase camera");
    }
    if name == "sun" {
        // Towards the sun from where its edge spans this many degrees, as in the sun's portrait.
        let edge: f64 = at.parse().expect("edge angle in degrees");
        let sys = session.scene.system();
        let sun = sys.root();
        let mut sample = session.scene.showcase(0).expect("showcase camera");
        let half = sys.body(sun).reference_radius();
        let away = DVec3::new(0.62, 0.34, 0.71).normalize() * (2. * half / edge.to_radians());
        sample.camera.frame = RefFrame::Body(sun);
        sample.camera.position = away;
        sample.camera.orientation = look(-away, DVec3::Y);
        sample.view = ViewMode::Eye;
        return sample;
    }
    let name = match name {
        "thalassa" => RouteName::Thalassa,
        "kiesel" => RouteName::Kiesel,
        "forest" => RouteName::Forest,
        "transfer" => RouteName::Transfer,
        _ => panic!("unknown route {name}"),
    };
    let route = session.scene.route(name).expect("route");
    route.sample(at.parse().expect("route time"))
}

/// The High preset without one feature. `none` leaves it whole, `e4` is the E4 renderer. `exact`
/// is the reference for the clouds' half resolution.
fn without(feature: &str) -> Option<Settings> {
    if feature == "e4" {
        return None;
    }
    let mut settings = Settings::measurement(None, None).expect("High preset");
    let render = &mut settings.render;
    match feature {
        "none" => {}
        "clouds" => render.clouds = false,
        "shadows" => {
            render.cascades = 0;
            render.shadow_size = 0;
        }
        "contact" => render.contact_steps = 0,
        "gtao" => render.gtao_directions = 0,
        "clipmap" => {
            render.clipmap_levels = 0;
            render.clipmap_size = 0;
        }
        // The aerial pass at render size: every pixel reads its own ray through the clouds.
        "exact" => render.limb_divisor = 1,
        _ => panic!("unknown feature {feature}"),
    }
    Some(settings)
}

fn percentile(values: &mut [f64], share: f64) -> f64 {
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * share).round() as usize]
}

#[test]
#[ignore = "explicit release GPU timing at fixed cameras, under the GPU lock"]
fn fixed_cameras() {
    let dir = std::env::var_os("CP_LIGHT_COST_OUT").expect("CP_LIGHT_COST_OUT names a folder");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("create the output folder");
    let views = list("CP_LIGHT_COST_VIEWS", VIEWS);
    let mut table = String::from("view,without,pass,p50_ms,p95_ms\n");
    for feature in list("CP_LIGHT_COST_OFF", "none") {
        let mut session =
            Session::open_render(StreamMode::DETERMINISTIC, None, false, without(&feature))
                .expect("open the E5 session");
        for view in &views {
            let sample = pose(&session, view);
            session.renderer.reset_temporal_history();
            session.settle(&sample).expect("settle");
            session.warm(&sample, WARM).expect("warm");
            let image = session.image().expect("read the image");
            assert_eq!((image.width, image.height), SIZE);
            let file = format!("{}-{feature}.rgba", view.replace('@', "-"));
            std::fs::write(dir.join(file), &image.pixels).expect("write the image");
            let mut passes = BTreeMap::<String, Vec<f64>>::new();
            for _ in 0..TIMED {
                session.warm(&sample, 1).expect("timed frame");
                let timings = session.renderer.latest_timings().expect("pass times");
                for pass in &timings.passes {
                    passes
                        .entry(pass.name.to_string())
                        .or_default()
                        .push(pass.gpu_ms);
                }
            }
            for (pass, mut values) in passes {
                let p50 = percentile(&mut values, 0.5);
                let p95 = percentile(&mut values, 0.95);
                writeln!(table, "{view},{feature},{pass},{p50:.4},{p95:.4}").expect("table row");
            }
        }
    }
    std::fs::write(dir.join("passes.csv"), &table).expect("write the table");
}
