//! Ground framing for the named E5 views. Sample generated terrain rather
//! than assuming a flat reference face at a fixed height.
use super::*;
use crate::scene::generators::CubeSource;
use crate::universe::{Route, worlds::surface_point};
use cp_core::face::Face;
use cp_universe::CubeDef;
use cp_voxel::VoxelSnapshot;

pub(super) fn noon(scene: &UniverseScene, time: SimTime) -> Result<RouteSample, Failure> {
    let home = scene.world.home;
    let body = scene
        .world
        .world(home)
        .ok_or_else(|| Failure::new("missing Home"))?;
    noon_at_forest(
        scene.system(),
        home,
        time.tick,
        &body.source,
        &body.snapshot,
    )
}

/// The Forest epoch is the first eligible tick at S. The actual eye is at
/// the edge of the forest, so the sun's parallax can delay G1 by a few ticks.
pub(super) fn noon_at_forest(
    sys: &SystemDef,
    home: BodyId,
    epoch: Tick,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
) -> Result<RouteSample, Failure> {
    let cube = sys
        .body(home)
        .cube()
        .ok_or_else(|| Failure::new("Home needs cube terrain"))?;
    let (stand, dir, up) = forest_edge(cube, source, snapshot)?;
    let (face, a, b) = source.start_point();
    let start = surface_point(cube, source, face, a, b, 1.7);
    let gravity = sys.gravity(home);
    let eyes = [start, stand].map(|p| (p, gravity.up(p)));
    let sixty = det::sin(60f64.to_radians());
    let time = (0..=7200 * u64::from(cp_core::time::TICK_HZ))
        .map(|step| SimTime::at(epoch + step))
        .find(|&at| {
            let frame = sys.body_frame_at(home, at);
            let sun = frame.point_to_body(sys.sun_pose(at).centre);
            eyes.iter()
                .all(|&(p, n)| n.dot((sun - p).normalize()) >= sixty)
        })
        .ok_or_else(|| {
            Failure::new("the noon sun never reaches 60 degrees at S and the forest stand together")
        })?;
    Ok(eye(
        time,
        camera(RefFrame::Body(home), stand, dir + up * 0.045, up),
    ))
}

pub(super) fn forest_edge(
    cube: &CubeDef,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
) -> Result<(DVec3, DVec3, DVec3), Failure> {
    let (face, a, b) = source.start_point();
    let CubeSource::Hills(hills) = source else {
        return Err(Failure::new("the noon camera requires a forest on Home"));
    };
    let palette = hills.palettes().faces[face.index()];
    let leaves = [
        palette.leaves,
        palette.leaves_birch,
        palette.leaves_spruce,
        palette.leaves_cherry,
    ];
    let up = face.normal().as_dvec3();
    let u = face.u_dir().as_dvec3();
    let v = face.v_dir().as_dvec3();
    let canopy = |p: DVec3| source.tint(face, p[face.u_axis()], p[face.v_axis()])[1];
    let mut candidates = Vec::new();
    for i in -32..=32 {
        for j in -32..=32 {
            let x = a + f64::from(i * 64);
            let y = b + f64::from(j * 64);
            let p = u * x + v * y;
            if canopy(p) > 80 {
                continue;
            }
            for across in [u, -u, v, -v] {
                if canopy(p + across * 128.0) >= 170 {
                    candidates.push((i * i + j * j, p, across));
                }
            }
        }
    }
    candidates.sort_by_key(|c| c.0);
    for (_, start, across) in candidates {
        // Walk from clearing to wood. Keep the last clear column before the
        // first crown and look along the edge to retain a view of the hills.
        let mut clear = None;
        for step in 0..=128 {
            let sample = start + across * f64::from(step);
            let (x, y) = (sample[face.u_axis()], sample[face.v_axis()]);
            if source.surface_height(face, x, y) < cube.sea_level + 1.0 {
                clear = None;
                continue;
            }
            let stand = surface_point(cube, source, face, x, y, 1.7);
            let lattice = cube.body_to_lattice(stand);
            let Some(hit) = snapshot.raycast(lattice - up * 1.6, up, 20.0) else {
                clear = Some(stand);
                continue;
            };
            let Some(stand) = clear.take() else { continue };
            if !leaves.contains(&hit.state)
                || (cube.body_to_lattice(stand) - lattice).dot(up).abs() > 0.1
            {
                continue;
            }
            let eye = cube.body_to_lattice(stand);
            let tangent = up.cross(across);
            for dir in [tangent, -tangent] {
                let forward = (dir + across * 0.2).normalize();
                if snapshot.raycast(eye, forward, 12.0).is_none() {
                    return Ok((stand, forward, up));
                }
            }
        }
    }
    Err(Failure::new("no clear stand at a forest edge near S"))
}

