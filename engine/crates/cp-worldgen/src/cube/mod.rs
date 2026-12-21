//! Generators of cube bodies (STREAMING.md §4): `cubeplanet:cube_hills`, the 41 km test body of
//! E3, and the analytic `cubeplanet:cube_flat`.
//!
//! Unlike the plane generators of E1/E2 (an infinite `+Y` plane), a cube source fills a bounded
//! body: six faces around the cube centre, each the chart of its owner cone (see [`shape`]).
//! Both sources declare their shape to the planner ([`cp_voxel::BaseSource::shape`]).
//!
//! | module | contents |
//! |---|---|
//! | [`shape`] | [`CubeShape`] and the cube frame: owner faces, charts, clamped columns |
//! | [`noise3`] | band-limited 3D noise (the per-level octave rule of the plane generators) |
//! | [`field`] | [`CubeHillsConfig`] and the height field with its land bridge |
//! | [`bounds`] | analytic per-level bounds and the conservative footprint interval |
//! | [`surface`] | surface kinds, layers, water and far canopy as row thresholds |
//! | [`trees`] | the per-face tree placer and the far canopy |
//! | [`landmarks`] | Heimat's towers, fins and plaza |
//! | [`source`] | [`CubeHillsSource`] and [`CubePalettes`] |
//! | [`flat`] | [`CubeFlatSource`] |
//! | [`tint`] | ground-map channels |

pub(crate) mod bounds;
pub(crate) mod craters;
#[cfg(test)]
mod far_bound;
pub(crate) mod field;
pub(crate) mod flat;
pub(crate) mod landmarks;
pub(crate) mod noise3;
pub(crate) mod shape;
pub(crate) mod source;
pub(crate) mod surface;
pub(crate) mod tint;
pub(crate) mod trees;

pub use field::{CubeChannel, CubeHillsConfig, CubeMask};
pub use flat::CubeFlatSource;
pub use landmarks::{Landmark, LandmarkKind};
pub use shape::CubeShape;
pub use source::{CubeHillsSource, CubePalettes, FarMirror};
