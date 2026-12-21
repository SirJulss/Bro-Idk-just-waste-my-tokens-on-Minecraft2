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
//!
//! For High pairs use `CP_LIGHT_COST_OFF=plants,none` (both at half resolution),
//! `soft_half,none` (both with plants) or `plants,soft_half,none` for both comparisons.
//! These cases include the live meter, both map pipelines and 200 measured frames. They
//! also write PNGs, nearest-rank P99, per-frame GPU totals and a resource report.
//! `lighting_total` sums lighting and its optional prepass before computing percentiles.
//! The plant clock stays at the sampled instant.
//! `CP_LIGHT_COST_OFF=leaf_blocks,none` selects `trees@0` alone. Both sessions
//! install the same wood. Compare live block crowns against the instance
//! layer. The older `leaves` control strips the crowns entirely.
//! `tree-frames-<feature>.csv` keeps chronological frame and pass times,
//! mesh bytes and completed meadow jobs since warmup. `tree-p99.csv` compares
//! the two frames at rank 198 of 200, with one row per GPU pass.
//!
//! The named terrain views, including `forest-step` and `glacia-wall`, use
//! the live High graph and also write PNGs.
//! Each OFF token opens a fresh session. `filter` uses one raw texel per cascade,
//! `penumbra` retains fixed PCF, `shadows` drops the maps, `bounce` drops the local
//! floor return, `wall_legacy` restores the old floor target, `riser_legacy`
//! removes the geometric sunlight gate. Other controls are
//! `contact,gtao,clipmap,fringe,half_cell,soft_half,taa,exact`.
//! Set `CP_LIGHT_COST_SEQUENCE=1` for four consecutive frames after timing.
mod meadow_rgb;
mod tree_trace;

use super::{SIZE, Session};
use crate::{
    scene::generators::CubeSource,
    settings::Settings,
    stats::Summary,
    universe::{RouteName, RouteSample, ViewMode, camera::look, options::TreeLeaves},
};
use cp_core::math::DVec3;
use cp_render::voxel::WallProbe;
use cp_stream::StreamMode;
use cp_universe::RefFrame;
use std::{collections::BTreeMap, fmt::Write as _, path::Path};

const VIEWS: &str = "thalassa@40,thalassa@99,thalassa@110,kiesel@2,kiesel@12,showcase@17";
/// Frames before the image, as in the E5 captures, then frames whose passes are timed.
const WARM: u32 = 32;
const TIMED: usize = 90;
const PAIR_FRAMES: usize = 200;

// Only the synchronous construction of the renderer and snapshots needs this selection.
// Workers receive the selected source. No process-wide or player setting is changed.
thread_local! {
    static CONTROL: std::cell::Cell<(Option<WallProbe>, bool)> = const { std::cell::Cell::new((None, false)) };
}

pub(super) fn probe() -> Option<WallProbe> {
    CONTROL.get().0
}

pub(in crate::universe) fn whole_cells() -> bool {
    CONTROL.get().1
}

fn with_control<T>(feature: &str, build: impl FnOnce() -> T) -> T {
    let probe = match feature {
        "filter" => Some(WallProbe::Unfiltered),
        "bounce" => Some(WallProbe::NoReturn),
        "wall_legacy" => Some(WallProbe::LegacyFoot),
        "riser_legacy" => Some(WallProbe::LegacyRiser),
        "fringe" => Some(WallProbe::EmptyFringe),
        _ => None,
    };
    let previous = CONTROL.replace((probe, feature == "half_cell"));
    let result = build();
    CONTROL.set(previous);
    result
}

fn wall(view: &str) -> Option<crate::universe::options::LandView> {
    crate::universe::options::LandView::parse(view)
}

