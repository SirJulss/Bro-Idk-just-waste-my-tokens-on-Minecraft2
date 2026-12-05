//! Transitions (STREAMING.md §6.3, §7.6): readiness under random residency delays, the exact
//! threshold partition of every ramp, continuous reversals, the ramp formula, and `validate()`
//! over 10,000 frames of random flight with random job delays.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::hash::Rng;
use cp_core::math::{DVec3, IVec3};
use cp_stream::{FADE_LEVELS, FadeCmd, FadeRamp, FadeRole, FamilyId, StreamMode, ramp_level};

use crate::mock::{GRID, Harness, Setup, WorldSpec, lock};

/// The fade the sink shows for `key`, if held.
fn fade_of(h: &Harness, key: LodKey) -> Option<(FadeCmd, bool, u32)> {
    h.sink
        .items
        .values()
        .find(|item| item.key.lod == key && item.key.grid == GRID)
        .map(|item| {
            (
                item.display.fade,
                item.resident_at <= h.sink.flushes,
                item.mesh.regular,
            )
        })
}

/// A ramp as members show it: direction, start level, start ms, duration ms.
type RampParams = (FadeRamp, u8, u32, u16);

/// Checks every fading family as the sink shows it: members carry the same ramp with opposite
/// roles, every threshold belongs to exactly one side, drawing members are resident. Returns
/// `(family id, parent key, ramp)` per family.
fn check_families(h: &Harness) -> Vec<(FamilyId, LodKey, RampParams)> {
    let clock = Harness::clock(h.frame);
    let mut out = Vec::new();
    for family in h.streamer.fading_families() {
        let parent = family.members[0];
        let mut ramp: Option<RampParams> = None;
        let mut parent_keeps = [false; 16];
        let mut child_keeps = [false; 16];
        let mut any_child = false;
        let mut parent_shown = false;
        for (i, &key) in family.members.iter().enumerate() {
            let Some((fade, resident, regular)) = fade_of(h, key) else {
                continue;
            };
            let FadeCmd::Ramp {
                role,
                ramp: direction,
                start_level,
                start_ms,
                duration_ms,
            } = fade
            else {
                // A walls-only member may be held hidden while its mask is empty.
                assert_eq!(
                    fade,
                    FadeCmd::Hidden,
                    "family {parent:?} member {key:?}: {fade:?}"
                );
                assert_eq!(regular, 0, "a drawing member of {parent:?} is hidden");
                continue;
            };
            assert_eq!(role == FadeRole::Parent, i == 0, "roles of {parent:?}");
            let params = (direction, start_level, start_ms, duration_ms);
            match ramp {
                None => ramp = Some(params),
                Some(known) => assert_eq!(known, params, "members of {parent:?} differ"),
            }
            if regular > 0 {
                assert!(
                    resident,
                    "member {key:?} of {parent:?} draws but is not resident"
                );
            }
            for b in 0..16_u8 {
                if i == 0 {
                    parent_keeps[usize::from(b)] = fade.keeps(b, clock);
                    parent_shown = true;
                } else {
                    any_child = true;
                    child_keeps[usize::from(b)] |= fade.keeps(b, clock);
                }
            }
        }
        if parent_shown && any_child {
            for b in 0..16 {
                assert_ne!(
                    parent_keeps[b], child_keeps[b],
                    "family {parent:?}: threshold {b} at clock {clock}"
                );
            }
        }
        if let Some(params) = ramp {
            out.push((family.id, parent, params));
        }
    }
    out
}

/// A camera path over the small world: mostly low flight, with turns and speed changes.
struct Flight {
    rng: Rng,
    eye: DVec3,
    velocity: DVec3,
    spec: WorldSpec,
}

impl Flight {
    fn new(spec: WorldSpec, seed: u64) -> Self {
        Self {
            rng: Rng::new(seed, 5),
            eye: spec.above(0.0, 0.0, 60.0),
            velocity: DVec3::new(80.0, 10.0, 0.0),
            spec,
        }
    }

