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
  `VoxelRenderer::new_legacy`, whose voxel shaders are frozen at `d4f65059` and whose images U11
  certifies (L34); `VoxelRenderer::new`, which carries the hooks, must draw the same images at its
  default on every backend and draw path, covered by a per-backend test (L23) and, before E4
  acceptance, by the 31 U11 showcases rendered through it on Vulkan and on DX12 (L34 (4)).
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
| glare of bright points | Moffat β = 2.5, r₀ = 2 px, ≤ 8 % of the energy, energy conserved (A); stars and planet points keep the profile truncated at 16 px; for the sun's splat the profile is tapered by (1 − r²/256)² to zero at 16 px and renormalised (beauty round 1, 2026-12-07) |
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
- **Kiesel turns a corner towards Heimat (E6, 2026-12-20):** `locked_direction = [-1, 1, 1]` gives the body a fixed
  rotation before its locked spin (`GELAENDE.md` §6). Package 1 brings it. No number of this table changes; U12 to U16,
  image 32, the `kiesel` route and the poses on "the near face" are measured anew in the live system. The frozen
  system keeps today's orientation, and an absent key leaves all hashes as they are.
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
pub const GALAXY_BAKE_VERSION: u32 = 3; // catalogue v2 (L7, L33); colour, clumpy dust, volume (beauty round 1, §6.4)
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
| locked body | `locked_direction = [x, y, z]` (E6) | only with `tidally_locked`; three finite numbers, not all 0: this body direction looks at the parent instead of −X; absent: hashes unchanged |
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
  base source can share its disk mesh cache. The E4 render snapshot has a separate cache
  identity where it covers distant terrain (L29). With H-G1 WP-G's builder is reused.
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
- **Body albedo (decision D19, L32, L37).** The glue takes the regular quads of every layer of a
  root-level mesh, each with its own face f (its normal), and splits them into root cells, for the
  root builds at load (below) and in every `prepare` of a root chunk. A cell
  counts for f when `Face::from_dominant_axis` of the centre of its face towards f, in body-centred
  coordinates, gives f. Its column is f with the cell's two tangent lattice indices (whole-body
  integers, never chunk-local indices or truncated metres). Its candidate holds that centre's height
  along f and the linear average colour of the quad's own material (`GpuMaterial.average_color`, the
  face material the G-buffer draws) times the ground tint of the material's tint class at that
  centre (`albedo::ground_tint`: class 0 untinted, class 3 the class tint only). A root chunk built
  or prepared again replaces every candidate it gave before; per column the greatest height over all
  root chunks wins (on a tie the first root chunk in key order), so retries, edits and the order of
  the builds give the same result. `BodyAlbedo.faces[f]` is the
  unweighted mean over the columns of f that have a candidate; a face without any candidate after
  the switch keeps `albedo · tint`. The six means are cached and refreshed whenever a root chunk's
  candidates change (it is built or prepared again, or found void); frames only read them. Points, the far cube, the hand-over, moonlight,
  planetshine and the exposure field use them (L28), so point and geometry share the colour a
  distant observer sees; buried faces (sea floor under water, ground under canopies) do not count.
  Before the first frame `Worlds::load` builds the eight root meshes of every body from its snapshot
  as the streamer's single jobs do (classify, padded sample, mesher with the same tables), on the
  job system, and takes their candidates in key order. A root that classifies empty is void: it
  contributes no candidate and counts as contributed, as does a root whose mesh has no quad.
  `albedo · tint` from the system file serves on all six faces of a body only while one of its eight
  root chunks has neither been built nor found void, so every body uses its measured faces from the
  first frame, also one whose roots the streamer builds only when it needs them; the switch never
  reads the streamer's build state (L37). A root whose build fails at load is logged and gives
  nothing until the streamer prepares it. A later `prepare` of a root chunk replaces its candidates
  (the same ones while the world is unedited). Edits (E4 makes none) build every root chunk that an
  edit's receipt touches again in the same way: the rebuilt root replaces its candidates, and a root
  chunk that becomes void drops the candidates it gave. Probes and repeat shots measure after the
  switch, from their first frame.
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
   output with the hand-over and rim correction of far terrain (§6.6) into the HDR target, its alpha
   multiplied by the `T_j` of every overlapping hull other than that of the body it assigns the
   pixel to (§6.4, §6.6), then the far bodies' projected hulls, which write no colour (L37) and
   raise the receiver depth to the front of each body's bounding sphere where its hull covers the
   pixel (elsewhere the scene depth). Composite and the sky pass then read these outputs;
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
  horizon × `(0.3 + 0.7f)`, A) and the frame’s direct sun colour. As f → 0 the horizon's remaining 30 % turns to
  the low sun's orange (1.770, 0.841, 0.310), luminance-normalised, at its own luminance:
  `f·day + 0.3·(1 − f)·lum(day)·orange` (beauty round 1, 2026-12-07). Lit bodies take their own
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
  `I(ω) = (1 − ε)·E_cam·W(ω)/∫_S W dΩ`. Allocate ε = 3e-6 of the flux to a corona whose intensity
  outside S falls exponentially with shortest angular distance to the outline (e-folding width
  1.0·√Ω_S, where Ω_S is the full core solid angle), drawn to 5 widths beyond the outline
  (`CORONA_SHARE`, `CORONA_WIDTH`, `CORONA_REACH` of `cp_render::sky`; beauty round 1, 2026-12-07). U14's isolated
  sky around the covered sun stays below 1/255 at exposure 1; a corona ring visible at Kiesel's outline in totality
  is left to E5.
  Normalise over the full outline before viewport clipping, eclipses, extinction and exposure.
  Thus rotation redistributes the same luminosity-based flux. Occulting the core reveals the corona.
- **Sampling and mirrors.** Size is the square root of the projected hull area in output pixels,
  before viewport clipping. Below 1.5 px draw the §2.3 splat with the same integrated flux including
  the corona. Use the same telescope gain on both sides of this solar hand-over (unity). At and
  above 1.5 px draw the resolved cube; it keeps the splat's glare: core and corona give up
  `0.08·smoothstep(4, 32, peak)·(1 − smoothstep(1.5, 16, size))` of the flux, which the sun's splat draws as glare
  (beauty round 1). With E4 active, the lighting-pass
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

- **Galaxy bake v3 (beauty round 1, 2026-12-07).** Starlight in `DISC_COLOR` (0.966, 1.006, 1.037) and
  `BULGE_COLOR` (1.167, 0.981, 0.700) at the population's luminance; the disc's light gathered with an extra 1,000 pc
  scale height. Dust is clumpy: v2 dust × (0.1 + 3·ridged noise, 3 octaves from 260 pc), reddening (0.92, 1.0, 1.10).
  Version 2's light bounds the luminance in every direction. The volume spans ±(20, 5, 20) kpc, the bulge's
  exponential continued beyond ±2.5 kpc and tapered over its last 150 pc, tinted by the ray's closest approach
  (2/6 kpc).
- **Faint telescope population (beauty round 1, `cp_universe::FaintSky`, `FAINT_VERSION` 1).** Stars beyond 50 pc
  of V 6.5–14.5 in cells of 0.2° in galactic axes, following the density and the v3 dust per cell, seeded by the
  cell; generated on a worker for eyepieces up to 3.5° and shown exactly 4 frames after they are requested; drawn
  like catalogue stars. The catalogue is unchanged.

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
- **Perception in live frames (beauty round 1 of E4, 2026-12-07).** `LightInput.perception` switches the following
  on in live frames only; the photometer path (`light::calculate_controlled`, fixed exposure) keeps it off, so U13–U16
  measure the physical image.
  - *Brightness caps of resolved bodies.* Both caps take the luminance `L_f` of the body's brightest sunlit face as
    the eye sees it (Lambert on the §6.4 face albedos, through the camera's air, from the uneclipsed irradiance; a
    face turning into view counts with `smoothstep(0, 0.15, cos)`), and `w = smoothstep(4 px, 10 px, s)` of its
    edge-on size, and `σ = smoothstep(0.002 %, 0.01 %, s²/(W·H))`, its share of the frame (beauty round 2); points
    below 4 px keep their flux. (a) Wherever the field meter sets P, `P ≤ 0.45/(L_f·w·σ·in_view·v)`, with
    v = 1 − surface weight for the home body and on the ground with air, 1 − n·surface weight for the other bodies on
    airless ground, else 1. (b) Where P stays with the field (the ground at night and at dusk), every lit far body
    (slot ≥ 1) takes one factor `k = min(1, L_b(s)/(L_f·P·w))` on terrain, cube and point (I10), with L_b = 0.7 up to
    16 px of edge-on size and 2.7 from 32 px, geometric in between. (c) An eclipse that dims a far body's light by d
    (its Lambert faces, each face's 16-point visibility with §6.3's umbral glow floor) shows on a body under its cap
    as d^0.6: its factor is `min(1, k·d^−0.4)`. (d) On airless ground the field meter's share fades as the sun sets,
    `n = 1 − smoothstep(−2°, 0°, e)`: the ground's meter is `max(E_horizontal, (1 − n)·field)`, and every lit far body
    takes the further factor `min(1, 0.45/(L_f·P·w·σ·in_view))` on terrain, cube and point; outside the eyepiece.
  - *Dark-adapted diffuse night sky.* At night on the ground with air, with weight `1 − smoothstep(−20°, −18°, e)`
    times the surface weight: the Milky Way panorama and the galaxy volume take `g = max(1, P_diffuse/P)`
    with P_diffuse = 5e5; the three background colours rise to at least 1.5 times the night floor at P_dark = 1e6 as the
    sky pass shows it (past `sky_gain`), floor colour (0.686, 1.003, 1.901) as `(c⁴ + F⁴)^¼` per channel; below the panorama
    luminance 2e-8 lighting units (before any gain) the dark-adapted panorama falls by `(L/2e-8)²`, so the sky beside
    the band shows at 10–12 codes while the band, its dust lanes and the bulge keep their light
    (`SkyRenderer::set_diffuse_gain`, `set_diffuse_contrast(exponent, reference)`; exponent 0 leaves the bake as
    baked; the galaxy volume is unaffected; beauty round 2). Floor and contrast fade with the adaptation; U16's CPU
    pre-report models the contrast and its P is unchanged. The adaptation fades out as
    Kiesel's light in the zenith colour rises from 2 to 20 times the night floor. P, the ground's ambient light, the
    stars and the points keep their values. P_dark is 1e6, not 3.7e6, because at 3.7e6 the CPU pre-report gave U16's
    gated pan value as 2.07 %. The panorama has its own, lower P_diffuse since 2026-12-19: at 1e6 its dust lanes and
    the cloud edges in front of it scattered a V 6.46 star's clock-held pan by 5.91 % (O-U16-T, 17 December). The
    night floor stays at P_dark.
  - *Eclipses.* In live eye frames on the ground with air, an eclipse raises P at most 3.5 times over the target of
    the same view without it.
  - *Map fill.* The map's brightening is 3 % of the sunlight at the home body and also acts in the `far.y` mix.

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
    k's; j counts only while its geometry is drawn (`rim.y` = 1, §6.7; slot 0 counts with `far.x` = 0;
    a pure point and a body hidden behind the sun never count, although their `far.x` is 0, nor does
    a body that a probe's isolation hides). Outside k's hull k thus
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
    their light and k's are complementary in the same frame.
  - *What each carries.* The analytic cube and the point carry the Lambert sunlight of
    `lambert_cube_flux(BodyAlbedo)` (L28) with the per-face stellar visibility, camera air and
    clouds, and nothing else. The terrain's planetshine, emission and own haze therefore end across
    20 → 10 px (A until E5): below 10 px a body shows neither I8's planetshine nor its emissive
    glow to the naked eye (Ignis's lava, at most 5.4 px from Heimat; the telescope resolves it). At
    the gated phases (45° and 60°) Thalassa loses about 6 and 8 % across the band from its haze
    (round 4, L37), inside I10. The haze share grows with phase angle and is not gated beyond 60°: from Heimat,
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
`record_after_lighting` always gets the scene depth and this frame's TAA destination (L32 (7)); a view it samples is bound from the views that callback
receives, not from those `prepare` saw. Composite reads `far_terrain`'s target instead of the TAA
destination, and the TAA history keeps the unmodified resolve. Sample `resolved` only after TAA;
on `far_terrain` frames sample views bound in `prepare` only in `record_sky` and
`record_overlay_3d`. When
TAA accumulation is off, resolve the current HDR and T at unit
current weight. H-F1/H-F2 must supply current-frame T in resolved alpha even if H-F7's temporal
alpha filter is deferred. The sky pass samples depth and T. The overlay depth attachment is the
scene depth, read-only.
An absent `FrameExtras` skips preparation and all three record callbacks and extra passes and uses the live `fs_composite` (no sky term).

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
| 192 | `rim` (L32, L37, §6.6): x: rim weight (coverage normalised to the projected reference hull); slot 0 uses it at orbital distance, times `1 − w_s`; 0 while y is 0 and once `far.x` is 1. y: 1 while the body's geometry is drawn (point weight below 1, not hidden behind the sun, not hidden by a probe's isolation; slot 0 included, without `1 − w_s`), else 0; a body with y = 1 counts as a farther body j for the clip against the sky only (§6.6), with the weight `y·(1 − far.x)` (slot 0: y); read on the CPU by cp-render. z–w reserved |
| 208–255 | Reserved |

The CPU supplies uniform light-record colours before P. Apply P once to radiometric terms (§6.5).
`None` or an all-zero block disables universe lighting. A nonzero block must have active = 1,
valid counts and indices, and a record for each slot submitted by a drawn object.

**Object flags and G-buffer (L10).** In the 224-byte `GpuObject`, `flags` is a u32 at byte 204.
Bits 0–3 are the light slot, bit 4 is moving, bit 5 the covered sea of L29, bits 6–7 reserved, bits 8–12 store
`16 − object_fade_level` (0–16), bits 13–15 reserved, bits 16–19 the ground-map set, bits 20–27
the first plane above the negative faces that the far levels draw further in (cells of 256 m, 0 for
none) and bits 28–31 the coarsest such level (L29). All reserved bits are zero. Zero flags give slot 0, full coverage, default maps and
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
| `far_terrain` (post-TAA terrain↔cube hand-over, rim correction, hulls, receiver depth; L32) | ≤ 0.30 ms GPU P99 over the frames that draw it, on every route U22 reads (L37; a run without a frame that draws it is not measurable; a target: provisional until measured on an idle machine, never raised) |
| galaxy ray march in the map | ≤ 0.6 ms GPU P99 (replaces terrain cost) |
| lighting additions (slots, horizon, ambient scale) | ≤ +0.20 ms P99 over a universe-inactive replay; ≤ +0.35 ms in eclipse frames |
| `overlay_3d` | ≤ 0.10 ms |
| E4 frame-thread CPU besides `Streamer::update` (frames, ≤ 4 views × 8 GridViews, N/F, records, points, map lines) | ≤ 0.5 ms P99 |
| start-up E4 work (stars, bakes, 8 ground-map sets, the 64 D19 root meshes of §5.5, L37) | ≤ 3 s, off the frame thread, inside the Settle (A) |
| E4 GPU resources | ≤ 96 MB, measured 93,349,136 B with a far body drawn (L32, L37): the ground-map atlas of L24 (34.3 MB), glow 8 MiB, volume 16.8 MB, stars 1.25 MB, the eclipse table, and at 1080p the sky target 16.6 MB, the velocity target 8.3 MB and the shared `Depth32Float` mask/receiver target 8.3 MB; the E4 renderer has no `R16Float` overdraw target |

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
machine as L33 (6) and L36 (7), (8) and (10) define it: no other build, test or bench process and at
most 3 % (A) foreign GPU time in any sample for the whole run, shown by the guard log of
`engine/docs/bench/e4/pair/gpu-run.ps1` under the machine-wide GPU lock. From the second run sample
through the closing sample, the copy-engine time of `System` (the video memory manager) counts as
the bench's own (L36 (7)). Every time line, GPU and CPU, is read only from such runs.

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
  priority (focus > planets > moons) and coherent in time (beauty round 2): a label keeps the last frame's placement
  while it stays free; only after it has been blocked for 0.1 s, and at most once a second, it takes the first free
  placement (with 12 px to spare where there is one), cross-fading over 0.25 s; a blocked label that may not move yet
  recedes to 30 % opacity within 0.1 s. U19 and L27 stamp labels and leader lines as the frame drew them (both
  placements while a label cross-fades), at their anchor's depth (a reading, no rule change). A click on a star shows its id, distance, temperature and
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
    Tour { bodies: Option<Vec<String>>, out: PathBuf },
    TourHelp,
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
| `night` | S with the sun < −20° and Kiesel down (searched): pan at 0.3 px per frame at the image centre (about 0.6 px at the left and right edges) for 30 s, then 30 s at × 100 warp | 60 s |
| `eclipse` | 60 km above the sub-Kiesel point at the first solar eclipse after t = 0 (clock × 10), then on the ground in the umbra path looking at the sun, then at the ground | 40 s |
| `observer` | Primary standing at S; an Omni camera standing on Kiesel's −X face centre | 30 s |

### 8.4 Shots, bench, probes, acceptance (WP-U6)
- **Bench** (paced real time as `STREAMING.md:1374-1377`): E3's schema 2 through WP-H's public
  writer if public, otherwise E4's own copy, plus a `universe` object (`REPORT_SCHEMA` 3 in E4's own
  report; WP-H's `bench.rs:59` is untouched): the wall-clock time (unix ms) of every route frame's
  submission, so a GPU clock trace maps to frames (L33 (6)); GPU ms of `sky_layer` (with the
  composite pass of the same run reported beside it, L33), of `far_terrain` (P50 and P99
  over the frames that draw it, with their count, L32; also P95 and the maximum, and per frame its
  time, the slots it hands over, the screen area of each such slot's reach rectangle (its hull 2 px
  wider and its grid bounds widened by the jitter and the search radius), of the box around those
  rectangles and of the hulls' box, and whether a reach is the whole screen, L37), of `overlay_3d`, and the lighting
  delta against a universe-inactive replay; per grid resident max and mean, drawn by level, draw and
  quantised frames; per view kind, active frames, lag share p99 and max; F, N and scene changes,
  rebases, cuts (declared and undeclared); hand-over ticks with jump m and m/s; representation
  switches; stars drawn; universe CPU µs (ephemeris, views, lights, sky data; inside views also the report statistics
  (cut rebuilds, frustum and lag counts) on their own, and for every frame whose total exceeds
  0.5 ms its index and its bucket values, L37); start-up ms; a
  timeline every 0.5 s (t, F, N, altitude, speed, frame ms, resident). `--check` = Deterministic
  replay with `validate()` every frame and the background-hole check (`STREAMING.md:1389-1391`).
  Outputs: `engine/docs/bench/e4/e4-<route>.json`, `engine/docs/bench/e4/acceptance.json`. U22's
  time lines come only from guarded runs under `engine/docs/bench/e4/u22/`: each published report
  with its clock trace and its `<name>.guard/attempt-NN.jsonl` (rule version, commit, executable
  hash, lock time and bench creation time; the waiting samples (phase `wait`, outside the verdict),
  the 30 window samples (`pre`), the run samples (`run`) and the closing sample (`close`), each with
  every process's class (for `System` per engine type), engine split and percentage; the verdict),
  and the idle recordings `u22/idle-NN.jsonl` of L36 (8); process names are restricted as L36 (12)
  says. The unguarded `e4-<route>.json` are records (L33 (6), L36 (7)–(12)).
- **Probes** run in Deterministic mode, isolate a body by object fade (H-F3) and read silhouettes
  from the albedo debug view and depth through `request_depth_readback`/`take_depth`
  (`cp-render/src/voxel/renderer.rs:636-647`); photometry is measured from a camera in space at a
  fixed exposure; `probe handover` opens a fresh session (GPU context, renderer and scene) for every
  pass and fails without measured D19 faces (L37); `holes` reuses WP-H's probe functions if public, otherwise its own check.
  `probe shimmer` measures the `night` route's start and the darkest instant of its §8.3 night (L33).
  Per instant it lists every complete track with its class, its crowding (every drawn source less
  than 5 px away in x and in y in any pan frame) and nearest drawn source, the field factor's own
  scatter, and its undivided (L33) and flux-normalised (L36) values, and every planetary point with
  its crowding in its aimed pan; it reports the focal length and the 5 px reach it used (L36 (2)–(4),
  (6), (11)).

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
| 7 | lunar-eclipse | Heimat's night side, red-brown Kiesel; mid-totality (midpoint of the centre's umbra entry and exit, all 8 corners in the umbra), Kiesel ≥ 10° up, sun ≤ −20° (R1 of beauty round 1, 2026-12-07) |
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

**Owner set (the owner, 2026-12-07; `universe::showcase::owner`).** Shown to the judges of the two beauty rounds of
L38 (3) as amended; outside U11's identity set, which keeps shots 0–31 (`FIXED_SHOTS`). Every camera follows from the
ephemeris and the body data at a fixed game time.

