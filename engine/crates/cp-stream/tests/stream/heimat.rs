//! Gate A17 (STREAMING.md §9): the budget forecast on Heimat. Selection only, classes from the
//! real `CubeHillsSource` (WP-B), at τ = 6 px: for 40 poses of the `flight` route and the five
//! throughput places, the desired drawn leaves stay at or below 4,400 and those in the Primary
//! frustum at or below 1,120.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::sync::Arc;

use cp_core::block::{BlockFlags, LodClass, LodInfo};
use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::hash_str;
use cp_core::ids::{BlockStateId, BodyId, GridId};
use cp_core::math::{DVec3, IAabb};
use cp_stream::{CubeFrame, Forecast, GridDesc, RootSet, StreamConfig, ViewId, forecast};
use cp_voxel::{BaseSource, VoxelTables, VoxelWorld, WorldConfig};
use cp_worldgen::{
    CubeHillsConfig, CubeHillsSource, CubePalettes, CubeShape, ROLE_COUNT, TerrainPalette,
};

use crate::mock::{grid_view, primary_desc};

/// Heimat (`content/base/systems/home.toml`): edge 40,960 m, grid offset 1365, sea level 0.
pub const HEIMAT: CubeShape = CubeShape {
    edge: 40_960,
    grid_offset: 1365,
    sea_level: 0.0,
};
pub const R: f64 = 20_480.0;
pub const O: f64 = 1365.0;

/// States 1..=18 for the 18 palette roles (role order of `PaletteRole::ALL`), air 0.
pub fn palette() -> TerrainPalette {
    let states: [BlockStateId; ROLE_COUNT] = core::array::from_fn(|i| BlockStateId(i as u32 + 1));
    TerrainPalette::from_states(states, 0x5eed)
}

/// Flags: water (role 6) fluid, leaves (roles 8, 10, 12, 14) cutout, logs structural, the
/// ground opaque.
pub fn flags() -> Vec<BlockFlags> {
    let mut flags = vec![BlockFlags::empty(); ROLE_COUNT + 1];
    for role in 0..ROLE_COUNT {
        flags[role + 1] = match role {
            6 => BlockFlags::FLUID,
            8 | 10 | 12 | 14 => BlockFlags::SOLID | BlockFlags::CUTOUT,
            7 | 9 | 11 | 13 => BlockFlags::SOLID | BlockFlags::OPAQUE | BlockFlags::STRUCTURAL,
            _ => BlockFlags::SOLID | BlockFlags::OPAQUE,
        };
    }
    flags
}

pub fn tables(flags: &[BlockFlags]) -> VoxelTables {
    let lod: Vec<LodInfo> = flags
        .iter()
        .enumerate()
        .map(|(i, f)| LodInfo {
            class: if i == 0 {
                LodClass::Empty
            } else if f.contains(BlockFlags::FLUID) {
                LodClass::Fluid
            } else {
                LodClass::Solid
            },
            proxy: BlockStateId(i as u32),
        })
        .collect();
    VoxelTables::new(Arc::from(flags), Arc::from(lod))
}

/// One camera of the forecast.
struct Pose {
    label: String,
    eye: DVec3,
    forward: DVec3,
    velocity: DVec3,
    up: DVec3,
}

/// Downward pitch of the low-pass camera of the sensitivity run (8.5°); the asserted poses
/// look along the flight path, as a route camera does until WP-G defines its pitch.
const LOW_PASS_PITCH: f64 = -0.15;

/// The lattice point `height` m above the level-0 ground of the +Z face at body `(a, b)`, at
/// least 30 m above every landmark top within 60 m.
pub fn above_z(source: &CubeHillsSource, a: f64, b: f64, height: f64) -> DVec3 {
    let ground = source.surface_height(Face::PosZ, a, b);
    let mut z = R + ground + height;
    for landmark in source.landmarks() {
        let bounds: IAabb = landmark.bounds;
        let near = (0..2).all(|axis| {
            let p = [a, b][axis] + O;
            f64::from(bounds.min[axis]) - 60.0 <= p && p <= f64::from(bounds.max[axis]) + 60.0
        });
        if near {
            z = det::max(z, f64::from(bounds.max.z) - O + 30.0);
        }
    }
    DVec3::new(a + O, b + O, z + O)
}

