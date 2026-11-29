//! Wall masks (STREAMING.md §5.3, I10): every frame, every held chunk's mask equals a
//! brute-force recomputation from the display set (geometry only, every pair of members).

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::math::DVec3;
use cp_stream::{FadeCmd, FamilyId, StreamMode, WallBits};
use cp_voxel::{BaseSource, NodeClass};

use crate::mock::{CubeSource, GRID, Harness, Setup, WorldSpec, solid_faces, wall_faces};

/// A member of the display set as the test reconstructs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Leaf,
    Parent(FamilyId),
    Child(FamilyId),
}

/// True when the boxes of `c` and `m` share a face area of positive measure across `c`'s face.
fn shares_face(c: LodKey, face: Face, m: LodKey) -> bool {
    let a = c.aabb_voxels();
    let b = m.aabb_voxels();
    let axis = face.axis();
    let touching = if face.is_negative() {
        b.max[axis] == a.min[axis]
    } else {
        b.min[axis] == a.max[axis]
    };
    touching
        && (0..3)
            .filter(|&i| i != axis)
            .all(|i| a.min[i].max(b.min[i]) < a.max[i].min(b.max[i]))
}

/// True when every quadrant of the face of `m` towards `c` (across `face` of `c`) that shares
/// an area with `c`'s face is solid in `solid` (`MeshSummary::solid_faces`): `m` then shows
/// cubes on the whole shared area, and `c` needs no wall towards it (the solid-face refinement
/// of §5.3 (b), `cp_stream::walls`).
fn solid_towards(c: LodKey, face: Face, m: LodKey, solid: u32) -> bool {
    let (a, b) = (c.aabb_voxels(), m.aabb_voxels());
    let back = face.opposite();
    let half = (b.max[back.u_axis()] - b.min[back.u_axis()]) / 2;
    (0..4_usize).all(|q| {
        let overlaps = [(back.u_axis(), q & 1), (back.v_axis(), q >> 1)]
            .iter()
            .all(|&(axis, h)| {
                let lo = b.min[axis] + half * h as i32;
                a.min[axis].max(lo) < a.max[axis].min(lo + half)
            });
        !overlaps || solid & (1 << (4 * cp_mesh::storage_slot(back) + q)) != 0
    })
}

/// Recomputes every held chunk's mask by brute force; returns (chunks checked, bits on).
fn brute_force(h: &Harness, spec: &WorldSpec, source: &CubeSource) -> (u32, u32) {
    let snapshot = &h.grids[0].snapshot;
    // Per member: its role and its solid face quadrants (all of them for an Opaque chunk).
    let mut members: BTreeMap<LodKey, (Role, u32)> = BTreeMap::new();
    let families = h.streamer.fading_families();
    for leaf in h.streamer.cut(GRID) {
        // What the streamer knows of the leaf (nothing before its first build), which is
        // either nothing or the truth of the world.
        let opaque = leaf.class == Some(NodeClass::Opaque);
        let truth = solid_faces(snapshot, spec, leaf.key, opaque);
        assert!(
            leaf.solid_faces == truth || leaf.solid_faces == 0,
            "frame {}: solid faces of {:?}: {:#x}, the world has {truth:#x}",
            h.frame,
            leaf.key,
            leaf.solid_faces
        );
        members.insert(leaf.key, (Role::Leaf, leaf.solid_faces));
    }
    for family in &families {
        let parent = family.members[0];
        let opaque = source.classify(parent) == NodeClass::Opaque;
        let solid = solid_faces(snapshot, spec, parent, opaque);
        members.insert(parent, (Role::Parent(family.id), solid));
        for &child in &family.members[1..] {
            if let Some(entry) = members.get_mut(&child) {
                entry.0 = Role::Child(family.id);
            }
        }
    }
    let mut checked = 0;
    let mut on = 0;
    for item in h.sink.items.values() {
        if item.key.grid != GRID || item.display.fade == FadeCmd::Hidden {
            continue;
        }
        let key = item.key.lod;
        let Some(&(role, _)) = members.get(&key) else {
            panic!("held chunk {key:?} is shown but not in the display set");
        };
        let walls = wall_faces(snapshot, spec, key);
        let mut expected = WallBits::NONE;
        for face in walls.faces() {
            let needed = members.iter().any(|(&m, &(m_role, m_solid))| {
                let same_family = matches!(
                    (role, m_role),
                    (Role::Child(f), Role::Parent(g)) | (Role::Parent(g), Role::Child(f)) if f == g
                );
                m.level != key.level
                    && !same_family
                    && shares_face(key, face, m)
                    && !solid_towards(key, face, m, m_solid)
            });
            if needed {
                expected = expected.with(face);
            }
        }
        assert_eq!(
            item.display.walls, expected,
            "frame {}: mask of {key:?} ({role:?})",
            h.frame
        );
        checked += 1;
        on += expected.0.count_ones();
    }
    (checked, on)
}