| # | Name | View |
|---|---|---|
| 32 | kiesel-flyover-heimatrise | t = 72,075 s: a low pass 0.97 km over Kiesel's +Z face, 3 km from its limb (stable orbits start 6.5 km from the centre, from where the face sits in the frame like a table top); Heimat, 96 % lit, just clears the limb (0.5°); the face lit at 22° from behind the camera; 45° field |
| 33 | sun-cube | t = 0: the cube sun from 302 km, 60 % of the frame height; fixed exposure 1e-4 (a solar filter: the automatic exposure stops at 1 and clips the faces to white) |
| 34–41 | portrait-heimat, -kiesel, -cinder, -ignis, -thalassa, -glacia, -zephyr, -relikt | each body 45° off the sun direction at a corner of its cube (three faces, the most lit faces, no other body's disc in the frame), 60 % of the frame height; other bodies' discs excluded from 4 px. A portrait keeps its time while the view shows three lit faces there (Thalassa, Relikt: t = 0); otherwise the first time within two years with the sun ≥ 15° (else ≥ 10°) above three faces and a free view (Heimat 21,000 s, Glacia 112,200 s). Kiesel, Cinder, Ignis and Zephyr can never light three faces (the third gets at most 1.6°, 4.2°, 2.2°, 7.5° in two years) and keep two (R9 of beauty round 1, 2026-12-07) |
| 42–47 | ground-cinder, -ignis, -thalassa, -glacia, -zephyr, -relikt | provisional until the themes of E6, which judges its new land by the cameras of the 24 owner images (`GELAENDE.md` §7, G10); with the `e4` preset these six keep today's land from the frozen pack (E6, 2026-12-20): eye 1.7 m on a lookout of an equatorial face on the first morning with the sun 25° up; level view, the sun 60–120° to the side |
| 48 | heimat-edge-ridge | Heimat's signature (`docs/PLANETEN.md`), t = 78,560 s: on the ridge of the start face's nearest edge (+Z/+Y, 18.9 km from the start), looking along it; both faces fall away at right angles in low sun from behind (13°); Kiesel, 93 % lit, 15° above the ridge |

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

### 8.6 Lift test (L35; opt-in, not acceptance evidence, not E4 scope)

Pending revision (L35 (18)): the owner wants the deck in space; until the revision, §8.6.1–§8.6.6 describe the superseded deck at 960 m and no build round starts. Nothing in this section is an E4 gate, and the evaluator takes no gate from it; nothing in it binds E4 work. No table row in it, or anywhere outside §9, begins with `| U`, because the evaluator scans the whole file for gate rows (`cp-app/src/universe/measure/acceptance/evaluate.rs:713-728` [afb77f5b: 720-735; 296bafe7: 640-655]). (A) and (D) keep their meaning from the conventions: (A) is an assumption decided without measurement, which the first lift round that measures it confirms or corrects, and a failed assumption is reported, never silently changed; (D) is derived here from cited values (script-checked on 2026-12-06). Code citations are `crate/path:line` at commit `f39949d2`. The bodies package's round 4 (`afb77f5b`) and the sky package's round 3 (`296bafe7`) land before the build and move some of these lines; such a citation adds the line at that commit in brackets, as above, and the builder finds it in the merged tree by the named symbol. Positions are body metres of Heimat; on the lift axis, h is the height above the +Z face-centre reference surface (body z = 20,480 m) and r the distance from Heimat's centre. Ids: checks LK, LR, LG and LN, shots LS, build rounds LB0–LB8 (§8.6.8); L with a bare number is a lead decision of §14.

#### 8.6.1 Scene and data

**8.6.1.1 Placement.**

The lift axis is body x = y = 0 on +Z. The spin axis is +Y, so +Z is equatorial. On this axis ρ = z, the cube field points exactly along −Z, and the centrifugal term ω²z points along +Z (`cp-universe/src/gravity.rs:9-28, 425-456`). The plumb line is therefore the tether at every height (LK2). The polar face-centre axes (±Y) are plumb as well, but only the four equatorial ones have a synchronous radius. At S, which may lie up to 4,096 m off-centre (`cp-worldgen/src/cube/source.rs:377-390`), a straight tether would be 8.3° off vertical at 7.7 km.

**Placement verdict (part of LK1).** It reads the anchor's 25 × 25 m footprint plus 2 m:
- g_c, g_min and g_max come from the unclamped `CubeSource::surface_height`. `World::ground` clamps to sea level (`cp-app/src/universe/worlds.rs:33-42` [296bafe7: `ground_top` 33-41, which `ground` at 58-60 calls]), so the unclamped value is needed for a sea floor to count. g_top = max(g_max, sea level).
- Landmark boxes (`cp-worldgen/src/cube/landmarks.rs:67-87`: towers from 400 m along +u of S, fins along +v, the plaza 200 m along −u), tree trunks, tree crowns, and water. Trunks and crowns are the level-0 cells over the footprint whose block carries the `log` or `leaves` tag, read from Heimat's CPU snapshot (§8.6.5.1).

The verdict:
- **Pass** if no landmark, trunk or crown meets the footprint and g_top ≤ 160 m.
- Water is allowed. The base then reaches the floor, and the report names the water depth.
- Otherwise the same geometry moves, as data, to −Z, then +X, then −X.
- If all four faces fail, the face with the fewest obstructed cells is used, with crowns accepted and reported but never a landmark. If no face is left, LK1 is red and the lead decides.

All numbers below assume ground at sea level.

**8.6.1.2 Parts.**

Boxes are integer and half-open in each part's own lattice. h is the height above the reference surface; r is the distance from the centre.

| Part | Geometry | Material | Mass (D) |
|---|---|---|---|
| Anchor | Lattice offset by 0.5 m in u and v, so its faces lie on half-integer body planes. Base [−12.5, 12.5)² × h [g_min − 4, g_top + 12). Skirt [−12.5, 12.5)² × [g_min − 64, g_min − 4), visual only, hides gaps against coarse terrain. Step [−6.5, 6.5)² × [g_top + 12, g_top + 20). Socket [−2.5, 2.5)² × [g_top + 20, g_top + 24). Tether point A at (0, 0, g_top + 24). | dressed stone; socket dark basalt | 3.09e7 kg without the skirt (30 × the pull) |
| Deck | [−16, 16)² × h [958, 960) minus the shaft [−2, 2)². Parapet on the outer cell ring × [960, 961). Eight 2 × 2 × 2 m bollards at (±15, ±15), (±15, 0), (0, ±15) × [960, 962); they replace the parapet cells they cover. | dressed stone; bollards dark basalt | 5.913e6 kg; centre of mass at h 959.135 |
| Node | [−2, 2)² × h [1,005, 1,009) | dark basalt | 1.888e5 kg |
| Counterweight | [−32, 32)² × r [259,553, 259,617); centre r 259,585 (h 239,105) | dark basalt | 7.733e8 kg |

**Hand-over hulls (§8.6.3.2):**
- anchor: [−12.5, 12.5)² × [g_min − 4, g_top + 24);
- deck: [−16, 16)² × [958, 961), the slab plus parapet. The bollards drop out below 4 px; they carry about 6 % of the edge-on silhouette along a face normal and up to about 14 % at oblique azimuths, and LG4 reports it.
- node and counterweight: their own boxes.

**8.6.1.3 Ropes.**

The joint data hold the surface points. The drawn ends reach 0.3 m into their blocks.

| Rope | End a | End b | Loaded / rest length (D) | Ø |
|---|---|---|---|---|
| T0 lower tether | Heimat: A | node bottom centre, h 1,005 | 981.00 / 980.22 m | 0.64 m |
| T1 upper tether | node top centre, h 1,009 | counterweight bottom centre, r 259,553 | 238,064 / 236,175 m | 0.64 m |
| legs 1–4 (corner) | bollard tops (±15, ±15, h 962) | node (±1.5, ±1.5, h 1,005) | 47.048 / 46.849 m, 23.94° from vertical | 0.23 m |
| legs 5–8 (mid-edge) | (±15, 0, 962) and (0, ±15, 962) | (±1.5, 0, 1,005) and (0, ±1.5, 1,005) | 45.069 / 44.887 m, 17.43° | 0.23 m |

- The tether runs through the shaft and clears its walls by 1.68 m.
- It is interrupted only by the node block, which carries 72.8 MN (4.5 MPa over 16 m²).
- All eight leg lines meet at (0, 0, h 1,009.78) (D); LK1 asserts this.

**8.6.1.4 Look and own identity.**

| Rope | Ø | Build | Lay length, hand | Colour (sRGB) | Roughness |
|---|---|---|---|---|---|
| Trosse (T0, T1) | 0.64 m | six strands around a core | 4.0 m, right | #5A4632, tarred | 0.6 |
| Tau (legs) | 0.23 m | three strands | 0.80 m, right | #9C7C54, natural fibre | 0.9 |

- The surface shows helical strand relief, groove darkening and fibre striation.
- Detail is multiplied by smoothstep(3, 6, projected strand period in px), striation by the same ramp of its own period (below). Below that the rope uses its strand-averaged colour.
- The strand period is the lay length divided by the strand count: 0.667 m for the Trosse and 0.267 m for the Tau. The Trosse's fade band therefore lies at 104–208 m and the Tau's at 42–83 m (D).
- **Strand terms.** They are data of each look in `lift.toml` and in `ThinLook`, never shader constants. u is the position across the strands in strand periods, s the distance along a strand in metres. The core is not visible and has no terms.
  - `relief` (rad): the normal tilts about the strand's direction by relief·sin(2π·u);
  - `groove`: the albedo factor runs from 1 on a strand's crest to `groove` between strands, as ½(1 + groove) + ½(1 − groove)·cos(2π·u);
  - `striation_per_m` and `striation`: fibre lines along a strand, an albedo factor 1 + striation·cos(2π·striation_per_m·s).
  - Relief and groove fade by the strand period as above; striation fades the same way by its own period, 1/striation_per_m. A faded term takes its mean, so the strand-averaged colour is the look colour times ½(1 + groove), and the fade keeps the mean albedo.
  - Defaults (A): Trosse relief 0.35 rad, groove 0.55, 24 lines per m, striation 0.06; Tau relief 0.45 rad, groove 0.60, 60 lines per m, striation 0.10. They stand in `lift.toml`'s look rows, and lift.json reports the values in use.
- **Own identity.** The picture's idea, a slab hung from ropes rising diagonally from its edge, is used. No form, item, constant or model is copied from the picture, from Minecraft or from its mods:
  - the deck is stone with its own basalt bollards;
  - the ropes end in bollards and a collar node, not in cleats;
  - the strand looks use our own parameters.
  - The owner reviews the strand look in LB8; that review changes data only, never shader code.

**8.6.1.5 Materials.**

- Two lift-session copies are appended to the material table: `lift:dressed_stone` (from stone) and `lift:dark_basalt` (from basalt).
- Each has TERRAIN, GROUND_COVER and TOP_LAYER cleared (`cp-app/src/assets.rs:276-310`). Clearing TERRAIN is necessary and sufficient: the lighting pass gates land and relief sampling on `grass || terrain` (`cp-render/src/shader/wgsl/voxel/lighting.wgsl:1532, 1603-1655` [afb77f5b: 1595, 1669-1721]).
- The lift command builds its renderer from `gpu_materials()` plus the two copies, through `VoxelRenderer::new(gpu, config, materials, albedo)`, so `stage.rs` is unchanged.
- No existing material id moves, and `content/` is unchanged.

**8.6.1.6 Data (cp-app `universe/lift/data.rs`; moves to cp-physics in P2).**

```rust
pub enum RopeEnd { Body(String), Part(u8) }              // body key, e.g. "cubeplanet:heimat"; or index into parts
pub struct RopeAnchor { pub end: RopeEnd, pub local: DVec3 } // metres in that grid's lattice (body grid: body + grid_offset)
pub struct RopeJoint { pub a: RopeAnchor, pub b: RopeAnchor, pub min_length: f64, pub max_length: f64,
                       pub stiffness_n_per_m: f64, pub look: u8 }   // PHYSIK's distance joint; k = EA/L0
pub struct LiftPart { pub name: String, pub placement: DAffine3, pub boxes: Vec<(IAabb, u8)>, pub hull: IAabb }
pub struct LiftDef { pub faces: [Face; 4], pub parts: Vec<LiftPart>, pub ropes: Vec<RopeJoint>,
                     pub constants: RopeConstants, pub pull_n: f64 }
```

- **No session ids in the file.** `lift.toml` names ends by body key or part index, never by `BodyId` or `EntityId` (I18; §12 item 2; `cp-core/src/ids.rs:11-12`).
- **At load:**
  - the key resolves to `GridId::Body`, for this session only;
  - each part becomes a renderer object (`ObjectId`).
  - A part is not a streamer grid, so I12 is unaffected. It is not a construct either: `GridId::Construct` holds a save-wide `EntityId` (`cp-core/src/ids.rs:146-151, 186-192`; `PHYSIK.md`, Crate and ownership, Ids).
- **In P2,** cp-physics allocates the construct `EntityId`s and persists body references through the save's `BodyTable` (`PHYSIK.md`, Determinism, saves, co-op). The joint fields stay as they are.
- **Joint values:**
  - min length 0, max length = rest length;
  - stiffness EA/L0, with EA 1.448e10 N for the tethers and 1.870e9 N for the legs. This is the rope's material stiffness, separate from the solver's joint softness (60 Hz, ζ = 2, `PHYSIK.md`, Solver).
  - No damping is stored; P2 decides it. The force law that P2 needs for these values is proposed in §8.6.6.
- **`RopeConstants`:**
  - 940 kg/m³, 1.2 GPa breaking stress, 45 GPa modulus, referred to the unloaded section;
  - the counterweight band [250, 270] km (A);
  - minimum safety factors 3 for the tethers and 5 for the legs.
- The data live in `lift.toml`, read with `include_str!`.
- **`lift.toml`** (schema "lift-def-1") holds authored values only; values marked (D) are computed at load and never stored.
  - Top level: `schema`, `pull_n`, `faces` (fallback order) and `[constants]` (`density_kg_m3`, `breaking_pa`, `modulus_pa`, `band_m`, `factor_tether`, `factor_leg`).
  - `[[look]]`: `name`, `diameter_m`, `strands`, `core`, `lay_m`, `right_hand`, `srgb`, `roughness` and the strand terms of §8.6.1.4.
  - `[[part]]`: `name`, `datum` (`ground` for the anchor, `surface` for deck and node, `solved` for the counterweight), `offset_m` (the anchor's [0.5, 0.5]), `hull`, and `[[part.box]]` with integer `min` and `max` and `block` (`stone` or `basalt`). An anchor bound is a pair such as `["g_min", -4]` or `["g_top", 12]`. Later boxes replace earlier cells, so the bollards replace the parapet cells they cover.
  - Coordinates are face-relative (u, v, h) and are placed on the chosen face at load.
  - `[[rope]]`: `a` and `b`, each `{ body = "cubeplanet:heimat", local = [...] }` or `{ part = 1, local = [...] }`, and `look`. A body end uses the anchor's datum pairs, so A is `[0, 0, ["g_top", 24]]`; a part end is relative to its part's datum.
  - Masses use the base pack's block densities: `cubeplanet:stone` 2,700 kg/m³ and `cubeplanet:basalt` 2,950 kg/m³ (`engine/content/base/blocks/terrain.toml:30, 96`).
  - In `LiftPart.boxes` the `u8` is 0 for `lift:dressed_stone` and 1 for `lift:dark_basalt`; material ids are assigned at load.
  - Rest lengths, `max_length` and stiffness follow from the statics at load. `lift.json` stores the resolved `RopeJoint`s, and LK4's round trip applies to that form.
  - The diameter table takes the smallest whole-metre edge that gives an anchor pull of at least 10 MN with the counterweight's centre at r = 259,585 m, then re-solves r.

**8.6.1.7 Why this representation.**

**No voxels:**
- E4 has no edit path.
- Heimat's octree ends 10,923 m above +Z.
- A voxel rope is drawn 2.6–6 px wide at every distance.

**Renderer objects:**
- The path is the one `cp-app/src/universe/measure/tracking.rs:22-49` uses: not streamed, outside the caps, 4 of the 256 objects.
- Their own lattices plus Legacy up mode mean no ground map is sampled (`cp-render/src/shader/wgsl/voxel/gbuffer.wgsl:894-917`) and texel coordinates stay small.
- Each part is a rigid body with a static pose, which is what P2 needs.

#### 8.6.2 Statics

**8.6.2.1 What holds what (D; ground at sea level).**

**Mass convention.** Diameter and density refer to the unloaded rope, and rope mass is λ0·L0, so it is conserved. The loaded linear density is λ0/(1 + T/EA). Along the axis, T + T²/(2EA) − λ0·Φ_eff(z) is therefore constant, with Φ_eff taken exactly from the gravity profile.

| Element | Value |
|---|---|
| Anchor pull | 10.000 MN (counterweight centre re-solved to 259,585 m) |
| T0 at the node's foot | 12.90 MN |
| Deck weight (effective g 9.792 m/s²) | 57.90 MN |
| Corner / mid-edge leg tension | 7.92 / 7.59 MN (equal vertical shares, set by the rest lengths) |
| T1 above the node | 12.90 + 1.85 (node) + 57.90 + 0.14 (legs) = 72.79 MN |
| T1 at r_sync | 120.92 MN, 375.9 MPa, safety factor 3.19 |
| T1 at the counterweight | 118.66 MN; counterweight's outward acceleration 0.1534 m/s² |
| T1's own mass | 7.14e7 kg (λ0 302.4 kg/m) |

No part needs support from above.

**8.6.2.2 Gravity on the axis (D).**

| Height | g (m/s²) | Effective g (m/s²) |
|---|---|---|
| up to 1,024 m | 9.81 | 9.79 |
| 2 km | 9.54 | 9.52 |
| 4 km | 7.86 | 7.84 |
| 8 km | 5.07 | 5.05 |
| 50 km | 0.828 | 0.770 |
| 100 km | 0.284 | 0.184 |
| 150.3 km (r_sync) | 0.141 | 0 |
| 239.1 km (counterweight) | 0.061 | −0.153 |

**8.6.2.3 Heights, material, elasticity, diameters.**

**Heights.**
- r_sync = 170,762 m, 150,282 m above the face.
- The air top is 8 km; the voxel headroom of 10,923 m does not matter for objects.
- Kiesel's hull covers tether heights 94.4–104.7 km.
- N is lost at 563.2 km, well beyond the lift.

**Material.**
- Steel offers 178 kJ/kg against a 170.1 kJ/kg rise in effective potential from the ground to r_sync. The lift therefore needs fibre-class rope (the test constants of §8.6.1.6).
- Without a counterweight, a uniform tether would have to reach r = 696.3 km.

**Elasticity (D).**
- T1 stretches 1,889 m; T0 stretches 0.78 m; the legs stretch 0.18–0.20 m.
- The legs sag 4–5 mm and are drawn straight.

**Swing and twist (D).**
- The eight legs are concurrent at h 1,009.78 m. With a static node the deck's slow modes are two swings, at first order rotations about that apex, and a twist about the lift axis.
- Swing: 13.8 s (13.5 s as a point mass). The stiffness is m·g_eff·d (d = 50.64 m from the apex to the centre of mass, 2.93e9 N·m/rad) plus the legs' geometric term Σ T·ρ·n·sin²φ/L (ρ, n: distances of a leg's deck and node ends from the apex; φ: the angle between the leg and the tilt axis), 3.30e8 N·m/rad. That term adds 11.3 %, because the legs end 5.0–5.2 m short of the apex. A pivot at the apex would give 14.5 s.
- Twist: 30.8 s. Only the leg tensions restore it: Σ T·r_n·r_b/L = (V/H)·Σ r_n·r_b = 4.54e7 N·m/rad, with V 7.24 MN per leg, H 43 m and r_n, r_b the horizontal radii of a leg's node and bollard ends (Σ 270 m²), against I_z = 1.095e9 kg·m². By symmetry it does not depend on EA.
- The stiff modes are a 0.90 s bounce and two 0.63 s rocking modes.
- The node's lateral mode on the tethers is 134 s.
- LK3 computes the full small-oscillation spectrum numerically as the P2 input.
- The P2 proposal of §8.6.6 releases the deck from a 3° swing and a 20° twist. There it stays below PHYSIK's sleep speed (0.05 m/s) for at most about 9 and 18 ticks at each turning point, the periods differ from the small-oscillation values by +0.03 % and −0.22 %, and every leg stays taut (at least 0.168 m of stretch, at most 8.54 MN).

**Release (P4).** A part released beyond r = 215,147 m escapes, so the counterweight would escape. A part released at r_sync stays on a 155.2 m/s circular orbit.

**Diameter table (D).** The counterweight radius must stay in [250, 270] km (LK3), so a thicker tether needs a larger counterweight edge, chosen by the rule of §8.6.1.6:

| Tether Ø | 64 m counterweight alone would sit at | Edge needed (whole m) | Re-solved r | Safety factor at r_sync |
|---|---|---|---|---|
| 0.50 m | 242 km | 61 m | 256.1 km | 2.33: fails |
| 0.64 m | 259.6 km | 64 m | 259.6 km | 3.19 |
| 0.80 m | 286 km | 69 m | 257.7 km | 4.03 |
| 1.00 m | 327 km | 75 m | 258.6 km | 4.84 |
| 1.25 m | 385 km | 83 m | 258.6 km | 5.55 |
| 1.50 m | 439 km | 91 m | 258.8 km | 6.04 |
| 2.00 m | 522 km | 107 m | 258.3 km | 6.61 |

**8.6.2.4 Deliberately static.**

- Rigid co-rotation in the body frame; straight ropes.
- No wind, no climbers, no rope collisions. Kiesel passes through the tether: a joint has no collision shape and celestial bodies follow their ephemeris (P4).
- Deck bending is about 4–5 MPa (estimated), so the deck is described as a post-tensioned stone deck; this is reported, not modelled.
- PHYSIK applies Coriolis and centrifugal terms to bodies (`PHYSIK.md`, Time stepping, Fictitious forces) and to characters in the far regime; a character standing on a structure uses near-regime apparent gravity without them (`PHYSIK.md`, Characters and items, Apparent gravity), and below `float.enter` (0.5 m/s²) it floats (Floating, P4). On the tether that apparent gravity falls below 0.5 m/s² at h 70.2 km, or at 64.5 km with the rotating-frame terms; at r_sync it is 0.141 m/s² instead of 0, so a character floats there either way (D). Whether a standing character gets these terms belongs to P4.

#### 8.6.3 Drawing

**8.6.3.1 The thin drawer.**

**Where it runs.**
- `cp_render::thin::ThinRenderer` has its own `ShaderLibrary` over `BUILTIN_FILES` plus `thin/wgsl/{thin, air}.wgsl`, like the sky and map drawers (§6.7).
- It implements `FrameExtras::{prepare, record_sky, pipeline_count}` with 2 pipelines: lit and coverage. Facet mode is a uniform variant of the lit pipeline. `pipeline_count` has no default (`cp-render/src/extension.rs:39` [afb77f5b: 57]): the drawer returns 2, and `LiftExtras` returns 7 + 1 + 2.
- It binds its own 8 KiB copy of the frame's universe table at group 0 binding 5 (`cp-render/src/shader/wgsl/universe/light.wgsl:16` [afb77f5b: 22]).
- cp-app's `LiftExtras` forwards:
  - `prepare` to the sky, map and thin drawers;
  - `record_sky` to the sky drawer and then the thin drawer;
  - `record_overlay_3d` to the map, so the eyepiece mask stays on top.
- Lift frames call `render_with(Some(&mut LiftExtras))` instead of `render_sky_and_map` (`cp-app/src/universe/frame.rs:987-1000` [afb77f5b: 1014-1027]).
- `render_with` adds an `after_lighting` pass with a full-screen `limit_hdr`, plus a second `limit_hdr` in `sky_layer` (`cp-render/src/voxel/renderer.rs:1564-1574, 1603-1606` [afb77f5b: 1667-1689, 1748-1754]).
  - Both write 60,000 with MIN, and the HDR target never exceeds it. With the bodies package, `render_with` draws the far-cube faces without their own MIN quads (`far.record(pass, false)`, `cp-render/src/voxel/far_body.rs:784-800` at `afb77f5b`), so the `sky_layer` clamp takes their place. The image therefore equals `render_sky_and_map`'s; LR9 proves bit identity.
  - They do cost time: one full-screen control pass read P99 0.29–0.33 ms on the shared GPU (`engine/docs/bench/e4/MESSLAUF.md`, paragraph "60-Hz-Kontrolle der Vordergrundtransmission"). Sky round 3 reads that time as the run conditions, not as a floor for a full-screen pass, so the clamps' cost is measured, not inferred: they get their own line (§8.6.5.4 LG8, §8.6.7 item 7, L35 (12)).
- No change is made to `voxel/renderer.rs`, `pipelines.rs`, `graph_desc`, `extension.rs`, `sky/`, `map/` or any existing WGSL file, except as L35 (6) allows: the bounded render entry if the lead assigns it, and the coverage term of the dependency below with the binding it needs.

**Compositing.**
- Composite computes `AgX(hdr·x + sky.rgb)` (`cp-render/src/shader/wgsl/voxel/composite.wgsl:70-71, 114`). x is the exposure: 1 in E4 (`cp-app/src/universe/light.rs:299` [afb77f5b: 396]).
- The drawer writes rgb = c·(L·P − x·B), with B = `ctx.resolved.rgb` at the pixel and P the pre-exposure. Blend is One/OneMinusSrcAlpha on colour; alpha is not written.
- The result is (1 − c)·(hdr·x + sky) + c·L·P: an over of the scene and of everything drawn before. Because the formula uses x, it holds for any exposure.
- **Exactness limits:**
  - half-float rounding of the sky target, ≤ 2⁻¹¹·c·x·B: up to about 5 % of a rope 100 times darker than its background;
  - behind partial clouds, the c·T rule also removes c·T·a of the cloud's own light, an error of c·T·a·|sky − cloud|, at most 0.25·c·|sky − cloud| (A until E7).
- Pieces and boxes are sorted back to front on the CPU by mid-distance, so overlapping elements compose correctly.
- Signed sky values are allowed: hdr·x + sky stays between 0 and 60,000, and AgX clamps (`cp-render/src/shader/wgsl/common/agx.wgsl:82`).
- **Dependency.** Exactness requires composite's input to stay `hdr·x + sky`. L33 (6) is unchanged by the lift. If an E4 composite entry (L33 (6)) moves an additive sky term out of the sky target, ropes and boxes do not cover that term; the lift then adapts at its merge: the drawer gets a coverage term for it, applied in that composite entry with the binding it needs there (an exception to L35 (6)'s file list, made by the lead; U11 stays byte-identical), and LR6, LG1b and LN8 re-run. They also re-run whenever composite changes.
- **Exception.** After the L32 merge, the far-cube faces of bodies between 20 and 2 px are recorded after `record_sky` by the bodies package (round 4, `afb77f5b`: `cp-render/src/voxel/renderer.rs:1748-1750`), so they lie on top of ropes and boxes. LK6 checks that this never happens in a shot or ride frame. Otherwise those pixels are excluded from LG1 and LG5 and reported.

**Pieces (CPU, f64, every frame).**
- Rope anchors are transformed into F.
- Ropes are culled to the frustum first. Each remaining piece spans at most 1.25× in camera distance and at most 128 px. A rope has at most 128 visible pieces (LK9); the worst case before culling is about 95, beside T1 at r_sync.
- Pieces are clipped at the near plane in f64 and uploaded as camera-relative f32 endpoints.
- The strand phase is reduced modulo the lay length in f64.
- **Layout.** LB2 defines these plain types and LB3 fills them:
  - `ThinFrame { items: Vec<ThinItem>, looks: Vec<ThinLook>, light: ThinLight, mode: ThinMode, universe: [u8; 8192] }`, with `items` in back-to-front order and `ThinItem::{Cylinder(ThinCylinder), Box(ThinBox)}`;
  - `ThinCylinder { a: [f32; 3], b: [f32; 3], radius_m: f32, look: u32, phase: [f32; 2], slot: u32 }`: camera-relative render metres; the strand phase at a and b in lays, a's reduced to [0, 1) in f64 and b = a + piece length / lay;
  - `ThinBox { centre: [f32; 3], half: [f32; 3], rotation: [f32; 4], albedo: [f32; 3], weight: f32, depth_span_m: [f32; 2], slot: u32 }`: the part's mean albedo, the box weight w of c′ (§8.6.3.2) and its own depth span (Occlusion below);
  - `ThinLook`: one look row of `lift.toml` (§8.6.1.4, §8.6.1.6);
  - `ThinLight { lighting: Lighting, pre_exposure: f32, space: f32, sea_radius_m: f32, cloud_height_m: f32, cloud_opacity: f32 }`: the frame's `cp_render::voxel::Lighting` as cp-app passes it in `FrameInput` (x is `lighting.exposure`; the copied ambient, fog, fog-cap and thin-air terms read its up, sun, sky, ground, `sky_light`, `sky_gain`, `ambient` and fog fields), and the values cp-app passes to `VoxelRenderer::set_pre_exposure`, `set_space` and `set_cube_body` (`cp-app/src/universe/frame.rs:899-908` [afb77f5b: 926-935]; `sea_radius_m` is 0 without a cube body). The lighting pass reads these from its own frame uniform (`cp-render/src/voxel/renderer.rs:1753-1832` [afb77f5b: 1901-1980]); `ExtrasContext` and `UniverseData` carry none of them;
  - `ThinMode::{Lit, Coverage, Facet}`.
  - The drawer packs both kinds into one instance buffer, so each pipeline draws the whole back-to-front list in one instanced draw.

**Coverage.**
- c = E(δ + w/2) − E(δ − w/2). δ is the signed distance to the projected centreline; w is the projected width.
- E(t) is the integral over the pixel square of the σ-blurred half-plane {s < t}. With a ≥ b the absolute normal components:
  E(t) = [G2(t + (a+b)/2) − G2(t + (a−b)/2) − G2(t − (a−b)/2) + G2(t − (a+b)/2)] / (a·b).
  - G2 is the second antiderivative of Φ(s/σ): σ²·((u² + 1)Φ(u) + u·φ(u))/2 at u = s/σ.
  - At σ = 0, G2(s) = ½·max(s, 0)².
- σ = 0.6 px·(1 − smoothstep(1, 2, w)), unchanged.
- **Flux.** Summed over any pixel column (or row), coverage equals w/|cos θ| at every angle and sub-pixel offset: exact, ≤ 1e-12 in f64 (D). A Gaussian stand-in would ripple by up to 4.9 % at w = 2.5 px (D).
- **f32 form:**
  - wide ropes (w ≥ 1 px) evaluate each edge separately with arguments of a few px, clamping E to 0 or 1 beyond the filter's reach;
  - thin ropes take differences per breakpoint, with a midpoint expansion below w = 0.05 px;
  - lines with b < 0.01 (A) use the two-term box form.
  - Result: ≤ 1e-4 per pixel, and section sums within 4.2e-4 relative for widths 0.003–44.5 px (D). A 1e-4 threshold would give 3e-3.
- **Shape terms:**
  - Box faces use the exact polygon ∩ pixel area at σ = 0, as the far-body faces do.
  - At w ≥ 1.5 px a ray–cylinder intersection gives the normal and the strand coordinate.
  - Below 1.5 px the drawer uses the width-averaged Lambert cylinder (sin φ + (π − φ)·cos φ)/4, times |L⊥|. φ is the angle between the projections of L and V onto the plane normal to the rope axis.
- **Range:** 456 px wide (1.35 m from the eye, in the shaft) down to 0.0025 px.
- Projection uses the unjittered `ExtrasContext.render_to_clip` (`cp-render/src/extension.rs:7-21` [afb77f5b: 14-35]).

**Occlusion.**
- The drawer tests `ctx.depth` in the shader with nine taps.
- If the rope is in front of or behind all nine, visibility is 1 or 0.
- Where the taps mix and background lies behind the occluder, visibility is clamp(T / max₃ₓ₃T, 0, 1), from the resolved alpha.
- Where they mix with geometry, visibility is the fraction of taps the rope is in front of (A).
- A box in its hand-over band ignores depth samples within its own part's depth span, padded by 1 m, so its own dithered object does not hide it (LG4 tests this).
- The remaining edge crawl, at most 0.5 px, is reported as its own class.

**Clouds.**
- The camera's cloud layer is 1,600 m above the camera, for directions at least 0.002 above the horizontal (`cp-render/src/shader/wgsl/voxel/lighting.wgsl:727-801` [afb77f5b: 773-847]).
- It depends only on the camera's position and direction, and its opacity is 0 above 4 km (`cp-app/src/universe/light.rs:525-531` [afb77f5b: 722-728]).
- Rope and box points beyond the layer, over background pixels, get c·T.
- LK11 forbids a part drawn as geometry beyond the layer while the cloud opacity is above 0. Only telescope views could do that, which is why LS11 moved to 5 km; `lift run` applies the same rule in free flight (§8.6.4.2).

**Lighting.**
- The light terms are evaluated per piece end in the vertex stage and interpolated along the piece, as in L14:
  - `universe_clear_sun`: U9's ramp, extinction, the dusk gain and H_0;
  - `universe_extra`'s irradiance;
  - `universe_ambient`;
  - the hemisphere-ambient colours;
  - fog, the fog cap and thin air.
- The fragment stage evaluates coverage, the cylinder normal, Lambert plus normalised Blinn–Phong (`lighting.wgsl:1802-1814` [afb77f5b: 1868-1880]), strand relief and visibility.
- The eclipse factor is evaluated per pixel while slot 0's occluder list is non-empty.
- In a far slot the drawer calls `universe_set_foreground(0, 0)` and then `universe_far_pixel`. This is exact for every lift view in a far slot: those cameras (on Kiesel, in space) have no air and no clouds.
- Terms copied into `thin/wgsl/air.wgsl`:
  - Lambert and Blinn–Phong;
  - the hemisphere ambient of a non-ground pixel with openness 1, including the low-sun side band (`lighting.wgsl:1844-1895` [afb77f5b: 1910-1961]);
  - fog, the fog cap and thin air (`lighting.wgsl:1331-1363, 1920-1929` [afb77f5b: 1377-1409, 1986-1995]);
  - their helpers.
- LR8 and LG3 check parity. E5 moves the copied terms into a shared include.
- Ropes cast no shadows and get no screen-space shadow or obscurance in E4.

**Budget.** The drawer must stay ≤ 0.10 ms GPU P99, measured as a paired difference. Its time per covered megapixel is reported (LG8).

**8.6.3.2 Solid parts.**

**Objects.**
- Parts use `add_object`, `insert_chunk`, `set_up_mode` (Legacy), and the pose, slot, fade and moving setters (`cp-render/src/voxel/scene.rs:602-801`).
- Meshes are hand-built PackedQuads, merged per face and chunk, as `cp-app/src/universe/measure/tracking.rs:31-48` does.
- Every frame:
  - pose = Heimat's GridPose ∘ placement, in f64 (the formula of `cp-app/src/universe/frame.rs:832-839` [afb77f5b: 859-866]);
  - slot = Heimat's slot;
  - moving = (F ≠ Body(Heimat)).
- The unchanged lighting pass lights them: the cut, H_0, eclipses, ambient, screen-space shadows within 28 m, fog and TAA.

**Hand-over.**
- s is the minimum width of the convex hull of the 8 projected corners of the part's hand-over hull (§8.6.1.2), in f64.
- s ≥ 4 px: geometry only.
- 4 → 2 px: object fade level round(16·clamp((s − 2)/2, 0, 1)) and box weight w = 1 − level/16.
- Below 2 px: box only.
- The box composites with c′ = w·A/(1 − (1 − w)·A), where A is its exact per-face coverage. Each visible face is shaded with its own normal and the material's mean albedo.
- The pixel then shows A·L + (1 − A)·B, assuming the resolved dither equals its mean (A).
- **Interior switch.** Because c′ = 1 wherever A = 1, the box covers the part's interior from the first fade level on, and the band only blends the edges. Entering the band therefore switches the interior shading from the object to the box. The size of that step is bounded by LG3's parity (≤ 2 %).
- Plain weights would leave w(1 − w) of the background showing: 25 % at w = 0.5, as in L32 (4).

**Pixel sizes at 60°/1080 (f = 935.3 px, D):**

| Item | Value |
|---|---|
| Tether | 1 px at 599 m; 0.1 px at 5.99 km; 150 px from 4 m (the climb) |
| Legs | 1 px at 215 m |
| Deck face-on | 4 px at 7.48 km; 2 px at 15.0 km |
| Deck edge-on (3 m hull) | 4 px at 701 m; 2 px at 1.40 km |
| Node | 4 px at 935 m |
| Anchor (25 m) | 4 px at 5.85 km |
| Counterweight | 4 px at 15.0 km; 2 px at 29.9 km |

