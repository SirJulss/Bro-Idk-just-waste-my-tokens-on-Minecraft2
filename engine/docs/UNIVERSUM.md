# E4 – Universe (contract)

**Status:** binding for milestone E4: accepted by the lead on 2026-11-28 with the decisions of §14,
which win over any rule above they change. Read it together with
`ARCHITEKTUR.md` v6, `STREAMING.md` (E3) and `PHYSIK.md` v5. On 2026-11-30 the §12 document
amendments were applied, L10 settled the G-buffer layout, and the interfaces in §10.3 step 2
were frozen. L11 amends the solar interfaces in §§3.7 and 6.7. L12 sets the U3 density reference. C1 follows WP-U2's schema (L4). Synthesised from three designs and two judge verdicts. The base is
the design "bild" (highest summed judge total: bild 90, nahtlos 89, zukunft 85); the grafts, the
resolved must-fix items and the corrected factual errors are recorded in §13.

**Emphasis.** E4 is accepted on what a player sees and on the data later milestones build on:
- bodies in the sky at their true size, place, phase and brightness, lit by their own sun, with
  eclipses shaped by the projected cubes; a moon that is a real streamed cube with terrain;
- points and stars that never shimmer; a day sky and a night sky;
- flights from Heimat to Kiesel and to a planet without a loading screen, and a patched-conic
  transfer with an exact SOI hand-over;
- a map camera that zooms from one block to the whole galaxy without a cut;
- telescopes as real second cameras with their own focal length (repo `docs/SPIELPLAN.md:314-321`);
- `Conic`, SOI table, atmosphere density and r_K built and tested headless
  (`ARCHITEKTUR.md` §9, E4), with interfaces that fusion drives, warp, saves and co-op can use
  unchanged (repo `docs/SPIELPLAN.md:259-262`).

**Conventions.**
- Units: m, s, kg, rad, px, bytes. "px" without qualifier = pixels of a 1080-line reference
  viewport at 60° vertical FOV, focal length `f = 935.3 px` (`STREAMING.md:96`). "Lighting units" =
  the unit of `cp_render::voxel::Lighting::sun_color`; E2 maps the sun above Heimat's air to
  `SUN_TOP = 4.0` (`cp-app/src/scene/sky.rs:59-60`).
- *Shall* is binding, *may* is allowed. **(A)** = assumption decided without measurement: the first
  E4 bench or beauty round confirms or corrects it, and a failed assumption is reported, never
  silently changed. **(D)** = derived here from cited values (script-checked on 2026-11-28).
- Paths as in `STREAMING.md:17-18`: `crate/path:line` is relative to `engine/crates/`;
  `X.md` without directory = `engine/docs/X.md`; `home.toml` = `engine/content/base/systems/home.toml`;
  `src/…` = the frozen prototype (quarry only); "repo docs/" = `docs/` at the repository root.
- Day-0 implementation references use the committed E3 tree. Named sections and symbols identify
  the interfaces that WP-U0 extends. A frozen signature specifies work for its named package.

---

## 1. Scope and non-goals

### 1.1 Scope
1. **cp-universe** (no E3 package owns it, `STREAMING.md:1485-1488`; WP-U1, WP-U2, §3–§4):
   tick-based ephemeris; reference frames with exact state conversion; `Conic` for every
   trajectory; `SoiTable` with scenes, hysteresis, events, rails verdict and hand-over;
   `GravityField::{kepler_radius, level, altitude, up}`; the atmosphere density model;
   photometry with a per-system distance scale; analytic eclipse visibility, insolation, sun
   events and sky objects; galaxy placement; star-sky and Milky-Way helpers; `UniverseView` for
   physics; optional schema keys including generator parameters as data; canonical hashes and a
   persistent body table.
2. **Many bodies** (§5): every cube body of the home system is a grid of one E3 `Streamer`, all
   under E3's caps; views Primary, Frustum (telescope, map) and Omni (observers).
3. **Rendering** (§6–§7): per-body light (light slot in the G-buffer, light table, own-body
   horizon, planetshine, haze, camera-atmosphere transmittance), analytic box eclipses, a
   post-TAA pre-exposed sky layer (rotating cube sun, points, stars, Milky Way, galaxy volume),
   flux-conserving terrain↔cube↔point hand-over (L32), telescope views, the map overlay.
4. **Hook batch** (WP-U0, §10.2): small, default-off changes in E3-owned files, made by the
   dedicated hook agent under L4 after E3 acceptance.
5. **cp-app** (§8): `cpe universe run|shot|bench|probe` with routes, the E4 showcase, benches,
   probes and the acceptance runner.
6. **Content request C1** (§10.2): photometry, air, generator parameters and galactic tilt for
   `home.toml`, applied by WP-U0 after WP-U2 lands its schema (L4).

### 1.2 Non-goals and the hook E4 leaves for each
| Not in E4 | Owner | What E4 leaves |
|---|---|---|
| scattering LUTs, limb glow, shadow maps, auto exposure | E5 | per-body optics keys stored (§3.6); `universe/body_shape.wgsl` (the level function on the GPU, tested against the CPU); light slots and records; the sky layer order (§6.1) |
| Terrain 2.0, macro maps | E6 | generator parameters as data, hashed into the generator identity (§3.9); per-body ground-map sets (H-F6); albedo measured from meshes (§5.5) |
| clouds on other bodies, oceans, tides | E7 | body frames at any tick; per-body atmosphere data |
| characters, simulation sites, game saves | E8 | `UniverseView` (§4.3); insolation and sun events (§3.7); `BodyTable` and canonical hashes (§3.10) |
| rails, timer wheel, rockets, fusion drives, system-scene physics | P4 | `Conic`, analytic crossings, `SoiTable::{next_event, rails_verdict, hand_over}`, conic encoding, trajectory lines on the map (§3.4, §4.2, §7.2) |
| procedural systems, warp | endgame | placement, the procedural-system data contract and the body-id base rule (§3.10–§3.11) |
| a second view rendered in the same frame (picture-in-picture) | E5 or later | specified as CR-F9 (§7.3); E4 renders one camera per frame |
| cross-grid occlusion in cp-stream (`STREAMING.md:1105`) | later | not needed: far bodies are root-only at every home-system distance (§5.6) |
| catalogue v2 (bright stars beyond 50 pc) | L7 triggered | the WP-U6 U16 capture confirmed 48 stars. §6.4 extends the visible catalogue; individual generated systems retain their v1 identities. |

E4 changes no cp-core file (P1 owns `cp-core/src/det.rs` and `engine/clippy.toml`,
`ARCHITEKTUR.md` §3.3; E3 kept cp-core unchanged for the same reason, `STREAMING.md:1765`),
no E2 scene and not E3's `cube` scene.

### 1.3 Preconditions and parallel work
- E3 was accepted under `STREAMING.md` §14 K6. Its integration and beauty changes are the baseline.
  Every hook in §10.2 is additive, default-off, owned by WP-U0 and covered by gate U11.
- WP-G is cp-universe's only consumer (`STREAMING.md:1314-1336`; risk R15 at `:1653`): it uses
  `load_systems`, `find`, `CubeDef`, `body_to_lattice`, `gravity().field` and `body_frame`. These
  keep signature and behaviour; every pin stays (ephemeris bits `cp-universe/src/system/tests.rs:422`,
  r_K `cp-universe/src/gravity/tests.rs:432`, catalogue digest `cp-universe/src/catalogue/tests.rs:60-70`).
- P1 builds in parallel and consumes cp-universe (`PHYSIK.md`, Crate and ownership). During E4, cp-universe is owned
  by WP-U1 and WP-U2, with a temporary hand-off of the solar files to WP-U7 (§10.1); P1 requests changes there. `UniverseView` is frozen on E4 day 0.

---

## 2. Terms, invariants, numbers

### 2.1 Terms
| Term | Meaning |
|---|---|
| cube body | in terrain, streaming and body-scene rules, a planet or moon with a voxel grid. Sonne has an analytic emitting cube in the system scene (§3.7). |
| system frame | inertial, origin at the root star (children do not pull their parents, `cp-universe/src/system.rs:5-16`); axes = galaxy axes rotated by the system's placement (§3.8) |
| body frame | rotating, body-fixed, origin at the cube centre, `FrameId::Body` (`cp-universe/src/lib.rs:32-36`); lattice = body + o (`cp-universe/src/body.rs:7-15`) |
| inertial body frame | origin at a body's centre, moving with it, system axes, not rotating: `RefFrame::Inertial(b)`; orbits and conics live in it (`cp-universe/src/orbit.rs:3-5`) |
| scene | a physics scene (`PHYSIK.md`, Principles, Scenes): `Scene::Body(b)` for every planet and moon, `Scene::System` for everything outside every planet's SOI; the root star has no body scene |
| displayed view | the one camera rendered this frame: eye, telescope or map (I5) |
| render frame F | the frame whose axes render space uses (`ARCHITEKTUR.md` §2.2): a body frame or the system frame (§4.4) |
| environment body N | the cube body the eye camera is "at" (§4.4); its pixels use light slot 0 |
| light slot | 0–15 per render object, encoded in the G-buffer material B byte alongside translucency (§6.7, L10); 0 = N; 1–15 = other drawn bodies ("far bodies") |
| level ρ(p) | the blended distance of the gravity model; the potential is a strictly monotone function of it, so its level sets are the equipotentials (`cp-universe/src/gravity.rs:9-28, 358-424`) |
| altitude a(p) | `ρ(p) − R`: the one altitude of the engine (I11); above face centres it is the geometric height |
| sky layer | a pre-exposed `Rgba16Float` image of everything at infinity or drawn analytically (points, the cube sun, the analytic far cubes; §6.4, §6.6, L32), recorded after TAA without jitter and added in composite |
| T | transmittance to space of the camera's clouds: `1 − cloud alpha` on background pixels, 0 on geometry; resolved by TAA (H-F2, H-F7); on `far_terrain` frames re-cut at far-body rims and multiplied by the far hulls' transmissions `T_k` after TAA (§6.1, §6.6, L32) |
| point | a planet or moon below its hand-over band, an unresolved Sonne (§6.4), or a catalogue star, drawn as an energy-conserving splat in the sky layer |
| hand-over band | edge-on size `s = edge·f/d` from 4 px down to 2 px: geometry fades out (object fade), the point fades in; the terrain↔cube band from 20 px down to 10 px is separate (§6.6, L32) |
| distance scale s | photometric metres per system metre of a system (home: AU / 8,192 km, §3.7) |
| rebase | a change of F: the renderer re-expresses its previous camera and previous object poses in the new frame (H-F5), so neither TAA nor LOD transitions cut |
| eye quantisation | the GridView eye that E4 holds for a far grid until the eye moved 1 % of its distance (§5.3) |

### 2.2 Invariants (binding)
- **I1 One clock.** Simulation time is the `Tick` (`cp-core/src/time.rs:24-43`). Time-dependent queries receive a tick, `SimTime`, or frames computed for one instant (§3.2). Simulation code passes whole ticks, only rendering
  passes a fraction. Seconds are derived from ticks (`cp-core/src/time.rs:36`), never accumulated.
  Every system's epoch is tick 0.
- **I2 Derived universe.** For fixed query inputs (including the current scene for hysteresis), cp-universe results are pure functions of content (system files, catalogue version and seed) and the query time, bit-identical on every machine
  (`ARCHITEKTUR.md` §2.5). The universe is never replicated (only the tick travels) and never
  saved (only identities, §3.10).
- **I3 Exact conversion.** States move between frames only through `BodyFrame` operations in f64
  (`cp-core/src/frames.rs:79-151`). A scene or render-frame change moves a point by ≤ 1e-6 m and a
  velocity by ≤ 1e-9 m/s (§4.6); `PHYSIK.md`, test 22 demands < 1 mm and < 1 mm/s.
- **I4 Camera-relative f32 only.** Absolute positions never enter an f32 (`ARCHITEKTUR.md` §2.4);
  every object is composed in f64 around its integer anchor voxel
  (`cp-render/src/voxel/camera.rs:275-310`).
- **I5 One displayed camera per frame.** Eye, telescope or map. Telescope and map are cp-stream
  `Frustum` views with their own focal length; the player's eye stays the `Primary`
  (`STREAMING.md:95, 107-109`).
- **I6 Rebase, never cut, on frame changes.** A change of F or N rebases; it neither resets the TAA
  history (`cp-render/src/voxel/taa.rs:117-126`) nor sets `StreamFrame.taa_cut`
  (`STREAMING.md:334-335`). TAA cuts happen only at declared events: telescope entry, exit and
  eyepiece change (FOV changes always cut, `taa.rs:125`), teleports, and shot set-up.
- **I7 One representation.** In every frame a cube body's light comes from its octree, its analytic
  far cube (§6.6) or a point. Inside a hand-over band two of them carry complementary weights
  (terrain → cube 20 → 10 px, cube → point 4 → 2 px; §5.3, §6.6, L32). While the cube carries the
  light, the octree still draws depth and coverage. The star is an analytic emissive cube or an
  equal-flux point (§6.4). Occlusion by geometry excepted, nothing is drawn twice at full weight and
  nothing vanishes.
- **I8 Light is per body.** Each body is lit from its own sun direction with inverse-square
  irradiance on its system's distance scale, receives planetshine from its brightest neighbour,
  is shadowed by its own cube (own-body horizon) and by occluder boxes (eclipses), and far bodies
  are seen through the camera's atmosphere and under its clouds. Planetshine, emission and own
  haze reach the terrain; the analytic far cube and the point carry sunlight only, so these terms
  end across the 20 → 10 px hand-over (A until E5, L32).
- **I9 The sky never shimmers.** Sky-layer content is evaluated analytically every frame from
  exact directions, without jitter, as energy-conserving splats; it never enters a TAA history.
  Content behind geometry is weighted by the post-TAA T (after `far_terrain` where it runs, L32);
  points in front of geometry are depth-tested and drawn at full weight.
- **I10 Continuous brightness.** Across the terrain↔cube↔point and catalogue↔volume hand-overs a
  body's integrated flux changes by ≤ 3 % per frame of a slow zoom and stays within ±15 % of its
  analytic value (U15, which gates the terrain↔cube↔point chain from 128 px down, L32).
- **I11 One altitude.** Air density, the atmosphere boundary, the space factor, cloud and fog
  decisions, the speed law and the HUD all use `a(p) = ρ(p) − R` of the body concerned. The
  maximum-norm height of E3's interim lighting (`STREAMING.md:1333`) stays inside E3's cube scene.
- **I12 One budget.** All grids share E3's caps (I7, `STREAMING.md:124-125`); E4 adds no per-body
  cap. Every grid appears in every `StreamFrame`, in `GridId` order.
- **I13 No loading screen after start.** One Settle at scene start; afterwards Realtime mode for the
  scene's life (`STREAMING.md:1288-1295`). Routes contain no Settle and no blocking wait (I8 of
  `STREAMING.md:126-128`).
- **I14 Additive hooks.** Every hook keeps the E2 and E3 images at its default: setters, new
  structs, new traits, never new fields in `FrameInput`, `Lighting` or `ObjectDesc`
  (`STREAMING.md:809-815`, D24 at `:1760`). The E2/E3 commands build
  `VoxelRenderer::new_legacy`, whose images U11 certifies; `VoxelRenderer::new`, which carries
  the hooks, must draw the same images at its default on every backend and draw path, covered by
  a per-backend test (L23).
- **I15 Bodies are data.** A new body, system file or generator configuration needs no code
  change (`ARCHITEKTUR.md` §1 principle 2): generator, generator parameters, atmosphere, photometry and
  placement come from the system file (§3.9).
- **I16 Determinism.** cp-universe follows `ARCHITEKTUR.md` §2.5. Universe routes and shots in
  Deterministic mode are pure functions of content, route and frame index on one machine and
  driver (as `STREAMING.md:136-138`).
- **I17 Co-op neutral.** Telescope and map residency is client-side render residency (generated
  terrain is never sent, `ARCHITEKTUR.md` §6 cp-net). Every gameplay-relevant observation (what a
  telescope resolves, sunlight on a machine) comes from deterministic cp-universe queries
  (§3.7), never from the renderer.
- **I18 One loaded system.** E4 loads the home system only; its `BodyId`s are `0..n−1`
  (`cp-universe/src/system.rs:459-461`). A later loaded system gets a disjoint id base (§3.10).
  No `BodyId` enters a hash, a cache key or a save (`cp-core/src/ids.rs:12`;
  `cp-universe/src/body.rs:251-254`).
- **I19 Budgets.** E3's caps hold summed over all grids and views; E4's GPU and CPU additions stay
  within §6.8.

### 2.3 Binding defaults
| Item | Value |
|---|---|
| geometry / hand-over / point | `s ≥ 4 px` / object-fade level `round(16·clamp((s − 2)/2, 0, 1))`, point weight `1 − level/16` / `s < 2 px` |
| terrain → far cube | slots ≥ 1, from 20 px down to 10 px of edge-on size, cube share `1 − smoothstep(10², 20², s²)`, faded to 0 near the sun's disc (§6.6, L32) |
| splat | pixel-integrated isotropic Gaussian, σ = 0.6 px, 5 × 5 px footprint renormalised to Σ = 1 (A) |
| glare of bright points | Moffat β = 2.5, r₀ = 2 px, truncated at 16 px, ≤ 8 % of the energy, energy conserved (A) |
| light slots / occluders | 16 per frame / 8 per frame, ≤ 2 per receiving slot |
| SOI hysteresis (physics) | `SOI_MARGIN = 0.005`: enter a child at `d < 0.995·R_c`, leave the current SOI at `d ≥ 1.005·R` |
| N rule | N = argmin of `a_b` over cube bodies with `a_b < 25·R_b`; switch to M when `a_M < 0.8·a_N`; N is lost above `27.5·R_N` |
| eye speed law | `v = f·(10 + a)` m/s, capped at 2e7 m/s; `f = 1`, × 5 with Shift, the wheel scales f by 2^k, k ∈ [−6, 0]; `a` = smallest altitude over the cube bodies (above the generated surface for N), distance to the emitting cube minus 0.5·R_sun (§4.5) for the star |
| route speed | ≤ 321 m/s below 2 km altitude (`STREAMING.md:1355`); `0.5·(10 + a)` above |
| TAA cut distance | eye and telescope `max(50 m, 0.1·a)` (`STREAMING.md:984-986`); map `max(50 m, 0.2·D)` |
| map dolly | `ln D` damped to its target; ≤ × 1.08 per frame, ≤ × 1.04 within 20 half edges of a drawn grid; D ∈ [2 m, 2e21 m]; orbit drag ≤ 0.1 rad per frame |
| telescope eyepieces | 20°, 3.5°, 2°, 1°, 0.25° (f = 3,062 / 17,674 / 30,937 / 61,878 / 247,517 px, D) |
| telescope instrument (E4 default) | aperture 0.3 m, LOD focal cap 250,000 px (A) |
| views while telescope or map is displayed | Primary `lod_bias` 1.5 and `priority_weight` 1.0, not displayed; displayed Frustum view `priority_weight` 1.0, `lod_bias` = governor output |
| far-grid eye quantisation | beyond `4·D_root` of a view (`D_root = 2^L_root·f_v/τ`), the eye changes only after a move of 1 % of its distance, velocity 0 |
| base caches | `max(32 MiB, 128 MiB·(edge/40,960 m)²)` per body (A) |
| ground maps | 64 m texels, ≤ 640² per face, one set per cube body (H-F6) |
| exposure | `A(E) = clamp((3.0/E_eff)^0.7, 1, 1e6)`; log-space adaptation, time constant 0.25 s towards lower and 1.5 s towards higher exposure; settled instantly on cuts and in shots (A) |
| HDR clamp | every pre-exposed HDR write and the TAA history ≤ 60,000 per channel (f16 max 65,504) |
| photometry defaults | planet albedo 0.30, moon 0.12, tint `#808080`; star 5,772 K (`cp-universe/src/catalogue.rs:49`), 1.0 L☉ |
| air defaults (bodies with `atmosphere_height_m > 0`) | ρ₀ 1.225 kg/m³ (`src/physics/aeronautics.rs:16`), H = top/3.2, taper = min(top/4, 2H), extinction `[0.075, 0.14, 0.30]` per air mass (`cp-app/src/scene/sky.rs:58`) |
| conic solver | elliptic, e ≤ 0.95, not radial: `solve_kepler`; otherwise exactly 12 Laguerre–Conway steps (n = 5) |
| SOI search | ≤ 4,096 evaluations per `next_event` call, then `Undecided` |

### 2.4 Per-body numbers (D)
From `home.toml`, `cp-universe/src/gravity.rs:128-143, 316-324` and the SOI pins of
`cp-universe/tests/home_system.rs:88, 115, 149-156`. Air reach = largest radius of the air shell
`ρ = R + top` (bisection along the corner diagonal with the formulas of `gravity.rs:161-196,
326-424`); the max-norm shell corner `√3·(R + top)` is what an E3-style `‖q‖∞` atmosphere would
reach. Root split = the Primary's distance below which the root chunks split
(`STREAMING.md:159-164`).

| body | R m | root L / E m | SOI | r_K m | air top R+h m | air reach (corner / edge) m | √3(R+h) m | root split | 4 px / 2 px beyond | base cache |
|---|---|---|---|---|---|---|---|---|---|---|
| Heimat | 20,480 | 10 / 32,768 | 1,036.4 km | 48,775 | 28,480 | 41,308 / 34,521 | 49,329 | 159.6 km | 9,578 / 19,155 km | 128 MiB |
| Kiesel | 2,750 | 7 / 4,096 | 11,716 m | 6,549 | airless | – | 4,763 | 19.95 km | 1,286 / 2,572 km | 32 MiB |
| Cinder | 5,500 | 8 / 8,192 | 89.8 km | 13,099 | airless | – | 9,526 | 39.9 km | 2,572 / 5,144 km | 32 MiB |
| Ignis | 11,000 | 9 / 16,384 | 347.9 km | 26,197 | 15,000 | 22,090 / 18,434 | 25,981 | 79.8 km | 5,144 / 10,288 km | 36.9 MiB |
| Thalassa | 19,000 | 10 / 32,768 | 690.7 km | 45,250 | 27,000 | 38,505 / 32,233 | 46,765 | 159.6 km | 8,885 / 17,771 km | 110.2 MiB |
| Glacia | 11,500 | 9 / 16,384 | 766.3 km | 27,388 | 15,000 | 22,857 / 19,011 | 25,981 | 79.8 km | 5,378 / 10,756 km | 40.4 MiB |
| Zephyr | 9,500 | 9 / 16,384 | 693.1 km | 22,625 | 14,500 | 19,547 / 16,463 | 25,115 | 79.8 km | 4,443 / 8,885 km | 32 MiB |
| Relikt | 9,000 | 9 / 16,384 | 1,049.8 km | 21,434 | 10,500 | 17,335 / 14,296 | 18,187 | 79.8 km | 4,209 / 8,418 km | 32 MiB |

