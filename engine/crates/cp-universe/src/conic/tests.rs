use super::*;

#[test]
fn codec_and_epoch_preserve_the_defining_bits() {
    let c = Conic::from_state(
        10.0,
        Tick(u64::MAX - 5),
        DVec3::new(1.0, -0.0, 3.0),
        DVec3::Y,
    )
    .unwrap();
    let mut b = vec![7];
    c.encode(&mut b);
    assert_eq!(b.len(), 65);
    let restored = Conic::decode(&b[1..]).unwrap();
    assert_eq!(restored, c);
    let mut again = Vec::new();
    restored.encode(&mut again);
    assert_eq!(again, b[1..]);
    assert!(Conic::decode(&b).is_err());
    for i in 0..64 {
        assert!(Conic::decode(&again[..i]).is_err());
    }
    for (offset, invalid) in [
        (0, 0.0),
        (0, -1.0),
        (0, f64::INFINITY),
        (24, f64::NAN),
        (48, f64::NEG_INFINITY),
    ] {
        let mut bad = again.clone();
        bad[offset..offset + 8].copy_from_slice(&invalid.to_le_bytes());
        assert!(Conic::decode(&bad).is_err());
    }
    again[16..40].fill(0);
    assert!(Conic::decode(&again).is_err());
    let mut points = vec![DVec3::Z];
    c.sample(0.0, 10.0, 0, &mut points);
    c.sample(-5.0, 5.0, 2, &mut points);
    assert_eq!(
        points,
        [
            DVec3::Z,
            c.state.position,
            c.state_after(-5.0).position,
            c.state.position,
            c.state_after(5.0).position
        ]
    );
}
#[test]
fn branch_boundary_and_closed_rails() {
    let c = |e: f64| {
        Conic::from_state(
            1e8,
            Tick::ZERO,
            DVec3::X * 1e4,
            DVec3::Y * (1e4 * (1.0 + e)).sqrt(),
        )
        .unwrap()
    };
    let (a, b) = (c(0.95 - 1e-14), c(0.95 + 1e-14));
    assert!(a.fast() && !b.fast());
    for i in -100..=100 {
        let s = a.state_after(f64::from(i) * 4.0);
        let t = b.state_after(f64::from(i) * 4.0);
        assert!(s.position.distance(t.position) < 1e-9 * s.position.length());
        assert!(s.velocity.distance(t.velocity) < 1e-9 * s.velocity.length());
    }
    for e in [0.0, 0.7, 0.97] {
        let orbit = c(e);
        assert!(
            orbit
                .state_after(100.0 * orbit.period().unwrap())
                .position
                .distance(orbit.state.position)
                < 1e-6
        );
    }
}
#[test]
fn radial_release_from_rest_matches_the_degenerate_ellipse() {
    let orbit = Conic::from_state(1e8, Tick::ZERO, DVec3::X * 1000.0, DVec3::ZERO).unwrap();
    assert!(orbit.is_radial());
    assert_eq!(orbit.periapsis_distance(), 0.0);
    for angle in [0.1, 0.5, 1.0, 2.0, 3.0] {
        let (s, c) = det::sin_cos(angle);
        let n = orbit.mean_motion;
        let dt = (angle + s) / n;
        let state = orbit.state_after(dt);
        assert!((state.position.x - 500.0 * (1.0 + c)).abs() < 1e-7);
        assert!((state.velocity.x + 500.0 * n * s / (1.0 + c)).abs() < 1e-7);
    }
}
#[test]
fn universal_steps_and_long_open_arcs() {
    for speed in [0.0, 2.0_f64.sqrt(), 2.0] {
        let c = Conic::from_state(1.0, Tick::ZERO, DVec3::X, speed * DVec3::Y).unwrap();
        for t in [-0.4, 0.8] {
            ITERATIONS.set(0);
            let state = c.state_after(t);
            assert!(state.position.is_finite() && state.velocity.is_finite());
            assert_eq!(ITERATIONS.get(), 12);
        }
        if c.kind() != ConicKind::Ellipse {
            for t in [-1e28, 1e28, 1e200, f64::MAX] {
                let state = c.state_after(t);
                assert!(
                    state.position.is_finite() && state.velocity.is_finite(),
                    "{t} {state:?}"
                );
                if speed == 2.0 {
                    assert!((state.velocity.length() - 2.0_f64.sqrt()).abs() < 1e-12);
                }
            }
        }
    }
}
#[test]
fn crossings_at_late_clock_plateaus_and_grazing_apsides() {
    let c = Conic::from_state(1e8, Tick::ZERO, DVec3::X * 10000.0, DVec3::Y * 120.0).unwrap();
    let from = Tick(u64::MAX - 100000);
    let end = from + 30000;
    let p = c.period().unwrap();
    let apo = Tick((30.0 * p).round() as u64);
    for (from, end, threshold) in [
        (from, end, c.radius_at(from + 12000)),
        (Tick(apo.0 - 150), apo + 150, c.radius_at(apo)),
    ] {
        for crossing in [Crossing::Outward, Crossing::Inward] {
            let expected = (from.0..=end.0).map(Tick).find(|&t| match crossing {
                Crossing::Outward => c.radius_at(t) >= threshold,
                Crossing::Inward => c.radius_at(t) <= threshold,
            });
            assert_eq!(
                c.next_radius_crossing(threshold, crossing, from, end),
                expected
            );
        }
    }
}
#[test]
fn epoch_at_apoapsis_selects_future_periapsis() {
    let c = Conic::from_state(1e8, Tick::ZERO, DVec3::X * 700000.0, DVec3::ZERO).unwrap();
    assert_eq!(c.periapsis_offset(), c.period().unwrap() / 2.0);
}
