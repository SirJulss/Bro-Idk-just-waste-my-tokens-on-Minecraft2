//! Interleaved GPU timestamps from two complete E4 renderers. Link to the
//! reference and current releases built by pair/run.ps1 (see MESSLAUF.md).
//! Frame submission is synchronous. Only the production sky pass is timed.
use std::io::Write;

const SIZE: (u32, u32) = (1920, 1080);

macro_rules! route_player {
    ($app:ident, $core:ident, $render:ident, $stream:ident, $universe:ident, $volume:expr) => {{
        use $app::{shot::SHOT_FORMAT, stage, universe::*};
        let gpu = stage::open_headless().unwrap();
        let engine = stage::Engine::new().unwrap();
        let mut renderer =
            stage::make_renderer(&gpu, &engine.assets, &stage::renderer_config(&gpu, SHOT_FORMAT))
                .unwrap();
        let target = $render::headless::HeadlessTarget::new(&gpu, SIZE.0, SIZE.1, SHOT_FORMAT)
            .unwrap();
        let mut scene = UniverseScene::load(
            &mut renderer, &gpu, &engine,
            &UniverseOptions { mode: $stream::StreamMode::DETERMINISTIC, ..Default::default() },
        ).unwrap();
        let route = scene.route(if $volume { RouteName::Zoom } else { RouteName::Night }).unwrap();
        let last = (route.duration_s() * 60.).ceil() as u32;
        let frames: Vec<_> = (0..=last).filter(|&i| {
            if !$volume { return true; }
            matches!(route.sample(f64::from(i) / 60.).view, ViewMode::Map(m)
                if m.distance_m >= 300. * $universe::PARSEC)
        }).collect();
        assert!(frames.windows(2).all(|p| p[1] == p[0] + 1));
        let orientations: Vec<_> = (0..=last).map(|i|
            route.sample(f64::from(i) / 60.).camera.orientation.to_array()
        ).collect();
        eprintln!("{} {:?}, {:?}", gpu.caps.adapter.name, gpu.caps.adapter.backend, frames.first().zip(frames.last()));
        let render = move |i, orientation, settle| {
            // Worlds holds a non-owning job spawner. Keep its worker pool alive.
            let _pool = &engine.jobs;
            let mut sample = route.sample(f64::from(i) / 60.);
            sample.camera.orientation = $core::math::DQuat::from_array(orientation);
            if settle {
                scene.set_sample(&sample);
                scene.settle(&mut renderer, &gpu, SIZE).unwrap();
            }
            let frame = scene.frame(&mut renderer, &gpu, target.view(), SIZE, &FrameControls {
                dt_s: 1. / 60., warp: 0, fly: Default::default(),
                route_sample: Some(sample),
            }).unwrap().render.frame;
            renderer.wait_for_gpu(&gpu).unwrap();
            let timings = renderer.latest_timings().expect("GPU timestamps required");
            assert_eq!(timings.frame, frame);
            timings.pass("sky_layer").expect("sky layer timestamp").gpu_ms
        };
        (frames, orientations, render)
    }};
}

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    assert_eq!(args.len(), 2, "sky-pairs night|zoom output.csv");
    let volume = match args[0].to_str() {
        Some("night") => false,
        Some("zoom") => true,
        _ => panic!("expected night or zoom"),
    };
    // An external scheduler can revoke this permit during setup. This keeps
    // already compiled pipelines alive while another checkout uses the GPU.
    // gpu-run.ps1 no longer revokes it: under L33 (6) its guard voids and
    // repeats the whole attempt instead.
    let permit = std::env::var_os("CP_SKY_PAIR_PERMIT").map(std::path::PathBuf::from);
    let waited = std::cell::Cell::new(false);
    let wait = || {
        while permit.as_ref().is_some_and(|p| !p.exists()) {
            waited.set(true);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    wait();
    let (a, _, mut reference) = route_player!(
        reference,
        reference_core,
        reference_render,
        reference_stream,
        reference_universe,
        volume
    );
    wait();
    let (b, directions, mut current) = route_player!(
        current,
        current_core,
        current_render,
        current_stream,
        current_universe,
        volume
    );
    assert_eq!(a, b);
    // Both releases see L26's actual view, including during settle and warm-up.
    // A permit wait leaves the GPU idle for any length of time, so the whole
    // warm-up is repeated until one passes without a wait; only then is the
    // first pair timed.
    let start = a[0].saturating_sub(60);
    loop {
        waited.set(false);
        for k in 0..60 {
            let i = (start + k).min(a[0]);
            wait();
            reference(i, directions[i as usize], k == 0);
            wait();
            current(i, directions[i as usize], k == 0);
        }
        wait();
        if !waited.get() {
            break;
        }
        eprintln!("permit wait during the warm-up: warming up again");
    }
    let mut out = std::io::BufWriter::new(std::fs::File::create_new(&args[1]).unwrap());
    let wall_clock = std::env::var_os("CP_SKY_PAIR_WALL_CLOCK").is_some();
    write!(out, "frame,reference_ms,current_ms").unwrap();
    if wall_clock {
        write!(out, ",pair_end_unix_ms").unwrap();
    }
    writeln!(out).unwrap();
    for (n, i) in a.into_iter().enumerate() {
        let pair = if n % 2 == 0 {
            [
                reference(i, directions[i as usize], false),
                current(i, directions[i as usize], false),
            ]
        } else {
            let new = current(i, directions[i as usize], false);
            [reference(i, directions[i as usize], false), new]
        };
        assert!(pair.iter().all(|v| v.is_finite() && *v > 0.));
        write!(out, "{i},{},{}", pair[0], pair[1]).unwrap();
        if wall_clock {
            let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
            write!(out, ",{}", wall.as_millis()).unwrap();
        }
        writeln!(out).unwrap();
    }
    out.flush().unwrap();
}