**8.6.3.3 Sun at altitude.**

- Every lift pixel keeps the −1° cut (`cp-render/src/shader/wgsl/universe/light.wgsl:124, 131` [afb77f5b: 145, 152]). On the axis, up = +Z at every height, so ground, deck, tether and counterweight darken together.
- **Physically:**
  - The deck keeps the sun until atan((960 + 52)·cos α/(R − 52)) below its horizontal: 2.84° for the sun's azimuth α = 0 from the nearer edge normal, 2.60° at α = 23.5°. Without the 52 m shrink the figure is 2.68° (D). That is about 57 s after the sun's centre crosses the anchor's horizontal, at 0.05° per second. The ground at the axis loses the sun 54 s before the deck, with or without the shrink (D).
  - The tether stays lit above h = (R − 52)·tan e/cos α − 52, for α < 45°.
- **Test times** keep the sun at least 3° above the anchor's horizontal. There, smoothstep(−1°, 3°, e) = 1 and H_0 = 1 along the whole axis.
- E4's factor smoothstep(−1°, 3°, e)·(1 + 1.5·dusk) is the same at every height. Its dusk gain (2.18–2.29 at E_gold) is an E4 grade, not physics; LK7 reports it.
- The sky-layer sun has no cut (`cp-render/src/sky/wgsl/background.wgsl:118-141`), so dusk images are E5 previews.
- U9, `lighting.wgsl` and every existing image are unchanged.

**8.6.3.4 Shadow of the deck (optional LB6).**

- In lift sessions the deck's lower metre, [−15.95, 15.95]² × h [958.05, 958.95] with glow 0, becomes a slot-0 occluder. At most 2 occluders are allowed per receiving slot (`cp-app/src/universe/light.rs:430-434` [afb77f5b: 524-528]; `cp-render/src/voxel/renderer.rs:985-991` [afb77f5b: 1009-1015]); occluder records take per-axis half extents (`cp-render/src/bodies.rs:57-62` [afb77f5b: 67-72]; `cp-render/src/shader/wgsl/universe/eclipse.wgsl:159-178`).
- **Wiring.** The occluder enters through a new `light::calculate_with_occluders(world, input, controls, occluders)`. On the merged tree `calculate` (`cp-app/src/universe/light.rs:155` [afb77f5b: 204-206]) already delegates to `calculate_controlled` ([afb77f5b: 230]); `calculate_controlled` then calls the new function with no occluders, and `calculate` keeps delegating to it. Every `LightInput` literal therefore stays unchanged: seven at `f39949d2` (`cp-app/src/universe/frame.rs:878`; `cp-app/src/universe/measure/hdr.rs:147, 280`; `measure/lighting.rs:93`; `measure/map_checks.rs:102, 602`; `measure/star_detection.rs:136`), nine once both packages have landed ([afb77f5b: `frame.rs:905`, `measure/hdr.rs:170, 286, 428`]; [296bafe7: `measure/photometry/prereport.rs:299`]).
- **Result.** The ground gets the exact cube-sun polygon shadow. With a face-on sun at the zenith the umbra core is 15.3 m, the penumbra reaches 48.5 m, and the umbra is 1.85 km long; with the sun's cube turned 45° the core narrows to about 8.7 m along the ecliptic (D).
- **Receivers inside the box** are outside `eclipse_hull`'s domain (`eclipse.wgsl:20-37`; `visible = abs(eye) > half_size` at :28): T0's 0.9 m inside it and the lower half of the shaft walls. They are excluded from LG6 and reported. The drawer treats T0 within the deck's thickness as shadowed by rule.
- The box ignores the shaft, which physically passes 5.8 % of the sun at the umbra centre (D).
- **Cost.** L14's +0.278 ms P99 was measured at low contention. L32's paired eclipse delta (+2.69/+1.88 ms) is still open. LB6 therefore runs only if U22's eclipse lighting line passes on the idle machine.
- Report-only; dropped if LG6 fails.

**8.6.3.5 N and F.**

