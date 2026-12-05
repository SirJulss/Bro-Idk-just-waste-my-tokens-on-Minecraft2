//! Placement of hand-authored systems in the catalogue's galaxy frame.
use crate::{HOME_POSITION, HOME_SYSTEM_ID};
#[cfg(test)]
mod tests;
use cp_core::{
    det,
    frames::GalaxyPos,
    ids::SystemId,
    math::{DQuat, DVec3},
};

#[derive(Clone, Copy, Debug, PartialEq)]
/// Catalogue identity, galactic origin and rotation from system to galaxy axes.
pub struct Placement {
    pub id: SystemId,
    pub position: GalaxyPos,
    pub orientation: DQuat,
}
impl Placement {
    pub(crate) fn authored(key: &str, tilt: f64, node: f64) -> Option<Self> {
        (key == "cubeplanet:home").then(|| Self {
            id: HOME_SYSTEM_ID,
            position: HOME_POSITION,
            orientation: det::dquat_from_axis_angle(DVec3::Y, node)
                * det::dquat_from_axis_angle(DVec3::X, tilt),
        })
    }
    pub fn to_galaxy(&self, p_system: DVec3) -> GalaxyPos {
        self.position.offset(self.direction_to_galaxy(p_system))
    }
    pub fn from_galaxy(&self, g: &GalaxyPos) -> DVec3 {
        self.direction_from_galaxy(GalaxyPos::delta(&self.position, g))
    }
    pub fn direction_to_galaxy(&self, d: DVec3) -> DVec3 {
        self.orientation * d
    }
    pub fn direction_from_galaxy(&self, d: DVec3) -> DVec3 {
        self.orientation.conjugate() * d
    }
}