fn list(name: &str, default: &str) -> Vec<String> {
    std::env::var(name)
        .unwrap_or_else(|_| default.into())
        .split(',')
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

#[test]
fn wall_controls_preserve_high_and_disable_one_component() {
    assert_ne!(wall("land-wall").unwrap(), wall("land-wall-noon").unwrap());
    for view in [
        "forest-step",
        "glacia-wall",
        "relikt-ground",
        "under-crown",
        "land-backlight",
        "land-backlight-noon",
        "sun-behind-ridge",
    ] {
        assert!(wall(view).is_some(), "{view}");
    }
    assert!(wall("forest@30").is_none());
    for (feature, expected) in [
        ("filter", Some(WallProbe::Unfiltered)),
        ("bounce", Some(WallProbe::NoReturn)),
        ("wall_legacy", Some(WallProbe::LegacyFoot)),
        ("riser_legacy", Some(WallProbe::LegacyRiser)),
        ("fringe", Some(WallProbe::EmptyFringe)),
        ("half_cell", None),
        ("none", None),
    ] {
        with_control(feature, || {
            assert_eq!(probe(), expected);
            assert_eq!(whole_cells(), feature == "half_cell");
        });
        assert_eq!((probe(), whole_cells()), (None, false));
    }
    let high = without("none").unwrap();
    for name in [
        "filter",
        "bounce",
        "wall_legacy",
        "riser_legacy",
        "fringe",
        "half_cell",
        "taa",
        "soft_half",
    ] {
        assert_eq!(without(name).unwrap().render, high.render);
    }
    let fixed = without("penumbra").unwrap();
    assert_eq!(fixed.render.penumbra, cp_render::settings::Penumbra::Fixed);
    assert_eq!(fixed.render.cascades, high.render.cascades);
    assert!(fixed.render.cascades > 0);
    assert_eq!(without("contact").unwrap().render.contact_steps, 0);
    assert_eq!(without("gtao").unwrap().render.gtao_directions, 0);
    assert_eq!(without("clipmap").unwrap().render.clipmap_levels, 0);
    assert_eq!(without("shadows").unwrap().render.cascades, 0);
}

#[test]
fn half_cell_control_removes_only_the_render_envelope() {
    let engine = crate::stage::Engine::new().unwrap();
    let sys = crate::universe::tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let build = || {
        crate::universe::generators::render(&sys, home, &engine)
            .unwrap()
            .1
    };
    let plain = with_control("half_cell", build);
    let regular = build();
    assert_ne!(plain.identity(), regular.identity());
    for level in 0..=sys.body(home).cube().unwrap().root_level() {
        assert!(plain.subdivision(level).is_none());
        assert_eq!(regular.subdivision(level).is_some(), level == 4);
    }
}

/// At the forest route's high sun, look across a clear patch of actual grass near the start.
fn meadow(session: &Session) -> RouteSample {
    let world = &session.scene.world;
    let body = world.world(world.home).expect("Home terrain");
    let (face, _, _) = body.source.start_point();
    let up = face.normal().as_dvec3();
    let forward = face.u_dir().as_dvec3();
    let route = session.scene.route(RouteName::Forest).expect("forest");
    let mut sample = route.sample(30.);
    sample.camera.position = meadow_eye(&body.cube, &body.source, &body.snapshot);
    sample.camera.orientation = look(forward - up * 0.35, up);
    sample
}

pub(in crate::universe) fn meadow_eye(
    cube: &cp_universe::CubeDef,
    source: &CubeSource,
    snapshot: &cp_voxel::VoxelSnapshot,
) -> DVec3 {
    use crate::universe::worlds::surface_point;
    let palettes = source
        .palettes()
        .expect("the meadow camera needs grass on Home");
    let (face, a, b) = source.start_point();
    let grass = palettes.faces[face.index()].grass;
    let up = face.normal().as_dvec3();
    let forward = face.u_dir().as_dvec3();
    let clear = |x, y| {
        if source.tint(face, x, y)[1] > 70 {
            return false;
        }
        let foot = cube.body_to_lattice(surface_point(cube, source, face, x, y, 0.0));
        let ground = (foot - up * 0.5).floor().as_ivec3();
        snapshot.cell_state(ground) == grass
            && snapshot.raycast(foot + up * 0.1, up, 18.0).is_none()
    };
    for ring in 0_i32..=32 {
        for i in -ring..=ring {
            for j in -ring..=ring {
                if i.abs().max(j.abs()) != ring {
                    continue;
                }
                let x = a + f64::from(i * 32);
                let y = b + f64::from(j * 32);
                if !clear(x, y) || !clear(x + 8.0, y) || !clear(x + 16.0, y) {
                    continue;
                }
                let eye = surface_point(cube, source, face, x, y, 1.7);
                let origin = cube.body_to_lattice(eye);
                if snapshot.raycast(origin, forward, 16.0).is_some() {
                    continue;
                }
                return eye;
            }
        }
    }
    panic!("no clear meadow near the start")
}

fn pose(session: &Session, view: &str) -> RouteSample {
    if let Some(land) = wall(view) {
        return crate::universe::showcase::land_pose(&session.scene, land).expect("terrain pose");
    }
    if view == "meadow@0" {
        return meadow(session);
    }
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
        "none" | "plants" | "soft_half" | "leaves" | "leaf_blocks" | "filter" | "bounce"
        | "wall_legacy" | "riser_legacy" | "fringe" | "half_cell" | "taa" => {}
        "penumbra" => render.penumbra = cp_render::settings::Penumbra::Fixed,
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

fn prepare_live(session: &mut Session, settings: Settings, feature: &str) {
    if feature != "plants" {
        session
            .scene
            .enable_plants(
                &mut session.renderer,
                &session.gpu,
                &session.engine,
                settings,
            )
            .expect("plant layer");
    }
    if feature != "soft_half" {
        session
            .renderer
            .prepare_soft_half(&session.gpu)
            .expect("half-resolution lighting");
    }
    session
        .scene
        .enable_capture_meter(&mut session.renderer, &session.gpu)
        .expect("live exposure");
}

fn prepare_pair(session: &mut Session, settings: Settings, feature: &str) -> usize {
    assert!(matches!(
        feature,
        "none" | "plants" | "soft_half" | "leaves" | "leaf_blocks"
    ));
    let plants = feature != "plants";
    let half = feature != "soft_half";
    prepare_live(session, settings, feature);
    session
        .scene
        .prepare_catalogue(&session.gpu, SIZE)
        .expect("map pipelines");
    let count = session.live_pipelines().expect("pipeline count");
    let forest = 2 * usize::from(session.scene.forest.is_some());
    assert_eq!(count, 59 + usize::from(plants) + usize::from(half) + forest);
    assert!(count < 64);
    count
}

#[test]
#[ignore = "explicit release GPU timing at fixed cameras, under the GPU lock"]
fn fixed_cameras() {
    let dir = std::env::var_os("CP_LIGHT_COST_OUT").expect("CP_LIGHT_COST_OUT names a folder");
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("create the output folder");
    let features = list("CP_LIGHT_COST_OFF", "none");
    let leaves = features.iter().any(|f| f == "leaves" || f == "leaf_blocks");
    let light_pair = features.iter().any(|f| f == "soft_half");
    let plants = features.iter().any(|f| f == "plants");
    let defaults = if leaves {
        "trees@0"
    } else if light_pair {
        "forest@5,forest@30,meadow@0,showcase@44,showcase@45,showcase@15"
    } else if plants {
        "forest@5,forest@30,meadow@0"
    } else {
        VIEWS
    };
    let views = list("CP_LIGHT_COST_VIEWS", defaults);
    let walls = views.iter().any(|v| wall(v).is_some());
    let sequence = walls && std::env::var("CP_LIGHT_COST_SEQUENCE").as_deref() == Ok("1");
    let trees = leaves || views.iter().any(|v| v == "trees@0");
    if trees {
        // An edited snapshot must never leak into another route.
        assert_eq!(views, ["trees@0"], "measure the forest edge in isolation");
        assert!(
            features
                .iter()
                .all(|f| matches!(f.as_str(), "none" | "leaves" | "leaf_blocks"))
        );
    }
    let pair = !walls && (light_pair || plants || trees);
    let frames = if pair { PAIR_FRAMES } else { TIMED };
    let mut tree_resources = String::from(
        "view,without,pipelines,tree_bytes,broadleaf_cores,spruce_tiers,leaf_instances,trees,wood_blocks,leaf_blocks\n",
    );
    let mut tree_frames = BTreeMap::new();
    let mut meadow = String::new();
    let mut traces = BTreeMap::new();
    let mut table = String::from(if pair {
        "view,without,pass,p50_ms,p95_ms,p99_ms,frames\n"
    } else {
        "view,without,pass,p50_ms,p95_ms\n"
    });
    let mut resources = String::from(
        "view,without,pipelines,cpu_bytes,gpu_bytes,instances,jobs,worker_us,max_us_so_far,x,y,z\n",
    );
    for feature in features {
        let setup = super::Setup {
            settings: without(&feature),
            pack: super::Pack::Live,
        };
        let mut session = with_control(&feature, || {
            Session::open_render(
                StreamMode::DETERMINISTIC,
                (feature == "taa").then_some(false),
                false,
                setup,
            )
        })
        .expect("open the E5 session");
        if walls && let Some(settings) = setup.settings {
            prepare_live(&mut session, settings, &feature);
        }
        if trees {
            session.scene.forest = None;
        }
        let mut pipelines =
            pair.then(|| prepare_pair(&mut session, setup.settings.expect("E5 High"), &feature));
        for view in &views {
            let sample = if trees {
                let mode = match feature.as_str() {
                    "leaf_blocks" => TreeLeaves::Blocks,
                    "leaves" => TreeLeaves::Bare,
                    _ => TreeLeaves::Instances,
                };
                let (sample, cells) =
                    super::trees::install(&mut session, mode).expect("forest edge");
                assert_eq!(cells.leaf_blocks > 0, mode == TreeLeaves::Blocks);
                let count = session.live_pipelines().expect("pipeline count");
                assert!(count < 64, "{count} pipelines");
                pipelines = Some(count);
                let bytes = session.renderer.tree_bytes();
                let [cores, tiers, blades] = session.renderer.tree_instances();
                if mode == TreeLeaves::Instances {
                    assert!((1..=24_000_000).contains(&bytes));
                    assert!(cores > 0 && tiers > 0 && blades > 0);
                } else {
                    assert_eq!((bytes, cores, tiers, blades), (0, 0, 0, 0));
                }
                writeln!(
                    tree_resources,
                    "{view},{feature},{count},{bytes},{cores},{tiers},{blades},{},{},{}",
                    cells.trees, cells.wood, cells.leaf_blocks
                )
                .expect("tree resources");
                sample
            } else {
                pose(&session, view)
            };
            let (_, start_us, start_jobs, _, _) = session.scene.plant_stats();
            session.renderer.reset_temporal_history();
            session.settle(&sample).expect("settle");
            session.warm(&sample, WARM).expect("warm");
            let image = session.image().expect("read the image");
            assert_eq!((image.width, image.height), SIZE);
            if matches!(view.as_str(), "land-backlight" | "land-backlight-noon") {
                meadow_rgb::record(
                    &mut meadow,
                    &session,
                    &sample,
                    view,
                    &feature,
                    &image.pixels,
                );
            }
            let file = format!("{}-{feature}", view.replace('@', "-"));
            std::fs::write(dir.join(format!("{file}.rgba")), &image.pixels).expect("write image");
            let mut passes = BTreeMap::<String, Vec<f64>>::new();
            let mut trace = tree_trace::Trace::default();
            let warm_jobs = trees.then(|| session.scene.plant_stats().2);
            for _ in 0..frames {
                let frame = session.frame(sample.clone()).expect("timed frame");
                session.wait().expect("wait for timestamps");
                let timings = session.renderer.latest_timings().expect("pass times");
                if let Some(jobs) = warm_jobs {
                    trace.push(
                        tree_trace::Sample {
                            index: timings.frame,
                            cpu_encode_ms: timings.cpu_encode_ms,
                            mesh_upload_bytes: frame.stream.upload_bytes,
                            meadow_jobs: session.scene.plant_stats().2 - jobs,
                        },
                        timings.passes.iter().map(|p| (p.name.as_str(), p.gpu_ms)),
                    );
                }
                if pair {
                    assert_eq!(timings.frame, frame.render.frame, "missing GPU timestamps");
                    let lighting = timings.pass("lighting").expect("lighting timestamp");
                    let half = timings.pass("soft_half");
                    assert_eq!(half.is_some(), feature != "soft_half", "{view} {feature}");
                    passes
                        .entry("lighting_total".into())
                        .or_default()
                        .push(lighting.gpu_ms + half.map_or(0., |p| p.gpu_ms));
                    passes
                        .entry("frame".into())
                        .or_default()
                        .push(timings.gpu_total_ms());
                }
                for pass in &timings.passes {
                    passes
                        .entry(pass.name.to_string())
                        .or_default()
                        .push(pass.gpu_ms);
                }
            }
            if trees {
                traces.insert(feature.clone(), trace);
            }
            if pipelines.is_some() || walls {
                let png = crate::image::encode_rgba_with(SIZE.0, SIZE.1, &image.pixels, image.srgb)
                    .expect("encode PNG");
                std::fs::write(dir.join(format!("{file}.png")), png).expect("write PNG");
            }
            if sequence {
                for i in 0..4 {
                    session.frame(sample.clone()).expect("sequence frame");
                    session.wait().expect("wait for sequence");
                    let frame = session.image().expect("sequence image");
                    let png =
                        crate::image::encode_rgba_with(SIZE.0, SIZE.1, &frame.pixels, frame.srgb)
                            .expect("encode sequence");
                    std::fs::write(dir.join(format!("{file}-{i}.png")), png)
                        .expect("write sequence");
                }
            }
            if let Some(count) = pipelines {
                assert_eq!(session.live_pipelines().expect("pipeline count"), count);
                let (cpu, us, jobs, max, instances) = session.scene.plant_stats();
                if feature != "plants" && (view == "meadow@0" || view == "forest@30") {
                    assert!(instances > 0, "empty plant ring at {view}");
                    assert_eq!(passes.get("plants").map(Vec::len), Some(frames));
                } else if feature == "plants" {
                    assert_eq!(instances, 0);
                    assert!(!passes.contains_key("plants"));
                }
                let gpu = session.renderer.plant_bytes();
                let [x, y, z] = sample.camera.position.to_array();
                writeln!(
                    resources,
                    "{view},{feature},{count},{cpu},{gpu},{instances},{},{},{max},{x},{y},{z}",
                    jobs - start_jobs,
                    us - start_us
                )
                .expect("plant resources");
            }
            for (pass, mut values) in passes {
                if pair {
                    let summary = Summary::of(&values);
                    if trees && pass == "frame" {
                        assert_eq!(summary.count, PAIR_FRAMES);
                        tree_frames.insert(feature.clone(), summary);
                    }
                    writeln!(
                        table,
                        "{view},{feature},{pass},{:.4},{:.4},{:.4},{}",
                        summary.p50, summary.p95, summary.p99, summary.count
                    )
                    .expect("pair row");
                    continue;
                }
                let p50 = percentile(&mut values, 0.5);
                let p95 = percentile(&mut values, 0.95);
                writeln!(table, "{view},{feature},{pass},{p50:.4},{p95:.4}").expect("table row");
            }
        }
    }
    std::fs::write(dir.join("passes.csv"), &table).expect("write the table");
    if !meadow.is_empty() {
        std::fs::write(dir.join("meadow.csv"), meadow).expect("write meadow means");
    }
    if pair {
        std::fs::write(dir.join("plants.csv"), resources).expect("plant resources");
    }
    if trees {
        std::fs::write(dir.join("trees.csv"), tree_resources).expect("tree resources");
        for (feature, trace) in &traces {
            std::fs::write(
                dir.join(format!("tree-frames-{feature}.csv")),
                trace.frames(),
            )
            .expect("tree frame times");
        }
        if let (Some(blocks), Some(live)) =
            (tree_frames.get("leaf_blocks"), tree_frames.get("none"))
        {
            let mut rows = String::from("view,percentile,leaf_blocks_ms,instances_ms,delta_ms\n");
            for (p, baseline, current) in [
                (50, blocks.p50, live.p50),
                (95, blocks.p95, live.p95),
                (99, blocks.p99, live.p99),
            ] {
                writeln!(
                    rows,
                    "trees@0,{p},{baseline:.4},{current:.4},{:.4}",
                    current - baseline
                )
                .expect("frame difference");
            }
            std::fs::write(dir.join("tree-pair.csv"), rows).expect("tree pair");
            let tail = tree_trace::p99(&traces["leaf_blocks"], &traces["none"]);
            std::fs::write(dir.join("tree-p99.csv"), tail).expect("tree tail");
        }
    }
}
