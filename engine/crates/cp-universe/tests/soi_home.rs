//! U2 on the authored home system, including an independent per-tick event oracle.
use cp_core::{
    hash::Rng,
    ids::{BodyId, FrameId},
    math::DVec3,
    time::Tick,
};
use cp_universe::{
    Conic, HOME_SYSTEM_ID, SOI_MARGIN, Scene, SoiEventKind, SoiSearch, SoiTable, SystemDef,
    load_systems,
};
fn home() -> SystemDef {
    load_systems(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems"),
    )
    .expect("valid home system")
    .remove(0)
}
fn direction(rng: &mut Rng) -> DVec3 {
    DVec3::new(rng.f64() - 0.5, rng.f64() - 0.5, rng.f64() - 0.5).normalize()
}
#[test]
fn classification_radii_and_hysteresis() {
    let s = home();
    let table = SoiTable::new(&s);
    let mut rng = Rng::new(0xe4, 2);
    assert_eq!(table.system_id(), Some(HOME_SYSTEM_ID));
    assert_eq!(
        table.entry(s.root()).scene.frame_id(HOME_SYSTEM_ID),
        FrameId::System(HOME_SYSTEM_ID)
    );
    assert!(table.entry(s.root()).radius.is_infinite());
    let laps = [1036.4, 11.716, 89.8, 347.9, 690.7, 766.3, 693.1, 1049.8];
    for (entry, km) in table.entries()[1..].iter().zip(laps) {
        assert!((entry.radius / 1000.0 - km).abs() < 0.1);
        assert!(
            (entry.kepler_radius - 3.0_f64.sqrt() * 1.375 * s.body(entry.body).reference_radius())
                .abs()
                < 0.1
        );
        let mut current = None;
        let frames = s.frames(1234.0);
        let mut changes = 0;
        for i in 0..2000 {
            let r = entry.radius * (1.0 + if i % 2 == 0 { 0.25 } else { -0.25 } * SOI_MARGIN);
            let scene = table.scene_of(
                frames[entry.body.index()].position + DVec3::Y * r,
                &frames,
                current,
                SOI_MARGIN,
            );
            if current != Some(scene) {
                changes += 1;
            }
            current = Some(scene);
        }
        assert!(changes <= 1);
    }
    for _ in 0..1000 {
        let frames = s.frames(Tick(u64::from(rng.next_u32())).seconds());
        for _ in 0..100 {
            let id = BodyId(rng.range_u32(1, s.body_count() as u32));
            let p = frames[id.index()].position
                + direction(&mut rng) * (rng.range_f64(0.5, 2.0) * table.entry(id).radius);
            assert_eq!(
                table.scene_of(p, &frames, None, 0.0),
                table.entry(s.dominant_body_in(p, &frames)).scene
            );
        }
    }
}
fn scan(
    s: &SystemDef,
    table: &SoiTable,
    scene: Scene,
    c: &Conic,
    from: Tick,
    end: Tick,
) -> SoiSearch {
    let e = table.entry(table.centre(scene));
    for raw in from.0..=end.0 {
        let tick = Tick(raw);
        let p = c.state_at(tick).position;
        if let Some(parent) = e.parent
            && p.length() >= (1.0 + SOI_MARGIN) * e.radius
        {
            return SoiSearch::Event {
                tick,
                kind: SoiEventKind::ExitSoi {
                    into: table.entry(parent).scene,
                },
            };
        }
        if p.length() < e.kepler_radius {
            return SoiSearch::Event {
                tick,
                kind: SoiEventKind::BelowKepler,
            };
        }
        for &child in &e.children {
            let body = s
                .orbit(child)
                .expect("child has an orbit")
                .state(tick.seconds())
                .position;
            if p.distance(body) < (1.0 - SOI_MARGIN) * table.entry(child).radius {
                return SoiSearch::Event {
                    tick,
                    kind: SoiEventKind::EnterSoi { child },
                };
            }
        }
    }
    SoiSearch::NoEvent
}
fn encounters(count: usize) {
    let s = home();
    let table = SoiTable::new(&s);
    let planet = s
        .find("cubeplanet:heimat")
        .expect("home system contains heimat");
    let moon = s
        .find("cubeplanet:kiesel")
        .expect("home system contains kiesel");
    let scene = Scene::Body(planet);
    let e = table.entry(planet);
    let mut rng = Rng::new(401, 2);
    for i in 0..count {
        let from = Tick(u64::from(rng.next_u32()));
        let axis = direction(&mut rng);
        let gap = rng.range_f64(0.1, 550.0);
        let speed = rng.range_f64(150.0, 800.0);
        let (p, v, kind) = match i % 3 {
            0 => {
                let m = s
                    .orbit(moon)
                    .expect("child has an orbit")
                    .state(from.seconds());
                (
                    m.position + axis * ((1.0 - SOI_MARGIN) * table.entry(moon).radius + gap),
                    m.velocity - axis * speed,
                    SoiEventKind::EnterSoi { child: moon },
                )
            }
            1 => (
                axis * ((1.0 + SOI_MARGIN) * e.radius - gap),
                axis * speed,
                SoiEventKind::ExitSoi {
                    into: Scene::System,
                },
            ),
            _ => (
                axis * (e.kepler_radius + gap),
                -axis * speed,
                SoiEventKind::BelowKepler,
            ),
        };
        let c = Conic::from_state(e.mu, from, p, v).expect("valid conic fixture");
        let end = from + 300;
        let result = table.next_event(&s, scene, &c, from, end);
        assert_eq!(result, scan(&s, &table, scene, &c, from, end), "case {i}");
        let SoiSearch::Event { tick, kind: got } = result else {
            panic!("missing encounter {i}")
        };
        assert_eq!(got, kind);
        if let SoiEventKind::BelowKepler = got {
            assert!(!table.rails_verdict(&s, scene, &c, from, end).eligible);
            continue;
        }
        let to = match got {
            SoiEventKind::EnterSoi { child } => Scene::Body(child),
            SoiEventKind::ExitSoi { into } => into,
            _ => unreachable!(),
        };
        let next = table
            .hand_over(&s, scene, to, tick, &c)
            .expect("noncentral hand-over");
        let frames = s.frames(tick.seconds());
        let old = c.state_at(tick);
        let new = next.defining_state();
        let a = frames[planet.index()];
        let b = frames[table.centre(to).index()];
        assert!((a.position + old.position).distance(b.position + new.position) <= 1e-6);
        assert!((a.velocity + old.velocity).distance(b.velocity + new.velocity) <= 1e-9);
        assert_eq!(next.epoch(), tick);
        assert_eq!(next.mu(), table.conic_mu(to));
    }
}
#[test]
fn three_thousand_encounters() {
    encounters(3000)
}
#[test]
#[ignore = "extended U2 release acceptance"]
fn fourteen_thousand_encounters() {
    encounters(14000)
}
#[test]
fn vertical_double_escape_from_kepler_radius() {
    let s = home();
    let table = SoiTable::new(&s);
    let planet = s
        .find("cubeplanet:heimat")
        .expect("home system contains heimat");
    let e = table.entry(planet);
    let r = e.kepler_radius;
    let c = Conic::from_state(
        e.mu,
        Tick::ZERO,
        DVec3::Y * r,
        DVec3::Y * (2.0 * (2.0 * e.mu / r).sqrt()),
    )
    .unwrap();
    assert!(c.is_radial());
    assert!(c.specific_energy() > 0.0);
    let verdict = table.rails_verdict(&s, Scene::Body(planet), &c, Tick::ZERO, Tick(120000));
    assert!(verdict.eligible);
    assert!(matches!(
        verdict.until,
        SoiSearch::Event {
            kind: SoiEventKind::ExitSoi { .. },
            ..
        }
    ));
    assert_eq!(
        verdict.until,
        scan(
            &s,
            &table,
            Scene::Body(planet),
            &c,
            Tick::ZERO,
            Tick(120000)
        )
    );
}