- On the ride and in every shot except LS12, N = Heimat and F is Heimat's body frame, so the lift is static.
- Telescope shots set `TelescopeDesc` explicitly: target `Some(Target::Body(heimat))`, tracking on. F is then Body(Heimat).
- LS12 is shot from Kiesel. There N = Kiesel, F = Body(Heimat) (the telescope's target frame), and Heimat is a far slot.
- The route stays within 260 km; Heimat's rim band starts at 479 km.

**8.6.3.6 far.y.**

**The problem.** Once L32's prefilter lands, slot 0's `far.y` is frame-wide (§6.2, §6.6): 0.586 at 100 km camera altitude, 0.882 at r_sync and 0.998 at the counterweight (D). The counterweight next to the camera would then be shaded with blended face normals (expected).

**What L35 binds.** Only the fallback: lift parts are drawn as boxes while slot 0's `far.y` exceeds 0.01, that is above about 50 km of camera altitude (D). LS9, LS9s, the ride's end at the counterweight and the counterweight dolly stay previews until the decision below.

**What L35 requests.** A decision of the bodies package, after E4 acceptance:
- gate `far.y` and `far.w` per pixel by distance: fully on from the eye's distance to N's reference cube minus N's generator hull top (the bound validation already uses, `cp-worldgen/src/cube/source.rs:222-236`), off at half that distance;
- an identity set of the 32 showcases plus the U12, U13 and U15 probe images, within U11's limits on Vulkan and DX12, with byte identity reported.

**8.6.3.7 What changes, what stays.**

**New:**
- cp-render: the `thin` module (`src/thin/{mod.rs, kernel.rs, layout.rs, tests.rs}`, `src/thin/wgsl/{thin.wgsl, air.wgsl}`) and `tests/thin.rs` (LR1–LR9).
- cp-app: `universe/lift.rs`, `universe/lift/*`, `universe/measure/lift.rs`.

**Edited:**
- cp-render `src/lib.rs`: `pub mod thin;` and its row in the module table of the crate docs.
- cp-app `universe/options.rs`: `Lift(LiftArgs)`, `LiftHelp`, `LiftArgs` and their parser.
- `universe.rs`: `mod lift;` and the dispatch.
- `universe/frame.rs`: about 35 lines, among them a private `lift: Option<lift::Lift>` field of `UniverseScene` (`frame.rs:60-94` [afb77f5b: 60-96]). It is `None` after `load` and is set through a `pub(super)` method; inert without a lift.
- `universe/run.rs`: `lift run`, with the ride's sampler beside the `Route` slot.
- `universe/measure/mod.rs`: the module line, and a `Session` constructor that takes the GPU context, the engine and a renderer.
- `universe/measure/bench.rs`: `pub(super) fn measure_with(s: Session, ride: &dyn RideSampler, check, frames, route: Option<RouteName>)`; `measure(name)` opens its session and passes its route. `RideSampler` (`pub(super)`, since `Session` is private) has `name()`, `duration_s()`, `sample(t_s) -> RouteSample` and `before_frame(&mut Session, index)` for the lift's frame states. The lighting replay runs only for a route.
- `universe/measure/report.rs`: `header` (`:18`) takes the run's name as `&str`; its one caller passes the route's lowercase name, so route reports stay byte-identical.
- `universe/measure/holes.rs`: `slab` (`:49`) and `first_hit` (`:69`) become `pub(super)`; visibility only.
- `universe/measure/hdr.rs`: `LinearReadback::pack` (`:326-377` [afb77f5b: 345-407]) becomes `pub(super)`; visibility only.
- `cli.rs`: the usage line and the `lift` help text.
- `tests/universe_cli.rs`.
- the repository's `.gitignore`.
- Optional for LB6: `universe/light.rs`.

**Untouched:**
- the 16 frozen legacy files, without exception (L34 (1));
- every other existing WGSL file, `voxel/renderer.rs` and `voxel/pipelines.rs`, save the coverage term of §8.6.3.1's dependency and the binding it needs in the E4 composite entry, by the lead at the merge (U11 byte-identical), and the bounded render entry of L35 (6) in `voxel/renderer.rs` if the lead assigns it;
- `graph_desc`, `extension.rs`, `sky/`, `map/`;
- `UniverseOptions`, `FrameControls`, `FrameExtras`, `ExtrasContext`, the `UniverseData` layout, `FrameInput`, `Lighting`, `ObjectDesc`, `LightInput`; other crates build `UniverseOptions` and `FrameControls` by literal (`cp-app/tests/universe.rs:270-273, 287-292` [296bafe7: 288-291, 305-310]; `engine/docs/bench/e4/pair/sky.rs:20, 43`);
- cp-core, cp-universe, cp-stream, cp-voxel, cp-worldgen, content;
- routes, showcases, `measure/probe.rs`, `measure/shot.rs`, `measure/lighting.rs`, `evaluate.rs`, `cp-app/tests/universe.rs`.

**8.6.3.8 Rejected alternatives.**

| Alternative | Why rejected |
|---|---|
| Voxel rope | Inflated by the downsample; E4 has no edit path. |
| G-buffer tube or hybrid now | Needs a G-buffer hook in shared files; sub-2 px parts are unstable under TAA's 3×3 clip. E5 may revisit. |
| overlay_3d after AgX | Display-space blend; the rope never reaches the composite input. |
| Map polylines | Unlit 1.5 px debug look. |
| A Gaussian stand-in with σ ≥ 0.5 px (the measurement check's alternative) | Ripples about 8.8e-4 px per unit length, blurs near edges, and is not the exact principle of the star splats. |
| A bounded renderer entry now | Kept as the remedy the lead may assign if LG8's clamp line fails (L35 (6)). |
| Deck at 4,096 m or 6,000 m | Wrong cloud order, or a switch of the cloud rule. |
| Slab in the load path | The tether is not continuous and there is no shaft ride. |

#### 8.6.4 Ride and shots

**8.6.4.1 Test times.**

These are deterministic searches. Tests pin properties: the conditions hold, and the chosen tick is the first, checked by brute force. Literal ticks appear only in `lift.json`. Angles are measured at the anchor.

| Name | Condition | Note |
|---|---|---|
| E_day | First tick ≥ 0 with the sun 44–46° and rising; Kiesel's hull ≥ 50 km from T1 and N = Heimat on every ride frame over [t, t + 170 s] | expected tick 0 on +Z (sun 45°, Kiesel 27° up, `home.toml:88-89, 166-168`) |
| E_gold | First later tick with the sun 3.5–4.5° and setting; same Kiesel rule | |
| E_tele | Kiesel 60–80° from body +Z; sun ≥ 30°; the anchor in view from Kiesel's −X face centre | |
| E_pass | First closest approach of Kiesel's hull to T1 that lies at 20–40 km, with the sun ≥ 3° at that tick | |
| E_noon | Sun ≥ 70° | LB6 only |

**Search rules.**
- Searches step 60 ticks (1 s) from their start and refine to the first qualifying tick; each window they look for lasts longer than 1 s. E_pass looks for a local minimum of the hull's distance in the 1 s samples and refines it to the tick of the minimum. A test brute-forces the 60 ticks before the result (for E_pass, the 60 on each side of it). The fast test covers E_day and E_gold; the others are `#[ignore]`.
- Sun angles are the elevation of the sun's centre above A's horizontal plane. Rising and setting are the sign of its change over one tick. E_gold searches from E_day; E_tele, E_pass and E_noon search from tick 0.
- Kiesel's hull is its reference cube (half edge 2,750 m), as in L35 (9). Its distance to T1 is the distance from that cube to the segment from the node's top centre to the counterweight's bottom centre, in Heimat's body frame.
- E_tele's 60–80° is the angle at A between body +Z and the direction to Kiesel's centre. "The anchor in view" means A stands at least 5° above the plane of Kiesel's −X face at its centre, and the segment from that point to A meets no reference cube.
- A search that finds nothing within 30 sidereal days (207,360 s) marks its shots absent in lift.json; LK13 is then red and the lead decides.

**8.6.4.2 Ride (168.5 s, 10,110 frames; D).**

Positions are body metres from the axis; h is the height above the reference surface.

| t (s) | Segment | Camera | View and peak |
|---|---|---|---|
| 0–10 | ground | (400, −120, ground + 1.7) | pitch 5° → 66°, from the anchor up to the deck; quintic, 0.20 rad/s |
| 10–19 | to the tether | → (4, 0, g_top + 27) | quintic, 86 m/s; pitch 66° → −40° at 0.39 rad/s |
| 19–45 | climb beside T0 | (4, 0), up to h 940 | quintic, 66 m/s. Down at the anchor, a 360° look around, then up at the deck's underside. Tether 150 px wide. |
| 45–49 | to the shaft | → (1.35, 0, 950) | quintic, 4.8 m/s |
| 49–60 | through the shaft | → eye at h 961.7 | quintic, 2.0 m/s; up at the node, then level |
| 60–98 | on the deck | Walk to (1.35, −4), then to (−13.5, −4), at 1.4 m/s with 0.5 s ramps (14.5 s). Pan once around and on to the node in 12 s. Node and legs: 1.5 s up, 3 s hold. Lean over the parapet to (−15.9, −4, 962.2) while turning to −65° (3 s). Hold 3 s, rest 1 s. | pan 0.024 rad per frame; lean 0.031 rad per frame |
| 98–114.5 | out between the legs | → (−22, −7, 990) in 5 s → (−22, −7, 1,040) in 8 s → (−3, 0, 1,040) in 3.5 s | quintic; 10.7 / 11.7 / 10.9 m/s |
| 114.5–134.5 | climb to r_sync | (−3, 0, …) | log(10 + a) on a quintic over 20 s: peak 0.47·(10 + a), 593 m/s below 2 km, at most 9 % of LK8's step limit. Looking down the tether at −80°. |
| 134.5–140.5 | hold at r_sync | | down, then level |
| 140.5–154.5 | to the counterweight | → h 238,923 (150 m below its bottom face) | quintic, 11.9 km/s: 198 m per frame against a TAA cut distance of 15–24 km |
| 154.5–168.5 | to its sunlit side | → 200 m from the axis at h 239,105, 45° from the sun's horizontal direction (on +Z at E_day: (141, −141)), in 5 s; hold 5 s; then down the tether in 4 s | quintic, 102 m/s, passing T1 2.1 m from its axis (1.8 m from its surface); the sunlit face beside a dark one, 423 × 387 px (a box until the far.y decision); at the end down the tether to Heimat (−90°), Heimat 160 px |

**View keys.** Yaw points toward the axis unless stated. Each change is a quintic over its own interval; LK8 asserts the peaks given here and in the table.
- 10–19 s: yaw toward the axis.
- 19–45 s: pitch −40° → 0° in 6 s; yaw +360° in 12 s (peak 0.98 rad/s, 0.016 rad per frame); pitch 0° → 75° in 8 s.
- 45–49 s: pitch 75° → 85°.
- 49–60 s: pitch 85° for 6 s, then 0° in 5 s.
- 60–74.5 s: pitch 0°; yaw toward −x for the whole walk, so the corner needs no turn.
- 74.5–86.5 s: yaw −523.5°, once around and on to the node's azimuth (16.5° from +x toward +y); peak 0.024 rad per frame.
- 86.5–88 s: pitch 0° → 72.7°, at the node's centre (peak 0.026 rad per frame); held to 91 s.
- 91–94 s: the view turns along the great circle from the node to yaw −x, pitch −65° (170°, peak 0.031 rad per frame) while the eye moves to the parapet; held to 98 s.
- 98–114.5 s: toward the deck centre while flying out, toward the node while rising, then pitch −80° down the tether.
- 114.5–134.5 s: pitch −80°.
- 134.5–140.5 s: −80° for 3 s, then 0° in 3 s.
- 140.5–154.5 s: pitch 0° → 80° over the segment.
- 154.5–159.5 s: from 80° up to the counterweight's centre (97°, peak 0.011 rad per frame); held to 164.5 s; then pitch 0° → −90° in 4 s (peak 0.012 rad per frame).
- Declared holds (position held): 74.5–91 s, 94–98 s, 134.5–140.5 s and 159.5–168.5 s.
- "ground" is `World::ground`, at least sea level.

Notes:
- The ride is bound by LK8's step rule, not by the route law's 321 m/s below 2 km. It is not a `RouteName` route, and climbing only merges terrain cells that are already resident (expected).
- The ride has no TAA cuts; F, N and the scene never change.
- Parts have no collision; LK8 enforces the clearances.
- A speed-law approach, v = 0.25·min(10 + a, 10 + remaining) over 10 s, would end 7.3 km short (D); the r_sync → counterweight segment is therefore a quintic.

**`lift run`.** The window of `cpe universe run` with the lift loaded, from E_day. It plays the ride once, paced by the wall clock as `universe run` plays a route, and then leaves free flight, map, telescope and warp as in `universe run`. `universe/run.rs` keeps the ride's sampler beside its `Route` slot, because `Route::build` needs a `RouteName` (`cp-app/src/universe/route.rs:54`). In every `lift run` frame, a part beyond the camera's cloud layer while the cloud opacity is above 0 is drawn as its box with c·T (LK11's rule). `lift run` writes no files.

**8.6.4.3 Shots.**

All shots: 60° unless noted, settle plus 32 TAA frames, 1920 × 1080, Deterministic mode. Telescope shots set `TelescopeDesc` as in §8.6.3.5. Poses are on +Z and move with the face as data; "at X" aims the view axis at X, and "yaw toward the axis" points the horizontal view direction at x = y = 0.

| Shot | Time | Pose | Content |
|---|---|---|---|
| LS0 | E_day | (0, −650, ground + 1.7), yaw toward the axis, pitch 28.5° | the whole lower lift in one frame: anchor 42 px wide at the bottom edge, T0 about 1 px, deck about 30 px, node 3.6 px (in the hand-over band) 27 px below the top edge, T1 above it to h 1,062 m |
| LS1 | E_day | on the anchor's step at (4.5, 0, g_top + 21.7), straight up T0 | deck 32 px; deck and node undersides are ambient-only |
| LS2 | E_day | ground, 3.5 km out, azimuth from LK13's search, at the deck | deck at 15°, 2.9 px, in the hand-over band; tether 0.17 px |
| LS2t | E_day | same pose, 2° telescope at the deck | deck 273 px, legs 2.0 px, tether 5.5 px |
| LS3 | E_day | in the shaft at (1.35, 0, 959), down T0 | |
| LS4 | E_day | deck at (1.35, −4, 961.7), looking up | legs converging |
| LS5 | E_day | over the parapet at (−15.9, −4, 962.2), −65° | ground over about 85 % of the frame (claimed in LK11) |
| LS6 | E_day | (0, −2,000, h 959.5), at the deck centre | deck edge-on 1.40 px (box); tether 0.30 px; legs 0.11 px |
| LS7 | E_day | (−3, 0, h 8,000), looking down | deck 4.25 px |
| LS8 | E_day | (−3, 0) at r_sync, looking down | |
| LS9 | E_day | (−3, 0, h 238,923), 150 m below the counterweight, pitch +90° | counterweight 399 px; preview until the far.y decision |
| LS9s | E_day | 200 m from the axis toward the sun's horizontal direction at h 239,105, at the counterweight's centre | sunlit faces; preview until the far.y decision |
| LS10 | E_day | as LS9, pitch −90° | tether down to 0.0025 px |
| LS11 | E_day | (−3, 0, h 5,000), 0.25° telescope at the counterweight | counterweight 67.7 px, tether 0.68 px; above the 2–4 km cloud fade |
| LS12 | E_tele | eye 1.7 m above Kiesel's −X face centre, 0.25° telescope at the deck centre (0, 0, h 959.5), target `Body(heimat)`, tracking on | far-slot path; preview |
| LS13 | E_pass | deck at (1.35, −4, 961.7), pitch 90°, the image's up toward Kiesel | Kiesel beside the tether, its centre at most 27.2° from the zenith and its hull inside the frame (D) |
| LS14 | E_day | (300, 0, h 1,260), at the deck | deck 70.5 px (silhouettes) |
| LS15 | E_day | under the deck at (25, 0, h 900), pitch 70° | T0 seen through the shaft up to about h 963 m and hidden above; T1 visible above about h 1,073 m; sky through the shaft |
| LS16 | E_day | (0, −30, h 1,000), at the deck centre (0, 0, h 959.5) | lighting-parity pose |
| LS17 | E_day | (113, 36, h 1,000), at (0, 0, h 985); the sun behind the camera | the hanging deck from outside: deck 309 px wide, all eight legs (1.5–2.0 px) up to the node, tether 5.0 px from h 930 to 1,040 m |
| LS18 | E_day | (2,600, −1,500, ground + 1.7), 3 km out, yaw toward the axis, pitch 40° | the tether as one long line across the sky from h 0.53 km to 8.2 km, about 0.2 → 0.08 px; deck 14 × 5.6 px (geometry) |
| LS19 | E_day | (0, −60, ground + 1.7), yaw toward the axis, pitch 58° | T0 rising from about h 34 m, its strand band (104–208 m) in the frame for LG2; deck about 36 px at the top edge; the anchor lies below the frame |
| LS1g, LS4g, LS5g | E_gold | golden-hour versions | |
| LS5n | E_noon | ground shadow | LB6 only |

- LS1, LS9 and LS11 see ambient-only underside faces, because the sun stands above them.
- "Sunlit underside at night" becomes an E5 item (§8.6.6).

#### 8.6.5 Checks

**8.6.5.1 Rules.**

- **Status.** None is an E4 gate. The evaluator takes no gate from them, and no table row of this section begins with `| U`.
- **Reports** go to `lift.json` in the output folder (by default the worktree's `lift/`, L35 (10)), schema "lift-1":
  - `lift.json` is one JSON object with:
    - `schema` ("lift-1"), `commit` (HEAD and a dirty flag), and `face` with the placement verdict;
    - `ticks` (E_day, E_gold, E_tele, E_pass, E_noon; null when absent);
    - `statics` (§8.6.2.1 and the diameter table) and `kiesel` (passages and bursts);
    - `checks`: one object per id with `status` (green, red, absent or not_run), `population` (predicted and measured), `values`, `limits` and `run` (command and time);
    - `shots` (id, tick, pose, file) and `bench` (each LG8 run with its guard verdict and report file).
  - Every command except `lift run` and `lift bench` merges its own sections and rewrites the file whole; `lift bench` writes only its FILE, which `lift report` merges (LG8). "absent" is allowed only for LS2's LG5 case, the LB6 and LB7 items, and shots whose test-time search found nothing (§8.6.4.1).
  - The file is green when every check that has run is green and nothing the round requires is not_run.
  - `lift report` prints the same values as plain-text tables.
  - `lift shots` writes `DIR/<id>.png` and the contact sheet `DIR/lift.png`, each labelled only with the shot id and tick.
- **Presence.** A check fails, red, when its rope, part or sample population is missing, except where "absent" is allowed above.
- **Pre-report.** LK13 predicts every population before any GPU run. Below a minimum, the lead decides before the GPU run (as L33 (2)).
- **CPU tests (LK).** Crate-scoped `cargo test` CPU unit tests, fast enough for U26. They pin properties, never literal ticks. Heavy sets are `#[ignore]` and run by `lift report --full`.
  - They, `lift report` and `lift probe --dry` load Heimat without a renderer or GPU device: the system through `load_body` (as `universe::tests::home`, `cp-app/src/universe/tests.rs:12-18`), the source and base through `universe::generators::build` (`cp-app/src/universe/generators.rs:38-42`), and level-0 cells through `VoxelWorld::new(base, …).snapshot()` (as `cp-app/src/universe/worlds.rs:102-110` [296bafe7: 116-124]). Landmarks and surface heights come from the source.
  - `Worlds::load`, `UniverseScene::route` and `Session` open the GPU, so LK12's route hash and the comparison of `measure(name)` with the sampler path are GPU checks: LB4 writes them as `#[ignore]` tests, and LB5 runs them.
- **GPU tests (LR, LG, LN).** They need the GPU and run in one guarded idle window under L33 (6) and L36 (7)–(8). Vulkan is gated; DX12 is reported.
- **Comparisons** (on/off, coverage, determinism) are same-frame re-records in the `LinearReadback` pattern (`star_field` and `submitted`, `cp-app/src/universe/measure/hdr.rs:261-324` [afb77f5b: 267-343]); `measure/lift.rs` packs its own isolated targets through `LinearReadback::pack`:
  - the frame's own depth and resolved views;
  - the thin drawer alone, in coverage mode, into a cleared isolated target;
  - the sky drawer alone;
  - sky plus thin.
  - Differences are then exact and deterministic, and drawn sessions need no new target.

**8.6.5.2 CPU checks (built with LB1–LB4).**

| Check | Content |
|---|---|
| LK1 Placement and geometry | The verdict of §8.6.1.1. 4 parts, 10 joints, 8 bollards. Drawn ends 0.3 m inside their faces (1e-6 m). Tether ends at x = y = 0 exactly. Legs bit-identical under quarter turns, meeting at h 1,009.78 m (1e-9). No part face on an integer body plane next to terrain. Clearances: tether to shaft walls ≥ 1.5 m; leg to leg ≥ r₁ + r₂ + 0.1 m beyond 1 m from the node; legs to parapet and bollards ≥ 0.3 m. Base and skirt extents as in §8.6.1.2. |
| LK2 Axis | At 4,096 heights from A to the counterweight, the effective up makes at most 1e-9 rad with +Z. The deviation at the leg ends is reported. Negative case: a 4,096 m chart offset gives ≥ 8° at 7.7 km. |
| LK3 Statics | Force balance ≤ 1e-6 of each part's weight. Pull 10 MN ± 1 %. T > 0 everywhere. Stress ≤ breaking/3 (tethers) and ≤ breaking/5 (legs). Equal leg shares (1e-9). Effective g > 0 at the deck, < 0 at the counterweight. Counterweight centre in [250, 270] km (A). The rest-length mass convention is asserted, with the same integral as LK4. The deck's small-oscillation periods are computed from the Hessian of gravity plus leg spring energy at the equilibrium and the deck's mass matrix (rigid deck, static node, elastic legs) and reported; swing and twist lie within 1 % of the planned 13.8 s and 30.8 s (D). Also reports T at 64 heights, stretches, rest lengths, foundation ÷ pull (≥ 10), the bending estimate and the diameter table. |
| LK4 Joint data | 10 joints in PHYSIK's shape. Ends by key or part index; no `BodyId` or `EntityId` in `lift.toml` or `lift.json`. 0 ≤ min ≤ max = rest. k = EA/L0 > 0. Loaded length = ∫(1 + T/EA) dL0 within 1e-6 relative. The file form of the resolved joints in `lift.json` round-trips bit-exactly. |
| LK5 r_sync | 170,762 m ± 1 m; node < r_sync < counterweight. |
| LK6 Kiesel | (a) At every ride frame and shot tick: hull ≥ 50 km from T1 (20 km for LS13); N = Heimat and F = Body(Heimat), except LS12 (N = Kiesel); no body in the 2–20 px band behind a rope or box, otherwise those pixels are excluded from LG1/LG5 and reported. (b) `#[ignore]`: a 160-year scan (2.76e7 s) lists every passage with its dwell from the actual hull–tether intersection interval, the burst windows and the first passage after tick 0. A fast test pins Ts/TK = 1.700051 and the two crossing radii. |
| LK7 Sun state | At every test frame, E4's factor smoothstep(−1°, 3°, e)·(1 + 1.5·dusk) is the same at anchor, deck, node, counterweight and 64 tether heights (ratio within 1e-3), and smoothstep·H_0 equals the physical H_0 within 1e-3. The dusk gain is reported. |
| LK8 Route | C¹ except at declared holds. Step ≤ 0.84·max(50 m, 0.1·a) per frame. Turn ≤ 0.05 rad per frame. Fixed field of view. Each segment's peak speed and the view keys' peak turn rates from §8.6.4.2 asserted. Clearances: ≥ 0.8 m from rope surfaces, ≥ 0.5 m outside boxes, ≥ 1.7 m above the ground. Duration 168.5 ± 0.5 s. |
| LK9 Precision and pieces | Frustum culling in f64. ≤ 128 visible pieces per rope: in LB2 on synthetic ropes (from 1.35 m to 239 km, the worst case beside T1 at r_sync, a 0.25° telescope), in LB3 at every ride frame and shot. Rope ends through the shader's whole f32 path (endpoint cast and matrix product) against f64: ≤ 0.01 px at 60°, ≤ 0.05 px in telescopes. Strand phase continuous within 1e-4 lay across splits. |
| LK10 Kernel | The f64 kernel against supersampling of the σ-blurred strip, for footprints ≤ 8 px: within 1e-6. An f32 twin of the WGSL code: ≤ 2e-4 per pixel; section sums within 1e-3 relative at 0°, 3°, 45° and 90°, for widths 0.001–50 px including 1.5, 2.5, 3.5, 6 and 10.5 px. Interior coverage = 1 at w ≥ 4 px. Box faces: exact polygon ∩ pixel areas within 1e-6 px². A large random set is `#[ignore]`. |
| LK11 Representation table | For each shot and every 30th ride frame: each part's minimum width on its hull, its geometry and box weights, each rope's width range, and what the shot claims. No part drawn as geometry beyond the camera's cloud layer while the cloud opacity is above 0. The image half of the check moves to LG4. |
| LK12 Opt-in identity | A pure `uses_lift_extras(Option<&Lift>)` decides the render entry. The material table equals `gpu_materials()` byte for byte without the lift and gains exactly 2 entries with it. CLI parse and help (`lift --help`, `lift` alone as `lift run`, `--out` per subcommand, default folder `lift/`, pinned as `tour_defaults_filters_and_errors` pins `tour/`). `RouteName`, `SHOWCASE` and the tour unchanged; an `#[ignore]` GPU test, written in LB4 and run in LB5, pins a hash of every route's samples at 1 s steps and of the tour poses against a baseline the lead records on the E4 tree without the lift in LB5's window. |
| LK13 Pre-report (`lift probe --dry`) | Run before any GPU run; opens no GPU device. Per check and shot it predicts the population from the analytic part boxes and CPU level-0 rays through Heimat's CPU snapshot (§8.6.5.1), walked by `first_hit` of `cp-app/src/universe/measure/holes.rs:69` and called from `universe/measure/lift.rs`: one ray per pixel centre of each rope's and box's screen footprint. Minima: ≥ 20 occluded px per LG5 case; the whole silhouette on screen for LG4(a); ≥ 32 visible tether px per LG7 frame; every shot's subject visible. LS2's azimuth comes from a deterministic search for a T0 segment hidden by terrain; if none exists, that LG5 case is reported absent. Also lists frames and expected minutes per check, with its minute model (frames times per-frame cost). |

**8.6.5.3 cp-render GPU unit tests (`cp-render/tests/thin.rs`, written now, `#[ignore]` until the GPU is free).**

| Test | Method | Pass |
|---|---|---|
| LR1 flux | Lines crossing the whole 256² target at 0°, 3°, 45° and 90°; widths 0.03–10.5 px including half-integers; 1,000 offsets. Image sum against the exact area of strip ∩ target, read through the f32 packer. | within 1e-3 relative |
| LR2 still | The same frame twice | bit-identical |
| LR3 pan | 64 frames at 0.3 px per frame; widths 1.5, 2.5, 3.5 and 6 px; coverage and lit modes | tracked sums std/mean ≤ 0.5 % (U8) |
| LR4 depth | Rope behind an opaque quad (1 px inset), then in front | 0, then 1 ± 1e-3 |
| LR5 impostor | Rope 10 px wide | 50 % contour within 0.25 px |
| LR6 over | Star grid behind a rope; a dark rope over B = 1,000·L | Stars keep 1 − c within 0.01; uncovered stars 1 within 0.005; the input drops by c·(B − L) within 1 % + 2⁻¹⁰·c·B |
| LR7 clouds | T ∈ {1, 0.5, 0.1}; rope beyond or before the layer; coverage mode | c·T or c within 1e-3 |
| LR8 parity | Facet mode against lift-material quads at h 0, 960 m and 10 km. Sun elevations −2°, −0.5°, 1°, 2°, 3°, 10°, 30°, 60° and 80°; 3 normals; fog on; slot 0, and slot 1 from an airless camera. | within 2 % or 2e-3 pre-exposed linear, whichever is larger (A) |
| LR9 clamp identity | A fresh renderer renders the same frames through `render_with` with a sky-and-map adapter and through `render_sky_and_map` | bit-identical |

**8.6.5.4 Scene GPU checks.**

**LG1 Coverage (isolated coverage re-record).**
- Every 2 px of projected length, a window spans ±(w/2 + 3) px across and 2 px along.
- Each window is normalised by the CPU twin's (LK10) expected coverage over the same pixels, with the same depth and T. This cancels both window aliasing and kernel error.
- Pass:
  - windows ≥ 4 px long: ratio 1 ± 0.02, and coverage-weighted centroid within 0.1 px of the twin's;
  - windows ≥ 16 px long: no gap (ratio < 0.5) and no inflation (> 1.5);
  - visible length ≥ 98 % of the analytic length.
- Boxes are checked the same way over their pixel sets.
- Excluded and reported: 3 px around occluding edges, borders, the near plane, buried ends, far-cube pixels.

**LG1b Lit.** Sky plus thin, minus sky only, of the same frame, compared with the twin's c·(L·P − x·B − sky):
- within 10 % (A) wherever |L·P − x·B| ≥ 0.2·max of the two;
- no step above 5 % in the measured/twin ratio between neighbouring samples, except at predicted shadow, terminator or occlusion edges.

**LG2 Stability.**
- Still (LS1, LS4, LS8; 32 frames): temporal std of the isolated coverage ≤ 1e-3.
- Pan (LS1, LS7; 64 frames at 0.3 px per frame): tracked window sums normalised by the twin, std/mean ≤ 0.5 %.
- Lit pan, ≤ 0.5 %:
  - at LS19, where T0's strand period crosses 3–6 px at 104–208 m;
  - at LS16, for the far legs at 42–61 m.
- Display: AgX(on) − AgX(off) of the same frames, decoded to linear light. std/mean ≤ 2 % where the mean ring-subtracted 5 × 5 sum is ≥ 0.7 in L33 (2)'s unit.
- Edge samples are a reported class.

**LG3 Lighting parity (LS16).**
- The deck top and the node's sunlit face are divided by the Albedo debug view.
- They are compared with the drawer's facet divided by the mean albedo.
- Comparison over region means of at least 16 × 16 px outside the CPU-predicted shadow and AO zones.
- Pass: within 2 %.

**LG4 Parts.**
- **(a) Silhouettes** at LS2t, LS11 and LS14:
  - The reference is a jitter-matched CPU ray cast of the union of the part's boxes.
  - Terrain is hidden for the mask frame, and other parts are masked by their analytic raster ± 1 px.
  - Pass: centroid ≤ 0.5 px; area within 3 %.
- **(b) Dollies** at 60° from 8 to 1 px over 300 frames, for the deck face-on, the deck edge-on (along a face normal, as LS6) and the node:
  - three segments, measured separately: geometry 8 → 4 px, band 4 → 2 px, box below 2 px;
  - flux within ±15 % of the twin;
  - change ≤ 3 % per frame, except the band entry, whose step must be ≤ 3 % and is reported against LG3;
  - background inside the box ≤ 5 %, measured only where |B − L| ≥ 0.2·L.
- The counterweight dolly (60°, 7.5–60 km from it, N = Heimat) runs after the far.y decision.

**LG5 Occlusion and transmittance.**
- LS1: the legs and T1 behind the deck and node; residual ≤ 0.02 of the unoccluded twin coverage.
- LS15: T0 visible through the shaft and hidden above; T1 hidden up to about h 1,073 m and visible above; residual ≤ 0.02.
- LS2, at the searched azimuth: T0 behind terrain; residual ≤ 0.05 + 0.002 px.
- The temporal std of edge samples is reported.

**LG6 Shadow (LB6 only).**
- At E_noon, from 300 m up and 400 m out.
- The eclipse factor is read linearly: `LinearReadback::submitted` in the Eclipse view after 32 TAA frames. It is compared with the CPU visibility of the slab box.
- Pass:
  - mean absolute error ≤ 0.02;
  - exactly 0 in the umbra and 1 outside the penumbra (U10);
  - umbra centroid within 3 % of its width, area within 15 % (U14);
  - T0 unlit inside the predicted umbra.
- Receivers inside the occluder box are excluded and reported.

**LG7 Ride.** Deterministic replay of 10,110 frames:
- 0 undeclared cuts and 0 instant LOD switches; F, N and the scene constant.
- Every 30th frame, the whole visible tether on the isolated coverage re-record against the twin: sum within 2 %, centroid ≤ 0.1 px. Frames with fewer than 32 predicted px are skipped and counted.
- LG1 presence every 10th frame.
- At hand-over frames, the image step ≤ 2 × the median of the previous 10 (U21).
- The `--check` replay reports terrain cracks per L19.

**LG8 Budget.** Paced ride on Vulkan, three valid runs under the guard of L33 (6) and L36 (7)–(8):
- One run type. The frames cycle through three states: (a) `render_with` with the drawer, (b) `render_with` with a no-op lift, (c) `render_sky_and_map`. Drawer = `sky_layer`(a) − `sky_layer`(b) of adjacent frames; clamps = `after_lighting`(b) + `sky_layer`(b) − `sky_layer`(c); `sky_layer` is read on (a).
- drawer, as the paired per-frame difference: ≤ 0.10 ms P99;
- `sky_layer`: ≤ 0.35 ms P99;
- clamps: ≤ 0.20 ms P99;
- lift CPU: ≤ 0.10 ms P99; the lift times its own frame-thread work, and `UniverseStats` is unchanged;
- GPU allocations in `lift bench`: ≤ 0.25 MB; no new full-resolution target; +2 pipelines;
- reported: drawer time per covered megapixel; frame P99 < 16.6 ms and maximum ≤ 20 ms;
- LB6: the lighting increment, lift on minus lift off interleaved, ≤ 0.30 ms P99, with the inactive control reported;
- DX12 reported.
- `lift bench --out FILE` writes one JSON report to FILE (default `bench.json` in the worktree's `lift/` folder, L35 (10)), so `engine/docs/bench/e4/pair/gpu-run.ps1` drives it with `-DriverArgs @("universe","lift","bench","--out")`; `lift report` merges every `bench*.json` of its folder into lift.json, each with the verdict of the guard log that `gpu-run.ps1` keeps beside it (`<name>.guard/`).

**LG9 Determinism.** Every shot is rendered twice:
- isolated coverage window sums within 1e-3 relative;
- the full image within L8's rule (≤ 0.05 % of pixels, ≤ 2/255);
- byte identity reported.

**LG10 No side effects.**
- (a) In the scene, a lift-less frame through `render_with` and through `render_sky_and_map` within L8's rule. Bit identity is LR9's job.
- (b) After the merge, only if the merge changed a file under `cp-render/src/voxel`, `shader`, `sky` or `map`: the 31 U11 images through `new_legacy` and through `new` at its default, on Vulkan and DX12, within U11's limits (the L34 (4) procedure). Otherwise E4's L34 (4) record stands.
- (c) `cp-render/tests/voxel_pipeline.rs` unchanged and green.
- (d) A non-lift session creates no lift objects and calls `render_sky_and_map`.

**LG11 Junctions and shaft.**
- Over the last 4 px before each visible junction, rope plus part coverage ≥ 0.9 of the twin's union.
- At LS15, the depth through the shaft is sky on ≥ 95 % of the predicted pixels.

**8.6.5.5 Negative controls.**

Mutations are override constants in the thin library or flags of the lift probe session, compiled only in probe sessions. Each mutation must turn the named checks red, or the probe fails. The LK checks are pure functions over the lift data, the ride and the shots: the cargo tests call them, and the probe re-runs those named in the table on the mutated data.

| Control | Mutation | Must turn red |
|---|---|---|
| LN1 | T0 removed | LK1, LG1 |
| LN2 | a 10 m gap in T1 where LK13 predicts its longest projection (≥ 16 px) | LG1 (gap) |
| LN3 | T0 clamped to ≥ 1 px | LG1 (inflation) |
| LN4 | drawer off | LG1, LG2, LG5 |
| LN5 | deck removed | LK1, LG4 |
| LN6 | deck kept as geometry below 2 px | LG4, LG2 |
| LN7 | plain box weights instead of c′ | LG4 (leak) |
| LN8 | additive instead of over | LR6, LG1b, LG5 |
| LN9 | cloud T off | LR7 |
| LN10 | the drawer's whole elevation ramp replaced by the own-body shadow alone (`light.wgsl` untouched) | LR8 at −2°, −0.5°, 1° and 2°, at 960 m and 10 km |
| LN11 | strand detail fade off | LG2 lit pan, LR3 lit |
| LN12 | slab occluder off (LB6) | LG6 |
| LN13 | rope endpoints offset by 1 px | LG1 centroid |
| LN14 | a rope end 0.5 m short of its block | LG11 junction |
| LN15 | shaft filled | LG11 shaft, LG5 at LS15 |

#### 8.6.6 Later gates

Every row is a proposal, taken into `ARCHITEKTUR.md` §9 when its milestone is planned; none binds now (L35).

| Milestone | Gate |
|---|---|
| E5 | The tether's shadow line within max(1 px, 1 % of its height) of h = (R − 52)·tan e/cos α − 52 (α < 45°; H_0's 75 m softness stated), at 6 sun depressions. The deck lit until atan((960 + 52)·cos α/(R − 52)) below its horizontal (2.84° at α = 0, 2.60° at 23.5°), ± 0.5°. The counterweight's underside sunlit at night, outside Heimat's shadow (it is in shadow for about 196 s around midnight near the equinoxes, and not at all once the sun's declination exceeds about 4.9°, D). Leg shadows on the deck within 1 px (cascades). LR1–LR8 and LG1–LG5 become gates; LR8 is tightened once the copied terms are shared. E5 decides on G-buffer tubes for ropes of 3 px and wider. |
| E6 | Only if E6 draws Zephyr's anchor vines (repo `docs/PLANETEN.md:267`) as thin geometry: LR1–LR7, LG1 and LG2 for them, with the same drawer. The lift stays a regression scene. |
| E7 | Coverage × world-cloud transmittance within 2 % (the c·T rule's cloud-light error goes away). The ride through a cloud deck without a pop. A "deck above the clouds" image; the deck may move up by data, and the LK checks are re-run. |
| P2 | Test 31, "lift at rest", and the distance-joint amendment for `PHYSIK.md`, both as proposed below, using test 30's conventions. The joints load into cp-physics; the deck is a dynamic construct on 8 leg joints under a static node, with a player character on the deck or under it. The rope joints that Zephyr's rope bridges will use (repo `docs/PLANETEN.md:275`) exist from here on. |
| E8 | A prescribed climber (1/4,096 m state, riders = true) from the anchor through the shaft to the deck. A character standing and walking on the deck. The anchor as real blocks, with save and load. LG7 as a riding test. Player-built rope bridges. |
| P4 | The Kiesel crossing rule: LK6 as a gate, including the burst schedule and the passes of Kiesel's sphere of influence (about 11.7 km) through the tether. Release tests: a 155.2 m/s circular orbit at r_sync; the counterweight escapes beyond 215,147 m. Apparent gravity with rotating-frame terms: on the tether, floating starts at h 64.5 km instead of 70.2 km, and the apparent gravity at the counterweight points outward (0.153 m/s²). |

**P2 proposal (L35 (17)).** Not binding; P2 decides when it is specified.
- **Distance joint**, for `PHYSIK.md`, Solver, Passive joints, replacing the distance bullet: "distance: rope with min/max length and spring; a winch is a length motor with rated force. Each end names a grid and a point local to it (the towline's character end is the one exception, see One-way coupling); an end may sit on a static grid: a body grid (a rope tied to the ground) or an Anchored construct. Saved data names a body through the save's `BodyTable`, never by a raw `BodyId`, and a construct by its save-wide `EntityId`; files authored outside a save (scenarios, test scenes) name a body by its key and a construct by a local part index that the loader maps to allocated ids. A rope carries no force while its attachment distance lies between its min and max length; at min length it is a rigid stop. Beyond max length it pulls along the line between its ends with spring × (distance − max length), solved in every substep like the other joints. The spring is the rope's material stiffness EA/L0 and stores no damping; this law is separate from the joint softness above. A rope without a spring is rigid at max length, softened only by the joint softness; test 16's rope has no spring, so its stretch bound measures the solver's compliance alone. Acceptance test 31 checks such ropes under load (owner requirement recorded in `UNIVERSUM.md` L35: a stone slab hung from real ropes). Joints are massless;"
- **Test 31, "lift at rest"**, for `PHYSIK.md`'s acceptance tests after test 30, gate P2. Written into `PHYSIK.md`, its references to this section carry the file name (`UNIVERSUM.md` §8.6.1.2).
  - Scenario: the lift's deck (§8.6.1.2: 32 × 32 × 2 m stone slab with shaft, parapet and eight basalt bollards, 5,913 t, centre of mass at h 959.135 m) as a dynamic construct over the +Z face centre, hanging from a static node (4 m basalt block at h 1,005–1,009 m, an Anchored construct) by its eight 0.23 m leg ropes (§8.6.1.3, §8.6.1.6: min length 0, max length = rest length, spring EA/L0 with EA = 1.870e9 N, no damping). The scenario brings its own blocks, as tests 18 and 30 do. Wind calm. A player character, PHYSIK's only bubble source, stands on the deck or on the ground under it, within 1,024 m of the deck's AABB, so the deck is never Frozen. g_eff = ‖∇(Φ − ½·‖Ω × r‖²)‖ as in test 30 (9.792 m/s² at the deck). E = Σ(½·m·v² + ½·ω·I·ω + m·Φ_eff) plus the rope spring energy.
  - (a) Released at rest at LK3's static equilibrium, 10 min.
  - (b) Released at rest from a 3° tilt about a horizontal axis through the legs' common apex (h 1,009.78 m), 10 min. The legs then pull 3.7 % more than the weight, because their node ends lie 5 m short of the apex; this excites a bounce of about 7.5 mm (0.05 m/s at its peak), which is accepted.
  - (c) Released at rest from a 20° twist about the lift axis, raised 46 mm so that the legs carry the deck's weight, 10 min. Released at the equilibrium height, the twisted legs would pull 22.7 % more than the weight and excite the 0.90 s bounce.
  - Speed check: at these amplitudes the deck's point speed ‖v‖ + ‖ω‖·r (r = 22.81 m from its centre of mass) stays below PHYSIK's Asleep speed of 0.05 m/s for at most about 9 ticks (b; the bounce varies the runs) and 18 ticks (c) at each turning point, against the 30 ticks the rule needs. A 0.5° swing (45 ticks) or a 5° twist (73 ticks) would let the deck sleep. The dwell reaches 30 ticks once the twist falls below 12.1° or the swing below 0.75°. The deck therefore stays awake for 10 min only if the solver damps the twist by less than 40 % and the swing by less than 75 % in that time.
  - Targets (a): in the first 30 ticks, before the Asleep rule applies, each leg's tension within 1 % of LK3's (planned 7.92 MN corner, 7.59 MN mid-edge legs), and each leg's stretch (attachment distance minus rest length) equal to the solver's own joint force divided by EA/L0 within 1 % + 1 mm (planned 0.198 m and 0.182 m); the deck's centre of mass moves less than 1 cm in 10 min; E never rises by more than 1e-9·m·g·1 m per tick (test 30's bound).
  - Targets (b), (c): the deck never falls asleep; the swing and twist periods, as the mean over all zero crossings, within 2 % of LK3's small-oscillation values (planned swing 13.8 s, twist 30.8 s; at these amplitudes +0.03 % and −0.22 %); every leg stays taut (planned least stretch 0.171 m and 0.168 m, largest tension 8.34 and 8.54 MN); each leg's stretch and joint force as in (a) at every tick; no secular rise of E: its mean over each whole swing or twist period never exceeds the first period's mean by more than 1e-6·m·g·1 m (an assumption: P2's first run confirms or corrects it, and a failure is reported, never silently changed). Within a period E may oscillate by the substep's own error, about h·ω/2 of the swing energy (h = 1/240 s; about 1e-3 for the swing), which is no energy gain.
- **Gate row.** When P2 is planned, in `ARCHITEKTUR.md` §9's P2 row "physics tests 14–19, 24, 29 and 30" becomes "physics tests 14–19, 24 and 29–31"; "B1 without routes; B2" stays.
- **Open.** Whether test 30's per-tick energy bound needs the same cycle-averaged form; checked when P2 is specified.

#### 8.6.7 Amendments applied with the merge

These texts are applied when the lift merges after E4 acceptance (L35); until then the sections they amend stay as they are.

1. **§1.2**, new last row:
   ```
   | ropes, hanging structures, lifts (thin non-voxel geometry) | P2, E5, E6, E7, E8, P4 | the opt-in lift test (L35, §8.6): `cp_render::thin`, rope joints in PHYSIK's shape, its checks and proposed later gates (§8.6.6) |
   ```
2. **§2.1, "sky layer" row:** after "added in composite" insert "; in lift sessions it also carries the thin drawer's signed over-values (L35, §6.4)".
3. **I9:** append "In lift sessions the thin drawer adds analytic ropes and boxes under the same rules (exact unjittered coverage, no TAA history); they are composited over the scene, not added (L35, §6.4)."
4. **§6.1:**
   - item 3 becomes "`after_lighting` (optional E4 slot, HDR load/store; available to the extension before TAA; recorded with a full-screen `limit_hdr` on every `render_with` frame that has a `FrameExtras`, skipped without one, as by `render`, and by the in-game `render_sky_and_map`);"
   - in item 6, "serves probes only" becomes "serves probes and lift sessions (L35)";
   - in item 7, before the closing semicolon, insert ". The lift's over (§6.4) relies on this sum: a sky term that composite adds outside the sky target needs a coverage term from the thin drawer, and LR6, LG1b and LN8 re-run whenever composite changes (L35)". An E4 change of item 7's formula stays as it is.
5. **§6.4**, new closing paragraph: "**Thin drawer (lift sessions, L35).** After the sky drawer, `cp_render::thin` writes `c·(L·P − x·B)` per rope piece or part box (B the resolved HDR at the pixel, x the exposure, c the exact pixel-area coverage times the visibility), back to front, with blend One/OneMinusSrcAlpha on colour. Composite then shows `(1 − c)·(hdr·x + sky) + c·L·P`: an exact over up to the sky target's half-float rounding (≤ 2⁻¹¹·c·x·B) and, beyond the camera's cloud layer, up to `c·T·a·|sky − cloud|` (A until E7). Sky-target values may be negative; `hdr·x + sky` stays within [0, 60,000]. Exception: the analytic far cubes of bodies between 20 and 2 px are recorded after `record_sky` by the bodies package (L32) and lie on top of ropes and boxes; §8.6's checks exclude and report such pixels."
6. **§6.7:**
   - new bullet: "**`cp_render::thin` (L35; additive, lift sessions only).** `ThinRenderer::{new, set_frame, stats}`; plain structs `ThinFrame` (items in back-to-front order, looks, light, mode, the 8 KiB universe bytes), `ThinItem::{Cylinder, Box}`, `ThinCylinder`, `ThinBox`, `ThinLook`, `ThinLight` (the frame's `Lighting`, pre-exposure, space factor, sea radius and cloud layer), `ThinMode::{Lit, Coverage, Facet}`; `impl FrameExtras for ThinRenderer` with `prepare`, `record_sky` and `pipeline_count`; 2 pipelines; its own `ShaderLibrary` over `BUILTIN_FILES` plus `thin/wgsl/{thin, air}.wgsl`; it binds its own copy of the universe table at group 0 binding 5 (`universe/light.wgsl`). `FrameExtras`, `ExtrasContext`, `UniverseData`, `SkyRenderer` and `MapOverlay` are unchanged."
   - in the count sentence, "(16 in `new_legacy`, 35 with E4)" becomes "(16 in `new_legacy`, 35 with E4, 37 in lift sessions with the thin drawer's 2, L35)".
7. **§6.8:**
   - `sky_layer` row: "no full-screen clamp in game, L32" becomes "no full-screen clamp in game, L32; lift sessions use `render_with` and have their own rows below, L35".
   - new rows:
     ```
     | lift sessions (L35): the thin drawer inside `sky_layer` | ≤ 0.10 ms GPU P99 as the paired per-frame difference of `sky_layer` between adjacent frames with and without the drawer (L35, LG8); `sky_layer` ≤ 0.35 ms P99 (a target, provisional until measured on an idle machine, never raised) |
     | lift sessions (L35): `render_with`'s two full-screen `limit_hdr` passes | ≤ 0.20 ms GPU P99 paired against `render_sky_and_map` (A; provisional, never raised) |
     | lift sessions (L35): lift frame-thread CPU | ≤ 0.10 ms P99, from the frame-thread rest (`ARCHITEKTUR.md` §7) |
     | lift sessions (L35): GPU allocations of `lift run` and `lift bench` | ≤ 0.25 MB, no full-resolution target; probe sessions may allocate read-back targets as U16's photometer does |
     ```
   - after "The GPU additions sit inside the 2.0 ms named reserve (`ARCHITEKTUR.md` §7)" add "; lift sessions add 0.10 + 0.20 ms there, and U22's lines are judged without the lift (L35)".
8. **§8.1:**
   - new bullet after `tour`: "`cpe universe lift [run | shots | bench | probe [--dry] | report [--full]] [--out PATH]` (L35): the opt-in lift test of §8.6; not acceptance evidence. `cpe universe lift` alone is `lift run`. `--out` names the folder for `shots`, `probe` and `report` and the report file for `bench`; `run` takes none. The defaults are the worktree's `lift/` folder and `bench.json` in it, resolved from the crate location as for `tour/`, not from the working directory."
   - Rust block: add `Lift(LiftArgs), LiftHelp,` to `UniverseArgs` and `pub enum LiftArgs { Run, Shots { out: PathBuf }, Bench { out: PathBuf }, Probe { dry: bool, out: PathBuf }, Report { full: bool, out: PathBuf } }`.
9. **`ARCHITEKTUR.md` §7:** after "Universe frame-thread work uses ≤ 0.5 ms of the 0.7 ms rest." add "Lift sessions (`UNIVERSUM.md` L35) add the thin drawer (≤ 0.10 ms) and `render_with`'s clamps (≤ 0.20 ms) to the reserve and ≤ 0.1 ms of frame-thread work to the rest."
10. **`.gitignore`** (repository root): the line `/lift/` under the comment "Default output of `cpe universe lift` (L35)". LB4 adds it with the command.

#### 8.6.8 Build rounds

"GPU" marks what needs the GPU; everything else is CPU. Builders run only crate-scoped CPU unit tests and never cargo during a guarded idle window; `check.ps1` and the GPU tests are the lead's. LB1 and LB2 run in parallel in separate worktrees; the lift branch is brought up to date with the E4 integration branch before LB3 and before LB5.

| Round | Content | Checks |
|---|---|---|
| LB0 | The lead: L35, this section, the §14 heading, §8.1's `Tour` fix; with the merge, §8.6.7 | the evaluator's whole-file `\| U` scan still yields exactly 26 rows; the gate assertions of `tests/universe.rs` pass |
| LB1 | Lift core: `cp-app/src/universe/lift.rs`, `lift/{data.rs, lift.toml, place.rs, statics.rs, epoch.rs, kiesel.rs, route.rs, report.rs, tests.rs}`, `universe/options.rs` (`Lift`, `LiftHelp`, `LiftArgs`, parser), `universe.rs` (`mod lift;` and the dispatch for `lift report`), `cli.rs` (usage line and help text), `tests/universe_cli.rs`. `route.rs` holds the ride with its view keys and every shot's time and pose; `report.rs` the text report (LB4 adds LK13 and lift.json). `cpe universe lift report` prints the placement verdict, the statics table, the diameter table, the test times and Kiesel's passages; `--full` runs the ignored 160-year scan | LK1–LK3, LK4 without its `lift.json` clauses, LK5, LK6 without its 2–20 px clause, LK7, LK8, LK12's CLI and `uses_lift_extras` parts |
| LB2 | Thin drawer, CPU parts, in parallel with LB1: `cp-render/src/thin/{mod.rs, kernel.rs, layout.rs, tests.rs}`, `thin/wgsl/{thin.wgsl, air.wgsl}`, `src/lib.rs` (`pub mod thin;`), `tests/thin.rs` (LR1–LR9 written, `#[ignore]`); the types of §8.6.3.1's layout | LK9 on synthetic ropes, LK10, uniform and instance layout tests, naga validation of both entry points through the library, `BUILTIN_FILES` completeness unaffected |
| LB3 | Parts and frame integration, after LB1 and LB2: `lift/parts.rs` (box mesher to PackedQuads on each part's own lattice, Legacy up, the anchor's 0.5 m offset), `lift/materials.rs` (the two copies and a lift-only renderer constructor), `lift/frame.rs` (ThinFrame items, hulls and minimum widths, c′, the box self-occlusion span, back-to-front sort, light inputs, the far.y box fallback), `lift/extras.rs` (`LiftExtras`), `universe/frame.rs` (about 35 lines and the private `lift` field of `UniverseScene`) | LK9 over every ride frame and shot, LK11, LK6's 2–20 px clause, LK12's material-table part; part poses equal Heimat ∘ placement within 1e-9 m; c′ and the sort against twins; existing universe CPU tests green (the lead, `check.ps1`) |
| LB4 | Command, probes, report, bench entry: `universe/measure/lift.rs` (session, shots, ride bench, re-record instruments, LK13's rays, negative-control flags; the `#[ignore]` GPU tests of LK12's route and tour hashes and of `measure(name)` against the sampler path), `universe/measure/mod.rs` (module line, a `Session` constructor taking the GPU context, the engine and a renderer), `universe/measure/bench.rs` (`measure_with` and `RideSampler`, which `measure(name)` delegates to), `universe/measure/report.rs` (`header` takes the name as `&str`), `universe/measure/holes.rs` and `universe/measure/hdr.rs` (visibility of `slab`, `first_hit` and `LinearReadback::pack`), `lift/report.rs` (lift.json and LK13), `universe/run.rs` (`lift run`), `.gitignore` | the `lift.json` schema test; LK4's `lift.json` clauses; LK13; every negative-control flag changes the predicted inputs or the override constants it names; a CPU test pins the shared frame-time sequence and the route adapter with a synthetic sampler; the lead re-runs the bench layout test (`tests/universe.rs`) |
| LB5 | GPU: one guarded idle window under L33 (6) and L36 (7)–(8), after E4's own idle runs are recorded, about 2–3 h: LR1–LR9; LG1–LG5, LG7, LG9, LG10 (a), (c), (d), LG11; LN1–LN11 and LN13–LN15; LG8 three times on Vulkan, DX12 reported; LK12's route and tour hash and the comparison of `measure(name)` with the sampler path; the shots and a contact sheet | `lift.json` green, then the owner's first preview |
| LB6 | GPU, optional, only if U22's eclipse lighting line passes on the idle machine: the slab occluder (`universe/light.rs` `calculate_with_occluders`, `lift/frame.rs`) | LG6, LN12, LG8's lighting increment ≤ 0.30 ms |
| LB7 | GPU, optional, after E4 acceptance: the bodies package's far.y decision (L35 (13)); until then LB3's box fallback stays | that decision's identity set within U11's limits; then LS9, LS9s, the ride's end and the counterweight dolly judged by LG4 |
| LB8 | The owner's review of rope colours, diameters (with the counterweight table of §8.6.2.3), strand look and a visibility floor; data only | LK3 on the CPU, LG1–LG4 on the GPU |

The merge after E4 acceptance carries §8.6.7. At the merge the lead repeats LB5's GPU checks once if a file of L35 (16)'s list changed after LB5's base, and runs LG10 (b) only if the merge changed a file under `cp-render/src/voxel`, `shader`, `sky` or `map`. The bounded render entry of L35 (6) is built only if LG8's clamp line fails and the lead assigns it; U11 stays byte-identical.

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
| U9 | body light | cp-render GPU tests on synthetic cubes in slots 0 and 1 | slot-1 face luminance = ρ/π·E·cos θ ± 2 %; planetshine ± 2 %; no sky or ground term on slot ≥ 1; slot 0's own face equals E2's daylight sun within 1/255 at 6 elevations; faces with the sun > 1° below their plane and self-shadowed cuts get 0 direct light, risers included; grazing sun across an edge: adjacent-pixel step across the diagonal ownership plane ≤ 2/255; slot-0 ambient on a night face seen from orbit ≤ 5 % of the day face's; universe inactive: pixel-identical to the same live lighting pass without the universe dispatch |
| U10 | eclipse factor | cp-render GPU test vs the CPU `sun_silhouette_visibility`, including overlapping occluders and face-, edge- and corner-on sources, 30 configurations × 1,000 pixels | geometric factor before umbral glow: mean absolute error ≤ 0.02 after 32 TAA frames; exactly 0 in the umbra and 1 outside the penumbra |
| U11 | E2 and E3 unchanged | E2 showcase (hills 0–7, structures 0–2) and E3 showcase (cube 0–19) from the renderer of the E2/E3 commands, `VoxelRenderer::new_legacy` with its voxel shaders frozen at `d4f65059` (L34), on Vulkan and on DX12, each against references rendered on the same backend from d4f65059; E3 gates after E4 integration, the A9 and A18 suites on `new_legacy`; the hook-carrying `VoxelRenderer::new` at its default draws the same images on every backend and draw path (`cp-render/tests/voxel_pipeline.rs`) (L23) and, on the integrated tree, renders the 31 showcases on Vulkan and on DX12 against the same references (L34 (4)) | ≤ 0.05 % differing pixels (`STREAMING.md:1475`); E3 A1–A19 pass or, if also failing at d4f65059 in the same session, are no worse than that baseline (L15) |
| U12 | positions and sizes | `probe positions`: 6 instants from S, 2 from Kiesel; in the rim band of §6.6 the displayed coverage area from the resolved alpha is reported next to the gated depth silhouette (L32) | bodies ≥ 4 px: silhouette centroid within 1 px of the analytic projection, area within 10 % of the projected reference cube (relief included, A); points: brightest pixel within 0.75 px; in the 1° view every in-frame stellar edge lies within 0.5 px of the independently projected eight-corner hull (pan across the edges if cropped); in full and partial occultations, zero farther-body samples inside the stellar core and all unoccluded samples outside it visible, excluding the 1 px AA band |
| U13 | phases | `probe phases`: Kiesel at 8 phase angles from 120 km in space (42.9 px, inside the rim band of §6.6: the lit fraction and face ratios with the rim weight forced to 0 are reported next to the gated values, L32); Thalassa in a 1° view at greatest elongation (its lit fraction is gated; its face pair is reported, not gated, because U13's face ratios are Kiesel's, L37) | Kiesel's lit fraction within ±0.05 of the analytic Lambert cube; visible face luminance ratios within 10 %; Thalassa 0.5 ± 0.08 |
| U14 | eclipses | `probe eclipse` at the first solar and the first lunar eclipse after t = 0; the lunar criterion is sampled while Kiesel's centre lies in the umbra (L26) | from 60 km: umbra centroid within 3 % of the umbra width of the §3.7 polygon-shadow prediction at that tick, area within 15 % of its predicted area; on the ground at the umbra centre: direct light ≤ 5 % of uneclipsed and sky-layer sun ≤ 1/255; lunar: Kiesel's mean luminance ≤ 10 % of uneclipsed |
| U15 | hand-over brightness | `probe handover`: Kiesel, Thalassa and Glacia receding from 8 px to 1 px over 300 frames; and the terrain↔cube↔point chain (L32): the same bodies from 128 px to 1 px over 699 frames at 45° and 60° phase, and at 45° with a lateral drift of 0.3 px per frame over all 699 frames (about 209 px; the read-back window follows the body, and the reference uses each frame's actual phase), and, reported but not gated, Thalassa's chain at 120° phase from the eye azimuth about the sun direction, in 5° steps, with the largest `lambert_cube_flux` (§6.6, L37), each with a square aperture over the projected bounding sphere (+2 px, at least 18 px) or the point profile less the median of a 2 px ring outside it; in the chain the Lambert cube reference integrates each visible face's exact solid angle from the eye (it tends to `lambert_cube_flux` as the body recedes), and the far-field value is reported next to it | in every pass: integrated flux within ±15 % of `lambert_cube_flux` (in the chain its exact near-field form) in every frame; frame-to-frame change ≤ 3 % |
| U16 | no shimmer; day and night | `probe shimmer` on `night` from §8.3's night view (still, and panning about the camera's vertical axis at 0.3 px per frame at the image centre) at the start of the `night` route (tick 214,800, the night start of L33) and at the darkest instant of the §8.3 night that contains it (the sun below −20° and Kiesel down for the tick and the 600 after it; least reflector illuminance; L33 (1)); judged on the integrated tree after L32 (10), round 3 red on record (L36 (1)); star count and pan at the darkest instant, still at both instants (the larger counts); every 5 × 5 sum less 25 × the median of its 17–20 px ring; every gated sum and every sum O-U16-T decides on also divided frame by frame by the field factor (1 + r²/f²)^1.5 at the tracked position, classes decided on undivided sums (L36 (3)); complete tracks classed by T, codes and mean signal (L33 (2)): occluded (reported; U16 is judged only after O-U16-T on flux-normalised values, L33 (5), L36 (4)), resolved (the shot decoded to linear light), faint or clipped (the composite input before AgX); a track with another drawn star, point or body hull less than 5 px away in x and in y in any pan frame is crowded, and its pan is reported, not gated (L36 (2)); with fewer than 10 uncrowded resolved tracks, or uncrowded resolved and faint or clipped tracks together fewer than half of the complete star tracks, the pan is not measurable and U16 fails; planetary points with ≥ 8 codes on/off (the larger of the luminance step and the largest channel step) at both instants, their still gated and their pan gated unless crowded, at least one uncrowded at the night start (L33 (4), L36 (2), (6)); reported: raw shot sums, 9 × 9 ring values, L33's undivided values and the field factor's own scatter, the isolated linear signal, per-class sizes and worst tracks, every track with its nearest drawn source and its crowding, the night start's count and pan; shots at noon and at the first −20° crossing with Kiesel down, planets up or not; the moonlit sky colour comes from Kiesel only (§6.5, L25) | still: star pixel temporal std ≤ 1/255 over 32 frames; pan: per-star 5 × 5 summed std/mean ≤ 2 %; points the same; night: zenith radiance before pre-exposure ≤ 1e-8 lighting units and ≥ 300 stars detected (A); noon: 0 stars detected |
| U17 | fly there without loading | real-time `kiesel` and `thalassa`; Deterministic replays with `--check`; `probe holes`: the enclosed background pixels of the threshold are cracks, enclosed pixels whose ray hits occupied voxel data of a drawn body at full resolution; enclosed pixels with a free ray are apertures, reported separately next to the raw enclosed count (L19) | exactly one Settle (scene start); P99 frame < 16.6 ms, no frame > 20 ms; 0 magenta and 0 enclosed background pixels; `validate()` clean every frame; resident ≤ 5,500 and in-frustum ≤ 1,400 every frame; `budget_limited` ≤ 2 %; 0 sink refusals; lag share P99 ≤ 1 %, max ≤ 3 % (E3 A4 definition over all drawn grids, displayed view, `STREAMING.md:1461`); `e_eye` ≤ 1.5; refine latency P99 ≤ 250 ms, max ≤ 500 ms; 0 undeclared TAA cuts; 0 instant LOD switches |
| U18 | patched-conic transfer | `transfer` with `--check`; enclosed pixels classified into cracks and apertures as in U17 (L19) | U17's seamless conditions; hand-over at `next_event`'s tick with a jump ≤ 1e-6 m and ≤ 1e-9 m/s; capture periapsis in [7.5, 10] km (relaxation to [7.0, 11.0] km recorded, R17); landing reached |
| U19 | map zoom | real-time `zoom`; the image change of a frame is the residual after reprojecting each pixel into the previous frame with the observed camera motion and the pixel's scene depth (L27): the depth buffer where geometry wrote it; otherwise the known distance of the element drawn there without depth (map lines, markers and labels, the sun, catalogue stars), for an atmosphere's limb glow the depth of the nearest body geometry within 24 px, and infinity for content of unknown depth (where an anti-aliased edge or a glow may show the element or the background beside it, both depths are tried); counted on the pixels visible in both frames: a channel more than 48 codes outside the range of the previous frame's pixels around the reprojected position (L20); reported next to it and not gated: the raw RGB change at the same pixel, the residual with the depth buffer only (every pixel without geometry at infinity) and the disoccluded pixels | 2 m → 2e21 m → 2 m; 0 TAA resets; 0 instant LOD switches; every F change rebased; in 99 % of frames ≤ 1 % of pixels change by > 48/255; every representation band of §7.2 present at 7 checkpoints; P99 < 16.6 ms, no frame > 20 ms; no NaN or ∞ pixel; orbit lines ≤ 1 px from the analytic ellipses; the home star ≤ 1 px from its catalogue projection at 1 kpc and 30 kpc |
| U20 | telescope | real-time `telescope` with `Streamer::drawn` inspection | drawn level at the view centre ≤ 5 (3.5°), ≤ 4 (2°), ≤ 1 (0.25°) within 3 s of an eyepiece change; `e_eye` ≤ 1.5; caps hold; P99 < 16.6 ms, no frame > 20 ms; tracking error ≤ 5 px over 30 s; Kiesel pixels temporal std ≤ 2/255 over 32 tracking frames; after closing: Primary lag share ≤ 1 % within 1 s and ≥ 90 % of its resident chunks kept |
| U21 | frame switches | `probe switch` on `kiesel` and `thalassa`; the image criterion uses the raw images; a switch above it still counts as clean when a second history with that switch held fixed renders byte-identical images before, during and after the event (L18); both histories are reported | every change of F, N and the camera's scene: 0 TAA resets, 0 instant LOD switches, image change ≤ 2 × the median of the 10 previous frames; drawn non-subject bodies ≥ 16 px move ≤ 0.05 px per frame in render space (analytic, ×1 routes) |
| U22 | budgets | bench `universe` object; lighting against a universe-inactive replay of the same frames; the resources pose draws a far body and fails without its timestamp or allocator report (L32); every time line, GPU and CPU, only from guarded runs on an idle machine: per route, the first three valid paced Vulkan runs of the integrated tree's code state submitted for acceptance, each within every line the route carries, the largest reported (L32 (8), L33 (6), L36 (10)); every route carries these time lines: the lighting lines of each group with requested frames, `overlay_3d`, the E4 frame-thread CPU, selection, start-up and `far_terrain`, `night` also `sky_layer` and `zoom` also the galaxy line; each GPU line is the report's `p99_all` over its frame set (L37); validity from the guard log of `pair/gpu-run.ps1` under rule `L36 (7)` (`System`'s copy-engine time counts as the bench from the second run sample through the closing sample, `dwm.exe` stays excluded, `csrss` and every other process count as foreign, and a closing sample after the exit enters the verdict) and the machine-wide GPU lock (L36 (8)); the composite pass's P50/P99 of the same report reported next to `sky_layer` (L33 (6)); unguarded reports are records | `sky_layer` P99 ≤ 0.25 ms (`night`); `far_terrain` P99 ≤ 0.30 ms over the frames that draw it (every route; a run without such a frame is not measurable; L32, L37); galaxy ray march ≤ 0.6 ms; lighting +0.20 ms (+0.35 ms in eclipse frames); `overlay_3d` ≤ 0.10 ms; E4 frame-thread CPU P99 ≤ 0.5 ms; selection P99 ≤ 0.5 ms with 8 grids (E3 A6); start-up ≤ 3 s off the frame thread (A); VRAM < 3 GB; E4 GPU resources ≤ 96 MB; base caches as configured (443.5 MiB); pipelines < 64 |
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
  re-prepared chunk (L32), and every body's faces at load and after a settle that refines Heimat
  equal to the photometer's reference world (L37);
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

## 14. Lead decisions (L1–L9 on 2026-11-28, L10–L12 on 2026-11-30, L13 on 2026-12-01; later entries dated where they state it; the latest is L39)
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
- **L23 accepted:** E2/E3 commands build `VoxelRenderer::new_legacy`, U11 certifies that renderer, and the per-backend test covers the hook-carrying renderer at default. Before E4 acceptance: the A9 and A18 suites build `new_legacy` too, and U11 also runs on DX12 against DX12 references rendered from `d4f65059`. Amend U11's method text and I14. L34 replaces the legacy library of L23's description: `new_legacy` compiles the voxel shaders frozen at `d4f65059`.
- **L24 accepted;** amend §10.2 ("pad/resample" and "layer base" give way to the packed atlas).
- **L25 decided:** (1) option (a). The moonlit sky uses Kiesel only, as §6.5 specifies; planets light terrain but not the sky colour. The roughly 200-fold drop at the −20° crossing must be explained in MESSLAUF.md before U16 counts. (2) The pan gate measures the shot, decoded to linear light; a local background subtraction around each star is allowed. The isolated linear signal stays a diagnostic. L33 (2) refines (2): resolved tracks are gated on the shot, faint or clipped tracks on the composite input, occluded tracks are reported until O-U16-T decides. L36 (2) and (3) refine it again: the pans of crowded tracks are reported, not gated, and every gated sum is divided by the field factor of its tracked position; classes stay decided on undivided sums. (3) The pan uses §8.3's original night view, not the near-zenith one, and pans about the camera's vertical axis at 0.3 px per frame.
- **U14:** the umbra criterion is sampled while Kiesel's centre lies in the umbra.

**L27 – U19's depth (the lead, 2026-12-05).** L20's "observed depth" is each pixel's scene depth: the depth buffer where geometry wrote it; otherwise the known distance of the drawn element (map lines, markers and labels, the sun, catalogue stars). An atmosphere's limb glow takes the depth of the nearest body geometry within 24 px. Content of unknown depth counts at infinity. `acceptance.json` reports three U19 values: the raw RGB change, the residual with the depth buffer only, and the gated residual with scene depth. Only the last is gated, with L20's unchanged numbers. At the earlier instant (2,975 s) Kiesel's centre still received 0.973 % of the direct sunlight, so that sample measured the entry, not the umbra.

**L28 – the system file's tint once the roots exist (the lead, 2026-12-05).** D19 makes the measured per-face albedo (`BodyAlbedo`: the root meshes' material colour times their ground-map tint) the colour and flux of points and of the hand-over; the system file's `albedo` and `tint` serve only until the roots exist. §6.4's point flux is therefore `lambert_cube_flux(BodyAlbedo)` without a second `tint` factor, and before the roots exist `BodyAlbedo` is `albedo · tint` on every face. U15's reference flux and the far-body representation of L17 use the same `BodyAlbedo`, so resolved terrain, the prefiltered far body and the point share one flux (§6.6, I10). Reason: the bodies package measured Thalassa 1.53 to 1.65 times brighter than its reference flux between 32 and 10 px, because the point and the reference carried the system tint (luminance 0.47) a second time while the terrain light did not. Thresholds unchanged.

**L29 – keep the level-0 crack oracle (lead, 2026-12-17).** L19 stays in force for U17
and U18. A miss against level 0 still counts even where a ray misses the displayed mesh, too.
The displayed-level count is a diagnostic only. Address undercoverage in the E4 render source
for distant terrain and water. Keep level 0, tree detail, the D19 roots, E3, simulation queries
and stored generator identities unchanged. Give the render snapshot its own mesh cache key and
use the same source in the forecast. Recorded rays are regression cases. Only a new full check
of Kiesel, Thalassa and transfer, followed by the holes report and acceptance, can clear the gates.
The cover lifts the sea with the land, so from level 4 on a water top stands up to a whole cell too
high. The renderer moves it down to the sea level, by less than a cell, for the render frame's body
only and not within a cell of an edge of the body (`water_drop` in `gbuffer.wgsl`, U17); levels 1 to 3
keep the half-cell rule. The lowered water stays visible to an eye below its lattice plane if the body has the
covered-sea flag (`VoxelScene::set_object_covered_sea`). Without it the cull goes by the plane, and the
renderer draws the E3 images as before (U11, I14). On level 4, where the far canopy takes over from the tree meshes, the canopy
is raised as well, to at least 4 m above the ground before the lift.
The highest ground in a cell only decides how high the cell stands. Whether it is land, beach or sea, and what
lies on top, follows the level's own surface at the cell's centre, as on the point sampled levels: until
20 December the highest ground decided that as well, so every cell that a shore touches became land (13 to 25 %
of Heimat's faces on levels 8 and 9), coasts frayed and beaches turned to grass. A sea cell covers the ground
that rises out of it below the cell's top with its water. Ground above that top still makes the cell land.
`far_coasts_follow_the_fine_world` (cp-worldgen) compares the far levels with the level-0 sea and beaches.
A covered cell shows its lattice plane as it is, and Heimat's lattice (centre 1365) is uneven: its
first plane stands 171 m above a positive face, but 85 m (level 8) or 341 m (level 9) above a
negative one, which moved U12's pose 6 from 0.82 to 1.20 px: the cover had turned U12 (at most 1 px)
red. The mirror of the far levels fixes that (0.86 px in the CPU test; the probe is still to run).
Levels 8 and 9 of a covered body therefore draw every plane above a negative face `(2 · o) mod 2^L` m further in, where the positive
faces have theirs, and the render source fills its cells for the planes as drawn
(`cp_worldgen::FarMirror`, `VoxelScene::set_object_far_mirror`). The lift itself stays: 30 of the 63
cracks recorded on the transfer of 7 December are Heimat's at 103 to 139 km, U12's own distance.
**For `cube_land` (E6, 2026-12-20)** the cover comes from the level's own samples with a guard instead of fine
probes (`GELAENDE.md` §3.2; package 2a settles the rule), the covered source keeps a cache identity of its own, and the
renderer lowers only blocks marked as sea: rivers and lakes keep their height. For `cube_hills` everything above holds unchanged.

**L30 – U16 on planet-lit nights (the lead, 2026-12-05).** On §8.3's night, Glacia (29.7° from the zenith) and Zephyr light the ground, and the exposure meters their light: E_eff ≈ 2.89 × 10⁻⁵, P = 14,607. Without reflecting bodies above the horizon P is about 3.7 × 10⁶, 256 times higher (6 magnitudes). The 245 confirmed stars against 300, and the pan signal near the 8-code detection floor, therefore measure a bright planet-lit night, not the star rendering. Decisions:
- (1) E_eff counts every reflecting body above the horizon, planets included (§6.5 amended). An eye adapts to all the light it sees; metering only the moon would blow out ground lit by Glacia. L26 (1) keeps the sky colour to Kiesel; that is unchanged.
- (2) U16's star count and pan are measured at the darkest instant of the same §8.3 night: the tick between the −20° crossing and the next sunrise where E_eff from reflecting bodies is smallest, with Kiesel down. The probe searches it deterministically and reports it. It also reports the star count and pan at the night start next to the gated values. The zenith stays at the −20° crossing (L25, L26). The route, camera and pan rate stay.
- (3) The planetary point's pan gates the raw 5 × 5 shot sum, or a background taken outside its 16 px glare (for example from the point-off replay). The 9 × 9 ring value stays a diagnostic.

Thresholds unchanged. (2) and (3) are replaced by L33 (1), (2) and (4).

**L31 – `cpe universe tour` (the lead, 2026-12-05).** The planet tour extends §8.1's frozen command set with `cpe universe tour [--bodies key,…] [--out DIR]` (`UniverseArgs::Tour`). It changes no gate, measurement, route or showcase camera, and its images are not acceptance evidence. Its default folder `tour/` is ignored by git.

**L32 – the bodies package: D19, far-body representation, occlusion, layout, targets, budget, the I10 gate (the lead, 2026-12-06).** Two independent verifications of the bodies package (rounds 2 and 3) reproduced the builder's numbers from its code and logs; an adversarial check of this decision against the code corrected its first draft. Amended in §1.1, §2.1, §2.2 (I7–I10), §2.3, §5.3, §5.5, §6.1–§6.4, §6.6–§6.8, §7.2, §8.4, §9 (U12, U13, U15, U22), §10.1, §10.2 (H-F1, H-F2) and `ARCHITEKTUR.md` §5.3, §7 and §8; two further adversarial rounds checked the revision (the third corrected the scope of the rim clip in front of a farther body). Where a rule above or L28 says "once the roots exist", read "once all eight root chunks have contributed", which happens at load (§5.5, L37). Items the closing list names as open describe the next round; the rest describe round 3 (`ed204040`). Decisions:
- (1) **D19 counts the visible surface (§5.5).** Per body face and root-cell column only the outermost quad facing that face counts, with its own face material. Reason: "every root-level mesh" also counted buried outward faces. On Thalassa the sea floor under water raised the luminance of the three visible faces from 0.1512/0.1658/0.1635 (first-hit control; the G-buffer agrees within 0.4 %) to 0.2041/0.2124/0.2101, so its point, cube, reference flux and reflected light were about 32 % too bright (the visible surface is 0.76 of the old mean) and I10 failed with a deficit of 20.5–21.3 %. A CPU test holds D19 within 1 % of the first-hit control, with a fluid-over-floor column, a canopy-over-ground column and a re-prepared chunk. Round 3 still sums every regular outward quad of every root layer, classified and tinted at the quad centre and weighted by quad area, recomputes the means on every call and falls back per face; the visible-surface rule of §5.5, its CPU test, the cache and the switch after all eight roots (void roots included) are changes of the next round. Round 4 built them, and L37 moves the switch to load (§5.5).
- (2) **Far-body representation (§6.6).** Terrain hands over to the analytic cube across 20 → 10 px of edge-on size after TAA, faded out near the sun's disc. Shading stays per terrain pixel with L17's footprint prefilter (`far.y`, complete at 137 px). From one to two root cells per pixel only the material albedo blends towards the D19 face colour (`far.w`). From two pixels per root cell to one the rim coverage is normalised to the projected reference hull, and it stays normalised down to 10 px; this clips all silhouette relief to the reference cube, whatever its height (A; Kiesel: rim 84 → 42 px, material 42 → 21 px; the lead checks Kiesel seen from Heimat at about 45 px, where the rim weight is 0.985 and `far.w` is 0). The clip applies against the sky only: in front of a farther drawn body's disc k keeps its relief outside its hull (§6.6), because `far_terrain` cannot restore the terrain behind it (round 3 opens a strip of sky there, up to 2.5 px for Kiesel in front of Heimat's disc). L26 applies: in the rim band U12 keeps gating the depth silhouette (relief included) and also reports the displayed coverage area; U13's Kiesel pose (42.9 px) lies in the band, so U13 also reports its lit fraction and face ratios with the rim weight forced to 0, next to the gated values. Slot 0 uses `far.y`, `far.w` and the rim weight at orbital distance (§6.2), so a body leaving slot 0 shows no step (round 3: reference-normalised steps of at most 0.62 % between 62 and 74 px, against raw steps of 11–53 % at 65.2 px before). The round-2 variant that replaced the whole shaded radiance by the face mean stays rejected.
- (3) **The cube and the point carry sunlight only.** Planetshine, emission and own haze reach the terrain but end across 20 → 10 px instead of 4 → 2 px (I8 amended; A until E5): below 10 px a body shows no planetshine and no emissive glow to the naked eye (Ignis's lava, at most 5.4 px from Heimat; the telescope resolves it). At the gated phases Thalassa is expected to lose about 5–7 % across the band from its haze, inside I10; near inferior conjunction (phase ≥ 116°), the only naked-eye crossing of the band from Heimat, its haze-lit crescent dims by more, which a reported 120° pass shows. A cube and a point that carry planetshine, haze and the visible surface's emission are an E5 item.
- (4) **Occlusion (§6.6).** A nearer body k transmits what lies behind it by `T_k = (1 − w_k)·t_k + w_k·(1 − A_k)`, `w_k = 1 − (1 − far.x)·(1 − rim.x)`, with `A_k` faded by the geometry weight in the 4 → 2 px band; `far_terrain` writes the camera-cloud transmission times `T_k` as alpha on every pixel it assigns to k, at every weight including `far.x` = 1, and multiplies the `T_j` of other bodies' overlapping hulls in, so the sky and farther faces both see the product of all nearer `T_k`. Reason: round 3 multiplies k's terrain and hull terms, so a farther cube leaks through k's opaque disc with `w(1 − w)` of its radiance, up to 25 %; at `far.x` = 1 it keeps the terrain's alpha, so relief outside the hull still hides stars; and its HDR alpha takes the minimum of overlapping hulls. A GPU test sets w through `far.x` and through `rim.x` separately, at 0.25, 0.5 and 0.75, at full and at half hull coverage over k's opaque terrain (expected `T_k` = 0 and w/2), once with both at 0.5 (expected 0.375 at half coverage), and two overlapping nearer hulls at half coverage each, both with `far.x` = 1 (so `T` = 0.5 each; expected 0.25 for a farther face and for a star behind them; k's own hull is never applied on top of its `T_k`).
- (5) **Point depth and visibility (§6.4).** `0.1/d`; in the mixed point/geometry band (0 < point weight < 1) of slots ≥ 1 the sky splat uses the back of the bounding sphere, `0.1/(d + √3·R)`, and the far-body pass adds `max(0, 1 − cloud alpha − T)` of the point's profile on the body's own receiver pixels. The point and the cube use the per-face stellar visibility `v_f`.
- (6) **Layout (§6.7).** `LightRecord.far` at byte 176 and `rim` at byte 192 (x: the rim weight, moved out of `face_albedo[k][0].w`; y: 1 while the body's geometry is drawn, the flag with which a farther body counts for the clip against the sky only of (2), since `far.x` = 0 cannot tell a drawn body from a point or one behind the sun, L37; z–w reserved), `far_faces` at 4864 and `face_albedo` at 6400 of `UniverseData`; 16 reserved vectors remain and the block stays 8,192 B. `far_body.wgsl` is registered in cp-render's `BUILTIN_FILES`; 35 pipelines with E4.
- (7) **Targets and `ExtrasContext` (§6.1, §6.7).** One `Depth32Float` target serves the lighting mask before TAA and `far_terrain`'s receiver depth after TAA (8,294,400 B at 1080p, cleared for each use, never read across frames); the E4 overdraw debug view uses the velocity target after TAA. On `far_terrain` frames `ExtrasContext.depth` and `resolved` are that pass's outputs and composite reads its HDR target; `record_after_lighting` gets the unswapped views (round 3 passes the swapped ones before they are written). With a far body drawn, E4's extra GPU allocations measure 93,348,880 B against 96,000,000 B.
- (8) **Budget (§6.8).** `far_terrain` is a pass the contract did not foresee and gets its own line: ≤ 0.30 ms GPU P99 over the frames that draw it, on `night` and `eclipse`, charged to the 2.0 ms named reserve. Counting it inside `sky_layer`'s 0.25 ms is rejected: on the shared GPU `far_terrain` read P50/P99 0.285/0.753 ms on `night` and 0.151/0.336 ms on `eclipse` (minima 0.21 and 0.09 ms) while `sky_layer` read P99 0.428 ms against its 0.25 ms. The 0.30 ms line is a target that round 3 does not meet. It is provisional until measured on an idle machine after the neighbourhood search is limited to the projected hull region, widened by the body's projected relief bound and a TAA-ghost margin (so that terrain outside the hull is still removed whatever its height; round 3's region, the hull box ± 2 px, is narrower than Kiesel's 3.7 root cells of relief at s = n). That measurement confirms or lowers the line; it is never raised, and a pass above it is changed, not the line. In game the reserve then carries 0.25 + 0.30 + 0.10 ms. U22's time lines are judged on an idle machine. The resources pose must draw a far body and fail without its timestamp or allocator report; the evaluator gates `far_terrain_drawn` and the new line. L37 gates the line on every route U22 reads; its guarded triples are the idle measurement above, and L37 does not lower the line.
- (9) **I10 is gated in U15 for the whole chain.** U15's 8 → 1 px window no longer reaches the terrain, because the cube carries all light below 10 px. U15 therefore also gates the chain from 128 px to 1 px over 699 frames at 45° and 60° and in a pass with a lateral drift of 0.3 px per frame over all 699 frames (about 209 px, so the 20 → 10 px and 4 → 2 px bands are crossed off-centre; the read-back window follows the body and the reference uses each frame's actual phase; round 3 drifts from 26 px and stops at 48 px of offset), with U15's limits in every pass. A Thalassa pass at 120° is reported, not gated (3). The aperture is square, its half-width the projected bounding-sphere radius + 2 px (at least 18 px, covering the point profile and its glare), less the median of a 2 px ring outside it. In the chain the reference integrates each visible face's exact solid angle from the eye at every size, so it tends to `lambert_cube_flux` as the body recedes and has no switch (the far-field formula alone is off by about 2 points at 128 px, which measures the reference, not the rendering, L26); the far-field value is reported next to it. The prefilter band 546 → 137 px lies above the gated range (A). Ignis is not added: the cube does not carry its emission (3).
- (10) **L28 extends** to moonlight, planetshine, the shine source and the exposure field: all read the D19 faces once all eight root chunks have contributed, at load (§5.5, L37); until then (a root whose build failed at load), `albedo · tint`. A body without a voxel world keeps `albedo · tint` for its reflected light (round 3 gives it zero; none exists in the home system).

Thresholds unchanged. Open after round 3: (1) whole (hence Thalassa's I10); the rim-band reports of (2) (U12's displayed coverage, U13 with the rim weight forced to 0) and the clip against the sky only; the occlusion fix of (4); the rim lane of (6); the unswapped views of (7); the hull-region search and the gate of (8); the chain probe of (9) (exact near-field reference, drift over all frames, the 120° pass) and the U15 gate; the fallback of (10); the paired lighting delta (+0.37/+0.91 ms night, +2.69/+1.88 ms eclipse route against +0.20/+0.35 ms; an A/B against the round-2 state isolates the slot-0 share); and `far_terrain`'s time on an idle machine. L37 records what round 4 closed.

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
- (5) **Rendering.** No change is ordered. AgX and the fixed dither stay in `composite()` (shared with E2/E3 until L34 (3)); the splat keeps σ = 0.6 px and the per-pixel T of §6.4. Not adopted in E4: a wider splat (σ 0.8 halves a floor star's displayed light); a display-space splat (it needs an E4 composite path and a 16.6 MB target against 2.65 MB of headroom, L32 (7)); an E4-only dither (still far above 2 % at the floor); a per-star cloud transmission (the sky pipelines would need the frame and cloud inputs that `far_body.wgsl` binds for the far-cube faces of the same pass, and its geometry mask contradicts §6.4's fractional edge weight). Pixel-integrated tone mapping of point sources is left to E5's post chain. O-U16-T: for the five worst class (a) tracks the builder reports the per-frame T at the star's tracked position and over the aperture, and repeats their pan once with the clock held; the probe also reports the largest T-undone scatter over all class (a) tracks whose aperture keeps T > 0 in all 64 frames. U16 is not judged before O-U16-T is recorded in MESSLAUF. If that T-undone value exceeds 2 %, the scatter arises inside the sky pass: a defect of the sky package, fixed there, and class (a) joins the gate on the composite input. Otherwise, if the clock-held repeat of the five worst tracks stays ≤ 2 % in the composite input, the scatter is the stars' drift against the ground-fixed clouds and class (a) stays reported (E7's world-anchored clouds must offer a transmission query per point source). Otherwise the lead decides before U16 is judged; the scatter does not pass to E7 by default.
- (6) **U22, `sky_layer`.** The 0.25 ms P99 stands. It is judged on `universe.gpu_ms.sky_layer.p99_all` of the paced Vulkan `night` bench of the integrated E4 tree, on an idle machine: no other build, test, bench or GPU client for the whole run. The run starts through `engine/docs/bench/e4/pair/gpu-run.ps1`. Its guard samples once per second from 30 s before the bench process starts until it exits (the generation samples and the lighting replay included). A run is void if and only if a sample shows a cargo, rustc, clippy-driver, link or cl process; another cpe, test or bench process of this project; or more than 3 % (A) summed GPU-engine utilisation of all processes other than the bench and `dwm.exe`. The script computes this verdict and writes it with the samples into the log before it publishes the report; nobody else voids a run, and these numbers are fixed here. A void run is repeated. The log and a GPU clock trace are committed next to the report, and the bench report records the wall-clock time of every route frame's submission so the trace maps to frames (§8.4). No frame is dropped from a valid run and no power state is excluded. The first three valid runs of the code state submitted for acceptance count, and each must be ≤ 0.25 ms; the largest is the reported value. Every started attempt of every code state, valid or void, is listed in MESSLAUF with its log; a code state whose triple failed stays listed with its three values, and a later code state gets a new triple only if its change is named in MESSLAUF with the measured effect it was made for, not as a repeat of the same code. If the rule voids three attempts in a row on a machine the lead considers idle, the lead fixes a new threshold before any further result is read. The composite pass's P50 and P99 from the same report are reported next to `sky_layer`, not gated. The committed `e4-night.json` (P99 0.985 ms) is a record, not acceptance evidence. Interleaved pairs and the clear, transmission and panorama controls stay development diagnostics. DX12 is measured by the same procedure and reported; a DX12 P99 above 0.25 ms on the idle machine is the open point O-U22-DX12. If the three idle Vulkan runs do not all pass, U22 stays red: the sky package may first skip writes where T = 0 (image-identical, because the target is cleared); beyond that the remedy is to fold the glow and the T read into an E4 composite entry, which the lead assigns because it touches `voxel/renderer.rs` (U11 stays byte-identical). A P99 restricted to one power state may be proposed only with a per-frame clock trace of an over-budget idle run, and needs a new decision. The same guard and validity rule apply to every U22 time line judged on an idle machine (L32 (8)).

Thresholds unchanged. Open: the search, classes, reports and evaluator of (1)–(4) (the sky package's round 3); O-U16-T; the guard of (6), the per-frame wall stamps in the paced bench, and the idle runs, including L32 (8)'s idle `far_terrain` measurement, which counts only under that guard: the guard so far exists only on the sky branch, so both lines are measured on the integrated tree after it has landed. (5) and (6) are read with L34 (3). L36 amends (2), (4), (5) and (6) after round 3's GPU measurement and sets aside (2)'s last sentence for these items (L36 (1)); round 3 stays red on record.

**L34 – the legacy shader freeze (the lead, 2026-12-06).** The U11 package (`d9c76218`) gives `VoxelRenderer::new_legacy` its own frozen shader set: the seven voxel modules and their includes come from 16 files frozen at `d4f65059` under `cp-render/src/shader/legacy/`, pinned by `legacy_modules_match_the_expanded_l15_sources` (FNV-1a of the expanded sources). With it all 31 U11 images are byte-identical with the L15 references on Vulkan and on DX12. DX12 had 21 of 31 byte-identical and 29 of 31 within U11's limits, because E4 edits of the shared voxel shaders changed the HLSL that FXC compiles (18 of the renderer's 25 HLSL texts differed; `fs_lighting`, with the new mirror branch, grew from 77,938 to 159,956 B); freezing only the lighting module already made the two failing views, cube 02 and 14, exact. An independent review reproduced 31 of 31 on both backends with zero differing pixels and compared the 16 files byte for byte with `d4f65059`. Decisions:
- (1) **Accepted.** U11 certifies the frozen legacy shader set together with the Rust-side legacy pipelines, the overlay, streaming and world generation; L23's description and I14 are read with it. The frozen files are never edited; a deliberate change of the E2/E3 look needs a new L15 reference and a lead decision.
- (2) **The UI overlay** (`overlay.wgsl` with `common/color.wgsl`) stays shared and live; both files are unchanged since `d4f65059`, and its two HLSL stages are among the 27 identical texts. It draws the labels of the three E2 structures views, so a change there must leave all 31 U11 images byte-identical, or the overlay gets frozen copies as well.
- (3) **E2/E3 and E4 no longer share the composite shader, AgX or the output dither:** E2/E3 compile the frozen `fs_composite` and `common/agx.wgsl`, E4 the live `composite()`. An E4-only change of the live composite's WGSL no longer reaches U11; the composite's Rust side (its bind-group layout and pipeline in `voxel/pipelines.rs`, `GpuFrame`, `voxel/renderer.rs`) is still shared with `new_legacy`. L33 (5) and (6) were written before the freeze; their other reasons stand (a wider splat halves a floor star's light, a display-space splat needs a 16.6 MB target, an E4 dither alone stays far above 2 % at the floor, a per-star cloud transmission contradicts §6.4's fractional edge weight), and L33 (6)'s remedy, an E4 composite entry, leaves the frozen set untouched but must keep U11 byte-identical through that shared Rust side, as L33 (6) says.
- (4) **I14 for `VoxelRenderer::new` at its default.** The builder's DX12 data suggest that the hook-carrying renderer still differs from E3 on DX12 water views (freezing only the lighting module made cube 02 and 14 exact); that predates the freeze. Since the freeze no check renders a U11 scene through the live voxel shaders on any backend: U11 renders `new_legacy`, and the 64 × 48 per-backend test draws no cube body, so E3's sea path is never exercised. Before E4 acceptance, on the integrated E4 tree, the 31 U11 showcases are rendered through `new` at its default on Vulkan and on DX12 and compared with the same backend's references within U11's limits (L15); byte identity is reported. If one fails, `new`'s inactive lighting path compiles the frozen lighting module (U22's lighting lines then measure against that pass) and the comparison is repeated; if one still fails, the lead decides before E4 acceptance (`new`'s G-buffer and TAA differ from E3's as well: four targets, the live `ground_address`, `fs_taa_frame`).
- (5) **Follow-ups** of the U11 package, not blocking: the CPU layout and constant tests run over both libraries; `new_legacy` gets a debug-view set without the E4 views; the line-ending, final-newline and directory checks cover `shader/legacy`; the HLSL and FXC comparison driver is committed with the hashes of the 27 HLSL texts; `u11-baseline.ps1` writes a manifest per backend that gate 11 records; `u11_inactive_showcases` refuses debug builds; gate 11 reports a missing DX12 adapter as not measurable; reasons for missing references use relative paths; a unit test checks that `new_legacy` selects the frozen library; `u11_inactive_showcases` removes `CP_DXC`; the FXC version and flags are recorded with the HLSL hashes.

Thresholds unchanged.

**L35 – the space-elevator test scene (the lead, 2026-12-06).** The owner asked for a new test, a space elevator ("Weltraumlift"): something fixed to a very long rope, with a stone slab in the air, and asked for a real rope rather than a column of blocks; a reference picture of a deck hung from diagonal ropes serves as an idea only. Two read-only fact-finding runs and three independent designs were judged and merged; four adversarial checks (code, contract, mathematics, measurement) corrected the merge, and a further check in five parts (mathematics, physics, code, contract, owner fit and builder completeness) corrected this entry, and two re-checks (numbers and physics; code and contract) corrected its revision. Statics, pixel sizes and Kiesel's crossings were recomputed from `cp-universe/src/gravity.rs:304-311, 393-418` and `home.toml`, the deck's oscillation modes from its cells and legs; the render facts were read in code. Like L31's tour, the scene is opt-in and its results are not acceptance evidence. It changes no planet data, generator output, route, probe, showcase, gate, evaluator or E2/E3 image, and nothing in it binds E4 work. It is not E4 scope: this entry, §8.6, the §14 heading and the `Tour` lines of §8.1's Rust block are recorded now; the other amendments named below apply with the merge after E4 acceptance, and the physics items of (17) are proposals for P2 and P4. Decisions:
- (1) **Place.** The lift stands on the +Z face-centre axis (body x = y = 0). Only on a face-centre axis is a straight line both the face normal and the local up at every height, and only the four equatorial ones have a synchronous radius; the spin axis is +Y. At S, up to 4,096 m off-centre, a straight tether would be 8.3° off vertical at 7.7 km.
  - The ground under the 25 × 25 m anchor is read at load from the unclamped surface height (`World::ground` clamps to sea level). Water is allowed: the anchor then reaches the floor.
  - If a landmark, a tree trunk or a crown meets the anchor, or that ground lies above 160 m, the lift moves to the next equatorial face centre (−Z, +X, −X).
  - If all four fail, the face with the fewest obstructed cells is used, with crowns accepted but never a landmark. Otherwise the lead decides.
  - The report names the face.
- (2) **Parts.** From the ground up:
  - **Anchor:** a stepped stone anchor. It is 25 × 25 m from 4 m below its lowest ground to 12 m above its highest, with a 13 × 13 × 8 m step and a 5 × 5 × 4 m basalt socket. It sits on a lattice offset by 0.5 m, so no face is coplanar with a terrain voxel face, and a 60 m skirt below hides gaps against coarse terrain.
  - **Lower tether:** runs through a 4 × 4 m shaft in the deck to the node.
  - **Deck:** 32 × 32 × 2 m of stone, its top 960 m above the reference surface (body z = 21,440 m), with a 1 m parapet and eight 2 m basalt bollards.
  - **Legs:** eight, from the bollard tops to a 4 m basalt node at 1,005–1,009 m. Their lines meet at h 1,009.78 m, just above the node.
  - **Upper tether:** to a 64 m basalt counterweight centred at r = 259,585 m, which is 239.1 km up and 88.8 km beyond the synchronous radius of 170,762 m.

  Deck and node lie where gravity is exactly 9.81 m/s² (≤ 1,024 m). For every camera at or below the deck they lie below the camera's cloud layer. E7 may raise the deck by data.
- (3) **Statics** (CPU). Rope mass counts and is conserved: diameter and density refer to the unloaded rope, and the loaded linear density is λ0/(1 + T/EA). Until a rope content type exists, the ropes use test constants over the full section: 940 kg/m³, 1.2 GPa breaking stress, 45 GPa modulus. The tether is 0.64 m thick and the legs 0.23 m. With ground at sea level:
  - the anchor pull is 10.0 MN;
  - the tether carries 12.9 MN at the node's foot, 72.8 MN above the node, and 120.9 MN at the synchronous radius (376 MPa, safety factor 3.19);
  - it carries 118.7 MN at the counterweight, whose outward acceleration is 0.153 m/s²;
  - the legs carry 7.6–7.9 MN (factor 6.3).

  The counterweight's centre is re-solved at load to whole metres for a 10 MN pull and must lie in [250, 270] km (A). A thicker tether therefore needs a larger counterweight: 69 m edge at 0.8 m, 75 m at 1.0 m. Below about 0.6 m the tether's factor falls under 3. The same check computes the deck's small-oscillation periods with the elastic legs: the swing, at first order a rotation about the legs' common apex, takes 13.8 s (13.5 s as a point mass; a pivot at the apex would give 14.5 s), and the twist about the lift axis 30.8 s.
- (4) **Rope data.** Every rope has the shape of PHYSIK's distance joint:
  - two ends, each a body key or a lift-part index, with a point local to that grid;
  - min length 0, max length equal to the rest length;
  - a spring of material stiffness EA/L0, separate from the solver's joint softness; no damping is stored;
  - a look.

  No `BodyId` or `EntityId` is written (I18, §12 item 2). The body key resolves to `GridId::Body` at load, and the parts are renderer objects, not grids or constructs. In P2, cp-physics allocates their `EntityId`s and persists body references through the `BodyTable`; the joint fields do not change. The force law this shape needs, a rope that pulls only beyond its max length, is part of (17)'s P2 proposal.
- (5) **Ropes are drawn analytically.**
  - One drawer, `cp_render::thin`, records in the sky pass after the sky drawer. It has its own shader library over `BUILTIN_FILES` and 2 pipelines (lit, coverage).
  - Coverage is the exact pixel-area integral of the rope's strip, blurred by σ = 0.6 px below 1 px of width and fading out by 2 px, and unjittered. Summed across the rope it equals the projected width at every angle and sub-pixel offset.
  - The drawer writes `c·(L·P − x·B)` back to front, with blend One/OneMinusSrcAlpha on colour. B is the resolved HDR at the pixel and x the exposure. Composite then shows an over of the scene and of everything drawn before, exact up to the sky target's half-float rounding.
  - This exactness relies on composite's input staying `hdr·x + sky` (§6.1 item 7). L33 (6) is unchanged by the lift: if an E4 composite entry moves an additive sky term out of the sky target, the lift adapts at its merge, where the drawer gets a coverage term for that term and LR6, LG1b and LN8 re-run (§8.6.3.1).
  - Nothing enters a TAA history, and no target is added.
  - The far cubes of bodies between 20 and 2 px are recorded after `record_sky` by the bodies package (L32) and lie on top of ropes; such pixels are excluded and reported.
  - Light comes from `universe/light.wgsl`, unchanged: `universe_clear_sun` with U9's cut, `universe_extra` and `universe_ambient`, evaluated per piece end in the vertex stage as in L14; the eclipse factor per pixel while slot 0 has occluders; and `universe_far_pixel` with an empty foreground in far slots.
  - The hemisphere ambient, fog and thin air are copies of `lighting.wgsl`'s terms under a parity test.
  - Depth is tested in the shader. Points beyond the camera's cloud layer are weighted by T.
  - Thin ropes follow the sky's flux-exact rule (I9). This is a stated exception to `ARCHITEKTUR.md` §8's rule "Structures stay visible at a distance conservatively (slightly inflated), not exactly"; the owner's review decides whether a visibility floor is wanted.
- (6) **Render entry.**
  - cp-app's lift adapter forwards `prepare` to the sky, map and thin drawers, `record_sky` to the sky drawer and then the thin drawer, and `record_overlay_3d` to the map.
  - Lift frames call `render_with`. Its two full-screen `limit_hdr` passes write 60,000 with MIN, and the HDR target never exceeds it. In `sky_layer` the pass takes the place of the far faces' own MIN quads, which `render_with` skips (bodies package round 4). The image therefore equals `render_sky_and_map`'s; LR9 shows bit identity. The passes cost GPU time, so §6.8 gets a line for them.
  - If that line fails on the idle machine, the lift stays opt-in and reports the cost. The remedy, an additive `VoxelRenderer` entry that records extras which bound their own output, without the full-screen clamps and with the far faces' own MIN quads (`far.record(pass, true)`), is built only if the lead assigns it after E4 acceptance; U11 must stay byte-identical.
  - No other file under `cp-render/src/voxel`, `sky` or `map`, and no existing WGSL file, changes. The one possible exception is the coverage term of (5) and the binding it needs in an E4 composite entry, made by the lead at the merge with U11 byte-identical; the 16 frozen legacy files never change (L34 (1)).
- (7) **Solid parts.**
  - Anchor, deck, node and counterweight are renderer objects with their own 1 m lattices in Legacy up mode, so they sample no ground map.
  - Each frame they are posed by Heimat's grid pose, with Heimat's light slot and moving flag. They are not streamed.
  - They use two lift-only copies of the stone and basalt materials with TERRAIN, GROUND_COVER and TOP_LAYER cleared, so a floating slab is not shaded as hillside.
  - Below 4 px of projected minimum width of its hand-over hull, a part hands over across 4 → 2 px (object fade) to an analytic box from the same drawer. The deck's hull is its slab and parapet; the bollards drop out.
  - The box composites with coverage w·A/(1 − (1 − w)·A), so no background leaks; plain weights would show 25 % background in the middle of the band, as in L32 (4).
  - The box covers the part's interior from the first fade level on, so the band entry is a switch of interior shading, bounded by the lighting parity check.
  - The box ignores depth samples within its own part's depth span.
- (8) **Sun.**
  - U9's −1° plane cut stays for every lift pixel.
  - Test times keep the sun at least 3° above the anchor's horizontal. There the cut and the own-body shadow agree along the whole axis, and E4's elevation factor, including its dusk gain, is the same at every height.
  - The deck's own-body horizon, atan(1,012·cos α / 20,428) below its horizontal (2.84° for the sun at azimuth α = 0 from the nearer edge normal), and the tether's shadow line are proposed E5 gates (§8.6.6).
- (9) **Kiesel.**
  - Kiesel's centre crosses the equatorial plane at r = 117.6 km and r = 122.4 km (tether heights 97.1 km and 101.9 km). Its hull covers 94.4–104.7 km of tether.
  - On long-run average it passes through the tether about once per Heimat year, for up to about 60 s at the inner node and 70 s at the outer one (median about 40 s; grazing passes are shorter).
  - Ten sidereal days are 17.0005 Kiesel periods, so passages cluster: at each node about one every 10 sidereal days for about 15 years, then none for about 63 years.
  - On the ride and in the shots, Kiesel's hull stays at least 50 km from the tether (20 km for the pass shot LS13), and N stays Heimat except for the shot from Kiesel (LS12).
  - A CPU check scans 160 years and lists every passage and burst.
  - The game rule belongs to P4 (17).
- (10) **Command.** `cpe universe lift [run | shots | bench | probe [--dry] | report [--full]] [--out PATH]` (`UniverseArgs::Lift`, `LiftHelp`) extends §8.1's frozen set, as L31 did. `cpe universe lift` alone is `lift run`. `--out` names the folder for `shots`, `probe` and `report` and the report file for `bench`; `run` takes none. The defaults are the worktree's `lift/` folder and `bench.json` in it, resolved from the crate location as for `tour/`, not from the working directory.
  - `lift run` opens the window of `cpe universe run` with the lift loaded at E_day, plays the ride once and then leaves free flight, map, telescope and warp as in `universe run` (§8.6.4.2).
  - `RouteName`, `ProbeName`, `ShotSource`, `SHOWCASE` (32 shots) and the evaluator's 26 gates are unchanged.
  - The default folder `lift/` is ignored by git.
  - The 168.5 s ride climbs beside the tether, passes through the shaft onto the deck, and rises to the counterweight's sunlit side.
- (11) **Checks.**
  - 13 CPU checks run with the build. 9 cp-render GPU unit tests, 10 scene GPU checks and 14 negative controls run in one guarded idle window (LB5). The slab checks LG6 and LN12 belong to the optional LB6, LG4's counterweight dolly waits for the far.y decision (LB7), and LG10 (b) runs after the merge.
  - All report into `lift/lift.json` (schema "lift-1"). None is an E4 gate.
  - Each fails when its population is missing, and a CPU pre-report predicts every population before the GPU run, as in L33 (2).
  - Comparisons use same-frame isolated re-records.
  - Ids carry the prefix L: checks LK, LR, LG and LN, shots LS, build rounds LB; an id of L with a bare number stays a lead decision.
  - §8.6 lists the checks with their thresholds and the later gate proposed for each.
  - No table row outside §9 begins with `| U`.
- (12) **Budget.** These apply to lift sessions only:
  - the drawer: ≤ 0.10 ms GPU P99, as the paired per-frame difference of `sky_layer` between adjacent frames with and without the drawer (LG8's three-state cycle); `sky_layer`: ≤ 0.35 ms P99;
  - `render_with`'s clamps: ≤ 0.20 ms P99, paired against `render_sky_and_map` (A).
  - Both lines are charged to the 2.0 ms named reserve. They stay provisional until measured on an idle machine under the guard of L33 (6) and L36 (7)–(8) (three valid runs), and they are never raised.
  - Lift frame-thread CPU: ≤ 0.10 ms P99, taken from the frame-thread rest (E4 0.5 + 0.1 ≤ 0.7 ms). U22's lines do not apply to lift sessions.
  - `lift run` and `lift bench` allocate ≤ 0.25 MB on the GPU and no full-resolution target. Probe sessions may allocate read-back targets, as U16's photometer does.
  - +2 pipelines (37 < 64).
- (13) **far.y.**
  - Slot 0's footprint prefilter (L32 (2)) is frame-wide. It would shade a lift part next to the camera in orbit like a far face: `far.y` is 0.88 at the synchronous radius and 0.998 at the counterweight.
  - L35 binds only the fallback: lift parts are drawn as boxes while slot 0's `far.y` exceeds 0.01, and the orbital close-ups of the counterweight are previews.
  - A per-pixel gate is requested from the bodies package for its own decision after E4 acceptance. It would run from the eye's distance to N's reference cube minus N's generator hull top, with an identity set of the 32 showcases plus the U12, U13 and U15 probe images within U11's limits on Vulkan and DX12.
- (14) **Slab shadow (optional).** Once the core is green, and only if U22's eclipse lighting line passes on the idle machine, the lift scene may list the deck's lower metre as a slot-0 occluder with glow 0, through a new `light` entry that leaves `LightInput` unchanged.
  - The ground then gets the exact polygon shadow of the cube sun: with a face-on sun at the zenith, a 15.3 m umbra core and a penumbra out to 48.5 m; with the sun's cube turned 45°, the core narrows to about 8.7 m along the ecliptic.
  - The box ignores the shaft, which would pass 5.8 % of the sun at the umbra centre.
  - Receivers inside the box are excluded from its check.
  - The occluder is dropped if its check fails.
- (15) **Own identity.** The picture's idea, a slab hung from ropes rising from its edge, is used. No form, item, constant or model is copied from it, from Minecraft or from its mods: the deck carries its own basalt bollards, the ropes end in bollards and a collar node, and the strand looks are the engine's own parameters.
- (16) **Order.**
  - The build starts on a feature branch after bodies round 4 and sky round 3 have landed. Before LB3, and again before LB5, the lift branch is brought up to date with the E4 integration branch.
  - Builders run only crate-scoped CPU unit tests, and never during a guarded idle window; `check.ps1` and the GPU tests are the lead's.
  - LB5 runs after E4's own guarded idle runs (L32 (8), L33 (6), L34 (4), L36 (10)) are recorded.
  - Everything merges after E4 acceptance; the GPU checks wait for an idle machine.
  - At that merge the lead repeats LB5's GPU checks once if the E4 tree changed any of these after LB5's base: `voxel/lighting.wgsl` (the copied terms), the WGSL files the thin library includes (`universe/light.wgsl` and its includes), `voxel/composite.wgsl`, `universe/far_body.wgsl`, `voxel/renderer.rs`, `extension.rs`, or cp-app's `universe/light.rs` or `universe/frame.rs`. Otherwise LR9 and LG10 suffice.
- (17) **Physics (proposals).** Nothing here changes `PHYSIK.md`, `ARCHITEKTUR.md` §9 or the repository's `docs/PHYSIK-Zusammenfassung.md` now; P2 and P4 decide when they are specified. §8.6.6 holds the full proposed texts.
  - **For P2, the distance joint.** Each end names a grid and a point local to it (a character's towline end excepted); an end may sit on a static grid: a body grid or an Anchored construct. Saved data names a body through the save's `BodyTable` and a construct by its save-wide `EntityId`; files authored outside a save name a body by its key and a construct by a local part index. The force law: a rope carries no force between its min and max length and pulls beyond max length with spring × (distance − max length), solved in every substep; the spring is the rope's material stiffness EA/L0, stores no damping and is separate from the joint softness. A rope without a spring is rigid at max length, so test 16's stretch bound stays the solver's compliance. Joints stay massless; rope mass stays a property of the lift's CPU statics (§8.6.2).
  - **For P2, test 31, "lift at rest".** The deck hangs from its eight legs under a static node. Planned values: the swing 13.8 s, at first order about the legs' common apex (13.5 s as a point mass; a pivot at the apex would give 14.5 s), and the twist about the lift axis 30.8 s. Its prerequisites:
    - the deck stays Active: a player character, PHYSIK's only bubble source, stands on the deck or on the ground under it;
    - excitations above PHYSIK's Asleep threshold, with a stated speed check: a 3° swing and a 20° twist keep the deck below 0.05 m/s for at most about 9 and 18 ticks at each turning point, against the 30 ticks that put an island to sleep. A 0.5° swing or a 5° twist would let it sleep, and so would a solver that damps the twist by 40 % or the swing by 75 % within the 10 min. The 3° release also excites a bounce of about 7.5 mm, which is accepted;
    - an energy criterion that fits the symplectic substep: no secular rise of the energy over whole swing or twist periods, instead of a per-tick bound while the deck moves;
    - each leg's stretch compared with the solver's own joint force over EA/L0, not with test 16's bound;
    - the force law above.
  - **For P4.** The Kiesel crossing rule: a joint has no collision shape and celestial bodies follow their ephemeris, so nothing in `PHYSIK.md` stops Kiesel crossing the tether (9); Kiesel's sphere of influence, about 11.7 km, reaches the tether more often than its hull. And a character's apparent gravity on the tether: PHYSIK applies Coriolis and centrifugal terms to bodies and to characters in the far regime; a character standing on a structure uses near-regime apparent gravity without them, and below `float.enter` (0.5 m/s²) it floats. On the tether that apparent gravity falls below 0.5 m/s² at h 70.2 km, or at 64.5 km with the rotating-frame terms; at the synchronous radius it is 0.141 m/s² (0 with them), so a character floats there either way.

- (18) **Owner correction (2026-12-06).** The owner meant the platform to be in space, and the test to show that it does not fall. The deck at 960 m of (2) is therefore revised before LB1, together with (3), (7), (8), the ride, the shots and the proposals of (17). Proposed: the deck 40 km above the reference surface, above the air and the clouds, where the effective gravity is still 1.07 m/s² (D), so that the deck would fall without the rope; close-up cameras there stay below the far.y limit of (13). At the synchronous radius it would stay up without a rope, which proves nothing. In E4 the CPU statics show that the forces balance; the dynamic check that the deck does not fall needs the physics engine and becomes a P2/P4 test. Until the revision, §8.6.1–§8.6.6 describe the superseded 960 m deck and no build round starts.

Amended:
- Now: §8.6 (new), the §14 heading (its reservation of L35 is removed), §8.1's Rust block (adding L31's `Tour { bodies: Option<Vec<String>>, out: PathBuf }, TourHelp,` after `Shot { … },`, as in `cp-app/src/universe/options.rs:46-54`).
- With the merge:
  - §1.2 (a non-goal row), §2.1 (sky layer), I9;
  - §6.1 items 3, 6 and 7;
  - §6.4 (the thin drawer and the far-cube exception);
  - §6.7 (the `cp_render::thin` API and the pipeline count);
  - §6.8 (the `sky_layer` row and the lift lines);
  - §8.1 (the command);
  - `ARCHITEKTUR.md` §7.
- Proposed: §8.6.6's later gates for E5, E6, E7, E8, P2 and P4, to be taken into `ARCHITEKTUR.md` §9 when those milestones are planned; for P2 also the distance-joint text and test 31 for `PHYSIK.md` (17).

Thresholds unchanged. No gate changes. Open:
- the revision of (18): the deck in space;
- the placement verdict at the +Z face centre, which the first CPU run reads;
- the bodies package's far.y decision of (13);
- item (14);
- the move of the copied lighting terms into a shared include (E5);
- G-buffer tubes for near ropes (E5);
- whether test 30's per-tick energy bound needs the same cycle-averaged form as the proposed test 31, checked when P2 is specified;
- the owner's review of rope colours, diameters (with the counterweight table), strand look and a visibility floor. These are data only; the statics re-check them.

**L36 – U16's crowded tracks and field factor, U22's guard after nine void attempts (the lead, 2026-12-06).** Sky round 3 (`296bafe7`) built L33 (1)–(6) and measured U16 on the GPU; the guard of L33 (6) voided every timing attempt. Three reviews (measurement, integrity, reproduction) confirmed 21 findings. The builder addressed the eleven major and minor ones and left the neighbour rule and the field factor to the lead; a re-check confirmed that. Three analyses of the committed probe report, guard logs and recordings reproduced the numbers below without a new GPU run, and three adversarial checks of the draft corrected it. Thresholds unchanged (L26). Amended in §6.8, §8.3, §8.4, §9 (U16, U22), the §14 heading, L26 (L25 (2)) and L33. Findings:
- **U16 is red only at the pan, and the red value measures crowding.** At the dark instant (tick 349,425, P 61,330.543) class (c) gates 10.906 % on the composite input. Only 3 of its 301 tracks exceed 2 %. Each has another drawn star less than 5 px away in x and in y: V 3.924 with V 2.556 at 4.36 px (flux ratio 3.58), V 4.720 with V 5.715 at 2.41 px (0.39), V 3.857 with V 6.366 at 3.35 px (0.16). The worst scatters 0.189 % in its isolated render. The splat writes its core only on the 5 × 5 pixels around the pixel that holds its centre (§2.3), and the aperture is the same square around the tracked position. A neighbour's core therefore shares aperture pixels only while it is less than 5 px away in both axes. There its share jumps whenever either centre crosses a pixel boundary, every few frames of the pan. A CPU model with the pan's kinematics and the clock's drift reproduces the three values (11.00, 4.87 and 2.05 %); without the drift it gives 6.33 % for the worst, so the value is a matter of pixel phase. Without crowded tracks class (c) is 1.918 %. Class (c) tracks whose nearest drawn star lies 5–7 px away, measured in the larger of the two axes, scatter at most 0.082 % once the field factor is divided out. A bright neighbour's 16 px glare reaches farther, and its share in the aperture also jumps with pixel phase. Seven uncrowded class (c) tracks with a 10 to 71 times brighter star within 18.5 px scatter 0.017–0.074 %, flux-normalised; only one of those stars lies within 10 px, and the report does not show whether they draw glare. At the night start no class (b) or (c) track exceeds 2 %.
- **The field factor uses most of the 2 %.** Class (b) gates 1.996 %, 0.004 points under the limit (V 2.571 at x 1,905; the pre-report gave 2.032 %). The splat writes irradiance × `inverse_pixel_sr`, that is irradiance × f²/cos³. A constant star's 5 × 5 sum therefore carries Φ = (1 + r²/f²)^1.5, with r its distance from the image centre and f = 935.3 px. An edge star moves 0.6 px per frame, and its sum rises about 6 % over the pan: up to 1.81 % std/mean while the star's light stays constant. On the worst class (b) track Φ alone scatters 1.735 %. The probe's Φ matches the pan's kinematics to five digits on the ten O-U16-T tracks, and their clock-held T-undone series divided by Φ scatter 0.006–0.008 %. Divided out, class (b) is 1.038 % (V 0.652, mean shot sum 2.955; AgX makes the division approximate on the shot) and uncrowded class (c) 0.144 %; no class (b) star is expected above about 1.4 % (estimate). The division leaves large scatter in place: class (c) with its crowded tracks stays 10.952 %, class (a)'s worst 8.848 %. L33 (2)'s premise that the 0.7 floor and the 1 % T tolerance each leave the chain at most half of the 2 % fails at the image edges while Φ stays in the sums.
- **The pre-report had found both before the GPU run.** The CPU pre-report (`d567f854`) predicted the red value (10.905 %) and traced it to drawn neighbours within 5 px; it traced class (b)'s edge trend to `irradiance · focal² / cos³`. L33 (2) halted the GPU run only on counts.
- **O-U16-T** took branch 2 (T-undone 1.789 %, clock-held 1.782 %). Both margins to 2 % are Φ: divided out, the values are 0.089 % and 0.494 %.
- **U22's guard voided all nine attempts** (Vulkan night, Vulkan zoom, DX12 night, three each), each by the GPU sum alone. None of the 537 logged samples showed a tool or project process. About one second after each of ten starts (the nine attempts and the probe) `System`'s copy-engine time stood at 2.42–3.06 % (Vulkan 2.86–3.06, DX12 2.42–2.48), while the bench itself showed 0.03–0.75 %. In the 270 window samples it stayed at or below 0.51 % (median 0; windows are clean by selection). Under WDDM the video memory manager runs as `System` and pages and fills the bench's allocations. `System` decided five of the nine voids: three by that start spike; the first Vulkan zoom attempt by 3.94 % 71 s after the start, when the bench's own load fell from 34 % to 11 %; and the third DX12 attempt, 18 s after the start, by 0.29 % on top of `csrss` 2.52 % and 0.42 % from all other processes. `csrss` (3D engine) reached 7.96 % in the runs. It exceeded 0.01 % only while dwm composed (1,512 of 1,512 samples). In a 242 s recording without build, test or bench, where besides `System`, `csrss` and dwm only desktop programs showed GPU time, `csrss` reached 16.45 %; 138 of its samples exceeded 3 %, and no 30 s window with a 60 s run after it would have been valid. All other processes together stayed at or below 0.62 % in the attempts. With `System`'s copy time after the first run sample counted as the bench, four attempts stay void, all by `csrss` (7.96, 4.46, 3.51 and 3.14 %). The other five were stopped at their first void sample, after 2, 72, 2, 2 and 19 run samples. None of the nine ran to its end, so no run on record is valid under (7); one of the five reached 2.94 % foreign at its last sample (`csrss` 2.52 %).
- **The machine was not idle.** No tool or project process appeared inside the logged windows and runs. But the script waited 2,935 s for its nine clean windows, with 2,127 dirty samples that it did not log; the first wait ended on two cargo processes, and the bodies package ran GPU work from 08:42 to 08:43 and from 08:58 to 09:12 (UTC+1). `gpu-run.ps1` locked only its own checkout, and `gpu-window.ps1` checked only the start: a later `check.ps1` overlapped the bodies review in 548 of 929 samples. A helper started six attempts after the script had stopped.
- **The logs fail the public export.** The committed guard logs and recordings name desktop apps and local folders: 2,016 of their 2,218 lines fail the public export check, and so does one line each of `guard.ps1` and `guard-test.ps1`.

Decisions:
- (1) **Round 3, the freeze and what judges U16 and U22.** Round 3's report stays on record as measured under L33: U16 red at the pan (10.906 %). It is never re-judged. (2), (3), (4), (6) and `System`'s attribution in (7) are measuring-rule changes made after seeing round 3's GPU data. L33 (2) ("After the GPU measurement none of these parameters changes") had fixed the U16 rules; L36 sets that sentence aside for these items only. L33 (6)'s numbers stay, and its escape clause applies under (8). The changes stand under L26. For (2), (3), (4) and (7) the old rule demonstrably measures something other than its gate's purpose (findings), and the pre-report had found both U16 mechanisms before the GPU run. (6) fills a gap, because L33 (4) did not name the measure. (10) changes a measuring rule as well; it only tightens it. None carries a fitted number: 5 px is the reach of §2.3's 5 × 5 core into the 5 × 5 aperture, Φ is the splat's own term with the camera's focal length, and `System` is attributed by its role, not by a level. Every L33 value stays reported next to the gated one. All of these rules, (2)–(12), are fixed here, before the next GPU measurement. U16 is judged on `probe shimmer` of the integrated E4 tree after L32 (10) has landed, run after the pre-report of (5); the report of the code state submitted for acceptance counts. The runtime then meters measured faces, so round 3's P 61,330.543 no longer holds; the tick stays 349,425 (L33 (1)). That run is new evidence for both gated classes. P moves the members of (b) and (c) (the 0.7 floor, code 255, the 8-code detection), the glare weights, the draw cull and the displayed values of (b), and the integrated tree changes T near bodies (L32 (4), (5)). For a track that stays in class (c), a uniform exposure change alone cancels in its linear std/mean. U22 is judged on guarded runs under (7)–(11). From this decision on, no parameter of L33 (1)–(6) or of L36 changes, except a guard threshold that the lead fixes under (8) before any further attempt; any other change needs a new decision that names it as a change after a measurement (L26).
- (2) **Crowded tracks.** A complete track, star or planetary point, is crowded when, in any of its 64 pan frames, another drawn source lies less than 5 px from its tracked position in x and in y. Drawn sources are every catalogue star of V ≤ 6.5 whose centre lies within 17 px of the sensor, whatever its flux; every planetary point; and every body other than the home body and the sun that spans 2 px or more, by the bounding box of its projected reference hull. Such a body crowds a track when a point of its box lies less than 5 px from the tracked position in x and in y. A body whose hull has a corner behind the eye is no source; its terrain falls under T and the depth mask (class (a)). Positions come from the catalogue and the ephemeris with each frame's pose, never from pixels or from the scatter. A crowded track keeps its class (L33 (2)). Its pan is reported, not gated: its class, its gated series' value undivided and flux-normalised (3), its isolated value, and every source within reach (kind, offset at the still pose, least Chebyshev distance over the frames, flux ratio). Classes (b) and (c) are gated over their uncrowded tracks. O-U16-T uses uncrowded class (a) tracks only (4). A crowded point's pan is reported, not gated, and the point does not count as L33 (4)'s gated point at the night start. Crowding never removes a star or a point from the still checks of L33 (3) and (4). The population minima set uncrowded tracks against all complete star tracks: at least 10 uncrowded class (b) tracks, and uncrowded (b) and (c) tracks together at least half of the complete star tracks. Per class the probe reports the crowded tracks' number and largest values. The strict "less than 5 px" replaces the round-3 probe's test of 5 px or less (`pan::Neighbours::of`, the pre-report's blend test); its CPU test that counts a star exactly 5 px away as crowded is reversed. A CPU test pins the reach: a neighbour 4.99 px away in both axes crowds, one 5.00 px away in either axis does not, and a pair that comes within reach in one frame only crowds. Round 3, tested at the still pose with stars only and the probe's test of 5 px or less (every body in view lay at least 33 px from every complete track): at the dark instant (b) keeps 34 tracks and (c) 289, together 66.6 % of 485, and 23 tracks are crowded (8 in (a), 3 in (b), 12 in (c)); at the night start 153 of 238 (64.3 %). Not adopted: a flux-ratio floor (it would be read off three tracks, and a 0.16 neighbour still gave 2.063 %); a 3 px reach (it keeps the 10.906 % track) or 4 px (5 × 5 cores up to 4.99 px apart still share pixels; round 3 would pass with it too, because its seven class (c) tracks 4–5 px from their nearest drawn star scatter at most 0.97 % undivided and 0.122 % flux-normalised); an 18.5 px reach for every glare-drawing star (only a neighbour far brighter than the track carries enough glare into the aperture, and a floor on that ratio would be fitted; a neighbour with full glare 5 to 6 px away could exceed 2 % from a flux ratio of about 20 to 60 (estimate), so the pre-report of (5) lists every such pair); gating crowded tracks on their isolated signal (L26 (2) keeps it a diagnostic, and crowded class (a) tracks would gate the clouds' drift that O-U16-T reports); a union aperture per crowded group (a new ring rule for 5 % of the tracks, whose stars the isolated signal and U8 already cover).
- (3) **Field factor.** Every ring-subtracted 5 × 5 sum that U16 gates or that O-U16-T decides on is divided, frame by frame, by Φ = (1 + r²/f²)^1.5 ("flux-normalised"). r is the distance in pixels of the frame's tracked position from the image centre (w/2, h/2). f is the camera's focal length in pixels (`viewport.z`; 935.3 px at 1080p with the eye's 60° vertical field). The division applies to the shot, the composite input, the isolated and T-undone sums, the clock-held repeat and the points. Divided by Φ, a star of constant irradiance without glare has a constant sum anywhere in the field; with glare, the aperture's share of its own light varies by up to about 0.2 % (estimate). Classes stay decided on undivided values (T, codes, mean shot sum ≥ 0.7). The pan's gated value is the largest flux-normalised std/mean over the gated tracks of (b) and (c), and of (a) under O-U16-T's branch 1. Reported next to it: L33's gated value, each track's undivided values, Φ's own std/mean, and the flux-normalised composite input of every class (b) track. The division is exact on the composite input. On the shot it is approximate: AgX's local slope k differs from 1 (estimated 0.56–1.32 over round 3's class (b)), and Φ^(k − 1) stays in the value. That residual is a slow trend along the pan. It adds to scatter that does not follow the field position, and it can offset part of a real trend that does; the flux-normalised composite input of the class (b) tracks shows such a trend. Φ stays in the rendering: a resolved body's pixel sum follows the same law, and U15's point hand-over matches it. A CPU test pins Φ = 1 at the image centre, its value at a corner, and a constant flux-normalised sum for a constant star below the glare threshold panned along the edge. Not adopted: a linear detrend per track (it fits two numbers to each measured series and could absorb a real slow fade); a central-field cut (it drops the edges, where the splat's 17 px cull acts, and fails both population minima with 36 % of the tracks). Round 3 under (2) and (3), a diagnostic only: class (b) 1.038 % and class (c) 0.144 % at the dark instant, 0.794 % and 0.141 % at the night start.
- (4) **O-U16-T on flux-normalised values.** L33 (5)'s branches read flux-normalised values (3) of uncrowded class (a) tracks (2). Branch 1: the largest T-undone value over the tracks whose aperture keeps T > 0 in all 64 frames exceeds 2 %. Branch 2: otherwise, the clock-held repeat of the five worst tracks, ranked by flux-normalised composite input, stays at or below 2 % in its flux-normalised composite input. Otherwise the lead decides. L33's undivided values stay reported. The branch is decided anew on the judged report, and the five are ranked anew there. Round 3's branch 2 stands on record: undivided 1.789 % and 1.782 %; flux-normalised 0.089 % and 0.494 % (night start 0.099 % and 0.363 %). Round 3 held the clock for L33's five, ranked undivided over all class (a) tracks. At each instant two of (4)'s five have no clock-held repeat in round 3 (dark instant: V 4.78 and V 4.30; night start: V 1.75 and V −2.27), so 0.494 % and 0.363 % are diagnostics of L33's selection only.
- (5) **The pre-report before the judged probe.** Before the GPU run of (1) the CPU pre-report of L33 (2) is repeated on the integrated tree. Its exposure is the runtime's under L32 (10), from the D19 faces of the root meshes computed on the CPU; `light::calculate` without voxel worlds sees no measured faces. Its P stands next to the search model's and, after the run, next to the probe's. Without masks it predicts under (2) and (3): the detections; the uncrowded class (b) tracks; the uncrowded (b) and (c) share (an upper bound, because the model has no class (a)); each gated class's largest flux-normalised value with its track; every uncrowded gated track with a glare-drawing star brighter than itself within 18.5 px, with its value; and, for every planetary point of both instants, whether a drawn source comes within reach in its aimed pan. If it predicts fewer than 300 detections, fewer than 10 uncrowded class (b) tracks, a share below half, a gated value above 2 % or no uncrowded point at the night start, the lead decides before the GPU run. A decision taken then may stop the run, order a rendering change or declare U16 not measurable. It does not change (2)–(4); a change of those after a pre-report counts under L26 as a change after a measurement and needs a new decision that says so. Round 3's class (b) held 34 uncrowded tracks up to V 2.57; by their magnitudes it would fall to 10 near 0.4 times round 3's P (estimate).
- (6) **Points.** L33 (4)'s 8 codes are the larger of two steps: the Rec. 709-weighted on/off step (the stars' measure, largest over the 2 × 2 centre pixels) and the largest single-channel step. Both stay reported. Points are tested for crowding (2) in their own aimed pan and divided by Φ (3) like stars; a crowded point keeps its still gate (2). In round 3 both measures gave 255 for Zephyr and Relikt.
- (7) **U22's guard verdict, rule `L36 (7)`.** It replaces L33 (6)'s GPU clause for attempts started after this decision. The process clause, the 1 s sampling, the 30 s window and the 3 % (A) stay. The guard takes its 30 window samples in the 30 s before the start. It creates the bench process on a sample slot and takes the first run sample at once after it; the log records the creation time (unix ms), and a reader checks that the first run sample follows it. It then samples once per second until the bench exits and takes one closing sample right after the exit; the closing sample enters the verdict. `gpu-window.ps1` starts its steps the same way. Each sample logs, per process and per engine type, the GPU-engine utilisation over the interval since the previous sample, to 10⁻⁴ %; the verdict sums these per-engine values in decimal arithmetic. GPU time falls in three classes. *Bench*: the bench process, and the copy-engine time of `System` (PID 4) in every run sample after the first and in the closing sample. *Compositor*: `dwm.exe`. *Foreign*: everything else, including `csrss.exe`, `System`'s time on other engine types, and `System`'s time in the window samples and in the first run sample, which covers the second before the start. A run is void if and only if a sample shows a cargo, rustc, clippy-driver, link or cl process; another cpe, test or bench process of this project; or more than 3 % (A) summed foreign GPU time. Reported in every sample and as maxima in the verdict, not gated: L33 (6)'s sum of the per-process totals (every process other than the bench and `dwm.exe`, `System` included), `System`, `csrss`, `dwm`, the bench, and `System`'s longest run of samples above 2 %. In every sample in which `System`'s copy time exceeds 2 %, the guard also logs each process's dedicated and shared GPU memory (the `GPU Process Memory` counters) and their change over the interval; reported, not gated. Reason: the findings tie `System`'s copy time at the start to the bench's own memory management, which L33 (6) counted as foreign. A foreign client's own engine time stays foreign. Copy work that the video memory manager does for a foreign client while the bench runs is logged under `System` and counts as the bench's; the guard cannot tell it apart. In the recordings `System` reached 3.08–19.02 % in 10 samples while a test or bench process of the other package used only 0.07–1.40 % itself. (7) therefore relies on the process clause and on the lock and the untouched desktop of (8) to keep foreign clients off the machine. In the recordings the process clause voids all 400 samples that show a tool or project process; the GPU clause alone voids 290 of the 322 samples in which a project process had GPU time (305 under L33 (6)). `csrss` stays foreign. Its 3D time appears without any bench and only while dwm composes, so it marks use of the desktop. Foreign load on the bench's engine can lengthen passes, and it can hold the clock up (the bodies package measured paced route parts at lowered clocks); the guard cannot tell which. Not adopted: counting `csrss` with dwm (it would accept runs beside up to 16 % foreign 3D load); a higher threshold alone (the recorded samples without a tool or project process pass only above 17.33 %, and it detects less foreign project load); a net on `System` (not measured over whole zoom and transfer routes, where streaming may page for seconds). `guard-test.ps1` covers `System`'s copy time in the window samples, in the first run sample, in later run samples and in the closing sample; its time on another engine; `csrss`; the 3 % boundary of the foreign sum; the start order; the count and stop file of (8); and the mapping of (12).
- (8) **The idle machine.** One GPU lock serves the machine: `%LOCALAPPDATA%\cubeplanet\gpu.lock`. It is opened without sharing and held from the first waiting sample to the result line; the system frees it when its holder dies. The holder writes an owner note beside it (checkout folder, step, start), and a waiting script logs the note. Every GPU step of every checkout runs under the lock. `gpu-run.ps1` and `gpu-window.ps1` take it. Every other GPU step (the test phase of `check.ps1`, crate-scoped GPU test runs, pair drivers, probes, U11 recordings, guard recordings) is started through one of them, or takes the lock itself when started directly. A step started by a lock holder does not open the lock again: the holder sets `CP_GPU_LOCK` to the path of its owner note for its children, and a step that finds it set runs without taking the lock. Builds take no lock; the process clause voids a run they overlap, and the lead schedules U22's acceptance runs when no other package builds or tests. While a guarded U22 run or the idle recording below holds the lock, nobody uses the desktop: every window is minimised before the lock is taken, no window is opened, restored, moved or closed, no screen is captured, no browser or other app is used, and whoever started the run waits for the script's exit. This is the "machine the lead considers idle" of L33 (6). Before the first locked attempt of a code state the guard records 300 s (A) on the locked, untouched machine without a bench (`u22/idle-NN.jsonl`, committed). If a sample of it shows more than 3 % foreign GPU time, no attempt starts and the lead decides from that recording, before any result exists; a recording with a tool or project process is repeated. L33 (6)'s escape clause applies when three locked attempts in a row on the machine, of any report, are void with only GPU findings in their first void sample. A valid attempt resets the count. An attempt void by the process clause is repeated after a new clean window and skipped in the count; an attempt that fails or is aborted neither counts nor resets it. `gpu-run.ps1` keeps the count in `%LOCALAPPDATA%\cubeplanet\`. At three it stops and writes `%LOCALAPPDATA%\cubeplanet\gpu-stop.json` naming the three logs. While that file exists, no attempt starts on the machine. The lead fixes a new threshold from the logs before any further attempt (L33 (6)), enters it in §14 as an amendment of L36 (7), records it in MESSLAUF under that rule version and removes the file. `guard-test.ps1` tests the count and the stop file on a temporary folder, never on the machine's own. The guard and the lock land in every checkout that runs GPU steps; until then the lead serialises GPU steps by hand.
- (9) **The nine attempts of round 3.** They stay void and listed in MESSLAUF with their logs. None counts, and no result was read. They do not trigger L33 (6)'s escape clause, because the lead does not consider the machine idle: the desktop was active during the attempts (`csrss` up to 7.96 %), and builds and GPU work of both packages ran before and between them (findings). Instead of the new threshold that clause provides, (7) changes `System`'s attribution, a measuring-rule change under (1). Logs written under L33 (6) are never re-judged under (7). MESSLAUF's open items that wait for a new threshold (U22 and the paired transmission control) are rewritten to (7)–(9). The bodies package's GPU times of 2026-12-06 between 08:42 and 08:43, 08:58 and 09:12, and 11:47 and 12:02 (UTC+1) overlapped the sky package's GPU steps and are records only.
- (10) **Every U22 time line under the guard.** `sky_layer`, `far_terrain`, the galaxy ray march, the lighting deltas, `overlay_3d`, the E4 frame-thread CPU, selection and start-up are judged only on guarded runs. Per route, the first three valid paced Vulkan runs of the integrated tree's code state submitted for acceptance count. Each must meet every line its route carries (U22's method lists them, L37), and the largest value is reported. Each route that U22 reads (kiesel, thalassa, transfer, zoom, night, eclipse, telescope, observer) needs its own three. The lighting deltas come from the same bench process. L33 (6)'s listing of attempts and its rule for a new triple apply to every line. Unguarded reports, `e4-night.json` and the stale `e4-zoom.json` included, are records. DX12 follows the same procedure and is reported (O-U22-DX12). VRAM, resources, caches and pipelines are not time lines and keep their measurement. This extends L33 (6)'s count of three from `sky_layer` to every U22 time line on every route U22 reads. The old rule read these lines from single unguarded runs, which also measure the load of the machine (L33's findings; `ARCHITEKTUR.md` §10 rule 8). No measured value of these lines prompted it.
- (11) **Evaluators.** U16: the evaluator gates the pan on the new keys of (2)–(4) and (6) and keeps L33's keys, with their meaning, as diagnostics. U16 is not measurable without the crowding and field-factor data of every gated track. The evaluator pins the 5 px reach and the focal length 540/tan 30° = 935.3 px at 1080p that the probe reports, as it pins the 600-tick margin. U22: the U22 arm of `acceptance/evaluate.rs` gates no time line; it keeps VRAM, resources, caches and pipelines and reports the time values of the unguarded `e4-<route>.json` as records. The bodies package's guarded reader (`acceptance/evaluate/budgets.rs`) gates every line of (10) on every route U22 reads, including the lighting groups' `frames_requested` check. It counts an attempt only if: the header names rule `L36 (7)` or a later version of it entered in §14; a committed idle recording of the same commit without a sample over 3 % foreign precedes the code state's first attempt (8); the log holds the 30 window samples, the run samples, the closing sample and a verdict; waiting samples, if present, carry phase `wait` and are not judged; the first run sample follows the logged creation time; and the findings and verdict it recomputes from the logged classes, engine splits and percentages equal the logged ones. It lists any other attempt as unreadable. With fewer than three counted runs a route's time lines are not measurable.
- (12) **Logs, the public export and records.** Guard logs, window logs and recordings name only `System`, `dwm`, `csrss`, the five tools and this project's processes. Process image paths start at the checkout folder (`<checkout folder>/engine/…`) and temporary copies at `%TEMP%`; no folder above the checkout appears. The header's executable, report and clock-trace paths stay relative to `engine/`, as the guarded reader reads them. Every other process is logged as `other:<tag>`. The tag is the first 8 hex digits of HMAC-SHA-256 over the lower-case image name, keyed with 32 random bytes in `%LOCALAPPDATA%\cubeplanet\guard-key`; the key is never committed, and the owner can check any name locally. Every process a sample lists carries its class: `tool`, `project` or `bench` in the process list; `bench`, `compositor` or `foreign` for GPU time, for `System` per engine type. The class is decided on the unmapped path when the sample is taken, and a reader recomputes from the classes, never from paths. PIDs, engine splits and percentages stay. The header records the commit hash, not the branch name, and keeps the patterns it used. `guard-test.ps1` tests the mapping with a fixed test key. The 13 committed files under `pair/l33/` and `guard-samples.jsonl` are replaced by mapped copies in which every listed process keeps the class L33 (6) gave it, decided on the unmapped path. Their findings and verdicts, recomputed under L33 (6) from these classes and the logged percentages, must equal the logged ones for the nine attempt logs, the two recordings and `guard-samples.jsonl`. `probe-window.jsonl` keeps the `foreign` lists of `gpu-window.ps1` as logged. `check-window.jsonl`, which logged no PID, engine split or process list, is mapped and marked abridged. The originals leave the tree; they stay only in the history of `bc9bde26`, `5b706927` and `296bafe7`, which the tree-based export never publishes, and their SHA-256 go into MESSLAUF. MESSLAUF, `guard.ps1` and `guard-test.ps1` are reworded until the public export check passes. MESSLAUF states that L36's rules postdate round 3. It corrects: "only the worst track" and "bright neighbour"; the claim that an exposure change can move the linear O-U16-T values (a uniform change cancels in std/mean; class membership and framing can move them); the two rounded T values (0.362 and 0.741); the waiting samples and "the same isolated groups"; the six attempts after the stop; and the runtime P that lags its target during the pan.

Thresholds unchanged: U16's 2 %, 1/255, 1e-8 and 300 stars, the 0.7 floor, the 1 % T tolerance, both population minima and the 8 codes; every U22 line; the guard's 1 s, 30 s and 3 % (A). Open: the probe, pre-report and evaluator changes of (2)–(6) and (11), and the judged U16 probe on the integrated tree after L32 (10); the start order, closing sample, classes and verdict of (7), the lock, idle recording, count and stop file of (8) in every checkout, the U22 reader of (11) and the guarded runs of every route of (10) on the integrated tree; whether `csrss` stays under 3 % on the locked, untouched machine (the idle recording of (8) shows it first); the mapped logs and MESSLAUF corrections of (12); the paired control of the transmission-only sky pass against the full pass, under (7) and (8); a display-floor test that asserts per track; `det::asin` for the two reported angles.

**L37 – the bodies package's round 4: D19 at load, `rim.y`, U22's time lines on every route (the lead, 2026-12-06).** Round 4 of the bodies package (`6a113633` to `a30d9483`, on top of the merge `e5956fb4`) built L32's closing list. Three reviews (mathematics, integrity, GPU re-measurement) confirmed 22 findings, one of them major. The builder addressed the twelve major and minor ones. A re-check confirmed eight as fixed and left four to the lead: the `rim.y` lane (two findings), a fifth file outside the round's list of files to change, and `far_terrain` above its line on routes that L32 (8) does not gate. Three analyses (contract wording, budgets, open items) read the code at `a30d9483`, the reports and the unguarded runs of the final build, and dry-merged the branch with the sky package's round 3 (`296bafe7`); none ran the GPU. Three adversarial checks of the draft (measurement, contract, code) corrected it. Every time below is unguarded and a record (L36 (10)). Thresholds unchanged (L26). Amended in §5.5, §6.1, §6.6, §6.7, §6.8, §8.4, §9 (U13, U15, U22), §10.1, the §14 heading, L32 and L36. Findings:
- **Round 4 closed L32's list except its times.** It built (1) whole: the visible-surface rule, its CPU test, the cache and the switch after all eight roots. Thalassa's I10 passes (U15's chain: its largest error 11.592 % at 60°, its largest step 1.868 %; over all nine passes the largest step is Kiesel's 2.294 % at 60°). It built the rim-band reports and the clip against the sky only of (2), the occlusion of (4) (tested with t_k > 0 under TAA on Vulkan and DX12), the rim lane of (6), the unswapped views of (7), the search of (8) within reach of handed-over terrain with its evaluator (`far_terrain_drawn` in the resources pose, 93,349,136 B, and a guarded reader for `night` and `eclipse`), the chain probe and gate of (9) and the fallback of (10). U13 and U15 now pass: 21 of 26 gates, 20 from a clean checkout, because U11's E3 baseline reports are not committed. The paired lighting delta and every time on an idle machine stay open.
- **D19 waited for the streamer.** Round 4 first took the switch from the streamer's build state, as §5.5 says. The streamer builds the roots of a body it refines only when it needs them: Heimat had 2 of 8 after one settle. Its reflected light (planetshine on Kiesel, the moon term, the exposure field) kept `albedo · tint` (luminance 0.2628) and stepped to its measured faces (mean 0.1794) at a frame set by the streaming history. Reading the roots' state each frame walked the streamer's whole node arena: up to 92 µs at the median and 2.8 ms at most per frame, outside every CPU timer. The fix builds the 64 root meshes in `Worlds::load` before the first frame (`measure_roots`) and drops the per-frame reading. A re-check found every body's faces equal to the photometer's reference world at load, after a settle that refines Heimat (4 of its 8 roots are cut leaves) and 40 radii from Kiesel. A root whose build fails is dropped without a log. Start-up rose by about 33 ms in the mean of four alternating pairs (2,113–2,151 → 2,148–2,179 ms; pair differences −3 to +63 ms).
- **`rim.y` is live.** `light.rs` writes `rim.y` = 1 while a body's geometry is drawn (point weight below 1, not behind the sun, not hidden by a probe's isolation, slot 0 included). cp-render reads it on the CPU as the weight with which a farther body counts for the clip against the sky only, `rim.y·(1 − far.x)` (slot 0: `rim.y`). `far.x` = 0 cannot tell such a body from a pure point or one behind the sun. §6.7 still lists y as reserved. The layout test pins the lanes but fills them itself; a GPU test checks the x that `light.rs` writes, no test the y.
- **`far_terrain` has an upper level on three routes.** P99 over the frames that draw it, one run per route (ms; drawing frames): `night` 0.169 (2,029), `eclipse` 0.195 (2,401), `kiesel` 0.322 (1,441), `thalassa` 0.206 (6,796), `transfer` 0.113 (9,177), `zoom` 0.187 (1,191), `telescope` 0.328 (601), `observer` 0.323 (1,801). A second run of the three high routes reads 0.321, 0.329 and 0.323 ms. The three start on Heimat's ground at S with Kiesel up. Their P50 is 0.165–0.182 ms and their P95 0.32 ms. Their frame time in the 0.5 s timeline drops by 0.16–0.19 ms between 3.5 and 4.0 s (`observer` 3.03 → 2.85 ms) and stays there. The two levels lie 0.153–0.156 ms apart (P95 − P50) on `kiesel` and `observer`, and the means fit about 220 frames at the upper level (3.6–3.7 s; 183 in one `telescope` run), as the timeline shows. `zoom`, which starts from the same eye, reaches 0.356–0.359 ms on fewer than 1 % of its drawing frames; `night` stands on the same ground with Kiesel down and shows no level. `observer`'s camera does not move and `telescope` starts at another epoch, so the pose alone does not explain the level; its cause is not identified. Composite, a full-screen pass of fixed work, reads P99 0.133 ms on `kiesel` and `observer` against P50 0.132 ms, so the level is work of the pass, not the clock. The pass's code is unchanged since `d4f7022b`, where runs at a lowered clock (Composite P50 0.21–0.22 ms) read 0.442 and 0.485 ms on `kiesel` and 0.294–0.301 ms on `thalassa` (P50 0.287–0.294 ms); on the final build `thalassa` reads 0.18–0.21 ms in four runs. `thalassa` has one level and no margin at a lowered clock, and L33 (6) excludes no power state. `ARCHITEKTUR.md` §7 charges the pass's 0.30 ms to the 2.0 ms named reserve without a route; L32 (8) gates it on `night` and `eclipse`, which do not show the level.
- **The sky lines miss the costliest sky frames.** `sky_layer` P99 over all frames, one run per route: `night` 0.080 ms, `kiesel` 0.066, `telescope` 0.071, `observer` 0.065, `transfer` 0.185, `thalassa` 0.509 (0.213 and 0.219 in two other runs; the cause is not measured), `eclipse` 0.227 (0.225–0.227 in five runs, P95 0.224–0.226: a level 9–10 % under the line). On `night` the sun stands below −20°, while §6.8 budgets the pass with the sun and the far-cube faces of L32. On `zoom` the pass reads 0.702 ms P99 (2.23 ms at most) over all frames and 0.536 ms P99 (0.538 ms at most) over the 701 map frames from 300 pc that the bench reports as the galaxy march, so the slowest 1 % of `zoom`'s frames lie outside them. The march runs on every map frame whose volume weight is above 0, that is from 30 pc (§6.6). Below 300 pc the map also draws catalogue stars (§7.2), beyond the nearest star every one of them (75,334 on `zoom`, at most 5,513 on `kiesel`). `zoom` has 871 march frames (701 from 300 pc, 170 between 30 and 300 pc) and 3,030 without the march. At least 39 frames read 0.70 ms or more outside the 701, more than the 8 and 30 frames that the two P99 of (4) tolerate together, so the recorded run fails at least one of them wherever they lie; a second run reads 0.950 ms P99. Which frames are slow is not reported. `ARCHITEKTUR.md` §7 charges `sky_layer` with ≤ 0.25 ms, ≤ 0.6 ms with the map's galaxy march, to the same reserve.
- **The night lighting rise compares two views.** Against `89e0bdd6` round 4's `night` replay (`d4f7022b`) costs more on both paths (P50 active/inactive 0.726/0.800 → 1.006/1.015 ms; the final build 1.007/1.017 ms), while `eclipse` and `kiesel` agree within 0.01 ms. `89e0bdd6` renders L25's near-zenith view. Round 4 renders §8.3's original view (L26 (L25 (3))), which reached the branch with the sky package's merge. The scene counters differ accordingly: chunks in the frustum 187.5 → 376.4 on average (502 → 692 at most), stars drawn 4,756 → 4,249 (P50), and the G-buffer's P50 doubles (0.176 → 0.357 ms in the pair; 0.321 ms on the final build). On `kiesel` the counters are equal, on `eclipse` within 0.01 %. The rise is therefore no evidence about the lighting code. On the final build the paired deltas are red on four routes: unoccluded P99 0.43 ms on `night`, 2.69 on `eclipse`, 1.12 on `transfer` and 2.73 on `zoom` (line 0.20); eclipse group 0.85, 1.89 and 1.32 ms on `night`, `eclipse` and `transfer` (line 0.35). `night` and `eclipse` are as in round 2; `transfer` and `zoom` were red in their older committed reports as well. In the 60 km orbit of `eclipse` active and inactive P50 agree with `89e0bdd6` within 0.003 ms, so slot 0's mix with `universe_far_pixel` costs nothing measurable.
- **The E4 frame-thread CPU is at its line on `eclipse` and `thalassa`.** On `eclipse`, `universe.cpu_us.total` read P95 403–441 µs in all eight runs of both builds and P99 482–757 µs, above 500 µs in seven; on `thalassa` P95 421–429 and P99 518–543 µs in all four runs. Round 4's runs read P99 413–438 and 374–480 µs. The plateau lies in the `views` bucket (P95 272–301 µs), which also carries the report statistics. On every frame with a sink operation they rebuild the cut of all eight grids, and on other frames the cut of each grid with a pending upload; each rebuild walks the streamer's held chunks of all grids and sorts the grid's own (read in the code, not profiled). Selection P99 exceeds 500 µs on six routes (512–1,233 µs in the eight-route run; `eclipse` up to 1,408 µs in repeats); cp-stream is unchanged since `89e0bdd6`, where it was red too.
- **Thalassa.** U13's Thalassa pose (1° view, 404.9 px) reads a lit fraction of 0.48679 (gate 0.42–0.58). Its face pair, reported, differs from the D19 cube by 26.35 %: the expected ratio rose with the visible-surface faces from 0.2821 to 0.3221, the measured one in the committed reports only from 0.2310 to 0.2372 (error 18.10 → 26.35 %). The evaluator has gated face ratios for Kiesel only since WP-U6 (`f4c1dfc1`), whose report already listed Thalassa's face pair ungated (43.02 %). Thalassa's 120° chain takes the brightest of 72 eye azimuths about the sun direction (270°), because the default azimuth showed no lit face; it reads 22.184 % against the exact reference. At 45° and 60° Thalassa loses about 6 and 8 % of its light across 20 → 10 px; L32 (3) expected about 5–7 %.
- **Procedure and scope.** With one session for all passes, `probe handover`'s values depended on the passes before it (Glacia). Each pass now opens a fresh session; values moved by at most 0.36 points, and every pass still passes. Round 4 changed five files outside the round's list of files to change: `cp-render/src/voxel/scene.rs` (`light_grids` for the search region), `cp-app/src/universe.rs` (`UniverseStats.far_terrain`), `measure/acceptance.rs` (the guarded runs), `measure/radiance.wgsl` (a read-back window that follows a drifting body) and `universe/worlds.rs` (the `measure_roots` call, 10 added lines). MESSLAUF names four and calls `worlds.rs` a round-2/3 file, which it is not.
- **The merge.** From `0dc7985f` the branch and the sky package's round 3 merge without a textual conflict; `light.rs`, `evaluate.rs`, `photometry.rs` and `worlds.rs` change in separate hunks. Two breaks remain: the sky test `u16_kiesel_up_colours_the_night_sky` calls `sky_lighting` with its old seven arguments, and `acceptance.json` would mix two generations. The sky pre-report at `296bafe7` builds `Worlds` without voxel worlds and so meters `albedo · tint`. It cannot call `measure_roots` as built: registering a body's grid needs a scene object, and only a GPU scene creates one.

Decisions:
- (1) **D19 at load (§5.5, L32 (1), (10)).** Accepted as built, except the log of a failed root build. Before the first frame `Worlds::load` builds the eight root meshes of every body as the streamer's single jobs do and takes their candidates. A root that classifies empty, or whose mesh has no quad, counts as contributed without a candidate. The switch to the measured faces never reads the streamer's build state, so every body, Heimat included, uses its measured faces from the first frame; L32's "once all eight root chunks have contributed" happens at load. A later `prepare` of a root chunk replaces its candidates. A root whose build fails at load keeps its body on `albedo · tint` until the streamer prepares it; the failure is logged, and the next round adds that log. Whoever adds edits (E4 makes none) rebuilds every root chunk that an edit's receipt touches in the same way, so a root chunk that becomes void drops its candidates. The photometer's reference world takes its D19 faces from root builds made the same way in its own `Worlds::load`. L36 (5)'s CPU pre-report needs the same faces without a GPU. The bodies branch therefore adds an entry that measures a body's eight roots from its snapshot as `measure_roots` does, without a scene object, and that `light::calculate` reads by grid as it reads the runtime's faces; a CPU test holds both equal. With it the pre-report's exposure is the runtime's, as L36 (5) requires; this changes no L36 rule. §6.8 lists the 64 root meshes under start-up; their cost is judged with start-up on guarded runs (7).
- (2) **`rim.y` (§6.6, §6.7, L32 (6)).** Accepted as built. y is 1 while the body's geometry is drawn (point weight below 1, not hidden behind the sun, not hidden by a probe's isolation; slot 0 included, without `1 − w_s`), else 0. A body with y = 1 counts as a farther body for the clip against the sky only, with the weight `y·(1 − far.x)` (slot 0: y); cp-render reads y on the CPU. Reason: `far.x` = 0 cannot tell a drawn body from a pure point or one behind the sun, and the lane was reserved, so offsets and size stay. The next round adds a CPU test of the lanes that `light.rs` writes for a drawn body, a pure point, a body behind the sun, a body that a probe's isolation hides, and slot 0.
- (3) **`far_terrain` on every route (§6.8, §8.4, §9 U22, L32 (8)).** The line, ≤ 0.30 ms GPU P99 over the frames that draw it, is gated on every route U22 reads, not only on `night` and `eclipse`. This changes a measuring rule, the route scope, after seeing round 4's unguarded values. It stands under L26. L32 (8) and `ARCHITEKTUR.md` §7 charge the pass's 0.30 ms to the named reserve in game, on every frame that draws it. `night` and `eclipse` do not show the costliest state found, so the old scope measures the pass on two routes, not its cost in game. The change tightens the rule and changes no threshold: the number, the statistic, the frames and the three guarded runs stay; the old routes stay gated, so a result that passes the new scope passes the old one; the routes are U22's eight of L36 (10), not chosen from the values; and it adds no run, because L36 (10) already takes three on each. At `a30d9483` the pass draws on all eight routes (601 to 9,177 frames). A counted run without a drawing frame makes its route's `far_terrain` line not measurable, as the guarded reader already requires on `night` and `eclipse`; no route loses the line by not drawing. The guarded triples of the eight routes are L32 (8)'s idle measurement. L37 does not lower the line; lowering it later needs a new decision. The bench keeps reporting the P50, P95, P99 and maximum over the drawing frames, and their count. Above the line L32 (8) applies: the pass is changed, never the line; a line that still fails is accepted only with conditions, by the owner (L38 (4)); and a new code state gets a new triple only under L33 (6). Before the pass changes, the bench reports per frame the pass's time, the slots it hands over, the screen area of each such slot's reach rectangle, of the box around them and of the hulls' box, and whether a reach is the whole screen (§8.4). The next round compares them across t = 3.5–4.0 s (about frame 220) on `observer`. If the area steps there, it narrows the reach; otherwise it traces the state that changes with route time. Not adopted now: limiting the colour copy to the hulls' region. It would make `far_terrain` write into the TAA target and save the history, against §6.7, and it leaves the upper level unexplained. The lead decides on it only if a narrowed pass still exceeds the line on guarded runs. `ARCHITEKTUR.md` §7 needs no change.
- (4) **`sky_layer` and the galaxy march keep their scope (§9 U22, L33 (6)).** `sky_layer`'s 0.25 ms stays gated on `night` and the galaxy march's 0.6 ms on `zoom`'s frames from 300 pc, as L33 (6) and the bench have them. On every other route, and in the map's frames, `sky_layer` is reported, not gated, in E4. The map's sky pass draws every catalogue star beyond the nearest star (75,334 on `zoom`, against at most 5,513 on `kiesel`) and the galaxy on every pixel while its volume weight is above 0, and its frames read up to about 2.2 ms unguarded. That cost needs a budget of its own for the map view, which E5 sets; widening `sky_layer`'s gate now would make E4's acceptance wait on it (L38). `thalassa` (above 0.25 ms in one of three unguarded runs) and `eclipse` (about 0.023 ms of margin) are reported the same way.
- (5) **The lines each route carries (§9 U22, L36 (10), (11)).** Every route carries these time lines: the lighting lines of each group with requested frames, `overlay_3d`, the E4 frame-thread CPU, selection, start-up and `far_terrain`; `night` also carries `sky_layer`, and `zoom` the galaxy line. The guarded reader of L36 (11) gates exactly these. Each GPU line is the report's `p99_all` over its frame set: rank ⌈0.99·n⌉ of the n frames of the set, a frame without a timestamp counting as slower than every measured one; the frame counts above are these n. For the lighting lines, `overlay_3d`, the CPU lines, start-up and the galaxy line this writes down the routes on which the U22 arm of the evaluator has gated them; the routes and frames of `far_terrain` change by (3); `sky_layer` and the galaxy line keep theirs (4).
- (6) **Lighting deltas and cross-build comparisons.** The night rise of the A/B against `89e0bdd6` is a change of view, not of lighting code; MESSLAUF corrects its finding and its attribution of the rise to round 4's shader text. A comparison between two builds reports both builds' scene counters (chunks in the frustum, mean and maximum; stars drawn; frames of each lighting group) and claims an effect of code only where they agree; otherwise it compares views. This rule is for MESSLAUF's diagnostics; no gate reads a pair of builds. No same-view A/B is required, because U22 gates the paired delta of one bench process (L36 (10)). The paired deltas stay red on four routes. The bodies package lowers them by a code change on every route (L32), starting from round 2's finding that the `eclipse` peak lies on the sea at the cube edge (frames 1,980–2,400). No guarded run that reads the lighting lines starts before L34 (4)'s I14 check on the integrated tree, because its fallback can change the inactive pass.
- (7) **E4 frame-thread CPU, selection, start-up (§6.8, §8.4, §9 U22).** No rule changes. These lines are judged only on guarded runs (L36 (10)). The guard measures no foreign CPU load; the lock, the untouched desktop and the process clause of L36 (7), (8) stand for it, and no CPU clause is added. The gated value keeps the report statistics inside `views`; L37 does not take them out after a measurement. The bench reports their time on its own and, for every frame whose total exceeds 0.5 ms, its index and its bucket values (§8.4). The bodies package profiles the plateau and lowers it, so that the line stops depending on the machine; the first suspect is the cut rebuild of all eight grids on frames with a sink operation. Selection P99 (E3 A6) belongs to the streaming code, and the lead assigns it there. Start-up needs no action: 2,138–2,355 ms on the eight routes against 3 s.
- (8) **Thalassa (§6.6, §9 U13, U15).** U13's face-ratio clause names no body. The lead reads it as Kiesel's: the clause follows Kiesel's lit fraction, Thalassa's own clause is a lit-fraction bound, and U13's method and L32 (2) count face ratios among the gated values only at Kiesel's pose. The evaluator has read it so since WP-U6 (`f4c1dfc1`), and every report since has listed Thalassa's face pair ungated (43.02 % then, 18.10 % before round 4). This is a reading of the existing clause, not a threshold change (L26). U13's threshold cell stays as it is, its method cell records the reading, and no gate result changes. Thalassa's face pair stays reported; the next round finds its cause and enters it in MESSLAUF. The 120° pass keeps the eye azimuth about the sun direction, in 5° steps, at which `lambert_cube_flux` of the D19 faces is largest (270° in round 4), and reports it. Reason: at a crescent phase a cube can turn every lit face away from the eye, as at the default azimuth, and Thalassa's spin changes which azimuths do so, so an instant seen from Heimat would pick one by chance. This changes the reported pass's procedure after round 4's first run; no gate reads it. §6.6 states the measured loss across the band.
- (9) **`probe handover` in fresh sessions (§8.4, U15).** Accepted. Each pass opens a fresh session (GPU context, renderer and scene), and the probe fails without measured D19 faces. This changes the measuring procedure after round 4's values (L26): the shared session measured the order of the passes, not the hand-over. The probe no longer runs it, so round 4's shared-session values stay reported in MESSLAUF next to the fresh-session values.
- (10) **Files outside the round's list.** All five are ratified. The root builds stay in `Worlds::load`: it is the only constructor of the live scene and of the photometer's reference world, and the only code that has registered every grid when it runs. WP-U5 owns `universe/worlds.rs` (§10.1: `universe/**` except `measure/**`, which WP-U6 owns). MESSLAUF lists all five.
- (11) **Text that round 4 made stale.** §6.1 (5) now says that `far_terrain` multiplies in the overlapping hulls' `T_j` and that the hulls write only depth. §6.6 and §6.7 lose their remarks on round 3. §6.8 takes the measured 93,349,136 B. §10.1's D19 test also requires every body's faces at load and after a settle that refines Heimat.
- (12) **Order on the integrated tree.** First this entry's text. Then the bodies branch, which carries L32 (10) and the entry of (1) that L36 (1) and (5) need. Then the sky package's branch, with its `light.rs` test moved to the new `sky_lighting` signature. Then one regeneration of `acceptance.json` from reports of the integrated tree, never a mix of two generations. U16's judged probe follows the sky branch and its pre-report (L36 (1), (5)), and U18's check run follows the merge (L38 (1)). Next L34 (4)'s I14 check. Then every code change that U22's lines wait for ((3), (6), (7)) and the guarded reader of L36 (11). A step that a later change of the code state can move (U16's judged probe, U18's check run, L34 (4)'s I14 check, the regeneration of `acceptance.json`) runs again on the code state submitted for acceptance when that change touches what it measures; only that report counts (L36 (1), (10), L38 (1)). Then the idle recording of L36 (8) and, last, three guarded runs on each of the eight routes, after the last such step. A failed triple stays listed (L33 (6)).

Thresholds unchanged: U13's ±0.05, 10 % and 0.5 ± 0.08, U15's 15 % and 3 %, and every U22 line, `far_terrain`'s 0.30 ms, `sky_layer`'s 0.25 ms and the galaxy march's 0.6 ms included. Open: the guarded runs of all eight routes and every U22 time line with them; the failed-root-build log and the GPU-free root measurement of (1); the lane test of (2); the cause of `far_terrain`'s upper level and the pass change it needs, and `thalassa`'s margin at a lowered clock; the map's sky cost and `sky_layer` on `eclipse` and `thalassa`, reported (4) and taken up by E5's budget work; the lighting deltas on four routes; the CPU plateau; selection (streaming code); Thalassa's face ratio; L34 (4)'s I14 check; the reviews' ten nits; U16 on the integrated tree (L36); U17 (Kiesel's 28 L19 cracks under L38 (2), and Thalassa's refine lag, 267–383 ms P99 in single unguarded runs); U18's fresh check run (L38 (1)); the old reports of `transfer`, `zoom`, `telescope` and `observer`, the crate-gate reports and the E3 reports, regenerated on the code state submitted for acceptance; U25.

**L38 – the plan for E4's acceptance (the owner and the lead, 2026-12-06).** The owner wants to reach E6–E8 soon and fixed the criteria on which E4's acceptance is asked. Decisions:
- (1) U16, U18 and U22 must pass: U16 on the integrated tree under L36's rules, U22 from guarded runs (L36 (7)–(10)), U18 on a fresh check run of the integrated tree. Every gate that passes now must still pass on the integrated tree.
- (2) U17 may be accepted with conditions. The crack package's next round works on Kiesel's L19 cracks; those it does not close are listed with their L19 counts and move to E6 (terrain 2.0).
- (3) U25 gets at most three beauty rounds once the other gates pass; then the owner decides, and open findings move to E5. *Amended by the owner on 2026-12-07:* two beauty rounds, starting on the integrated tree before the remaining gates (U16, U18, U22) are measured; the judges see the E4 showcase (§8.5, 32 shots and 4 motion pairs), because U11 holds the E2 and E3 showcases identical to their accepted state. Then E5 starts while the remaining E4 measurements finish; every fix of a round keeps U1–U24 as they are. *Accepted by the owner on 2026-12-08:* after round 2 (scores 5.32 → 5.68, synthesis in the beauty folders of rounds e4r1 and e4r2) and its fixes, the owner accepts E4's beauty state (U25 by the owner's decision, L38 (4)); round 2's open E4 items O4, O6, O7 and the rest of O8, and every finding scoped to E5, are conditions at the start of E5; findings scoped to E6 and E7 go to their idea files.
- (4) U16's and U22's measuring rules stay as L36 and L37 leave them. A gate that still fails is fixed in the rendering or, by the owner's decision, accepted with conditions; it gets no further rule change.
- (5) E4 is accepted by the owner, as E1–E3 were; this entry fixes what the owner is asked to accept.

Thresholds unchanged.

**L39 – Zephyr at the night start: the pre-report of L36 (5) (the lead, 2026-12-06).** The CPU pre-report on the
sky package's round 4 (`35142b0a`, with the D19 faces of L37 (1)) keeps the dark instant's star conditions: 716
detections, 91 uncrowded class (b) tracks, an uncrowded (b) and (c) share of 94.3 % (an upper bound) and a gated
value of 1.043 %. It predicts no uncrowded planetary point at the night start. The only point there, Zephyr
(1.807 px), has a drawn catalogue star of V 5.834 at (2.87, −4.58) px in all 64 frames of its aimed pan, with a flux
ratio of 1.1 × 10⁻⁶ to Zephyr. Under L36 (2) every drawn star of V ≤ 6.5 counts whatever its flux, so Zephyr's pan is
reported, not gated, and U16's clause for a gated point at the night start would fail on crowding alone. Decisions:
- (1) The judged `probe shimmer` of L36 (1) runs as planned on the integrated tree. No rendering change is ordered,
  because the image is not at fault: a catalogue star's position is. U16 is not declared not measurable: every other
  clause gets its judged values.
- (2) No rule changes (L38 (4)). L36 (2)–(4) stay as written, the reach for faint drawn stars included.
- (3) If the judged probe confirms the finding, the lead asks the owner under L38 (4) to accept U16 with conditions:
  Zephyr's pan at the night start is reported with its undivided and flux-normalised values, its isolated value and
  the neighbour's flux ratio, and the owner judges whether its value within U16's 2 % stands for the clause. Any other
  U16 clause that fails is fixed in the rendering (L38 (4)).
- (4) On 2026-12-19 the owner accepted the night-start Zephyr clause with conditions
  ("Mit Auflage annehmen"), as L38 (4) requires. The judged Vulkan run of c0269906
  confirms the neighbour (relative flux 1.1208 × 10⁻⁶). The acceptance covers only this
  clause. Retain the crowded flag
  and publish the raw and flux-normalised values (0.039019 % and 0.032652 %) alongside
  the isolated pair (0.037179 % and 0.030418 %). Recheck the same cause and the 2 % bound
  on the integrated build. This covers neither the other U16 failures nor E4 as a whole.
  The evaluator continues to report its original result.

Thresholds unchanged.