fn poses(source: &CubeHillsSource, low_pass_pitch: f64) -> Vec<Pose> {
    let (face, sa, sb) = source.start_point();
    assert_eq!(face, Face::PosZ);
    let mut out = Vec::new();
    let mut push = |label: String, eye: DVec3, forward: DVec3, velocity: DVec3, up: DVec3| {
        out.push(Pose {
            label,
            eye,
            forward,
            velocity,
            up,
        });
    };
    // Standing at S, eye 1.7 m, four directions.
    for (i, f) in [DVec3::X, DVec3::Y, -DVec3::X, -DVec3::Y]
        .into_iter()
        .enumerate()
    {
        push(
            format!("stand {i}"),
            above_z(source, sa, sb, 1.7),
            f + DVec3::new(0.0, 0.0, -0.05),
            DVec3::ZERO,
            DVec3::Z,
        );
    }
    // The low pass at 50 m and 321 m/s along +u to the +Z/+X edge.
    for k in 0..12 {
        let a = sa + (R - 300.0 - sa) * f64::from(k) / 11.0;
        push(
            format!("low pass {:.1} km", (a - sa) / 1000.0),
            above_z(source, a, sb, 50.0),
            DVec3::new(1.0, 0.0, low_pass_pitch),
            DVec3::new(321.0, 0.0, 0.0),
            DVec3::Z,
        );
    }
    // Crossing the edge at 300 m.
    let edge = [
        (
            DVec3::new(R - 200.0, sb, R + 300.0),
            DVec3::new(1.0, 0.0, -0.2),
        ),
        (
            DVec3::new(R + 212.0, sb, R + 212.0),
            DVec3::new(1.0, 0.0, -1.0),
        ),
        (
            DVec3::new(R + 300.0, sb, R - 200.0),
            DVec3::new(0.2, 0.0, -1.0),
        ),
        (
            DVec3::new(R + 300.0, sb, R - 1500.0),
            DVec3::new(0.0, 0.0, -1.0),
        ),
    ];
    for (i, (q, f)) in edge.into_iter().enumerate() {
        let up = (q - DVec3::new(R, sb, R)).normalize();
        push(
            format!("edge {i}"),
            q + DVec3::splat(O),
            f,
            f.normalize() * 300.0,
            up,
        );
    }
    // The climb over the +X face to r = 40 km.
    for altitude in [1000.0, 2000.0, 4000.0, 8000.0, 15_000.0, 19_500.0] {
        let q = DVec3::new(R + altitude, sb, R - 2000.0);
        push(
            format!("climb {:.0} km", altitude / 1000.0),
            q + DVec3::splat(O),
            DVec3::new(0.3, 0.0, 1.0),
            DVec3::new(321.0, 0.0, 0.0),
            DVec3::X,
        );
    }
    // The orbit at r = 40 km, 25° below the horizon (towards the planet).
    for k in 0..8 {
        let theta = f64::from(k) * core::f64::consts::PI / 8.0;
        let (s, c) = det::sin_cos(theta);
        let radial = DVec3::new(c, 0.15, s).normalize();
        let tangent = DVec3::new(-s, 0.0, c).normalize();
        let (down_s, down_c) = det::sin_cos(25.0_f64.to_radians());
        let forward = tangent * down_c - radial * down_s;
        push(
            format!("orbit {k}"),
            radial * 40_000.0 + DVec3::splat(O),
            forward,
            tangent * 321.0,
            radial,
        );
    }
    // The descent to a point 2 km from S.
    for height in [15_000.0, 8000.0, 4000.0, 2000.0, 1000.0, 300.0] {
        let speed = det::min(321.0, 10.0 * (1.0 + height / 10.0));
        push(
            format!("descent {height:.0} m"),
            above_z(source, sa + 2000.0, sb, height),
            DVec3::new(0.3, 0.2, -1.0),
            DVec3::new(0.0, 0.0, -speed),
            DVec3::Z,
        );
    }
    out
}

fn throughput_places(source: &CubeHillsSource) -> Vec<Pose> {
    let (_, sa, sb) = source.start_point();
    [1.7, 300.0, 3000.0, 12_000.0, 40_000.0]
        .into_iter()
        .map(|height| Pose {
            label: format!("throughput {height} m"),
            eye: above_z(source, sa, sb, height),
            forward: DVec3::new(1.0, 0.0, -0.3),
            velocity: DVec3::ZERO,
            up: DVec3::Z,
        })
        .collect()
}

