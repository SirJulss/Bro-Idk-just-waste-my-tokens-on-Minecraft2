//! Terrain review in the rotating body frame. The meadow and wall have their own sun angles.
use super::*;
use crate::scene::generators::CubeSource;
use crate::universe::{options::LandView, tour, worlds::surface_point};
use cp_core::face::Face;
use cp_universe::CubeDef;
#[cfg(test)]
mod survey;

/// On +Z, the Sun crosses the meridian at noon and turns from +X to -X.
/// Find the first morning crossing of the requested hour angle, to one tick.
fn morning(sys: &SystemDef, home: BodyId, eye: DVec3) -> Option<SimTime> {
    let hour_angle = ((12.0 - 8.5) * 15.0_f64).to_radians();
    let before = |tick| {
        let t = SimTime::at(Tick(tick));
        let star = sys.body_frame_at(sys.root(), t).position;
        let sun = sys.body_frame_at(home, t).point_to_body(star) - eye;
        det::atan2(sun.x, sun.z) > hour_angle
    };
    let step = (sys.mean_solar_day(home)? * f64::from(cp_core::time::TICK_HZ) / 24.).ceil() as u64;
    let mut lo = 0_u64;
    for _ in 0..48 {
        let mut hi = lo.checked_add(step)?;
        if before(lo) && !before(hi) {
            while hi - lo > 1 {
                let mid = lo.midpoint(hi);
                if before(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(SimTime::at(Tick(hi)));
        }
        lo = hi;
    }
    None
}

/// Shared by the interactive eye and the named land-start capture. Other
/// cameras, routes and packs without an authored clearing keep their epoch.
pub(in crate::universe) fn land_opening(
    scene: &UniverseScene,
    tick: Option<Tick>,
) -> Option<RouteSample> {
    let home = scene.world.home;
    let body = scene.world.world(home)?;
    let camera = meadow_camera(home, &body.cube, &body.source)?;
    let time = tick
        .map(SimTime::at)
        .or_else(|| morning(scene.system(), home, camera.position))?;
    Some(eye(time, camera))
}

fn meadow_camera(home: BodyId, cube: &CubeDef, source: &CubeSource) -> Option<UniverseCamera> {
    let CubeSource::Land(land) = source else {
        return None;
    };
    let [a, b, x, y] = land.start_meadow()?;
    let p = surface_point(cube, source, Face::PosZ, a, b, 1.7);
    Some(camera(
        RefFrame::Body(home),
        p,
        DVec3::new(x - a, y - b, 0.),
        DVec3::Z,
    ))
}

pub(in crate::universe) fn pose(
    scene: &UniverseScene,
    view: LandView,
) -> Result<RouteSample, Failure> {
    if view == LandView::Start
        && let Some(opening) = land_opening(scene, None)
    {
        return Ok(opening);
    }
    let id = match view {
        LandView::GlaciaWall => scene.system().find("cubeplanet:glacia"),
        LandView::ReliktGround => scene.system().find("cubeplanet:relikt"),
        _ => Some(scene.world.home),
    }
    .ok_or_else(|| Failure::new(format!("missing body for {view:?}")))?;
    let body = scene
        .world
        .world(id)
        .ok_or_else(|| Failure::new(format!("missing terrain for {view:?}")))?;
    if id == scene.world.home && !matches!(body.source, CubeSource::Land(_)) {
        return Err(Failure::new(
            "land views require a live pack with cubeplanet:cube_land on Heimat",
        ));
    }
    Ok(review(view, id, &body.cube, &body.source))
}

fn review(view: LandView, id: BodyId, cube: &CubeDef, source: &CubeSource) -> RouteSample {
    // At northern solstice the sun grazes a +Y wall at 23.5 degrees.
    // Pin the morning 30-degree elevation and local noon on that same day.
    let time = match view {
        LandView::Wall => SimTime::at(Tick(2_577_767)),
        LandView::WallNoon => SimTime::at(Tick(2_646_204)),
        LandView::GlaciaWall => SimTime::at(Tick(379_800)),
        LandView::ReliktGround => SimTime::at(Tick(91_800)),
        LandView::ForestStep | LandView::UnderCrown | LandView::BacklightNoon => {
            SimTime::at(Tick(53_814))
        }
        LandView::Backlight => SimTime::at(Tick(400_000)),
        LandView::SunBehindRidge => SimTime::at(Tick(388_000)),
        _ => SimTime::ZERO,
    };
    eye(time, frame(view, id, cube, source))
}

fn frame(view: LandView, home: BodyId, cube: &CubeDef, source: &CubeSource) -> UniverseCamera {
    let local = RefFrame::Body(home);
    let radius = cube.half_edge();
    let face = match view {
        LandView::GlaciaWall => Face::NegX,
        LandView::ReliktGround => Face::NegZ,
        _ => Face::PosZ,
    };
    let up = face.normal().as_dvec3();
    // Take each eye height from the same ground query as the viewer.
    let terrain = |[a, b]: [f64; 2], [x, y]: [f64; 2], height, pitch: f64| {
        let p = surface_point(cube, source, face, a, b, height);
        let along = face.u_dir().as_dvec3() * (x - a) + face.v_dir().as_dvec3() * (y - b);
        let aim = along.normalize() + up * det::tan(pitch.to_radians());
        camera(local, p, aim, up)
    };
    match view {
        LandView::Start => {
            if let Some(camera) = meadow_camera(home, cube, source) {
                return camera;
            }
            let (face, a, b) = source.start_point();
            let p = surface_point(cube, source, face, a, b, 1.7);
            camera(local, p, face.v_dir().as_dvec3(), face.normal().as_dvec3())
        }
        LandView::Valley => terrain([-893.5, 2616.5], [-1530., 4950.], 1.7, 7.),
        LandView::Pass => terrain([-2437.5, 1732.5], [-4210., 3650.], 60., -4.),
        LandView::Cliff => terrain([630.5, -448.5], [740., -2800.], 60., -6.),
        // Look into the one-block recess, with the sunlit wall above it.
        LandView::Wall | LandView::WallNoon => terrain([-3.5, -1877.5], [-3.5, -1881.], 1.7, 8.),
        LandView::Edge => {
            // Straddle +X/+Z. Sight along the join with both slopes in view.
            let p = DVec3::new(radius + 512., -2048., radius + 512.);
            let aim = DVec3::new(radius, -512., radius) - p;
            camera(local, p, aim, (DVec3::X + DVec3::Z).normalize())
        }
        LandView::Space => tour::orbit(home, radius, DVec3::new(1., 0.65, 1.).normalize()),
        LandView::GlaciaWall => terrain([1301., -1508.5], [1304., -1508.5], 1.7, -21.8),
        LandView::ReliktGround => terrain([-1080.5, 1980.5], [-1130.5, 2080.5], 1.7, 7.),
        LandView::ForestStep => terrain([-931., 2682.5], [-928., 2682.5], 1.7, -21.8),
        LandView::UnderCrown => terrain([-922.5, 2677.5], [-919.5, 2677.5], 1.7, 31.),
        // The morning sun is 19 degrees high, six degrees left of the sight line.
        LandView::Backlight | LandView::BacklightNoon => {
            terrain([-1491.5, 3212.5], [-931.5, 3212.5], 60., -6.)
        }
        // Meadow around stone caps of the same height, from two metres.
        LandView::Verge => terrain([1008.2, -18493.2], [1006.5, -18491.5], 1.3, -32.),
        // Up a stair slope of snow just above the snow line, from 30 m.
        LandView::Snowfield => terrain([-7059.5, -18825.5], [-7318.5, -18825.5], 30., -12.),
        // At 9.2 degrees the solar centre lies behind a stone outcrop 323 m away.
        LandView::SunBehindRidge => terrain([1700.5, -599.5], [2020.5, -569.5], 1.7, 4.),
    }
}

#[test]
fn wall_shots_frame_a_one_metre_stone_recess_in_raking_light_and_at_noon() {
    use cp_core::math::IVec3;
    use cp_voxel::{VoxelWorld, WorldConfig};

    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let cube = sys.body(home).cube().unwrap();
    let engine = Engine::new().unwrap();
    let (source, base) = crate::universe::generators::render(&sys, home, &engine).unwrap();
    let CubeSource::Land(land) = &source else {
        unreachable!()
    };
    let snapshot = VoxelWorld::new(
        base,
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(cube.root_level()),
    )
    .snapshot();
    let low = review(LandView::Wall, home, cube, &source);
    let noon = review(LandView::WallNoon, home, cube, &source);
    assert_eq!(low.camera, noon.camera);
    let c = low.camera;
    assert_eq!(c.frame, RefFrame::Body(home));
    let eye = cube.body_to_lattice(c.position);
    let forward = c.orientation * DVec3::NEG_Z;
    // Measure the slot at standing eye height, below the cap of the lower step.
    let hit = snapshot.raycast(eye, forward.with_z(0.), 4.).unwrap();
    let stone = land.palette(Face::PosZ).stone;
    assert_eq!((hit.state, hit.face), (stone, Face::PosY));
    let gap = hit.cell + IVec3::Y;
    assert_eq!(eye.y - f64::from(gap.y), 3.5);
    assert!(snapshot.cell_state(gap).is_air());
    for side in [gap - IVec3::X, gap + IVec3::X] {
        assert_eq!(snapshot.cell_state(side), stone);
    }

    let sun = |t| {
        let star = sys.body_frame_at(sys.root(), t).position;
        (sys.body_frame_at(home, t).point_to_body(star) - c.position).normalize()
    };
    let grazing = sun(low.time);
    let elevation = det::asin(grazing.dot(sys.gravity(home).up(c.position))).to_degrees();
    assert!((elevation - 30.).abs() < 0.01);
    assert!((20.0..=40.0).contains(&det::asin(grazing.y).to_degrees()));
    let high = sun(noon.time);
    assert!(high.x.abs() < 0.00001 && high.z > 0.9);

    // Check an actual cast shadow and a lit patch on the same column in the frame.
    let sunlit = |dir: DVec3, light| {
        let wall = snapshot.raycast(eye, dir, 6.).unwrap();
        assert_eq!((wall.state, wall.face), (stone, Face::PosY));
        let p = eye + dir * (wall.distance - 0.01);
        snapshot.raycast(p, light, 128.).is_none()
    };
    let vertical = |fraction: f64| {
        (forward + c.orientation * DVec3::Y * det::tan(c.fov_y * fraction)).normalize()
    };
    let upper = vertical(0.45);
    assert!(!sunlit(forward, grazing));
    assert!(sunlit(upper, grazing));
    assert!(sunlit(forward, high));
    assert!(sunlit(upper, high));
    // Keep the horizontal gravel cap over stone well inside the bottom of the view.
    let tread = snapshot.raycast(eye, vertical(-0.35), 4.).unwrap();
    assert_eq!(tread.cell, gap - IVec3::Z);
    assert_eq!(tread.face, Face::PosZ);
    assert_eq!(tread.state, land.palette(Face::PosZ).gravel);
    assert_eq!(snapshot.cell_state(tread.cell - IVec3::Z), stone);
}

#[test]
fn terrain_views_use_the_local_surface_and_the_cube_frame() {
    use crate::scene::generators::{CubeGenerator, cube_source};
    use cp_core::{
        ids::BlockStateId,
        math::{IAabb, IVec3},
    };

    let sys = tour::home_system().unwrap();
    let home = sys.find("cubeplanet:heimat").unwrap();
    let cube = sys.body(home).cube().unwrap();
    let engine = Engine::new().unwrap();
    // Exercise the new land even while the default pack still names the old hills.
    let source = cube_source(
        sys.body(home),
        engine.assets.registry(),
        &engine.tables.flags,
        Some(CubeGenerator::Land),
    )
    .unwrap();
    let (_, a, b) = source.start_point();
    let start = frame(LandView::Start, home, cube, &source);
    let time = morning(&sys, home, start.position).unwrap();
    assert_eq!(time.tick, Tick(421_732));
    let frames = sys.frames_at(time);
    let sun =
        frames[home.index()].point_to_body(frames[sys.root().index()].position) - start.position;
    let local_hour = 12. - det::atan2(sun.x, sun.z).to_degrees() / 15.;
    assert!(
        (local_hour - 8.5).abs() < 0.0001 && sun.z > 0.,
        "{local_hour} at {time:?}"
    );
    let forward = start.orientation * DVec3::NEG_Z;
    assert!(forward.dot(DVec3::new(580.5 - a, -264.5 - b, 0.).normalize()) > 0.999);
    meadow_sightlines(cube, &source, start);
    let base = source.base();
    for (view, x, y, h, pitch) in [
        (LandView::Start, a, b, 1.7, 0.),
        (LandView::Valley, -893.5, 2616.5, 1.7, 7.),
        (LandView::Pass, -2437.5, 1732.5, 60., -4.),
        (LandView::Cliff, 630.5, -448.5, 60., -6.),
    ] {
        let c = frame(view, home, cube, &source);
        assert_eq!(c.frame, RefFrame::Body(home));
        assert_eq!(
            c.position,
            surface_point(cube, &source, Face::PosZ, x, y, h)
        );
        let dir = c.orientation * DVec3::NEG_Z;
        assert!((det::asin(dir.z).to_degrees() - pitch).abs() < 1e-8);
        let cell = cube.body_to_lattice(c.position).floor().as_ivec3();
        let region = IAabb::from_min_size(cell, IVec3::ONE);
        let mut block = [BlockStateId::AIR];
        base.fill(0, region, &mut block, &|| false).unwrap();
        assert!(block[0].is_air(), "obstructed eye at {view:?}");
    }
    let edge = frame(LandView::Edge, home, cube, &source);
    assert_eq!(edge.position.x, edge.position.z);
    assert!(edge.position.z > cube.half_edge());
    let space = frame(LandView::Space, home, cube, &source);
    assert!(space.position.length() > 2. * cube.half_edge());
    assert!((space.orientation * DVec3::Z).dot(space.position.normalize()) > 0.999);
}

/// Trace the first occupied cell, including crowns, at the nominal split
/// distances. Both targets must fit comfortably in the opening view.
#[cfg(test)]
fn meadow_sightlines(cube: &CubeDef, source: &CubeSource, start: UniverseCamera) {
    use cp_core::{
        ids::BlockStateId,
        math::{IAabb, IVec3},
    };
    let CubeSource::Land(land) = source else {
        unreachable!()
    };
    let cover = crate::scene::generators::land_cover(land);
    let palette = land.palette(Face::PosZ);
    let eye = cube.body_to_lattice(start.position);
    let hit = |bearing: f64, pitch: f64| {
        let a = bearing.to_radians();
        let dir = DVec3::new(det::cos(a), det::sin(a), det::tan(pitch.to_radians())).normalize();
        assert!(dir.dot(start.orientation * DVec3::NEG_Z) > 0.92);
        let mut d = 0.0_f64;
        let mut level = 0_u8;
        while d < 8000. {
            let size = f64::from(1u32 << level);
            let split = 312. * size;
            if d >= split {
                level += 1;
                continue;
            }
            let cell = ((eye + d * dir) / size).floor();
            let mut state = [BlockStateId::AIR];
            cover
                .fill(
                    level,
                    IAabb::from_min_size(cell.as_ivec3(), IVec3::ONE),
                    &mut state,
                    &|| false,
                )
                .unwrap();
            if !state[0].is_air() {
                return state[0];
            }
            let mut exit = split;
            for i in 0..3 {
                let edge = if dir[i] > 0. { cell[i] + 1. } else { cell[i] };
                exit = det::min(exit, (size * edge - eye[i]) / dir[i]);
            }
            d = exit + 1e-6;
        }
        BlockStateId::AIR
    };
    assert!(
        [109., 112., 115.]
            .into_iter()
            .any(|a| hit(a, -4.) == palette.water)
    );
    assert!(
        [101., 102., 108., 104., 106.]
            .into_iter()
            .any(|a| hit(a, 7.) == palette.snow || hit(a, 8.) == palette.snow)
    );
}