    fn next(&mut self) -> (DVec3, DVec3) {
        if self.rng.range_u32(0, 90) == 0 {
            let speed = self.rng.range_f64(0.0, 260.0);
            let dir = DVec3::new(
                self.rng.range_f64(-1.0, 1.0),
                self.rng.range_f64(-1.0, 1.0),
                self.rng.range_f64(-0.3, 0.3),
            );
            self.velocity = if dir.length() > 1e-3 {
                dir.normalize() * speed
            } else {
                DVec3::ZERO
            };
        }
        self.eye += self.velocity / 60.0;
        // Stay over the +Z face, 5 to 600 m above it.
        let c = self.spec.centre.as_dvec3();
        let r = f64::from(self.spec.half);
        for axis in 0..2 {
            if (self.eye[axis] - c[axis]).abs() > 0.8 * r {
                self.velocity[axis] = -self.velocity[axis];
            }
        }
        let height = self.eye.z - c.z - r;
        if !(5.0..=600.0).contains(&height) {
            self.velocity.z = -self.velocity.z;
            self.eye.z = c.z + r + det::clamp(height, 5.0, 600.0);
        }
        let forward = if self.velocity.length() > 1.0 {
            self.velocity
        } else {
            DVec3::new(1.0, 0.0, -0.2)
        };
        (self.eye, forward)
    }
}

#[test]
fn parent_stays_until_children_and_walls_are_resident() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        StreamMode::Realtime,
        Setup {
            seed: 3,
            job_delay: (0, 5),
            residency: (0, 6),
            validate: true,
        },
    );
    let mut flight = Flight::new(spec, 3);
    let mut families = 0;
    let mut transitions = 0;
    for _ in 0..1500 {
        let (eye, forward) = flight.next();
        h.camera(eye, forward, flight.velocity);
        let report = h.step_checked();
        transitions += report.new_transitions;
        families += check_families(&h).len();
    }
    println!("{transitions} transitions, {families} family-frames checked");
    assert!(transitions > 50, "{transitions} transitions");
}

#[test]
fn ramps_partition_every_threshold_and_reverse_continuously() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        StreamMode::Realtime,
        Setup {
            seed: 4,
            job_delay: (0, 1),
            residency: (0, 1),
            validate: true,
        },
    );
    // Back and forth at high speed: the look-ahead point jumps at every turn, so ramps reverse.
    let base = spec.above(-300.0, 0.0, 40.0);
    let mut last: BTreeMap<FamilyId, RampParams> = BTreeMap::new();
    let mut reversals = 0;
    let mut frames_with_families = 0;
    for i in 0..2400_u32 {
        let phase = (i / 50) % 2;
        let speed = 240.0;
        let t = f64::from(i % 50) / 60.0;
        let x = if phase == 0 {
            t * speed
        } else {
            (50.0 / 60.0 - t) * speed
        };
        let velocity = DVec3::new(if phase == 0 { speed } else { -speed }, 0.0, 0.0);
        h.camera(
            base + DVec3::new(x, 0.0, 0.0),
            DVec3::new(1.0, 0.0, -0.3),
            velocity,
        );
        h.step_checked();
        let clock = Harness::clock(h.frame);
        let now = check_families(&h);
        if !now.is_empty() {
            frames_with_families += 1;
        }
        for (id, parent, params) in now {
            let (direction, s0, start, duration) = params;
            if let Some(&(old_direction, old_s0, old_start, old_duration)) = last.get(&id)
                && old_direction != direction
            {
                reversals += 1;
                // The reversal starts at the clock of this frame from the old ramp's level, with
                // the same duration.
                assert_eq!(start, clock, "reversal of {parent:?} not at this frame");
                assert_eq!(
                    duration, old_duration,
                    "reversal of {parent:?} changes speed"
                );
                let continued = ramp_level(old_direction, old_s0, old_start, old_duration, start);
                assert_eq!(s0, continued, "reversal of {parent:?} jumps");
            }
            last.insert(id, params);
        }
    }
    println!("{reversals} reversals, {frames_with_families} frames with fading families");
    assert!(reversals > 0, "the path reversed no ramp");
}