#[test]
fn heimat_forecast_fits_the_caps() {
    let flags = flags();
    let config = CubeHillsConfig {
        landmarks: true,
        ..CubeHillsConfig::default()
    };
    let source = Arc::new(
        CubeHillsSource::new(
            14159,
            HEIMAT,
            config,
            CubePalettes::uniform(palette()),
            &flags,
        )
        .expect("Heimat's cube hills are valid"),
    );
    let world = VoxelWorld::new(
        Arc::clone(&source) as Arc<dyn BaseSource>,
        tables(&flags),
        WorldConfig::for_root_level(10),
    );
    let snapshot = world.snapshot();
    let desc = GridDesc {
        grid: GridId::Body(BodyId(0)),
        roots: RootSet::body(10),
        cache_salt: Some(hash_str("cubeplanet:heimat")),
        cube: Some(CubeFrame {
            centre: DVec3::splat(O),
            half_edge: R,
        }),
    };
    let stream = StreamConfig::default();
    assert_eq!(stream.tau_px, 6.0);
    let views = [primary_desc()];
    let mut worst = Forecast::default();
    let mut failures = Vec::new();
    let mut by_k1 = Vec::new();
    let mut all = poses(&source, 0.0);
    assert_eq!(all.len(), 40);
    all.extend(throughput_places(&source));
    for pose in &all {
        let view = grid_view(ViewId(0), pose.eye, pose.forward, pose.velocity, pose.up);
        let f = forecast(
            &stream,
            &desc,
            &snapshot,
            &views,
            &[view],
            &|key| source.classify(key),
            &|key| source.subtree_empty(key),
        );
        println!(
            "{:<22} drawn {:>5} (in frustum {:>4}, walls only {:>4}), leaves {:>5}, nodes {:>5}, finest level {}",
            pose.label,
            f.drawn,
            f.in_frustum,
            f.dormant,
            f.leaves,
            f.nodes,
            f.by_level.iter().position(|&n| n > 0).unwrap_or(99)
        );
        // The lead's decision K1 (STREAMING.md §14): drawn leaves at most 4,400 and in-frustum
        // at most 1,120 at every pose, or at most 1,400 at a pose whose route section keeps the
        // in-frustum count at most 1,120 in every frame of the real-time bench (gate A2, which
        // `cpe bench --acceptance` checks on `lowpass`). Such poses are reported here.
        if f.drawn > 4400 || f.in_frustum > 1400 {
            failures.push(format!(
                "{}: {} drawn, {} in frustum",
                pose.label, f.drawn, f.in_frustum
            ));
        } else if f.in_frustum > 1120 {
            by_k1.push(format!(
                "{}: {} in frustum (needs the real-time bench of its route at most 1,120)",
                pose.label, f.in_frustum
            ));
        }
        if f.drawn > worst.drawn {
            worst.drawn = f.drawn;
        }
        if f.in_frustum > worst.in_frustum {
            worst.in_frustum = f.in_frustum;
        }
    }
    println!(
        "A17 forecast over {} poses: at most {} drawn leaves (cap 4,400), {} in frustum (cap 1,120;          1,400 by K1)",
        all.len(),
        worst.drawn,
        worst.in_frustum
    );
    println!("A17 poses that pass by K1 only: {by_k1:#?}");
    // K1 covers poses of the low pass alone (the route whose bench stays within 1,120).
    assert!(
        by_k1.iter().all(|pose| pose.starts_with("low pass")),
        "A17: poses outside the low pass exceed 1,120 in the frustum: {by_k1:#?}"
    );
    // Sensitivity (reported, not asserted): the low pass with the camera pitched 8.5° down.
    for pose in poses(&source, LOW_PASS_PITCH)
        .iter()
        .filter(|p| p.label.starts_with("low pass"))
    {
        let view = grid_view(ViewId(0), pose.eye, pose.forward, pose.velocity, pose.up);
        let f = forecast(
            &stream,
            &desc,
            &snapshot,
            &views,
            &[view],
            &|key| source.classify(key),
            &|key| source.subtree_empty(key),
        );
        println!(
            "sensitivity, pitch 8.5° down: {:<18} drawn {:>5}, in frustum {:>4}{}",
            pose.label,
            f.drawn,
            f.in_frustum,
            if f.in_frustum > 1120 { "  > 1,120" } else { "" }
        );
    }
    assert!(
        failures.is_empty(),
        "A17 exceeded at {} of {} poses: {failures:#?}",
        failures.len(),
        all.len()
    );
}
