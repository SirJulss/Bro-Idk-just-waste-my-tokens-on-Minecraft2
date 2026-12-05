//! The immutable universe snapshot shared by physics and sites for a single tick.
use crate::{GravityField, Insolation, RefFrame, SOI_MARGIN, Scene, SimTime, SoiTable, SystemDef};
use cp_core::{frames::BodyFrame, ids::BodyId, math::DVec3, time::Tick};

pub trait UniverseView: Send + Sync {
    fn tick(&self) -> Tick;
    fn system(&self) -> &SystemDef;
    fn soi(&self) -> &SoiTable;
    fn frames(&self) -> &[BodyFrame];
    fn scene_frame(&self, scene: Scene) -> BodyFrame {
        self.system().ref_frame(scene.ref_frame(), self.frames())
    }
    fn convert_state(&self, from: RefFrame, to: RefFrame, p: DVec3, v: DVec3) -> (DVec3, DVec3) {
        self.system().convert_state(from, to, self.frames(), p, v)
    }
    fn scene_of(&self, p_system: DVec3, current: Option<Scene>) -> Scene {
        self.soi()
            .scene_of(p_system, self.frames(), current, SOI_MARGIN)
    }
    fn gravity(&self, body: BodyId) -> &GravityField {
        self.system().gravity(body)
    }
    fn air_density(&self, body: BodyId, p_body: DVec3) -> f64 {
        self.system().air_density(body, p_body)
    }
    fn insolation(&self, body: BodyId, p_body: DVec3) -> Insolation {
        self.system().insolation(self.frames(), body, p_body)
    }
}
pub struct TickUniverse<'a> {
    system: &'a SystemDef,
    soi: &'a SoiTable,
    tick: Tick,
    frames: Vec<BodyFrame>,
}
impl<'a> TickUniverse<'a> {
    /// Compute the composed frame slice once at the supplied whole tick.
    pub fn new(system: &'a SystemDef, soi: &'a SoiTable, tick: Tick) -> Self {
        Self {
            system,
            soi,
            tick,
            frames: system.frames_at(SimTime::at(tick)),
        }
    }
}
impl UniverseView for TickUniverse<'_> {
    fn tick(&self) -> Tick {
        self.tick
    }
    fn system(&self) -> &SystemDef {
        self.system
    }
    fn soi(&self) -> &SoiTable {
        self.soi
    }
    fn frames(&self) -> &[BodyFrame] {
        &self.frames
    }
}
