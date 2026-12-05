//! Nested spheres of influence, discrete rails events and inertial hand-over.
use crate::{Conic, ConicError, Crossing, RefFrame, SystemDef};
use cp_core::{
    det,
    frames::BodyFrame,
    ids::{BodyId, FrameId, SystemId},
    math::DVec3,
    time::{TICK_HZ, Tick},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scene {
    System,
    Body(BodyId),
}
impl Scene {
    /// Physics frame id in the supplied system.
    pub fn frame_id(self, system: SystemId) -> FrameId {
        match self {
            Self::System => FrameId::System(system),
            Self::Body(b) => FrameId::Body(b),
        }
    }
    /// Coordinates used by the physics scene (rotating for a body).
    pub fn ref_frame(self) -> RefFrame {
        match self {
            Self::System => RefFrame::System,
            Self::Body(b) => RefFrame::Body(b),
        }
    }
}
/// Fractional Laplace radius added on exit and subtracted on entry.
pub const SOI_MARGIN: f64 = 0.005;
pub struct SoiTable {
    entries: Vec<SoiEntry>,
    id: Option<SystemId>,
    root: BodyId,
    peri_speeds: Vec<f64>,
}
#[derive(Debug)]
pub struct SoiEntry {
    pub body: BodyId,
    pub parent: Option<BodyId>,
    pub children: Vec<BodyId>,
    pub mu: f64,
    pub radius: f64,
    pub kepler_radius: f64,
    pub air_top_level: Option<f64>,
    pub air_reach: f64,
    pub bounding_radius: f64,
    pub scene: Scene,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoiEventKind {
    ExitSoi { into: Scene },
    EnterSoi { child: BodyId },
    BelowKepler,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoiSearch {
    Event { tick: Tick, kind: SoiEventKind },
    Undecided { reached: Tick },
    NoEvent,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailsVerdict {
    pub eligible: bool,
    pub until: SoiSearch,
}
impl SoiTable {
    pub const MAX_EVALUATIONS: u32 = 4096;
    /// Build the hierarchy from the validated system, in body-id order.
    pub fn new(system: &SystemDef) -> Self {
        let entries = system
            .ids()
            .map(|id| {
                let body = system.body(id);
                let air = system.atmosphere(id);
                SoiEntry {
                    body: id,
                    parent: body.parent,
                    children: system.children(id).to_vec(),
                    mu: body.mu(),
                    radius: system.sphere_of_influence(id),
                    kepler_radius: system.kepler_radius(id),
                    air_top_level: air.map(|a| body.reference_radius() + a.def().top),
                    air_reach: air.map_or(0.0, |a| a.reach()),
                    bounding_radius: body.bounding_radius(),
                    scene: if body.parent.is_some() {
                        Scene::Body(id)
                    } else {
                        Scene::System
                    },
                }
            })
            .collect();
        let peri_speeds = system
            .ids()
            .map(|id| {
                system.orbit(id).map_or(0.0, |o| {
                    (o.mu() * (1.0 + o.elements().eccentricity) / o.periapsis_distance()).sqrt()
                })
            })
            .collect();
        Self {
            entries,
            root: system.root(),
            id: system.placement().map(|p| p.id),
            peri_speeds,
        }
    }
    /// Catalogue system id when the system has a placement.
    pub fn system_id(&self) -> Option<SystemId> {
        self.id
    }
    /// Lookup by the body's session-local id.
    pub fn entry(&self, body: BodyId) -> &SoiEntry {
        &self.entries[body.index()]
    }
    /// Validated spheres in body-id order, including the root star.
    pub fn entries(&self) -> &[SoiEntry] {
        &self.entries
    }
    fn contains_scene(&self, ancestor: BodyId, current: Option<Scene>) -> bool {
        let Some(Scene::Body(mut id)) = current else {
            return false;
        };
        while id != ancestor {
            let Some(parent) = self.entry(id).parent else {
                return false;
            };
            id = parent;
        }
        true
    }
    /// Classify a system-space point using one composed frame per body at the same instant.
    pub fn scene_of(
        &self,
        p_system: DVec3,
        frames: &[BodyFrame],
        current: Option<Scene>,
        margin: f64,
    ) -> Scene {
        let mut centre = self.root;
        loop {
            let mut best = None;
            let mut best_ratio = f64::INFINITY;
            for &child in &self.entry(centre).children {
                let distance = (p_system - frames[child.index()].position).length();
                let radius = self.entry(child).radius;
                let scale = if self.contains_scene(child, current) {
                    1.0 + margin
                } else {
                    1.0 - margin
                };
                if distance < radius * scale && distance / radius < best_ratio {
                    best = Some(child);
                    best_ratio = distance / radius;
                }
            }
            match best {
                Some(child) => centre = child,
                None => return self.entry(centre).scene,
            }
        }
    }
    /// Central body of a scene; the system scene is centred on its root star.
    pub fn centre(&self, scene: Scene) -> BodyId {
        match scene {
            Scene::System => self.root,
            Scene::Body(b) => b,
        }
    }
    /// Central-body gravitational parameter in m³/s² for a massless trajectory.
    pub fn conic_mu(&self, scene: Scene) -> f64 {
        self.entry(self.centre(scene)).mu
    }
    /// Earliest qualifying tick. Equal ticks prefer exit, then gravity, then child id.
    pub fn next_event(
        &self,
        system: &SystemDef,
        scene: Scene,
        conic: &Conic,
        from: Tick,
        until: Tick,
    ) -> SoiSearch {
        if from > until {
            return SoiSearch::NoEvent;
        }
        let entry = self.entry(self.centre(scene));
        let mut end = until;
        let mut event = SoiSearch::NoEvent;
        if let Some(parent) = entry.parent
            && let Some(tick) = conic.next_radius_crossing(
                entry.radius * (1.0 + SOI_MARGIN),
                Crossing::Outward,
                from,
                end,
            )
        {
            end = tick;
            event = SoiSearch::Event {
                tick,
                kind: SoiEventKind::ExitSoi {
                    into: self.entry(parent).scene,
                },
            };
        }
        // radius_at is f64, so <= next_down is exactly the strict predicate.
        if let Some(tick) =
            conic.next_radius_crossing(entry.kepler_radius.next_down(), Crossing::Inward, from, end)
            && (tick < end || event == SoiSearch::NoEvent)
        {
            end = tick;
            event = SoiSearch::Event {
                tick,
                kind: SoiEventKind::BelowKepler,
            };
        }
        if entry.children.is_empty() {
            return event;
        }
        let min_radius = det::max(conic.periapsis_distance(), entry.kepler_radius);
        let speed = (2.0 * det::max(0.0, conic.specific_energy() + conic.mu() / min_radius)).sqrt();
        let mut tick = from;
        for _ in 0..Self::MAX_EVALUATIONS {
            if tick == end && event != SoiSearch::NoEvent {
                return event;
            }
            let p = conic.state_at(tick).position;
            let radial_distance = p.length();
            let mut step = u64::MAX;
            for &child in &entry.children {
                let orbit = system.orbit(child).expect("a child has an orbit");
                let laplace = self.entry(child).radius;
                let radius = laplace * (1.0 - SOI_MARGIN);
                let shell_distance = det::max(
                    orbit.periapsis_distance() - radial_distance,
                    radial_distance - orbit.apoapsis_distance(),
                );
                // Validated sibling shells widened by their Laplace radii are disjoint.
                // Outside one, bound the gap by radius alone; inside, evaluate the child.
                // Thus a candidate tick needs at most one moving-child ephemeris.
                let (gap, closing_speed) = if shell_distance >= laplace {
                    (shell_distance - radius, speed)
                } else {
                    (
                        p.distance(orbit.state(tick.seconds()).position) - radius,
                        speed + self.peri_speeds[child.index()],
                    )
                };
                if gap < 0.0 {
                    return SoiSearch::Event {
                        tick,
                        kind: SoiEventKind::EnterSoi { child },
                    };
                }
                let bound = closing_speed * (1.0 + 16.0 * f64::EPSILON);
                step = step.min(((gap / bound * f64::from(TICK_HZ)) as u64).max(1));
            }
            if step > end.since(tick) {
                return event;
            }
            tick += step;
        }
        SoiSearch::Undecided { reached: tick }
    }
    /// Eligibility through the first event or certified prefix of the closed tick interval.
    pub fn rails_verdict(
        &self,
        system: &SystemDef,
        scene: Scene,
        conic: &Conic,
        from: Tick,
        until: Tick,
    ) -> RailsVerdict {
        let search = self.next_event(system, scene, conic, from, until);
        RailsVerdict {
            eligible: conic.radius_at(from) >= self.entry(self.centre(scene)).kepler_radius
                && !matches!(
                    search,
                    SoiSearch::Event {
                        kind: SoiEventKind::BelowKepler,
                        ..
                    }
                ),
            until: search,
        }
    }
    /// Translate the relative conic along the path between centres. Shared ancestors
    /// cancel, so a moon hand-over never subtracts two large system-space positions.
    pub fn hand_over(
        &self,
        system: &SystemDef,
        from: Scene,
        to: Scene,
        tick: Tick,
        conic: &Conic,
    ) -> Result<Conic, ConicError> {
        let mut state = conic.state_at(tick);
        let (mut a, mut b) = (self.centre(from), self.centre(to));
        while a != b {
            // The validated body list is topological: a parent always has a smaller id.
            let up = a > b;
            let child = if up { a } else { b };
            let relative = system
                .orbit(child)
                .expect("non-root on hand-over path")
                .state(tick.seconds());
            let parent = self.entry(child).parent.expect("non-root has a parent");
            if up {
                state.position += relative.position;
                state.velocity += relative.velocity;
                a = parent;
            } else {
                state.position -= relative.position;
                state.velocity -= relative.velocity;
                b = parent;
            }
        }
        Conic::from_state(self.conic_mu(to), tick, state.position, state.velocity)
    }
}
#[cfg(test)]
mod tests;