- `r_K = √3·1.375·R` (Heimat's 48.8 km in `PHYSIK.md`, Stages, r_K). Every air reach lies inside r_K
  (worst Zephyr, 0.864·r_K); the max-norm corners would lie outside r_K on Heimat, Thalassa and
  Zephyr.
- Relikt's air reach (17,335 m) exceeds today's validation reach `√3R + h` = 17,088 m
  (`cp-universe/src/system.rs:838-839`); `√3(R + h)` bounds it, because `ρ ≥ r/√3` wherever the
  cube distance mixes with `r` (`gravity.rs:316-321, 410-418`). §3.9 tightens the rule.
- Base caches sum to 443.5 MiB (D), against 1 GiB for eight 128 MiB defaults
  (`cp-voxel/src/world.rs::DEFAULT_CACHE_BYTES`). Ground maps sum to about 29 MB (D: `6·(edge/64 m)²·4 B` per body).
- Every root set is 35–45 cells across, above 16 cells at the coarsest level (D).

### 2.5 Sky numbers (D)
**Sizes at closest approach (60°, 1080 lines).** Kiesel from the start point S (109.3 km): 47 px,
2.88° (the 2.6° of `home.toml:108-109` holds at the 120 km centre distance,
`cp-universe/tests/home_system.rs:117`). Sonne face-on at centre distance d = 8,192 km spans
`2fR/(d − R) ≈ 16.1 px` for R = 70 km. At other orientations use the projected hull (§3.7). Thalassa
16.2 px, Glacia 7.7, Ignis 5.4, Zephyr 2.8, Cinder 1.98, Relikt 1.49. Seen from Heimat Thalassa is
always ≥ 2.5 px (14,192 km at most), Relikt and Cinder are points.

**Telescope LOD** (τ = 6, `STREAMING.md:1049-1064`; drawn leaves on Kiesel 105 km from its root
box, body width): 60° roots (level 7, e = 0.19); 20° roots; 3.5° level 5 (32 m cells), 889 px; 2°
level 4 (16 m), 1,557 px; 1° level 3, 3,114 px; 0.25° level 1 (2 m), 12,455 px. Thalassa at
2,190 km: level 9 / 8 / 7 / 5 at 3.5° / 2° / 1° / 0.25°. Heimat seen from Kiesel: level 9, 327 px
(19.6°).

**Telescope demand** (Frustum views never occlude, `STREAMING.md:1105`; level-4 chunks are 512 m).
The 2° frustum at 105 km spans ±1,924 m × ±3,421 m (5 % widened), so it contains the near face, the
far face and the two side faces of Kiesel up to |y| < 1.9 km: 4 × 9 × 12 chunk columns = 432,
≈ 430–520 resident chunks with 1.0–1.2 chunks per column (A); ≈ 220–260 with H-D1. 3.5°: all six
faces at level 5, ≈ 250–300; 1° and 0.25°: two faces, ≈ 245–290 each (D, A). The 2° eyepiece is
the most demanding.

**Photometry** (albedos of C1, Lambertian faces (A)). Full Kiesel at Heimat's sub-Kiesel point
(99.5 km): 1.17e-4 of sunlight, m = −16.9. Full Heimat at Kiesel's near face: 1.17 %, m = −21.9.
Glacia at opposition −13.9, Relikt at opposition −7.6, Thalassa at greatest elongation (phase 90°)
about −13 (orientation-dependent). The inner planets Cinder, Ignis and Thalassa reach closest
approach at new phase (inferior conjunction), so their full-phase values are unreachable. Sun from
Heimat: face-on solid angle ≈ 2.97e-4 sr and mean radiance ≈ 13,460 lighting units above the air. Rotation changes the solid angle while the integrated flux stays at 4.0. A magnitude-0
star: 8.05e-11 lighting units, 7.05e-5 per 60° pixel (1.143e-6 sr), at the f16 minimum normal
6.1e-5; magnitude 6: 2.8e-7; so the sky layer is pre-exposed.

**Eclipses.** At a face-on alignment the source spans about 1.7 km across a receiver 99.5 km
behind Kiesel (first-order estimate from its angular width). The umbra width, the penumbra on
each edge and the duration at a ground point depend on the projected orientations of both cubes.
U14 uses the actual poses at the solar and lunar eclipse ticks.

**Motion.** Kiesel crosses Heimat's sky at 6.36e-4 rad/s: 0.0099 px per frame at 60°, 0.33 at 2°,
2.6 at 0.25°; untracked it leaves a 2° view in 55 s and a 0.25° view in 7 s. In Heimat's rotating
frame Kiesel moves at ≈ 76–105 m/s (its orbit is inclined 29.5° to Heimat's equator,
`home_system.rs:119-121`). Heimat's surface moves at 13–18 m/s in Kiesel's locked frame (the spin
axes are ≈ 24° apart, `home_system.rs:124-127`), ≈ 16 m/s (D), i.e. ≈ 8 px per frame for terrain
1 km away in a 2° view. Stars turn 0.014 px per frame at 60° (sidereal day 6,912 s, `home.toml:81`).

**Phase error of a global sun.** One sun direction for every pixel would light Thalassa wrongly by
43° at greatest elongation (47.1°), by 107° at 30° elongation beyond the sun and by 168° at 5° (D).

**Lighting-pass sun edge.** E2/E3’s radial `sun_core` has a ≈ 14.5 px ramp in a 2° view.
E4 uses pixel coverage of the projected cube edges in the sky and on mirror rays (§6.4).

---

## 3. cp-universe API (WP-U1, WP-U2) — frozen on E4 day 0 (2026-11-30)

### 3.1 Crate rules
- Deterministic crate (`ARCHITEKTUR.md` §2.5): transcendental functions only through
  `cp_core::det` (`cp-core/src/det.rs:165-225`); `asinh`/`acosh` are written locally from `det::ln`
  and `sqrt` (det has none) and never added to det.rs (P1's file); `det::min/max/clamp` only;
  fixed iteration bounds; sorted iteration.
- Dependencies unchanged: cp-core, serde, thiserror (`cp-universe/Cargo.toml:10-14`); encodings
  are written by hand, fixed-order little-endian.
- **Additive only.** No existing public signature or behaviour changes, except the two validation
  tightenings of §3.9, which `home.toml` passes (D). `BodyDef`, `CubeDef` and `OrbitElements` gain
  no fields, so struct literals keep compiling; new per-body data lives in side tables of
  `SystemDef`.
- `GravityField::field` stays bit-identical; `level` shares its private blended-distance function.
- Ownership: WP-U1 owns the new files `time.rs`, `refframe.rs`, `conic.rs`, `soi.rs`, `view.rs`,
  `identity.rs` with their tests; its `impl SystemDef` blocks live there. WP-U2 owns every other
  file, `lib.rs` included, and declares WP-U1's modules on day 0 (§10.1).

### 3.2 Time (`time.rs`, WP-U1)
```rust
/// A tick plus a fraction of the next one; the simulation always uses frac = 0.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct SimTime { pub tick: Tick, pub frac: f64 }       // frac in [0, 1)
impl SimTime {
    pub const ZERO: Self;
    pub const fn at(tick: Tick) -> Self;
    pub fn new(tick: Tick, frac: f64) -> Self;              // frac clamped to [0, 1), NaN → 0
    pub fn seconds(self) -> f64;                            // tick.seconds() + frac · TICK_DT
}
/// Seconds from `from` to `to` (negative if earlier) from the exact i128 tick difference.
pub fn seconds_between(from: Tick, to: Tick) -> f64;
impl SystemDef {
    pub fn frames_at(&self, time: SimTime) -> Vec<BodyFrame>;             // == frames(time.seconds()) bit for bit
    pub fn body_frame_at(&self, id: BodyId, time: SimTime) -> BodyFrame;
}
```
The f64 entry points `body_frame`, `frames`, `frame_in_parent`, `dominant_body`
(`cp-universe/src/system.rs:340-456`) stay for E3. Rendering passes `SimTime::new(tick, alpha)`
with `FixedClock::alpha` (`cp-core/src/time.rs::FixedClock::alpha`); bodies need no pose interpolation because the
ephemeris is analytic.

### 3.3 Reference frames and state conversion (`refframe.rs`, WP-U1)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RefFrame { System, Body(BodyId), Inertial(BodyId) }
impl RefFrame { pub fn from_frame_id(id: FrameId, system: SystemId) -> Option<Self>; }
impl SystemDef {
    /// The frame relative to the system frame; `frames` from frames()/frames_at() of one instant.
    pub fn ref_frame(&self, frame: RefFrame, frames: &[BodyFrame]) -> BodyFrame;
    /// Coordinates in `from` → coordinates in `to` (BodyFrame::relative, cp-core/src/frames.rs:145-151).
    pub fn relative_transform(&self, from: RefFrame, to: RefFrame, frames: &[BodyFrame]) -> RelativeTransform;
    /// Position and velocity in `from` → in `to`, frame velocities and ω × r included.
    pub fn convert_state(&self, from: RefFrame, to: RefFrame, frames: &[BodyFrame],
                         position: DVec3, velocity: DVec3) -> (DVec3, DVec3);
    /// An orientation (some axes → `from` axes) → (the same axes → `to` axes).
    pub fn convert_orientation(&self, from: RefFrame, to: RefFrame, frames: &[BodyFrame], q: DQuat) -> DQuat;
}
```
- `System` = `BodyFrame::IDENTITY`; `Body(b)` = `frames[b]`; `Inertial(b)` = `frames[b]` with
  orientation IDENTITY and angular velocity 0.
- `convert_state(from, to)`: `p_s = from.point_to_parent(p)`,
  `v_s = from.velocity_to_parent(p, v)`, then `to.point_to_body(p_s)` and
  `to.velocity_to_body(p_s, v_s)` (`cp-core/src/frames.rs:79-122`). The slice already contains composed frames. Direct parent/child orbit states at a specified tick are available separately to `hand_over` (§4.2).
- `from_frame_id` maps a matching system id to `System`, a body id to `Body(id)`, and a different system or a construct to `None`. Physics owns construct poses.

### 3.4 Conic (`conic.rs`, WP-U1)
A two-body trajectory of a massless body around a centre with gravitational parameter μ, in the
centre's inertial body frame, for every eccentricity (radial and parabolic included), a pure
function of the tick. The centre is not stored: it is the centre of the scene that holds the
conic (`PHYSIK.md`, Data model, Stage).
```rust
pub enum ConicKind { Ellipse, Parabola, Hyperbola }
pub enum Crossing { Outward, Inward }
#[derive(Debug, thiserror::Error)] pub enum ConicError { NonFinite, NonPositiveMu, AtCentre, Decode }
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Conic { /* mu, epoch: Tick, r0, v0 (the defining state); derived invariants */ }
impl Conic {
    pub const ENCODED_BYTES: usize = 64;
    pub const UNIVERSAL_STEPS: u32 = 12;
    pub fn from_state(mu: f64, epoch: Tick, position: DVec3, velocity: DVec3) -> Result<Self, ConicError>;
    pub fn from_orbit(orbit: &KeplerOrbit) -> Self;                 // orbit.mu(), Tick::ZERO, orbit.state(0.0)
    pub fn mu(&self) -> f64;  pub fn epoch(&self) -> Tick;  pub fn defining_state(&self) -> OrbitState;
    pub fn kind(&self) -> ConicKind;  pub fn is_radial(&self) -> bool;   // v0 = 0 or |h| < 1e-12·|r0|·|v0|
    pub fn eccentricity(&self) -> f64;  pub fn eccentricity_vector(&self) -> DVec3;
    pub fn angular_momentum(&self) -> DVec3;  pub fn specific_energy(&self) -> f64;
    pub fn semi_major_axis(&self) -> Option<f64>;                   // None for a parabola; < 0 hyperbola
    pub fn semi_latus_rectum(&self) -> f64;  pub fn periapsis_distance(&self) -> f64;
    pub fn apoapsis_distance(&self) -> Option<f64>;  pub fn period(&self) -> Option<f64>;
    /// Seconds from the epoch to the periapsis passage nearest to it ((−P/2, P/2] for ellipses).
    pub fn periapsis_offset(&self) -> f64;
    pub fn state_at(&self, tick: Tick) -> OrbitState;               // simulation
    pub fn state_after(&self, seconds: f64) -> OrbitState;          // seconds after the epoch (rendering)
    pub fn radius_at(&self, tick: Tick) -> f64;
    /// The first tick T in [from, until] with radius_at(T) ≥ r (Outward) or ≤ r (Inward).
    pub fn next_radius_crossing(&self, r: f64, crossing: Crossing, from: Tick, until: Tick) -> Option<Tick>;
    pub fn sample(&self, from_s: f64, to_s: f64, segments: u32, out: &mut Vec<DVec3>);   // map lines
    pub fn encode(&self, out: &mut Vec<u8>);
    pub fn decode(bytes: &[u8]) -> Result<Self, ConicError>;        // derived values recomputed bit-exactly
}
```
**Mathematics (normative).**
- **Representation.** `(μ, epoch, r0, v0)` is stored verbatim; every other value is derived from
  it by one deterministic function, at construction and after `decode`. `Δt` is
  `seconds_between(epoch, tick)`.
- **Elliptic branch** (`e ≤ 0.95`, not radial): mean anomaly at the epoch from the defining state,
  `M = M0 + n·Δt` reduced to `[−π, π)`, `solve_kepler` (`cp-universe/src/orbit.rs:233-303`: at most
  three `sin_cos`, tested to 1e-13, a pure function of `(M, e)`), perifocal state. It reuses the
  tested solver at about a third of the universal cost (A).
- **Universal branch** (everything else, `v = 0` included): χ solves
  `σ0·χ²·C(z) + (1 − α·r0)·χ³·S(z) + r0·χ = √μ·Δt'` with `α = 2/r0 − v0²/μ`, `σ0 = r0·v0/√μ`,
  `z = α·χ²`; `Δt'` = Δt reduced by whole periods when α > 0. Exactly `UNIVERSAL_STEPS` = 12
  Laguerre–Conway steps (n = 5) from Battin's start value (`det::ln` for the hyperbolic start);
  `F'(χ) = r > 0`, so the denominator never vanishes. Stumpff functions: series for |z| < 0.1
  (truncation < 1e-16 relative), `C = 2·sin²(√z/2)/z` and `S = (√z − sin √z)/z^{3/2}` through
  `det::sin_cos` for z ≥ 0.1, `det::{sinh, cosh}` (`cp-core/src/det.rs:180-182`) for z ≤ −0.1.
  Lagrange `f, g, ḟ, ġ` give the state. The count is fixed and input-independent; it may be raised
  after measurement, never lowered (A, confirmed by U1).
- **Domain.** Accurate while `√(−z) ≤ 700` (cosh stays below 1e304); beyond, the state continues
  along the asymptote (C¹). Rails end at SOI exit long before (largest hyperbolic anomaly inside
  1,050 km < 25, D). Never NaN or infinite for finite input.
- **Crossings** are analytic: ellipse `cos E = (1 − r/a)/e`, hyperbola `cosh H = (1 + r/|a|)/e`,
  parabola from Barker's equation; within one monotone segment between apsis passages the analytic
  time is rounded up to a tick and confirmed by evaluating `radius_at(T − 1)` and `radius_at(T)`,
  moving by single ticks until both agree, so the result equals a per-tick scan of `state_at`
  exactly. No 64-step bisection is needed for radii.
- `next_radius_crossing` returns `from` when its predicate already holds, and `None` for an empty interval. `sample` appends both ends in epoch-relative seconds (`segments + 1` points, just the start for zero segments).
- **Encoding.** 64 bytes, little-endian: μ (f64 bits), epoch (u64), r0 xyz, v0 xyz (f64 bits).
  `decode` requires exactly 64 bytes and the same finite, positive-μ, noncentral state as `from_state`. It rejects invalid values or length with an error, never a panic. These are
  the conic bytes of the physics save section and `state_hash` (`PHYSIK.md`, Determinism, saves, co-op).
- **μ.** A conic's μ is its centre's μ alone (massless body). Body orbits keep `μ_parent + μ_body`
  (`cp-universe/src/system.rs:779-781`), so a ship co-moving with Heimat in the system scene drifts
  by the 0.57 % difference (μ_H/μ_S = 1/176, `home.toml:48`); accepted and documented.
- **Cost** (A, measured by U1 on the baseline in WP-U1's first days): `state_at` ≤ 0.25 µs on the
  elliptic branch, ≤ 1.0 µs on the universal one, release, one thread. 2,000 rails bodies at
  0.2 µs would take the whole 0.4 ms of PHYSIK's B5 (`PHYSIK.md`, budget B5), hence P4's lazy `PoseBoard` design (L3).

### 3.5 Gravity: level, altitude, up, r_K (`gravity.rs`, WP-U2)
```rust
impl GravityField {
    /// r_K: beyond it the field is exactly Kepler's in every direction. Cube:
    /// CubeGravity::kepler_radius (gravity.rs:322-324); sphere: its radius (gravity.rs:470-476).
    pub fn kepler_radius(&self) -> f64;
    pub fn reference_radius(&self) -> f64;            // half edge for terrain, gravity radius and emitting half-edge for Sonne
    pub fn level(&self, position: DVec3) -> f64;      // ρ(p); a sphere: |p|
    pub fn altitude(&self, position: DVec3) -> f64;   // level − reference radius
    pub fn up(&self, position: DVec3) -> DVec3;       // −normalised acceleration, zero at zero acceleration
}
impl CubeGravity { pub fn level(&self, position: DVec3) -> f64; }
impl SystemDef { pub fn kepler_radius(&self, id: BodyId) -> f64; pub fn altitude(&self, id: BodyId, p_body: DVec3) -> f64; }
```
- For r ≥ r_K, ρ = r: the cube distance is ≥ r/√3 ≥ R + outer_start + outer_width there, so the
  outer ramp is 1 (`gravity.rs:316-321, 410-411`).
- The up direction rounds over `edge_rounding = 3R/256` (240 m on Heimat, `gravity.rs:130-136`):
  continuous across edges, the property §6.2 relies on.
- The rounded cube distance stays private (`gravity.rs:326-356`); `level` is the only public view.

### 3.6 Atmosphere (`atmosphere.rs`, WP-U2)
```rust
#[non_exhaustive]
pub struct AtmosphereDef {
    pub top: f64, pub surface_density: f64 /* kg/m³ at a = 0 */, pub scale_height: f64, pub taper: f64,
    pub extinction: [f64; 3],            // zenith optical depth per air mass at a = 0, linear Rec.709 (E4)
    pub rayleigh: Option<[f64; 3]>, pub mie: Option<f64>, pub mie_g: Option<f64>,
    pub absorption: Option<[f64; 3]>, pub tint: Option<[f64; 3]>,   // E5 optics, stored uninterpreted
}
impl AtmosphereDef { pub fn for_top(top: f64) -> Self; }
pub struct Atmosphere { /* validated definition, reference radius, reach */ }
impl Atmosphere {
    pub fn def(&self) -> &AtmosphereDef;
    pub fn density_at_altitude(&self, a: f64) -> f64;               // kg/m³
    pub fn density(&self, field: &GravityField, p_body: DVec3) -> f64;
    pub fn contains(&self, field: &GravityField, p_body: DVec3) -> bool;   // a < top
    pub fn column_fraction(&self, a: f64) -> f64;   // ∫_a^top ρ / ∫_0^top ρ, 16-node Gauss–Legendre
    pub fn reach(&self) -> f64;                     // largest radius with density > 0 (bisected, corner)
}
impl SystemDef {
    pub fn atmosphere(&self, id: BodyId) -> Option<&Atmosphere>;     // None when airless
    pub fn air_density(&self, id: BodyId, p_body: DVec3) -> f64;     // 0 when airless
}
```
- **Profile (normative).** `ρ_air(a) = ρ0·exp(−max(a, −2H)/H)·(1 − smoothstep(top − taper, top, a))`
  for `a < top`, 0 for `a ≥ top`; smoothstep `t²(3 − 2t)` with `det::clamp`, `det::exp`. C¹
  through the surface and taper, and exactly 0 at and above the top. The deep-interior clamp at −2H has a one-sided derivative change.
- **Shape.** a = ρ − R, so density is constant on equipotentials. Up to `outer_start = R/20` above
  the surface the level sets are the rounded-cube shells: sea level at edges and corners lies at
  a ≈ 60 m and 94 m on Heimat (the rounded maximum, `gravity.rs:181-196`), so its density is 96–98 % of ρ0 at
  H = 2.5 km (D). Higher up the shell is thinner where the outer band steepens gravity and bulges
  towards a sphere: Heimat's top over the corners lies at r = 41,308 m, 6.0 km along the diagonal
  above the rounded corner and 3.4 km above the face planes, against 8 km over the face centres (D).
- **Geometric edge and corner (L12).** For the home bodies with air, let `w = 3R/256`.
  At `p = (R,R,0)` and `(R,R,R)` the rounded level gives `a = w/4` and `25w/64` respectively.
  Both lie below the taper. U3 compares the density ratio at each point to `exp(−a/H)` for that
  body. For Relikt (R = 9,000 m, top = 1,500 m), the default H = top/3.2 = 468.75 m gives
  94.53 % at the edge midpoint and 91.59 % at the corner. C1’s H = 800 m gives 96.76 % and
  94.98 %. These percentages are rounded for display. U3 uses the unrounded profile.
- **Consequence.** `R + top < r_K` for every body (validated, §3.9), so `r ≥ r_K` implies vacuum
  on the entire rails arc until its first event (PHYSIK, Stages).
- The root-box fit check (`cp-universe/src/system.rs:603-616`) stays correct: the shell's max-norm
  is attained above the face centres, at `R + top`.

### 3.7 Photometry, eclipses, insolation, sky objects (`photometry.rs`, `eclipse.rs`, `sky.rs`, WP-U2)
```rust
pub const SOLAR_CONSTANT: f64;          // L☉ / (4π AU²) = 1,361.2 W/m² (D; SOLAR_LUMINOSITY, catalogue.rs:46)
pub struct Photometry { pub albedo: f64, pub tint: [f64; 3] /* linear, max channel 1 */ }
pub struct StarLight { pub temperature: f64 /* K */, pub luminosity_solar: f64 }
pub struct Obb { pub centre: DVec3, pub rotation: DQuat, pub half_extent: DVec3 }
pub struct Insolation { pub direction: DVec3 /* body frame */, pub irradiance: f64 /* W/m², unoccluded */, pub visible: f64 }
pub enum SunEventKind { Rise, Set, EclipseBegin, EclipseEnd }
pub struct SunEvent { pub tick: Tick, pub kind: SunEventKind }
pub struct BodyLight { pub body: BodyId, pub direction: DVec3 /* system axes */, pub distance: f64,
    pub angular_radius: f64, pub phase_angle: f64, pub flux: f64 /* W/m² */, pub sun_visible: f64 }
pub fn apparent_magnitude(solar_constants: f64) -> f64;            // −26.74 − 2.5·log10(E)
pub fn star_magnitude_v(entry: &StarEntry, distance_m: f64) -> f64; // bolometric correction fit (A)
/// Σ faces (ρ_f/π)·E·max(0, n_f·ŝ)·A_f·max(0, n_f·v̂)/d²: exact for a convex Lambertian box.
pub fn lambert_cube_flux(face_albedo: [f64; 6], half_edge: f64, orientation: DQuat,
                         to_sun: DVec3, to_observer: DVec3, irradiance: f64, distance: f64) -> f64;
/// Fraction of the projected cube sun visible from an exterior observer, in [0,1].
/// Positions and half extents in metres, all poses in system axes at the same instant.
pub fn sun_silhouette_visibility(observer: DVec3, star: &Obb, occluders: &[Obb]) -> f64;
impl SystemDef {
    pub fn photometry(&self, id: BodyId) -> &Photometry;  pub fn star_light(&self) -> &StarLight;
    pub fn distance_scale(&self) -> f64;
    pub fn irradiance(&self, frames: &[BodyFrame], point: DVec3) -> f64;   // L/(4π(s·d)²), no occlusion
    pub fn sun_visibility(&self, frames: &[BodyFrame], point: DVec3, exclude: Option<BodyId>) -> f64;
    pub fn insolation(&self, frames: &[BodyFrame], body: BodyId, p_body: DVec3) -> Insolation;
    pub fn sun_events(&self, body: BodyId, p_body: DVec3, normal: DVec3, from: Tick, until: Tick, out: &mut Vec<SunEvent>);
    pub fn sky_objects(&self, frames: &[BodyFrame], observer: DVec3, exclude: Option<BodyId>) -> Vec<BodyLight>;
}
```
- **One distance scale per system.** In-system irradiance uses distances × s, so stars keep their
  physical luminosities: home `s = AU/8,192 km = 18,261.46` (D), and Heimat receives exactly one
  solar constant from the catalogue's 1 L☉ home star (`cp-universe/src/catalogue.rs:335-343`;
  without the scale it would be 4.5e11 W/m², D). Default `s` = AU / semi-major axis of the first
  planet in file order (home: Heimat), so `home.toml` works before C1. Equivalent in-system
  luminosity 1.148e18 W (D). The renderer maps irradiance to lighting units as
  `SUN_TOP·E/SOLAR_CONSTANT`; the sun from Heimat is m = −26.74 and catalogue stars follow on the
  same scale.
- **Sonne (L11).** The emitting cube has half-edge `R = radius_m` (70 km). Its centre and
  local-to-system rotation are the root `BodyFrame` from `frames_at(time)` at the query’s `SimTime`.
  This includes the existing epoch phase, +Y spin axis at zero tilt and 43,200 s period.
  The root keeps its §3.5 gravity field. Shading, shadow rays and unoccluded irradiance use its centre.
- **Silhouette.** Transform all eight signed corners `(±R,±R,±R)` by that pose relative to the
  observer. In an orthonormal basis with z towards the centre, project each corner to `(x/z,y/z)`.
  Take the counter-clockwise convex hull, removing duplicate and collinear points. A face-on view
  gives a square, a three-face view a hexagon. For an exterior query so close that a corner has
  z ≤ 0, use the inward normal of the most separated cube slab as z (axis ties X, Y, Z).
  cp-universe uses deterministic f64. The eclipse shader uses the same construction in local f32.
  The sky projects the visible faces through the unjittered camera, clipping at the eye plane.
- **Eclipses.** The frozen crate-root function `sun_silhouette_visibility` replaces `disc_visibility`.
  Pass a star `Obb` with three half extents R and the root pose. `SystemDef::sun_visibility` keeps
  its signature and submits all other reference boxes together, excluding the receiver. For each
  visible source face, clip each occluder to the pyramid between observer and face before
  perspective division. Convex-clip the projected face against the resulting hulls. Sum the areas
  of their union on the face, counting overlaps once (for two, subtract the common intersection).
  With source hull S, visibility is `1 − covered_area/area(S)` in this common projection plane.
  Empty or tangent overlap gives exactly 1, total coverage exactly 0. Behind-source boxes contribute
  zero. An observer inside an occluder sees zero. This geometric fraction drives insolation and
  the polygonal penumbra independently of spots or face radiance. The shader evaluates it at the
  receiving pixel (§6.3).
- **Insolation and events.** `insolation` returns the body-frame direction to the centre, unoccluded
  `L/(4π(s·d)²)` and the geometric visible fraction. At each whole tick let `h = max_i n·(v_i − p)`
  for the eight star corners, observer p and horizon normal n in the same frame. Rise is the first
  tick with h > 0 after h ≤ 0 (first point above). Set is the first with h ≤ 0 after h > 0
  (last point down). Exact tangency counts as down. EclipseBegin and EclipseEnd are transitions
  into and out of positive covered area, independent of the horizon. `sun_events` uses the state
  at `from` as baseline and appends events in (tick, enum kind) order over `(from, until]`. Bisect
  a proven single crossing to the tick. Scan an unproven bracket tick by tick, including grazing
  events inside a 60-tick bracket. Route searches and E8 site event skipping use these events.
  `sky_objects` remains deterministic (I17). For the root, `BodyLight.angular_radius` bounds the
  whole cube for culling. Use `asin(√3R/d)` for d > √3R and π otherwise.
- **Colours.** `ColorLut` (in `sky.rs`, with `blackbody_color` outside its tabulated range): 256 log-spaced temperatures 1,000–50,000 K from
  `blackbody_color` (`cp-universe/src/catalogue.rs:478-507`), linear interpolation; one colour
  costs 81 spectral samples today (`catalogue.rs:478-490`).

### 3.8 Placement, galaxy, star sky (`placement.rs`, `galaxy.rs`, `sky.rs`, WP-U2)
```rust
pub struct ColorLut { /* 256 linear Rec.709 samples */ }
impl ColorLut {
    pub fn new() -> Self;
    pub fn color(&self, temperature_k: f64) -> DVec3;
}
pub struct Placement { pub id: SystemId, pub position: GalaxyPos, pub orientation: DQuat /* system → galaxy axes */ }
impl Placement {
    pub fn to_galaxy(&self, p_system: DVec3) -> GalaxyPos;     // position.offset(orientation · p)
    pub fn from_galaxy(&self, g: &GalaxyPos) -> DVec3;         // orientation⁻¹ · GalaxyPos::delta(position, g)
    pub fn direction_to_galaxy(&self, d: DVec3) -> DVec3;  pub fn direction_from_galaxy(&self, d: DVec3) -> DVec3;
}
impl SystemDef { pub fn placement(&self) -> Option<&Placement>; }
pub struct SkyStar { pub id: SystemId, pub direction: DVec3 /* galaxy axes */, pub distance: f64,
                     pub magnitude: f64, pub color: [f32; 3] }
impl StarCatalogue {
    /// stars_within(observer, radius ≤ 50 pc) (catalogue.rs:421-443) with magnitude ≤ limit,
    /// sorted by magnitude, then id; home itself excluded.
    pub fn sky_stars(&self, observer: &GalaxyPos, radius: f64, magnitude_limit: f64, lut: &ColorLut) -> Vec<SkyStar>;
}
pub struct DensityParts { pub disc: f64, pub bulge: f64 }       // stars/m³; disc + bulge == star_density bit for bit
pub fn star_density_parts(offset: DVec3) -> DensityParts;
pub fn luminosity_density(offset: DVec3, lut: &ColorLut) -> [f64; 3];   // W/m³ per linear channel; mean L pinned from sample_star (catalogue.rs:271) (A)
pub fn milky_way_radiance(observer: &GalaxyPos, direction: DVec3, exclude_radius: f64) -> [f64; 3];
pub fn bake_sky_rows(observer: &GalaxyPos, size: u32, rows: core::ops::Range<u32>, out: &mut [[f32; 4]]);
pub fn bake_volume(size: [u32; 3], out: &mut [[f32; 2]]);       // x-fast, nx·ny·nz texels, emission and optical depth per pc
pub const GALAXY_BAKE_VERSION: u32 = 2; // catalogue v2 (L7, L33)
```
- **Placement.** `SystemDef` has no `SystemId` or galaxy link today (`cp-universe/src/system.rs:97-103`),
  yet `FrameId::System` needs a `SystemId` (`cp-core/src/ids.rs:175`); home's id and position exist
  only as catalogue constants tied to the file by a string (`cp-universe/src/catalogue.rs:53-69`).
  The loader places hand-made systems from a table: `cubeplanet:home` → `HOME_SYSTEM_ID`,
  `HOME_POSITION` (`catalogue.rs:53-66`), so the catalogue and the file agree (U5). Orientation =
  `R_Y(galactic_node_deg)·R_X(galactic_tilt_deg)` from the system file, default identity (today's
  convention "axes parallel to the galaxy's", `cp-universe/src/lib.rs:26-28`). A hand-made system
  not in the table has no placement; the loader reports it.
- **Why a tilt.** Both the ecliptic (`home.toml:5-6`) and the galactic disc
  (`cp-universe/src/lib.rs:37-38`) are the XZ plane, so the Milky Way would run along the planets'
  band. L1 approves `galactic_tilt_deg = 60.2` for C1 (the real ecliptic's angle): a rotation about X keeps
  the galactic centre (−X from home) on the ecliptic, as in the real sky. Only directions change;
  positions, ids, the exclusion radius and every catalogue pin stay.
- **Milky Way.** The panorama (`bake_sky_rows`) is a line integral (128 steps to 25 kpc) of the
  luminosity density of stars too faint to be drawn, through a dust model (thin disc of 100 pc scale
  height, arm-modulated) for absorption and reddening (A), from 150 pc (`OBSERVED_RADIUS`, the outer
  radius of `observed_sky`), plus, between 50 and 150 pc, only the part of the same luminosity
  distribution (`sample_star`) whose apparent V exceeds 6.5 at the observer, in four 25 pc shells
  with their local density and extinction (catalogue v2, L7, L33); `milky_way_radiance(…,
  exclude_radius)` keeps its signature and integrates from `exclude_radius` without that remainder,
  and version 2 re-keys the disk cache; `bake_sky_rows` fills the row-local slice of an octahedral
  map, x-fast, exactly `size * rows.len()` RGBA texels (+Y at the centre, alpha 1) (cp-app
  parallelises it; cp-universe has no cp-jobs). Physical surface brightness ≈ 2e-8 lighting units
  (≈ 20.5 mag/arcsec², D).

### 3.9 Schema and validation (`schema.rs`, `document.rs`, `params.rs`, `system.rs`, WP-U2)
New **optional** keys; the closed key sets grow with them (`cp-universe/src/schema.rs:62-99`) and
unknown keys stay errors with file and line (`schema.rs:46`). The current `home.toml` loads
unchanged with the defaults of §2.3.

| Scope | Key | Rule |
|---|---|---|
| `[system]` | `distance_scale` | > 0; default AU / first planet's semi-major axis, or 1 for a star-only system |
| `[system]` | `galactic_tilt_deg`, `galactic_node_deg` | finite; default 0 |
| star | `temperature_k`, `luminosity_solar` | 500–1e6 K; > 0; defaults 5,772 K, 1.0 |
| cube body | `albedo`, `tint` (`"#rrggbb"`) | 0 < albedo ≤ 1 |
| cube body | `[body.atmosphere]`: `surface_density_kg_m3`, `scale_height_m`, `taper_m`, `extinction = [r, g, b]`, optional E5 `rayleigh_per_m`, `mie_per_m`, `mie_g`, `absorption_per_m`, `tint` | only with `atmosphere_height_m > 0`; positive finite; `0 < taper ≤ top` |
| cube body | `[body.generator_params]` | any keys: scalars, arrays, single-line inline tables; stored as an opaque `ParamTable` |

- The reader already supports sub-tables of the last element of an array of tables
  (`[body.orbit]`) and single-line inline tables (`cp-universe/src/document.rs:4-10`), so
  `[body.atmosphere]`, `[body.generator_params]` and `palette = { grass = "cubeplanet:gravel" }`
  need no reader change.
- **Storage.** The loader validates one `BodyDetails` per input body in the same order. `new`
  supplies defaults. The programmatic constructors and data read by WP-U1 and cp-app are
  ```rust
  pub struct BodyDetails {
      pub atmosphere: Option<AtmosphereDef>, pub photometry: Photometry,
      pub star_light: Option<StarLight>, pub generator_params: ParamTable,
  }
  impl BodyDetails { pub fn for_body(body: &BodyDef) -> Self; }
  impl SystemDef {
      pub fn new_detailed(key: impl Into<String>, display_name: impl Into<String>,
                          bodies: Vec<BodyDef>, details: Vec<BodyDetails>) -> Result<Self, DefinitionError>;
      pub fn details(&self, id: BodyId) -> &BodyDetails;
  }
  pub enum ParamValue { String(String), Integer(i64), Float(f64), Boolean(bool),
                        Array(Vec<ParamValue>), Table(ParamTable) }
  pub struct ParamTable(pub BTreeMap<String, ParamValue>); // Default = empty
  impl ParamTable {
      pub fn get(&self, key: &str) -> Option<&ParamValue>;
      pub fn iter(&self) -> impl Iterator<Item = (&str, &ParamValue)>;
      pub fn write_canonical(&self, out: &mut Vec<u8>);
      pub fn hash(&self) -> u64;
  }
  ```
- **`ParamTable`** (`params.rs`): entries sorted by key; `get`, `iter`, `write_canonical` (fixed
  order, LE u64 counts and byte lengths, UTF-8 strings, LE i64 or f64 bits, booleans as 0/1 bytes. Value tags 0–5 in enum order; tables and arrays encode their elements recursively), `hash` (FNV-1a of the canonical bytes). cp-universe never
  interprets it; cp-app maps it to a generator configuration (§5.1), and that configuration and its
  palettes enter `GeneratorIdentity.macro_hash` (`STREAMING.md:644-647`), so changed parameters are
  a new identity for caches, saves and joins (`ARCHITEKTUR.md` §6 cp-worldgen).
- **Tightening 1: reach.** The validation reach of a cube body's corners and air becomes
  `√3·(R + top)` instead of `√3·R + top` (`cp-universe/src/system.rs:838-839`), a true bound of the
  air shell (§2.4).
- **Tightening 2: air inside r_K.** Every body with air needs `R + top < r_K`, i.e.
  `top < 1.3816·R` (D).
- `home.toml` passes both (D): Kiesel's periapsis is 117.6 km against 49,329 + 4,763 m; every own
  reach lies inside its SOI (Heimat 49.3 km vs 1,036 km … Kiesel 4.8 km vs 11.7 km); every air top
  lies below its r_K (§2.4). Tests that pin the old boundary are updated with the reason stated
  (`ARCHITEKTUR.md` §2.7).

### 3.10 Identity and persistence (`identity.rs`, WP-U1)
```rust
impl SystemDef { pub fn canonical_hash(&self) -> u64; }   // fixed field order, LE, f64 bits, keys and details included
pub struct IdentityError; // implements std::error::Error
pub struct BodyTable { /* (key, BodyId), sorted by key */ }
impl BodyTable {
    pub fn new(system: &SystemDef) -> Self;
    pub fn persistent(&self, body: BodyId) -> Option<u32>;  pub fn body(&self, index: u32) -> Option<BodyId>;
    pub fn write(&self, out: &mut Vec<u8>);
    pub fn read(bytes: &[u8], system: &SystemDef) -> Result<Self, IdentityError>;   // remaps by key
}
```
- For `canonical_hash`, encode resolved system settings and bodies in key order. Refer to a parent by key. Include placement inputs, distance scale, spin, shape, orbit, generator key/seed and all validated body details (including opaque parameters). A derived field is reconstructed from those inputs. Hash the canonical bytes with FNV-1a-64.
- `FrameId` derives `Serialize` around a session-local `BodyId` (`cp-core/src/ids.rs:168-180`) and
  PHYSIK's save section will store scenes (`PHYSIK.md`, Determinism, saves, co-op). Persistent data therefore stores
  bodies as indices into the key-sorted `BodyTable` written with the save, never raw `BodyId`s
  (change P8). On disk use a u32 count, then for each key a u32 byte length and its UTF-8 bytes (LE, sorted by key). Reading binds each stored index to the current body's id by key. Duplicate, unordered or unknown keys, invalid UTF-8, truncation and trailing bytes are `IdentityError`s. Newly inserted bodies do not shift stored indices.
- **Body-id base rule (data contract, I18).** The home system keeps `0..n−1`. A later loaded system
  gets ids from a base above every id used in the session; ids are never reused in a session; GridIds
  and disk keys stay valid (`STREAMING.md:340-342, 788-803`). E4 builds no second system.

### 3.11 Procedural systems and warp (contract only)
- A procedural system is a pure function `procedural_system(entry: &StarEntry, version: u32) ->
  Result<SystemDef, DefinitionError>` of the star's id, seed (`cp-universe/src/catalogue.rs:95, 401`),
  temperature, luminosity and the generator version; keys `cubeplanet:s<16 hex digits of the id>`
  and `…_b<n>`; generators and parameters as data; validated by `SystemDef::new_detailed`;
  placement = the star's id and position and an orientation from its seed; elements valid at tick 0
  (I1), so a system visited late shows its planets where they are. Large telescopes showing
  planets of other stars (repo `docs/SPIELPLAN.md:317`) use `sky_objects` of such a system.
- Warp is a stage transition at a tick boundary from a scene of system A into the system scene of
  B at an arrival state given in B's frame: no frame conversion between systems, no galaxy scene.
  B's grids join cp-stream while its bodies are below 2 px, so the bootstrap without fade
  (`STREAMING.md:1156-1157`) is invisible.

---

## 4. Frames, precision and SOI — frozen on E4 day 0 (2026-11-30)

### 4.1 The ladder
| space | type | range in E4 | resolution (D) |
|---|---|---|---|
| voxel / lattice | `IVec3` | ±2^15 per body | exact |
| body frame, inertial body frame | f64 | ≤ 1.2e6 m (beyond: the system frame) | ≤ 2.3e-10 m |
| system frame | f64 | ≤ 2.07e7 m (Relikt's apoapsis, `home.toml:337-338`); map ≤ 2e21 m | 3.7e-9 m; 0.4 Mm at 2e21 m |
| galaxy | `GalaxyPos`, 2^40 m sectors | ±76 kpc (`cp-universe/src/catalogue.rs:121-123`) | 0.12 mm local (`cp-core/src/frames.rs:208-286`) |
| render | camera-relative f32 after f64 composition | per object | 0.0078 m at 2^16 m from the anchor voxel; ≤ 2 m at 3e7 m, sub-pixel at 247,517 px focal |

Reversed-Z depth `0.1/r` (`ARCHITEKTUR.md` §2.4) stays a normal f32 out to the galaxy (4e-22 at
8.2 kpc, D); no scaled-space pass (`ARCHITEKTUR.md` §11). The home system never crosses a galaxy
sector boundary (1.9e-5 of a sector around its centre, D).

### 4.2 Scenes and the SOI table (`soi.rs`, WP-U1)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scene { System, Body(BodyId) }
impl Scene { pub fn frame_id(self, system: SystemId) -> FrameId; pub fn ref_frame(self) -> RefFrame; }
pub const SOI_MARGIN: f64 = 0.005;
pub struct SoiTable { /* one entry per system body, indexed by BodyId */ }
pub struct SoiEntry { pub body: BodyId, pub parent: Option<BodyId>, pub children: Vec<BodyId>, pub mu: f64,
    pub radius: f64 /* Laplace; ∞ for the root */, pub kepler_radius: f64, pub air_top_level: Option<f64>,
    pub air_reach: f64 /* 0 airless */, pub bounding_radius: f64, pub scene: Scene }
pub enum SoiEventKind { ExitSoi { into: Scene }, EnterSoi { child: BodyId }, BelowKepler }
pub enum SoiSearch { Event { tick: Tick, kind: SoiEventKind }, Undecided { reached: Tick }, NoEvent }
pub struct RailsVerdict { pub eligible: bool, pub until: SoiSearch }
impl SoiTable {
    pub const MAX_EVALUATIONS: u32 = 4096;
    pub fn new(system: &SystemDef) -> Self;
    pub fn system_id(&self) -> Option<SystemId>;               // from the placement
    pub fn entry(&self, body: BodyId) -> &SoiEntry;  pub fn entries(&self) -> &[SoiEntry];
    /// Descending from the root: a child c is entered iff d < (1 − m)·R_c, or c is the current
    /// scene's body or an ancestor of it and d < (1 + m)·R_c. Root → Scene::System.
    pub fn scene_of(&self, p_system: DVec3, frames: &[BodyFrame], current: Option<Scene>, margin: f64) -> Scene;
    pub fn centre(&self, scene: Scene) -> BodyId;              // System → the root star
    pub fn conic_mu(&self, scene: Scene) -> f64;
    pub fn next_event(&self, system: &SystemDef, scene: Scene, conic: &Conic, from: Tick, until: Tick) -> SoiSearch;
    pub fn rails_verdict(&self, system: &SystemDef, scene: Scene, conic: &Conic, from: Tick, until: Tick) -> RailsVerdict;
    /// The same state at `tick` as a conic around the new scene's centre, epoch = tick.
    pub fn hand_over(&self, system: &SystemDef, from: Scene, to: Scene, tick: Tick, conic: &Conic) -> Result<Conic, ConicError>;
}
```
- **Radii, nesting, separation** are today's (`cp-universe/src/system.rs:124-129, 774-785, 826-909`).
  `dominant_body` returns the root's `BodyId` (`system.rs:438-455`) and `frame_id` maps every body to
  `FrameId::Body` (`system.rs:268-272`), although PHYSIK puts bodies outside every planet SOI into
  `FrameId::System` (`PHYSIK.md`, Principles, Scenes); both stay for E3, and `Scene` is the new truth. With
  `margin = 0` and `current = None`, `scene_of` equals `dominant_body_in` (strict `<`,
  `system.rs:444`) with the root mapped to `Scene::System`.
- **Hysteresis (decision D15).** Physics membership uses `SOI_MARGIN`: classification at a tick uses the previous scene. The current scene is saved and replicated with the island at tick boundaries (L2).
- **Events of `next_event`** at tick boundaries, with `conic.state_at(T)` and the ephemeris at T:
  1. `ExitSoi`: scene `Body(b)` and `r ≥ (1 + m)·R_b` — analytic outward crossing (§3.4);
  2. `BelowKepler`: `r < r_K(centre)` — first strictly inside tick (confirm the strict predicate even at exact equality); it covers atmosphere entry (§3.6);
  3. `EnterSoi(c)`: for a child c of the centre (the planets for the system scene),
     `|r − r_c(T)| < (1 − m)·R_c` with `r_c` from c's `KeplerOrbit::state` in the same inertial axes
     (`cp-universe/src/orbit.rs:187-203`). Conservative advancement: from tick T with gap
     `d = |Δr| − (1 − m)R_c > 0` the next candidate is `T + max(1, ⌊60·d/V⌋)` with V = a speed upper bound until the next analytic radius event plus the child's periapsis speed. For inbound open or radial arcs use vis-viva at the minimum reachable radius bounded below by r_K up to that event. Current speed bounds only an outgoing unbound arc. Neither body
     can close the gap earlier, so the first candidate where the predicate holds is the exact first
     tick; no bisection is needed.

  The earliest event wins; ties go 1, 2, then 3 in child id order. A search that spends
  `MAX_EVALUATIONS` returns `Undecided { reached }`; the caller re-schedules it at `reached`
  (`PHYSIK.md`, Stages, Rails, timer wheel).
- **Rails verdict.** Eligible iff `radius_at(from) ≥ r_K` and no `BelowKepler` comes before the
  first `ExitSoi` or `EnterSoi` in `[from, until]`. A hyperbolic escape whose periapsis lies in the
  past can therefore be eligible. An undecided search certifies only its checked prefix; resume at `reached` before advancing past it.
- **Hand-over.** Parent → child uses the child's own orbit state (`r' = r − r_c`, `v' = v − v_c`),
  planet ↔ system the planet's state relative to the star; no system coordinates. Jump in the
  system frame ≤ 1e-6 m and ≤ 1e-9 m/s (U2).

### 4.3 UniverseView (`view.rs`, WP-U1; frozen on E4 day 0 (2026-11-30))
`cp_universe::UniverseView` supplies `PHYSIK.md`'s `WorldView.universe`.
```rust
pub trait UniverseView: Send + Sync {
    fn tick(&self) -> Tick;
    fn system(&self) -> &SystemDef;  fn soi(&self) -> &SoiTable;
    fn frames(&self) -> &[BodyFrame];                                   // at tick(), system frame
    fn scene_frame(&self, scene: Scene) -> BodyFrame;                   // System → IDENTITY
    fn convert_state(&self, from: RefFrame, to: RefFrame, p: DVec3, v: DVec3) -> (DVec3, DVec3);
    fn scene_of(&self, p_system: DVec3, current: Option<Scene>) -> Scene;   // margin SOI_MARGIN
    fn gravity(&self, body: BodyId) -> &GravityField;                    // PHYSIK.md, Forces, Gravity
    fn air_density(&self, body: BodyId, p_body: DVec3) -> f64;          // PHYSIK.md, Forces, Aero
    fn insolation(&self, body: BodyId, p_body: DVec3) -> Insolation;
}
pub struct TickUniverse<'a> { /* &SystemDef, &SoiTable, tick, frames computed once */ }
impl<'a> TickUniverse<'a> { pub fn new(system: &'a SystemDef, soi: &'a SoiTable, tick: Tick) -> Self; }
```
`TickUniverse<'_>` implements `UniverseView`. cp-sim builds one `TickUniverse` per tick (one frame per body, D) and passes it as
`WorldView.universe` (`PHYSIK.md`, Interface, WorldView). Tides and third bodies are omitted (`PHYSIK.md`, Time stepping, Fictitious forces).

### 4.4 Render frame F, environment body N, rebase
- **N** = argmin of `a_b` over cube bodies with `a_b < 25·R_b` (a = level altitude, I11), switching
  to M when `a_M < 0.8·a_N`, lost above `27.5·R_N`. Heimat → Kiesel: N switches ≈ 43 km above
  Kiesel (D).
- **F by mode** (decision D11):

  | Mode | F |
  |---|---|
  | eye | N's body frame; the system frame when there is no N |
  | telescope | the tracked target's body frame; N's frame for stars and points |
  | map | the focus body's frame while D < 20·R_focus; the system frame beyond |

  The displayed main subject is static in render space, so TAA's depth-based reprojection
  (`cp-render/src/shader/wgsl/voxel/taa.wgsl:3-5, 141-153`) is exact for it. Every other drawn body
  moves ≤ 0.05 px per frame on ×1 routes (D: worst ≈ 0.04 px for Kiesel in Heimat's frame at the N
  switch, ≈ 0.014 px for Thalassa at closest approach); U21 measures it. In telescope mode Heimat's
  own terrain moves ≈ 16 m/s in Kiesel's frame (≈ 8 px per frame at 1 km in a 2° view, D), so
  telescope routes and shots track targets ≥ 20° above the horizon until H-F4 exists.
- **Rebase protocol.** When the displayed view's F changes from A to A′ before frame n:
  1. `T = relative_transform(A → A′)` from the frames of frame n − 1's instant; cp-app calls
     `VoxelRenderer::rebase(T)` (H-F5), which maps the previous camera and every object's previous
     pose by `p′ = R·p + t`. The previous object matrices are invariant under a common rigid
     transform (`cp-render/src/voxel/camera.rs:279-310`), so the rebase is exact and `is_cut`
     (`taa.rs:117-126`) sees no jump;
  2. every camera state of that view converts with `convert_state` / `convert_orientation`;
  3. frame n's poses are set in A′. `StreamFrame.taa_cut` stays false, so no LOD transition is
     instantaneous (`STREAMING.md:1149-1151`). GridViews are per grid lattice and do not see F
     (`STREAMING.md:329-331`).

  Fallback without H-F5: one counted TAA cut per change (fails U21; recorded).
- **Inputs in render space.** `Lighting` and the light table are expressed in render axes. When
  F ≠ N (telescope), cp-app sets `fog_base` so that the renderer's altitude
  (`camera.position·up − fog_base`, `cp-render/src/voxel/renderer.rs:1300`) equals the camera's
  altitude above N, and cloud opacity 0, because the camera-anchored cloud layer
  (`lighting.wgsl::clouds`) would slide in a foreign frame (A: no clouds in telescope views).

### 4.5 Camera attitude, speed law, clock and warp
- **Attitude.** 6-DOF eye camera (position, orientation quaternion, velocity in F), not E2's
  yaw/pitch camera with +Y up (`cp-app/src/scene/mod.rs::SceneCamera`). Screen-up eases towards
  `GravityField::up` of N at 1 rad/s and rolls over at edges (`STREAMING.md:1328-1330`). Below
  `max(2·top, 20 km)` altitude the attitude co-rotates with N; above, it holds inertial
  (counter-rotated by F's angular velocity), blended over 10 km (prototype
  `src/physics/rocket.rs:185-196`).
- **Speed law** (§2.3, decision D16). Below 3 km it is E3's free-fly law `10·(1 + h/10)`
  (`cp-app/src/scene/cube.rs::FreeFly::speed`; `STREAMING.md:1366-1367`); above, E3's 3,000 m/s cap is lifted.
  The distance to a surface then halves in at most ln 2 = 0.69 s, one LOD level per 0.69 s
  (E3 tests ≈ 0.97 s per level at 321 m/s, `STREAMING.md:166-168`). Shift is × 5, not E2's × 6
  (`scene/cube.rs::FreeFly::speed`): with × 5 the step per 60 Hz frame stays ≤ 0.84 × the cut distance
  `max(50 m, 0.1·a)` at every altitude (D); with × 6 the step is `0.1·a + 1 m`, above the cut
  distance from ≈ 490 m on, and every frame would cut. Free flight Heimat surface → Kiesel takes ≈ 17 s (two legs of `ln((10 + 53 km)/10 m)`,
  D); routes at the route law take ≈ 26 s.
- **Collisions.** The camera keeps ≥ 1.7 m above the generated surface of N (`surface_height`,
  `cp-worldgen/src/cube/source.rs`, `CubeHillsSource::surface_height`). At Sonne, let q be the
  eye in the rotating star frame. Keep the Euclidean distance to the cube
  `sqrt(Σ_i max(abs(q_i) − R_sun, 0)²) ≥ 0.5·R_sun`, including during rotation.
- **Clock and warp.** The scene clock is a tick counter plus `FixedClock` alpha
  (`cp-core/src/time.rs:85-153`). Warp W ∈ {1, 10, 100, 1000} advances W ticks per real tick
  (alpha 0 for W > 1); routes map route time to game time piecewise linearly. The universe is
  analytic (I2), so every warp gives the same state at a tick. Bodies moving in F at warp smear
  without H-F4 (recorded; U21 binds at ×1).

### 4.6 Precision budget (D)
- A state through system coordinates (≤ 2.07e7 m, ulp 3.7e-9 m) costs ≤ 10 ulp ≈ 4e-8 m; a pose
  through `relative` < 1e-7 m; a parent → child hand-over ≤ 2e-10 m. Each is ≥ 4 orders below
  `PHYSIK.md`, test 22.
- A far body's local-to-render translation ≤ 2e7 m: 1 m in f32, 5e-8 rad, 0.012 px at 247,517 px.
- Vertex offsets from the anchor voxel ≤ 2·E = 65,536 m: 0.0078 m
  (`cp-render/src/voxel/camera.rs:304-310`); a test already gives identical matrices 3,000 km out
  (`camera.rs:403-422`).
- Star positions are f32 parsecs relative to home (ulp 3.8e-6 pc at 50 pc); the camera offset from
  home is passed as an f64 split into two f32 (parallax in the map).

---

## 5. Streaming several bodies

### 5.1 Worlds, sources, grids
- **One world per cube body**: `VoxelWorld::new(source, tables, WorldConfig { cache_bytes,
  ..WorldConfig::for_root_level(root_level) })` (`cp-voxel/src/world.rs:16-22, 38-54, 75`;
  `STREAMING.md:251, 276-277`) with the cache budgets of §2.3. The star has no grid
  (`cp-universe/src/body.rs:330-335`).
- **Sources** (E4's factory, `cp-app/src/universe/generators.rs`): key + seed + `generator_params`
  → `BaseSource`. `cubeplanet:cube_hills` → `CubeHillsSource::new(seed, CubeShape, config, palettes,
  flags)` (`STREAMING.md:631-632`) with `config` deserialised from the parameters over the
  defaults — `CubeHillsConfig` already has `#[serde(default, deny_unknown_fields)]`
  (`cp-worldgen/src/cube/field.rs:52-54`) — and palette remaps `palette = { role = "key" }` through
  `PaletteKeys::with` (`cp-worldgen/src/palette.rs:214-219`), rotated per face
  (`STREAMING.md:572-575`). Absent parameters fall back to E3's rules: relief
  `min(1, edge/40,960)`, landmarks only on `cubeplanet:heimat` (`STREAMING.md:549-551, 680-690`).
  `cubeplanet:cube_flat` → `CubeFlatSource`; a plane generator or an unknown key on a cube body is
  an error. Heimat has no parameters, so its `GeneratorIdentity` equals the E3 cube scene's and the
  disk mesh cache is shared. With H-G1 WP-G's builder is reused.
- **Grid per cube body b**: `GridDesc { grid: GridId::Body(b), roots: RootSet::body(L),
  cache_salt: Some(hash_str(key)), cube: Some(CubeFrame { centre: (o, o, o), half_edge: R }) }`
  (`STREAMING.md:320-324, 340-342, 1324-1327`), all added at scene start (bootstrap without fade,
  `:1156-1157`), Settle once (I13).
- **Render object per body**: bounds = root box `[−E, E)³`, `set_object_lattice_centre(object, o)`
  (`cp-render/src/voxel/scene.rs:619`), up mode per chunk as `STREAMING.md:968-969`, light slot,
  object fade and ground-map set per object (H-F3, H-F6). At most 256 objects
  (`cp-render/src/voxel/renderer.rs:141`).

### 5.2 Views and GridViews each frame
- **Views** (`STREAMING.md:95-96, 326-331`): exactly one Primary (the local player's eye, also while
  the telescope or map is displayed); a Frustum view for the telescope while it is held; a Frustum
  view for the map while it is open; one Omni view per other observer camera (route `observer`;
  later cp-net). Adding or removing a view causes one full walk (`STREAMING.md:1113-1114`),
  accepted at mode switches.
- **GridView** per (view, grid B), from the view's camera c in its frame A:
  - `p_s = ref_frame(A).point_to_parent(c.pos)`, `v_s = ref_frame(A).velocity_to_parent(c.pos, c.vel)`;
  - `eye = body_to_lattice(frames[B].point_to_body(p_s))` (`cp-universe/src/body.rs:212-214`) —
    the renderer's own anchor formula (`GridPose::frame_to_grid`, `cp-render/src/voxel/camera.rs:94-96, 286`);
  - `view_to_grid = frames[B].orientation⁻¹ · ref_frame(A).orientation · c.orientation`;
  - `velocity = frames[B].velocity_to_body(p_s, v_s)` (`cp-core/src/frames.rs:119-122`);
  - `up = GravityField::up` of B at the eye (`cp-universe/src/gravity.rs:91-99`);
  - `draw` per §5.3.
- **Priorities.** In eye mode the Primary has weight 1.0 and the governor's bias
  (`STREAMING.md:447-459`). While the telescope or map is displayed, the Primary gets `lod_bias` 1.5
  (its cut is kept coarser, ≈ 1,100–1,550 chunks at eye level, D from `STREAMING.md:1301`) and the
  displayed Frustum view gets the governor's bias, because it drives the GPU time. Returning to the
  eye re-refines from the memory mesh cache (`STREAMING.md:1213-1216`).
- **Telescope GridViews** have `draw = true` only on the target grid (`GridFrame.views` is per grid,
  `STREAMING.md:332-333`).

### 5.3 Draw flags, representation, eye quantisation
- **Representation** per body and displayed view (`s = edge·f/d`, edge-on, f of the real viewport,
  uncapped): `s ≥ 4` geometry; `2 ≤ s < 4` hand-over (object fade `round(16·clamp((s − 2)/2, 0, 1))`,
  point weight `1 − level/16`); `s < 2` point. From 20 px down a far body's light passes to the
  analytic far cube (§6.6, L32); the draw flags and the object fade are unchanged by it. `draw` of a body's GridView in the Primary, map and
  Omni views is true while the body's size in that view is ≥ 2 px or it is N; a telescope view
  draws only its target (§5.2); a grid none of whose views draws keeps only its roots
  (`STREAMING.md:1135`).
- **Bodies behind the sun.** Cull a farther body only when the projected stellar hull fully covers
  its footprint. At partial overlap compare the ray’s first stellar face depth with the body depth
  per covered pixel. In the covered part, H-F2 treats geometry behind the star as background
  (sky/cloud colour and T), so the post-TAA star covers it without adding its light to that
  geometry. Nearer geometry keeps its normal depth and T = 0. Points use the same depth order.
- **Far-grid eye quantisation (decision D20).** For a view and grid with `dist(eye, root box) >
  4·D_root`, cp-app passes the previously passed eye (velocity 0) until the true eye has moved more
  than 1 % of that distance. There `e < 0.25·σ_max·1.025 < 1/1.15` (`STREAMING.md:1063`), so no LOD
  decision changes, while the walk's odometer (`cp-stream/src/select.rs`, shared `Walk::odo`) stops accumulating the kilometres per second a far rotating lattice moves (≈ 2 km/s
  in Thalassa's frame at 2,192 km: `ω_H·d`, D). H-D2 would make the rule unnecessary.

### 5.4 Budget arithmetic (D, A)
| Situation | Desired resident chunks |
|---|---|
| eye at S on Heimat | 2,400–3,500 (`STREAMING.md:1301`) + 7 × 8 roots ≤ 3,560 |
| eye on Kiesel | Kiesel at eye level ≤ 2,200 (A: a 5.5 km body) + Heimat at level 9 ≈ 40–64 + roots |
| 2° telescope on Kiesel from S | Primary at bias 1.5 ≈ 1,100–1,550 + 430–520 (≈ 220–260 with H-D1) ≤ 2,100 |
| other eyepieces on Kiesel; 1° on Thalassa | ≤ 300 each in addition |
| map at block level over Kiesel | ≈ 1,500 (A) + Primary at bias 1.5 |
| mid-transfer, interplanetary | ≤ 300 |

All stay below the 4,400 admission line (`STREAMING.md:1118-1124`); U24 forecasts them. The
in-frustum cap counts only the Primary frustum (`STREAMING.md:1132-1134`), so a displayed telescope
or map view draws ≤ ≈ 900 chunks outside that count; the frame-time gates bound it.

### 5.5 Glue and body albedo (`cp-app/src/universe/glue.rs`)
- **Glue.** E3's `PreparedBackend` resolves `ChunkKey.grid` through its registration map. `SceneSink` borrows `VoxelScene` and `SinkState`. E4's `UniverseBackend` uses `MeshBackend::prepare(&self, key: ChunkKey, mesh: &ChunkMesh)` on workers (`STREAMING.md:347-356`).
  Without H-G1, E4 implements both with the same upload rule (`STREAMING.md:719-726, 1341-1349`); a
  test compares the prepared ranges with WP-G's on 200 keys.
- **Body albedo (decision D19, L32).** `prepare` takes the regular quads of every layer of a
  root-level mesh, each with its own face f (its normal), and splits them into root cells. A cell
  counts for f when `Face::from_dominant_axis` of the centre of its face towards f, in body-centred
  coordinates, gives f. Its column is f with the cell's two tangent lattice indices (whole-body
  integers, never chunk-local indices or truncated metres). Its candidate holds that centre's height
  along f and the linear average colour of the quad's own material (`GpuMaterial.average_color`, the
  face material the G-buffer draws) times the ground tint of the material's tint class at that
  centre (`albedo::ground_tint`: class 0 untinted, class 3 the class tint only). A re-prepared chunk
  replaces every candidate it gave before; per column the greatest height over all root chunks wins,
  so retries, edits and the order of `prepare` give the same result. `BodyAlbedo.faces[f]` is the
  unweighted mean over the columns of f that have a candidate; a face without any candidate after
  the switch keeps `albedo · tint`. The six means are cached and refreshed whenever a root chunk's
  candidates change (it is prepared again or becomes void). Points, the far cube, the hand-over, moonlight,
  planetshine and the exposure field use them (L28), so point and geometry share the colour a
  distant observer sees; buried faces (sea floor under water, ground under canopies) do not count.
  `albedo · tint` from the system file serves on all six faces until every one of the eight root
  chunks has either been prepared or finished its build without a quad (a void root contributes no
  candidate and counts as contributed; `prepare` is not called for it, so the switch reads the root
  nodes' build state from the streamer, and a root chunk that becomes void drops the candidates it
  gave); probes and repeat shots measure after that switch.
- **Sink fallback for H-F3's fade.** Without object fade the sink sets every resident chunk of a
  hidden body to `FadeCmd::Hidden` (only roots exist then; hidden items draw nothing,
  `STREAMING.md:888-893`) and the hand-over is a hard switch at 2.0/2.4 px.

### 5.6 Cross-grid occlusion and optional WP-D requests
E4 needs no cross-grid occlusion (decision D18): far bodies are root-only at every home-system distance (§2.4),
so other grids' boxes (`STREAMING.md:1105`) save nothing. Optional requests: H-D1, Frustum views
use core occlusion when the eye lies outside the core (halves the telescope demand); H-D2, the
odometer and the slack are per grid. E4 depends on neither.

---

## 6. Sky, points, stars, phases, eclipses

### 6.1 Pass order and data flow
Today's passes run in declared order, each at most once (`cp-render/src/frame_graph/mod.rs:11-13`;
`cp-render/src/voxel/pipelines.rs:743-757`). With E4 (H-F1, H-F2):
1. cull, gbuffer (E3 fade in albedo A, light slot in material B), hiz, cull_late, gbuffer_late; then
   the legacy renderer's overdraw view, or E4's `eclipse_tiles` compute pass (§6.7; E4 draws its
   overdraw view after TAA, item 5);
2. lighting: slot 0 with `universe_sun`, `universe_extra` and the ambient scale, mixed with
   `universe_far_pixel` by `far.y` at orbital distance (§6.2, L32); slots ≥ 1 with
   `universe_far_pixel`; background alpha = T, geometry alpha 0, no solar core in the
   background;
3. `after_lighting` (optional E4 slot, HDR load/store; available to the extension before TAA);
4. taa: colour and alpha resolved; history rescaled by the pre-exposure ratio (H-F7);
5. E4 only (L32): on overdraw-debug frames the overdraw view, after TAA into the `Rg16Float`
   velocity target (debug frames skip `far_terrain`); otherwise **`far_terrain`**, on frames with a
   `FrameExtras` where a body whose projection reaches the view has a cube share `far.x` > 0, a rim
   weight > 0 or a geometry weight strictly between 0 and 1 (slots ≥ 1 from 20 px down to the point
   at 2 px, and any body, slot 0 included, in its rim band): a full-screen pass that writes the TAA
   output with the hand-over and rim correction of far terrain (§6.6) into the HDR target, then the
   far bodies' projected hulls, which multiply T in the HDR alpha by each other body's `T_k` (§6.4,
   §6.6) and raise the receiver depth to the front of each body's bounding sphere where its hull
   covers the pixel (elsewhere the scene depth). Composite and the sky pass then read these outputs;
   the TAA history keeps the unmodified resolve (§6.7);
6. **`sky_layer`**: `FrameExtras::record_sky` into the sky target, reading `depth` and the T in
   `resolved` (§6.7; on `far_terrain` frames that pass's outputs); the analytic far cubes add their
   faces here, each limited to 60,000 by a MIN-blend quad over its own pixel box (§6.6, L32; the
   full-screen `limit_hdr` of the `render_with` entry serves probes only);
7. composite: `AgX(hdr.rgb·exposure + sky.rgb)` (sky already weighted and pre-exposed);
8. bounds;
9. **`overlay_3d`**: `FrameExtras::record_overlay_3d` on the output, depth read-only (map lines,
   rings, markers, eyepiece mask);
10. overlay: HUD and labels (`FrameInput.overlay`, recorded last in `cp-render/src/voxel/renderer.rs`).

The render target size equals the output size (`TransientSize::FULL`, `pipelines.rs:732-742`), so the
depth, T and sky target share one size; a later render-scale governor (`ARCHITEKTUR.md` §7)
would sample depth with nearest-depth upscaling (A).

### 6.2 The body light model
**Slot 0 (N), direct light.** The sun only. For a pixel p on N:
`E(p) = E_top · C(e_p, a_p) · H_0(p) · ecl_0(p)`, where
- `e_p` = elevation of ŝ above `up(p)` = normalised ∇ρ_N(p) from `universe/body_shape.wgsl`
  (continuous across edges, §3.5); `a_p` = altitude ρ_N(p) − R;
- `C(e, a) = exp(−k_rgb·m(e)·f(a))·smooth(−1°, 3°, e)·(1 + 1.5·dusk(e))`: E2's daylight sun curve
  (`cp-app/src/scene/sky.rs:144-150`) with the Kasten–Young air mass `m` (`sky.rs:86-95`) and the
  column fraction `f` of N's atmosphere (§3.6; a 16-entry table in the universe data); so the
  camera's own face equals E2's `sun_color`;
- `H_0(p) = 1 − smoothstep(0, w, chord)`: the own-body self-shadow — the chord of the ray
  `p + t·ŝ` through N's reference cube shrunk by δ, by slab test, with `δ = 0.00254·R` and
  `w = 0.00366·R` (52 m and 75 m on Heimat, the prototype's `direct_sun`,
  `src/client/render/shaders/sky.wgsl:39-42`) (A). It hides the far side and cuts the reference
  cube hides; a face whose plane has the sun more than 1° below gets no direct light through C,
  risers included.

Where `far.y` = 0 there is no owner-face normal anywhere in the terminator, so no seam follows the
diagonal ownership planes (decision D5; bild's per-face rule switched hard there,
`STREAMING.md:514-515`). The footprint prefilter below blends towards the owner face's normal by
`far.y` (L17, L32).
`frame.sun_color` stays daylight's value at the camera for the sky, clouds and glow terms.

**Slot 0, other terms.** `universe_extra`: one planetshine source (the brightest of the other
bodies as seen from N: Kiesel from Heimat, Heimat from Kiesel) as an unshadowed Lambert term with
its own horizon factor, plus the map fill (3 % neutral, map mode only, A). The sky and ground
ambient of slot 0 are scaled per pixel by `s_amb(p) = clamp(day(e_p)/max(day(e_cam), 0.05), 0, 1)`
with `day(e) = smooth(−6°, 20°, e)` of `daylight` (`sky.rs:152`): 1 on the camera's face, → 0 on
faces in night, so from orbit Heimat's night side is not lit by the camera's day sky.

**Far body k (slot ≥ 1).** With albedo, normal and emissive from the G-buffer and v̂ the view
direction:
1. `L = albedo/π·[E_k·max(n·ŝ_k, 0)·H_k(p)·ecl_k(p) + E_shine,k·max(n·ŝ_shine, 0)] + emissive`,
   where `H_k` is the §3.7 polygon area fraction above k’s local horizon times
   `1 − smoothstep(0, w_k, chord_k)`. Clip by the half-plane defined by k’s up at p only
   when the horizon intersects the source bound. E_k uses k’s centre distance (`(8,192 km/a)²` relative to
   Heimat: Cinder 7.46, Ignis 3.47, Thalassa 1.86, Glacia 0.555, Zephyr 0.319, Relikt 0.176, D);
2. own haze (bodies with air, interim until E5): `L′ = L·T_b + H_b·(1 − T_b)`,
   `T_b = exp(−τ_b/max(up_k(p)·(−v̂), 0.05))` per channel, `H_b` = k's sky tint lit by
   `max(up_k·ŝ_k, 0)^½`;
3. camera atmosphere: `L″ = L′·T_cam(v̂) + S(v̂)` with `T_cam = exp(−k_rgb·m(e_v)·f(a_cam))` (→ 1 in
   space) and `S` = the sky gradient in v̂ without the stellar core, times `air()`
   (`lighting.wgsl::sky`): beyond the atmosphere the whole column lies in front, so the day-time
   moon is pale and blue-washed;
4. clouds over it: `mix(L″, cloud.rgb, cloud.a)` with the camera's cloud layer;
5. alpha 0 (geometry).

**Footprint prefilter and material mean (L17, L32).** Where `far.y` > 0 (§6.7), `universe_far_pixel`
moves the self-shadow sample towards its central projection onto k's reference face of the dominant
body axis, and blends `up_k` and n towards that face's outward normal, each by `far.y`. Horizon,
self-shadow, the direct and planetshine Lambert terms and own haze (through `up_k`) use the blended
values; eclipse (at the pixel's own position), emission, camera air and clouds do not depend on
them. Where `far.w` > 0 the G-buffer albedo blends by `far.w` towards that face's D19 colour
(`face_albedo`, §5.5, §6.7). Slot 0 uses the same `far.y` and `far.w`
times `1 − w_s`, with the ground weight `w_s = 1 − smoothstep(0.05·R_N, max(top_N, R_N), a_cam)`
(1 on the ground, 0 in orbit); its `far.x` and `far.z` stay 0. Slot 0 returns
`mix(slot-0 shading, universe_far_pixel, far.y)` and scales N's background limb glow by
`1 − far.y`, so N leaving slot 0 shows no step. For Heimat at the 1080-line reference viewport
`far.y` rises from 0 at about 50 km altitude to 1 at about 260 km.

No sky ambient and no plane fog reach far bodies, so Kiesel's night side is not lit by Heimat's
blue day sky, bodies are not fogged away (E3's interim fog would hide a body 100 km away between
≈ 2 and 7.5 km altitude, `STREAMING.md:1333-1334`, D), and Kiesel is drawn under the clouds.

**Ground maps.** Each body samples its own face-map set (H-F6); without H-F6, Heimat's maps serve
every body (Kiesel then reads the central 13 % of Heimat's maps).

### 6.3 Eclipses
- **CPU pre-cull per receiving slot.** Bound source, occluder and receiver by spheres of radius
  √3 times their half-edge. Reject only boxes provably outside all receiver-to-source rays
  (e.g. outside the convex hull of receiver and source bounding spheres). The per-pixel cone
  test also encloses every stellar corner. The §2.3 limits remain two occluders per slot, eight
  per frame. The headless CPU visibility query accepts all system occluders.
- **GPU.** `universe/eclipse.wgsl` computes §3.7’s visible fraction from the oriented polygons in
  f32 at each receiving pixel. Partial coverage is the penumbra. Both its width and its cross-section
  follow the source orientation. Test the geometric factor before applying an atmospheric umbral
  glow floor of `0.01·glow_rgb` (A). Kiesel can cast an umbra on Heimat, and Heimat on Kiesel.
- **Camera and transits.** The same CPU fraction f dims sky colours (zenith × `(0.02 + 0.98f)`,
  horizon × `(0.3 + 0.7f)`, A) and the frame’s direct sun colour. Lit bodies take their own
  `sun_visible` from `sky_objects`; with an occluder listed for their slot, points and far cubes
  use the per-face visibility `v_f` of §6.4 (L32). For the resolved stellar image, mask the actual occulted part
  with foreground depth/T or nearer point coverage. Apply each obstruction once. For the unresolved
  sun, integrate the visible fraction before distributing its flux over the splat.

### 6.4 The sky layer
`Rgba16Float` at output size, cleared to 0 each frame, every value pre-exposed by the frame's total
exposure and clamped at 60,000; drawn unjittered with the exact galaxy → render rotation.
- **Weights.** The sky pass reads T and the depth from `ExtrasContext` (§6.7; on `far_terrain`
  frames that pass's outputs: T re-cut at far-body rims and multiplied by the projected hulls'
  transmissions, and the receiver depth, L32). Stars, the Milky Way, the galaxy volume and points behind the stellar face
  are masked by its pixel coverage. A far body's projected hull hides stars, the Milky Way, the
  galaxy volume and farther sources by the transmission of §6.6 (L32); nearer points stay visible.
  The cube sun and every sky contribution behind foreground scene depth are weighted by T (0 on
  foreground geometry, `1 − cloud alpha` on background). A point nearer than the depth at its pixel
  is drawn at full weight. In reversed Z its depth is `0.1/d`; in the mixed point/geometry band
  (0 < point weight < 1) of slots ≥ 1 it is `0.1/(d + √3·R)`, the back of its bounding sphere, and
  there the far-body pass adds `max(0, 1 − cloud alpha − T)` of the point's profile on pixels whose
  receiver is the body's own hull or terrain, so the point keeps its flux over its own terrain
  (L32). Point bodies crossing in front of drawn bodies (Kiesel as a point in front of Heimat seen
  from beyond 2,572 km; transits in the map) stay visible. (A): such front points ignore the
  camera's cloud layer.
- **Stars.** `sky_stars(HOME_POSITION, 50 pc, 17.0, …)` (17 = the naked-eye 6.5 plus the 1 m
  aperture's +10.5, D) once at scene start on a dedicated thread
  (Background jobs starve under Streaming load, `STREAMING.md:1191-1194`), ≈ 52,000 stars (D,
  `catalogue.rs:75-77`; 85,000 cells visited, D), uploaded once (24 B per star, ≈ 1.25 MB). Flux
  `10^(−0.4m)·E_m0·star_gain·aperture_gain`, per-channel extinction `exp(−k·m(e)·f(a_cam))` along
  the star's direction, × exposure; splat and glare as §2.3; peaks below 2^−12 skipped.
  `star_gain` 1 (A: physical). Daylight hides stars by contrast (≈ 7e-5 per pixel against a sky of
  ≈ 0.5, D); there is no hashed star field (`src/client/render/shaders/sky.wgsl:194-209` is
  rejected: it shimmers).
- **Points.** ≤ 16 from the CPU: direction, depth, `flux_rgb = lambert_cube_flux(BodyAlbedo_f ·
  v_f) · sun colour · T_cam(dir)`, with the sun's irradiance at the body, pre-exposed, with the
  hand-over weight. `v_f` is face f's stellar visibility: the 16-point mean over the lit face when an
  occluder is listed for the slot, otherwise the body's `sun_visible`; `far_faces` carries the same
  `v_f` (§6.7, L32). Until all eight root chunks have contributed, `BodyAlbedo` is the system file's
  `albedo · tint` on every face; afterwards it is the measured albedo of §5.5, which already carries
  the ground-map tint, so no second tint factor applies (L28, L32).
- **Sonne (L11).** Intersect the unjittered ray with the spinning cube in its local frame. The
  first face hit supplies its normal and face coordinates `u,v ∈ [−1,1]` (§2.3 of ARCHITEKTUR).
  Use the projected faces for one-pixel analytic edge coverage, including pixels on shared edges.
  For each face use the profile `(0.4 + 0.6μ)·(1 − 0.2·max(abs(u),abs(v))²)`, where μ is the
  cosine between its outward normal and the ray towards the observer. Multiply by a positive,
  deterministic granulation and spot pattern keyed by face and local UV. It co-rotates with the cube.
  For the full unobscured silhouette S normalise this combined weight W in solid angle:
  `I(ω) = (1 − ε)·E_cam·W(ω)/∫_S W dΩ`. Allocate ε = 1e-6 of the flux to a corona whose intensity
  outside S falls exponentially with shortest angular distance to the outline (e-folding width
  0.1·√Ω_S, where Ω_S is the full core solid angle).
  Normalise over the full outline before viewport clipping, eclipses, extinction and exposure.
  Thus rotation redistributes the same luminosity-based flux. Occulting the core reveals the corona.
- **Sampling and mirrors.** Size is the square root of the projected hull area in output pixels,
  before viewport clipping. Below 1.5 px draw the §2.3 splat with the same integrated flux including
  the corona. Use the same telescope gain on both sides of this solar hand-over (unity). At and
  above 1.5 px draw the resolved cube. With E4 active, the lighting-pass
  background omits `sun_core`. On mirror rays `sun_core` uses the reflected ray’s first stellar face,
  the same pose, face radiance and filtered polygon edges. The inactive E2/E3 path keeps its
  original background and reflection (U11).
- **Milky Way.** An octahedral 1024² `Rgba16Float` panorama (8 MiB) from `bake_sky_rows` at scene
  start (jobs, disk-cached by catalogue version, `GALAXY_BAKE_VERSION` and `SystemId`), rotated by
  galaxy → render each frame, weighted by T. The galactic tilt (C1) puts the band ≈ 60° from the
  planets' band.
- **Galaxy volume** (map, D > 30 pc): a 256 × 64 × 256 RG16F volume (16.8 MB) from `bake_volume`,
  ray-marched at full resolution with ≤ 64 steps and early termination; fallback 32 steps (A).
- **Catalogue v2 (L7).** The 50 pc sample retains stars down to the telescope limit. From 50 to 150 pc, `observed_sky` adds individually generated catalogue stars whose apparent V magnitude reaches 6.5 at the observer. Both samples use the same positions, flux law and colour table. The visitable-cell digest stays pinned, and the outer sample has a separate digest over its sorted IDs and magnitudes. U16 confirmed 48 stars in the v1 night capture against a requirement of 300. The Milky Way panorama uses the same 150 pc constant: its full diffuse light starts at 150 pc, and between 50 and 150 pc it carries only stars fainter than V 6.5 (§3.8, `GALAXY_BAKE_VERSION` 2). With v2, 245 of 249 candidates were confirmed at the planet-lit night start (P = 14,607, L30, L33).

### 6.5 Day, night, exposure (`cp-app/src/universe/light.rs`)
- **Sky colours** come from E2's unchanged `daylight(Sun { elevation, azimuth })`
  (`cp-app/src/scene/sky.rs:143-212`) at the camera's local up; directions are rotated into render
  axes. `daylight` holds `zenith_dusk` and a 0.25 dim floor all night (`sky.rs:152-168`), so E4 adds,
  below −6° sun: a night floor of ≈ 6e-9 lighting units (≈ 22 mag/arcsec², A), the moonlit sky
  `daylight(moon direction) × E_moon/E_sun` (colours only), Heimatshine, all × the eclipse dimming of
  §6.3. E2 is untouched (A18).
- **Space and clouds** through E3's `set_space(space, cloud_opacity)` (`STREAMING.md:979-983`):
  `space = smoothstep(0.5, 1, a_cam/top)` for bodies with air, 1 for airless bodies and the system
  frame; cloud opacity `1 − smoothstep(2 km, 4 km, a_cam)` with air, 0 airless or when F ≠ N. E3's `scene/cube/light.rs::space_factor` also handles zero atmosphere height explicitly.
- **Fog:** E2's density and 300 m scale height (`sky.rs:61-66`) along the camera's up; not E3's
  uniform interim fog above 2 km.
- **Exposure and pre-exposure (H-F7).** `P = daylight.exposure · A(E_eff)` (§2.3). On ground with
  air, E_eff is the horizontal illuminance at the camera from sun, moon, Heimat, the other
  reflecting bodies above the horizon (L30) and sky plus the floor (moonlit: A ≈ 460; moonless and
  planet-free: ≈ 8.3e5, so P ≈ 3.7e6 with the night gain 4.5, D, L33). With altitude it blends towards a field meter:
  the light of the resolved bodies in the view frustum, over the full screen width and height
  (L16, L26). On airless ground the field meter includes the observed body and the larger of
  the two values counts. The telescope meters its round eyepiece cone instead of the frustum,
  its target included. The adaptation times stay.
  Every radiometric `Lighting` input is multiplied by P and
  `Lighting.exposure = 1`; the renderer clamps every HDR write and the history at 60,000 and
  rescales the TAA history by `P_n/P_{n−1}` before blending, so no moonlit value lands in f16
  subnormals and no sudden day saturates the history. Emissive blocks are not pre-exposed (they keep
  the E2 look; E5 replaces the model). Fallback without H-F7: exposure stays after HDR storage
  (`composite.wgsl` as today) and only the sky layer is pre-exposed; moonlit terrain may band
  (recorded).

### 6.6 Hand-overs
- **Terrain ↔ cube ↔ point (L17, L32).** Sizes here are §5.3's edge-on size `s`; `n = ⌊edge /
  root-cell size⌋` is the number of root cells across an edge (Kiesel 42; 35–44 in the home system).
  All weights are written per slot and frame (`far`, `rim`, §6.7); slot 0 multiplies `far.y`,
  `far.w` and the rim weight by `1 − w_s` (§6.2).
  - *Terrain → cube.* Resolved terrain hands its light to the analytic far cube across s = 20 → 10 px
    after TAA, with complementary weights of the same frame: cube share
    `far.x = 1 − smoothstep(10², 20², s²)` (slots ≥ 1 while the point weight is below 1; 0 for a
    pure point and for a body hidden behind the sun). Within 1 to 1.5 times the sum of the body's
    and the sun's bounding angular radii from the sun, `far.x` fades to 0 and the terrain keeps its
    light, so §5.3's per-pixel stellar depth comparison decides. The cube hands over to the point
    across 4 → 2 px through the object fade and the point weight (§5.3).
  - *Shading prefilter.* All terrain terms are evaluated per terrain pixel. Below 546 px the horizon,
    self-shadow, the direct and planetshine Lambert terms and own haze use the footprint's mean
    surface (`far.y = 1 − smoothstep(137, 546, s)`, §6.2); eclipse, emission, camera air and clouds
    stay at the pixel. The prefilter is complete at 137 px, where one pixel spans four self-shadow
    softness widths.
  - *Rim.* From two pixels per root cell to one (s = 2n → n) the rim weight
    `rim.x = 1 − smoothstep(n, 2n, s)` rises from 0 to 1; it stays 1 until the cube has taken over at
    10 px. In proportion to it each far-terrain pixel's coverage becomes the exact coverage of the
    projected reference hull: terrain outside the hull is removed whatever its height, and hull
    pixels the terrain leaves uncovered take the shaded sample of a terrain pixel within one pixel.
    The silhouette thus becomes the reference cube's (A; Kiesel: 84 → 42 px, relief up to about
    479 m = 3.7 root cells is clipped). The clip applies against the sky only: `far_terrain` sees
    the nearest surface of a pixel alone, so where the projected hull of a farther body j that still
    shows terrain light lies behind, k's rim weight and `far.x` in `far_terrain` are multiplied by
    `1 − (1 − A_k)·A_j·(1 − far.x_j)`. j is farther when its centre is farther from the eye than
    k's; j counts only while its geometry is drawn (slot 0 counts with `far.x` = 0; a pure point and
    a body hidden behind the sun never count, although their `far.x` is 0). Outside k's hull k thus
    keeps its relief, with its terrain light, in front of j's disc instead of opening a strip of sky
    (A; Kiesel in front of Heimat's disc from about 300 km: up to 2.5 px). Inside the hull
    (`A_k` = 1) the weights are unchanged, so k's terrain and its cube faces stay complementary and
    the cube still carries k's light below 10 px. While j is itself in its 20 → 10 px band the
    factor is partial: k's clipped relief in front of j then shows j's cube share only and loses up
    to `far.x_j·(1 − far.x_j)` ≤ 25 % of j's light in that strip (A; `far_terrain` cannot restore
    j's terrain).
  - *Material.* From one to two root cells per pixel (s = n → n/2) the material albedo blends
    towards the D19 face colour, `far.w = 1 − smoothstep(n/2, n, s)` (Kiesel 42 → 21 px).
  - *Occlusion.* A nearer body k transmits what lies behind it by
    `T_k = (1 − w_k)·t_k + w_k·(1 − A_k)`, with `w_k = 1 − (1 − far.x)·(1 − rim.x)` the weight with
    which k's hull replaces its terrain (equal to `max(far.x, rim.x)` in the home system, where the
    rim band ends above 20 px), `A_k` the exact coverage of k's projected hull in the pixel (in the
    4 → 2 px band times the geometry weight `far.z`, so k's occlusion fades with its geometry and
    ends without a step where the point takes over), and `t_k` the transmission of k's terrain there
    (the resolved alpha over the camera-cloud transmission on the pixels `far_terrain` assigns to k,
    1 elsewhere). So k never hides more than the full pixel. On every pixel it assigns to k,
    `far_terrain` writes the camera-cloud transmission times `T_k` as alpha, at every weight
    including `far.x` = 1; where other bodies' hulls overlap the pixel it multiplies their `T_j` in
    (never k's own hull on top of its `T_k`). A farther body's faces and the sky behind are thus
    weighted by the camera-cloud transmission times the product of `T_k` over all nearer bodies, so
    their light and k's are complementary in the same frame (round 3 multiplies for the faces but
    takes the minimum in the HDR alpha the sky reads).
  - *What each carries.* The analytic cube and the point carry the Lambert sunlight of
    `lambert_cube_flux(BodyAlbedo)` (L28) with the per-face stellar visibility, camera air and
    clouds, and nothing else. The terrain's planetshine, emission and own haze therefore end across
    20 → 10 px (A until E5): below 10 px a body shows neither I8's planetshine nor its emissive
    glow to the naked eye (Ignis's lava, at most 5.4 px from Heimat; the telescope resolves it). At
    the gated phases (45° and 60°) Thalassa is expected to lose about 5–7 % across the band from its
    haze, inside I10. The haze share grows with phase angle and is not gated beyond 60°: from Heimat,
    Thalassa is larger than 10 px only within about 23° of inferior conjunction (phase ≥ 116°, at
    most 16.2 px, cube share 0.44), where its haze-lit crescent dims by more than that as the cube
    takes over; `probe handover` reports one chain pass at 120° next to the gated ones. Terrain, cube, point and
    the reference share `BodyAlbedo`, so the Lambert part of the flux stays continuous (I10, gated in
    U15 from 128 px down). The prefilter band 546 → 137 px lies above the gated range (A).
- **Sun:** the resolved cube down to 1.5 px of §6.4 projected size, then a splat of the same flux.
- **Catalogue ↔ volume** in the map: volume weight `smoothstep(30 pc, 300 pc, D)`, catalogue weight
  `1 − w`; the map volume includes r < 50 pc, the panorama excludes it.
- **Eye ↔ telescope:** a TAA cut with a 150 ms eyepiece fade (A). **Eye ↔ map:** no cut (§7.2).

### 6.7 cp-render APIs — frozen on E4 day 0 (2026-11-30)
```rust
// cp-render/src/extension.rs (new, WP-U3; the renderer calls it through H-F1)
pub struct ExtrasContext<'a> {
    pub gpu: &'a GpuContext, pub camera: &'a Camera, pub aspect: f32, pub size: (u32, u32),
    pub render_to_clip: DMat4 /* without jitter */, pub jitter_ndc: [f32; 2], pub frame_index: u64, pub clock_ms: u32,
    pub depth: &'a wgpu::TextureView,      // Depth32Float, sampled; far_terrain's receiver depth on its frames, except in record_after_lighting (L32)
    pub resolved: &'a wgpu::TextureView,   // TAA output; on far_terrain frames the HDR target it wrote, except in record_after_lighting (L32); Rgba16Float, sampled; alpha = T
}
pub trait FrameExtras {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError>;   // uploads only
    fn record_after_lighting(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}  // HDR, load/store
    fn record_sky(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}   // sky target, cleared to 0
    fn record_overlay_3d(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}   // output + depth read-only
    fn pipeline_count(&self) -> usize;
}
// cp-render/src/bodies.rs (WP-U4). CPU and WGSL use the offsets below.
pub const MAX_LIGHT_SLOTS: usize = 16;
pub const MAX_OCCLUDERS: usize = 8;
// repr(C, align(16)) for each wire type. vec4<f32>/vec4<u32> map to [f32; 4]/[u32; 4].
pub struct CameraAir { pub up_column: [f32; 4], pub extinction_day: [f32; 4] }
pub struct SelfShadow { pub outer_shape: [f32; 4], pub inner_slab: [f32; 4] }
pub struct LightRecord {
    pub centre_radius: [f32; 4], pub rotation: [f32; 4], pub sun_angle: [f32; 4],
    pub solar_rgb: [f32; 4], pub shine_dir: [f32; 4], pub shine_rgb: [f32; 4],
    pub extinction_top: [f32; 4], pub haze: [f32; 4], pub shadow: SelfShadow,
    pub occluders: [u32; 4], pub far: [f32; 4], pub rim: [f32; 4], pub reserved: [[u32; 4]; 3], // far, rim: L32
}
pub struct OccluderRecord { pub centre: [f32; 4], pub rotation: [f32; 4],
                            pub half_extents: [f32; 4], pub glow: [f32; 4] }
pub struct UniverseData {
    pub header: [u32; 4], pub star: [f32; 4], pub air: CameraAir, pub exposure_fill: [f32; 4],
    pub columns: [[f32; 4]; 4], pub star_rotation: [f32; 4], pub reserved_header: [[u32; 4]; 6],
    pub lights: [LightRecord; MAX_LIGHT_SLOTS], pub occluders: [OccluderRecord; MAX_OCCLUDERS],
    pub far_faces: [[[f32; 4]; 6]; MAX_LIGHT_SLOTS], pub face_albedo: [[[f32; 4]; 6]; MAX_LIGHT_SLOTS], // L32
    pub reserved_tail: [[u32; 4]; 16],
}
impl UniverseData { pub fn bytes(&self) -> &[u8; 8192]; } // Default zeroes the entire block
// CPU inputs to the two drawers; cp-app adapts them into one FrameExtras.
pub struct StarVertex { pub offset_pc: [f32; 3], pub flux_rgb: [f32; 3] } // 24 B, relative to home
pub struct SkyPoint { pub direction: [f32; 3], pub depth: f32, pub flux_rgb: [f32; 3], pub weight: f32 }
pub struct SkyFrame {
    pub galaxy_to_render: DQuat, pub eye_from_home_pc: DVec3, pub points: Vec<SkyPoint>,
    pub sun_centre_m: [f32; 3], pub sun_half_edge_m: f32, pub sun_rotation: [f32; 4],
    pub sun_flux_rgb: [f32; 3], pub sun_visible: f32,
    pub air: CameraAir, pub exposure: f32, pub aperture_gain: f32, pub magnitude_limit: f32,
    pub volume_weight: f32,
}
impl SkyRenderer {
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError>;
    pub fn set_stars(&mut self, gpu: &GpuContext, stars: &[StarVertex]) -> Result<(), RenderError>;
    pub fn set_glow(&mut self, gpu: &GpuContext, size: u32, texels: &[[f32; 4]]) -> Result<(), RenderError>;
    pub fn set_galaxy_volume(&mut self, gpu: &GpuContext, size: [u32; 3], voxels: &[[f32; 2]]) -> Result<(), RenderError>;
    pub fn set_frame(&mut self, frame: &SkyFrame);
    pub fn stats(&self) -> &SkyStats;
}
pub struct SkyStats { pub stars_drawn: u32, pub points_drawn: u32 }
pub struct MapLine { pub points: Vec<DVec3>, pub rgba: [f32; 4], pub dashed: bool }
pub struct MapMarker { pub centre: DVec3, pub radius_px: f32, pub rgba: [f32; 4] }
pub struct MapFrame { pub lines: Vec<MapLine>, pub markers: Vec<MapMarker>, pub eyepiece: bool }
impl MapOverlay {
    pub fn new(gpu: &GpuContext, output_format: wgpu::TextureFormat) -> Result<Self, RenderError>;
    pub fn set_frame(&mut self, frame: &MapFrame);
}
// SkyRenderer and MapOverlay implement FrameExtras. The adapter forwards prepare/record to the
// participating drawer, sums pipeline counts, and uses the default empty callback for unused passes.
// cp-render/src/voxel/camera.rs (free, WP-U4): Camera::rebased(&RelativeTransform), GridPose::rebased(&RelativeTransform)
```
**Pass inputs.** `StarVertex.flux_rgb` is unextinguished, before exposure and aperture gain. Use the same photometric normalization as §6.4 (catalogue colour has max channel 1). Precompute the magnitude cut from peak channel flux. `SkyPoint.flux_rgb` already includes extinction and exposure; `weight` applies the hand-over once. Map lines (including closed SOI rings) and marker centres use camera-relative metres in F.
WP-U5 supplies `SkyFrame.sun_centre_m` relative to the displayed eye in F, `sun_half_edge_m = R`,
`sun_rotation` as unit xyzw local→F, and `sun_flux_rgb` as full unoccluded, unextinguished
centre irradiance in lighting units before exposure. `sun_visible` is the §3.7 fraction for the
unresolved source. The same pose populates `UniverseData.star` and `star_rotation`. These L11
fields replace `SkyFrame.sun_dir/sun_radius_rad/sun_phase_rad`. Derive the centre direction from
position. A zero sky half-edge disables the solar draw for a view without a source. Apply
extinction, exposure and coverage once (§§6.3–6.4).
`prepare` runs once before recording, on the same GPU as `ctx.gpu`. Views in
`ExtrasContext` are borrowed for this frame at output size. `render_to_clip` maps camera-relative
render coordinates without jitter. On frames without `far_terrain`, `depth` is the scene depth and
`resolved` is this frame's TAA destination. On frames where `far_terrain` runs (L32), `prepare` and every record
callback except `record_after_lighting` get its outputs, in the same formats: `depth` is the
receiver depth (the scene depth, raised to the front of a far body's bounding sphere wherever its
projected hull covers the pixel), and `resolved` is the HDR target it writes (the TAA output after
the hand-over and rim correction of §6.6; alpha = T, re-cut at the rims and multiplied by the other
bodies' hull transmissions).
`record_after_lighting` always gets the scene depth and this frame's TAA destination (round 3 still
passes it the swapped views, L32 (7)); a view it samples is bound from the views that callback
receives, not from those `prepare` saw. Composite reads `far_terrain`'s target instead of the TAA
destination, and the TAA history keeps the unmodified resolve. Sample `resolved` only after TAA;
on `far_terrain` frames sample views bound in `prepare` only in `record_sky` and
`record_overlay_3d`. When
TAA accumulation is off, resolve the current HDR and T at unit
current weight. H-F1/H-F2 must supply current-frame T in resolved alpha even if H-F7's temporal
alpha filter is deferred. The sky pass samples depth and T. The overlay depth attachment is the
scene depth, read-only.
An absent `FrameExtras` skips preparation and all three record callbacks and extra passes and uses the legacy composite.

**Universe lighting uniform** (`lighting.wgsl` group 0 binding 5, vertex, fragment and compute visibility under L14).
The active fullscreen triangle prepares slot 0's constant daylight terms once per vertex.
The eclipse compute pass reads the same frame's star and occluders after both G-buffer phases.
Each 8 × 8 tile stores a receiver depth plane, slot and occluder index, and four visibility
samples (32 bytes). Dilation and erosion of the blocker by the tile's receiver radius bound
contact with every ray to the source. Inside a resolved penumbra the four samples are
interpolated with perspective correction. At contacts, with overlapping candidates, or
where a pixel's slot or depth disagrees with the fit, lighting evaluates the per-pixel
polygons. A slot without occluders is clear at every depth. Disabling universe lighting
changes only CPU state. Subsequent inactive frames use a single legacy lighting draw.
Each row below occupies one or more aligned 16-byte vectors. Scalars are LE binary32 except the
explicit `u32` vectors. Positions are camera-relative metres in F, directions unit vectors in F,
orientations unit xyzw quaternions mapping local axes to F. RGB is linear Rec.709. Unused lanes,
records and reserved bytes are zero. CPU writers and WGSL readers test offsets, strides and total size.

| Byte offset | GPU data in lane order |
|---|---|
| 0 | `vec4<u32>` active (0 or 1), valid-slot bit mask, occluder count (0–8), map mode (0 or 1). Slot 0 denotes N and may be absent in space. |
| 16 | Star centre xyz, stellar half-edge m |
| 32 | Camera up xyz, camera column fraction (0 in vacuum) |
| 48 | Camera extinction RGB, daylight factor at camera (§6.2) |
| 64 | Pre-exposure P, map fill, camera level altitude m, reserved |
| 80–143 | CameraAir column fractions, four vec4s in ascending altitude, 16 samples evenly spaced from 0 to N's air top, linear interpolation, endpoints clamped |
| 144 | `star_rotation`, local-to-F quaternion xyzw (L11) |
| 160–255 | Reserved |
| 256 + 256·k | `LightRecord[k]`, k = 0–15. Relative offsets in bytes follow below. |
| 4352 + 64·j | `OccluderRecord[j]`, j = 0–7. At +0 centre xyz and reserved, +16 orientation, +32 half extents xyz and reserved, +48 atmospheric umbra glow RGB and reserved. |
| 4864 + 96·k + 16·f | `far_faces[k][f]`, k = 0–15, f = +X, −X, +Y, −Y, +Z, −Z in body axes: the analytic far cube's unobscured, pre-exposed Lambert face radiance RGB after camera extinction, and the face-mean stellar visibility (L32) |
| 6400 + 96·k + 16·f | `face_albedo[k][f]`: the linear D19 material reflectance RGB before lighting, haze and exposure, and reserved (L32) |
| 7936–8191 | Reserved, including uniform tail padding |

| Offset in LightRecord | GPU data in lane order |
|---|---|
| 0, 16 | Centre xyz and half edge R, then body orientation |
| 32, 48 | Direction to sun centre xyz and conservative angular bound rad (§3.7), then unattenuated solar RGB in lighting units and reserved |
| 64, 80 | Planetshine direction xyz and reserved, then planetshine irradiance RGB and reserved (zero RGB for no source) |
| 96, 112 | Extinction RGB and air top m, then haze colour RGB and optical depth multiplier |
| 128, 144 | `SelfShadow` shape lengths in m: edge rounding, outer start, outer width, inner start, then inner width, slab shrink δ, softness w, reserved |
| 160 | `vec4<u32>` occluder count (0–2), first and second indices into the global occluder array, reserved. Read only the indicated indices. |
| 176 | `far` (L17, L32, §6.6): x, slots ≥ 1: share of the body's light that the analytic cube and the point carry instead of the lit terrain (0 for a pure point); y: weight of the footprint prefilter of the terrain's shading (§6.2), for slot 0 also the weight of `universe_far_pixel` against slot 0's own shading and one minus the weight of N's limb glow; z: §5.3 geometry weight; w: weight of the D19 material mean. Slot 0 uses y and w at orbital distance, times `1 − w_s` (§6.2); its x and z stay 0. |
| 192 | `rim` (L32, §6.6): x: rim weight (coverage normalised to the projected reference hull); slot 0 uses it at orbital distance, times `1 − w_s`; y–w reserved |
| 208–255 | Reserved |

The CPU supplies uniform light-record colours before P. Apply P once to radiometric terms (§6.5).
`None` or an all-zero block disables universe lighting. A nonzero block must have active = 1,
valid counts and indices, and a record for each slot submitted by a drawn object.

**Object flags and G-buffer (L10).** In the 224-byte `GpuObject`, `flags` is a u32 at byte 204.
Bits 0–3 are the light slot, bit 4 is moving, bits 5–7 reserved, bits 8–12 store
`16 − object_fade_level` (0–16), bits 13–15 reserved, bits 16–19 the ground-map set, bits 20–31
reserved. All reserved bits are zero. Zero flags give slot 0, full coverage, default maps and
static reprojection. Setters mask just their own field. Item fade and object fade are independent.

| Attachment | Format | Channels on a geometry pixel |
|---|---|---|
| 0 albedo | `Rgba8UnormSrgb` | RGB sRGB colour. A is linear UNORM8, the E3 fade code. Clear 0, full 255, child 1–17, parent 18–34 (level 0–16), 35–254 reserved. |
| 1 normal | `Rgb10a2Unorm` | RG octahedral normal, B roughness (0–1). Raw A2 codes 0 terrain, 1 terrain wall, 2 other wall, 3 other. |
| 2 material | `Rgba8Unorm` | R metallic, G emissive encoded as E/(1+E), B translucency and slot, A sky openness (0.5–1, foliage interior 0). |
| depth | `Depth32Float` | Reversed depth, 0 clear, 1 near, compare Greater. |

E3 has three colour targets plus depth (16 bytes/pixel). Overdraw (`R16Float`), Hi-Z
(`R32Float`) and HDR/TAA (`Rgba16Float`) are separate resources; the E4 renderer draws its overdraw
debug view after TAA into the `Rg16Float` velocity target instead (L32). Both G-buffer passes share
the same encoding. H-F4's optional velocity target is independent of slot transport.
`voxel/pipelines.rs` defines the formats, `gbuffer.wgsl::gbuffer` writes them and
`lighting.wgsl::fs_lighting` loads them. On the active path write
`f32((c << 4u) | (c ^ slot)) / 255.0` to material B. Use L10's integer decode on every
material read, including neighbour taps for leaf shadows and canopy. When `set_universe` disables lighting, force the effective slot to zero at object upload even if a stored slot is nonzero. On the inactive path use
the original E3 writes and reads (including floating-point lighting arithmetic). The fade reader
uses `u32(round(albedo.a * 255.0))` in both modes. Shadow and AO reject another fading role
only when the receiving and sampled pixels both fade. Exercise all 3 classes × 16 slots with both
fade roles, both endpoints, full and background, plus the E3 level-5/6 water transition.

- Every E4 pipeline is created at start-up (`ARCHITEKTUR.md` §5.3): 11 in `VoxelRenderer::new`
  (7 universe, 4 far-body, L32), 7 in `SkyRenderer` and 1 in `MapOverlay`; the total stays below
  64 (16 in `new_legacy`, 35 with E4).
- E4's sky and map WGSL live under `src/sky/wgsl` and `src/map/wgsl` with their own
  `ShaderLibrary::new` over `BUILTIN_FILES` plus E4 files, leaked once
  (`cp-render/src/shader/mod.rs:173-194, 379-385`), so the completeness test of
  `shader/mod.rs:11, 319-337` is unaffected. The builtin E4 files (`BUILTIN_FILES`, registered by
  H-F2 and the bodies package) are `universe/{light, eclipse, body_shape, ground, far_body}.wgsl` and
  `sky/solar_face.wgsl`. `far_body.wgsl` (L32) serves the four far-body pipelines of
  `VoxelRenderer::new`, which bind the 8 KiB universe table at their own group 0 binding 5.
- cp-render keeps knowing only cp-core types (`ARCHITEKTUR.md` §3.1); cp-app glues cp-universe to
  these plain structs. `Lighting` gains no field (`STREAMING.md:810-815`).

### 6.8 Budgets
| Item | Budget |
|---|---|
| `sky_layer` in game (glow, ≈ 52,000 stars, ≤ 16 points, sun; and the far-cube faces of bodies below 20 px and their point footprints in the 4 → 2 px band, instanced quads over their own pixel boxes, each box drawn once more with a MIN blend to 60,000; no full-screen clamp in game, L32) | ≤ 0.25 ms GPU P99 |
| `far_terrain` (post-TAA terrain↔cube hand-over, rim correction, hulls, receiver depth; L32) | ≤ 0.30 ms GPU P99 over the frames that draw it, on `night` and `eclipse` (a target: provisional until measured on an idle machine, never raised) |
| galaxy ray march in the map | ≤ 0.6 ms GPU P99 (replaces terrain cost) |
| lighting additions (slots, horizon, ambient scale) | ≤ +0.20 ms P99 over a universe-inactive replay; ≤ +0.35 ms in eclipse frames |
| `overlay_3d` | ≤ 0.10 ms |
| E4 frame-thread CPU besides `Streamer::update` (frames, ≤ 4 views × 8 GridViews, N/F, records, points, map lines) | ≤ 0.5 ms P99 |
| start-up E4 work (stars, bakes, 8 ground-map sets) | ≤ 3 s, off the frame thread, inside the Settle (A) |
| E4 GPU resources | ≤ 96 MB, measured 93,348,880 B with a far body drawn (L32): the ground-map atlas of L24 (34.3 MB), glow 8 MiB, volume 16.8 MB, stars 1.25 MB, the eclipse table, and at 1080p the sky target 16.6 MB, the velocity target 8.3 MB and the shared `Depth32Float` mask/receiver target 8.3 MB; the E4 renderer has no `R16Float` overdraw target |

The GPU additions sit inside the 2.0 ms named reserve (`ARCHITEKTUR.md` §7); the lighting pass
is already over its 1.6 ms (2.2–3.2 ms, repo `docs/STAND.md:170`), so U22 measures E4's delta
against an inactive replay.
Sum the tile dispatch and the lighting pass within each eclipse frame before taking
percentiles. The lighting pass includes both draws. An active frame uses a `Depth32Float`
attachment to mark pixels completed by the first draw. The second draw
shades the remaining pixels. After TAA the same target holds `far_terrain`'s receiver depth; it is
cleared for each use and never read across frames (L32). At 1920 × 1080 it occupies
8,294,400 bytes and the eclipse table occupies 1,036,800 bytes. `far_terrain` is charged to the
2.0 ms named reserve like `sky_layer` and `overlay_3d`. U22's time lines are judged on an idle
machine as L33 (6) defines it: no other build, test, bench or GPU client for the whole run, shown by
the guard log of `engine/docs/bench/e4/pair/gpu-run.ps1`.

---

## 7. Map camera and telescope views

### 7.1 Telescope ("a second camera with its own focal length", repo `docs/SPIELPLAN.md:321`)
- **Instrument.** `TelescopeDesc { eyepiece_fov_deg, aperture_m, lod_focal_cap_px, target:
  Option<Target { Body(BodyId) | Star(SystemId) }>, tracking: bool }`. The E4 instrument has the
  eyepieces of §2.3, a 0.3 m aperture and a 250,000 px cap (A). Game instruments later set smaller
  caps: the cap is the quality stat "bigger lenses and longer tubes show more" (repo
  `docs/SPIELPLAN.md:314-316`).
- **Streaming.** A Frustum view with `fov_y_lod = max(fov_y, 2·atan(540/cap))` (`f_v` uses
  `min(H, 1080)`, `STREAMING.md:1051-1052`), `viewport_px` of the window, GridViews on the target
  grid only, refining only inside its frustum (I2 of `STREAMING.md:107-109`). Levels reached and
  demand: §2.5.
- **Display.** Looking through the eyepiece displays the telescope full-screen (I5). Entry, exit and
  every eyepiece change are declared TAA cuts (FOV changes always cut, `taa.rs:125`; and a full
  walk, `STREAMING.md:1113-1114`). The Primary stays in the `StreamFrame` at bias 1.5; returning
  is instant.
- **Frame and tracking.** F = the target's frame (§4.4); tracking keeps the target centred with roll
  fixed to N's up (Kiesel leaves an untracked 0.25° view in 7 s, §2.5); a circular eyepiece mask in
  `overlay_3d`.
- **Aperture.** `aperture_gain = 0.8·(D/7 mm)²` scales points and stars only (0.3 m: +7.9 mag, 1 m:
  +10.5 mag, D); extended sources keep their surface brightness.
- **Detail.** The engine's LOD alone delivers the owner's "echte Berge auf dem Mond" (repo
  `docs/SPIELPLAN.md:316`): Kiesel at level 5 (3.5°), 4 (2°), 3 (1°), 1 (0.25°, 2 m cells).

### 7.2 Map camera ("zooms without a cut from block to planet, system and galaxy", `ARCHITEKTUR.md` §8)
- **Opening.** The map opens at the player's eye pose with the eye's FOV (60°, `FOV_Y = π/3`,
  `cp-app/src/scene/hills.rs:78`) and frame, so nothing cuts; its fixed FOV is the eye's FOV at
  opening (decision D12). Closing dollies back to the eye, then switches.
- **State.** `MapState { focus: BodySurface(BodyId, DVec3) | Body(BodyId) | System | Galaxy, D, yaw,
  pitch }`; wheel steps × 1.25 smoothed over 0.2 s; drag ≤ 0.1 rad per frame (CUT_ANGLE 0.5 rad,
  `taa.rs:43`).
- **Zoom** is a dolly at fixed FOV (§2.3), never an FOV change. The target position blends
  continuously: surface point → body centre over D ∈ [2R, 20R]; centre → system origin over
  [0.05·a, a]; system → galactic centre over [100 pc, 5 kpc]. A focus change animates over 1 s.
  Orientation blends from the eye's to a view 60° above the ecliptic at D ≥ 1e7 m (A).
- **Frames.** F per §4.4; the camera lives in f64 in F and converts to `GalaxyPos` through the
  placement for catalogue work.
- **Representations by D**, cross-faded:

  | D | shown |
  |---|---|
  | 2 m – 20·R_focus | voxel bodies by the 20/10 and 4/2 px rules of §5.3 and §6.6; the in-game sky; labels of the focus body |
  | 20 R – 1e9 m | + body markers (points ≥ 4 px as icons) and display names (`BodyDef::display_name`, `cp-universe/src/body.rs:261`); orbit lines (256 samples of `KeplerOrbit` around the moving parent) while an orbit spans 16 px – 8 screens, with a fading tail (template `src/client/render/shaders/system_map.wgsl:38-51`); SOI rings while 8 px – 2 screens; the player's predicted conic (`Conic::from_state` of its free-fly state around its SOI body), dashed |
  | 1e9 – 1e15 m | the system collapses into one marker with `SystemDef::display_name` (`cp-universe/src/system.rs:201-205`) beyond 1e12 m; background stars at infinity |
  | 1e15 m – 300 pc | catalogue stars as 3D points with parallax, map magnitude limit `6.5 + 2.5·log10(1 + D/1 pc)` (A); panorama until 30 pc, volume over 30–300 pc |
  | 300 pc – 2e21 m | galaxy volume only; "you are here" marker beyond 1 kpc; scale bar |

- **Overlays.** Lines, rings, markers and the eyepiece mask in `overlay_3d` (depth-tested, 1.5 px
  analytic AA); labels in the HUD overlay (`cp-render/src/overlay/mod.rs:139-218`), decluttered by
  priority (focus > planets > moons). A click on a star shows its id, distance, temperature and
  luminosity; warp targets come later.
- Map lighting is physical plus the fill of §6.2. The exposure is the model of §6.5 evaluated at
  the map camera: near a body it is the eye's; farther out the sun's irradiance falls with the
  square of the distance, the exposure rises to its cap and stars and the galaxy appear; a map gain
  for stars and the volume (A) is a beauty parameter.

### 7.3 Picture-in-picture (CR-F9, specified, not built)
A simultaneous second view needs per-view renderer state: one TAA history, one previous camera and
one Hi-Z history per renderer today (`cp-render/src/voxel/renderer.rs:210-212`;
`STREAMING.md:920-924`), passes at most once per frame (`frame_graph/mod.rs:11-13`) and one pose set
per scene (`scene.rs::set_object_pose`). CR-F9 = per-view history, Hi-Z, previous camera and targets, plus per-view
object poses; WP-F or E5.

---

## 8. `cpe universe`: scene, routes, benchmarks, beauty shots

### 8.1 Commands and runtime API — frozen on E4 day 0 (2026-11-30)
- `cpe universe run [--route r] [--warp w] [--start-tick n] [--view eye|map|telescope]`; keys: M map
  (wheel, drag, Tab next focus, F focus the player), T telescope (eyepieces, tracks the body nearest
  the view centre), 1–5 warp ×1/×10/×100/×1000/pause, Shift ×5, F1 HUD (N, F, scene, altitude,
  speed, game time, warp, FOV, resident and in-frustum per grid, points, stars, E4 pass times).
- `cpe universe shot (--camera n | --route r --time t) --out f.png`: Settle plus 32 TAA frames
  (`cp-app/src/shot.rs:9-14`); route shots replay in Deterministic mode (`STREAMING.md:1399-1403`).
- `cpe universe bench --route r [--check] [--frames n] --out f.json`; `cpe universe bench
  --acceptance`.
- `cpe universe probe <positions|phases|eclipse|handover|shimmer|switch|holes>`.
- `cpe universe tour [--bodies key,…] [--out DIR]` (L31): orbit, approach and ground views of every
  body and a contact sheet; a viewing tool, not acceptance evidence. `DIR` defaults to `tour/`.
- H-H1 extends `cp-app/src/cli.rs::{Command, Subcommand, parse}` and `lib.rs::run`.
  `Command::Universe(UniverseArgs)` forwards the parsed subcommand and the caller's output
  writer to `universe::run_command` (D23).
```rust
// universe::options. All parsed argument types implement Clone, Debug and PartialEq as Command does.
pub enum UniverseArgs {
    Run { route: Option<RouteName>, warp: u32, start_tick: Tick, view: InitialView },
    Shot { source: ShotSource, out: PathBuf },
    Bench { route: RouteName, check: bool, frames: Option<u32>, out: PathBuf },
    Acceptance,
    Probe(ProbeName),
}
pub enum InitialView { Eye, Map, Telescope }
pub enum ShotSource { Camera(usize), Route { route: RouteName, time_s: f64 } }
pub enum ProbeName { Positions, Phases, Eclipse, Handover, Shimmer, Switch, Holes }

pub struct UniverseOptions { pub start_tick: Tick, pub warp: u32, pub view: ViewMode,
                             pub mode: StreamMode }
pub struct UniverseCamera { pub frame: RefFrame, pub position: DVec3, pub orientation: DQuat,
                            pub velocity: DVec3, pub fov_y: f64 } // metres, m/s and radians
pub enum Target { Body(BodyId), Star(SystemId) }
pub struct TelescopeDesc { pub eyepiece_fov_deg: f64, pub aperture_m: f64, pub lod_focal_cap_px: f64,
                           pub target: Option<Target>, pub tracking: bool }
pub enum MapFocus { BodySurface(BodyId, DVec3), Body(BodyId), System, Galaxy }
pub struct MapState { pub focus: MapFocus, pub distance_m: f64, pub yaw: f64, pub pitch: f64 }
pub enum ViewMode { Eye, Telescope(TelescopeDesc), Map(MapState) }
pub struct FrameControls { pub dt_s: f64, pub fly: FlyInput, pub warp: u32,
                           pub route_sample: Option<RouteSample> }
pub struct UniverseFrameReport { pub stream: cp_stream::FrameReport, pub render: FrameStats,
                                 pub time: SimTime, pub frame: RefFrame, pub scene: Scene,
                                 pub environment: Option<BodyId> }
pub struct UniverseScene { /* owns system, grids, streamer, cameras, clock and extras */ }
impl UniverseScene {
    pub fn load(renderer: &mut VoxelRenderer, gpu: &GpuContext, engine: &Engine,
                options: &UniverseOptions) -> Result<Self, Failure>;
    pub fn settle(&mut self, renderer: &mut VoxelRenderer, gpu: &GpuContext,
                  size: (u32, u32)) -> Result<(), Failure>;
    pub fn frame(&mut self, renderer: &mut VoxelRenderer, gpu: &GpuContext,
                 target: &wgpu::TextureView, size: (u32, u32), controls: &FrameControls)
                 -> Result<UniverseFrameReport, Failure>;
    pub fn set_time(&mut self, time: SimTime);
    pub fn set_camera(&mut self, camera: UniverseCamera);
    pub fn set_view(&mut self, view: ViewMode);
    pub fn isolate(&mut self, body: Option<BodyId>); // None restores ordinary visibility
    pub fn streamer(&self) -> &Streamer<UniverseBackend>;
    pub fn system(&self) -> &SystemDef;
    pub fn stats(&self) -> &UniverseStats;
    pub fn route(&self, name: RouteName) -> Result<Route, Failure>;
    pub fn showcase(&self, index: usize) -> Option<RouteSample>;
}
pub enum RouteName { Kiesel, Thalassa, Transfer, Telescope, Zoom, Night, Eclipse, Observer }
pub struct RouteSample { pub time: SimTime, pub camera: UniverseCamera, pub view: ViewMode,
                         pub observer: Option<UniverseCamera> }
impl Route { pub fn sample(&self, t_s: f64) -> RouteSample; pub fn duration_s(&self) -> f64; }
pub struct ShowcaseShot { pub index: usize, pub name: &'static str }
pub const SHOWCASE: &[ShowcaseShot];
```
`Engine` is the CPU-side `stage::Engine` (assets, jobs, tables). As in `CubeWorld::load`, the
caller supplies the GPU and renderer. It owns the output view and can read colour and depth after
`frame` on window or headless targets. `settle` warms residency for the selected camera at the
given size, then restores the requested streaming mode. `frame` performs §8.2 once. The scene
uses `scene::cube::FlyInput`; warp 0 pauses. Route samples drive time, camera, view and the
optional Omni observer directly at camera time n/60. Build routes against the loaded scene so
departure searches, terrain and hand-over use the same content as the run.

`UniverseStats` exposes one frame of §8.4 inputs to WP-U6. Grid and view rows are sorted by id.
```rust
pub struct UniverseStats {
    pub grids: Vec<GridStats>, pub views: Vec<ViewStats>, pub rebased: bool, pub declared_cut: bool,
    pub hand_over: Option<(Tick, f64, f64)>, // position and velocity jumps (m, m/s)
    pub representation_switches: u32, pub stars_drawn: u32, pub points_drawn: u32,
    pub cpu_us: [f64; 4], // ephemeris, views, lights, sky data
    pub startup_ms: f64,
}
pub struct GridStats { pub grid: GridId, pub resident: u32, pub in_frustum: u32,
                       pub drawn_by_level: [u32; 21], pub draw: bool, pub quantised: bool }
pub struct ViewStats { pub id: ViewId, pub kind: ViewKind, pub lag_share: f64 }
```
Per-pass timings come from `VoxelRenderer::latest_timings` with their frame index. WP-U6
aggregates these records into §8.4's schema 3.

### 8.2 Frame loop (order)
1. clock `(tick, alpha)`; `t = SimTime::new(tick, alpha)`; 2. `frames = system.frames_at(t)`;
3. input or route updates the cameras; 4. N and F, rebase if F changed (§4.4); 5. representation,
poses, light slots, fades, ground-map sets of the displayed view; 6. GridViews for every view and
grid (quantised far eyes), `Streamer::update` (before render, `STREAMING.md:405-406`); 7. light
model, universe data blob, sky and map frames; 8. renderer setters `set_space`,
`set_taa_cut_distance`, `set_clock_ms`, `set_pre_exposure`; 9. `render_with(gpu, &frame_input, Some(extras))`; 10. governor and statistics.

### 8.3 Routes
Deterministic functions of route time sampled at 60 Hz camera time; keyframes in body frames;
flight segments obey the route speed (§2.3) and keep ≥ 30 m clearance outside holds; start ticks
found by deterministic ephemeris searches (`sun_events`, `next_event`) and pinned by tests.

| Route | Content | Length |
|---|---|---|
| `kiesel` | game time 0 at S (Kiesel 27° up, half lit, sun 45°: `home.toml:82-83, 148-150`); 5 s looking at it; climb along up; log-distance transfer (blend of departure and arrival body points, quintic smootherstep, s(t) integrated at build time from the speed law) to 50 m over Kiesel's −X face centre (the face towards Heimat, `home.toml:122-125`); descent to eye level; 20 s looking at Heimat | ≈ 90 s |
| `thalassa` | from a 60 km Heimat orbit at the first Thalassa minimum distance after t = 0; transfer; approach; 200 m pass over its sea; 10 s on a coast | ≈ 120 s |
| `transfer` | 20 s on a circular 60 km Heimat orbit in Kiesel's plane (above r_K = 48.8 km, an exact conic, 261.9 m/s, D); an instant prograde burn of ≈ 37–41 m/s onto a transfer ellipse with apoapsis 112–120 km (≈ 1,230–1,320 s, played at ×20, D); departure tick (1 s steps over one Kiesel period, refined) and burn (0.05 m/s steps) searched so that the Kiesel-relative periapsis lies in [7.5, 10] km (above r_K 6.55 km, inside the SOI 11.7 km); at the tick of `next_event` (`EnterSoi(Kiesel)`) the camera's conic is replaced by `hand_over`; capture burn of ≈ 20–26 m/s onto a circular 8.5 km orbit (37.96 m/s, 1,407 s, D) for one orbit at ×20; de-orbit and a 30 s Hermite landing spline in Kiesel's frame joined C¹ to the conic, ending 50 m over the −X face | ≈ 200 s real |
| `telescope` | at S at the first time Kiesel is ≥ 20° and Thalassa ≥ 15° up: 5 s eye; Kiesel at 3.5° 15 s, 2° 15 s, 0.25° on the terminator 15 s; Thalassa at 1° 15 s; the brightest star at 1° 5 s if the sun is down; 5 s eye | ≈ 90 s |
| `zoom` | map at S: D = 2 m → 2e21 m log-uniform in 30 s (× 1.027 per frame, D), 5 s hold, back in 30 s; focus Heimat surface → Heimat → system → galaxy → back | 65 s |
| `night` | S with the sun < −20° and Kiesel down (searched): pan at 0.3 px per frame for 30 s, then 30 s at × 100 warp | 60 s |
| `eclipse` | 60 km above the sub-Kiesel point at the first solar eclipse after t = 0 (clock × 10), then on the ground in the umbra path looking at the sun, then at the ground | 40 s |
| `observer` | Primary standing at S; an Omni camera standing on Kiesel's −X face centre | 30 s |

### 8.4 Shots, bench, probes, acceptance (WP-U6)
- **Bench** (paced real time as `STREAMING.md:1374-1377`): E3's schema 2 through WP-H's public
  writer if public, otherwise E4's own copy, plus a `universe` object (`REPORT_SCHEMA` 3 in E4's own
  report; WP-H's `bench.rs:59` is untouched): the wall-clock time (unix ms) of every route frame's
  submission, so a GPU clock trace maps to frames (L33 (6)); GPU ms of `sky_layer` (with the
  composite pass of the same run reported beside it, L33), of `far_terrain` (P50 and P99
  over the frames that draw it, with their count, L32), of `overlay_3d`, and the lighting
  delta against a universe-inactive replay; per grid resident max and mean, drawn by level, draw and
  quantised frames; per view kind, active frames, lag share p99 and max; F, N and scene changes,
  rebases, cuts (declared and undeclared); hand-over ticks with jump m and m/s; representation
  switches; stars drawn; universe CPU µs (ephemeris, views, lights, sky data); start-up ms; a
  timeline every 0.5 s (t, F, N, altitude, speed, frame ms, resident). `--check` = Deterministic
  replay with `validate()` every frame and the background-hole check (`STREAMING.md:1389-1391`).
  Outputs: `engine/docs/bench/e4/e4-<route>.json`, `engine/docs/bench/e4/acceptance.json`.
- **Probes** run in Deterministic mode, isolate a body by object fade (H-F3) and read silhouettes
  from the albedo debug view and depth through `request_depth_readback`/`take_depth`
  (`cp-render/src/voxel/renderer.rs:636-647`); photometry is measured from a camera in space at a
  fixed exposure; `holes` reuses WP-H's probe functions if public, otherwise its own check.
  `probe shimmer` measures the `night` route's start and the darkest instant of its §8.3 night (L33).

### 8.5 E4 showcase (fixed in `universe::showcase::SHOWCASE`, kept under `target/beauty/`)
| # | Name | View |
|---|---|---|
| 0 | start-moon | S, game time 0: sun 45°, half-lit Kiesel 27° up over the hills |
| 1 | dusk-full-moon | S, sun 3°, full Kiesel low on the opposite horizon |
| 2 | moonlit-night | S, full Kiesel high, sun −20° |
| 3 | dark-night | S, Kiesel down: star field, tilted Milky Way, planets on the ecliptic |
| 4 | crescent-shine | thin evening crescent with Heimatshine |
| 5 | eclipse-ground | inside Kiesel's umbra: covered sun, darkened sky, horizon glow |
| 6 | eclipse-orbit | 60 km up: Kiesel's polygonal umbra and the penumbra from the extended cube sun |
| 7 | lunar-eclipse | Heimat's night side, red-brown Kiesel |
| 8 | planets-dusk | twilight with Thalassa and Ignis |
| 9 | tele-kiesel-quarter | 3.5°, quarter phase, relief at the terminator |
| 10 | tele-kiesel-detail | 0.25° on the terminator (level-1 terrain) |
| 11 | tele-thalassa | 1°, phase and coast |
| 12 | tele-points | 1°, 0.3 m aperture: Relikt and a dense star field |
| 13 | approach-kiesel | 20 km from Kiesel's near face, Heimat behind |
| 14 | kiesel-heimat-high | on Kiesel's near face: black sky, Heimat 19.6° high |
| 15 | kiesel-limb-heimatrise | near the edge of the near face, Heimat on the horizon |
| 16 | kiesel-night | Kiesel's night under full Heimat |
| 17 | heimat-300km | three faces, terminator over an edge, Kiesel beside |
| 18 | interplanetary | midway to Thalassa, one rectilinear view across the flight line (L21): star field and Milky Way towards the galactic centre, no body within 60° of the view axis (Heimat beyond the left edge, Thalassa beyond the right); the system map (21) identifies departure and destination |
| 19 | thalassa-arrival | 100 km over Thalassa |
| 20 | map-planet | map, D = 200 km: Kiesel's orbit, SOI ring, labels |
| 21 | map-system | map, D = 5e7 m: all orbits, the player's conic |
| 22 | map-neighbourhood | map, D = 10 pc |
| 23 | map-galaxy | map, D = 60 kpc, "you are here" |
| 24, 25 | night-pan a0/a1 | `night` at t and t + 1/30 s |
| 26, 27 | tele-track b0/b1 | `telescope` at 2° tracking, pair |
| 28, 29 | zoom c0/c1 | `zoom` at system scale, pair |
| 30, 31 | transfer d0/d1 | `transfer` at the SOI hand-over, pair |

- **Judges** (`ARCHITEKTUR.md` §9, Beauty review): all 14 criteria. Focus: the art director on composition
  with bodies in the sky, mood of day, dusk and night, colour harmony of sun, sky and Milky Way,
  eclipses; the world designer on scale (sizes, distances, the map), variety (bodies told apart by
  palette, albedo and tint), the cube moon and the night sky; the technical artist on temporal
  stability of stars, points, telescope and zoom, hand-over pops, eclipse edges, terminator seams,
  aliasing along stellar face edges, positions and sizes, HDR and exposure, telescope LOD. The automated probes run
  before each round and their report goes to the technical artist.
- **Scope told to the judges:** terrain realism and craters (E6); scattering, limb glow, shadow maps
  (E5); clouds on other bodies, oceans (E7). The fixer stays inside E4's scope: sky layer, body light,
  eclipses, stars and Milky Way, map and telescope, generator parameters, photometry and air data,
  the exposure model.
- **Anchors for an 8:** Kiesel reads instantly as a cube moon with the right phase; the day moon is
  pale and blue-washed, the night moon bright with Heimatshine on a crescent's dark part; stars stay
  still points of varied colour in pans; eclipses have a polygonal umbra and soft edges; the zoom never jumps; the
  telescope image is stable while tracking.

---

## 9. Acceptance (automatable, with thresholds)
Release builds on the baseline (Ryzen 5 9600X, GTX 1080, Vulkan, 1080p, path A unless stated), no
other build running (`ARCHITEKTUR.md` §10 rule 8). Real-time gates use paced benches; correctness gates use
Deterministic replays. **Rule:** every gate U1–U24 still passes after every beauty fix (U25;
`ARCHITEKTUR.md` §9, Beauty review). U11 retains the published E3 thresholds. Compare failed
checks with the same-session E3 baseline as specified by L15 in §14.

| # | Gate | Method | Threshold |
|---|---|---|---|
| U1 | Conic | cp-universe tests: 100,000 random conics with e in [0, 0.95], (0.95, 0.9999], [0.9999, 1.0001] and (1.0001, 50], exactly radial and v = 0 included; q 10 m–1e7 m; μ of Kiesel, Heimat and Sonne; Δt to ±10 periods (bound) or 3 × the SOI crossing time (open); reference: anomaly equations by 200-step bisection, Barker for parabolas; home orbits against `KeplerOrbit`; tick-scan crossings on 10,000 conics; cost bench | position ≤ 1e-9·max(r, q) + 1e-7 m, velocity ≤ 1e-9·v + 1e-9 m/s; near-parabolic band: energy and h ≤ 1e-12 relative, `from_state(state_at(T))` back at the epoch ≤ 1e-9 relative, v against central differences ≤ 1e-6 relative; home orbits ≤ 1e-6 m over [0, 1e7 s]; branches agree at e = 0.95 within 1e-9 relative; exactly 12 universal steps (counter); 16 pinned states bit-identical; never NaN or ∞; encode/decode bit-exact, malformed input an error; crossings tick-exact; PHYSIK 22 rails part: 100 periods back to start within 1e-6 m; PHYSIK 23 set-up (2·v_esc radial from r_K): open conic whose Exit tick equals brute force; `state_at` ≤ 0.25 µs elliptic, ≤ 1.0 µs universal (A) |
| U2 | SOI table and events | cp-universe tests against `home.toml`; `next_event` against a brute-force per-tick scan on 3,000 conics (1,000 Heimat → Kiesel encounters, 1,000 escapes, 1,000 decays below r_K) with windows ≤ one period or 3 SOI crossing times; the 14,000-conic version as an ignored release test run before acceptance | radii equal the Laplace pins (`cp-universe/tests/home_system.rs:88, 115, 149-156`); r_K of the 8 bodies within 0.1 m of §2.4; `scene_of(margin 0, None)` equals `dominant_body_in` with root → System on 100,000 points at 0.5–2 SOI; root scene id = `FrameId::System(HOME_SYSTEM_ID)`; ≤ 1 change over 1,000 cycles of ±0.25·margin·R; same tick and kind in 100 %; `Undecided` only with reached > from; hand-over jump ≤ 1e-6 m and ≤ 1e-9 m/s |
| U3 | atmosphere density | cp-universe tests on every home body | ρ0 at a = 0 within 1e-12 relative; at the geometric edge midpoint and corner of each body with air, absolute error in ρ_air/ρ0 against §3.6’s independent rounded-level profile < 1e-13 (use the loaded H, including Relikt before and after C1); non-increasing along 10,000 outward rays; C¹: one-sided derivatives at the taper start and at the top differ ≤ 1e-9·ρ0/H; exactly 0 for a ≥ top; equal bits for equal level; reach pinned per body (Heimat 41,308 ± 1 m) and ≤ 0.9·r_K; airless bodies 0; validation rejects `R + top ≥ r_K` |
| U4 | r_K and altitude | cp-universe tests, all 8 cube bodies and the star | `kepler_radius` = √3·1.375·R pinned, = radius for the star; beyond r_K the field equals −μp/r³ within 1e-14 relative on 10,000 points per body (extends `cp-universe/src/gravity/tests.rs:147-177`); at 0.99·r_K over a corner it differs by > 1e-6; altitude above face centres = geometric height exactly; potential strictly monotone in level on 100,000 points; `field` bit-identical (existing pins) |
| U5 | frames, time, placement | cp-universe tests | `convert_state` round trips over all ordered pairs of {System, Body(b), Inertial(b)} at 1,000 ticks within 2·SOI ≤ 1e-6 m and ≤ 1e-9 m/s; `frames_at(SimTime::at(T))` == `frames(T.seconds())` bit for bit; placement round trip ≤ 0.12 mm within 1e8 m; home placement id and position equal the catalogue home entry (`catalogue.rs:335-343`) |
| U6 | photometry, eclipses, insolation, stars | cp-universe tests | `irradiance` at Heimat's distance = 1,361.2 ± 0.1 W/m², inverse square; sun from Heimat m = −26.74 ± 0.01, full Kiesel −16.9 ± 0.1; `lambert_cube_flux` vs 1e6-sample integration ≤ 0.5 % on 1,000 geometries; at fixed observer distance, unoccluded irradiance bit-identical over 64 spin phases; `sun_silhouette_visibility` vs independent stratified first-hit ray/box integration in the §3.7 plane (≥ 1e6 samples) ≤ 1e-3 absolute on 2,000 poses including square and hexagonal sources, partial, grazing, overlapping and behind-source boxes; empty/full cover exactly 1/0; Kiesel's centre visibility ≤ 0.01 at the first lunar-eclipse tick (search of `home_system.rs:318-354`); `sun_events` matches every tick and kind of an independent eight-corner horizon and eclipse tick scan (including a grazing rise/set within one coarse bracket) on 1,000 points over one Heimat year (172,800 s); `ColorLut` within 1e-3 of `blackbody_color`; `sky_stars` equals a brute-force magnitude filter of `stars_within` sorted by magnitude, then id (§3.8; same ids, same order); catalogue digest unchanged; naked-eye count (m ≤ 6.5) reported |
| U7 | schema, identity, data not code | cp-universe and cp-app tests on temporary content directories | every new key parses with file:line errors; `home.toml` loads unchanged and keeps every pinned number, and with C1's values too; `ParamTable` hash independent of key order; `canonical_hash` stable under reordering of tables and sensitive to every field; `BodyTable` round trip, remap after an inserted body, corrupt input an error; both tightenings act (a fixture between the old and new reach is rejected); a fixture system with an extra moon loads, validates and streams every grid for 120 headless frames without code changes; a changed generator parameter changes `macro_hash` and the generated chunks |
| U8 | sky layer | cp-render GPU tests with `HeadlessTarget` read-back (`cp-render/src/headless.rs:115-282`) | splat sum = flux × (1 ± 1e-3) at 1,000 sub-pixel positions; still frames bit-identical; 64-frame pan at 0.3 px per frame: per-star summed flux std ≤ 0.5 %; T-weighted star behind a static edge: temporal std ≤ 1/255; a point nearer than geometry: full flux ± 1 %; behind geometry: ≤ 1/255; cube-sun checks below (L11); no value above 60,000 |
| U9 | body light | cp-render GPU tests on synthetic cubes in slots 0 and 1 | slot-1 face luminance = ρ/π·E·cos θ ± 2 %; planetshine ± 2 %; no sky or ground term on slot ≥ 1; slot 0's own face equals E2's daylight sun within 1/255 at 6 elevations; faces with the sun > 1° below their plane and self-shadowed cuts get 0 direct light, risers included; grazing sun across an edge: adjacent-pixel step across the diagonal ownership plane ≤ 2/255; slot-0 ambient on a night face seen from orbit ≤ 5 % of the day face's; universe inactive: pixel-identical to legacy |
| U10 | eclipse factor | cp-render GPU test vs the CPU `sun_silhouette_visibility`, including overlapping occluders and face-, edge- and corner-on sources, 30 configurations × 1,000 pixels | geometric factor before umbral glow: mean absolute error ≤ 0.02 after 32 TAA frames; exactly 0 in the umbra and 1 outside the penumbra |
| U11 | E2 and E3 unchanged | E2 showcase (hills 0–7, structures 0–2) and E3 showcase (cube 0–19) from the renderer of the E2/E3 commands, `VoxelRenderer::new_legacy`, on Vulkan and on DX12, each against references rendered on the same backend from d4f65059; E3 gates after E4 integration, the A9 and A18 suites on `new_legacy`; the hook-carrying `VoxelRenderer::new` at its default draws the same images on every backend and draw path (`cp-render/tests/voxel_pipeline.rs`) (L23) | ≤ 0.05 % differing pixels (`STREAMING.md:1475`); E3 A1–A19 pass or, if also failing at d4f65059 in the same session, are no worse than that baseline (L15) |
| U12 | positions and sizes | `probe positions`: 6 instants from S, 2 from Kiesel; in the rim band of §6.6 the displayed coverage area from the resolved alpha is reported next to the gated depth silhouette (L32) | bodies ≥ 4 px: silhouette centroid within 1 px of the analytic projection, area within 10 % of the projected reference cube (relief included, A); points: brightest pixel within 0.75 px; in the 1° view every in-frame stellar edge lies within 0.5 px of the independently projected eight-corner hull (pan across the edges if cropped); in full and partial occultations, zero farther-body samples inside the stellar core and all unoccluded samples outside it visible, excluding the 1 px AA band |
| U13 | phases | `probe phases`: Kiesel at 8 phase angles from 120 km in space (42.9 px, inside the rim band of §6.6: the lit fraction and face ratios with the rim weight forced to 0 are reported next to the gated values, L32); Thalassa in a 1° view at greatest elongation | Kiesel's lit fraction within ±0.05 of the analytic Lambert cube; visible face luminance ratios within 10 %; Thalassa 0.5 ± 0.08 |
| U14 | eclipses | `probe eclipse` at the first solar and the first lunar eclipse after t = 0; the lunar criterion is sampled while Kiesel's centre lies in the umbra (L26) | from 60 km: umbra centroid within 3 % of the umbra width of the §3.7 polygon-shadow prediction at that tick, area within 15 % of its predicted area; on the ground at the umbra centre: direct light ≤ 5 % of uneclipsed and sky-layer sun ≤ 1/255; lunar: Kiesel's mean luminance ≤ 10 % of uneclipsed |
| U15 | hand-over brightness | `probe handover`: Kiesel, Thalassa and Glacia receding from 8 px to 1 px over 300 frames; and the terrain↔cube↔point chain (L32): the same bodies from 128 px to 1 px over 699 frames at 45° and 60° phase, and at 45° with a lateral drift of 0.3 px per frame over all 699 frames (about 209 px; the read-back window follows the body, and the reference uses each frame's actual phase), and, reported but not gated, Thalassa's chain at 120° phase (§6.6), each with a square aperture over the projected bounding sphere (+2 px, at least 18 px) or the point profile less the median of a 2 px ring outside it; in the chain the Lambert cube reference integrates each visible face's exact solid angle from the eye (it tends to `lambert_cube_flux` as the body recedes), and the far-field value is reported next to it | in every pass: integrated flux within ±15 % of `lambert_cube_flux` (in the chain its exact near-field form) in every frame; frame-to-frame change ≤ 3 % |
| U16 | no shimmer; day and night | `probe shimmer` on `night` from §8.3's night view (still, and panning about the camera's vertical axis at 0.3 px per frame) at the start of the `night` route (tick 214,800, the night start of L33) and at the darkest instant of the §8.3 night that contains it (the sun below −20° and Kiesel down for the tick and the 600 after it; least reflector illuminance; L33 (1)); star count and pan at the darkest instant, still at both instants (the larger counts); every 5 × 5 sum less 25 × the median of its 17–20 px ring; complete tracks classed by T, codes and mean signal (L33 (2)): occluded (reported; U16 is judged only after O-U16-T, L33 (5)), resolved (the shot decoded to linear light), faint or clipped (the composite input before AgX); with fewer than 10 resolved tracks or fewer than half of the complete tracks gated the pan is not measurable and U16 fails; planetary points with ≥ 8 codes on/off at both instants, at least one at the night start (L33 (4)); reported: raw shot sums, 9 × 9 ring values, the isolated linear signal, per-class sizes and worst tracks, the night start's count and pan; shots at noon and at the first −20° crossing with Kiesel down, planets up or not; the moonlit sky colour comes from Kiesel only (§6.5, L25) | still: star pixel temporal std ≤ 1/255 over 32 frames; pan: per-star 5 × 5 summed std/mean ≤ 2 %; points the same; night: zenith radiance before pre-exposure ≤ 1e-8 lighting units and ≥ 300 stars detected (A); noon: 0 stars detected |
| U17 | fly there without loading | real-time `kiesel` and `thalassa`; Deterministic replays with `--check`; `probe holes`: the enclosed background pixels of the threshold are cracks, enclosed pixels whose ray hits occupied voxel data of a drawn body at full resolution; enclosed pixels with a free ray are apertures, reported separately next to the raw enclosed count (L19) | exactly one Settle (scene start); P99 frame < 16.6 ms, no frame > 20 ms; 0 magenta and 0 enclosed background pixels; `validate()` clean every frame; resident ≤ 5,500 and in-frustum ≤ 1,400 every frame; `budget_limited` ≤ 2 %; 0 sink refusals; lag share P99 ≤ 1 %, max ≤ 3 % (E3 A4 definition over all drawn grids, displayed view, `STREAMING.md:1461`); `e_eye` ≤ 1.5; refine latency P99 ≤ 250 ms, max ≤ 500 ms; 0 undeclared TAA cuts; 0 instant LOD switches |
| U18 | patched-conic transfer | `transfer` with `--check`; enclosed pixels classified into cracks and apertures as in U17 (L19) | U17's seamless conditions; hand-over at `next_event`'s tick with a jump ≤ 1e-6 m and ≤ 1e-9 m/s; capture periapsis in [7.5, 10] km (relaxation to [7.0, 11.0] km recorded, R17); landing reached |
| U19 | map zoom | real-time `zoom`; the image change of a frame is the residual after reprojecting each pixel into the previous frame with the observed camera motion and the pixel's scene depth (L27): the depth buffer where geometry wrote it; otherwise the known distance of the element drawn there without depth (map lines, markers and labels, the sun, catalogue stars), for an atmosphere's limb glow the depth of the nearest body geometry within 24 px, and infinity for content of unknown depth (where an anti-aliased edge or a glow may show the element or the background beside it, both depths are tried); counted on the pixels visible in both frames: a channel more than 48 codes outside the range of the previous frame's pixels around the reprojected position (L20); reported next to it and not gated: the raw RGB change at the same pixel, the residual with the depth buffer only (every pixel without geometry at infinity) and the disoccluded pixels | 2 m → 2e21 m → 2 m; 0 TAA resets; 0 instant LOD switches; every F change rebased; in 99 % of frames ≤ 1 % of pixels change by > 48/255; every representation band of §7.2 present at 7 checkpoints; P99 < 16.6 ms, no frame > 20 ms; no NaN or ∞ pixel; orbit lines ≤ 1 px from the analytic ellipses; the home star ≤ 1 px from its catalogue projection at 1 kpc and 30 kpc |
| U20 | telescope | real-time `telescope` with `Streamer::drawn` inspection | drawn level at the view centre ≤ 5 (3.5°), ≤ 4 (2°), ≤ 1 (0.25°) within 3 s of an eyepiece change; `e_eye` ≤ 1.5; caps hold; P99 < 16.6 ms, no frame > 20 ms; tracking error ≤ 5 px over 30 s; Kiesel pixels temporal std ≤ 2/255 over 32 tracking frames; after closing: Primary lag share ≤ 1 % within 1 s and ≥ 90 % of its resident chunks kept |
| U21 | frame switches | `probe switch` on `kiesel` and `thalassa`; the image criterion uses the raw images; a switch above it still counts as clean when a second history with that switch held fixed renders byte-identical images before, during and after the event (L18); both histories are reported | every change of F, N and the camera's scene: 0 TAA resets, 0 instant LOD switches, image change ≤ 2 × the median of the 10 previous frames; drawn non-subject bodies ≥ 16 px move ≤ 0.05 px per frame in render space (analytic, ×1 routes) |
| U22 | budgets | bench `universe` object; lighting against a universe-inactive replay of the same frames; the resources pose draws a far body and fails without its timestamp or allocator report (L32); time lines on an idle machine, shown by the guard log of `pair/gpu-run.ps1` (L32 (8), L33 (6)); `sky_layer` from the first three valid paced Vulkan `night` runs of the integrated tree, each ≤ 0.25 ms, with the composite pass's P50/P99 of the same report reported (L33 (6)) | `sky_layer` P99 ≤ 0.25 ms (`night`); `far_terrain` P99 ≤ 0.30 ms over the frames that draw it (`night`, `eclipse`; L32); galaxy ray march ≤ 0.6 ms; lighting +0.20 ms (+0.35 ms in eclipse frames); `overlay_3d` ≤ 0.10 ms; E4 frame-thread CPU P99 ≤ 0.5 ms; selection P99 ≤ 0.5 ms with 8 grids (E3 A6); start-up ≤ 3 s off the frame thread (A); VRAM < 3 GB; E4 GPU resources ≤ 96 MB; base caches as configured (443.5 MiB); pipelines < 64 |
| U23 | determinism and multiplayer | goldens of 10,000 Conic evaluations, 1,000 `next_event` searches, 10,000 densities, 1,000 `frames_at`, the home `canonical_hash`, on 1, 4 and 9 workers in dev and release; route shots twice; `observer` route | identical hashes; repeat shots differ in ≤ 0.05 % of pixels with no channel off by > 2/255; report byte identity (L8); the Omni camera's nodes within 312 m reach e ≤ 1 within 3 s while the Primary's lag share stays ≤ 1 % |
| U24 | multi-body forecast | Inline selection with a mock sink at 24 poses (S; Kiesel surface; 20 km, 2 km, 300 m above Kiesel; the 5 eyepieces on Kiesel; 1° on Thalassa; map at block level over Kiesel and over Heimat; observer) with classes from the real `CubeHillsSource` and the shared observer cut of L13 | desired resident ≤ 4,400; Primary in-frustum ≤ 1,120 |
| U25 | beauty | E4 showcase (32 shots, 4 motion pairs) plus the E2 and E3 showcases; 3 judges, 14 criteria (`ARCHITEKTUR.md` §9, Beauty review) | every judge averages ≥ 8.0, no criterion below 7.0; U1–U24 still pass after every fix |
| U26 | workspace | `check.ps1` | green |

**U8 solar read-back (L11).** At 60° and 2° FOV, compare the 50 % coverage contour with an
independent f64 corner projection in face-, edge- and corner-on views. Maximum edge displacement
is 0.5 px in both sky and ideal mirror, after reflecting the reference rays for the mirror. With
unit texture modulation, interior face radiance at the centre and at 80 % of the half-edge agrees
with §6.4 within 2 %. Track a resolved spot through one eighth-turn while its face stays visible:
its centre follows its projected face UV within 1 px. After 43,200 s the face image repeats within
1 % of face peak at fixed observer pose. In a resolved, corner-on fixture, measure corona radiance
along the outward normal at each edge midpoint: from one to two e-folding widths it falls by a
factor of e within 5 %. In vacuum, below HDR clipping and before tone mapping,
integrate radiance times pixel solid angle over core and corona. At each of 64 orientations the
result is within 1 % of input flux. Repeat at projected sizes 1.49 and 1.51 px, with ≤ 1 % flux
step at fixed input flux. An isolated active lighting background contributes exactly zero core.
U11 covers inactive reflections and backgrounds.

---

## 10. Work packages and build order

### 10.1 Packages
Paths relative to `engine/`; ownership disjoint. Every path is free of E3 (`STREAMING.md:1485-1488,
1574-1576`) or belongs to the hook batch, whose owners make those changes.

**WP-U0 — hook batch (§10.2).**
- Owns (temporarily, exclusively under L4): the E3-owned files
  of §10.2 and new `crates/cp-render/tests/voxel_universe_hooks.rs`; also
  `crates/cp-render/src/shader/wgsl/voxel/taa.wgsl` (free, `STREAMING.md:1574-1576`; changed here
  together with `taa.rs` so that the `GpuTaa` mirror stays consistent, then owned by WP-U3).
- Depends on: WP-D, WP-F, WP-G and WP-H landed; the frozen `extension.rs` and `bodies.rs` layouts and
  the stub files `src/shader/wgsl/universe/*.wgsl` of WP-U3/WP-U4 (same batch).
- Tests: §10.2 per hook; U11 legacy images. Time-boxed to 3 days; L4 stops the workflow if H-F1 or H-F2 has not landed. Other hooks use their listed fallbacks.

**WP-U1 — cp-universe dynamics.**
- Owns: new `crates/cp-universe/src/{time.rs, refframe.rs, refframe/tests.rs, conic.rs, conic/tests.rs,
  soi.rs, soi/tests.rs, view.rs, identity.rs, identity/tests.rs}`; new
  `crates/cp-universe/tests/{conic_reference.rs, soi_home.rs, universe_golden.rs}`.
- Deliverables: §3.2–§3.4, §3.10, §4.2–§4.3.
- Tests: U1, U2, U5 (frames), U7 (identity), U23 goldens.
- Depends on: WP-U2's day-0 signatures (`kepler_radius`, `level`, `atmosphere`, `insolation`,
  `placement`).

**WP-U2 — cp-universe body data.**
- Owns: `crates/cp-universe/src/{lib.rs, body.rs, system.rs, system/tests.rs, gravity.rs,
  gravity/tests.rs, schema.rs, schema/tests.rs, document.rs, error.rs, fixtures.rs, catalogue.rs,
  catalogue/tests.rs}`; new `src/{params.rs, atmosphere.rs, atmosphere/tests.rs, photometry.rs,
  photometry/tests.rs, eclipse.rs, eclipse/tests.rs, sky.rs, sky/tests.rs, placement.rs,
  placement/tests.rs, galaxy.rs, galaxy/tests.rs}`; `crates/cp-universe/tests/{home_system.rs, load.rs}`,
  new `tests/e4_home.rs`.
- Deliverables: §3.5–§3.9, WP-U1's module lines and re-exports on day 0.
- Tests: U3, U4, U5 (placement), U6, U7 (schema); every existing cp-universe test and pin unchanged
  except the documented tightening boundaries.
- Depends on: nothing.

**WP-U3 — cp-render sky layer.**
- Owns: `crates/cp-render/src/lib.rs` (module lines `extension`, `bodies`, `sky`, `map` on day 0);
  new `src/extension.rs`, `src/sky/**` (incl. `sky/wgsl/*.wgsl` and its library);
  `src/shader/wgsl/voxel/taa.wgsl` after WP-U0; new `tests/universe_sky.rs`.
- Deliverables: `FrameExtras`/`ExtrasContext` (day 0), `SkyRenderer` (§6.4, sky side of §6.6).
- Tests: U8; naga validation of every sky module on the baseline target; sky pass timing; f16
  levels of magnitudes 0–8.5 stay normal after pre-exposure.
- Depends on: WP-U0 (H-F1, H-F7) for integration only; standalone `HeadlessTarget` tests before.

**WP-U4 — cp-render body light, eclipse, map.**
- Owns: new `crates/cp-render/src/bodies.rs`, `src/map/**` (incl. `map/wgsl`);
  `src/shader/wgsl/universe/{light.wgsl, eclipse.wgsl, body_shape.wgsl}` (content; the stubs land in
  the hook batch); additive helpers in `src/voxel/camera.rs` (no field changes); new
  `tests/{universe_light.rs, universe_map.rs}`; with the bodies package (L32) new
  `src/voxel/far_body.rs` and `src/shader/wgsl/universe/far_body.wgsl`.
- Deliverables: §6.2, §6.3, the GPU level function, the universe data layout, `MapOverlay`,
  `Camera::rebased`/`GridPose::rebased`.
- Tests: U9, U10; Rust ↔ WGSL layout mirrors; `body_shape.wgsl` vs `GravityField::level` within 1e-5
  relative on 10,000 points; map line coverage 1.5 ± 0.25 px and depth occlusion; with the bodies
  package (L32) the far-body occlusion GPU test of L32 (4).
- Depends on: WP-U0 (H-F2, H-F3, H-F6) for integration; WP-U2 (reference values).

**WP-U5 — cp-app universe runtime.**
- Owns: new `crates/cp-app/src/universe.rs` (declares WP-U6's files on day 0) and
  `crates/cp-app/src/universe/**` except `crates/cp-app/src/universe/measure/**` (options, clock,
  worlds, generators, glue, views, represent, frame, camera, telescope, map, light, sky_data, albedo,
  maps, hud, run, route, showcase).
- Deliverables: §4.4–§4.5, §5, §6.5, the CPU side of §6.2–§6.4, §7, §8.1–§8.3, §8.5; the runtime
  API frozen on day 0.
- Tests: N/F rule and hysteresis; rebase keeps camera states within I3 and `is_taa_cut` false;
  GridView eye equals `GridPose::frame_to_grid` on random poses; quantisation never changes a split
  or merge on 1,000 recorded poses; representation thresholds; factory maps keys and parameters,
  rejects plane generators on cube bodies and unknown keys; `BodyAlbedo` within 1 % of a first-hit
  control on the visible faces, with a fluid-over-floor column, a canopy-over-ground column and a
  re-prepared chunk (L32);
  occluder pre-cull consistent with `sun_silhouette_visibility`; exposure monotone and continuous, night light
  continuous through sunset and eclipses; map focus blend continuous (≤ 1 mm); routes deterministic,
  C¹, within the speed law ± 5 % and clearance; transfer search finds the periapsis band; GPU-gated:
  300 frames of `kiesel` without sink refusal; U24.
- Depends on: WP-U0 (H-F1–H-F3, H-F5, H-H1; H-F4, H-F6, H-F7, H-G1 as available), WP-U1, WP-U2,
  WP-U3 and WP-U4 APIs.

**WP-U6 — cp-app universe measurement.**
- Owns: new `crates/cp-app/src/universe/measure/**` (shot, bench, probe, acceptance, metrics), new
  `crates/cp-app/tests/universe.rs`, `engine/docs/bench/e4/**` (outputs).
- Deliverables: §8.4 and the runners of §9.
- Tests: option parsing and errors; schema-3 fields present and typed; centroid, lit-fraction,
  flux, shimmer and luminance-step metrics on synthetic images with known answers; acceptance
  evaluation on recorded pass and fail fixtures; GPU-gated: `bench --route kiesel --frames 600`
  writes a valid report, two `transfer` shots at the same time meet U23.
- Depends on: WP-U5's runtime API (day 0), H-H1.

**WP-U7 — cube sun (L11).**
- Starts after WP-U4 and WP-U0 part B have both landed, with WP-U2 and WP-U3’s solar files
  handed off. No other package edits a handed-off file until WP-U7 returns it after review. Its
  changes in those files are limited to the solar sections.
- From WP-U2: `cp-universe/src/{lib.rs,eclipse.rs,photometry.rs}` and their solar tests, including
  `tests/e4_home.rs`. Deliver the §3.7 export, union clipping, insolation, bounds and tick events.
- From WP-U3: `cp-render/src/sky/**` and `tests/universe_sky.rs`. Deliver the §6.4 face image,
  silhouette corona, flux normalisation, occultation and splat, and the §6.7 sky inputs.
- From WP-U4: `cp-render/src/bodies.rs`, `src/shader/wgsl/universe/{light,eclipse}.wgsl` and
  `tests/universe_light.rs`. Deliver the uniform mirrors and per-pixel polygonal penumbra.
  After part B, WP-U7 owns the solar background/reflection call sites in the released H-F2
  `src/shader/wgsl/voxel/lighting.wgsl` for this change. Paths are relative to the named crate.
- WP-U5 owns the app pose, culling and flux wiring against §§3.7 and 6.7. WP-U6 owns the probes.
  WP-U7 supplies the square/hexagon and overlap fixtures, tests U6/U8/U10 and the header offsets.
  Integration checks U11, U12, U14 and the existing U22 budgets.

### 10.2 The hook batch (WP-U0, additive and default-off) — frozen on E4 day 0 (2026-11-30)
The object flag word, material B packing, uniform bytes and pass context are frozen in §6.7.
E3's zero flag word is set in `voxel/camera.rs::compose_object`. WP-U0 owns the integration files
in the following table (the WP labels identify the E3 file owners). All setters take `&mut self`.

```rust
impl VoxelRenderer {
    pub fn render_with(&mut self, gpu: &GpuContext, input: &FrameInput<'_>,
                       extras: Option<&mut dyn FrameExtras>) -> Result<FrameStats, RenderError>;
    pub fn set_universe(&mut self, gpu: &GpuContext, data: Option<&[u8]>) -> Result<(), RenderError>;
    pub fn rebase(&mut self, change: RelativeTransform);
    pub fn set_body_ground_maps(&mut self, gpu: &GpuContext, maps: &[FaceGroundMaps]) -> Result<(), RenderError>;
    pub fn set_pre_exposure(&mut self, p: f32);
}
impl VoxelScene {
    pub fn set_object_light(&mut self, object: ObjectId, slot: u8) -> Result<(), VoxelError>;
    pub fn set_object_fade(&mut self, object: ObjectId, level: u8) -> Result<(), VoxelError>;
    pub fn set_object_moving(&mut self, object: ObjectId, moving: bool) -> Result<(), VoxelError>;
    pub fn set_object_ground_maps(&mut self, object: ObjectId, set: u8) -> Result<(), VoxelError>;
}
impl Camera { pub fn rebased(&self, change: &RelativeTransform) -> Self; }
impl GridPose { pub fn rebased(&self, change: &RelativeTransform) -> Self; }
```

Slot and map-set indices are 0–15, fade level 0–16. Invalid ids, out-of-range values and
invalid uniform lengths return an error before changing state. Ground-map sets form a packed
atlas (L24): every set keeps its native size, unpadded, in one Rgba8 layer array, packed by
first-fit-decreasing shelves within groups of six face layers; a new group starts at the
device's `max_texture_dimension_2d`. Each set carries `[R, 1/(2R), texel, size]` and
`[x, y, layer, set count]` (16 × 32 B); the shader reads the count from set 0 and clamps
bilinear sampling to the set's texel centres, so each set keeps its world extent. A single set
keeps the S × S × 6 texture and the frame-uniform path. 1–16 sets; index 0 is the frame
default. P is finite and positive, initially 1. A cut starts fresh history.
`render` delegates with `None`; the original `FrameInput` remains usable for every caller.

H-F2 and WP-U4 share these WGSL signatures in `universe/light.wgsl`. Positions are camera-relative
metres in F, normals are unit vectors in F, and albedo and emissive are linear RGB. `universe_sun`
returns incident direct light before the local material response, `universe_extra` the additional
Lambertian radiance, and `universe_ambient` the dimensionless ambient multiplier (§6.2).
`universe_far_pixel` returns the far body's linear HDR colour after haze and clouds, with alpha 0.
All four functions run before the common pre-exposure multiply.

```wgsl
fn universe_sun(position: vec3<f32>, normal: vec3<f32>) -> vec3<f32>
fn universe_extra(position: vec3<f32>, normal: vec3<f32>, albedo: vec3<f32>) -> vec3<f32>
fn universe_ambient(position: vec3<f32>) -> f32
fn universe_far_pixel(slot: u32, position: vec3<f32>, normal: vec3<f32>,
                      albedo: vec3<f32>, emissive: vec3<f32>) -> vec4<f32>
```


| Hook | Owner, files | Change | Need | Fallback | Test |
|---|---|---|---|---|---|
| H-F1 | WP-F: `voxel/renderer.rs`, `voxel/pipelines.rs`, `wgsl/voxel/composite.wgsl` | `VoxelRenderer::render_with(gpu, &FrameInput, Option<&mut dyn FrameExtras>)`, `render` = `render_with(…, None)`; transient `sky` (Rgba16Float, output size); declared passes `after_lighting` (HDR load/store, before taa), `sky_layer` (after taa), `overlay_3d` (after composite and bounds, before overlay, output `LoadOp::Load`, depth read-only); L32 adds `far_terrain` (E4 renderer, after taa and before `sky_layer`, recorded by the renderer); `ExtrasContext` with depth and the TAA output (on `far_terrain` frames its outputs, except in `record_after_lighting`, §6.7); composite adds `sky.rgb` after exposure when recorded; timings under these names. Today `render` hard-codes its passes, composite clears the target and the overlay comes last (`renderer.rs:832`; `pipelines.rs:743-757`) | must | none: no stars, points or sun | a mock extra's quad appears only where T > 0; `overlay_3d` depth-tested against a known depth; default images unchanged |
| H-F2 | WP-F: `voxel/{layout.rs, pipelines.rs, renderer.rs}`, `shader/mod.rs`, `wgsl/voxel/{lighting.wgsl, common.wgsl}`, `debug_view.rs`, `wgsl/common/debug_view.wgsl` | `VoxelRenderer::set_universe(gpu, Option<&[u8]>)`: an 8 KiB uniform in the lighting pass (all zero = inactive). `BUILTIN_FILES` (`shader/mod.rs:151-171`) lists `universe/{light, eclipse, body_shape}.wgsl` (stubs from WP-U4 in the same batch). Call sites in `fs_lighting` (`lighting.wgsl::fs_lighting`): load the slot from material B (§6.7), keep the fade code from albedo A for `fade_foreign`; (a) slot ≥ 1 returns `universe_far_pixel`; (b) slot 0's direct term uses `universe_sun(position, normal)` instead of `frame.sun_color`; (c) slot 0 adds `universe_extra`; (d) slot 0's sky and ground ambient × `universe_ambient(position)`; (e) where slot 0's `far.y` > 0 (L32), slot 0 also evaluates `universe_far_pixel` and returns `mix(result, far pixel, far.y)`, and N's background limb glow is scaled by `1 − far.y`. When active: background alpha = `1 − cloud alpha` (E3 background 1.0), geometry alpha 0 (E3 geometry 1.0), no solar core in the background (L11 assigns the active mirror path of `sun_core` to WP-U7 after part B). Debug views 14 BodySlot, 15 Eclipse, 16 Transmittance (after E3's 0–13, `cp-render/src/debug_view.rs`) | must | stop and report to the lead if H-F2 cannot land (L4) | stubs equal legacy; a synthetic slot-1 cube lit from the table (U9); legacy alpha untouched when inactive |
| H-F3 | WP-F: `voxel/{scene.rs, state.rs, layout.rs, cull.rs}`, `wgsl/voxel/{gbuffer.wgsl, cull.wgsl, common.wgsl}` | per-object words of the flags layout: `VoxelScene::set_object_light(object, u8)`, `set_object_fade(object, 0..=16)`; both G-buffer phases preserve the albedo A fade code and encode the slot in material B with its translucency class (L10, §6.7); an item keeps threshold b only if its own fade keeps it and `b < object level`; level 0 produces no draws on paths A, B and direct (`common.wgsl` `slot_masks`, `cull.rs` mirror, `STREAMING.md:888-893`) | must (fade: should) | without fade: hidden roots through the sink and a hard 2.0/2.4 px switch (§5.5) | slot round trip through the G-buffer; exact coverage at all 17 levels; level 0 gives 0 fragments; legacy G-buffer bit-identical |
| H-F4 | WP-F: `wgsl/voxel/gbuffer.wgsl`, `voxel/{pipelines.rs, layout.rs, scene.rs, taa.rs}`, `taa.wgsl` | `VoxelScene::set_object_moving(object, bool)` → bit 4; flagged objects write screen velocity from `prev_local_to_clip` (composed but unused today, `camera.rs:291-295`) into an `Rg16Float` target (`ARCHITEKTUR.md` §5.3); TAA reprojects those pixels by it (today static only, `taa.wgsl:141-153`) | should (required by P2/E8) | F = displayed subject (§4.4); telescope routes ≥ 20° elevation; smear at warp recorded | known motion reprojected within 0.05 px |
| H-F5 | WP-F: `voxel/{renderer.rs, scene.rs, state.rs, stats.rs}` | `VoxelRenderer::rebase(change: RelativeTransform)` (old F → new F): maps the stored previous camera (`renderer.rs:210`) and every object's previous pose by `p′ = R·p + t` using `Camera::rebased`/`GridPose::rebased` (WP-U4); `FrameStats.taa_cut: bool` | must | one counted cut per change (fails U21) | a static scene rebased by a large rotation and translation: no cut, image within 1/255 on ≥ 99.9 % of pixels |
| H-F6 | WP-F: `voxel/{ground.rs, renderer.rs, scene.rs, layout.rs}`, `wgsl/voxel/gbuffer.wgsl` | `VoxelRenderer::set_body_ground_maps(gpu, &[FaceGroundMaps])`: several sets packed into one layer array (L24) with per-set `[R, 1/(2R), texel, size]` and `[x, y, layer, set count]` (one set today, `renderer.rs:452`; `ground.rs:159`); `VoxelScene::set_object_ground_maps(object, set)` → bits 16–19 | should | Heimat's maps for every body | each set sampled at its own R; set 0 equals E3's single set |
| H-F7 | WP-F: `voxel/{taa.rs, renderer.rs}`, `taa.wgsl` (free, changed in the batch) | TAA resolves alpha like colour (history at the reprojected uv, clipped to the 3 × 3 min/max, same weight; current alpha on cut; today alpha is 1, `taa.wgsl::fs_taa`); `VoxelRenderer::set_pre_exposure(p: f32)`: `GpuTaa` (144 B in E3, `taa.rs:79-89`) gains the ratio `P_n/P_{n−1}`, the history is multiplied by it before blending; every HDR write and the history clamped at 60,000 | should | exposure after HDR storage as today; only the sky layer pre-exposed (§6.5) | static edge: alpha temporal std ≤ 1/255 after 32 frames; a 1,000× exposure step causes no NaN, ∞ or overflow; ratio 1 and alpha 1 give legacy images |
| H-D1 | WP-D: `cp-stream/src/occlusion.rs`, `select.rs` | Frustum views use core occlusion when the eye lies outside the core (today they never occlude, `STREAMING.md:1105`) | optional | Primary at bias 1.5 while a Frustum view is displayed | a cube's far side is not refined in a Frustum view |
| H-D2 | WP-D: `cp-stream/src/select.rs` | make the shared `select.rs::Walk::odo` and the associated walk thresholds per grid | optional | eye quantisation (§5.3) | a fast far grid does not raise a static grid's visits |
| H-G1 | WP-G: `cp-app/src/stream_glue.rs`, `generators.rs` | reuse `PreparedBackend::register(&self, grid: GridId, object: ObjectId)`, `SinkState::register_grid(&mut self, grid: GridId, centre: i32)`, `generators::{cube_source_with, cube_palettes}` and `scene::cube::face_ground_maps(jobs: &JobSystem, source: &CubeSource, half_edge: f64) -> FaceGroundMaps`. WP-U5 resolves §3.9 overrides before constructing its `CubeSource`; E3 already exposes the default builders | should | E4's own glue and factory, tested equal (same `GeneratorIdentity`) | prepared ranges equal on 200 keys |
| H-H1 | WP-H: `cp-app/src/lib.rs`, `cli.rs` | `pub mod universe;`, `Subcommand::Universe` and `Command::Universe(UniverseArgs)`; forward trailing OS strings to `universe::options::parse(args: impl IntoIterator<Item = OsString>) -> Result<UniverseArgs, UsageError>`; dispatch from `lib.rs::run` to `universe::run_command(args: &UniverseArgs, out: &mut dyn Write) -> Result<(), Failure>`; one usage line | must | none | CLI parse tests |
| C1 | WP-U0 (L4): `content/base/systems/home.toml` | the keys and values below, after WP-U2's schema lands | should (U25 waits for it) | defaults (§2.3); gates use fixtures | `home.toml` loads; `tests/home_system.rs` green |

**C1 values** (all (A), starting points for the beauty loop):
- `[system]` `distance_scale = 18_261.46`, `galactic_tilt_deg = 60.2`; Sonne `temperature_k = 5772.0`,
  `luminosity_solar = 1.0`.
- Albedo, tint, air (`surface_density_kg_m3` / `scale_height_m` / `extinction`):

  | Body | albedo | tint | ρ₀ | H m | extinction |
  |---|---|---|---|---|---|
  | Heimat | 0.30 | #6f8f6a | 1.225 | 2,500 | 0.075, 0.14, 0.30 |
  | Kiesel | 0.12 | #8e8a84 | – | – | – |
  | Cinder | 0.10 | #5a514b | – | – | – |
  | Ignis | 0.15 | #8a5a3c | 2.0 | 1,200 | 0.25, 0.30, 0.40 |
  | Thalassa | 0.25 | #4f6f9a | 1.6 | 3,000 | 0.12, 0.20, 0.35 |
  | Glacia | 0.60 | #d8e4ee | 0.6 | 1,500 | 0.05, 0.08, 0.14 |
  | Zephyr | 0.40 | #a7b59a | 1.0 | 2,000 | 0.08, 0.14, 0.26 |
  | Relikt | 0.15 | #7a6a5c | 0.2 | 800 | 0.02, 0.03, 0.05 |
- `[body.generator_params]` (fields of `CubeHillsConfig`, `cp-worldgen/src/cube/field.rs:54-90`;
  palette roles of `cp-worldgen/src/palette.rs:127-164`; blocks `content/base/blocks/terrain.toml:64-107`
  — gravel 64, ice 79, clay 86, basalt 93, slate 107 — and lava `fluids.toml:14`): Heimat none (E3's
  identity); Kiesel `relief_scale = 0.5` (479 + 26 m against 1,346 m of headroom,
  `STREAMING.md:549-551`), `tree_density = 0.0`, palette grass, dirt, sand, snow → gravel, stone →
  basalt, water → basalt (dark maria in the basins); Cinder as Kiesel with stone → slate and E3's
  relief; Ignis `tree_density = 0.05`, grass → basalt, dirt → gravel, water → lava; Thalassa
  `continent_offset_m = 38.0` (mostly ocean); Glacia `snow_line_m = -200.0`, `tree_density = 0.2`,
  grass and dirt → snow, water → ice; Zephyr `tree_density = 0.5`; Relikt `tree_density = 0.0`,
  grass → gravel, dirt → clay, stone → slate, water → ice.

L4 assigns this batch and C1 to one dedicated WP-U0 agent. C1 waits for the WP-U2 schema. Integration by the other packages follows review of the batch.

### 10.3 Build order
1. **Precondition:** E3's WP-F, WP-G and WP-H have landed (with WP-B, WP-D, WP-E).
2. **E4 day 0 (2026-11-30):** frozen contracts cover the signatures of §3–§4, §6.7 (`FrameExtras`, `ExtrasContext`, the universe
   data layout, the flags layout), the hook signatures of §10.2 and the runtime API of §8.1. WP-U2
   lands its data types with defaults within one day.
3. WP-U1, WP-U2, WP-U3 and WP-U4 start on day 0 (WP-U3/U4 against their own headless harness);
   WP-U0 runs in parallel, time-boxed to 3 days, in this order: H-H1 and H-F2's file registration
   with WP-U4's stubs, H-F1, H-F3, H-F5, then H-F2's call sites, H-F7, H-F6, H-F4, H-G1, C1; each
   hook lands with its default-image test.
4. WP-U5 integrates once WP-U1, WP-U2, H-F1–H-F3, H-F5 and H-H1 have landed, against WP-U3's and
   WP-U4's frozen APIs; pre-exposure (H-F7), ground-map sets (H-F6) and
   velocity (H-F4) join as they land.
5. WP-U6 starts against WP-U5's frozen API and integrates as WP-U5 lands.
6. **WP-U7 (cube sun).** After WP-U4 and WP-U0 part B have landed, transfer exclusive solar-file
   ownership as in §10.1. The day-0 WP-U3/U4 and WP-U0 batches land against their original layouts.
   WP-U5 can target the frozen L11 interfaces immediately and integrates
   their implementations when WP-U7 lands. WP-U6 then runs the amended position and eclipse probes.
7. **Integration:** `check.ps1`; U1–U24 on an idle machine; C1; the beauty review (U25); the workspace gate U26.

---

## 11. Risks and mitigations
| # | Risk | Mitigation |
|---|---|---|
| R1 | Visible correctness needs hooks in WP-F's busiest files (renderer, lighting, gbuffer, layout, taa) while E3 integrates or runs its beauty loop | small additive hooks with E4-supplied WGSL; defaults off; U11; one owner serialises them with beauty fixes; time-box and fallbacks; without H-F1 or H-F2 acceptance is blocked and escalated, not faked |
| R2 | The lighting pass is already over budget (2.2–3.2 ms vs 1.6 ms, repo `docs/STAND.md:170`) | slot 0's additions are O(60 flops) per pixel; eclipse work only for listed occluders after a cone test; U22 against an inactive replay |
| R3 | Multi-grid streaming was tested in E3 only with synthetic grids (`STREAMING.md:58-59`); E3's odometer is shared across grids | eye quantisation; U24 forecast; H-D2 |
| R4 | TAA without velocity smears bodies that move in F (warp, telescope foreground ≈ 8 px per frame at 1 km and 2°) | F = displayed subject; ≥ 20° telescope rule; U21 at ×1; H-F4 |
| R5 | f16 night values (a magnitude-0 star 7e-5 per pixel; moonlit terrain ≈ 4e-5) and overflow after a sudden day | pre-exposure with history rescale and the 60,000 clamp (H-F7); asymmetric adaptation |
| R6 | Sparse night sky: ≈ 500–1,500 naked-eye stars within 50 pc (A) against ≈ 9,000 on Earth | Milky Way panorama; the deferred catalogue v2 option; the beauty review decides |
| R7 | Every body is `cube_hills` until E6, so bodies look alike | generator parameters (palettes, relief, trees, maria, lava, ice) and tints via C1; per-body ground maps (H-F6); judges told the E6 scope |
| R8 | Eclipse coverage at grazing contact or with overlapping boxes | Compare clipped polygon union against independent first-hit rays (U6) and the GPU against CPU (U10). Geometric area defines the penumbra (§3.7). |
| R9 | Physics and render disagree on altitude and air | one level altitude (I11) for density, boundary, space factor, HUD and lighting; validation keeps every air inside r_K |
| R10 | The galactic tilt is rejected | the Milky Way lies on the planets' band (variety loss); the key stays for other systems |
| R11 | Conic numerics near e = 1, radial cases, cosh overflow; no asinh in det (`cp-core/src/det.rs:165-210`) | universal variables with exactly 12 Laguerre–Conway steps, period reduction, the domain cap, invariant tests in the near-parabolic band (U1); the count may only rise |
| R12 | Conic cost against PHYSIK's B5 (2,000 rails bodies) | hybrid evaluator (≤ 3 `sin_cos` for most rails orbits); U1 cost gate; lazy rails poses (P7) |
| R13 | Moving E3 code: every cited WP-D/F/G/H line moves | hooks against the landed code; builders re-read; names, not lines |
| R14 | P1 needs cp-universe in parallel | ownership by WP-U1/U2; `UniverseView` frozen on day 0; requests through E4; no cp-core change |
| R15 | The beauty bar of 8.0 may be out of reach (E2 ended at 6.79 / 6.93 / 7.18, repo `docs/STAND.md:173-175`) | the showcase centres on E4 content; scope told; the owner decides, as for E1/E2 |
| R16 | Lost detail around the player while the telescope or map is displayed (Primary at bias 1.5) | re-refines from the memory cache within ≈ 0.5 s; the telescope switch is a cut anyway; U20 measures the return |
| R17 | The transfer search finds no Kiesel periapsis in [7.5, 10] km (6° inclination, e = 0.02) | 2-D search over departure tick and burn; recorded relaxation to [7.0, 11.0] km |
| R18 | A displayed Frustum view is not covered by the in-frustum cap (`STREAMING.md:1132-1134`) | ≤ ≈ 900 chunks (D, A); frame-time gates; H-D1 |
| R19 | Points in front of geometry ignore the camera's clouds (A) | rare (transits, mostly from space); recorded |
| R20 | The exposure model and many content values are interim (A) | parameters marked; data, not code; E5 replaces the exposure model |
| R21 | Eight worlds: start-up time (ground maps, bakes, star query ≈ 85,000 cells) and memory | parallel builds and disk caches inside the single Settle; per-body base caches (443.5 MiB) |
| R22 | Patched conics differ strongly from n-body near Kiesel (Heimat's tide ≈ 62 % of Kiesel's pull at its SOI edge, D) | accepted by `PHYSIK.md`, Time stepping, Fictitious forces; routes and physics share the model |

---

## 12. Amendments applied on 2026-11-30

L9 applied in ARCHITEKTUR 1–13, PHYSIK P1–P8 (P7 is a P4 design input under L3) and STREAMING S1–S4. Item 5 follows L10. C1 remains assigned to WP-U0 after WP-U2's schema lands.

**ARCHITEKTUR.md**
1. **§2.2 spaces** (`ARCHITEKTUR.md` §2.2): System = "inertial frame, origin at the root star's
   centre (children do not pull their parents), axes = galaxy axes rotated by the system's
   placement"; add "Inertial(body): body-centred, system axes — conics, rails, trackers"; Render =
   "axes of the displayed view's render frame (the environment body's, the telescope target's, the
   map focus's, or the system frame); a frame change rebases the previous camera and poses, never
   cuts"; add "one loaded system per session in E4; later systems get disjoint body-id bases".
2. **§2.2 ids:** `FrameId::System(id)` is the scene of everything outside every planet's SOI; the
   root star has no body scene; persistent data refers to bodies by key or by the key-sorted body
   table of the save, never by `BodyId`.
3. **§2.5:** every ephemeris, conic and SOI query a simulation makes is a pure function of (content,
   tick); fractional render time never enters simulation state.
4. **§3.1 table** (`ARCHITEKTUR.md` §3.1): cp-universe adds "reference frames and state conversion,
   galaxy placement, photometry, eclipses and insolation, `UniverseView`".
5. **§5.3 cp-render:** light slot in material B with translucency, E3 fade in albedo A (§6.7, L10); HDR alpha = T,
   resolved by TAA; the `after_lighting`, `sky_layer` and `overlay_3d` passes through `FrameExtras`;
   per-object fade, light slot and ground-map set; `rebase`; pre-exposure with history rescale; the
   GpuObject flags layout; velocity for moving objects (E4 should, P2 must).
6. **§6 cp-universe** (`ARCHITEKTUR.md` §6 cp-universe): replace the bullet by a summary of this file:
   `Conic` (hybrid evaluator, any e, tick-exact analytic crossings, 64-byte encoding); `SoiTable`
   (scenes, 0.5 % margin, events, rails verdict, hand-over); level, altitude, r_K; atmosphere as a
   function of the level, every top inside r_K; photometry with a per-system distance scale;
   analytic eclipses; placement; `UniverseView`; optional schema keys with generator parameters as
   data; canonical hash and body table; and a reference to `docs/UNIVERSUM.md`.
7. **§6 cp-app** and **§5.4:** the universe scene `cpe universe run|shot|bench|probe`.
8. **§6 cp-save / cp-net** (`ARCHITEKTUR.md` §6 cp-save and cp-net): a save stores the universe identity
   (catalogue version and seed, system keys and canonical hashes) and the body table; joins compare
   the universe identity next to the content hash and per-body `GeneratorIdentity`; the universe
   itself is derived data.
9. **§7 budget** (`ARCHITEKTUR.md` §7): `sky_layer` (≤ 0.25 ms, ≤ 0.6 ms with the galaxy ray
   march) and `overlay_3d` (≤ 0.1 ms) inside the named 2.0 ms reserve; universe lighting (+0.2 ms)
   inside the lighting line; universe frame-thread work (≤ 0.5 ms) inside "rest 0.7".
10. **§8 scale ladder** (`ARCHITEKTUR.md` §8): another body = its octree while its edge spans
    ≥ 4 px, a flux-conserving hand-over from 4 to 2 px, a point below 2 px with the Lambertian-cube
    flux of its measured albedo; lit by its own record (sun, irradiance, eclipse visibility,
    planetshine, haze, the camera's atmosphere); the star = a spinning emissive cube (§6.4, L11) in the sky layer; other
    stars = energy-conserving splats after TAA within 50 pc, plus a Milky-Way panorama and a galaxy
    volume; the map = a logarithmic dolly zoom at the eye's FOV with frame rebases; a telescope = a
    Frustum view with its own focal length and an LOD focal cap, displayed full-screen.
11. **§9 E4 row** (`ARCHITEKTUR.md` §9, E4): replace by gates U1–U26.
12. **§1 principle 2 and §4.4:** generators, generator parameters, atmospheres, photometry and
    placement are data in system files; `GeneratorIdentity.macro_hash` covers the parameters.
13. **§11:** add decisions D1–D34 below.

**PHYSIK.md**
- **P1** Rails row (`PHYSIK.md`, Stages, Rails): entry "radius ≥ r_K and no `BelowKepler` event before the arc
  leaves the SOI (atmosphere implied: validation keeps every atmosphere top inside r_K)"; exits "SOI
  exit, entry into a child's SOI, or r < r_K"; radius events analytic, child entries by conservative
  advancement.
- **P2** `PHYSIK.md`, Stages, Rails: "with a fixed number of Newton iterations" → "a pure function of (conic,
  tick) with a bounded number of evaluations: `solve_kepler` (≤ 3) for closed orbits with e ≤ 0.95,
  exactly 12 Laguerre–Conway steps otherwise".
- **P3** SOI (`PHYSIK.md`, Stages, SOI): membership by `SoiTable::scene_of` with `SOI_MARGIN` 0.005 (enter at
  0.995·R, leave at 1.005·R) at tick boundaries; the root star's scene is `FrameId::System`.
- **P4** Interface (`PHYSIK.md`, Interface, WorldView): `UniverseView` as UNIVERSUM §4.3, implemented by
  `TickUniverse`, built once per tick.
- **P5** Forces (`PHYSIK.md`, Forces, Aero): air density from `UniverseView::air_density`, a C¹ function of the
  level altitude, exactly 0 at the top.
- **P6** A conic's μ is its centre's μ alone; body orbits keep μ_parent + μ_body.
- **P7** PoseBoard (`PHYSIK.md`, Interface, PoseBoard): rails bodies are published as (stage, conic) and evaluated on
  demand, so B5 (`PHYSIK.md`, budget B5) does not pay for every rails pose every tick.
- **P8** Save section (`PHYSIK.md`, Determinism, saves, co-op): `FrameId`s and scenes are written through the body table.

**STREAMING.md** (notes and optional requests to WP-D; E4 needs no E3 change)
- **S1** "E4 adds other grids' oriented boxes to the same test" (`STREAMING.md:1105`) → "E4 needs no
  cross-grid occlusion: far bodies are root-only (UNIVERSUM §5.6)".
- **S2** Every grid appears in every `StreamFrame` in `GridId` order (`STREAMING.md` §3.3).
- **S3** Optional H-D1 (Frustum-view core occlusion under L5) and H-D2 (per-grid odometer).
- **S4** `daylight` is at `cp-app/src/scene/sky.rs:143`. The telescope requirement in D9 is
  repo `docs/SPIELPLAN.md:314-321`. E3's `PIPELINE_COUNT` is 16
  (`cp-render/src/voxel/pipelines.rs:59`), and `GpuFrame` is 496 B
  (`cp-render/src/voxel/layout.rs:908`, including the final cube-body vector).

**Content:** C1 (§10.2) is accepted and deferred to WP-U0 until WP-U2's schema lands (L4).

---

## 13. Decision log
| # | Decision | Reason | Rejected |
|---|---|---|---|
| D1 | Base design "bild" (judge totals bild 90, nahtlos 89, zukunft 85); grafts: analytic eclipses (source shape amended by L11), mesh-measured albedo, generator parameters in system files, per-body ground maps, insolation and sky objects, identity and body table, telescope LOD cap, optics fields, hybrid conic with analytic crossings, lazy rails poses (zukunft); map opened at the eye pose, patched-conic transfer route, observer route, hook fallbacks and time-box, validation tightening, rebase helpers (nahtlos) | the image-first base with the best probe suite, strengthened where the judges argued for the others | — |
| D2 | Sky content after TAA in a pre-exposed layer weighted by the TAA-resolved T; points depth-tested, front points at full weight | no jitter or history on points (no twinkle under variance clipping and anti-flicker, `taa.wgsl::fs_taa`); antialiased occlusion; f16-safe; transits stay visible | splats before TAA; a hashed star field (`src/client/render/shaders/sky.wgsl:194-209`); T on every point (hides transits) |
| D3 | Pixel-integrated Gaussian σ 0.6 px, 5 × 5, renormalised | exact energy at every sub-pixel position | single-pixel points |
| D4 | Light slot in material B with translucency (L10) plus an 8 KiB universe uniform | slot 0 preserves all E3 bytes, including the independent albedo-alpha fade code | one sun for every pixel (Thalassa's phase off by 43–168°, D); a renderer per body |
| D5 | Own-body horizon from the gravity up (continuous) with E2's sun curve, plus the prototype's slab self-shadow | no seam along the diagonal ownership planes; the camera's face equals E2 | the owner-face terminator (hard switch at edges) |
| D6 | Eclipses by analytic polygon–polygon visibility with overlap counted once (L11), one algorithm in f64 and f32 | no penumbra noise; square shadows; deterministic for the simulation | 16 or 64 disc samples; sphere formulas |
| D7 | Atmosphere density as a function of the level altitude; every top inside r_K; validation reach √3(R + top) | hydrostatic direction, C¹, constant on equipotentials (Heimat’s geometric edge and corner ≈ 96–98 % of ρ0, per-body profile in L12); rails need no atmosphere check; Relikt's air exceeds the old reach | a max-norm shell (corners beyond r_K on three bodies); a sphere (not cube-shaped near the ground) |
| D8 | One altitude `a = ρ − R` everywhere | one function on CPU and GPU | geopotential height on the CPU with max-norm on the GPU (bild's inconsistency) |
| D9 | One photometric distance scale per system, default from the first planet | physical star luminosities; the in-system sun is one solar constant | the catalogue's 1 L☉ at 8,192 km (4.5e11 W/m²); `4πR²σT⁴` of the 70 km sun with an artistic star gain |
| D10 | Telescope and map as full-screen Frustum views, one rendered camera per frame; PiP specified as CR-F9 | fits E3's API and the single-view renderer (`renderer.rs:210-212`) | two render calls per frame (cuts, jitter interleave, double uploads) |
| D11 | F = displayed subject (eye: N; telescope: target; map: focus), rebased on change | exact TAA for the subject without velocity; no cuts | F = SOI frame (smears the tracked target: ≈ 0.35 px per frame at 2°, ≈ 1.4 at 0.5°, D); anchor spheres around SOIs |
| D12 | The map opens at the eye pose with the eye's FOV and dollies at that FOV | no TAA cut and no full walk at opening (`taa.rs:125`; `STREAMING.md:1113-1114`) | a 50° map FOV; FOV zoom |
| D13 | Planetshine as an extra Lambert light | correct on mixed day and night faces | swapping the main light to the moon |
| D14 | Hybrid conic: `solve_kepler` for e ≤ 0.95, 12 Laguerre–Conway steps otherwise; analytic tick-exact crossings; cost gate | reuses the tested solver at a third of the cost; robust near e = 1 and radial; no 64-step bisection for radii | one universal path everywhere (≈ 3 × cost, A); 24 Newton steps; separate Barker branches |
| D15 | SOI margin 0.005 in physics; root → `FrameId::System` | no flapping along boundaries; events stay tick-exact against the shifted radii; tick-boundary membership and saved scene are specified in PHYSIK, Stages | memoryless membership; render anchors tied to SOIs |
| D16 | Speed law `f·(10 + a)` up to 2e7 m/s, Shift × 5 | continuous with E3 below 3 km; one LOD level per ≥ 0.69 s; the step stays below the TAA cut distance | E3's 3,000 m/s cap (≥ 12 min to Thalassa); Shift × 6 (every frame a cut above ≈ 500 m); `v = 1 s⁻¹·max(a, 1.7 m)` (1.7 m/s at eye height) |
| D17 | Generator parameters in the system file, opaque to cp-universe, hashed through the generator identity | one place per body; saves and joins pin them | `content/base/worlds/*.toml`; per-key code rules |
| D18 | No cross-grid occlusion; far bodies root-only | nothing to save at home-system distances | a cp-stream occluder API in E4 |
| D19 | Point flux from per-face albedo measured on root meshes | point and geometry share their colour and flux | a fixed albedo |
| D20 | Far-grid eye quantisation in cp-app | keeps far rotating lattices out of the odometer; invisible to LOD decisions | waiting for H-D2 |
| D21 | Non-displayed Primary at bias 1.5 | budget for the displayed view, quick return from the memory cache | equal priorities |
| D22 | Galactic orientation as data; home 60.2° through C1 | the Milky Way crosses the planets' band as in the real sky; cheap before saves of galaxy positions | axes parallel to the galaxy's forever; a hard-coded constant |
| D23 | `cpe universe` sub-command | two dispatch lines instead of edits to exhaustive scene matches | `SceneName::Universe` |
| D24 | One hook batch in E3 files after E3 lands, by their owners, time-boxed, each hook with a fallback and a test | ownership rule (`ARCHITEKTUR.md` §10 rule 1); E3 images safe | E4 packages editing E3 files |
| D25 | Optional schema keys in side tables; `BodyDef`/`CubeDef` unchanged; `home.toml` only through C1 | struct literals and WP-G's code keep compiling; `home.toml` is WP-G's (`STREAMING.md:1592`) | new required keys; `#[non_exhaustive]` plus new fields; E4 owning `home.toml` |
| D26 | No cp-core change; `RefFrame`, `SimTime` and frame helpers live in cp-universe | P1 owns det.rs; E3 kept cp-core unchanged (`STREAMING.md:1765`) | new `FrameId` variants; cp-core frame helpers |
| D27 | Deterministic insolation, sun events and sky objects in cp-universe | servers decide sunlight and telescope discoveries without a renderer; route searches reuse them | renderer-side visibility |
| D28 | `canonical_hash` and `BodyTable` now | `FrameId` serialises a session-local id (`cp-core/src/ids.rs:168-180`); one small module | raw `BodyId`s in saves |
| D29 | One loaded system in E4; the body-id base rule as a data contract | no speculative multi-system code (`ARCHITEKTUR.md` §10 rule 9) while warp keeps disjoint ids | a multi-system `Universe` now |
| D30 | Catalogue v1 unchanged; v2 a deferred option | the digest stays pinned; the beauty review decides on density | luminosity strata in E4 |
| D31 | Pre-exposure with history rescale and a 60,000 clamp | moonlit nights out of f16 subnormals; no overflow after a sudden day | pre-exposure without rescale (ghosting, overflow); no pre-exposure (banding) |
| D32 | Telescope LOD focal cap per instrument | bounds demand; telescope quality becomes a game stat | uncapped focal lengths only |
| D33 | The patched-conic transfer as an end-to-end gate | exercises `Conic`, `SoiTable`, hand-over and rebases together | free flight only |
| D34 | Lazy rails poses accepted as a P4 design input (L3) | 2,000 rails poses per tick would take B5's whole budget | evaluating every rails body every tick |

**Corrections recorded during synthesis** (errors in the input designs, fixed above): the map FOV
must equal the eye's (a 50° map would cut, `taa.rs:125`); telescope foreground smear is ≈ 8 px per
frame at 1 km in 2° (Heimat's surface moves ≈ 16 m/s in Kiesel's locked frame), not 100 px;
L2 and PHYSIK, Stages specify hysteretic SOI membership; the prototype's star day factor applies to
scattered light that goes dark at night and would stay ≈ 0.40 under E2's night colours
(`cp-app/src/scene/sky.rs:152-168, 196`), so E4 relies on a night model and contrast instead; free
flight Heimat → Kiesel takes ≈ 17 s, not 13 s; `system.rs:201-205` is the system's display name,
body names are `BodyDef::display_name` (`body.rs:261`); Kiesel at 109 km spans 2.9°, not 2.6°; a 2°
telescope on Kiesel refines ≈ 430–520 chunks on four faces, not ≈ 55 on the near side; the
legacy E2/E3 lighting-pass sun edge is a ≈ 14.5 px soft ramp in a 2° view, not 11 px steps; lava is in
`content/base/blocks/fluids.toml:14`, not `terrain.toml`; `PIPELINE_COUNT` is 16; the old
validation reach `√3R + h` does not bound the level-shaped air; inner planets reach closest approach
at new phase, so full-phase magnitudes at closest approach are unreachable; `CubeHillsConfig`
already has `#[serde(default, deny_unknown_fields)]`; E3 writes zero to `GpuObject.flags` and E4 allocates it in §6.7; `taa.wgsl` is free for E4 (`STREAMING.md:1574-1576`); a frame-wide solar
eclipse factor would darken the whole landscape although Kiesel's umbra is local to its projected footprint; E3's
A16 and U23 use L8's shared shot criterion.

---

## 14. Lead decisions (L1–L9 on 2026-11-28, L10–L12 on 2026-11-30, L13 on 2026-12-01; later entries dated where they state it; L29 is reserved for the pending proposal of the crack package)
The synthesis left eight questions open; §12 needed an order of application. Decided as follows.

| # | Question | Decision | Reason |
|---|---|---|---|
| L1 | Galactic tilt 60.2° for the home system (C1, D22) | Accepted. WP-U2 rewrites the convention comment at `cp-universe/src/lib.rs:26-28` from "axes parallel to the galaxy's" to "axes rotated by the system's placement". | The Milky Way should cross the planets' band, as in the real sky. No save stores galaxy positions yet, so the change costs nothing now. |
| L2 | SOI hysteresis in physics (P3, D15) | Accepted: `SOI_MARGIN` 0.005. The current scene is simulation state and is saved and replicated with it. | No flapping along SOI boundaries. Membership stays a pure function of (state, tick), so co-op and replays stay deterministic. |
| L3 | Lazy rails poses (P7, D34) | Accepted as a design input for P4. PHYSIK.md receives P7 at E4 day 0; P4 implements it. | 2,000 rails poses per tick would use up B5's whole budget. |
| L4 | Owner of the hook batch WP-U0 (§10.2) | One dedicated hook agent in the E4 build workflow. It owns every §10.2 file exclusively from E4 day 0 until the batch has landed and passed review; no other E4 package integrates before then. It also applies C1 once WP-U2's schema has landed. If H-F1 or H-F2 cannot land within the batch, the workflow stops and reports to the lead; nothing is faked. | E3's builders will have finished. One owner keeps the hooks in sequence and E3's images safe (U11). |
| L5 | H-D1 required or optional | Optional. It becomes required, built by the hook agent in a second short batch, if U24's 2° telescope pose forecasts more than 4,400 resident chunks or U20 breaks a cap. | The forecast of about 430–520 chunks fits without it. Build it only on evidence. |
| L6 | Beauty bar for E4 (U25) | Unchanged: every judge averages at least 8.0 and no criterion falls below 7.0. The loop runs at most 6 rounds and stops after two consecutive rounds that raise the lowest judge average by less than 0.15. If the bar is still missed, E4 is accepted with the gap recorded as open points, provided U1–U24 and U26 pass (as for E1/E2). The owner sees the images and may order more rounds. | Same rule as E3; E2 ended at 6.79 / 6.93 / 7.18. |
| L7 | Catalogue v2 (bright stars beyond 50 pc) | Not built up front. If any judge scores a night-sky criterion below 7, or U16 detects fewer than 300 stars, the beauty fixer may introduce catalogue v2 and re-pin its digest (`cp-universe/src/catalogue/tests.rs:60-70`). | No save pins the catalogue yet, so re-pinning is free during E4; after E8 it would need a migration. |
| L8 | Shot criterion of U23 (and E3's A16) | One rule for both: at most 0.05 % differing pixels and no channel off by more than 2/255. Byte identity is reported, not required. | E2 shots differ in a few LSB (repo `docs/STAND.md`); the rule matches U11. |
| L9 | Applying §12 | All proposals accepted (ARCHITEKTUR 1–13, PHYSIK P1–P8, STREAMING S1–S4, content C1). The day-0 agent applies the document changes after E3 is committed; C1 follows L4. | E3's integrator is editing ARCHITEKTUR.md while this contract is accepted. Applying the changes after E3 lands avoids conflicting edits. |
| L10 | Which G-buffer byte carries the light slot alongside E3 fades? | All eight bits of albedo A belong to E3: 0 empty, 255 full, `1 + level` child, `18 + level` parent (0–16). In material B, bits 7–4 are translucency class `c = 0, 9, 15` (other, grass, foliage), bits 3–0 are `c ^ slot`. Decode `b = u32(round(textureLoad(material_texture, pixel, 0).b * 255.0))`, `c = b >> 4u`, `slot = (b & 15u) ^ c`, translucency = `f32(c * 17u) / 255.0`. | Legacy translucency bytes `0x00`, `0x99`, `0xff` already have identical nibbles. Slot 0 reproduces them exactly. Every fade code coexists with every slot, so shadow and obscurance taps can keep E3's opposite-role test. No new target, sample or bandwidth. |
| L11 | What shape does the player see and what casts the penumbra? | Sonne is an emissive cube of half-edge `radius_m` in the root’s 43,200 s spin frame. CPU and GPU project its convex silhouette. Face radiance and the outline corona share the luminosity-based flux, with an equal-flux splat below 1.5 px. Lighting aims at the centre. Polygon coverage defines eclipses, and first/last horizon contact defines rise/set (§§3.7, 6.3–6.4). The amended interfaces are frozen for WP-U5. WP-U7 delivers them after WP-U4 and WP-U0 part B. | The owner chose a cube sun on 2026-11-30. Its shape should be recognisable from space, in the sky and in mirrors while a turning star supplies steady power. |
| L12 | Which density must U3 find at geometric edges and corners, especially on Relikt? | Compare the local density ratio to §3.6’s profile at the rounded level of each sample, with absolute error < 1e-13. Relikt’s default H gives 94.53 % at the edge midpoint and 91.59 % at the corner. C1 gives 96.76 % and 94.98 % at the same points. | The geometric samples lie above the zero-altitude equipotential. The density there follows the body’s scale height. |
| L13 | How much detail should an undisplayed observer add to the player’s cut? | While an Omni observer shares the cut, the Primary requests bias 1.5 as for a second displayed view. The Omni requests its usual all-direction LOD inside U23’s 312 m neighbourhood, measured from the nearer of its eye and look-ahead point to the closed node box. Split parents keep the usual 15 % merge margin. Elsewhere the displayed views and the Primary determine refinement. All grids keep root coverage and every drawn leaf counts against the same global caps. | With the unrestricted union Kiesel alone put 1,684 chunks into the Primary frustum. Heimat spans 326.5 px from Kiesel and remains geometry under §5.3. The union requested 3,093 leaves on Heimat, 739 inside the Primary frustum. Bounding only the Omni would still give 1,339 against 1,120. With both rules the forecast falls from 4,825 / 2,423 to 2,339 / 1,015 (desired / Primary). Heimat supplies 1,691 / 415, Kiesel 600 / 600 and the other roots 48 / 0. In the settled runtime all 332 resident leaves within 312 m on Kiesel reached level 0. |

L13 keeps the 4,400 / 1,120 split admission line and the 5,500 / 1,400 hard limits across grids (I12, `STREAMING.md` K1). This leaves room for motion and overlapping fade families. The renderer separately reserves up to 65,536 layer draw items, six indirect commands per item per draw class and a 128 MiB quad pool. Split admission requires 1,024 free item slots and 10 % free pool space. Uploads are budgeted at 4 MiB per frame. The base caches have 443.5 MiB in total, the CPU mesh cache has 256 MiB and the disk cache has 1 GiB.

Two alternating pairs on the GTX 1080 measured the fixed observer pose at 1080p on Vulkan in release, with 240 samples per run after warm-up. P99 of the larger of CPU frame time and same-frame GPU pass time went from 7.35 to 6.23 ms and from 7.86 to 5.62 ms. The L13 maximum was 7.32 ms against budgets of 16.6 ms P99 and 20 ms maximum. One earlier L13 run during concurrent building and linking reached 27.05 ms P99 and 38.02 ms maximum. Timings are provisional.

The settled cut went from 2,950 chunks to 1,907, from 1,122 in frustum to 840, and from 4,817 item slots to 3,149. Primary lag fell from 5.34 % to zero. Pool use fell from 9.13 to 6.04 MiB, with zero sink refusals. The voxel renderer reported 361.16 MiB of allocated resources in both configurations.

**L14 (accepted by the lead on 2026-12-01).** May the voxel lighting vertex and eclipse
compute stages read the 8 KiB table at group 0 binding 5? Allow both stages to read the
existing layout. Each active lighting draw prepares the slot-0 daylight curves at its
three fullscreen vertices. One compute invocation classifies each of the 32,400 receiver
tiles in a 1080p eclipse frame. All stages share one copy of the light records and the
same field offsets. In round 1, moving the constant terms to the vertex stage was part of
the change that reduced the Vulkan light delta from 0.531 to 0.125 ms P99.

On the GTX 1080, alternating old and new at 1080p for 100 measured frames after ten
warm-up frames, the tile dispatch took 0.077 / 0.088 ms (median / P99) on Vulkan and
0.079 / 0.089 ms on DX12/FXC. Including both lighting draws, eclipse frames added
0.278 ms P99 on Vulkan and 0.221 ms P99 on DX12 over the respective inactive replay.
Those runs started with low GPU contention. A separate run during simultaneous WP-U6
rendering measured eclipse deltas of 3.017 and 3.286 ms P99 respectively. The §6.8
budgets apply at acceptance.

**L15 (accepted by the lead).** **Question:** what does U11 compare against, and how does
it treat the E3 findings left open by K6 (A1, A9, A10, A14 and O5/O6)?

**Decision:** U11's E3 baseline is commit d4f65059 – E3 as accepted plus the accepted E3
fixes K7 (deterministic shots) and the hole-under-load fix, before hook batch A. The E3
showcase (cube 0–19) and the E2 showcase are rendered from that commit on the same machine,
backend and settle, and HEAD must match them within the existing U11 limits. Each E3 gate
A1–A19 must pass, or, for a gate that also fails on the baseline measured in the same
session, be no worse than the baseline.

**Reason:** `target/beauty-e3/round-6` predates K7 and the hole fix, so differences
against it do not show E4 regressions; machine load varies, so timing gates are compared
back to back.

**L16 (proposed).** Which light should determine exposure in space, on airless ground and through a telescope? Use the incident horizontal light on atmospheric ground and blend towards the light from resolved bodies in the field of view with altitude. Include the observed target when metering the eyepiece and the view from airless ground. Keep the existing adaptation times. Camera 06 was 34,186 m over airless Kiesel and clipped 123,465 pixels to white. Cameras 26 and 27 placed both the 10th and the 90th eyepiece luminance percentiles within one display code. The repair implements this proposal for visual review. Section 6.5 awaits the lead's decision.

**L17 (proposed).** How should unresolved terrain and self-shadow contribute to U13 and U15? Permit filtering the far-body surface over the pixel footprint using the visible face material averages. Blend its integrated radiance and fractional coverage into the point representation continuously, while preserving the near terrain, eclipses and depth occlusion by other bodies. Keep the numerical gates. On Kiesel the specified slab shrinks by 6.985 m with 10.065 m softness. A 128 m terrain cell can move the drawn face by 64 m. At 11.25° the actual directly lit fraction is 0.5302 against 0.8899 for the reference box. At 101.25° both are zero. During the 300-frame pass the largest measured flux errors are 87.43%, 77.94% and 96.50% for Kiesel, Thalassa and Glacia. The current G-buffer stores one terrain sample per pixel. Sections 6.2 and 6.5 specify the terrain cut shadow and 16 object-fade steps. A single level changes the nominal geometry weight by 6.25 percentage points before accounting for which few fragments survive. The near-field cut is covered by U9.
**L18 (proposed).** How should U21 attribute a nonzero display-code step when all ten previous steps are zero? Retain the current raw-image criterion and record a second pair of renders with the scene, environment or render-frame switch held fixed as applicable. Permit the lead to accept a switch if the switched and unswitched histories produce byte-identical images before, during and after that event. On the original Thalassa route at 13.267 s, the colour step totalled one code across 2,073,600 pixels. The previous median was zero. Holding the scene fixed produced exactly the same three PNGs. The current gate still evaluates the raw image.

**L19 (proposed).** Which enclosed sky pixels should U17 and U18 classify as terrain cracks? Retain the enclosed-background mask and report its raw count. Also intersect suspect rays with the full-resolution voxel occupancy of every drawn body. Count a free ray as a genuine aperture and a missing occupied ray as a crack. On the original Kiesel flight nine of 33 enclosed pixels had free rays. The other 24 rays hit terrain, more than 18 km from the camera. The distinction would isolate false positives while keeping real silhouette and residency defects visible. The current gate uses the raw count.

**L20 (proposed).** How should U19 distinguish movement of stable detail during the specified dolly from a discontinuity in a map representation? Preserve the raw RGB change and report a second residual after reprojection with the observed camera motion and depth. Evaluate a discontinuity on pixels visible in both frames and report disocclusions separately. A single prescribed step changes distance by a factor of 1.02723. Applied to a stationary fronto-parallel plane textured with the L15 hills-0 image, this exact step changes 8.522% of all pixels by more than 48 codes even with fixed materials, exposure and representation. With the planet-map image as the texture it changes 2.075%. The raw gate still uses 1% in 99% of frames.

**L21 (proposed).** Which objects should showcase 18 frame from the physical midpoint of the transfer? Allow a single rectilinear interplanetary view of the star field from the midpoint and identify the departure and destination on the system map. At 12.20 s the angle between Heimat and Thalassa is 179.14° and the angle between Sonne and Thalassa is 2.73°. The diagonal field of the 16:9 eye with a 60° vertical field is about 99.3°. A single such image cannot include both endpoints. The lead retains the choice of a different camera format for §8.5.

**L22 (proposed).** Which translation should trigger the telescope's 50 m TAA cut at a fixed surface tripod? Evaluate the translation of the optical centre in its observer frame for the cut decision. Continue reprojecting the actual previous view and target geometry in the target frame and retain the angle, lens-change and translation thresholds. During the 1° Thalassa track the stationary tripod travels 109.012–109.057 m per frame in Thalassa's rotating frame. All 1,199 consecutive same-lens steps exceed 50 m and the renderer reports 1,199 undeclared cuts. During the three Kiesel eyepieces the same test measures 0.278–0.291 m per frame. The current implementation keeps the specified cut in render space.

**L23 (proposed – the lead decides; added at the lead review on 2026-12-02).** Which renderer do the E2/E3 commands build, and what does U11 then certify? The repair splits the voxel renderer. `cpe shot`, `cpe bench` with its stream benches, `cpe run` and the inactive half of the U22 resources probe build `VoxelRenderer::new_legacy` through `stage::make_legacy_renderer`. Only the E4 entry builds `VoxelRenderer::new` with the hooks. The legacy renderer compiles its own shader library: `light.wgsl`'s group 0 binding 5 becomes a private variable and `ground_address` a stub. It has no sky or velocity transient, no universe or ground-set uniform, and no eclipse, `after_lighting`, `sky_layer` or `overlay_3d` pass. Its G-buffer has three targets, and TAA uses `fs_taa` instead of `fs_taa_frame`. Before the split a pure E3 command paid for the hooks: 23 instead of 16 pipelines and 24,891,664 more GPU bytes at 1080p. The RGBA16F sky texture (16,588,800 B) and the RG16F velocity texture (8,294,400 B) account for the 24,883,200 B of render targets; the other 8,464 B are object uniforms. After the split the E3 `flight` route reports 284,994,064 B and 16 pipelines, equal to `d4f65059`. The 31 U11 showcase PNGs (11 E2 at 1080p, 20 E3 at 720p) are byte-identical with `d4f65059` on Vulkan. U11's images and E3 gates therefore test `new_legacy`, not "every hook present and inactive" in the E4 renderer as §9 U11 and I14 say. Proposed: accept the split and cover the hook-carrying renderer at default by a per-backend test. `cp-render/tests/voxel_pipeline.rs` (`every_voxel_pipeline_is_created_and_draws_on_each_backend`) builds both renderers. On 2026-12-02, `new` (23 pipelines, universe inactive) and `new_legacy` (16 pipelines) drew byte-identical images on every available draw path, in Rgba8UnormSrgb and Bgra8Unorm, on Vulkan and on DX12 with FXC. The legacy shader library validates on the baseline and the full desktop target. After acceptance, amend U11's method text. Still open: a showcase-level comparison of E2/E3 cameras through both renderers, a U11 run on DX12 against DX12 references from `d4f65059`, and A9 (`voxel_streaming.rs`) and A18 (`voxel_bench.rs`), which still build `VoxelRenderer::new`.

**L24 (proposed – the lead decides; added at the lead review on 2026-12-02).** May H-F6 store the ground-map sets as a packed atlas instead of the frozen layout? §10.2 freezes sets that share the array dimensions, are padded or resampled on upload and carry a layer base. The repair stores every set unpadded at its native size in one Rgba8 array. First-fit-decreasing shelves pack the sets within groups of six face layers, and a new group starts at the device's `max_texture_dimension_2d`. Each set carries `[R, 1/(2R), texel, size]` and `[x, y, layer, set count]` (16 × 32 B); the shader reads the count from set 0 and clamps bilinear sampling to the texel centres of the set. A single set keeps the S × S × 6 texture and the frame-uniform path. For the eight home bodies the ground maps fall from 78,643,204 to 34,314,244 B, and U22's extra E4 allocations measure 93,341,200 B against 96,000,000 B. `hook_tests.rs` (`ground_map_sets_keep_each_faces_extent_and_border`) is unchanged and passes. Once accepted, this replaces "pad/resample" and "layer base" in §10.2.

**L25 (proposed – the lead decides; added at the lead review on 2026-12-02).** How does U16 treat nights lit by planets, and what does its pan measure? The repair had narrowed the `night` route and the −20° zenith sample to nights with every reflecting body below the horizon. The lead review restored §8.3's night ("the sun < −20° and Kiesel down") for both, so the zenith is sampled at the first −20° crossing with Kiesel down, planets or not. (1) Zenith. Measured at `539a7985` at the original night start (sun −44.64°), Glacia stood 29.7° from the zenith and contributed 3.277 × 10⁻⁵ lighting units before the cosine factor; Zephyr added 5.36 × 10⁻⁷. The zenith measured 5.925 × 10⁻⁷, about 60 times the 1e-8 limit. The sky terms in `light.rs` are unchanged since then. Two samples near −20° on that state gave 4.130 × 10⁻⁷ (5,882 s) and 4.192 × 10⁻⁷ (77,928 s). After the repair, the planet-free crossing (tick 4,675,636, sun −20.0005°) measured 1.947 × 10⁻⁹. The review explains this value from the model, without a separate measurement: at −20° the twilight weight is zero and with no body up the indirect term is zero. Only the night floor times the sky gain (6 × 10⁻⁹ × 0.244) and about 4.8 × 10⁻¹⁰ from the galaxy remain. Tick 4,675,636 lies in the same −20° crossing as the 77,928 s sample, which measured 4.192 × 10⁻⁷ on `539a7985` with the planets also below the horizon; the cause of this roughly 200-fold drop is not identified. Two ways out: (a) restrict the moonlit-sky sum in `light.rs` to Kiesel, as §6.5 specifies ("the moonlit sky `daylight(moon direction) × E_moon/E_sun`"), so planets light terrain but not the sky colour; or (b) exempt nights with a planet above the horizon from the 1e-8 limit and amend U16. The probe reports the planet-free sample as `planet_free_zenith_radiance` (not gated). (2) Pan. §9 measures "per-star 5 × 5 summed std/mean ≤ 2 %" in the shot. The repair gated isolated linear renders of each star group instead (real depth, transmission and extinction, without the display pipeline). The isolated signal scattered by 1.748 % at the near-zenith view, and by 5.524 % (1.401 % with transmission 1) at the original view. The shot scattered by 8.684 % at the near-zenith view, and by 2.745 % in WP-U6 at the original view (48 stars, catalogue v1). The gate again evaluates the shot (`pan_display_relative_std_max`) and reports the isolated value as a diagnostic. The lead decides whether U16's pan may use the isolated linear star signal, optionally with background subtraction. (3) View. §8.3 does not fix the pan direction. After the isolated pan failed at the original view, the repair moved the view to 15° from the zenith and pans about the camera's vertical axis at 0.3 px per frame. The original view panned about the local vertical, so its image centre moved less than 0.3 px per frame. The near-zenith view stays until the lead decides. With the restored night, planets can again stand above the horizon on this route, as showcase 3 asks ("planets on the ecliptic").

**L26 – the lead's decisions on L16–L25 and on U14's instant (2026-12-05).** Principle: no gate threshold changes. A measuring rule changes only where the old rule demonstrably measures something other than the gate's purpose, and the raw value stays reported next to the gated one.
- **L16 accepted** with the review's amendment: exposure meters the light of the view frustum (screen width and height); the telescope meters its eyepiece cone. Amend §6.5.
- **L17 accepted** as the implementation route for U13 and U15: far-body surfaces may be prefiltered over the pixel footprint and blended continuously into the point representation. The U13 and U15 thresholds stay.
- **L18 accepted:** U21 keeps the raw-image criterion. A switch counts as clean when a second history with the switch held fixed renders byte-identical images before, during and after the event; both histories are reported.
- **L19 accepted:** U17 and U18 keep reporting the raw enclosed-background count and gate on cracks, that is enclosed pixels whose ray hits occupied voxel data of a drawn body at full resolution. Enclosed pixels with a free ray are apertures and are reported separately. Thresholds unchanged.
- **L20 accepted:** U19 reports the raw RGB change and gates the residual after reprojection with the observed camera motion and depth, on pixels visible in both frames, with the same numbers (at most 1 % of pixels over 48 codes in 99 % of frames). Disocclusions are reported separately.
- **L21 accepted** for showcase 18.
- **L22 accepted:** the telescope's 50 m TAA cut tests the optical centre's translation in its observer frame; reprojection keeps using the actual previous view.
- **L23 accepted:** E2/E3 commands build `VoxelRenderer::new_legacy`, U11 certifies that renderer, and the per-backend test covers the hook-carrying renderer at default. Before E4 acceptance: the A9 and A18 suites build `new_legacy` too, and U11 also runs on DX12 against DX12 references rendered from `d4f65059`. Amend U11's method text and I14.
- **L24 accepted;** amend §10.2 ("pad/resample" and "layer base" give way to the packed atlas).
- **L25 decided:** (1) option (a). The moonlit sky uses Kiesel only, as §6.5 specifies; planets light terrain but not the sky colour. The roughly 200-fold drop at the −20° crossing must be explained in MESSLAUF.md before U16 counts. (2) The pan gate measures the shot, decoded to linear light; a local background subtraction around each star is allowed. The isolated linear signal stays a diagnostic. L33 (2) refines (2): resolved tracks are gated on the shot, faint or clipped tracks on the composite input, occluded tracks are reported until O-U16-T decides. (3) The pan uses §8.3's original night view, not the near-zenith one, and pans about the camera's vertical axis at 0.3 px per frame.
- **U14:** the umbra criterion is sampled while Kiesel's centre lies in the umbra.

**L27 – U19's depth (the lead, 2026-12-05).** L20's "observed depth" is each pixel's scene depth: the depth buffer where geometry wrote it; otherwise the known distance of the drawn element (map lines, markers and labels, the sun, catalogue stars). An atmosphere's limb glow takes the depth of the nearest body geometry within 24 px. Content of unknown depth counts at infinity. `acceptance.json` reports three U19 values: the raw RGB change, the residual with the depth buffer only, and the gated residual with scene depth. Only the last is gated, with L20's unchanged numbers. At the earlier instant (2,975 s) Kiesel's centre still received 0.973 % of the direct sunlight, so that sample measured the entry, not the umbra.

**L28 – the system file's tint once the roots exist (the lead, 2026-12-05).** D19 makes the measured per-face albedo (`BodyAlbedo`: the root meshes' material colour times their ground-map tint) the colour and flux of points and of the hand-over; the system file's `albedo` and `tint` serve only until the roots exist. §6.4's point flux is therefore `lambert_cube_flux(BodyAlbedo)` without a second `tint` factor, and before the roots exist `BodyAlbedo` is `albedo · tint` on every face. U15's reference flux and the far-body representation of L17 use the same `BodyAlbedo`, so resolved terrain, the prefiltered far body and the point share one flux (§6.6, I10). Reason: the bodies package measured Thalassa 1.53 to 1.65 times brighter than its reference flux between 32 and 10 px, because the point and the reference carried the system tint (luminance 0.47) a second time while the terrain light did not. Thresholds unchanged.

**L30 – U16 on planet-lit nights (the lead, 2026-12-05).** On §8.3's night, Glacia (29.7° from the zenith) and Zephyr light the ground, and the exposure meters their light: E_eff ≈ 2.89 × 10⁻⁵, P = 14,607. Without reflecting bodies above the horizon P is about 3.7 × 10⁶, 256 times higher (6 magnitudes). The 245 confirmed stars against 300, and the pan signal near the 8-code detection floor, therefore measure a bright planet-lit night, not the star rendering. Decisions:
- (1) E_eff counts every reflecting body above the horizon, planets included (§6.5 amended). An eye adapts to all the light it sees; metering only the moon would blow out ground lit by Glacia. L26 (1) keeps the sky colour to Kiesel; that is unchanged.
- (2) U16's star count and pan are measured at the darkest instant of the same §8.3 night: the tick between the −20° crossing and the next sunrise where E_eff from reflecting bodies is smallest, with Kiesel down. The probe searches it deterministically and reports it. It also reports the star count and pan at the night start next to the gated values. The zenith stays at the −20° crossing (L25, L26). The route, camera and pan rate stay.
- (3) The planetary point's pan gates the raw 5 × 5 shot sum, or a background taken outside its 16 px glare (for example from the point-off replay). The 9 × 9 ring value stays a diagnostic.

Thresholds unchanged. (2) and (3) are replaced by L33 (1), (2) and (4).

**L31 – `cpe universe tour` (the lead, 2026-12-05).** The planet tour extends §8.1's frozen command set with `cpe universe tour [--bodies key,…] [--out DIR]` (`UniverseArgs::Tour`). It changes no gate, measurement, route or showcase camera, and its images are not acceptance evidence. Its default folder `tour/` is ignored by git.

**L32 – the bodies package: D19, far-body representation, occlusion, layout, targets, budget, the I10 gate (the lead, 2026-12-06).** Two independent verifications of the bodies package (rounds 2 and 3) reproduced the builder's numbers from its code and logs; an adversarial check of this decision against the code corrected its first draft. Amended in §1.1, §2.1, §2.2 (I7–I10), §2.3, §5.3, §5.5, §6.1–§6.4, §6.6–§6.8, §7.2, §8.4, §9 (U12, U13, U15, U22), §10.1, §10.2 (H-F1, H-F2) and `ARCHITEKTUR.md` §5.3, §7 and §8; two further adversarial rounds checked the revision (the third corrected the scope of the rim clip in front of a farther body). Where a rule above or L28 says "once the roots exist", read "once all eight root chunks have contributed" (§5.5). Items the closing list names as open describe the next round; the rest describe round 3 (`ed204040`). Decisions:
- (1) **D19 counts the visible surface (§5.5).** Per body face and root-cell column only the outermost quad facing that face counts, with its own face material. Reason: "every root-level mesh" also counted buried outward faces. On Thalassa the sea floor under water raised the luminance of the three visible faces from 0.1512/0.1658/0.1635 (first-hit control; the G-buffer agrees within 0.4 %) to 0.2041/0.2124/0.2101, so its point, cube, reference flux and reflected light were about 32 % too bright (the visible surface is 0.76 of the old mean) and I10 failed with a deficit of 20.5–21.3 %. A CPU test holds D19 within 1 % of the first-hit control, with a fluid-over-floor column, a canopy-over-ground column and a re-prepared chunk. Round 3 still sums every regular outward quad of every root layer, classified and tinted at the quad centre and weighted by quad area, recomputes the means on every call and falls back per face; the visible-surface rule of §5.5, its CPU test, the cache and the switch after all eight roots (void roots included) are changes of the next round.
- (2) **Far-body representation (§6.6).** Terrain hands over to the analytic cube across 20 → 10 px of edge-on size after TAA, faded out near the sun's disc. Shading stays per terrain pixel with L17's footprint prefilter (`far.y`, complete at 137 px). From one to two root cells per pixel only the material albedo blends towards the D19 face colour (`far.w`). From two pixels per root cell to one the rim coverage is normalised to the projected reference hull, and it stays normalised down to 10 px; this clips all silhouette relief to the reference cube, whatever its height (A; Kiesel: rim 84 → 42 px, material 42 → 21 px; the lead checks Kiesel seen from Heimat at about 45 px, where the rim weight is 0.985 and `far.w` is 0). The clip applies against the sky only: in front of a farther drawn body's disc k keeps its relief outside its hull (§6.6), because `far_terrain` cannot restore the terrain behind it (round 3 opens a strip of sky there, up to 2.5 px for Kiesel in front of Heimat's disc). L26 applies: in the rim band U12 keeps gating the depth silhouette (relief included) and also reports the displayed coverage area; U13's Kiesel pose (42.9 px) lies in the band, so U13 also reports its lit fraction and face ratios with the rim weight forced to 0, next to the gated values. Slot 0 uses `far.y`, `far.w` and the rim weight at orbital distance (§6.2), so a body leaving slot 0 shows no step (round 3: reference-normalised steps of at most 0.62 % between 62 and 74 px, against raw steps of 11–53 % at 65.2 px before). The round-2 variant that replaced the whole shaded radiance by the face mean stays rejected.
- (3) **The cube and the point carry sunlight only.** Planetshine, emission and own haze reach the terrain but end across 20 → 10 px instead of 4 → 2 px (I8 amended; A until E5): below 10 px a body shows no planetshine and no emissive glow to the naked eye (Ignis's lava, at most 5.4 px from Heimat; the telescope resolves it). At the gated phases Thalassa is expected to lose about 5–7 % across the band from its haze, inside I10; near inferior conjunction (phase ≥ 116°), the only naked-eye crossing of the band from Heimat, its haze-lit crescent dims by more, which a reported 120° pass shows. A cube and a point that carry planetshine, haze and the visible surface's emission are an E5 item.
- (4) **Occlusion (§6.6).** A nearer body k transmits what lies behind it by `T_k = (1 − w_k)·t_k + w_k·(1 − A_k)`, `w_k = 1 − (1 − far.x)·(1 − rim.x)`, with `A_k` faded by the geometry weight in the 4 → 2 px band; `far_terrain` writes the camera-cloud transmission times `T_k` as alpha on every pixel it assigns to k, at every weight including `far.x` = 1, and multiplies the `T_j` of other bodies' overlapping hulls in, so the sky and farther faces both see the product of all nearer `T_k`. Reason: round 3 multiplies k's terrain and hull terms, so a farther cube leaks through k's opaque disc with `w(1 − w)` of its radiance, up to 25 %; at `far.x` = 1 it keeps the terrain's alpha, so relief outside the hull still hides stars; and its HDR alpha takes the minimum of overlapping hulls. A GPU test sets w through `far.x` and through `rim.x` separately, at 0.25, 0.5 and 0.75, at full and at half hull coverage over k's opaque terrain (expected `T_k` = 0 and w/2), once with both at 0.5 (expected 0.375 at half coverage), and two overlapping nearer hulls at half coverage each, both with `far.x` = 1 (so `T` = 0.5 each; expected 0.25 for a farther face and for a star behind them; k's own hull is never applied on top of its `T_k`).
- (5) **Point depth and visibility (§6.4).** `0.1/d`; in the mixed point/geometry band (0 < point weight < 1) of slots ≥ 1 the sky splat uses the back of the bounding sphere, `0.1/(d + √3·R)`, and the far-body pass adds `max(0, 1 − cloud alpha − T)` of the point's profile on the body's own receiver pixels. The point and the cube use the per-face stellar visibility `v_f`.
- (6) **Layout (§6.7).** `LightRecord.far` at byte 176 and `rim` at byte 192 (the rim weight moves out of `face_albedo[k][0].w`), `far_faces` at 4864 and `face_albedo` at 6400 of `UniverseData`; 16 reserved vectors remain and the block stays 8,192 B. `far_body.wgsl` is registered in cp-render's `BUILTIN_FILES`; 35 pipelines with E4.
- (7) **Targets and `ExtrasContext` (§6.1, §6.7).** One `Depth32Float` target serves the lighting mask before TAA and `far_terrain`'s receiver depth after TAA (8,294,400 B at 1080p, cleared for each use, never read across frames); the E4 overdraw debug view uses the velocity target after TAA. On `far_terrain` frames `ExtrasContext.depth` and `resolved` are that pass's outputs and composite reads its HDR target; `record_after_lighting` gets the unswapped views (round 3 passes the swapped ones before they are written). With a far body drawn, E4's extra GPU allocations measure 93,348,880 B against 96,000,000 B.
- (8) **Budget (§6.8).** `far_terrain` is a pass the contract did not foresee and gets its own line: ≤ 0.30 ms GPU P99 over the frames that draw it, on `night` and `eclipse`, charged to the 2.0 ms named reserve. Counting it inside `sky_layer`'s 0.25 ms is rejected: on the shared GPU `far_terrain` read P50/P99 0.285/0.753 ms on `night` and 0.151/0.336 ms on `eclipse` (minima 0.21 and 0.09 ms) while `sky_layer` read P99 0.428 ms against its 0.25 ms. The 0.30 ms line is a target that round 3 does not meet. It is provisional until measured on an idle machine after the neighbourhood search is limited to the projected hull region, widened by the body's projected relief bound and a TAA-ghost margin (so that terrain outside the hull is still removed whatever its height; round 3's region, the hull box ± 2 px, is narrower than Kiesel's 3.7 root cells of relief at s = n). That measurement confirms or lowers the line; it is never raised, and a pass above it is changed, not the line. In game the reserve then carries 0.25 + 0.30 + 0.10 ms. U22's time lines are judged on an idle machine. The resources pose must draw a far body and fail without its timestamp or allocator report; the evaluator gates `far_terrain_drawn` and the new line.
- (9) **I10 is gated in U15 for the whole chain.** U15's 8 → 1 px window no longer reaches the terrain, because the cube carries all light below 10 px. U15 therefore also gates the chain from 128 px to 1 px over 699 frames at 45° and 60° and in a pass with a lateral drift of 0.3 px per frame over all 699 frames (about 209 px, so the 20 → 10 px and 4 → 2 px bands are crossed off-centre; the read-back window follows the body and the reference uses each frame's actual phase; round 3 drifts from 26 px and stops at 48 px of offset), with U15's limits in every pass. A Thalassa pass at 120° is reported, not gated (3). The aperture is square, its half-width the projected bounding-sphere radius + 2 px (at least 18 px, covering the point profile and its glare), less the median of a 2 px ring outside it. In the chain the reference integrates each visible face's exact solid angle from the eye at every size, so it tends to `lambert_cube_flux` as the body recedes and has no switch (the far-field formula alone is off by about 2 points at 128 px, which measures the reference, not the rendering, L26); the far-field value is reported next to it. The prefilter band 546 → 137 px lies above the gated range (A). Ignis is not added: the cube does not carry its emission (3).
- (10) **L28 extends** to moonlight, planetshine, the shine source and the exposure field: all read the D19 faces once all eight root chunks have contributed; before that, `albedo · tint`. A body without a voxel world keeps `albedo · tint` for its reflected light (round 3 gives it zero; none exists in the home system).

Thresholds unchanged. Open after round 3: (1) whole (hence Thalassa's I10); the rim-band reports of (2) (U12's displayed coverage, U13 with the rim weight forced to 0) and the clip against the sky only; the occlusion fix of (4); the rim lane of (6); the unswapped views of (7); the hull-region search and the gate of (8); the chain probe of (9) (exact near-field reference, drift over all frames, the 120° pass) and the U15 gate; the fallback of (10); the paired lighting delta (+0.37/+0.91 ms night, +2.69/+1.88 ms eclipse route against +0.20/+0.35 ms; an A/B against the round-2 state isolates the slot-0 share); and `far_terrain`'s time on an idle machine.

**L33 – U16's dark instant, the pan's classes and U22's `sky_layer` timing (the lead, 2026-12-06).** Two reviews of the sky package (rounds 1 and 2), with an independent port of the ephemeris and CPU models of the display chain, reproduced the builder's numbers. Thresholds unchanged (L26). Amended in §3.8, §6.1, §6.4, §6.5, §6.8, §8.4, §9 (U16, U22), L26 (L25 (2)) and L30; an adversarial check of the draft corrected it. Findings:
- L30 (2) as written ("between the −20° crossing and the next sunrise") selected tick 375,301, 26.82 s before sunrise with the sun at −1.339°: dawn has the least reflector light, but its sky set P = 18.73 and none of 58 candidates was confirmed. §8.3's night is the sun below −20° with Kiesel down; dawn is not part of it.
- No tick of this night is free of planets. With the sun below −20° the least reflector light falls at tick 349,425, where Glacia's centre has just set and Thalassa, Ignis and Relikt give 3.71 × 10⁻⁶: P ≈ 61,300, 4.2 times the night start, not the 256 times L30 assumed.
- At the 8-code detection floor the shot's pan scatter measures the display chain that E2 and E3 share (AgX, the fixed dither, 8-bit sRGB; U11). CPU models that reproduce the builder's 2.445 % AgX control give an exactly flux-conserving splat about 12.6 % (median) and up to 23 % there, and under 1 % only from a mean 5 × 5 shot sum of about 0.7. At the night start the worst track scattered 12.354 % in the shot and 0.632 % in the composite's HDR input of the same frames.
- The largest isolated scatter (5.141 %) follows the per-pixel resolved transmission T at a cloud or terrain edge (0.490 % with T undone). Whether that is the stars' drift against the ground-fixed clouds (the clock runs during the pan, about 0.014 px per frame) or pixel-scale sampling of T is not yet measured.
- The committed night bench (`sky_layer` P99 0.985 ms) ran under load: unchanged passes slowed in the same run (composite P99 0.212 → 0.753 ms), the same release measured 0.103 ms in a repeat, and both clock-traced pairs, every frame in P0, had no frame over 0.25 ms in 3,601.

Decisions:
- (1) **Dark instant** (replaces L30 (2)). U16's star count and pan are measured at the darkest instant of the §8.3 night that contains the `night` route's start (tick 214,800, the night start). That night is the longest contiguous run of ticks around the route start on which the sun stands below −20° and Kiesel is below the horizon; if it holds no eligible tick, the probe fails and U16 is not measurable (red). A tick t is eligible when, at t and at each of the following 600 ticks (A), the sun stands below −20° (the zenith sample's test) and Kiesel is below the horizon. Among eligible ticks the first with the smallest horizontal illuminance from reflecting bodies is taken, computed on the CPU from the ephemeris and the system file's photometry (`sky_objects`), so the search stays a pure function of the tick. The probe fails if a measured frame lies outside [t, t + 600]. It reports the first and last eligible tick; the chosen tick with the sun's elevation and Kiesel's altitude; each reflecting body above the horizon with its contribution at the chosen tick and at the night start; the target P from that illuminance and the runtime's own E_eff and P there (after L32 (10) the runtime meters measured faces; a difference does not move the tick); the P of the first and last measured frame; the reflector illuminance every 600 ticks over the night; and the catalogue stars (V ≤ 6.5) in the unmasked frame, the candidates and the confirmed stars. The evaluator checks that the measured tick is eligible. A CPU test pins the evening and morning −20° crossings and the chosen tick; the test that pinned the dawn minimum must now show that a dawn tick with less reflector light is not chosen. The night start's count, still and pan stay measured and reported; L30 (2)'s result (tick 375,301) stays on record in MESSLAUF. The zenith stays at the −20° crossing; the noon shot, route, camera and pan rate stay. A planet-free night is not adopted. Expected: tick 349,425; at least 300 stars stays the gate there.
- (2) **Pan.** 0.3 px per frame, 64 frames, 5 × 5 sums and 2 % stay. Every sum is taken less 25 times the median of its square ring from 17 to 20 px, outside every 16 px glare; raw sums and the 9 × 9 ring values stay reported. Each confirmed star whose aperture stays on the sensor for all 64 frames falls in exactly one class, decided from its T, its codes and its mean signal, never from its scatter: (a) *occluded*, `(T_max − T_min)/T_max` > 1 % over its aperture pixels in the 64 frames: reported, not gated in E4 (see (5)); (b) *resolved*, not occluded, no channel at code 255 in any frame, and a mean over the 64 frames of the ring-subtracted 5 × 5 sum of Rec. 709 luminance, decoded to linear light, of at least 0.7: gated on the shot decoded to linear light (L26 (2)); (c) *faint or clipped*, every other track: gated on the composite input of the same frames (`hdr.rgb·exposure + sky`, linear, before AgX), read back from the measured frame. The gated value is the largest std/mean in (b) and (c). The pan is not measurable, and U16 red, if (b) holds fewer than 10 tracks or (b) and (c) together hold fewer than half of the complete tracks (A). Reported next to it: the largest shot scatter over all tracks, raw and with the 9 × 9 ring (the values gated until now); each class's size and largest scatter in the shot, in the composite input and isolated; each class's worst track with magnitude, position, mean shot sum, peak code, T range and clipped flag; for class (a) also the T-undone scatter and whether the aperture touches the depth mask. The 0.7 floor and the 1 % T tolerance each leave the measuring chain at most half of the 2 %; they and the two population minima are fixed here. Before any GPU run a CPU pre-report predicts, from the catalogue, the extinction and the runtime's exposure at the chosen tick (§6.5 with the measured faces of L32 (10); the search model's P reported next to it), without masks, the detections and the class (b) size; if it predicts fewer than 300 detections or fewer than 10 class (b) tracks, the lead decides before the GPU run. The probe also reports each class's size at the night start (ungated) before the dark instant's pan is evaluated, so cloud cover that would empty the gated classes shows early. After the GPU measurement none of these parameters changes.
- (3) **Still.** The star still check (1/255 over 32 frames) is gated at the night start and at the dark instant; the larger value counts.
- (4) **Points** (replaces L30 (3)). A planetary point with at least 8 codes of on/off contrast is gated at the night start and at the dark instant: still as in (3), pan as in (2) with the same ring and classes; the population minima of (2) count star tracks only; a clipped core falls in class (c). A still sample whose centre pixel is clipped is read at the brightest unclipped pixel of its aperture; the centre value stays reported. Points below 8 codes are reported. At least one point must be gated at the night start. Raw sums stay reported.
- (5) **Rendering.** No change is ordered. AgX and the fixed dither stay in the shared `composite()` (U11); the splat keeps σ = 0.6 px and the per-pixel T of §6.4. Not adopted in E4: a wider splat (σ 0.8 halves a floor star's displayed light); a display-space splat (it needs an E4 composite path and a 16.6 MB target against 2.65 MB of headroom, L32 (7)); an E4-only dither (still far above 2 % at the floor); a per-star cloud transmission (the sky pipelines would need the frame and cloud inputs that `far_body.wgsl` binds for the far-cube faces of the same pass, and its geometry mask contradicts §6.4's fractional edge weight). Pixel-integrated tone mapping of point sources is left to E5's post chain. O-U16-T: for the five worst class (a) tracks the builder reports the per-frame T at the star's tracked position and over the aperture, and repeats their pan once with the clock held; the probe also reports the largest T-undone scatter over all class (a) tracks whose aperture keeps T > 0 in all 64 frames. U16 is not judged before O-U16-T is recorded in MESSLAUF. If that T-undone value exceeds 2 %, the scatter arises inside the sky pass: a defect of the sky package, fixed there, and class (a) joins the gate on the composite input. Otherwise, if the clock-held repeat of the five worst tracks stays ≤ 2 % in the composite input, the scatter is the stars' drift against the ground-fixed clouds and class (a) stays reported (E7's world-anchored clouds must offer a transmission query per point source). Otherwise the lead decides before U16 is judged; the scatter does not pass to E7 by default.
- (6) **U22, `sky_layer`.** The 0.25 ms P99 stands. It is judged on `universe.gpu_ms.sky_layer.p99_all` of the paced Vulkan `night` bench of the integrated E4 tree, on an idle machine: no other build, test, bench or GPU client for the whole run. The run starts through `engine/docs/bench/e4/pair/gpu-run.ps1`. Its guard samples once per second from 30 s before the bench process starts until it exits (the generation samples and the lighting replay included). A run is void if and only if a sample shows a cargo, rustc, clippy-driver, link or cl process; another cpe, test or bench process of this project; or more than 3 % (A) summed GPU-engine utilisation of all processes other than the bench and `dwm.exe`. The script computes this verdict and writes it with the samples into the log before it publishes the report; nobody else voids a run, and these numbers are fixed here. A void run is repeated. The log and a GPU clock trace are committed next to the report, and the bench report records the wall-clock time of every route frame's submission so the trace maps to frames (§8.4). No frame is dropped from a valid run and no power state is excluded. The first three valid runs of the code state submitted for acceptance count, and each must be ≤ 0.25 ms; the largest is the reported value. Every started attempt of every code state, valid or void, is listed in MESSLAUF with its log; a code state whose triple failed stays listed with its three values, and a later code state gets a new triple only if its change is named in MESSLAUF with the measured effect it was made for, not as a repeat of the same code. If the rule voids three attempts in a row on a machine the lead considers idle, the lead fixes a new threshold before any further result is read. The composite pass's P50 and P99 from the same report are reported next to `sky_layer`, not gated. The committed `e4-night.json` (P99 0.985 ms) is a record, not acceptance evidence. Interleaved pairs and the clear, transmission and panorama controls stay development diagnostics. DX12 is measured by the same procedure and reported; a DX12 P99 above 0.25 ms on the idle machine is the open point O-U22-DX12. If the three idle Vulkan runs do not all pass, U22 stays red: the sky package may first skip writes where T = 0 (image-identical, because the target is cleared); beyond that the remedy is to fold the glow and the T read into an E4 composite entry, which the lead assigns because it touches `voxel/renderer.rs` (U11 stays byte-identical). A P99 restricted to one power state may be proposed only with a per-frame clock trace of an over-budget idle run, and needs a new decision. The same guard and validity rule apply to every U22 time line judged on an idle machine (L32 (8)).

Thresholds unchanged. Open: the search, classes, reports and evaluator of (1)–(4) (the sky package's round 3); O-U16-T; the guard of (6), the per-frame wall stamps in the paced bench, and the idle runs, including L32 (8)'s idle `far_terrain` measurement, which counts only under that guard: the guard so far exists only on the sky branch, so both lines are measured on the integrated tree after it has landed.
