# Frozen content pack of E4

A copy of `content/base` from 2026-12-20, taken before E6 changed colours and terrain (`docs/GELAENDE.md` §8).

**Never edit, add or remove a file here.** The reference images, recorded voxels and hash pins of E2 to E4 were made with
exactly these bytes. A test in `crates/cp-content/tests/frozen_pack.rs` pins them. New content goes into `content/base`.

Who reads it:

- the scenes of E2 and E3: `cpe run`, `shot`, `bench`, `probe` and `record`, with their reference images (U11, I14)
- `cpe universe run`, `shot`, `bench` and `probe` without `--e5`, so E4's cameras 0 to 48 (`docs/LICHT.md` G6 (b))
- the tests of recorded `cube_hills` voxels and silhouettes, and the old hash pins

`Pack` in `crates/cp-app/src/content_check.rs` makes the choice; `--pack-set live|frozen` overrides it for
`cpe universe run`, `shot`, `bench` and `probe`. The graphics tiers and the cloud table belong to the live renderer: only
commands with `--e5` read them, and always from `content/base`.
