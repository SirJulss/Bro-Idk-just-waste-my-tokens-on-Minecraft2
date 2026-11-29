//! Integration tests of the `cp-worldgen` generators against the `BaseSource` contract
//! (contract §5.1, §6): pinned output, classifications that never lie, LOD consistency with
//! the normative downsample rule, pull-based features, the look of the ground and a release
//! timing benchmark; and the same for the cube sources of E3 (STREAMING.md §4.9), with seams
//! across edges and corners.

mod classify;
mod common;
mod cube_classify;
mod cube_features;
mod cube_golden;
mod cube_lod;
mod cube_seams;
mod cube_timing;
mod features;
mod golden;
mod lod;
mod terrain;
mod timing;