#[test]
fn ramp_formula_matches_a_reference() {
    let reference = |ramp: FadeRamp, s0: u8, start: u32, duration: u16, clock: u32| -> u8 {
        let mut elapsed = u64::from(clock.wrapping_sub(start));
        if elapsed >= 1 << 31 {
            elapsed = 0;
        }
        let steps = if duration == 0 {
            16
        } else {
            let d = u64::from(duration);
            (16 * elapsed.min(d) / d).min(16)
        } as i64;
        let level = match ramp {
            FadeRamp::Up => i64::from(s0) + steps,
            FadeRamp::Down => i64::from(s0) - steps,
        };
        level.clamp(0, 16) as u8
    };
    let mut cases = 0;
    for ramp in [FadeRamp::Up, FadeRamp::Down] {
        for s0 in 0..=FADE_LEVELS {
            for duration in [0_u16, 1, 15, 16, 66, 250, 1000, u16::MAX] {
                for start in [0_u32, 1234, u32::MAX - 100] {
                    for elapsed in (0..1300).chain([65_535, 70_000, 1 << 31, u32::MAX]) {
                        let clock = start.wrapping_add(elapsed);
                        assert_eq!(
                            ramp_level(ramp, s0, start, duration, clock),
                            reference(ramp, s0, start, duration, clock),
                            "{ramp:?} s0 {s0} d {duration} start {start} elapsed {elapsed}"
                        );
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(cases > 500_000);
}

#[test]
fn validate_holds_over_10000_frames_of_random_flight() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        StreamMode::Realtime,
        Setup {
            seed: 8,
            job_delay: (0, 8),
            residency: (0, 4),
            validate: true,
        },
    );
    let mut flight = Flight::new(spec, 8);
    let mut rng = Rng::new(8, 9);
    let mut transitions = 0;
    let mut cuts = 0;
    for _ in 0..10_000 {
        let (eye, forward) = flight.next();
        h.camera(eye, forward, flight.velocity);
        // Now and then a TAA cut (instant switches).
        h.taa_cut = rng.range_u32(0, 200) == 0;
        cuts += u32::from(h.taa_cut);
        let report = h.step_checked();
        transitions += report.new_transitions;
    }
    let stats = h.streamer.stats();
    println!(
        "10,000 frames: {transitions} transitions ({} fast, {} instant), {cuts} TAA cuts",
        stats.fast_fades, stats.instant_switches
    );
    assert_eq!(stats.removed_while_drawn, 0);
    assert!(transitions > 300, "{transitions} transitions");
}

impl Harness {
    /// One frame plus the independent family checks of this file.
    fn step_checked(&mut self) -> cp_stream::FrameReport {
        let report = self.step();
        check_families(self);
        report
    }
}

#[test]
fn merge_waits_for_a_walls_only_child_to_be_resident() {
    let spec = WorldSpec::small();
    let mut h = Harness::single(
        StreamMode::Realtime,
        Setup {
            job_delay: (0, 12),
            residency: (0, 8),
            ..Setup::default()
        },
    );
    lock(&h.ctl).frame_results = Some((0, 4));
    // On the pump test's flight this solid leaf below the +Z surface meets a coarser
    // neighbour. Its wall upload overlaps the preparation of its parent's merge.
    let child = LodKey::new(0, IVec3::new(-23, -20, 30));
    let parent = child.parent().expect("a level-1 parent");
    let mut waited = false;
    for i in 0..600 {
        let s = f64::from(i) / 600.0;
        h.camera(
            spec.above(-800.0 + 1600.0 * s, -300.0 + 600.0 * s, 25.0),
            DVec3::new(1.0, 0.4, -0.3),
            DVec3::new(160.0, 60.0, 0.0),
        );
        // update() sees the uploads completed by the preceding flush.
        let flushes = h.sink.flushes;
        h.step();
        let Some(wall) = h.sink.items.values().find(|item| item.key.lod == child) else {
            continue;
        };
        if wall.display.walls.is_empty() {
            continue;
        }
        assert_eq!(wall.mesh.regular, 0);
        if matches!(
            wall.display.fade,
            FadeCmd::Ramp {
                role: FadeRole::Child,
                ramp: FadeRamp::Down,
                ..
            }
        ) {
            assert!(
                wall.resident_at <= flushes,
                "merge started before the wall upload completed"
            );
            assert!(waited, "the parent was ready while its child was uploading");
            return;
        }
        if wall.resident_at > flushes {
            waited |= h.sink.items.values().any(|item| {
                item.key.lod == parent
                    && item.display.fade == FadeCmd::Hidden
                    && item.resident_at <= flushes
            });
        }
    }
    panic!("the merge did not start after the wall became resident");
}
