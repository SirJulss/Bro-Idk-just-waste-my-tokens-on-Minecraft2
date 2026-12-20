# Cubeplanet

Fly from a valley of one-metre blocks to orbit, track a moon through the telescope, then zoom out to the galaxy. Cubeplanet is a voxel factory game in development. Its Rust and wgpu engine renders eight cube-shaped worlds on analytic orbits. Factory building and survival are still on the roadmap.

![The blue and green cube planet Heimat, standing on one corner, above the grey craters of its moon Kiesel](docs/img/readme/heimat-over-kiesel.jpg)

*Heimat rises over the craters of its moon Kiesel. In-engine capture of the E5 preview, 1920 × 1080, 20 December 2026.*

## Fly the E5 preview

On Windows 11 with Rust 1.99 or newer and a Vulkan GPU, open PowerShell at the repository root and run

```powershell
cd engine
cargo run --release --locked -p cp-app -- universe run --e5
```

Click inside the window to look around. Fly with **WASD**, rise with **Space** and descend with **C**. Press **M** for the map, **T** for the telescope or **F10** for graphics settings. The first launch can take a minute while the driver prepares shaders.

The preview uses English labels, including **Home** and its moon **Pebble**. It keeps its own graphics profile and mesh cache. Omit `--e5` to run the E4 comparison mode. See [all controls](#controls) and the [current test results](#status).

## Contents

- [Fly the E5 preview](#fly-the-e5-preview)
- [The game](#the-game)
- [Status](#status)
- [Design principles](#design-principles)
- [Architecture](#architecture)
- [Voxel core and meshing](#voxel-core-and-meshing)
- [Renderer](#renderer)
- [Streaming and level of detail](#streaming-and-level-of-detail)
- [World generation](#world-generation)
- [Content packs and procedural textures](#content-packs-and-procedural-textures)
- [The universe (E4, in progress)](#the-universe-e4-in-progress)
- [E5 lighting preview](#e5-lighting-preview)
- [Determinism](#determinism)
- [Testing and measurement](#testing-and-measurement)
- [Roadmap](#roadmap)
- [Building and running](#building-and-running)
- [Controls](#controls)
- [Repository layout](#repository-layout)
- [Assets](#assets)

## The game

In the planned game, the player starts on Heimat, a cube planet with a 40.96 km edge whose six faces have six different climates, and works up from the Stone Age to interstellar automation. Each further body of the home system has its own theme, its own hazard and its own key resources. Hazards kill the player but never destroy what was built. The full design is in [`docs/SPIELPLAN.md`](docs/SPIELPLAN.md) (German).

The home system is deliberately compact. The moon Kiesel orbits 120 km from Heimat, and the planets lie 3,000 to 19,500 km from the sun. Neighbouring worlds therefore hang in the sky as discs instead of dots: Kiesel spans 2.6° and the sun 0.98°. A ship at a constant 1 g would reach Kiesel in under four minutes.

## Status

| Milestone | Scope | State |
|---|---|---|
| E0 | Foundation: core maths, job system, procedural textures, content packs, GPU capability report | Accepted with follow-ups, all closed in E1/E2 |
| E1 | Voxel core: chunks, sparse edits, LOD pyramid, snapshots, greedy mesher | Accepted 28 Nov 2026 |
| E2 | Renderer core: GPU-driven voxel pipeline, G-buffer, interim lighting, TAA, debug views, timings | Accepted 28 Nov 2026 (the interim lighting pass exceeds the E5 budget) |
| E3 | Streaming and LOD on a 41 km cube planet | Accepted 29 Nov 2026 with open points; 15 of 20 gates green |
| E4 | Universe, orbits, gravity, sky, eclipses, map and telescope | [22 of 26 gates passed](#e4-gates), evaluated on 20 Dec 2026. A guarded performance night and the final acceptance remain open. |
| E5 | Lighting, atmosphere and graphics settings | [Opt-in preview](#e5-lighting-preview) as of 20 Dec 2026. The look is well advanced; the lighting is still far over its time budget. |
| E6 | Terrain 2.0 | Planned |
| E7 | Clouds, water, volumetrics | Planned |
| E8 | Simulation core, player character, saves | Planned |
| E9 | Weather and effects | Planned |
| E10 | Sound and music | Planned |

The E3 count of 15 of 20 comes from acceptance decision K6 in [`engine/docs/STREAMING.md`](engine/docs/STREAMING.md). The checked-in `engine/docs/bench/e3/acceptance.json` records 13 gates as passed, 6 as not run and 1 as failed.

The reference system runs Windows 11 on a Ryzen 5 9600X with 32 GB RAM and a GeForce GTX 1080. The baseline uses Vulkan at 1920 × 1080 in a release build. [Benchmark reports](engine/docs/bench) cover several milestones. The older tables below describe their respective builds.

## Design principles

The architecture specification is [`engine/docs/ARCHITEKTUR.md`](engine/docs/ARCHITEKTUR.md). Its principles explain most of the decisions below:

- **Everything has levels of detail.** No cost may grow with the total size of the world.
- **Bodies, blocks and materials are data.** Adding a moon or a block is a TOML change, not a code change.
- **The simulation is headless and deterministic; the client is only a view.** Single-player is designed as a local server with an in-process client, which allows co-op later.
- **Rendering is GPU-driven.** The frame thread never waits for generation, meshing or disk.
- **Everything is measurable from the first day.** Every milestone ends with numbered gates that are measured, not judged by eye alone.
- **One voxel path for all cube-shaped cells.** Terrain, buildings and moving constructs share storage, mesh format and draw path; non-cube blocks such as machines will use an instanced model path.

The performance target is 60 fps on a GTX 1080 at 1080p. The baseline requires neither mesh shaders nor hardware ray tracing. Vulkan is the default backend and the reference for performance targets and golden images. DirectX 12 with the FXC shader compiler is an E4 fallback. E5 still needs verification on DirectX 12.

The engine uses no engine framework, ECS or UI crate. It uses `wgpu` 30.0.1 and `winit` 0.30 directly. External dependencies are a small pinned set (19 crates), so the engine brings its own job system, noise functions and bitmap-font overlay.

## Architecture

The engine is a Rust 2024 Cargo workspace with 13 crates. The `cp-app` crate builds the `cpe` executable.

```mermaid
graph TD
    stream[cp-stream]
    worldgen[cp-worldgen]
    save[cp-save]
    sim["cp-sim (stub)"]
    voxel[cp-voxel]
    mesh[cp-mesh]
    render[cp-render]
    universe[cp-universe]
    content[cp-content]
    proctex[cp-proctex]
    jobs[cp-jobs]
    core[cp-core]

    stream --> voxel
    stream --> mesh
    stream --> save
    stream --> jobs
    worldgen --> voxel
    worldgen --> jobs
    save --> voxel
    sim --> universe
    sim --> voxel
    voxel --> core
    mesh --> core
    render --> core
    universe --> core
    content --> core
    proctex --> core
```

*Crate dependencies. `cp-app` depends on every other crate and is not drawn; edges to `cp-core` from the upper crates are omitted.*

| Crate | Role | Since |
|---|---|---|
| `cp-core` | Maths, typed ids and keys, coordinates, the 24 orientations, fixed ticks, hashing and RNG, deterministic maths, noise, reference frames, the 8-byte packed quad | E0 |
| `cp-jobs` | Priority job system | E0 |
| `cp-proctex` | Procedural textures | E0 |
| `cp-content` | Data registry loaded from TOML packs | E0 |
| `cp-voxel` | Chunks, sparse edits, LOD pyramid, snapshots, raycasts | E1 |
| `cp-mesh` | Binary greedy mesher | E1 |
| `cp-worldgen` | Terrain generators | E1, E3 |
| `cp-render` | Renderer, frame graph, shaders, GPU capability report | E0, E2 onwards |
| `cp-stream` | LOD selection and streaming | E3 |
| `cp-save` | Pack store of the disk mesh cache; the save format follows in E8 | E3 (partial) |
| `cp-universe` | Bodies, orbits, gravity, photometry, eclipses, star catalogue | E4 (in progress) |
| `cp-sim` | Simulation core | Stub, planned for E8 |
| `cp-app` | The `cpe` binary: `caps`, `proctex-sheet`, `content-check`, `run`, `shot`, `bench`, `probe`, `record`, `universe` | E0 onwards |

`cp-physics` and `cp-net` are specified ([`engine/docs/PHYSIK.md`](engine/docs/PHYSIK.md)) but not in the workspace yet.

Three dependency rules keep the layers apart. `cp-core` and `cp-jobs` depend on no other engine crate. `cp-render` knows only `cp-core` wire types; `cp-app` connects content, textures and renderer. `cp-voxel`, `cp-mesh` and `cp-worldgen` take plain tables rather than the content registry, so the mesher knows nothing about block definitions or orientation.

The workspace denies unsafe code by default and forbids it in `cp-save`. The optional `ray-query` build has one scoped exception in [GPU initialization](engine/crates/cp-render/src/gpu/context.rs) to enable experimental wgpu features. The default build leaves this feature off. Clippy warnings are errors and `unwrap` is restricted to tests.

**Job system.** `cp-jobs` is a single mutex-protected priority queue for jobs of 100 µs and more, with four priority classes, a cancel token per job and no pre-emption. To keep capacity for the frame thread it runs (logical cores − 3) workers with at most (physical cores − 1) streaming or background jobs at once: 9 workers and a bulk limit of 5 on the baseline CPU.

## Voxel core and meshing

### Chunks and storage

A chunk is 32³ cells at any level L, and a level-L cell has an edge of 2<sup>L</sup> m. Level 0 holds the 1 m blocks. Heimat's octree root is level 10, where one cell is 1,024 m.

A chunk is stored either as `Uniform(state)` or as a palette with 1, 2, 4, 8 or 16 bits per cell packed into 64-bit words, which takes 4 KiB to 64 KiB per chunk. A chunk collapses back to `Uniform` automatically.

### Edits are sparse overrides

Untouched terrain is never stored; the deterministic generator regenerates it on demand. An edit is an override cell on top of the generated base: either "unchanged" or an explicit block state (air when dug out). The visible world is `override.or(base)`. Storing whole edited chunks was rejected, because a chunk copy would freeze old terrain around the edit and show up as 32 m squares from a distance.

Edits must also be visible from far away, so overrides have their own detail pyramid. A parent cell is overridden only where a child is overridden and the downsampled result differs from what the generator produces at that coarse level. The downsample rule protects thin structures: a parent is solid if at least 4 of its 8 children are solid, but built children count more (one is enough up to level 2). A test checks that a pillar, a one-block wall, a beam, a hollow cube and a tree stay connected at levels 1 to 3.

![Built structures such as pillars, walls, beams and hollow cubes shown on four detail levels](docs/img/readme/lod-structures.jpg)

*Built structures stay visible on detail levels 0 to 3 with 1, 2, 4 and 8 m cells. Source: E2 test field, 26 Nov 2026.*

Snapshots of the edit layers are O(1): one `Arc` clone of a persistent two-level map. A write after a snapshot copies one region index and one chunk. Generated base chunks sit in a byte-bounded LRU cache (128 MiB by default) in which concurrent requests for the same chunk wait for a single generation.

### Binary greedy mesher

The mesher reads a chunk with a one-cell halo (34³ cells) and works on bit masks:

1. One pass builds 64-bit row masks, one bit per cell.
2. Visibility per direction comes from shifted neighbouring rows in branch-free word operations.
3. The faces of each plane and merge key go into a 32×32 bit matrix.
4. A greedy cover takes the lowest set bit as a quad's start, extends the run along one axis and grows it along the other.

Each quad is 8 bytes: position (3 × 5 bits), width and height (2 × 5 bits), face (3 bits), material (16 bits), texture rotation (2 bits), an "authored" bit and 12 bits of class payload. The vertex shader expands every quad into four vertices, so terrain has no vertex buffer. The output is checked quad for quad against a slow reference mesher and as a face set against a naive one-face-per-cell mesher.

Measured: meshing takes 0.048 to 0.052 ms per chunk on average (target 0.2 ms), and a drawn chunk has about 312 quads, about 2.5 KB of mesh. Terrain generation takes 1.85 to 2.20 ms per chunk (target 3 ms).

### Walls against LOD cracks

Where two neighbouring chunks are drawn at different levels, their surfaces do not line up and the gap would show sky. Every mesh therefore carries extra "wall" quads on all six chunk faces: boundary faces that are hidden by the real neighbour but would exist next to air. The renderer switches them on per face with a 6-bit mask, only where the neighbour is drawn at another level, and changing the mask needs no re-upload.

On the E3 build, walls made up 10.6 to 16.5% of the uploaded quads on Heimat. A probe that painted visible back faces found 0 crack pixels with walls and 2,860 with walls switched off. A stricter probe found 13 one-pixel cracks. See [Open points](#open-points).

## Renderer

### Decisions

- Blocky geometry at every level of detail with one quad format. No smooth iso-surface for distant terrain.
- Deferred rendering with a compact G-buffer, and temporal anti-aliasing instead of MSAA.
- Reversed infinite depth in a 32-bit float buffer. There is no separate scaled-space pass for distant objects; the same depth buffer works from 10 cm to the galaxy.
- All pipelines are created at start-up (16 in the E2/E3 renderer), so there is no shader compilation stutter. Materials are data in texture arrays and a material table, not shader variants.

### Camera-relative rendering

Absolute positions never enter an f32. Each drawn grid has an integer anchor voxel near the camera. A vertex position is computed as `(chunk origin − anchor) + cell · size` in i32 first, and only the small result is converted to float. The `local_to_clip` matrix is composed in f64 on the CPU and carries only the fractional camera offset.

A GPU test renders a chunk 3,072 km from the origin byte-identically to the same chunk at the origin. On the streamed planet, a shot taken on Heimat's surface plane, 21,845 m from the planet's centre, differs in 0 pixels from an identical copy at the origin (E3 gate A13).

### GPU-driven drawing

```mermaid
graph LR
    cull["Cull: count, scan, scatter"] --> gbuf[G-buffer]
    gbuf --> light[Lighting]
    light --> taa[TAA]
    taa --> comp["Composite: AgX tone map"]
    comp --> overlay[Debug overlay]
```

*Main passes of a frame. With Hi-Z enabled, a depth pyramid, a late cull and a late G-buffer pass run between G-buffer and lighting. The E4 renderer adds eclipse tiles and a sky layer.*

All quads live in one storage buffer, the quad pool (128 MiB on the high tier, room for 16.7 million quads), managed by a deterministic best-fit allocator and never reallocated. Each non-empty layer of a resident chunk has one 64-byte draw item.

Three draw paths must produce identical images:

- **Path A** (Vulkan with multi-draw-indirect-count): a compute pass culls all items in three dispatches. *Count* tests fade state, frustum and back faces per face range, *scan* is a prefix sum per segment (draw class × LOD level), and *scatter* writes the indirect draw arguments. One `multi_draw_indexed_indirect_count` call per draw class (opaque and cutout) then draws everything. The CPU never learns what is visible.
- **Path B** (everything else, DirectX 12 included): the same cull runs on the CPU as an operation-for-operation mirror of the shader.
- **Direct**: one draw call per bucket, as a reference.

A GPU test checks per backend that the three paths give the same image; at E2 acceptance all three were byte-identical.

Two-phase Hi-Z occlusion culling is built for path A: phase 1 draws what was visible last frame, a min-depth pyramid is built from it, and phase 2 tests everything else against the pyramid. It produces identical images and culls 2.4 to 12% of in-frustum items, but GPU time did not fall on every measured route (P95 GPU time changed by −0.249 to +0.144 ms; negative is faster). It therefore stays off by default; `--hiz on` enables it in `cpe shot` and `cpe bench`.

### G-buffer and pixel-art texturing

The G-buffer has three colour targets and depth: albedo (sRGB, alpha holds the LOD fade code), an octahedral normal with roughness in a 10-10-10-2 target, and a material target with metallic, emissive, translucency and sky openness. At 1080p the targets take 53.9 MB (measured).

Textures are 16-texel pixel art, one tile per metre. UVs snap to texel centres with an analytic one-pixel edge ramp, and sampling uses the unsnapped gradients, so texels stay sharp up close without aliasing at a distance. Levels 0 and 1 sample textures; coarser levels draw each material's average colour.

### E2 lighting, TAA and tone mapping

The original renderer used screen-space shadows, hemispheric sky ambient with screen-space obscurance, light through leaves, height fog and a gradient sky with a cloud layer. The [E5 preview](#e5-lighting-preview) adds a separate lighting path.

TAA uses a 16-phase Halton jitter. Static geometry is reprojected from depth and the two camera poses, so it needs no velocity buffer. History is clipped in YCoCg. Tone mapping is AgX in a polynomial fit with a custom look.

### Measured frame times

In the E2 calibration scene on path A, the G-buffer pass takes 1.25 ms on average at 1.0 M visible triangles and the cull 0.033 ms; the gates were 2.0 ms and 0.1 ms. An indirect draw costs 14 to 30 ns.

The GPU budget is 12.0 ms of passes in the worst frame plus reserve, with 1.6 ms for lighting. The interim lighting pass measured 3.6 to 4.5 ms on average on the E3 streamed planet (P99 up to 4.9 ms). E5 still needs a full performance evaluation.

## Streaming and level of detail

The specification is [`engine/docs/STREAMING.md`](engine/docs/STREAMING.md). The goal of E3 was a flight without loading screens that starts standing on 1 m blocks at eye height, climbs to a 40 km orbit around Heimat and descends again.

![The whole cube planet Heimat in space with three sunlit faces, clouds and a blue rim of air](docs/img/readme/heimat-space-e5.jpg)

*The whole cube planet Heimat (40.96 km edge) with its clouds and its air. E5 preview, 20 December 2026.*

```mermaid
graph TD
    cam[Camera views] --> sel[LOD selection on the octree]
    sel --> q[Priority queue in cp-stream]
    q --> pump[Pump jobs on worker threads]
    pump --> cache{Mesh cache hit}
    cache -- yes --> up[Upload lanes]
    cache -- no --> gen[Generate and mesh]
    gen --> up
    gen --> disk[Disk cache write on housekeeping thread]
    up --> fade[Dithered cross-fade on the GPU]
```

*Flow of a chunk from LOD selection to the screen.*

### Selection

Each planet is one voxel octree. On Heimat it has 11 levels and a root set of eight level-10 chunks. A node splits when its cell would be larger than 6 pixels on screen:

`e = 2^L · f · σ / (τ · b · d)`, split when `e > 1`, merge when `e < 1/1.15`

Here `τ` is 6 px, `f` the focal length in pixels for a viewport height capped at 1,080 px (so budgets do not grow with window size), `d` the distance to the node from the eye or from a point 0.5 s ahead along the velocity, `b` a bias and `σ` a gain of 1.5 for silhouette and skyline nodes. The derived switch distances are 155.9 · 2<sup>L</sup> m: 312 m for level 1, about 10 km for level 6. LOD for the main camera does not depend on view direction, so turning the camera never changes the selection.

Selection is incremental. Each node stores its distance to the next threshold, and an odometer of eye travel tells which nodes are due, with at most 6,000 node visits per frame. In tests, every 64th frame is compared against a full walk; all 536 comparisons in the acceptance run matched.

Nodes that cannot matter are never split: empty subtrees, nodes inside the generator's declared solid core, buried nodes, and nodes hidden behind the planet's own core. The far side of the planet therefore stays coarse.

Two hard caps hold over all planets together: 5,500 resident chunks and 1,400 in the main frustum. Under pressure the streamer first drops the silhouette gains and then raises the bias. A governor also raises the bias when GPU time exceeds 88% of the frame.

![LOD debug view of test terrain with one colour per detail level](docs/img/readme/lod-levels.jpg)

*LOD debug view, one colour per detail level: red is level 0 with 1 m blocks, and each further level doubles the cell size. This is the planar E2 test world, not the cube planet. Source: E2 hills scene, 26 Nov 2026.*

### Production and caches

Meshes are built on worker threads. Because the job system fixes a priority at submission, `cp-stream` keeps its own queue and republishes the most urgent requests every frame; seven "pump" jobs on the baseline drain it in 2 ms slices. A split builds all eight children from one 66³ fill, which evaluates 2.24 times fewer terrain columns than eight separate fills. Disk writes run on a dedicated housekeeping thread, and the frame thread never runs the generator.

Meshes are cached in memory (256 MiB, LRU) and, for level 3 and coarser, on disk (1 GiB in 64 MiB pack files). The 64-byte disk key is content-addressed: it contains the generator identity, the body, the chunk key, the content-pack hash, the mesher and format versions and a stamp over nearby edits. A change to generator, content or mesher misses; there is no invalidation code. The store is append-only with a checksum per record, and a damaged record counts as a miss.

### Cross-fades

A split or merge involves a parent and its eight children. Both are drawn for 250 ms and cross-fade through the 16 thresholds of a 4×4 Bayer dither pattern. The fade is an integer ramp that the GPU evaluates from a frame clock, so a transition costs the CPU two writes per member and nothing per frame. Parent and children carry the same ramp with opposite roles, so each pixel threshold belongs to exactly one of them: no gap and no double coverage. The pattern rotates with the TAA jitter, and TAA turns it into a dissolve.

### Measured (E3 acceptance, 29 Nov 2026)

Frames are paced at 60 Hz; frame time is the larger of CPU wall time and GPU total.

| Route | Frame P99 / max (ms) | Resident chunks, max (cap 5,500) | In frustum, max (cap 1,400) |
|---|---|---|---|
| flight (block to orbit to block, 245 s) | 6.71 / 8.04 | 3,997 | 1,108 |
| lowpass (321 m/s, 50 m above ground) | 6.62 / 6.67 | 4,091 | 1,071 |
| descent (from 40 km above a face centre to the ground) | 6.65 / 6.72 | 2,699 | 782 |
| edge (along a cube edge) | 7.73 / 8.25 | 3,818 | 1,230 |

- The flight route has 14,712 frames, none over 16.6 ms. Frame-thread CPU time is 1.36 ms at P99 (limit 4 ms).
- Throughput with a cold cache: 3,839 non-empty chunks per second (gate: at least 1,500).
- Disk cache: a second flight in a new process hits 99.7% of lookups for level 3 and coarser. Start-up takes 1.16 s cold and 0.52 s warm.
- Low pass at 321 m/s: 0% of drawn chunks too coarse at P99.
- Edits: 21 of 21 test edits visible within one frame.
- Memory: 285 MB of VRAM (limit 3 GB); the quad pool peaks at 9.2%.
- Invariants: 0 failures over 33,960 validated frames.

### Open points

E3 was accepted with these known defects:

- **Cracks in E3.** A flood-fill probe found 13 one-pixel cracks at the level-5/6 border 8.6 to 10.7 km away. The back-face probe missed them.
- **Fade brightness.** The pixel partition is exact, but after TAA the brightness step at the end of a fade stays within its limit for only 72.5% of measured fades (target 99%). The fix belongs to the TAA rework in E5.
- **Skyline popping.** During a fade the skyline moves 0.56 coarse cells at P95 (target 0.5) and 1.42 at most (target 1.0). Moved to E6.
- **Cache check.** 200 of 200 sampled cache entries are byte-identical to fresh builds, but the comparison uses a copy of the build path; a public build API for it is still open.
- **Back faces.** Showcase camera 12 shows 8 back-face pixels at the edge land strip.
- **Edge route.** No gate covers the edge route. In the checked-in report 99 of 6,475 refinements arrived late, by up to 1.07 s, and the acceptance decision notes frames over 20 ms on this route in another run.

## World generation

The current generator, `cubeplanet:cube_hills`, is a test generator. It was tuned by eye; it has no erosion, no caves and no biome system (each face has one fixed stand-in climate). All eight cube bodies use it with different palettes until Terrain 2.0 arrives in E6. Kiesel also has impact craters and ground blocks of its own.

**Cube frame.** A cell belongs to the face whose axis dominates its position. Heights are measured from an integer reference plane per face. Columns beyond an edge are clamped to the edge point, so two neighbouring faces evaluate the identical point: surfaces are bit-identical across edges and corners, and the edges are exact 90° crests. A raised "land bridge" near each edge keeps water from crossing it.

**Height field.** A sum of 3D fractal noise channels, sampled on the reference cube so that no 2D seams exist:

| Channel | Wavelength | Octaves | Amplitude |
|---|---|---|---|
| Continents | 8,192 m | 3 | 40 m |
| Hills (domain-warped) | 512 m | 6 | 24 m |
| Ridged mountains (under a 9 km mask) | 3,072 m | 6 | up to 900 m |
| Detail | 48 m | 2 | 1.5 m |

**Levels of detail.** Coarse levels are generated directly with the same solidity rule as level 0, so unedited terrain needs no pyramid. Per level, a noise octave is kept only while its wavelength spans at least 4 cells.

**Surface.** Each of Heimat's six faces has a stand-in climate (boreal, lush, cold, dry steppe, temperate, mild). There are beaches, gravel sea floors, a snow line near 520 m and rock strata on steep slopes. Oak, birch and spruce grow on a jittered 8 m grid: full trees on levels 0 and 1, crowns on levels 2 and 3, and a "far canopy" layer from level 4 up so forests still read as forest from orbit.

![Evening over a calm sea on Heimat, orange clouds above a dark, stepped mountain range](docs/img/readme/heimat-evening.jpg)

*Evening on Heimat: the sun has just set behind the sea, and it still lights the clouds from below. Cropped capture of the E5 preview, 20 December 2026.*

**Identity.** A generator's identity is key, version, seed and a hash over the body shape, every parameter and the palettes. Golden hashes at 14 places on Heimat for all 11 levels pin the output. Further tests check that the surface is bit-identical from both owning faces at 10,000 random edge points per level and that one family fill equals eight single fills.

## Content packs and procedural textures

Blocks, materials, textures and star systems are TOML data in content packs (`engine/content/base`). The schema is strict: every error names file, line and key. Block-state keys follow a fixed grammar, `namespace:name[prop=value,…]`, and save data will store keys, never numeric ids. Blocks can be oriented in 6, 3 or 24 ways; the 24-orientation kind exists because machines will need a front on every face of a cube planet. The registry derives per-state tables for the mesher (material per world face, cull groups, average colour for far LODs), so orientation never reaches the meshing code. The base pack has 32 blocks with 45 states, 36 materials and 36 textures.

Every texture is computed from rules rather than painted. `cp-proctex` has 22 recipes (stone, gravel, grass, sand, snow, logs, planks, leaves, water, lava, ore, metal and others). A texture is a pure function of recipe, parameters, seed and size, and is deterministic (see [Determinism](#determinism)). Designs are drawn on a 16×16 grid and tile seamlessly on both axes. Each texture has albedo, a normal map derived from its height map, roughness and emission. Palettes have 4 to 6 colours built as Oklab ramps with cool shadows and warm highlights, which gives the whole pack one art direction. Grass, leaves and water are generated in neutral tones and tinted per climate.

![Sixteen procedural 16-texel textures, each shown enlarged with its palette and a 3 by 3 tiling](docs/img/readme/procedural-textures.png)

*16 of the 46 cells of the procedural texture sheet, which holds the 22 recipes, 4 tinted variants and 20 presets: each 16-texel texture at 8×, its palette and a 3×3 tiling. Source: `cpe proctex-sheet --out sheet.png`, which writes the full sheet, 26 Nov 2026.*

## The universe (E4, in progress)

The [E4 specification](engine/docs/UNIVERSUM.md) defines 26 acceptance gates. The [latest evaluation](#e4-gates) leaves four open. Historical images below use the original E4 names and show the build at the date of capture.

```mermaid
graph LR
    a["Block: 1 m"] --> b["Chunk: 32 m"]
    b --> c["Heimat: 40.96 km edge"]
    c --> d["Moon orbit: 120 km"]
    d --> e["Planet orbits: 3,000 to 19,500 km"]
    e --> f["Coordinate sector: 2^40 m (7.3 AU)"]
    f --> g["Star-generation cell: 2^56 m (2.3 pc)"]
    g --> h["Map limit: 2e21 m (65 kpc)"]
```

*The scale ladder. Positions are f64 within a body and within the system, sector plus f64 offset in the galaxy, and camera-relative f32 only for rendering.*

### The home system as data

The system is one TOML file (`engine/content/base/systems/home.toml`): a star, Heimat, its moon Kiesel and six more cube worlds. Orbits, sizes, gravity, spin, atmosphere, albedo and generator parameters are all data. A test loads an extra moon and streams it for 120 frames with no code change.

Some numbers were chosen for the calendar. Heimat's year is exactly 172,800 s, which is 24 solar days of 7,200 s; the sun's gravitational parameter was chosen to make that exact. Kiesel is tidally locked, orbits in 4,066 s and passes through Heimat's shadow at every full moon. Light uses distances scaled by 18,261.46 (one astronomical unit divided by Heimat's 8,192 km orbit), so a star with the Sun's luminosity delivers one solar constant at Heimat: 1,361.2 W/m² (measured).

### Cube gravity

Gravity on a cube needs a field that is perpendicular to each face near the surface and Keplerian far away. The engine uses one potential of one blended distance. Near the surface the distance is a rounded-cube distance, so gravity is exactly perpendicular to each face away from the edges and exactly g at the face centres. Edges are rounded over 240 m on Heimat. Above the surface the distance blends into the spherical one, and beyond 48.8 km from Heimat's centre the field is exactly Kepler's. The field is conservative and continuous.

The blend has a side effect: gravity rises to about 2.7 g a few kilometres above edges, and circular orbits over the corners are only possible from about 48 km out.

### Orbits and transfers

Bodies move on analytic orbits, so the state at a tick is the same at every time-warp factor. A spacecraft trajectory is a conic stored in 64 bytes. Elliptic orbits use a Kepler solver; everything else, including radial and parabolic cases, uses universal variables with exactly 12 Laguerre–Conway steps, and the fixed step count keeps the result deterministic. Measured cost: 102.5 ns per state on the elliptic branch and 600.9 ns on the universal branch.

Transfers use patched conics. At a sphere-of-influence boundary the hand-over walks the body hierarchy between the two centres so that shared ancestors cancel, and it never subtracts two large system positions. On the measured Heimat-to-Kiesel route the hand-over jump is 0 m and 0 m/s.

### Streaming several bodies

Each of the eight cube bodies is one grid in the same streamer that E3 built, under the same global caps. Changing the render frame from one body to another never cuts TAA history; the renderer re-expresses the previous camera and object poses in the new frame. Far bodies quantise the eye position they are given, so a rotating planet thousands of kilometres away does not cause LOD churn.

![The cube planet Heimat rising behind the grey plain and the boulders of its moon Kiesel](docs/img/readme/kiesel-ground.jpg)

*On the ground of the airless 5.5 km moon Kiesel, with Heimat on the horizon. E5 preview, 20 December 2026.*

### Light and the cube sun

Each body is lit from its own sun direction with inverse-square irradiance, plus planetshine from its brightest neighbour. The light slot of a pixel is packed into spare bits of an existing G-buffer byte, so multi-body lighting needs no extra render target.

![The cube sun with grain, dark spots and small arcs of glowing gas at its edges](docs/img/readme/cube-sun.jpg)

*The cube sun from 302 km through a solar filter. E5 preview, 20 December 2026.*

The sun is an emissive cube that spins once every 43,200 s. Its outline is the convex hull of its eight projected corners: a square face-on, a hexagon corner-on. The shader clips each pixel against the projected face edges and integrates the surface profile, which gives analytic one-pixel edges. The profile is normalised over the full silhouette, so the sun's total flux stays constant while it rotates (measured within 1% over 64 orientations).

### Eclipses

Shadows between bodies are computed analytically rather than with shadow maps. For a point on a surface, the engine projects the occluding cubes onto the visible faces of the cube sun, clips the polygons and takes the uncovered share of the sun's silhouette. The result is exactly 1 with no cover and exactly 0 in the umbra. The CPU version matches a ray integration with at least a million samples within 0.001 on 2,000 poses. The GPU version evaluates the same construction per pixel after a tile pre-pass and matches the CPU within gate U10's limit of 0.02 mean error.

![Solar eclipse seen from space: a small square shadow on one face of the cube planet](docs/img/readme/eclipse-from-orbit.jpg)

*Solar eclipse from 60 km above Heimat: the cube moon casts a square umbra, softened by the penumbra of the extended cube sun. Gate U14 limits the error of the umbra's area to 15%. E5 preview, 20 December 2026.*

### Stars and the galaxy

The galaxy is procedural: about 6·10<sup>10</sup> stars in cells of 2<sup>56</sup> m, where each cell's stars are a pure function of seed and cell. Density follows an exponential disc with two spiral arms and a bulge, and star masses follow the Kroupa initial mass function. The home system sits 8.2 kpc from the galactic centre.

Stars near home are drawn from a catalogue of 10,788 naked-eye stars (measured) as energy-conserving Gaussian splats in a separate sky layer after TAA, so they are evaluated analytically every frame and never pass through TAA history. The Milky Way is a 1024² panorama baked by a line integral through the density model with reddening by dust. The night-sky check remains open under U16.

### Map and telescope

The map is a camera, not a separate screen. It opens at the eye pose and moves out over 21 orders of magnitude, from 2 m to 2·10<sup>21</sup> m, while its focus point blends from surface point to body centre to system origin to galactic centre. Depending on distance it draws voxel bodies, then orbit lines and sphere-of-influence rings, then catalogue stars as 3D points, then a ray-marched galaxy volume.

![System map with the orbits of seven planets around the sun](docs/img/readme/map-system.jpg)

*System map with the orbits and the spheres of influence around the cube sun. E5 preview, 20 December 2026.*

![Galaxy map showing the galactic disc edge-on with a marker for the home system](docs/img/readme/map-galaxy.jpg)

*Galaxy map, the disc seen edge-on with the home system marked. E5 preview, 20 December 2026.*

The telescope is a second camera with its own focal length and eyepieces from 20° down to 0.25°. Because detail is selected by projected pixel size, a narrow field of view makes the streamer refine the distant body by itself: the telescope shows streamed terrain, not an impostor.

### E4 gates

The evaluation of 20 December 2026 passes 22 of 26 gates. These four prevent acceptance:

| Gate | What remains open |
|---|---|
| U11 · Regression | One more enclosed sky pixel than the reference (382 instead of 381) on one frame of the edge route. It lies in open sky and comes from a correction of the streaming. |
| U16 · Night sky | The measured shimmer is 0.98% (limit 2%). One clause about the start of a night on Zephyr still reports red. |
| U22 · Performance | A guarded overnight run is still required for the GPU, CPU and memory budgets. |
| U25 · Visual review | Follows from the others. |

All 31 comparison images of the E3 and E4 renderers are identical on Vulkan and on DirectX 12.

## E5 lighting preview

The preview adds cascaded shadows, atmospheric scattering, one weather field per planet and an in-game graphics menu. Press **F2** to inspect the lighting layers or **F10** to change settings. The default build uses rasterization. The [lighting design](engine/docs/LICHT.md) is a draft and describes features at different stages of development.

What the preview shows today:

- **One weather from every distance.** The clouds seen from orbit are the ones that hang over the ground. You can fly up through them.
- **Air around every planet that has it.** A sunlit world carries a blue rim, also as seen from its moon. Along the edges between day and night the light turns orange, and the night side keeps its continents.
- **Light that follows the cube.** Sky, shadow and exposure pass smoothly from one face to the next when you cross an edge.
- **Eclipses with a corona,** stars that fade behind lit air and clouds, and a telescope that adapts to the cloud in front of its target.
- **A moon of its own.** Kiesel has craters with terraced walls and central peaks, boulders and grey dust.
- **A sea that mirrors** the sun and the moon in one broken path of light.

![Coasts, forests and clouds of Heimat from 8 km up, with the corner of the cube and black space behind it](docs/img/readme/heimat-from-8km.jpg)

*Heimat from 8 km up, towards a corner of the cube. E5 preview, 20 December 2026.*

![A cube planet seen from space, one face in the night with a thin orange line of dusk along its edge](docs/img/readme/day-and-night.jpg)

*Heimat from space: two faces in the sun, one in the night. Dusk follows the edges of the cube. E5 preview, 20 December 2026.*

![A black square moon with a white corona above a forest in the orange light of a total solar eclipse](docs/img/readme/eclipse-corona.jpg)

*Total solar eclipse on Heimat. The cube moon covers the cube sun. E5 preview, 20 December 2026.*

![A valley with lakes and distant mountains in rose haze on Thalassa](docs/img/readme/thalassa-valley.jpg)

*Morning haze over a valley on Thalassa. E5 preview, 20 December 2026.*

![A wide plain of pale blue ice under a turquoise sky with low clouds on Glacia](docs/img/readme/glacia-ice.jpg)

*The ice plain of Glacia. E5 preview, 20 December 2026.*

![Craters with terraced walls on the grey moon Kiesel, with Heimat at the top edge](docs/img/readme/kiesel-craters.jpg)

*Craters on Kiesel from 300 m up. E5 preview, 20 December 2026.*

| Check on 20 Dec 2026 | Result |
|---|---|
| Workspace checks | Formatting and Clippy passed. 2,242 tests passed and 26 were ignored. |
| Look | Three rounds with three reviewers on 21 views of Heimat and Kiesel rose from about 5.5 to 6.2 out of 10. |
| Performance | Over budget. Earlier provisional measurements put the lighting on Thalassa at about 13 ms per frame on a GTX 1080; the target is 1.6 ms. |

Other open items are shadow stability, the night sky, DirectX 12 and the ground of the other planets. The clouds are a stand-in until E7 builds volumetric ones. See the [diagnostic guide](engine/docs/bench/e5/README.md) for reproduction steps.

## Determinism

The simulation side of the engine (core, voxel, world generation, universe, and later physics, simulation and saves) must produce the same results on every machine, for three reasons:

- In the planned co-op the host is authoritative and clients regenerate terrain themselves, receiving only edits.
- Screenshots and benchmarks must be reproducible.
- A save will store only edits plus the identity of each body's generator, so the terrain has to regenerate exactly.

Rendering need not match across machines; on one machine repeated shots are byte-identical.

The number model is f64 plus integers, not fixed-point. Simulation positions and time are f64 or integer, voxel coordinates are i32, and f32 is used only for camera-relative render data. Time is a tick counter at a fixed 60 Hz and is never summed in floating point. A galaxy position is a sector index (`[i64; 3]`, sectors of 2<sup>40</sup> m, about 7.3 AU) plus an f64 offset, which keeps a spacing of at most 0.12 mm anywhere in the galaxy. There is no global "up"; up is the local direction opposite to gravity.

The rules that follow from this:

1. Transcendental maths only goes through `cp_core::det`, which is backed by an exactly pinned `libm`. `min`, `max` and `clamp` also go through it, because the standard versions leave the sign of a zero result open and that sign reaches hashes and saves.
2. Nothing depends on hash-map order, thread scheduling, wall-clock time, pointers or `usize`. Job results are applied in key order.
3. Randomness comes only from seeded hashes (SplitMix64 finaliser, FNV-1a) and a seeded PCG32 generator.
4. Serialised and hashed data use fixed-width little-endian integers in an explicit field order.
5. Voxel data is compared and hashed in a canonical form that depends only on string keys, never on session ids or palette order.
6. A generator's output for a given identity and chunk key is the same everywhere.
7. Orbit and sphere-of-influence queries are pure functions of the tick.

The rules are enforced mechanically. `engine/clippy.toml` forbids 60 float methods, and a test fails if an entry goes missing. Golden hashes pin every `det` function, the noise grids and world-generation chunks at fixed keys on every level, so any change in generator output forces a version bump. Independent Python ports recompute the pinned hash, RNG and noise values in another runtime.

The cross-machine guarantee is a requirement of the specification; so far it has been tested on the baseline machine only.

## Testing and measurement

**Gates.** Each milestone has numbered acceptance criteria with thresholds. E3 uses A1–A20, E4 uses U1–U26 and E5 uses G1–G8. The [benchmark directory](engine/docs/bench) contains historical measurements and test tools. Missing evidence leaves a gate open.

**Tests.** Run `check.ps1` to check formatting, run Clippy with warnings as errors, build the test binaries and execute the workspace tests. Close the preview first so the test phase can acquire the GPU lock.

**Deterministic screenshots.** `cpe shot` renders headless to PNG. Shots take worker results in a fixed order and capture only when the stream has settled: nothing queued or building, no fade running, no uploads pending. Before this rule, two runs of the same binary under load differed in 23,037 pixels on one camera. With it, 40 of 40 shot pairs were byte-identical while a parallel release build loaded the machine.

**Benchmarks and probes.** `cpe bench` flies fixed camera routes with GPU timestamps on every pass. `cpe probe` measures specific defects: `holes` paints visible back faces, `pop` tracks skyline movement during fades, `fade` checks brightness steps. Probes are validated against cases with a known answer.

**Debug views and GPU report.** The renderer has 16 debug views, among them LOD level, overdraw, fades, walls and eclipse factor. `cpe caps` reports the adapter, optional features, limits, quality tier and draw path; the report for the baseline card is in [`engine/docs/gpu/caps.md`](engine/docs/gpu/caps.md).

**Visual review.** Each milestone also ends with a scored review of fixed showcase cameras against 14 criteria with a target of 8.0 out of 10. E2 ended near 7.0 and E3 near 6.0. Both were accepted below target with the gap recorded and handed to E5 to E7, which is where lighting, terrain and water are built.

## Roadmap

| Milestone | Content |
|---|---|
| E5 Light and atmosphere | Preview available. Remaining work: the time budget, stable shadows, DirectX 12, the graphics tiers and the other planets. |
| E6 Terrain 2.0 | Baked macro maps per face, erosion and hydrology, landscapes, biomes, landmarks, strata, ores and caves; a distinct landscape and theme for each planet |
| E7 Clouds and water | World-anchored volumetric clouds, ground fog, a water pass with an ocean surface, reflections |
| E8 Simulation core | Commands and ticks, the player character with collision, digging and building on all six faces, physics, the save format |
| E9 Weather and effects | Particle and effect system, rain, snow, wetness, grass with wind |
| E10 Sound | Spatial sound, music with transitions, voices, cut-scenes |

Planned planet themes, ordered by distance from the sun (from the game design; the orbits are data today, the themes and hazards are not built):

| Body | Orbit radius | Character | Hazard |
|---|---|---|---|
| Cinder | 3,000 km | Close to the sun | Solar flares, meteor showers |
| Ignis | 4,400 km | Volcanic world | Sulphur fog, toxic rain |
| Thalassa | 6,000 km | Ocean world with wide shallow seas and deep basins | Tidal waves hundreds of metres high |
| Heimat | 8,192 km | Six climate faces | None (weather sets the mood only) |
| Kiesel (moon) | 120 km around Heimat | Small, airless | Vacuum |
| Glacia | 11,000 km | Ice world | Snowstorms, cold |
| Zephyr | 14,500 km | Floating islands | Tornadoes, lightning |
| Relikt | 19,500 km | Outer world of ruins | Radiation, meteorites |

![Contact sheet of the cube sun and the eight cube worlds of the home system](docs/img/readme/planet-tour.jpg)

*The cube sun and its eight worlds from space. They share a terrain generator; the skies and cloud decks are their own, and Kiesel has its own craters and ground. E5 preview, 20 December 2026.*

The planned player character is a kinematic controller designed around climbing rather than high jumps: a 0.5 m jump, ledges climbed by hand, and movement that adapts to each body's gravity and to the 90° cube edges. The planned rigid-body physics uses one scene per body in its rotating frame. Both are specified in [`engine/docs/PHYSIK.md`](engine/docs/PHYSIK.md).

## Building and running

These commands target Windows 11 with Rust 1.99 or newer. The reference build used Rust 1.99.1. Use Vulkan for the E5 preview. E4 also supports DirectX 12. Open PowerShell in the repository root and keep the same session for the examples below.

```powershell
cd engine
cargo build --release --locked

# Format check, lints and all tests
powershell -NoProfile -ExecutionPolicy Bypass -File check.ps1

# GPU capability report
cargo run --release --bin cpe -- caps

# Check the base content pack and generate all textures
cargo run --release --bin cpe -- content-check

# Write the procedural texture sheet
cargo run --release --bin cpe -- proctex-sheet --out sheet.png

# Fly on the streamed cube planet (E3)
cargo run --release --bin cpe -- run --scene cube
cargo run --release --bin cpe -- run --scene cube --route flight

# Benchmarks and screenshots
cargo run --release --bin cpe -- bench --scene cube --route flight --out flight.json
cargo run --release --bin cpe -- shot --scene cube --camera 2 --out coast.png
```

Controls in `cpe run`: the mouse looks around (a click captures the mouse, Esc releases it, Esc again quits); W/A/S/D move, Space and C go up and down, Shift moves faster; F1 toggles the HUD, F2 selects the next debug view, F3 the draw path, F4 the next camera and F5 the route.

Run one of these commands from `engine/` to explore the universe.

```powershell
# English E5 preview
cargo run --release --locked -p cp-app -- universe run --e5

# E4 comparison mode, transfer route and map
cargo run --release --locked -p cp-app -- universe run
cargo run --release --locked -p cp-app -- universe run --route transfer
cargo run --release --locked -p cp-app -- universe run --view map
```

### Controls

| Input | Action in the E5 preview |
|---|---|
| Left-click, mouse | Capture the pointer and look around |
| W, A, S, D | Fly forward, left, back and right |
| Space / C | Rise / descend |
| Shift | Fly faster while held |
| Mouse wheel | Adjust flight speed, zoom the map or switch telescope eyepieces |
| M | Open the map or return to flight. Click again to resume looking around. |
| Left drag / click on the map | Rotate the map / select a nearby star |
| Tab / F on the map | Cycle through worlds / restore the initial focus |
| T | Track the world nearest the centre of the view. Press again to leave the telescope. |
| 1, 2, 3, 4 | Set time to 1×, 10×, 100× or 1000× |
| 5 | Freeze time while continuing to fly. Press 1 to resume. |
| F1 / F2 | Toggle flight information / cycle through five lighting views and back |
| F10 | Open or close graphics settings. The menu pauses flight and time. |
| Arrow keys / Enter | Select a setting with Up or Down. Adjust it with Left or Right. Enter acts like Right. |
| Esc | Close settings, release the pointer or exit if the pointer is free. Esc on the map exits the preview. |

The E4 routes are `kiesel`, `thalassa`, `transfer`, `telescope`, `zoom`, `night`, `eclipse` and `observer`. The E5 preview also includes `forest` and `orbit`.

### Environment variables

- `CP_BACKEND` restricts the graphics backend to `vulkan` or `dx12`, for example `$env:CP_BACKEND = "dx12"`.
- `CP_DXC` takes the path to `dxcompiler.dll` and selects DXC instead of FXC on DirectX 12.
- `CP_PHYSICAL_CORES` overrides the detected number of physical cores.

The disk mesh cache is written to a per-user cache directory, never into the repository.

## Repository layout

```
engine/
  Cargo.toml, Cargo.lock    workspace and pinned dependencies
  check.ps1                 format check, lints and tests
  clippy.toml               determinism lints
  crates/                   the 13 crates
  content/base/             base content pack: blocks, materials, textures, systems
  docs/
    ARCHITEKTUR.md          architecture (English)
    STREAMING.md            E3 streaming and LOD (English)
    UNIVERSUM.md            E4 universe (English)
    LICHT.md                draft E5 lighting design (English)
    PHYSIK.md               physics and character design (English)
    bench/                  E2–E4 reports and E5 diagnostics
    gpu/                    GPU capability report
docs/
  SPIELPLAN.md              game design and roadmap (German)
  PHYSIK-Zusammenfassung.md physics summary (German)
  img/                      images
```

## Assets

All textures in the base pack are the project's own and procedural: the repository contains the recipes and parameters, and the images are computed at start-up. There are no painted textures, models or sounds in the repository.
