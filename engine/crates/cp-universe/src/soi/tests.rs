use super::*;
use crate::{SimTime, TickUniverse, UniverseView, fixtures};

#[test]
fn strict_kepler_boundary_and_tick_snapshot() {
    let s = fixtures::system();
    let soi = SoiTable::new(&s);
    let b = BodyId(1);
    let scene = Scene::Body(b);
    let view = TickUniverse::new(&s, &soi, Tick(17));
    let view: &dyn UniverseView = &view;
    assert_eq!(view.frames(), s.frames_at(SimTime::at(view.tick())));
    assert_eq!(view.scene_frame(Scene::System), BodyFrame::IDENTITY);
    assert_eq!(
        view.scene_of(view.frames()[b.index()].position, None),
        scene
    );
    let e = soi.entry(b);
    for (speed, expected) in [
        (
            -10.0,
            SoiSearch::Event {
                tick: Tick(1),
                kind: SoiEventKind::BelowKepler,
            },
        ),
        (10.0, SoiSearch::NoEvent),
    ] {
        let c = Conic::from_state(
            e.mu,
            Tick::ZERO,
            DVec3::X * e.kepler_radius,
            DVec3::X * speed,
        )
        .unwrap();
        assert_eq!(soi.next_event(&s, scene, &c, Tick::ZERO, Tick(8)), expected);
    }
}
#[test]
fn search_budget_certifies_a_resumable_prefix() {
    let mut bodies = fixtures::bodies();
    let moon = BodyId(2);
    bodies[moon.index()].orbit.as_mut().unwrap().eccentricity = 0.0;
    let s = SystemDef::new("test:system", "test", bodies).unwrap();
    let soi = SoiTable::new(&s);
    let orbit = s.orbit(moon).unwrap();
    // Two objects on the same circular orbit have constant separation. Set
    // their chord just outside the entry surface to force single-tick advances.
    let m = orbit.state(0.0);
    let boundary = soi.entry(moon).radius * (1.0 - SOI_MARGIN);
    let angle = 2.0 * det::asin((boundary + 0.001) / (2.0 * orbit.elements().semi_major_axis));
    let rot = det::dquat_from_axis_angle(orbit.normal().normalize(), angle);
    let c = Conic::from_state(orbit.mu(), Tick::ZERO, rot * m.position, rot * m.velocity).unwrap();
    let scene = Scene::Body(BodyId(1));
    let result = soi.next_event(&s, scene, &c, Tick::ZERO, Tick(4200));
    let SoiSearch::Undecided { reached } = result else {
        panic!("expected budget exhaustion: {result:?}")
    };
    assert_eq!(reached, Tick(u64::from(SoiTable::MAX_EVALUATIONS)));
    assert_eq!(
        soi.next_event(&s, scene, &c, reached, Tick(4200)),
        SoiSearch::NoEvent
    );
}