pub(super) fn shadow(route: &Route, time: SimTime, overhead: bool) -> E5Capture {
    let hold = route.sample(30.0).camera;
    let up = hold.orientation * DVec3::Y;
    let along = hold.orientation * DVec3::NEG_Z;
    if overhead {
        let p = hold.position + up * (40.0 - 1.7);
        return E5Capture::single(eye(time, camera(hold.frame, p, -up, along)));
    }
    let near = |frame: u64| {
        let yaw = frame as f64 * 40f64.to_radians() / 64.0;
        let (sin, cos) = det::sin_cos(yaw);
        let forward = along * cos + up.cross(along) * sin - up * 0.65;
        eye(time, camera(hold.frame, hold.position, forward, up))
    };
    E5Capture::pair(near(0), near)
}

pub(super) fn night(sys: &SystemDef, home: BodyId, mut pose: RouteSample) -> RouteSample {
    // Shot 2's tick, now pitched down far enough to retain ground risers.
    let up = sys.gravity(home).up(pose.camera.position);
    let dir = pose.camera.orientation * DVec3::NEG_Z;
    let horizon = (dir - up * up.dot(dir)).normalize();
    pose.camera.orientation = look(horizon - up * 0.1, up);
    pose
}

pub(super) fn moon(
    scene: &UniverseScene,
    mut pose: RouteSample,
    high: bool,
) -> Result<RouteSample, Failure> {
    let sys = scene.system();
    let id = sys
        .find("cubeplanet:kiesel")
        .ok_or_else(|| Failure::new("missing Pebble"))?;
    let body = scene
        .world
        .world(id)
        .ok_or_else(|| Failure::new("missing Pebble terrain"))?;
    pose.camera = moon_camera(
        sys,
        scene.world.home,
        id,
        &body.source,
        &body.snapshot,
        pose.time,
        high,
    )?;
    Ok(pose)
}

pub(super) fn moon_camera(
    sys: &SystemDef,
    home: BodyId,
    id: BodyId,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
    time: SimTime,
    high: bool,
) -> Result<UniverseCamera, Failure> {
    let frames = sys.frames_at(time);
    let cube = sys.body(id).cube().expect("Pebble is a cube");
    let home = frames[id.index()].point_to_body(frames[home.index()].position);
    let sun = frames[id.index()].point_to_body(frames[sys.root().index()].position);
    let gravity = sys.gravity(id);
    let radius = cube.half_edge();
    let mut choices = Vec::new();
    let wanted = det::sin(if high { 43f64 } else { 23f64 }.to_radians());
    // Approach the edge of the Heimat-facing -X face from both sides. Local
    // gravity rounds the edge. Reject columns where the source is below the
    // horizon or where the sun lights the receiving ground on the night shot.
    for face in Face::ALL {
        let normal = face.normal().as_dvec3();
        if face == Face::PosX || (!high && normal.dot(sun) > 0.0) {
            continue;
        }
        for sign in [-1.0, 1.0] {
            if sign < 0.0 && face != Face::NegX {
                continue;
            }
            for inset in [0.5, 2.5, 5.5, 9.5, 14.5, 22.5, 31.5] {
                for i in -16..=16 {
                    let along = f64::from(i) * radius / 18.0 + 0.5;
                    let edge = radius - inset;
                    let (x, y) = match face {
                        Face::NegX => (sign * edge, along),
                        Face::PosY | Face::NegY => (along, -edge),
                        _ => (-edge, along),
                    };
                    let p = surface_point(cube, source, face, x, y, 1.7);
                    if Face::from_dominant_axis(p) != face {
                        continue;
                    }
                    let up = gravity.up(p);
                    let dir = (home - p).normalize();
                    let height = dir.dot(up);
                    if !(0.08..=0.88).contains(&height) {
                        continue;
                    }
                    let score = (height - wanted).abs();
                    choices.push((score, p, up, dir));
                }
            }
        }
    }
    choices.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, p, up, dir) in choices {
        if snapshot
            .raycast(cube.body_to_lattice(p), dir, 64.0)
            .is_some()
        {
            continue;
        }
        let horizon = (dir - up * up.dot(dir)).normalize();
        let pitch = if high { 17f64 } else { 10f64 };
        let mut c = camera(
            RefFrame::Body(id),
            p,
            horizon + up * det::tan(pitch.to_radians()),
            up,
        );
        c.fov_y = if high { 90f64 } else { 75f64 }.to_radians();
        return Ok(c);
    }
    Err(Failure::new("no clear Pebble horizon with Home above it"))
}
