//! Shadow drift at a fixed eye while only the sun turns, by distance from the eye.
//!
//! The eye, its jitter and the filter's rotation repeat every [`PERIOD`] frames. Between two
//! frames of the same phase only the time differs: once held, and once running at one tick per
//! frame, as in the game. In a quarter of a second Heimat's sun moves a shadow edge by a few
//! millimetres per metre of caster. Anything more is the shadow maps' texel grid crawling over
//! the scene. Without temporal accumulation the run compares the lighting pass's direct
//! visibility, with it the final image the player sees.
use super::{RouteSample, SIZE, Session, Settings, failure};
use crate::{
    Failure,
    universe::{options::LandView, showcase},
};
use cp_core::time::Tick;
use cp_stream::StreamMode;
use cp_universe::SimTime;
use std::{fmt::Write as _, path::Path};

/// Frames between compared images: jitter and filter rotation repeat every 16 frames.
const PERIOD: u64 = 16;
/// Axial depth bands in metres: the three cascades of High and the open beyond.
const BANDS: [f32; 5] = [0., 24., 96., 384., f32::INFINITY];
/// A pixel counts as changed above this difference of visibility or of grey level (0 to 1).
const CHANGED: [f32; 2] = [0.1, 3. / 255.];

struct Capture {
    shadow: Vec<f32>,
    grey: Vec<f32>,
    depth: Vec<f32>,
}

fn capture(session: &mut Session, sample: &RouteSample) -> Result<Capture, Failure> {
    session
        .renderer
        .request_light_readback(&session.gpu)
        .map_err(failure)?;
    session.frame(sample.clone())?;
    session.wait()?;
    let data = session
        .renderer
        .take_light_readback(&session.gpu)
        .map_err(failure)?
        .ok_or_else(|| failure("missing shadow visibility"))?;
    let image = session.image()?;
    let grey = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| (f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2])) / (3. * 255.))
        .collect();
    Ok(Capture {
        shadow: data.shadow,
        grey,
        depth: data.depth_m,
    })
}

/// Per band: pixels, mean absolute change and the share of changed pixels.
fn compare(a: &Capture, b: &Capture, image: bool) -> Vec<(usize, f64, f64)> {
    let (x, y) = if image {
        (&a.grey, &b.grey)
    } else {
        (&a.shadow, &b.shadow)
    };
    let limit = CHANGED[usize::from(image)];
    BANDS
        .windows(2)
        .map(|band| {
            let (mut n, mut sum, mut changed) = (0usize, 0f64, 0usize);
            for i in 0..a.depth.len() {
                let z = a.depth[i];
                if z <= 0. || b.depth[i] != z || !(band[0]..band[1]).contains(&z) {
                    continue;
                }
                let d = (x[i] - y[i]).abs();
                n += 1;
                sum += f64::from(d);
                changed += usize::from(d > limit);
            }
            let pixels = n.max(1) as f64;
            (n, sum / pixels, changed as f64 / pixels)
        })
        .collect()
}

/// Changed visibility in red over the grey visibility of the first image, the sky in blue.
fn picture(a: &Capture, b: &Capture) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(a.depth.len() * 4);
    for i in 0..a.depth.len() {
        if a.depth[i] <= 0. {
            rgba.extend_from_slice(&[40, 60, 110, 255]);
            continue;
        }
        let base = 40. + 160. * a.shadow[i];
        let d = ((a.shadow[i] - b.shadow[i]).abs() * 4.).min(1.);
        let red = base + (255. - base) * d;
        let rest = base * (1. - d);
        rgba.extend_from_slice(&[red as u8, rest as u8, rest as u8, 255]);
    }
    rgba
}

fn later(sample: &RouteSample, ticks: u64) -> RouteSample {
    let mut sample = sample.clone();
    sample.time = SimTime::at(Tick(sample.time.tick.0 + ticks));
    sample
}

#[test]
#[ignore = "GPU, under the GPU lock: shadow drift of a fixed eye while the sun turns"]
fn sun_drift() {
    let dir = std::env::var_os("CP_SUN_DRIFT_OUT").expect("CP_SUN_DRIFT_OUT names a folder");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("create the output folder");
    let views = std::env::var("CP_SUN_DRIFT_VIEWS").unwrap_or_else(|_| "land-start".into());
    let mut table = String::from("view,taa,run,from_m,to_m,pixels,mean_abs,changed_share\n");
    for taa in [false, true] {
        let settings = Settings::measurement(None, None).expect("High preset");
        let setup = super::Setup::e5(settings, super::Pack::Live);
        let mut session = Session::open_render(StreamMode::DETERMINISTIC, Some(taa), false, setup)
            .expect("open the E5 session");
        for view in views.split(',').map(str::trim) {
            let land = LandView::parse(view).expect("a land view");
            let start = showcase::land_pose(&session.scene, land).expect("terrain pose");
            session.settle(&start).expect("settle");
            session.warm(&start, 4 * PERIOD as u32).expect("warm");
            // Held: the same tick twice, one period apart.
            let first = capture(&mut session, &start).expect("capture");
            session.warm(&start, PERIOD as u32 - 1).expect("hold");
            let held = capture(&mut session, &start).expect("capture");
            // Running: one tick per frame from the same start.
            let moving = capture(&mut session, &start).expect("capture");
            for tick in 1..PERIOD {
                session.frame(later(&start, tick)).expect("frame");
                session.wait().expect("wait");
            }
            let after = capture(&mut session, &later(&start, PERIOD)).expect("capture");
            for (run, a, b) in [("held", &first, &held), ("running", &moving, &after)] {
                for (band, (n, mean, share)) in BANDS.windows(2).zip(compare(a, b, taa)) {
                    writeln!(
                        table,
                        "{view},{taa},{run},{},{},{n},{mean:.5},{share:.5}",
                        band[0], band[1]
                    )
                    .expect("row");
                }
            }
            if !taa {
                let png = crate::image::encode_rgba(SIZE.0, SIZE.1, &picture(&moving, &after))
                    .expect("encode");
                std::fs::write(dir.join(format!("{view}-drift.png")), png).expect("write");
            } else {
                let image = session.image().expect("image");
                let png = crate::image::encode_rgba_with(
                    image.width,
                    image.height,
                    &image.pixels,
                    image.srgb,
                )
                .expect("encode");
                std::fs::write(dir.join(format!("{view}.png")), png).expect("write");
            }
        }
    }
    log::info!("sun drift\n{table}");
    std::fs::write(dir.join("drift.csv"), table).expect("write the table");
}