#[test]
fn masks_equal_a_brute_force_recomputation_every_frame() {
    let spec = WorldSpec::small();
    let source = CubeSource::new(spec.centre, spec.half, true);
    let mut h = Harness::single(
        StreamMode::Realtime,
        Setup {
            seed: 12,
            job_delay: (0, 4),
            residency: (0, 3),
            validate: true,
        },
    );
    let mut rng = Rng::new(12, 1);
    let mut eye = spec.above(-400.0, 300.0, 30.0);
    let mut velocity = DVec3::new(120.0, -60.0, 0.0);
    let mut checked = 0;
    let mut bits = 0;
    for frame in 0..700 {
        if frame % 120 == 0 {
            velocity = DVec3::new(
                rng.range_f64(-150.0, 150.0),
                rng.range_f64(-150.0, 150.0),
                rng.range_f64(-20.0, 20.0),
            );
        }
        eye += velocity / 60.0;
        let c = spec.centre.as_dvec3();
        for axis in 0..2 {
            if (eye[axis] - c[axis]).abs() > 700.0 {
                velocity[axis] = -velocity[axis];
            }
        }
        if eye.z < c.z + 1005.0 || eye.z > c.z + 1300.0 {
            velocity.z = -velocity.z;
        }
        h.camera(eye, velocity + DVec3::new(0.0, 0.0, -10.0), velocity);
        h.step();
        let (n, on) = brute_force(&h, &spec, &source);
        checked += n;
        bits += on;
    }
    println!("brute force: {checked} chunk masks checked, {bits} wall bits on");
    assert!(checked > 10_000, "{checked}");
    assert!(bits > 100, "the run never needed a wall ({bits})");
}

#[test]
fn walls_close_level_borders_next_to_open_space() {
    // Settled over the +Z face: chunks at a level border whose finer or coarser neighbour is
    // not opaque show walls exactly there; deep chunks show none.
    let spec = WorldSpec::small();
    let source = CubeSource::new(spec.centre, spec.half, true);
    let mut h = Harness::single(StreamMode::Settle, Setup::default());
    h.camera(
        spec.above(150.0, -80.0, 12.0),
        DVec3::new(0.3, 1.0, -0.4),
        DVec3::ZERO,
    );
    h.settle(3000);
    let (checked, on) = brute_force(&h, &spec, &source);
    let held = h.held(GRID);
    let walled = held
        .values()
        .filter(|item| !item.display.walls.is_empty())
        .count();
    println!("settled: {checked} held chunks, {walled} with walls, {on} wall bits");
    assert!(walled > 0 && on > 0);
    // Every set bit faces a member of another level (the brute force asserted equality).
    for (key, item) in &held {
        for face in item.display.walls.faces() {
            let across = LodKey::new(key.level, key.pos + face.normal());
            assert!(
                !held.contains_key(&across) || held[&across].display.fade != FadeCmd::Full,
                "{key:?} has a wall towards its shown same-level neighbour {across:?}"
            );
        }
    }
}
