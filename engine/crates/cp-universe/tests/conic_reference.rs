//! Independent U1 reference: invert time of flight in eccentric, hyperbolic or
//! parabolic anomaly by bisection. All reference states are in the xy plane.
use core::f64::consts::{PI, TAU};
use cp_core::{det, hash::Rng, math::DVec3, time::Tick};
use cp_universe::{Conic, Crossing, OrbitState, load_systems};
fn bisect(hi: f64, target: f64, f: impl Fn(f64) -> f64) -> f64 {
    let (mut lo, mut hi) = (0.0, hi);
    for _ in 0..200 {
        let m = (lo + hi) * 0.5;
        if f(m) < target { lo = m } else { hi = m }
    }
    (lo + hi) * 0.5
}
// Evaluate sin(u)-u and sinh(u)-u without cancellation near escape.
fn anomaly_remainder(u: f64, hyperbolic: bool) -> f64 {
    if u.abs() > 0.2 {
        return if hyperbolic {
            det::sinh(u) - u
        } else {
            u - det::sin(u)
        };
    }
    let z = if hyperbolic { u * u } else { -u * u };
    u * u
        * u
        * (1.0 / 6.0
            + z * (1.0 / 120.0 + z * (1.0 / 5040.0 + z * (1.0 / 362880.0 + z / 39916800.0))))
}
fn reference(mu: f64, q: f64, a: Option<f64>, seconds: f64) -> OrbitState {
    let speed = (mu / q).sqrt();
    let (x, y, vx, vy) = match a {
        Some(a) if a > 0.0 => {
            let n = (mu / a).sqrt() / a;
            let period = TAU / n;
            let mut t = seconds % period;
            if t.abs() > 0.5 * period {
                t -= t.signum() * period
            }
            let e = 1.0 - q / a;
            let angle = t.signum()
                * bisect(PI, n * t.abs(), |u| {
                    q / a * u + e * anomaly_remainder(u, false)
                });
            let (s, c) = det::sin_cos(angle);
            let h = det::sin(0.5 * angle);
            let b = (q * a * (1.0 + e)).sqrt();
            let rate = n / (q / a + 2.0 * e * h * h);
            (q - 2.0 * a * h * h, b * s, -a * s * rate, b * c * rate)
        }
        Some(a) => {
            let a = -a;
            let n = (mu / a).sqrt() / a;
            let e = 1.0 + q / a;
            let m = n * seconds.abs();
            let h = seconds.signum()
                * bisect(2.0 + det::ln_1p(2.0 * m), m, |u| {
                    q / a * u + e * anomaly_remainder(u, true)
                });
            let s = det::sinh(h);
            let c = det::cosh(h);
            let half = det::sinh(h / 2.0);
            let b = (q * a * (1.0 + e)).sqrt();
            let rate = n / (q / a + 2.0 * e * half * half);
            (
                q - 2.0 * a * half * half,
                b * s,
                -a * s * rate,
                b * c * rate,
            )
        }
        None => {
            let t = seconds.abs() * speed / (2.0_f64.sqrt() * q);
            let d = seconds.signum() * bisect(1.0 + det::cbrt(3.0 * t), t, |d| d + d * d * d / 3.0);
            let k = 2.0_f64.sqrt() * speed / (1.0 + d * d);
            (q * (1.0 - d * d), 2.0 * q * d, -d * k, k)
        }
    };
    OrbitState {
        position: DVec3::new(x, y, 0.0),
        velocity: DVec3::new(vx, vy, 0.0),
    }
}
#[test]
fn hundred_thousand_trajectories() {
    let mut rng = Rng::new(0xe4, 1);
    let system = load_systems(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems"),
    )
    .expect("valid home system")
    .remove(0);
    let mus = ["kiesel", "heimat", "sonne"].map(|key| {
        system
            .body(system.find(&format!("cubeplanet:{key}")).unwrap())
            .mu()
    });
    for i in 0..100_000 {
        let mu = mus[i % 3];
        let q = det::powf(10.0, rng.range_f64(1.0, 7.0));
        let e = match i % 5 {
            0 => rng.range_f64(0.0, 0.95),
            1 => rng.range_f64(0.95, 0.9999),
            2 => rng.range_f64(0.9999, 1.0001),
            3 => rng.range_f64(1.0001, 50.0),
            _ => 1.0,
        };
        let speed = (mu / q * (1.0 + e)).sqrt();
        let c = Conic::from_state(mu, Tick::ZERO, DVec3::X * q, DVec3::Y * speed)
            .expect("valid conic fixture");
        let local = q / (mu / q).sqrt();
        // Cover long closed arcs, and open flights through three SOI radii.
        let dt = if (e - 1.0).abs() <= 0.0001 {
            rng.range_f64(-2.0, 2.0) * local
        } else if let Some(p) = c.period() {
            rng.range_f64(-10.0, 10.0) * p
        } else {
            rng.range_f64(-3.0, 3.0) * 1.05e6 / (mu / q * (e - 1.0)).sqrt()
        };
        let got = c.state_after(dt);
        let want = reference(mu, q, c.semi_major_axis(), dt);
        let r = got.position.length();
        let v = got.velocity.length();
        let dp = got.position.distance(want.position);
        let dv = got.velocity.distance(want.velocity);
        assert!(
            dp <= 1e-9 * det::max(r, q) + 1e-7 && dv <= 1e-9 * v + 1e-9,
            "i={i} e={e} q={q} dt={dt} dp={dp} dv={dv} r={r} v={v}"
        );
        if (e - 1.0).abs() <= 0.0001 {
            let energy = 0.5 * v * v - mu / r;
            // Relative to the local potential, which remains a finite energy scale at escape.
            assert!((energy - c.specific_energy()).abs() <= 1e-12 * mu / r);
            assert!(
                got.position
                    .cross(got.velocity)
                    .distance(c.angular_momentum())
                    <= 1e-12 * q * speed
            );
            let back = Conic::from_state(mu, Tick::ZERO, got.position, got.velocity)
                .unwrap()
                .state_after(-dt);
            assert!(back.position.distance(c.defining_state().position) <= 1e-9 * q);
            assert!(back.velocity.distance(c.defining_state().velocity) <= 1e-9 * speed);
            let h = local * 1e-5;
            let numerical =
                (c.state_after(dt + h).position - c.state_after(dt - h).position) / (2.0 * h);
            assert!(numerical.distance(got.velocity) <= 1e-6 * v);
        }
    }
}
#[test]
fn repoch_inbound_and_outbound_trajectories() {
    let mut rng = Rng::new(0xe4, 31);
    for i in 0..10000 {
        let q = rng.range_f64(100.0, 1e5);
        let mu = rng.range_f64(1e7, 1e10);
        let e = match i % 4 {
            0 => 0.97,
            1 => 0.2,
            2 => 1.2,
            _ => 5.0,
        };
        let a = Some(q / (1.0 - e));
        let local = q / (mu / q).sqrt();
        let start = local * rng.range_f64(-15.0, 15.0);
        let end = local * rng.range_f64(-15.0, 15.0);
        let initial = reference(mu, q, a, start);
        let c = Conic::from_state(mu, Tick::ZERO, initial.position, initial.velocity)
            .expect("valid conic fixture");
        let state = c.state_after(end - start);
        let want = reference(mu, q, a, end);
        assert!(
            state.position.distance(want.position) <= 1e-9 * want.position.length() + 1e-7,
            "case {i} {start}..{end} got {state:?} want {want:?} {c:?}"
        );
        assert!(
            state.velocity.distance(want.velocity) <= 1e-9 * want.velocity.length() + 1e-9,
            "case {i}"
        );
    }
}
#[test]
fn ten_thousand_discrete_crossings() {
    let mut rng = Rng::new(425, 1);
    for i in 0..10000 {
        let epoch = Tick(u64::MAX - 1000);
        let q = rng.range_f64(10.0, 200.0);
        let mu = rng.range_f64(1e3, 1e5);
        let e = rng.range_f64(0.0, 2.0);
        let speed = (mu / q * (1.0 + e)).sqrt();
        let v = match i % 8 {
            0 => DVec3::ZERO,
            1 => DVec3::X * speed,
            _ => DVec3::Y * speed,
        };
        let orbit = Conic::from_state(mu, epoch, DVec3::X * q, v).expect("valid conic fixture");
        let from = Tick(epoch.0 - 100);
        let until = epoch + 100;
        let r =
            orbit.radius_at(from + u64::from(rng.range_u32(0, 200))) * rng.range_f64(0.99, 1.01);
        for dir in [Crossing::Inward, Crossing::Outward] {
            let want = (from.0..=until.0).map(Tick).find(|&t| match dir {
                Crossing::Inward => orbit.radius_at(t) <= r,
                Crossing::Outward => orbit.radius_at(t) >= r,
            });
            assert_eq!(
                orbit.next_radius_crossing(r, dir, from, until),
                want,
                "crossing {i} {dir:?} r={r} {orbit:?}"
            );
        }
    }
}
#[test]
fn celestial_orbits_over_ten_million_seconds() {
    let s = load_systems(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content/base/systems"),
    )
    .expect("valid home system")
    .remove(0);
    for orbit in s.ids().filter_map(|id| s.orbit(id)) {
        let conic = Conic::from_orbit(orbit);
        for i in 0..=1000 {
            let t = f64::from(i) * 10000.0;
            let error = conic
                .state_after(t)
                .position
                .distance(orbit.state(t).position);
            assert!(
                error <= 1e-6,
                "{error} m at {t} s, {orbit:?}, derived a {:?}, {:?}",
                conic.semi_major_axis(),
                conic.periapsis_offset()
            );
        }
    }
}
#[test]
#[ignore = "U1 timing gate on an idle release machine"]
#[allow(clippy::print_stderr)] // Explicit acceptance run reports both measured branch costs.
fn state_at_release_cost() {
    use std::{hint::black_box, time::Instant};
    for (e, budget_ns) in [(0.8, 250.0), (1.2, 1000.0)] {
        let c = Conic::from_state(
            1e8,
            Tick::ZERO,
            1e4 * DVec3::X,
            (1e4_f64 * (1.0 + e)).sqrt() * DVec3::Y,
        )
        .unwrap();
        let start = Instant::now();
        for i in 0..200000 {
            black_box(c.state_at(black_box(Tick(i))));
        }
        let ns = start.elapsed().as_secs_f64() * 1e9 / 200000.0;
        eprintln!("e={e}, {ns:.1} ns/state");
        assert!(ns <= budget_ns, "{ns} ns > {budget_ns} ns");
    }
}
#[test]
fn nearly_parabolic_long_arcs_from_a_distant_epoch() {
    let mut rng = Rng::new(0xe4, 41);
    for i in 0..8000 {
        let q = det::powf(10.0, rng.range_f64(1.0, 7.0));
        let mu = [
            12251250.0,
            9.81 * 20480.0 * 20480.0,
            147.5 * 70000.0 * 70000.0,
        ][i % 3];
        let e = if i % 2 == 0 {
            rng.range_f64(0.9999, 1.0)
        } else {
            rng.range_f64(1.0, 1.0001)
        };
        let a = q / (1.0 - e);
        let n = (mu / a.abs()).sqrt() / a.abs();
        // On a bound arc sample epoch and destination over +/- ten periods.
        // On an open arc start near the SOI and allow three crossing times.
        let (start, dt) = if a > 0.0 {
            (
                rng.range_f64(0.1, 0.9) * TAU / n,
                rng.range_f64(-10.0, 10.0) * TAU / n,
            )
        } else {
            let soi = det::max(1.05e6, 2.0 * q);
            let half = ((soi - q) / (2.0 * (-a) * e)).sqrt();
            let h = 2.0 * det::ln_1p(half + half * half / (1.0 + (1.0 + half * half).sqrt()));
            let travel = ((e - 1.0) * h + e * anomaly_remainder(h, true)) / n;
            (travel, rng.range_f64(-3.0, 3.0) * travel)
        };
        let initial = reference(mu, q, Some(a), start);
        let orbit = Conic::from_state(mu, Tick::ZERO, initial.position, initial.velocity).unwrap();
        let state = orbit.state_after(dt);
        let r = state.position.length();
        let v = state.velocity.length();
        let angular = state.position.cross(state.velocity);
        let energy = 0.5 * v * v - mu / r;
        assert!(
            angular.distance(orbit.angular_momentum()) <= 1e-12 * orbit.angular_momentum().length(),
            "h {i}"
        );
        assert!(
            (energy - orbit.specific_energy()).abs() <= 1e-12 * det::max(energy.abs(), mu / r),
            "energy {i}"
        );
        let back = Conic::from_state(mu, Tick::ZERO, state.position, state.velocity)
            .unwrap()
            .state_after(-dt);
        assert!(
            back.position.distance(initial.position) <= 1e-9 * initial.position.length(),
            "p {i} {e} {dt}"
        );
        assert!(
            back.velocity.distance(initial.velocity) <= 1e-9 * initial.velocity.length(),
            "v {i} {e} {dt}"
        );
        let delta = 1e-5 * det::min(r / v, r / (mu / r).sqrt());
        let fd = (orbit.state_after(dt + delta).position - orbit.state_after(dt - delta).position)
            / ((dt + delta) - (dt - delta));
        assert!(
            fd.distance(state.velocity) <= 1e-6 * v,
            "diff {i} e={e} t={dt} r={r} v={v} delta={delta} err={}",
            fd.distance(state.velocity) / v
        );
    }
}
