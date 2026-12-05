use super::*;
use crate::{SimTime, load_systems, seconds_between};
use cp_core::{
    hash::Rng,
    ids::EntityId,
    time::{TICK_DT, Tick},
};

#[test]
fn fractional_time_and_exact_tick_differences() {
    for (frac, want) in [
        (f64::NAN, 0.0),
        (-0.2, 0.0),
        (1.2, 1.0_f64.next_down()),
        (0.5, 0.5),
    ] {
        assert_eq!(SimTime::new(Tick(30), frac).seconds(), 0.5 + want * TICK_DT);
        assert_eq!(SimTime::new(Tick(30), frac).frac, want);
    }
    assert_eq!(
        seconds_between(Tick(u64::MAX), Tick(u64::MAX - 1)),
        -TICK_DT
    );
    assert_eq!(
        RefFrame::from_frame_id(FrameId::System(SystemId(7)), SystemId(8)),
        None
    );
    assert_eq!(
        RefFrame::from_frame_id(FrameId::System(SystemId(7)), SystemId(7)),
        Some(RefFrame::System)
    );
    assert_eq!(
        RefFrame::from_frame_id(FrameId::Construct(EntityId::default()), SystemId(8)),
        None
    );
}

#[test]
fn u5_all_frame_pairs_at_a_thousand_ticks() {
    let system = load_systems(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems"),
    )
    .unwrap()
    .remove(0);
    let mut refs = vec![RefFrame::System];
    for id in system.ids() {
        refs.extend([RefFrame::Body(id), RefFrame::Inertial(id)]);
    }
    let mut rng = Rng::new(0xe4, 5);
    for _ in 0..1000 {
        let tick = Tick(u64::from(rng.next_u32()));
        let frames = system.frames_at(SimTime::at(tick));
        assert_eq!(frames, system.frames(tick.seconds()));
        for &from in &refs {
            let range = match from {
                RefFrame::Body(id) | RefFrame::Inertial(id) if id != system.root() => {
                    2.0 * system.sphere_of_influence(id)
                }
                _ => 2e6,
            };
            let p = DVec3::new(rng.f64() - 0.5, rng.f64() - 0.5, rng.f64() - 0.5) * range;
            let v = DVec3::new(145.0, 12.0, -52.0);
            for &to in &refs {
                let (x, u) = system.convert_state(from, to, &frames, p, v);
                let (p2, v2) = system.convert_state(to, from, &frames, x, u);
                assert!(p.distance(p2) <= 1e-6 && v.distance(v2) <= 1e-9);
                let change = system.relative_transform(from, to, &frames);
                assert!(change.transform_point(p).distance(x) <= 1e-6);
                let q = system.convert_orientation(from, to, &frames, DQuat::IDENTITY);
                assert!((q * DVec3::X - change.rotation * DVec3::X).length() < 1e-12);
            }
        }
    }
}
