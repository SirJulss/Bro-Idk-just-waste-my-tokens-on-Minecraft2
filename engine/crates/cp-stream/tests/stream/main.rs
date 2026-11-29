//! Integration tests of `cp-stream` (STREAMING.md §10.1): WP-D's selection, transitions, walls,
//! occlusion, budgets, views, edits, determinism and the Heimat forecast, driven through the
//! internal seam by a mock producer and a recording sink; and WP-E's production tests.

mod mock;

mod budgets;
mod determinism;
mod edits;
mod heimat;
mod heimat_route;
mod occlusion;
mod select;
mod transitions;
mod views;
mod walls;

// WP-E (STREAMING.md §10.1).
mod disk_cache;
mod produce;
mod pump;
mod sim;
