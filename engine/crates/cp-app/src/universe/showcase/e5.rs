//! Named E5 captures. Numbered E4 poses are independently owned by the parent module.

mod ground;
mod land;
mod lunar;
mod sky;
#[cfg(test)]
mod tests;

use crate::universe::{
    MapFocus, MapState, RouteName, RouteSample, Target, TelescopeDesc, UniverseCamera,
    UniverseScene, ViewMode, camera::look, fixtures, options::E5Shot, route::camera,
};
use crate::{Failure, stage::Engine};
use cp_core::{det, ids::BodyId, math::DVec3, time::Tick};
use cp_universe::{PARSEC, RefFrame, SimTime, SystemDef};
pub(in crate::universe) use land::land_opening;
#[cfg(test)]
pub(in crate::universe) use land::pose as land_pose;

pub(in crate::universe) const NIGHT_ALTITUDES_KM: [u32; 4] = [200, 60, 20, 8];

// Hold the same face normal, roll and midnight epoch throughout the descent.
pub(in crate::universe) fn night_approach(sys: &SystemDef, home: BodyId, km: u32) -> RouteSample {
    let eye_z = sys.body(home).reference_radius() + 1000. * f64::from(km);
    eye(
        SimTime::at(Tick(4500 * 60)),
        camera(
            RefFrame::Body(home),
            DVec3::Z * eye_z,
            DVec3::NEG_Z,
            DVec3::new(0.6, 0.8, 0.),
        ),
    )
}

/// A fixed capture or two images from a single uninterrupted 60 Hz history.
/// The middle sample advances the renderer without writing a third image.
#[derive(Clone, Debug, PartialEq)]
pub struct E5Capture {
    pub first: RouteSample,
    pub between: Option<RouteSample>,
    pub second: Option<RouteSample>,
    pub warmup_frames: u32,
}

impl E5Capture {
    fn single(first: RouteSample) -> Self {
        Self {
            first,
            between: None,
            second: None,
            warmup_frames: 32,
        }
    }

    fn pair(first: RouteSample, at: impl Fn(u64) -> RouteSample) -> Self {
        let next = |step| {
            let mut s = at(step);
            s.time = SimTime::new(first.time.tick + step, first.time.frac);
            s
        };
        let between = Some(next(1));
        let second = Some(next(2));
        Self {
            between,
            second,
            ..Self::single(first)
        }
    }
}

fn eye(time: SimTime, camera: UniverseCamera) -> RouteSample {
    RouteSample {
        time,
        camera,
        view: ViewMode::Eye,
        observer: None,
    }
}

#[cfg(test)]
pub(in crate::universe) fn noon_test_view(
    sys: &SystemDef,
    home: BodyId,
    epoch: Tick,
    source: &crate::scene::generators::CubeSource,
    snapshot: &cp_voxel::VoxelSnapshot,
) -> RouteSample {
    ground::noon_at_forest(sys, home, epoch, source, snapshot).unwrap()
}

/// Resolve one name from LICHT §§11.1–2 in a newly opened deterministic session.
/// Only the cave installs transient voxel edits, before the session settles.
///
/// # Errors
/// A missing body, invalid terrain or unsatisfied sky condition rejects the shot.
pub fn resolve_e5(
    scene: &mut UniverseScene,
    engine: &Engine,
    shot: E5Shot,
) -> Result<E5Capture, Failure> {
    use E5Shot::*;
    if matches!(shot, Noon | Cave | ShadowNear | ShadowOver) {
        let route = scene.route(RouteName::Forest)?;
        let time = SimTime::at(route.epoch);
        return match shot {
            Noon => ground::noon(scene, time).map(E5Capture::single),
            Cave => fixtures::cave(scene, engine, time).map(E5Capture::single),
            _ => Ok(ground::shadow(&route, time, shot == ShadowOver)),
        };
    }
    let numbered = |index| {
        scene
            .showcase(index)
            .ok_or_else(|| Failure::new(format!("missing E4 source camera {index}")))
    };
    let home = scene.world.home;
    let sys = scene.system();
    let sky = || {
        let body = scene
            .world
            .world(home)
            .ok_or_else(|| Failure::new("missing Home"))?;
        let (face, a, b) = body.source.start_point();
        sky::Sky::new(sys, home, body.surface(face, a, b, 1.7))
    };
    let pose = match shot {
        Land(view) => land::pose(scene, view)?,
        NightApproach => night_approach(sys, home, NIGHT_ALTITUDES_KM[0]),
        EclipseFromSpace | EclipseFromHome | EclipseFromKiesel | EclipseRingFar => {
            lunar::pose(scene, shot)?
        }
        Dusk | PlanetsDusk => sky()?.twilight(shot == PlanetsDusk)?,
        Night => ground::night(sys, home, numbered(2)?),
        Orbit => numbered(17)?,
        KieselGround | KieselHigh => {
            let high = shot == KieselHigh;
            ground::moon(scene, numbered(if high { 14 } else { 16 })?, high)?
        }
        ThalassaTerminator => sky::terminator(sys, numbered(19)?)?,
        TeleRelief => sky()?.telescope(true)?,
        TeleTrack => {
            let first = sky()?.telescope(false)?;
            // The body point is held in its rotating frame. The renderer
            // reprojects it from the eye at each new ephemeris tick.
            return Ok(E5Capture::pair(first.clone(), |_| first.clone()));
        }
        TelePoints => sky()?.points()?,
        Interplanetary => sky::galactic_band(sys, numbered(18)?)?,
        MapOrbit | MapNeighbours | MapGalaxy => sky()?.map(shot)?,
        Noon | Cave | ShadowNear | ShadowOver => unreachable!("terrain shots resolved above"),
    };
    Ok(E5Capture::single(pose))
}
