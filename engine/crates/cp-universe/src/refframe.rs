//! Rigid coordinates, orientations and velocity transport at one ephemeris instant.
use crate::SystemDef;
use cp_core::{
    frames::{BodyFrame, RelativeTransform},
    ids::{BodyId, FrameId, SystemId},
    math::{DQuat, DVec3},
};

/// Inertial body coordinates share their body's origin and the system's axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefFrame {
    System,
    Body(BodyId),
    Inertial(BodyId),
}
impl RefFrame {
    /// Map a body or matching system frame. Construct poses belong to physics.
    pub fn from_frame_id(id: FrameId, system: SystemId) -> Option<Self> {
        match id {
            FrameId::System(s) if s == system => Some(Self::System),
            FrameId::Body(b) => Some(Self::Body(b)),
            _ => None,
        }
    }
}
impl SystemDef {
    /// Frame pose and motion in system coordinates at the instant of the supplied slice.
    pub fn ref_frame(&self, frame: RefFrame, frames: &[BodyFrame]) -> BodyFrame {
        match frame {
            RefFrame::System => BodyFrame::IDENTITY,
            RefFrame::Body(b) => frames[b.0 as usize],
            RefFrame::Inertial(b) => BodyFrame {
                orientation: DQuat::IDENTITY,
                angular_velocity: DVec3::ZERO,
                ..frames[b.0 as usize]
            },
        }
    }
    /// Rigid transform from source to destination axes and origin.
    pub fn relative_transform(
        &self,
        from: RefFrame,
        to: RefFrame,
        frames: &[BodyFrame],
    ) -> RelativeTransform {
        BodyFrame::relative(&self.ref_frame(from, frames), &self.ref_frame(to, frames))
    }
    /// Convert metres and metres per second, including both frames' motion.
    pub fn convert_state(
        &self,
        from: RefFrame,
        to: RefFrame,
        frames: &[BodyFrame],
        position: DVec3,
        velocity: DVec3,
    ) -> (DVec3, DVec3) {
        if from == to {
            return (position, velocity);
        }
        let source = self.ref_frame(from, frames);
        let target = self.ref_frame(to, frames);
        let p = source.point_to_parent(position);
        (
            target.point_to_body(p),
            target.velocity_to_body(p, source.velocity_to_parent(position, velocity)),
        )
    }
    /// Express the same unit orientation in the destination axes.
    pub fn convert_orientation(
        &self,
        from: RefFrame,
        to: RefFrame,
        frames: &[BodyFrame],
        q: DQuat,
    ) -> DQuat {
        (self.relative_transform(from, to, frames).rotation * q).normalize()
    }
}
#[cfg(test)]
mod tests;
