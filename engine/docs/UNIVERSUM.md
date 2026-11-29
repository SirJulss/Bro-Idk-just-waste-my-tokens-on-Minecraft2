# E4 – Universe (contract)

**Status:** binding for milestone E4: accepted by the lead on 2026-11-28 with the decisions of §14,
which win over any rule above they change. Read it together with
`ARCHITEKTUR.md` v3 (the "contract"), `STREAMING.md` (E3) and `PHYSIK.md`. Where this file needs
one of them to change, §12 gives the proposed text; those documents stay authoritative until the
lead applies it. Synthesised from three independent designs and two judge verdicts. The base is
the design "bild" (highest summed judge total: bild 90, nahtlos 89, zukunft 85); the grafts, the
resolved must-fix items and the corrected factual errors are recorded in §13.

**Emphasis.** E4 is accepted on what a player sees and on the data later milestones build on:
- bodies in the sky at their true size, place, phase and brightness, lit by their own sun, with
  square eclipses; a moon that is a real streamed cube with terrain;
- points and stars that never shimmer; a day sky and a night sky;
- flights from Heimat to Kiesel and to a planet without a loading screen, and a patched-conic
  transfer with an exact SOI hand-over;
- a map camera that zooms from one block to the whole galaxy without a cut;
- telescopes as real second cameras with their own focal length (repo `docs/SPIELPLAN.md:140-147`);
- `Conic`, SOI table, atmosphere density and r_K built and tested headless
  (`ARCHITEKTUR.md:623`), with interfaces that fusion drives, warp, saves and co-op can use
  unchanged (repo `docs/SPIELPLAN.md:85-88`).

**Conventions.**
- Units: m, s, kg, rad, px, bytes. "px" without qualifier = pixels of a 1080-line reference
  viewport at 60° vertical FOV, focal length `f = 935.3 px` (`STREAMING.md:95`). "Lighting units" =
  the unit of `cp_render::voxel::Lighting::sun_color`; E2 maps the sun above Heimat's air to
  `SUN_TOP = 4.0` (`cp-app/src/scene/sky.rs:59-60`).
- *Shall* is binding, *may* is allowed. **(A)** = assumption decided without measurement: the first
  E4 bench or beauty round confirms or corrects it, and a failed assumption is reported, never
  silently changed. **(D)** = derived here from cited values (script-checked on 2026-11-28).
- Paths as in `STREAMING.md:16-17`: `crate/path:line` is relative to `engine/crates/`;
  `X.md` without directory = `engine/docs/X.md`; `home.toml` = `engine/content/base/systems/home.toml`;
  `src/…` = the frozen prototype (quarry only); "repo docs/" = `docs/` at the repository root.
- Lines were read on 2026-11-28 between 04:30 and 05:10 while E3 was being built. cp-universe,
  cp-core, home.toml and the prototype were unchanged since 2026-11-26. In E3-owned files lines
  move: at reading time cp-stream had WP-D's files but no `src/produce/` (WP-E); cp-app had no
  `stream_glue.rs`, `generators.rs` or `scene/cube.rs` (WP-G not landed); cp-render had the new
  `voxel/{hiz.rs, depth.rs, memory.rs}` (WP-F in progress); cp-worldgen had `src/cube/` (WP-B).
  Builders locate code by the quoted names and re-read every file before changing it. Every E3
  type cited here exists at least as a signature frozen on E3's day 0 (`STREAMING.md:1619-1620`).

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
   post-TAA pre-exposed sky layer (sun disc, points, stars, Milky Way, galaxy volume),
   flux-conserving geometry↔point hand-over, telescope views, the map overlay.
4. **Hook batch** (WP-U0, §10.2): small, default-off changes in E3-owned files, made by their
   owners or the integrator after E3's WP-F, WP-G and WP-H have landed.
5. **cp-app** (§8): `cpe universe run|shot|bench|probe` with routes, the E4 showcase, benches,
   probes and the acceptance runner.
6. **Content request C1** (§10.2): photometry, air, generator parameters and galactic tilt for
   `home.toml`, applied by its owner (WP-G, `STREAMING.md:1592`) or the lead.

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
| cross-grid occlusion in cp-stream (`STREAMING.md:1106`) | later | not needed: far bodies are root-only at every home-system distance (§5.6) |
| catalogue v2 (bright stars beyond 50 pc) | deferred | the catalogue stays v1 with its pinned digest (`cp-universe/src/catalogue/tests.rs:60-70`); §6.4 lists the option |

E4 changes no cp-core file (P1 owns `cp-core/src/det.rs` and `engine/clippy.toml`,
`ARCHITEKTUR.md:226-227`; E3 kept cp-core unchanged for the same reason, `STREAMING.md:1765`),
no E2 scene and not E3's `cube` scene.

### 1.3 Preconditions and parallel work
- E4 is built after E3's WP-F, WP-G and WP-H have landed (repo `docs/STAND.md:18-20`), and with
  them WP-B, WP-D and WP-E (`STREAMING.md:1593, 1609`). E4 packages edit only paths E3 leaves free
  (`STREAMING.md:1485-1488, 1574-1576`); every change inside an E3-owned file is a hook (§10.2).
- E3's integration and beauty loop may still edit WP-F, WP-G and WP-H files
  (`STREAMING.md:1629-1631`). Every hook is additive, default-off and covered by gate U11.
- WP-G is cp-universe's only consumer (`STREAMING.md:1314-1336`; risk R15 at `:1653`): it uses
  `load_systems`, `find`, `CubeDef`, `body_to_lattice`, `gravity().field` and `body_frame`. These
  keep signature and behaviour; every pin stays (ephemeris bits `cp-universe/src/system/tests.rs:422`,
  r_K `cp-universe/src/gravity/tests.rs:432`, catalogue digest `cp-universe/src/catalogue/tests.rs:60-70`).
- P1 builds in parallel and consumes cp-universe (`PHYSIK.md:27`). During E4, cp-universe is owned
  by WP-U1 and WP-U2 (§10.1); P1 requests changes there. `UniverseView` is frozen on E4 day 0.

---

## 2. Terms, invariants, numbers

### 2.1 Terms
| Term | Meaning |
|---|---|
| system frame | inertial, origin at the root star (children do not pull their parents, `cp-universe/src/system.rs:5-16`); axes = galaxy axes rotated by the system's placement (§3.8) |
| body frame | rotating, body-fixed, origin at the cube centre, `FrameId::Body` (`cp-universe/src/lib.rs:32-36`); lattice = body + o (`cp-universe/src/body.rs:7-15`) |
| inertial body frame | origin at a body's centre, moving with it, system axes, not rotating: `RefFrame::Inertial(b)`; orbits and conics live in it (`cp-universe/src/orbit.rs:3-5`) |
| scene | a physics scene (`PHYSIK.md:18`): `Scene::Body(b)` for every planet and moon, `Scene::System` for everything outside every planet's SOI; the root star has no body scene |
| displayed view | the one camera rendered this frame: eye, telescope or map (I5) |
| render frame F | the frame whose axes render space uses (`ARCHITEKTUR.md:60`): a body frame or the system frame (§4.4) |
| environment body N | the cube body the eye camera is "at" (§4.4); its pixels use light slot 0 |
| light slot | 0–15 per render object, written to the G-buffer albedo alpha as `1 − slot/255`; 0 = N; 1–15 = other drawn bodies ("far bodies") |
| level ρ(p) | the blended distance of the gravity model; the potential is a strictly monotone function of it, so its level sets are the equipotentials (`cp-universe/src/gravity.rs:9-28, 358-424`) |
| altitude a(p) | `ρ(p) − R`: the one altitude of the engine (I11); above face centres it is the geometric height |
| sky layer | a pre-exposed `Rgba16Float` image of everything at infinity or drawn as a point, recorded after TAA without jitter and added in composite (§6.4) |
| T | transmittance to space of the camera's clouds: `1 − cloud alpha` on background pixels, 0 on geometry; resolved by TAA (H-F2, H-F7) |
| point | a body below its hand-over band, or a star: an energy-conserving splat in the sky layer |
| hand-over band | edge-on size `s = edge·f/d` from 4 px down to 2 px: geometry fades out (object fade), the point fades in |
| distance scale s | photometric metres per system metre of a system (home: AU / 8,192 km, §3.7) |
| rebase | a change of F: the renderer re-expresses its previous camera and previous object poses in the new frame (H-F5), so neither TAA nor LOD transitions cut |
| eye quantisation | the GridView eye that E4 holds for a far grid until the eye moved 1 % of its distance (§5.3) |

### 2.2 Invariants (binding)
- **I1 One clock.** Simulation time is the `Tick` (`cp-core/src/time.rs:24-43`). Every cp-universe
  query takes a tick or a `SimTime` (§3.2); simulation code passes whole ticks, only rendering
  passes a fraction. Seconds are derived from ticks (`cp-core/src/time.rs:36`), never accumulated.
  Every system's epoch is tick 0.
- **I2 Derived universe.** Everything cp-universe returns is a pure function of content (system
  files, catalogue version and seed) and a `SimTime`, bit-identical on every machine
  (`ARCHITEKTUR.md:128-147`). The universe is never replicated (only the tick travels) and never
  saved (only identities, §3.10).
- **I3 Exact conversion.** States move between frames only through `BodyFrame` operations in f64
  (`cp-core/src/frames.rs:79-151`). A scene or render-frame change moves a point by ≤ 1e-6 m and a
  velocity by ≤ 1e-9 m/s (§4.6); `PHYSIK.md:341` demands < 1 mm and < 1 mm/s.
- **I4 Camera-relative f32 only.** Absolute positions never enter an f32 (`ARCHITEKTUR.md:126`);
  every object is composed in f64 around its integer anchor voxel
  (`cp-render/src/voxel/camera.rs:275-310`).
- **I5 One displayed camera per frame.** Eye, telescope or map. Telescope and map are cp-stream
  `Frustum` views with their own focal length; the player's eye stays the `Primary`
  (`STREAMING.md:94, 106-108`).
- **I6 Rebase, never cut, on frame changes.** A change of F or N rebases; it neither resets the TAA
  history (`cp-render/src/voxel/taa.rs:117-126`) nor sets `StreamFrame.taa_cut`
  (`STREAMING.md:333-334`). TAA cuts happen only at declared events: telescope entry, exit and
  eyepiece change (FOV changes always cut, `taa.rs:125`), teleports, and shot set-up.
- **I7 One representation.** In every frame a cube body is its octree, or a point, or (inside the
  hand-over band) both with complementary weights; the star is an analytic disc or a point.
  Occlusion by geometry excepted, nothing is drawn twice at full weight and nothing vanishes.
- **I8 Light is per body.** Each body is lit from its own sun direction with inverse-square
  irradiance on its system's distance scale, receives planetshine from its brightest neighbour,
  is shadowed by its own cube (own-body horizon) and by occluder boxes (eclipses), and far bodies
  are seen through the camera's atmosphere and under its clouds.
- **I9 The sky never shimmers.** Sky-layer content is evaluated analytically every frame from
  exact directions, without jitter, as energy-conserving splats; it never enters a TAA history.
  Content behind geometry is weighted by the TAA-resolved T; points in front of geometry are
  depth-tested and drawn at full weight.
- **I10 Continuous brightness.** Across the geometry↔point and catalogue↔volume hand-overs a
  body's integrated flux changes by ≤ 3 % per frame of a slow zoom and stays within ±15 % of its
  analytic value (U15).
- **I11 One altitude.** Air density, the atmosphere boundary, the space factor, cloud and fog
  decisions, the speed law and the HUD all use `a(p) = ρ(p) − R` of the body concerned. The
  maximum-norm height of E3's interim lighting (`STREAMING.md:1333`) stays inside E3's cube scene.
- **I12 One budget.** All grids share E3's caps (I7, `STREAMING.md:123-124`); E4 adds no per-body
  cap. Every grid appears in every `StreamFrame`, in `GridId` order.
- **I13 No loading screen after start.** One Settle at scene start; afterwards Realtime mode for the
  scene's life (`STREAMING.md:1288-1295`). Routes contain no Settle and no blocking wait (I8 of
  `STREAMING.md:125-127`).
- **I14 Additive hooks.** Every hook keeps the E2 and E3 images at its default (U11): setters, new
  structs, new traits, never new fields in `FrameInput`, `Lighting` or `ObjectDesc`
  (`STREAMING.md:807-813`, D24 at `:1760`).
- **I15 Bodies are data.** A new body, system file or generator configuration needs no code
  change (`ARCHITEKTUR.md:22`): generator, generator parameters, atmosphere, photometry and
  placement come from the system file (§3.9).
- **I16 Determinism.** cp-universe follows `ARCHITEKTUR.md:128-147`. Universe routes and shots in
  Deterministic mode are pure functions of content, route and frame index on one machine and
  driver (as `STREAMING.md:135-137`).
- **I17 Co-op neutral.** Telescope and map residency is client-side render residency (generated
  terrain is never sent, `ARCHITEKTUR.md:550-551`). Every gameplay-relevant observation (what a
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
| splat | pixel-integrated isotropic Gaussian, σ = 0.6 px, 5 × 5 px footprint renormalised to Σ = 1 (A) |
| glare of bright points | Moffat β = 2.5, r₀ = 2 px, truncated at 16 px, ≤ 8 % of the energy, energy conserved (A) |
| light slots / occluders | 16 per frame / 8 per frame, ≤ 2 per receiving slot |
| SOI hysteresis (physics) | `SOI_MARGIN = 0.005`: enter a child at `d < 0.995·R_c`, leave the current SOI at `d > 1.005·R` |
| N rule | N = argmin of `a_b` over cube bodies with `a_b < 25·R_b`; switch to M when `a_M < 0.8·a_N`; N is lost above `27.5·R_N` |
| eye speed law | `v = f·(10 + a)` m/s, capped at 2e7 m/s; `f = 1`, × 5 with Shift, the wheel scales f by 2^k, k ∈ [−6, 0]; `a` = smallest altitude over the cube bodies (above the generated surface for N), `‖p‖ − 1.5·R_sun` for the star |
| route speed | ≤ 321 m/s below 2 km altitude (`STREAMING.md:1355`); `0.5·(10 + a)` above |
| TAA cut distance | eye and telescope `max(50 m, 0.1·a)` (`STREAMING.md:985-987`); map `max(50 m, 0.2·D)` |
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
(`STREAMING.md:158-163`).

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

- `r_K = √3·1.375·R` (Heimat's 48.8 km in `PHYSIK.md:101`). Every air reach lies inside r_K
  (worst Zephyr, 0.864·r_K); the max-norm corners would lie outside r_K on Heimat, Thalassa and
  Zephyr.
- Relikt's air reach (17,335 m) exceeds today's validation reach `√3R + h` = 17,088 m
  (`cp-universe/src/system.rs:838-839`); `√3(R + h)` bounds it, because `ρ ≥ r/√3` wherever the
  cube distance mixes with `r` (`gravity.rs:316-321, 410-418`). §3.9 tightens the rule.
- Base caches sum to 443.5 MiB (D), against 1 GiB for eight 128 MiB defaults
  (`cp-voxel/src/world.rs:25`). Ground maps sum to about 29 MB (D: `6·(edge/64 m)²·4 B` per body).
- Every root set is 35–45 cells across, above the 16 of `ARCHITEKTUR.md:605` (D).

### 2.5 Sky numbers (D)
**Sizes at closest approach (60°, 1080 lines).** Kiesel from the start point S (109.3 km): 47 px,
2.88° (the 2.6° of `home.toml:106-107` holds at the 120 km centre distance,
`cp-universe/tests/home_system.rs:117`). Sun: 16.0 px, angular radius 0.008545 rad (70 km at
8,192 km, `home.toml:43, 89`; `daylight` uses 0.00465, `cp-app/src/scene/sky.rs:190`). Thalassa
16.2 px, Glacia 7.7, Ignis 5.4, Zephyr 2.8, Cinder 1.98, Relikt 1.49. Seen from Heimat Thalassa is
always ≥ 2.5 px (14,192 km at most), Relikt and Cinder are points.

**Telescope LOD** (τ = 6, `STREAMING.md:1050-1065`; drawn leaves on Kiesel 105 km from its root
box, body width): 60° roots (level 7, e = 0.19); 20° roots; 3.5° level 5 (32 m cells), 889 px; 2°
level 4 (16 m), 1,557 px; 1° level 3, 3,114 px; 0.25° level 1 (2 m), 12,455 px. Thalassa at
2,190 km: level 9 / 8 / 7 / 5 at 3.5° / 2° / 1° / 0.25°. Heimat seen from Kiesel: level 9, 327 px
(19.6°).

**Telescope demand** (Frustum views never occlude, `STREAMING.md:1106`; level-4 chunks are 512 m).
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
Heimat: solid angle 2.294e-4 sr, mean radiance 17,438 lighting units above the air. A magnitude-0
star: 8.05e-11 lighting units, 7.05e-5 per 60° pixel (1.143e-6 sr), at the f16 minimum normal
6.1e-5; magnitude 6: 2.8e-7; so the sky layer is pre-exposed.

**Eclipses.** Kiesel's umbra is 335 km long (≫ 120 km); on Heimat's facing face (99.5 km behind
Kiesel's centre) it is 3.87 km wide with 1.70 km of penumbra on each side. At a shadow speed of
≈ 167 m/s (A: face-on) totality lasts ≈ 23 s at a point and the whole eclipse ≈ 43 s; home.toml's
"strip a few km wide" (`home.toml:139-142`) agrees. Heimat's umbra at Kiesel is ≈ 39.5 km wide, so
every full moon is total (120–300 s, `cp-universe/tests/home_system.rs:318-354`).

**Motion.** Kiesel crosses Heimat's sky at 6.36e-4 rad/s: 0.0099 px per frame at 60°, 0.33 at 2°,
2.6 at 0.25°; untracked it leaves a 2° view in 55 s and a 0.25° view in 7 s. In Heimat's rotating
frame Kiesel moves at ≈ 76–105 m/s (its orbit is inclined 29.5° to Heimat's equator,
`home_system.rs:119-121`). Heimat's surface moves at 13–18 m/s in Kiesel's locked frame (the spin
axes are ≈ 24° apart, `home_system.rs:124-127`), ≈ 16 m/s (D), i.e. ≈ 8 px per frame for terrain
1 km away in a 2° view. Stars turn 0.014 px per frame at 60° (sidereal day 6,912 s, `home.toml:79`).

**Phase error of a global sun.** One sun direction for every pixel would light Thalassa wrongly by
43° at greatest elongation (47.1°), by 107° at 30° elongation beyond the sun and by 168° at 5° (D).

**Lighting-pass sun edge.** Today's disc is `smoothstep(cos r − 2e-6, cos r + 2e-6, cosine)`
(`cp-render/src/shader/wgsl/voxel/lighting.wgsl:305-310`): a soft ramp of `4e-6/sin r` = 4.7e-4 rad
at r = 0.008545 rad, i.e. 14.5 px in a 2° view (26.6 px at 0.00465 rad). The f32 steps of the
cosine at the edge are ≈ 7e-6 rad (0.2 px).

---

## 3. cp-universe API (WP-U1, WP-U2)

### 3.1 Crate rules
- Deterministic crate (`ARCHITEKTUR.md:129-130`): transcendental functions only through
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
with `FixedClock::alpha` (`cp-core/src/time.rs:121`); bodies need no pose interpolation because the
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
  `to.velocity_to_body(p_s, v_s)` (`cp-core/src/frames.rs:79-122`). Parent ↔ child pairs compose
  through `frame_in_parent` without system coordinates (`cp-universe/src/system.rs:396-420`).
- `FrameId::Construct` has no `RefFrame`: physics owns construct poses.

### 3.4 Conic (`conic.rs`, WP-U1)
A two-body trajectory of a massless body around a centre with gravitational parameter μ, in the
centre's inertial body frame, for every eccentricity (radial and parabolic included), a pure
function of the tick. The centre is not stored: it is the centre of the scene that holds the
conic (`PHYSIK.md:45-48`).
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
    pub fn from_orbit(orbit: &KeplerOrbit) -> Self;                 // epoch Tick(0), KeplerOrbit::state(0)
    pub fn mu(&self) -> f64;  pub fn epoch(&self) -> Tick;  pub fn defining_state(&self) -> OrbitState;
    pub fn kind(&self) -> ConicKind;  pub fn is_radial(&self) -> bool;   // |h| < 1e-12·|r0|·|v0|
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
- **Encoding.** 64 bytes, little-endian: μ (f64 bits), epoch (u64), r0 xyz, v0 xyz (f64 bits).
  `decode` rejects non-finite values and truncated input with an error, never a panic. These are
  the conic bytes of the physics save section and `state_hash` (`PHYSIK.md:264-265`).
- **μ.** A conic's μ is its centre's μ alone (massless body). Body orbits keep `μ_parent + μ_body`
  (`cp-universe/src/system.rs:779-781`), so a ship co-moving with Heimat in the system scene drifts
  by the 0.57 % difference (μ_H/μ_S = 1/176, `home.toml:46`); accepted and documented.
- **Cost** (A, measured by U1 on the baseline in WP-U1's first days): `state_at` ≤ 0.25 µs on the
  elliptic branch, ≤ 1.0 µs on the universal one, release, one thread. 2,000 rails bodies at
  0.2 µs would take the whole 0.4 ms of PHYSIK's B5 (`PHYSIK.md:310`), hence the lazy-pose proposal
  P7 (§12).

### 3.5 Gravity: level, altitude, up, r_K (`gravity.rs`, WP-U2)
```rust
impl GravityField {
    /// r_K: beyond it the field is exactly Kepler's in every direction. Cube:
    /// CubeGravity::kepler_radius (gravity.rs:322-324); sphere: its radius (gravity.rs:470-476).
    pub fn kepler_radius(&self) -> f64;
    pub fn reference_radius(&self) -> f64;            // half edge or star radius
    pub fn level(&self, position: DVec3) -> f64;      // ρ(p); a sphere: |p|
    pub fn altitude(&self, position: DVec3) -> f64;   // level − reference radius
    pub fn up(&self, position: DVec3) -> DVec3;       // −normalize(field(p).acceleration)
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
pub struct Atmosphere { /* def, reference radius, reach */ }
impl Atmosphere {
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
  everywhere and exactly 0 at and above the top.
- **Shape.** a = ρ − R, so density is constant on equipotentials. Up to `outer_start = R/20` above
  the surface the level sets are the rounded-cube shells: sea level at edges and corners lies at
  a = 60 m and 94 m (the rounded maximum, `gravity.rs:181-196`), so its density is 96–98 % of ρ0 at
  H = 2.5 km (D). Higher up the shell is thinner where the outer band steepens gravity and bulges
  towards a sphere: Heimat's top over the corners lies at r = 41,308 m, 6.0 km along the diagonal
  above the rounded corner and 3.4 km above the face planes, against 8 km over the face centres (D).
- **Consequence.** `R + top < r_K` for every body (validated, §3.9), so `r ≥ r_K` implies vacuum
  and "periapsis ≥ r_K" alone makes a conic leave the air (`PHYSIK.md:95`; change P1).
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
/// Visible share of the star's disc from `observer` past the occluder boxes.
pub fn disc_visibility(observer: DVec3, star: DVec3, star_radius: f64, occluders: &[Obb]) -> f64;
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
- **Eclipses (normative).** `disc_visibility`: gnomonic projection of each occluder's 8 corners
  onto the plane perpendicular to the star direction, the convex hull (a box's silhouette), the
  exact area of disc ∩ polygon by edge integrals, product over occluders (A: overlaps are rare),
  limb darkening ignored (A). A cube body's occluder is its reference cube (relief < 3 % of R, A).
  The same algorithm runs in f32 in `universe/eclipse.wgsl` (§6.3). Gnomonic error ≤ 0.25 % of
  area at α ≤ 0.05 rad (D). Square shadows follow from square bodies.
- **Insolation and events.** `insolation`: direction to the star in the body frame, `L/(4π(s·d)²)`,
  `visible` with every other body as occluder. `sun_events` steps 60 ticks and bisects to the tick
  for rise and set (`n·ŝ = 0`) and eclipse begin and end; route and showcase time searches use it,
  E8 site event skipping later (`ARCHITEKTUR.md:541-546`). `sky_objects` is deterministic, so a
  server can decide what a telescope resolves (I17).
- **Colours.** `ColorLut` (in `sky.rs`): 256 log-spaced temperatures 1,000–50,000 K from
  `blackbody_color` (`cp-universe/src/catalogue.rs:478-507`), linear interpolation; one colour
  costs 81 spectral samples today (`catalogue.rs:478-490`).

### 3.8 Placement, galaxy, star sky (`placement.rs`, `galaxy.rs`, `sky.rs`, WP-U2)
```rust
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
pub fn bake_volume(size: [u32; 3], out: &mut [[f32; 2]]);       // emission, dust absorption
pub const GALAXY_BAKE_VERSION: u32 = 1;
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
  band. C1 proposes `galactic_tilt_deg = 60.2` (the real ecliptic's angle): a rotation about X keeps
  the galactic centre (−X from home) on the ecliptic, as in the real sky. Only directions change;
  positions, ids, the exclusion radius and every catalogue pin stay.
- **Milky Way.** `milky_way_radiance`: line integral (128 steps to 25 kpc) of the luminosity density
  of stars too faint to be drawn, through a dust model (thin disc of 100 pc scale height,
  arm-modulated) for absorption and reddening (A), excluding the 50 pc catalogue sphere;
  `bake_sky_rows` fills rows of an octahedral map (cp-app parallelises it; cp-universe has no
  cp-jobs). Physical surface brightness ≈ 2e-8 lighting units (≈ 20.5 mag/arcsec², D).

### 3.9 Schema and validation (`schema.rs`, `document.rs`, `params.rs`, `system.rs`, WP-U2)
New **optional** keys; the closed key sets grow with them (`cp-universe/src/schema.rs:62-99`) and
unknown keys stay errors with file and line (`schema.rs:46`). The current `home.toml` loads
unchanged with the defaults of §2.3.

| Scope | Key | Rule |
|---|---|---|
| `[system]` | `distance_scale` | > 0; default AU / first planet's semi-major axis |
| `[system]` | `galactic_tilt_deg`, `galactic_node_deg` | finite; default 0 |
| star | `temperature_k`, `luminosity_solar` | 500–1e6 K; > 0; defaults 5,772 K, 1.0 |
| cube body | `albedo`, `tint` (`"#rrggbb"`) | 0 < albedo ≤ 1 |
| cube body | `[body.atmosphere]`: `surface_density_kg_m3`, `scale_height_m`, `taper_m`, `extinction = [r, g, b]`, optional E5 `rayleigh_per_m`, `mie_per_m`, `mie_g`, `absorption_per_m`, `tint` | only with `atmosphere_height_m > 0`; positive finite; `0 < taper ≤ top` |
| cube body | `[body.generator_params]` | any keys: scalars, arrays, single-line inline tables; stored as an opaque `ParamTable` |

- The reader already supports sub-tables of the last element of an array of tables
  (`[body.orbit]`) and single-line inline tables (`cp-universe/src/document.rs:4-10`), so
  `[body.atmosphere]`, `[body.generator_params]` and `palette = { grass = "cubeplanet:gravel" }`
  need no reader change.
- **Storage.** `SystemDef::details(id) -> &BodyDetails { atmosphere, photometry, star_light,
  generator_params }`, built by the loader or by `SystemDef::new_detailed(key, name, bodies,
  details)`; `SystemDef::new` = `new_detailed` with defaults.
- **`ParamTable`** (`params.rs`): entries sorted by key; `get`, `iter`, `write_canonical` (fixed
  order, LE, f64 bits, strings as bytes), `hash` (FNV-1a of the canonical bytes). cp-universe never
  interprets it; cp-app maps it to a generator configuration (§5.1), and that configuration and its
  palettes enter `GeneratorIdentity.macro_hash` (`STREAMING.md:642-645`), so changed parameters are
  a new identity for caches, saves and joins (`ARCHITEKTUR.md:506-509`).
- **Tightening 1: reach.** The validation reach of a cube body's corners and air becomes
  `√3·(R + top)` instead of `√3·R + top` (`cp-universe/src/system.rs:838-839`), a true bound of the
  air shell (§2.4).
- **Tightening 2: air inside r_K.** Every body with air needs `R + top < r_K`, i.e.
  `top < 1.3816·R` (D).
- `home.toml` passes both (D): Kiesel's periapsis is 117.6 km against 49,329 + 4,763 m; every own
  reach lies inside its SOI (Heimat 49.3 km vs 1,036 km … Kiesel 4.8 km vs 11.7 km); every air top
  lies below its r_K (§2.4). Tests that pin the old boundary are updated with the reason stated
  (`ARCHITEKTUR.md:162-163`).

### 3.10 Identity and persistence (`identity.rs`, WP-U1)
```rust
impl SystemDef { pub fn canonical_hash(&self) -> u64; }   // fixed field order, LE, f64 bits, keys and details included
pub struct BodyTable { /* (key, BodyId), sorted by key */ }
impl BodyTable {
    pub fn new(system: &SystemDef) -> Self;
    pub fn persistent(&self, body: BodyId) -> Option<u32>;  pub fn body(&self, index: u32) -> Option<BodyId>;
    pub fn write(&self, out: &mut Vec<u8>);
    pub fn read(bytes: &[u8], system: &SystemDef) -> Result<Self, IdentityError>;   // remaps by key
}
```
- `FrameId` derives `Serialize` around a session-local `BodyId` (`cp-core/src/ids.rs:168-180`) and
  PHYSIK's save section will store scenes (`PHYSIK.md:264`). Persistent data therefore stores
  bodies as indices into the key-sorted `BodyTable` written with the save, never raw `BodyId`s
  (change P8). A body key missing on load is an error; inserted bodies are remapped.
- **Body-id base rule (data contract, I18).** The home system keeps `0..n−1`. A later loaded system
  gets ids from a base above every id used in the session; ids are never reused in a session; GridIds
  and disk keys stay valid (`STREAMING.md:338-340, 786-801`). E4 builds no second system.

### 3.11 Procedural systems and warp (contract only)
- A procedural system is a pure function `procedural_system(entry: &StarEntry, version: u32) ->
  Result<SystemDef, DefinitionError>` of the star's id, seed (`cp-universe/src/catalogue.rs:95, 401`),
  temperature, luminosity and the generator version; keys `cubeplanet:s<16 hex digits of the id>`
  and `…_b<n>`; generators and parameters as data; validated by `SystemDef::new_detailed`;
  placement = the star's id and position and an orientation from its seed; elements valid at tick 0
  (I1), so a system visited late shows its planets where they are. Large telescopes showing
  planets of other stars (repo `docs/SPIELPLAN.md:143`) use `sky_objects` of such a system.
- Warp is a stage transition at a tick boundary from a scene of system A into the system scene of
  B at an arrival state given in B's frame: no frame conversion between systems, no galaxy scene.
  B's grids join cp-stream while its bodies are below 2 px, so the bootstrap without fade
  (`STREAMING.md:1156-1157`) is invisible.

---

## 4. Frames, precision and SOI

### 4.1 The ladder
| space | type | range in E4 | resolution (D) |
|---|---|---|---|
| voxel / lattice | `IVec3` | ±2^15 per body | exact |
| body frame, inertial body frame | f64 | ≤ 1.2e6 m (beyond: the system frame) | ≤ 2.3e-10 m |
| system frame | f64 | ≤ 2.07e7 m (Relikt's apoapsis, `home.toml:335-336`); map ≤ 2e21 m | 3.7e-9 m; 0.4 Mm at 2e21 m |
| galaxy | `GalaxyPos`, 2^40 m sectors | ±76 kpc (`cp-universe/src/catalogue.rs:121-123`) | 0.12 mm local (`cp-core/src/frames.rs:208-286`) |
| render | camera-relative f32 after f64 composition | per object | 0.0078 m at 2^16 m from the anchor voxel; ≤ 2 m at 3e7 m, sub-pixel at 247,517 px focal |

Reversed-Z depth `0.1/r` (`ARCHITEKTUR.md:117-124`) stays a normal f32 out to the galaxy (4e-22 at
8.2 kpc, D); no scaled-space pass (`ARCHITEKTUR.md:674`). The home system never crosses a galaxy
sector boundary (1.9e-5 of a sector around its centre, D).

### 4.2 Scenes and the SOI table (`soi.rs`, WP-U1)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scene { System, Body(BodyId) }
impl Scene { pub fn frame_id(self, system: SystemId) -> FrameId; pub fn ref_frame(self) -> RefFrame; }
pub const SOI_MARGIN: f64 = 0.005;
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
  `FrameId::System` (`PHYSIK.md:18`); both stay for E3, and `Scene` is the new truth. With
  `margin = 0` and `current = None`, `scene_of` equals `dominant_body_in` (strict `<`,
  `system.rs:444`) with the root mapped to `Scene::System`.
- **Hysteresis (decision D15).** Physics membership uses `SOI_MARGIN`: a body moving along a
  boundary changes scene at most once per crossing. `PHYSIK.md:103` fixes only the evaluation per
  island at tick boundaries; the margin is new (change P3).
- **Events of `next_event`** at tick boundaries, with `conic.state_at(T)` and the ephemeris at T:
  1. `ExitSoi`: scene `Body(b)` and `r ≥ (1 + m)·R_b` — analytic outward crossing (§3.4);
  2. `BelowKepler`: `r < r_K(centre)` — analytic inward crossing; it covers atmosphere entry (§3.6);
  3. `EnterSoi(c)`: for a child c of the centre (the planets for the system scene),
     `|r − r_c(T)| < (1 − m)·R_c` with `r_c` from c's `KeplerOrbit::state` in the same inertial axes
     (`cp-universe/src/orbit.rs:187-203`). Conservative advancement: from tick T with gap
     `d = |Δr| − (1 − m)R_c > 0` the next candidate is `T + max(1, ⌊60·d/V⌋)` with V = the conic's
     periapsis speed (current speed for open conics) plus the child's periapsis speed. Neither body
     can close the gap earlier, so the first candidate where the predicate holds is the exact first
     tick; no bisection is needed.

  The earliest event wins; ties go 1, 2, then 3 in child id order. A search that spends
  `MAX_EVALUATIONS` returns `Undecided { reached }`; the caller re-schedules it at `reached`
  (`PHYSIK.md:102`, timer wheel).
- **Rails verdict.** Eligible iff `radius_at(from) ≥ r_K` and no `BelowKepler` comes before the
  first `ExitSoi` or `EnterSoi` in `[from, until]`. A hyperbolic escape whose periapsis lies in the
  past is eligible; PHYSIK's "periapsis ≥ r_K" (`PHYSIK.md:95`) is the closed-orbit case (change P1).
- **Hand-over.** Parent → child uses the child's own orbit state (`r' = r − r_c`, `v' = v − v_c`),
  planet ↔ system the planet's state relative to the star; no system coordinates. Jump in the
  system frame ≤ 1e-6 m and ≤ 1e-9 m/s (U2).

### 4.3 UniverseView (`view.rs`, WP-U1; frozen on E4 day 0)
The physics-facing surface `PHYSIK.md:291` names but nothing defines:
```rust
pub trait UniverseView: Send + Sync {
    fn tick(&self) -> Tick;
    fn system(&self) -> &SystemDef;  fn soi(&self) -> &SoiTable;
    fn frames(&self) -> &[BodyFrame];                                   // at tick(), system frame
    fn scene_frame(&self, scene: Scene) -> BodyFrame;                   // System → IDENTITY
    fn convert_state(&self, from: RefFrame, to: RefFrame, p: DVec3, v: DVec3) -> (DVec3, DVec3);
    fn scene_of(&self, p_system: DVec3, current: Option<Scene>) -> Scene;   // margin SOI_MARGIN
    fn gravity(&self, body: BodyId) -> &GravityField;                    // PHYSIK.md:194
    fn air_density(&self, body: BodyId, p_body: DVec3) -> f64;          // PHYSIK.md:203
    fn insolation(&self, body: BodyId, p_body: DVec3) -> Insolation;
}
pub struct TickUniverse<'a> { /* &SystemDef, &SoiTable, tick, frames computed once */ }
impl<'a> TickUniverse<'a> { pub fn new(system: &'a SystemDef, soi: &'a SoiTable, tick: Tick) -> Self; }
```
cp-sim builds one `TickUniverse` per tick (about 9 orbit evaluations, D) and passes it as
`WorldView.universe` (`PHYSIK.md:289-293`). Tides and third bodies are omitted (`PHYSIK.md:115`).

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
     (`STREAMING.md:328-330`).

  Fallback without H-F5: one counted TAA cut per change (fails U21; recorded).
- **Inputs in render space.** `Lighting` and the light table are expressed in render axes. When
  F ≠ N (telescope), cp-app sets `fog_base` so that the renderer's altitude
  (`camera.position·up − fog_base`, `cp-render/src/voxel/renderer.rs:1198`) equals the camera's
  altitude above N, and cloud opacity 0, because the camera-anchored cloud layer
  (`lighting.wgsl:318-330`) would slide in a foreign frame (A: no clouds in telescope views).

### 4.5 Camera attitude, speed law, clock and warp
- **Attitude.** 6-DOF eye camera (position, orientation quaternion, velocity in F), not E2's
  yaw/pitch camera with +Y up (`cp-app/src/scene/mod.rs:62-97`). Screen-up eases towards
  `GravityField::up` of N at 1 rad/s and rolls over at edges (`STREAMING.md:1328-1330`). Below
  `max(2·top, 20 km)` altitude the attitude co-rotates with N; above, it holds inertial
  (counter-rotated by F's angular velocity), blended over 10 km (prototype
  `src/physics/rocket.rs:185-196`).
- **Speed law** (§2.3, decision D16). Below 3 km it is E3's free-fly law `10·(1 + h/10)`
  (`cp-app/src/run.rs:47-49, 548`; `STREAMING.md:1366-1367`); above, E3's 3,000 m/s cap is lifted.
  The distance to a surface then halves in at most ln 2 = 0.69 s, one LOD level per 0.69 s
  (E3 tests ≈ 0.97 s per level at 321 m/s, `STREAMING.md:165-167`). Shift is × 5, not E2's × 6
  (`run.rs:48-49`): with × 5 the step per 60 Hz frame stays ≤ 0.84 × the cut distance
  `max(50 m, 0.1·a)` at every altitude (D); with × 6 the step is `0.1·a + 1 m`, above the cut
  distance from ≈ 490 m on, and every frame would cut. Free flight Heimat surface → Kiesel takes ≈ 17 s (two legs of `ln((10 + 53 km)/10 m)`,
  D); routes at the route law take ≈ 26 s.
- **Collisions.** The camera keeps ≥ 1.7 m above the generated surface of N (`surface_height`,
  `cp-worldgen/src/cube/source.rs:307` at reading) and outside 1.5·R_sun.
- **Clock and warp.** The scene clock is a tick counter plus `FixedClock` alpha
  (`cp-core/src/time.rs:85-153`). Warp W ∈ {1, 10, 100, 1000} advances W ticks per real tick
  (alpha 0 for W > 1); routes map route time to game time piecewise linearly. The universe is
  analytic (I2), so every warp gives the same state at a tick. Bodies moving in F at warp smear
  without H-F4 (recorded; U21 binds at ×1).

### 4.6 Precision budget (D)
- A state through system coordinates (≤ 2.07e7 m, ulp 3.7e-9 m) costs ≤ 10 ulp ≈ 4e-8 m; a pose
  through `relative` < 1e-7 m; a parent → child hand-over ≤ 2e-10 m. Each is ≥ 4 orders below
  `PHYSIK.md:341`.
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
  ..WorldConfig::for_root_level(root_level) })` (`cp-voxel/src/world.rs:16-21, 46`;
  `STREAMING.md:250, 275-276`) with the cache budgets of §2.3. The star has no grid
  (`cp-universe/src/body.rs:330-335`).
- **Sources** (E4's factory, `cp-app/src/universe/generators.rs`): key + seed + `generator_params`
  → `BaseSource`. `cubeplanet:cube_hills` → `CubeHillsSource::new(seed, CubeShape, config, palettes,
  flags)` (`STREAMING.md:629-630`) with `config` deserialised from the parameters over the
  defaults — `CubeHillsConfig` already has `#[serde(default, deny_unknown_fields)]`
  (`cp-worldgen/src/cube/field.rs:52-54`) — and palette remaps `palette = { role = "key" }` through
  `PaletteKeys::with` (`cp-worldgen/src/palette.rs:214-219`), rotated per face
  (`STREAMING.md:570-573`). Absent parameters fall back to E3's rules: relief
  `min(1, edge/40,960)`, landmarks only on `cubeplanet:heimat` (`STREAMING.md:547-549, 678-688`).
  `cubeplanet:cube_flat` → `CubeFlatSource`; a plane generator or an unknown key on a cube body is
  an error. Heimat has no parameters, so its `GeneratorIdentity` equals the E3 cube scene's and the
  disk mesh cache is shared. With H-G1 WP-G's builder is reused.
- **Grid per cube body b**: `GridDesc { grid: GridId::Body(b), roots: RootSet::body(L),
  cache_salt: Some(hash_str(key)), cube: Some(CubeFrame { centre: (o, o, o), half_edge: R }) }`
  (`STREAMING.md:319-323, 338-340, 1324-1327`), all added at scene start (bootstrap without fade,
  `:1156-1157`), Settle once (I13).
- **Render object per body**: bounds = root box `[−E, E)³`, `set_object_lattice_centre(object, o)`
  (`cp-render/src/voxel/scene.rs:615`), up mode per chunk as `STREAMING.md:969-970`, light slot,
  object fade and ground-map set per object (H-F3, H-F6). At most 256 objects
  (`cp-render/src/voxel/renderer.rs:141`).

### 5.2 Views and GridViews each frame
- **Views** (`STREAMING.md:94-95, 325-330`): exactly one Primary (the local player's eye, also while
  the telescope or map is displayed); a Frustum view for the telescope while it is held; a Frustum
  view for the map while it is open; one Omni view per other observer camera (route `observer`;
  later cp-net). Adding or removing a view causes one full walk (`STREAMING.md:1114-1115`),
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
  (`STREAMING.md:445-457`). While the telescope or map is displayed, the Primary gets `lod_bias` 1.5
  (its cut is kept coarser, ≈ 1,100–1,550 chunks at eye level, D from `STREAMING.md:1301`) and the
  displayed Frustum view gets the governor's bias, because it drives the GPU time. Returning to the
  eye re-refines from the memory mesh cache (`STREAMING.md:1213-1216`).
- **Telescope GridViews** have `draw = true` only on the target grid (`GridFrame.views` is per grid,
  `STREAMING.md:331-332`).

### 5.3 Draw flags, representation, eye quantisation
- **Representation** per body and displayed view (`s = edge·f/d`, edge-on, f of the real viewport,
  uncapped): `s ≥ 4` geometry; `2 ≤ s < 4` hand-over (object fade `round(16·clamp((s − 2)/2, 0, 1))`,
  point weight `1 − level/16`); `s < 2` point. `draw` of a body's GridView in the Primary, map and
  Omni views is true while the body's size in that view is ≥ 2 px or it is N; a telescope view
  draws only its target (§5.2); a grid none of whose views draws keeps only its roots
  (`STREAMING.md:1135`).
- **Bodies behind the sun.** A body farther than the sun whose centre lies within the solar disc
  plus its own angular radius gets object fade 0 and no point: the sky layer has no depth for the
  sun.
- **Far-grid eye quantisation (decision D20).** For a view and grid with `dist(eye, root box) >
  4·D_root`, cp-app passes the previously passed eye (velocity 0) until the true eye has moved more
  than 1 % of that distance. There `e < 0.25·σ_max·1.025 < 1/1.15` (`STREAMING.md:1064`), so no LOD
  decision changes, while the walk's odometer (`STREAMING.md:1109-1110`, its scope per grid
  unspecified) stops accumulating the kilometres per second a far rotating lattice moves (≈ 2 km/s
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
- **Glue.** With H-G1, WP-G's `PreparedBackend` and `RenderSink` take a `GridId → ObjectId` map;
  `MeshBackend::prepare` runs on workers and sees only a `ChunkKey` (`STREAMING.md:345-354`).
  Without H-G1, E4 implements both with the same upload rule (`STREAMING.md:717-724, 1341-1349`); a
  test compares the prepared ranges with WP-G's on 200 keys.
- **Body albedo (decision D19).** `prepare` accumulates, per body and outward face, the area-weighted
  linear material colour (`BlockTables.material_color`, `ARCHITEKTUR.md:309-310`) times the
  ground-map tint of every root-level mesh: `BodyAlbedo { faces: [Vec3; 6] }`. Points and the
  hand-over use it, so point and geometry share the mean colour; `albedo` and `tint` from the system
  file serve until the roots exist.
- **Sink fallback for H-F3's fade.** Without object fade the sink sets every resident chunk of a
  hidden body to `FadeCmd::Hidden` (only roots exist then; hidden items draw nothing,
  `STREAMING.md:889-894`) and the hand-over is a hard switch at 2.0/2.4 px.

### 5.6 Cross-grid occlusion and optional WP-D requests
E4 implements none (decision D18): far bodies are root-only at every home-system distance (§2.4),
so other grids' boxes (`STREAMING.md:1106`) save nothing. Optional requests: H-D1, Frustum views
use core occlusion when the eye lies outside the core (halves the telescope demand); H-D2, the
odometer and the slack are per grid. E4 depends on neither.

---

## 6. Sky, points, stars, phases, eclipses

### 6.1 Pass order and data flow
Today's passes run in declared order, each at most once (`cp-render/src/frame_graph/mod.rs:11-13`;
`cp-render/src/voxel/pipelines.rs:741-755`). With E4 (H-F1, H-F2):
1. cull, gbuffer (light slot into albedo alpha), hiz, cull_late, gbuffer_late, overdraw;
2. lighting: slot 0 with `universe_sun`, `universe_extra` and the ambient scale; slots ≥ 1 with
   `universe_far_pixel`; background alpha = T, geometry alpha 0, no sun disc core in the
   background;
3. `after_lighting` (optional E4 slot, HDR load/store; used only by the relight fallback of H-F2);
4. taa: colour and alpha resolved; history rescaled by the pre-exposure ratio (H-F7);
5. **`sky_layer`**: `FrameExtras::record_sky` into the sky target, reading the depth and the
   TAA-resolved T;
6. composite: `AgX(hdr.rgb·exposure + sky.rgb)` (sky already weighted and pre-exposed);
7. bounds;
8. **`overlay_3d`**: `FrameExtras::record_overlay_3d` on the output, depth read-only (map lines,
   rings, markers, eyepiece mask);
9. overlay: HUD and labels (`cp-render/src/voxel/renderer.rs:168-179`).

The render target size equals the output size (`TransientSize::FULL`, `pipelines.rs:731`), so the
depth, T and sky target share one size; a later render-scale governor (`ARCHITEKTUR.md:586-587`)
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

There is no owner-face normal anywhere in the terminator, so no seam follows the diagonal
ownership planes (decision D5; bild's per-face rule switched hard there, `STREAMING.md:512-513`).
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
   where `H_k = smooth(−θ_s, θ_s, e_p)·(1 − smoothstep(0, w_k, chord_k))` with `e_p` from k's own
   up, θ_s the sun's angular radius at k, and E_k on k's distance (`(8,192 km/a)²` relative to
   Heimat: Cinder 7.46, Ignis 3.47, Thalassa 1.86, Glacia 0.555, Zephyr 0.319, Relikt 0.176, D);
2. own haze (bodies with air, interim until E5): `L′ = L·T_b + H_b·(1 − T_b)`,
   `T_b = exp(−τ_b/max(up_k(p)·(−v̂), 0.05))` per channel, `H_b` = k's sky tint lit by
   `max(up_k·ŝ_k, 0)^½`;
3. camera atmosphere: `L″ = L′·T_cam(v̂) + S(v̂)` with `T_cam = exp(−k_rgb·m(e_v)·f(a_cam))` (→ 1 in
   space) and `S` = the sky gradient in v̂ without the sun disc, times `air()`
   (`lighting.wgsl:241-269`): beyond the atmosphere the whole column lies in front, so the day-time
   moon is pale and blue-washed;
4. clouds over it: `mix(L″, cloud.rgb, cloud.a)` with the camera's cloud layer;
5. alpha 0 (geometry).

No sky ambient and no plane fog reach far bodies, so Kiesel's night side is not lit by Heimat's
blue day sky, bodies are not fogged away (E3's interim fog would hide a body 100 km away between
≈ 2 and 7.5 km altitude, `STREAMING.md:1333-1334`, D), and Kiesel is drawn under the clouds.

**Ground maps.** Each body samples its own face-map set (H-F6); without H-F6, Heimat's maps serve
every body (Kiesel then reads the central 13 % of Heimat's maps).

### 6.3 Eclipses
- **CPU pre-cull per receiving slot.** Occluder o is listed for receiver b when o is nearer the sun
  than b and the angle between `o − b` and ŝ_b is below `θ_sun + (r_o + r_b)/|o − b|` (bounding
  radii √3R). At most 2 per receiver, 8 per frame. Most frames have none (≈ 3 min of every 69 for
  the Heimat–Kiesel pair, `home.toml:131-142`).
- **GPU.** For pixels of a slot with listed occluders: a cone test first, then `ecl = disc_visibility`
  (§3.7) in f32 (`universe/eclipse.wgsl`), with the 8 corners projected per pixel. Umbral glow: an
  occluder with air adds a floor `ecl ≥ 0.01·glow_rgb` (reddish) (A), so Kiesel turns deep red-brown
  at every full moon.
- **Both kinds.** Kiesel's shadow on Heimat (receiver slot 0, occluder Kiesel): the square umbra
  strip with its penumbra on the ground. Heimat's shadow on Kiesel (receiver Kiesel's slot,
  occluder Heimat).
- **CPU, same function.** The camera's own visibility dims the sky colours (zenith × `(0.02 + 0.98f)`,
  horizon × `(0.3 + 0.7f)`, A), the frame's `sun_color` and the analytic sun disc; points get their
  `sun_visible` from `sky_objects`.
- The sun disc behind Kiesel is hidden by T = 0 on Kiesel's pixels; transits of points darken the
  disc by their coverage.

### 6.4 The sky layer
`Rgba16Float` at output size, cleared to 0 each frame, every value pre-exposed by the frame's total
exposure and clamped at 60,000; drawn unjittered with the exact galaxy → render rotation.
- **Weights.** The sky pass reads the TAA-resolved T and the depth. Stars, the Milky Way, the
  galaxy volume, the sun disc and every point behind the scene depth are weighted by T (0 on
  geometry, `1 − cloud alpha` on background). A point nearer than the scene depth at its pixel
  (reversed Z, point depth `0.1/d`) is drawn at full weight: point bodies crossing in front of
  drawn bodies (Kiesel as a point in front of Heimat seen from beyond 2,572 km; transits in the
  map) stay visible. (A): such front points ignore the camera's cloud layer.
- **Stars.** `sky_stars(HOME_POSITION, 50 pc, 17.0, …)` (17 = the naked-eye 6.5 plus the 1 m
  aperture's +10.5, D) once at scene start on a dedicated thread
  (Background jobs starve under Streaming load, `STREAMING.md:1191-1194`), ≈ 52,000 stars (D,
  `catalogue.rs:75-77`; 85,000 cells visited, D), uploaded once (24 B per star, ≈ 1.25 MB). Flux
  `10^(−0.4m)·E_m0·star_gain·aperture_gain`, per-channel extinction `exp(−k·m(e)·f(a_cam))` along
  the star's direction, × exposure; splat and glare as §2.3; peaks below 2^−12 skipped.
  `star_gain` 1 (A: physical). Daylight hides stars by contrast (≈ 7e-5 per pixel against a sky of
  ≈ 0.5, D); there is no hashed star field (`src/client/render/shaders/sky.wgsl:194-209` is
  rejected: it shimmers).
- **Points.** ≤ 16 from the CPU: direction, depth, `flux_rgb = lambert_cube_flux(BodyAlbedo) · tint ·
  sun colour · sun_visible · T_cam(dir)`, pre-exposed, with the hand-over weight.
- **Sun.** Analytic disc with the robust radial term `|d̂ × ĉ|/sin θ` and one-pixel analytic
  coverage (template `src/client/render/shaders/sky.wgsl:177-193`), limb darkening
  `I(μ) = 1 − 0.6(1 − μ)` normalised to the disc's flux (mean radiance `E_cam/Ω`), procedural
  granulation and spots turning with the star's 43,200 s spin (`home.toml:48-50`) (A), a faint corona
  (1e-6 of the disc) for totality. While the sky layer is active the lighting pass draws no disc
  core in the background (H-F2), whose `smoothstep(cos r ± 2e-6)` ramp is ≈ 14.5 px wide in a 2°
  view (§2.5); mirror reflections keep `sun_core`. Below 1.5 px the disc becomes a splat of the same
  flux.
- **Milky Way.** An octahedral 1024² `Rgba16Float` panorama (8 MiB) from `bake_sky_rows` at scene
  start (jobs, disk-cached by catalogue version, `GALAXY_BAKE_VERSION` and `SystemId`), rotated by
  galaxy → render each frame, weighted by T. The galactic tilt (C1) puts the band ≈ 60° from the
  planets' band.
- **Galaxy volume** (map, D > 30 pc): a 256 × 64 × 256 RG16F volume (16.8 MB) from `bake_volume`,
  ray-marched at full resolution with ≤ 64 steps and early termination; fallback 32 steps (A).
- **Catalogue v2 (deferred option).** If the beauty review finds the night sky too sparse (the
  50 pc limit, `catalogue.rs:75-77`, holds an estimated 500–1,500 naked-eye stars, A, against
  ≈ 9,000 on Earth), a later package may add luminosity strata beyond 50 pc; it bumps
  `CATALOGUE_VERSION` and re-pins the digest with the reason stated.

### 6.5 Day, night, exposure (`cp-app/src/universe/light.rs`)
- **Sky colours** come from E2's unchanged `daylight(Sun { elevation, azimuth })`
  (`cp-app/src/scene/sky.rs:143-212`) at the camera's local up; directions are rotated into render
  axes. `daylight` holds `zenith_dusk` and a 0.25 dim floor all night (`sky.rs:152-168`), so E4 adds,
  below −6° sun: a night floor of ≈ 6e-9 lighting units (≈ 22 mag/arcsec², A), the moonlit sky
  `daylight(moon direction) × E_moon/E_sun` (colours only), Heimatshine, all × the eclipse dimming of
  §6.3. E2 is untouched (A18).
- **Space and clouds** through E3's `set_space(space, cloud_opacity)` (`STREAMING.md:980-984`):
  `space = smoothstep(0.5, 1, a_cam/top)` for bodies with air, 1 for airless bodies and the system
  frame; cloud opacity `1 − smoothstep(2 km, 4 km, a_cam)` with air, 0 airless or when F ≠ N. E3's
  formula divides by an atmosphere height of 0 on Kiesel (`STREAMING.md:1335`, `home.toml:118`).
- **Fog:** E2's density and 300 m scale height (`sky.rs:61-66`) along the camera's up; not E3's
  uniform interim fog above 2 km.
- **Exposure and pre-exposure (H-F7).** `P = daylight.exposure · A(E_eff)` (§2.3), with E_eff the
  horizontal illuminance at the camera from sun, moon, Heimat and sky plus the floor (moonlit:
  A ≈ 460; moonless: ≈ 5e5, D). Every radiometric `Lighting` input is multiplied by P and
  `Lighting.exposure = 1`; the renderer clamps every HDR write and the history at 60,000 and
  rescales the TAA history by `P_n/P_{n−1}` before blending, so no moonlit value lands in f16
  subnormals and no sudden day saturates the history. Emissive blocks are not pre-exposed (they keep
  the E2 look; E5 replaces the model). Fallback without H-F7: exposure stays after HDR storage
  (`composite.wgsl` as today) and only the sky layer is pre-exposed; moonlit terrain may band
  (recorded).

### 6.6 Hand-overs
- **Geometry ↔ point** across 4 → 2 px through the object fade and the point weight; both show the
  same Lambertian cube with the measured albedo, so the flux stays continuous (I10, U15).
- **Sun:** the analytic disc down to 1.5 px, then a splat of the same flux.
- **Catalogue ↔ volume** in the map: volume weight `smoothstep(30 pc, 300 pc, D)`, catalogue weight
  `1 − w`; the map volume includes r < 50 pc, the panorama excludes it.
- **Eye ↔ telescope:** a TAA cut with a 150 ms eyepiece fade (A). **Eye ↔ map:** no cut (§7.2).

### 6.7 cp-render APIs (frozen on E4 day 0)
```rust
// cp-render/src/extension.rs (new, WP-U3; the renderer calls it through H-F1)
pub struct ExtrasContext<'a> {
    pub gpu: &'a GpuContext, pub camera: &'a Camera, pub aspect: f32, pub size: (u32, u32),
    pub render_to_clip: DMat4 /* without jitter */, pub jitter_ndc: [f32; 2], pub frame_index: u64, pub clock_ms: u32,
    pub depth: &'a wgpu::TextureView,      // Depth32Float, sampled
    pub resolved: &'a wgpu::TextureView,   // TAA output, Rgba16Float, sampled; alpha = T
}
pub trait FrameExtras {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError>;   // uploads only
    fn record_after_lighting(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}  // HDR, load/store
    fn record_sky(&mut self, pass: &mut wgpu::RenderPass<'_>, ctx: &ExtrasContext<'_>);   // sky target, cleared to 0
    fn record_overlay_3d(&mut self, pass: &mut wgpu::RenderPass<'_>, ctx: &ExtrasContext<'_>);   // output + depth read-only
    fn pipeline_count(&self) -> usize;
}
// cp-render/src/bodies.rs (new, WP-U4): MAX_LIGHT_SLOTS = 16, MAX_OCCLUDERS = 8; LightRecord, OccluderRecord,
//   CameraAir, SelfShadow builders → UniverseData::bytes() (≤ 8 KiB), mirrored in universe/light.wgsl (layout test)
// cp-render/src/sky (new, WP-U3): SkyRenderer::{new, set_stars, set_glow, set_galaxy_volume, set_frame(&SkyFrame), stats}
// cp-render/src/map (new, WP-U4): MapOverlay::{new, set_frame(&MapFrame)}: AA polylines, rings, markers, eyepiece mask
// cp-render/src/voxel/camera.rs (free, WP-U4): Camera::rebased(&RelativeTransform), GridPose::rebased(&RelativeTransform)
```
- Every E4 pipeline is created at start-up (`ARCHITEKTUR.md:477-481`), ≈ 10; the total stays below
  64 (16 today, `cp-render/src/voxel/pipelines.rs:57-59`).
- E4's sky and map WGSL live under `src/sky/wgsl` and `src/map/wgsl` with their own
  `ShaderLibrary::new` over `BUILTIN_FILES` plus E4 files, leaked once
  (`cp-render/src/shader/mod.rs:173-194, 379-385`), so the completeness test of
  `shader/mod.rs:11, 319-337` is unaffected. Only `universe/{light, eclipse, body_shape}.wgsl`, which
  `lighting.wgsl` includes, are builtin files (registered by H-F2).
- cp-render keeps knowing only cp-core types (`ARCHITEKTUR.md:196`); cp-app glues cp-universe to
  these plain structs. `Lighting` gains no field (`STREAMING.md:808-813`).

### 6.8 Budgets
| Item | Budget |
|---|---|
| `sky_layer` in game (glow, ≈ 52,000 stars, ≤ 16 points, sun) | ≤ 0.25 ms GPU P99 |
| galaxy ray march in the map | ≤ 0.6 ms GPU P99 (replaces terrain cost) |
| lighting additions (slots, horizon, ambient scale) | ≤ +0.20 ms P99 over a universe-inactive replay; ≤ +0.35 ms in eclipse frames |
| `overlay_3d` | ≤ 0.10 ms |
| E4 frame-thread CPU besides `Streamer::update` (frames, ≤ 4 views × 8 GridViews, N/F, records, points, map lines) | ≤ 0.5 ms P99 |
| start-up E4 work (stars, bakes, 8 ground-map sets) | ≤ 3 s, off the frame thread, inside the Settle (A) |
| E4 GPU resources | ≤ 96 MB (ground maps 29 MB, glow 8 MiB, volume 16.8 MB, sky target 16.6 MB at 1080p, stars 1.25 MB, D) |

The GPU additions sit inside the 2.0 ms named reserve (`ARCHITEKTUR.md:584-585`); the lighting pass
is already over its 1.6 ms (2.2–3.2 ms, repo `docs/STAND.md:31-32`), so U22 measures E4's delta
against an inactive replay.

---

## 7. Map camera and telescope views

### 7.1 Telescope ("a second camera with its own focal length", repo `docs/SPIELPLAN.md:147`)
- **Instrument.** `TelescopeDesc { eyepiece_fov_deg, aperture_m, lod_focal_cap_px, target:
  Option<Target { Body(BodyId) | Star(SystemId) }>, tracking: bool }`. The E4 instrument has the
  eyepieces of §2.3, a 0.3 m aperture and a 250,000 px cap (A). Game instruments later set smaller
  caps: the cap is the quality stat "bigger lenses and longer tubes show more" (repo
  `docs/SPIELPLAN.md:140-142`).
- **Streaming.** A Frustum view with `fov_y_lod = max(fov_y, 2·atan(540/cap))` (`f_v` uses
  `min(H, 1080)`, `STREAMING.md:1052-1053`), `viewport_px` of the window, GridViews on the target
  grid only, refining only inside its frustum (I2 of `STREAMING.md:106-108`). Levels reached and
  demand: §2.5.
- **Display.** Looking through the eyepiece displays the telescope full-screen (I5). Entry, exit and
  every eyepiece change are declared TAA cuts (FOV changes always cut, `taa.rs:125`; and a full
  walk, `STREAMING.md:1114-1115`). The Primary stays in the `StreamFrame` at bias 1.5; returning
  is instant.
- **Frame and tracking.** F = the target's frame (§4.4); tracking keeps the target centred with roll
  fixed to N's up (Kiesel leaves an untracked 0.25° view in 7 s, §2.5); a circular eyepiece mask in
  `overlay_3d`.
- **Aperture.** `aperture_gain = 0.8·(D/7 mm)²` scales points and stars only (0.3 m: +7.9 mag, 1 m:
  +10.5 mag, D); extended sources keep their surface brightness.
- **Detail.** The engine's LOD alone delivers the owner's "echte Berge auf dem Mond" (repo
  `docs/SPIELPLAN.md:142`): Kiesel at level 5 (3.5°), 4 (2°), 3 (1°), 1 (0.25°, 2 m cells).

### 7.2 Map camera ("zooms without a cut from block to planet, system and galaxy", `ARCHITEKTUR.md:609-610`)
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
  | 2 m – 20·R_focus | voxel bodies by the 4/2 px rule; the in-game sky; labels of the focus body |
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
`STREAMING.md:921-925`), passes at most once per frame (`frame_graph/mod.rs:11-13`) and one pose set
per scene (`scene.rs:595`). CR-F9 = per-view history, Hi-Z, previous camera and targets, plus per-view
object poses; WP-F or E5.

---

## 8. `cpe universe`: scene, routes, benchmarks, beauty shots

### 8.1 Commands and runtime API (frozen on E4 day 0)
- `cpe universe run [--route r] [--warp w] [--start-tick n] [--view eye|map|telescope]`; keys: M map
  (wheel, drag, Tab next focus, F focus the player), T telescope (eyepieces, tracks the body nearest
  the view centre), 1–5 warp ×1/×10/×100/×1000/pause, Shift ×5, F1 HUD (N, F, scene, altitude,
  speed, game time, warp, FOV, resident and in-frustum per grid, points, stars, E4 pass times).
- `cpe universe shot (--camera n | --route r --time t) --out f.png`: Settle plus 32 TAA frames
  (`cp-app/src/shot.rs:29-42`); route shots replay in Deterministic mode (`STREAMING.md:1399-1403`).
- `cpe universe bench --route r [--check] [--frames n] --out f.json`; `cpe universe bench
  --acceptance`.
- `cpe universe probe <positions|phases|eclipse|handover|shimmer|switch|holes>`.
- A sub-command keeps E4 out of the exhaustive scene matches (`cp-app/src/run.rs:651-707`,
  `shot.rs:208-259`, `bench.rs:114-116`; `SceneName`, `scene/mod.rs:28`); H-H1 only dispatches
  (decision D23).
```rust
pub struct UniverseScene { /* system, soi, catalogue, worlds, streamer, renderer extras, cameras, clock */ }
pub enum ViewMode { Eye, Telescope(TelescopeDesc), Map(MapState) }
impl UniverseScene {
    pub fn load(engine: &Engine, options: &UniverseOptions) -> Result<Self, Failure>;
    pub fn settle(&mut self) -> Result<(), Failure>;
    pub fn frame(&mut self, controls: &FrameControls) -> Result<UniverseFrameReport, Failure>;
    pub fn set_time(&mut self, time: SimTime);  pub fn set_camera(&mut self, camera: UniverseCamera);
    pub fn set_view(&mut self, view: ViewMode);  pub fn isolate(&mut self, body: Option<BodyId>);   // probes
    pub fn streamer(&self) -> &Streamer<UniverseBackend>;  pub fn system(&self) -> &SystemDef;
    pub fn stats(&self) -> &UniverseStats;
}
pub enum RouteName { Kiesel, Thalassa, Transfer, Telescope, Zoom, Night, Eclipse, Observer }
pub fn route(name: RouteName) -> Route;   // Route::sample(t) -> RouteSample { time: SimTime, camera, view }
pub const SHOWCASE: &[ShowcaseShot];
```
Type names follow WP-G's landed `stage.rs` (`Engine`) and are re-read after landing.

### 8.2 Frame loop (order)
1. clock `(tick, alpha)`; `t = SimTime::new(tick, alpha)`; 2. `frames = system.frames_at(t)`;
3. input or route updates the cameras; 4. N and F, rebase if F changed (§4.4); 5. representation,
poses, light slots, fades, ground-map sets of the displayed view; 6. GridViews for every view and
grid (quantised far eyes), `Streamer::update` (before render, `STREAMING.md:403-404`); 7. light
model, universe data blob, sky and map frames; 8. renderer setters `set_space`,
`set_taa_cut_distance`, `set_clock_ms`, `set_pre_exposure`; 9. `render_with(camera, lighting,
overlay, extras)`; 10. governor and statistics.

### 8.3 Routes
Deterministic functions of route time sampled at 60 Hz camera time; keyframes in body frames;
flight segments obey the route speed (§2.3) and keep ≥ 30 m clearance outside holds; start ticks
found by deterministic ephemeris searches (`sun_events`, `next_event`) and pinned by tests.

| Route | Content | Length |
|---|---|---|
| `kiesel` | game time 0 at S (Kiesel 27° up, half lit, sun 45°: `home.toml:80-81, 146-148`); 5 s looking at it; climb along up; log-distance transfer (blend of departure and arrival body points, quintic smootherstep, s(t) integrated at build time from the speed law) to 50 m over Kiesel's −X face centre (the face towards Heimat, `home.toml:120-123`); descent to eye level; 20 s looking at Heimat | ≈ 90 s |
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
  report; WP-H's `bench.rs:39` is untouched): GPU ms of `sky_layer`, `overlay_3d` and the lighting
  delta against a universe-inactive replay; per grid resident max and mean, drawn by level, draw and
  quantised frames; per view kind, active frames, lag share p99 and max; F, N and scene changes,
  rebases, cuts (declared and undeclared); hand-over ticks with jump m and m/s; representation
  switches; stars drawn; universe CPU µs (ephemeris, views, lights, sky data); start-up ms; a
  timeline every 0.5 s (t, F, N, altitude, speed, frame ms, resident). `--check` = Deterministic
  replay with `validate()` every frame and the background-hole check (`STREAMING.md:1389-1391`).
  Outputs: `engine/docs/bench/e4/e4-<route>.json`, `engine/docs/bench/e4/acceptance.json`.
- **Probes** run in Deterministic mode, isolate a body by object fade (H-F3) and read silhouettes
  from the albedo debug view and depth through `request_depth_readback`/`take_depth`
  (`cp-render/src/voxel/renderer.rs:556-567`); photometry is measured from a camera in space at a
  fixed exposure; `holes` reuses WP-H's probe functions if public, otherwise its own check.

### 8.5 E4 showcase (fixed in `universe::showcase::SHOWCASE`, kept under `target/beauty/`)
| # | Name | View |
|---|---|---|
| 0 | start-moon | S, game time 0: sun 45°, half-lit Kiesel 27° up over the hills |
| 1 | dusk-full-moon | S, sun 3°, full Kiesel low on the opposite horizon |
| 2 | moonlit-night | S, full Kiesel high, sun −20° |
| 3 | dark-night | S, Kiesel down: star field, tilted Milky Way, planets on the ecliptic |
| 4 | crescent-shine | thin evening crescent with Heimatshine |
| 5 | eclipse-ground | inside Kiesel's umbra: covered sun, darkened sky, horizon glow |
| 6 | eclipse-orbit | 60 km up: Kiesel's square shadow with penumbra on the face |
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
| 18 | interplanetary | midway to Thalassa: sun, Heimat–Kiesel pair, target |
| 19 | thalassa-arrival | 100 km over Thalassa |
| 20 | map-planet | map, D = 200 km: Kiesel's orbit, SOI ring, labels |
| 21 | map-system | map, D = 5e7 m: all orbits, the player's conic |
| 22 | map-neighbourhood | map, D = 10 pc |
| 23 | map-galaxy | map, D = 60 kpc, "you are here" |
| 24, 25 | night-pan a0/a1 | `night` at t and t + 1/30 s |
| 26, 27 | tele-track b0/b1 | `telescope` at 2° tracking, pair |
| 28, 29 | zoom c0/c1 | `zoom` at system scale, pair |
| 30, 31 | transfer d0/d1 | `transfer` at the SOI hand-over, pair |

- **Judges** (`ARCHITEKTUR.md:633-645`): all 14 criteria. Focus: the art director on composition
  with bodies in the sky, mood of day, dusk and night, colour harmony of sun, sky and Milky Way,
  eclipses; the world designer on scale (sizes, distances, the map), variety (bodies told apart by
  palette, albedo and tint), the cube moon and the night sky; the technical artist on temporal
  stability of stars, points, telescope and zoom, hand-over pops, eclipse edges, terminator seams,
  sun-disc aliasing, positions and sizes, HDR and exposure, telescope LOD. The automated probes run
  before each round and their report goes to the technical artist.
- **Scope told to the judges:** terrain realism and craters (E6); scattering, limb glow, shadow maps
  (E5); clouds on other bodies, oceans (E7). The fixer stays inside E4's scope: sky layer, body light,
  eclipses, stars and Milky Way, map and telescope, generator parameters, photometry and air data,
  the exposure model.
- **Anchors for an 8:** Kiesel reads instantly as a cube moon with the right phase; the day moon is
  pale and blue-washed, the night moon bright with Heimatshine on a crescent's dark part; stars stay
  still points of varied colour in pans; eclipses are square and soft-edged; the zoom never jumps; the
  telescope image is stable while tracking.

---

## 9. Acceptance (automatable, with thresholds)
Release builds on the baseline (Ryzen 5 9600X, GTX 1080, Vulkan, 1080p, path A unless stated), no
other build running (`ARCHITEKTUR.md:664`). Real-time gates use paced benches; correctness gates use
Deterministic replays. **Rule:** every gate U1–U24 still passes after every beauty fix (U25;
`ARCHITEKTUR.md:645`).

| # | Gate | Method | Threshold |
|---|---|---|---|
| U1 | Conic | cp-universe tests: 100,000 random conics with e in [0, 0.95], (0.95, 0.9999], [0.9999, 1.0001] and (1.0001, 50], exactly radial and v = 0 included; q 10 m–1e7 m; μ of Kiesel, Heimat and Sonne; Δt to ±10 periods (bound) or 3 × the SOI crossing time (open); reference: anomaly equations by 200-step bisection, Barker for parabolas; home orbits against `KeplerOrbit`; tick-scan crossings on 10,000 conics; cost bench | position ≤ 1e-9·max(r, q) + 1e-7 m, velocity ≤ 1e-9·v + 1e-9 m/s; near-parabolic band: energy and h ≤ 1e-12 relative, `from_state(state_at(T))` back at the epoch ≤ 1e-9 relative, v against central differences ≤ 1e-6 relative; home orbits ≤ 1e-6 m over [0, 1e7 s]; branches agree at e = 0.95 within 1e-9 relative; exactly 12 universal steps (counter); 16 pinned states bit-identical; never NaN or ∞; encode/decode bit-exact, malformed input an error; crossings tick-exact; PHYSIK 22 rails part: 100 periods back to start within 1e-6 m; PHYSIK 23 set-up (2·v_esc radial from r_K): open conic whose Exit tick equals brute force; `state_at` ≤ 0.25 µs elliptic, ≤ 1.0 µs universal (A) |
| U2 | SOI table and events | cp-universe tests against `home.toml`; `next_event` against a brute-force per-tick scan on 3,000 conics (1,000 Heimat → Kiesel encounters, 1,000 escapes, 1,000 decays below r_K) with windows ≤ one period or 3 SOI crossing times; the 14,000-conic version as an ignored release test run before acceptance | radii equal the Laplace pins (`cp-universe/tests/home_system.rs:88, 115, 149-156`); r_K of the 8 bodies within 0.1 m of §2.4; `scene_of(margin 0, None)` equals `dominant_body_in` with root → System on 100,000 points at 0.5–2 SOI; root scene id = `FrameId::System(HOME_SYSTEM_ID)`; ≤ 1 change over 1,000 cycles of ±0.25·margin·R; same tick and kind in 100 %; `Undecided` only with reached > from; hand-over jump ≤ 1e-6 m and ≤ 1e-9 m/s |
| U3 | atmosphere density | cp-universe tests on every home body | ρ0 at a = 0 within 1e-12 relative; sea-level density at edges and corners ≥ 0.95·ρ0; non-increasing along 10,000 outward rays; C¹: one-sided derivatives at the taper start and at the top differ ≤ 1e-9·ρ0/H; exactly 0 for a ≥ top; equal bits for equal level; reach pinned per body (Heimat 41,308 ± 1 m) and ≤ 0.9·r_K; airless bodies 0; validation rejects `R + top ≥ r_K` |
| U4 | r_K and altitude | cp-universe tests, all 8 cube bodies and the star | `kepler_radius` = √3·1.375·R pinned, = radius for the star; beyond r_K the field equals −μp/r³ within 1e-14 relative on 10,000 points per body (extends `cp-universe/src/gravity/tests.rs:147-177`); at 0.99·r_K over a corner it differs by > 1e-6; altitude above face centres = geometric height exactly; potential strictly monotone in level on 100,000 points; `field` bit-identical (existing pins) |
| U5 | frames, time, placement | cp-universe tests | `convert_state` round trips over all ordered pairs of {System, Body(b), Inertial(b)} at 1,000 ticks within 2·SOI ≤ 1e-6 m and ≤ 1e-9 m/s; `frames_at(SimTime::at(T))` == `frames(T.seconds())` bit for bit; placement round trip ≤ 0.12 mm within 1e8 m; home placement id and position equal the catalogue home entry (`catalogue.rs:335-343`) |
| U6 | photometry, eclipses, insolation, stars | cp-universe tests | `irradiance` at Heimat's distance = 1,361.2 ± 0.1 W/m², inverse square; sun from Heimat m = −26.74 ± 0.01, full Kiesel −16.9 ± 0.1; `lambert_cube_flux` vs 1e6-sample integration ≤ 0.5 % on 1,000 geometries; `disc_visibility` vs 1e6-sample Monte Carlo ≤ 1e-3 on 2,000 configurations; Kiesel's centre visibility ≤ 0.01 at the first lunar-eclipse tick (search of `home_system.rs:318-354`); `sun_events` equals a tick scan on 1,000 points over one Heimat year (172,800 s); `ColorLut` within 1e-3 of `blackbody_color`; `sky_stars` equals a brute-force magnitude filter of `stars_within` (same ids, same order); catalogue digest unchanged; naked-eye count (m ≤ 6.5) reported |
| U7 | schema, identity, data not code | cp-universe and cp-app tests on temporary content directories | every new key parses with file:line errors; `home.toml` loads unchanged and keeps every pinned number, and with C1's values too; `ParamTable` hash independent of key order; `canonical_hash` stable under reordering of tables and sensitive to every field; `BodyTable` round trip, remap after an inserted body, corrupt input an error; both tightenings act (a fixture between the old and new reach is rejected); a fixture system with an extra moon loads, validates and streams every grid for 120 headless frames without code changes; a changed generator parameter changes `macro_hash` and the generated chunks |
| U8 | sky layer | cp-render GPU tests with `HeadlessTarget` read-back (`cp-render/src/headless.rs:115-282`) | splat sum = flux × (1 ± 1e-3) at 1,000 sub-pixel positions; still frames bit-identical; 64-frame pan at 0.3 px per frame: per-star summed flux std ≤ 0.5 %; T-weighted star behind a static edge: temporal std ≤ 1/255; a point nearer than geometry: full flux ± 1 %; behind geometry: ≤ 1/255; sun-disc radius within 0.5 px at 60° and 2°; limb profile ± 2 %; no value above 60,000 |
| U9 | body light | cp-render GPU tests on synthetic cubes in slots 0 and 1 | slot-1 face luminance = ρ/π·E·cos θ ± 2 %; planetshine ± 2 %; no sky or ground term on slot ≥ 1; slot 0's own face equals E2's daylight sun within 1/255 at 6 elevations; faces with the sun > 1° below their plane and self-shadowed cuts get 0 direct light, risers included; grazing sun across an edge: adjacent-pixel step across the diagonal ownership plane ≤ 2/255; slot-0 ambient on a night face seen from orbit ≤ 5 % of the day face's; universe inactive: pixel-identical to legacy |
| U10 | eclipse factor | cp-render GPU test vs the CPU `disc_visibility`, 30 configurations × 1,000 pixels | mean absolute error ≤ 0.02 after 32 TAA frames; exactly 0 in the umbra and 1 outside the penumbra |
| U11 | E2 and E3 unchanged | E2 showcase (hills 0–7, structures 0–2) and E3 showcase (cube 0–19) with every hook present and inactive; E3 gates after E4 integration | ≤ 0.05 % differing pixels (`STREAMING.md:1475`); E3 A1–A19 pass |
| U12 | positions and sizes | `probe positions`: 6 instants from S, 2 from Kiesel | bodies ≥ 4 px: silhouette centroid within 1 px of the analytic projection, area within 10 % of the projected reference cube (relief included, A); points: brightest pixel within 0.75 px; sun-disc radius R/d within 0.5 px in a 1° view; bodies behind the sun hidden |
| U13 | phases | `probe phases`: Kiesel at 8 phase angles from 120 km in space; Thalassa in a 1° view at greatest elongation | Kiesel's lit fraction within ±0.05 of the analytic Lambert cube; visible face luminance ratios within 10 %; Thalassa 0.5 ± 0.08 |
| U14 | eclipses | `probe eclipse` at the first solar and the first lunar eclipse after t = 0 | from 60 km: umbra centroid within 3 % of the umbra width of the analytic position, area within 15 %; on the ground at the umbra centre: direct light ≤ 5 % of uneclipsed and sky-layer sun ≤ 1/255; lunar: Kiesel's mean luminance ≤ 10 % of uneclipsed |
| U15 | hand-over brightness | `probe handover`: Kiesel, Thalassa and Glacia receding from 8 px to 1 px over 300 frames | integrated flux within ±15 % of `lambert_cube_flux` in every frame; frame-to-frame change ≤ 3 % |
| U16 | no shimmer; day and night | `probe shimmer` on `night` (still, and panning 0.3 px per frame); shots at noon and at −20° | still: star pixel temporal std ≤ 1/255 over 32 frames; pan: per-star 5 × 5 summed std/mean ≤ 2 %; points the same; night: zenith radiance before pre-exposure ≤ 1e-8 lighting units and ≥ 300 stars detected (A); noon: 0 stars detected |
| U17 | fly there without loading | real-time `kiesel` and `thalassa`; Deterministic replays with `--check`; `probe holes` | exactly one Settle (scene start); P99 frame < 16.6 ms, no frame > 20 ms; 0 magenta and 0 enclosed background pixels; `validate()` clean every frame; resident ≤ 5,500 and in-frustum ≤ 1,400 every frame; `budget_limited` ≤ 2 %; 0 sink refusals; lag share P99 ≤ 1 %, max ≤ 3 % (E3 A4 definition over all drawn grids, displayed view, `STREAMING.md:1461`); `e_eye` ≤ 1.5; refine latency P99 ≤ 250 ms, max ≤ 500 ms; 0 undeclared TAA cuts; 0 instant LOD switches |
| U18 | patched-conic transfer | `transfer` with `--check` | U17's seamless conditions; hand-over at `next_event`'s tick with a jump ≤ 1e-6 m and ≤ 1e-9 m/s; capture periapsis in [7.5, 10] km (relaxation to [7.0, 11.0] km recorded, R17); landing reached |
| U19 | map zoom | real-time `zoom` | 2 m → 2e21 m → 2 m; 0 TAA resets; 0 instant LOD switches; every F change rebased; in 99 % of frames ≤ 1 % of pixels change by > 48/255; every representation band of §7.2 present at 7 checkpoints; P99 < 16.6 ms, no frame > 20 ms; no NaN or ∞ pixel; orbit lines ≤ 1 px from the analytic ellipses; the home star ≤ 1 px from its catalogue projection at 1 kpc and 30 kpc |
| U20 | telescope | real-time `telescope` with `Streamer::drawn` inspection | drawn level at the view centre ≤ 5 (3.5°), ≤ 4 (2°), ≤ 1 (0.25°) within 3 s of an eyepiece change; `e_eye` ≤ 1.5; caps hold; P99 < 16.6 ms, no frame > 20 ms; tracking error ≤ 5 px over 30 s; Kiesel pixels temporal std ≤ 2/255 over 32 tracking frames; after closing: Primary lag share ≤ 1 % within 1 s and ≥ 90 % of its resident chunks kept |
| U21 | frame switches | `probe switch` on `kiesel` and `thalassa` | every change of F, N and the camera's scene: 0 TAA resets, 0 instant LOD switches, image change ≤ 2 × the median of the 10 previous frames; drawn non-subject bodies ≥ 16 px move ≤ 0.05 px per frame in render space (analytic, ×1 routes) |
| U22 | budgets | bench `universe` object; lighting against a universe-inactive replay of the same frames | `sky_layer` P99 ≤ 0.25 ms (`night`); galaxy ray march ≤ 0.6 ms; lighting +0.20 ms (+0.35 ms in eclipse frames); `overlay_3d` ≤ 0.10 ms; E4 frame-thread CPU P99 ≤ 0.5 ms; selection P99 ≤ 0.5 ms with 8 grids (E3 A6); start-up ≤ 3 s off the frame thread (A); VRAM < 3 GB; E4 GPU resources ≤ 96 MB; base caches as configured (443.5 MiB); pipelines < 64 |
| U23 | determinism and multiplayer | goldens of 10,000 Conic evaluations, 1,000 `next_event` searches, 10,000 densities, 1,000 `frames_at`, the home `canonical_hash`, on 1, 4 and 9 workers in dev and release; route shots twice; `observer` route | identical hashes; shots identical under the criterion E3's A16 is accepted with (`STREAMING.md:1473`; E2 shots differ in a few LSB, repo `docs/STAND.md:35-36`), fallback ≤ 0.05 % differing pixels and ≤ 2/255; the Omni camera's nodes within 312 m reach e ≤ 1 within 3 s while the Primary's lag share stays ≤ 1 % |
| U24 | multi-body forecast | Inline selection with a mock sink at 24 poses (S; Kiesel surface; 20 km, 2 km, 300 m above Kiesel; the 5 eyepieces on Kiesel; 1° on Thalassa; map at block level over Kiesel and over Heimat; observer) with classes from the real `CubeHillsSource` | desired resident ≤ 4,400; Primary in-frustum ≤ 1,120 |
| U25 | beauty | E4 showcase (32 shots, 4 motion pairs) plus the E2 and E3 showcases; 3 judges, 14 criteria (`ARCHITEKTUR.md:633-645`) | every judge averages ≥ 8.0, no criterion below 7.0; U1–U24 still pass after every fix |
| U26 | workspace | `check.ps1` | green |

---

## 10. Work packages and build order

### 10.1 Packages
Paths relative to `engine/`; ownership disjoint. Every path is free of E3 (`STREAMING.md:1485-1488,
1574-1576`) or belongs to the hook batch, whose owners make those changes.

**WP-U0 — hook batch (§10.2).**
- Owns (temporarily, through the E3 owners or one integrator the lead assigns): the E3-owned files
  of §10.2 and new `crates/cp-render/tests/voxel_universe_hooks.rs`; also
  `crates/cp-render/src/shader/wgsl/voxel/taa.wgsl` (free, `STREAMING.md:1574-1576`; changed here
  together with `taa.rs` so that the `GpuTaa` mirror stays consistent, then owned by WP-U3).
- Depends on: WP-D, WP-F, WP-G and WP-H landed; the frozen `extension.rs` and `bodies.rs` layouts and
  the stub files `src/shader/wgsl/universe/*.wgsl` of WP-U3/WP-U4 (same batch).
- Tests: §10.2 per hook; U11 legacy images. Time-boxed to 3 days; then the fallbacks decide.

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
  `tests/{universe_light.rs, universe_map.rs}`.
- Deliverables: §6.2, §6.3, the GPU level function, the universe data layout, `MapOverlay`,
  `Camera::rebased`/`GridPose::rebased`.
- Tests: U9, U10; Rust ↔ WGSL layout mirrors; `body_shape.wgsl` vs `GravityField::level` within 1e-5
  relative on 10,000 points; map line coverage 1.5 ± 0.25 px and depth occlusion.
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
  rejects plane generators on cube bodies and unknown keys; `BodyAlbedo` vs a brute-force sum;
  occluder pre-cull consistent with `disc_visibility`; exposure monotone and continuous, night light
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

### 10.2 The hook batch (WP-U0; additive, default-off; after WP-F, WP-G and WP-H land)
**GpuObject.flags layout (frozen on day 0).** Today `flags` is "zero; reserved for per-object flags
(moving objects that write velocity)" (`cp-render/src/voxel/layout.rs:816-817`) and is written as 0
in `compose_object` (`cp-render/src/voxel/camera.rs:298`); E3 keeps it for velocity
(`STREAMING.md:843-844`). Bits: 0–3 light slot; 4 moving (H-F4); 5–7 reserved; 8–12 object fade
stored as `16 − level` (0 = full); 13–15 reserved; 16–19 ground-map set (0 = the frame's default
set); 20–31 reserved. All zero = legacy.

| Hook | Owner, files | Change | Need | Fallback | Test |
|---|---|---|---|---|---|
| H-F1 | WP-F: `voxel/renderer.rs`, `voxel/pipelines.rs` | `VoxelRenderer::render_with(gpu, &FrameInput, Option<&mut dyn FrameExtras>)`, `render` = `render_with(…, None)`; transient `sky` (Rgba16Float, output size); declared passes `after_lighting` (HDR load/store, before taa), `sky_layer` (after taa), `overlay_3d` (after composite and bounds, before overlay, output `LoadOp::Load`, depth read-only); `ExtrasContext` with depth and the TAA output; composite adds `sky.rgb` after exposure when recorded; timings under these names. Today `render` hard-codes its passes, composite clears the target and the overlay comes last (`renderer.rs:751`; `pipelines.rs:741-755`) | must | none: no stars, points or sun | a mock extra's quad appears only where T > 0; `overlay_3d` depth-tested against a known depth; default images unchanged |
| H-F2 | WP-F: `voxel/{layout.rs, renderer.rs}`, `shader/mod.rs`, `wgsl/voxel/{lighting.wgsl, common.wgsl}`, `debug_view.rs`, `wgsl/common/debug_view.wgsl` | `VoxelRenderer::set_universe(gpu, Option<&[u8]>)`: an 8 KiB uniform in the lighting pass (all zero = inactive). `BUILTIN_FILES` (`shader/mod.rs:151-171`) lists `universe/{light, eclipse, body_shape}.wgsl` (stubs from WP-U4 in the same batch). Call sites in `fs_lighting` (`lighting.wgsl:789-1056` at reading): slot from albedo alpha (loaded as `.rgb` today, `:796`); (a) slot ≥ 1 returns `universe_far_pixel`; (b) slot 0's direct term uses `universe_sun(position, normal)` instead of `frame.sun_color`; (c) slot 0 adds `universe_extra`; (d) slot 0's sky and ground ambient × `universe_ambient(position)`. When active: background alpha = `1 − cloud alpha` (today 1.0, `:794`), geometry alpha 0 (today 1.0, `:1056`), no disc core in the background (`sun_core`, `:305-310`; reflections keep it). Debug views 14 BodySlot, 15 Eclipse, 16 Transmittance (after E3's 0–13, `cp-render/src/debug_view.rs`) | must | relight of far bodies in `after_lighting` (pixels identified by OBB tests on depth-reconstructed positions); slot 0 keeps legacy light; U9's slot-0 parts recorded as deviations | stubs equal legacy; a synthetic slot-1 cube lit from the table (U9); legacy alpha untouched when inactive |
| H-F3 | WP-F: `voxel/{scene.rs, state.rs, layout.rs, cull.rs}`, `wgsl/voxel/{gbuffer.wgsl, cull.wgsl, common.wgsl}` | per-object words of the flags layout: `VoxelScene::set_object_light(object, u8)`, `set_object_fade(object, 0..=16)`; the G-buffer writes `albedo.a = 1 − slot/255` (today the constant 1.0 in `gbuffer()`, `gbuffer.wgsl:955` at reading; no shader reads it, `lighting.wgsl:703, 796`); an item keeps threshold b only if its own fade keeps it and `b < object level`; level 0 produces no draws on paths A, B and direct (`common.wgsl` `slot_masks`, `cull.rs` mirror, `STREAMING.md:889-894`) | must (fade: should) | without fade: hidden roots through the sink and a hard 2.0/2.4 px switch (§5.5) | slot round trip through the G-buffer; exact coverage at all 17 levels; level 0 gives 0 fragments; legacy G-buffer bit-identical |
| H-F4 | WP-F: `wgsl/voxel/gbuffer.wgsl`, `voxel/{pipelines.rs, layout.rs, scene.rs, taa.rs}`, `taa.wgsl` | `VoxelScene::set_object_moving(object, bool)` → bit 4; flagged objects write screen velocity from `prev_local_to_clip` (composed but unused today, `camera.rs:291-295`) into an `Rg16Float` target (`ARCHITEKTUR.md:468-470`); TAA reprojects those pixels by it (today static only, `taa.wgsl:141-153`) | should (required by P2/E8) | F = displayed subject (§4.4); telescope routes ≥ 20° elevation; smear at warp recorded | known motion reprojected within 0.05 px |
| H-F5 | WP-F: `voxel/{renderer.rs, scene.rs, state.rs, stats.rs}` | `VoxelRenderer::rebase(change: RelativeTransform)` (old F → new F): maps the stored previous camera (`renderer.rs:210`) and every object's previous pose by `p′ = R·p + t` using `Camera::rebased`/`GridPose::rebased` (WP-U4); `FrameStats.taa_cut: bool` | must | one counted cut per change (fails U21) | a static scene rebased by a large rotation and translation: no cut, image within 1/255 on ≥ 99.9 % of pixels |
| H-F6 | WP-F: `voxel/{ground.rs, renderer.rs, scene.rs, layout.rs}`, `wgsl/voxel/gbuffer.wgsl` | `VoxelRenderer::set_body_ground_maps(gpu, &[FaceGroundMaps])`: several sets in one layer array with per-set `(R, 1/(2R), texel, size, layer base)` (one set today, `renderer.rs:433`; `ground.rs:159`); `VoxelScene::set_object_ground_maps(object, set)` → bits 16–19 | should | Heimat's maps for every body | each set sampled at its own R; set 0 equals E3's single set |
| H-F7 | WP-F: `voxel/{taa.rs, renderer.rs}`, `taa.wgsl` (free, changed in the batch) | TAA resolves alpha like colour (history at the reprojected uv, clipped to the 3 × 3 min/max, same weight; current alpha on cut; today alpha is 1, `taa.wgsl:139, 152, 176`); `VoxelRenderer::set_pre_exposure(p: f32)`: `GpuTaa` (144 B today, `taa.rs:79-89`) gains the ratio `P_n/P_{n−1}`, the history is multiplied by it before blending; every HDR write and the history clamped at 60,000 | should | exposure after HDR storage as today; only the sky layer pre-exposed (§6.5) | static edge: alpha temporal std ≤ 1/255 after 32 frames; a 1,000× exposure step causes no NaN, ∞ or overflow; ratio 1 and alpha 1 give legacy images |
| H-D1 | WP-D: `cp-stream/src/occlusion.rs`, `select.rs` | Frustum views use core occlusion when the eye lies outside the core (today they never occlude, `STREAMING.md:1106`) | optional | Primary at bias 1.5 while a Frustum view is displayed | a cube's far side is not refined in a Frustum view |
| H-D2 | WP-D: `cp-stream/src/select.rs` | the odometer Ω and the slack are per grid (`STREAMING.md:1109-1117` does not say) | optional | eye quantisation (§5.3) | a fast far grid does not raise a static grid's visits |
| H-G1 | WP-G: `cp-app/src/stream_glue.rs`, `generators.rs` | backend and sink take a `GridId → ObjectId` map; the factory exposes the `CubeHillsSource` builder, the six-palette builder and the face-ground-map builder | should | E4's own glue and factory, tested equal (same `GeneratorIdentity`) | prepared ranges equal on 200 keys |
| H-H1 | WP-H: `cp-app/src/lib.rs`, `cli.rs` | `pub mod universe;` (modules `lib.rs:31-46`); `Command::Universe(args)` dispatching to `universe::run_command` (dispatch `lib.rs:96-124`); the parser forwards everything after `universe` to `universe::options::parse`; one usage line | must | none | CLI parse tests |
| C1 | WP-G's owner or the lead: `content/base/systems/home.toml` | the keys and values below, after WP-U2's schema lands | should (U25 waits for it) | defaults (§2.3); gates use fixtures | `home.toml` loads; `tests/home_system.rs` green |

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
  `STREAMING.md:547-549`), `tree_density = 0.0`, palette grass, dirt, sand, snow → gravel, stone →
  basalt, water → basalt (dark maria in the basins); Cinder as Kiesel with stone → slate and E3's
  relief; Ignis `tree_density = 0.05`, grass → basalt, dirt → gravel, water → lava; Thalassa
  `continent_offset_m = 38.0` (mostly ocean); Glacia `snow_line_m = -200.0`, `tree_density = 0.2`,
  grass and dirt → snow, water → ice; Zephyr `tree_density = 0.5`; Relikt `tree_density = 0.0`,
  grass → gravel, dirt → clay, stone → slate, water → ice.

If the E3 agents have finished when the batch is due, the lead assigns it to one agent, who owns
those files exclusively until it lands; no other E4 package integrates before then.

### 10.3 Build order
1. **Precondition:** E3's WP-F, WP-G and WP-H have landed (with WP-B, WP-D, WP-E).
2. **E4 day 0:** freeze the signatures of §3–§4, §6.7 (`FrameExtras`, `ExtrasContext`, the universe
   data layout, the flags layout), the hook signatures of §10.2 and the runtime API of §8.1. WP-U2
   lands its data types with defaults within one day.
3. WP-U1, WP-U2, WP-U3 and WP-U4 start on day 0 (WP-U3/U4 against their own headless harness);
   WP-U0 runs in parallel, time-boxed to 3 days, in this order: H-H1 and H-F2's file registration
   with WP-U4's stubs, H-F1, H-F3, H-F5, then H-F2's call sites, H-F7, H-F6, H-F4, H-G1, C1; each
   hook lands with its default-image test.
4. WP-U5 integrates once WP-U1, WP-U2, H-F1, H-F3, H-F5 and H-H1 have landed, against WP-U3's and
   WP-U4's frozen APIs; the light model (H-F2), pre-exposure (H-F7), ground-map sets (H-F6) and
   velocity (H-F4) join as they land.
5. WP-U6 starts against WP-U5's frozen API and integrates as WP-U5 lands.
6. **Integration:** `check.ps1`; U1–U24 on an idle machine; C1; the beauty review (U25).

---

## 11. Risks and mitigations
| # | Risk | Mitigation |
|---|---|---|
| R1 | Visible correctness needs hooks in WP-F's busiest files (renderer, lighting, gbuffer, layout, taa) while E3 integrates or runs its beauty loop | small additive hooks with E4-supplied WGSL; defaults off; U11; one owner serialises them with beauty fixes; time-box and fallbacks; without H-F1 or H-F2 acceptance is blocked and escalated, not faked |
| R2 | The lighting pass is already over budget (2.2–3.2 ms vs 1.6 ms, repo `docs/STAND.md:31-32`) | slot 0's additions are O(60 flops) per pixel; eclipse work only for listed occluders after a cone test; U22 against an inactive replay |
| R3 | Multi-grid streaming was tested in E3 only with synthetic grids (`STREAMING.md:57-58`); the odometer scope is open | eye quantisation; U24 forecast; H-D2 |
| R4 | TAA without velocity smears bodies that move in F (warp, telescope foreground ≈ 8 px per frame at 1 km and 2°) | F = displayed subject; ≥ 20° telescope rule; U21 at ×1; H-F4 |
| R5 | f16 night values (a magnitude-0 star 7e-5 per pixel; moonlit terrain ≈ 4e-5) and overflow after a sudden day | pre-exposure with history rescale and the 60,000 clamp (H-F7); asymmetric adaptation |
| R6 | Sparse night sky: ≈ 500–1,500 naked-eye stars within 50 pc (A) against ≈ 9,000 on Earth | Milky Way panorama; the deferred catalogue v2 option; the beauty review decides |
| R7 | Every body is `cube_hills` until E6, so bodies look alike | generator parameters (palettes, relief, trees, maria, lava, ice) and tints via C1; per-body ground maps (H-F6); judges told the E6 scope |
| R8 | Eclipse geometry approximations (gnomonic projection, product of occluders, no limb darkening) | ≤ 0.25 % area error at α ≤ 0.05 rad (D); Monte Carlo test U6; CPU/GPU agreement U10 |
| R9 | Physics and render disagree on altitude and air | one level altitude (I11) for density, boundary, space factor, HUD and lighting; validation keeps every air inside r_K |
| R10 | The galactic tilt is rejected | the Milky Way lies on the planets' band (variety loss); the key stays for other systems |
| R11 | Conic numerics near e = 1, radial cases, cosh overflow; no asinh in det (`cp-core/src/det.rs:165-210`) | universal variables with exactly 12 Laguerre–Conway steps, period reduction, the domain cap, invariant tests in the near-parabolic band (U1); the count may only rise |
| R12 | Conic cost against PHYSIK's B5 (2,000 rails bodies) | hybrid evaluator (≤ 3 `sin_cos` for most rails orbits); U1 cost gate; lazy rails poses (P7) |
| R13 | Moving E3 code: every cited WP-D/F/G/H line moves | hooks against the landed code; builders re-read; names, not lines |
| R14 | P1 needs cp-universe in parallel | ownership by WP-U1/U2; `UniverseView` frozen on day 0; requests through E4; no cp-core change |
| R15 | The beauty bar of 8.0 may be out of reach (E2 ended at 6.79 / 6.93 / 7.18, repo `docs/STAND.md:36-37`) | the showcase centres on E4 content; scope told; the owner decides, as for E1/E2 |
| R16 | Lost detail around the player while the telescope or map is displayed (Primary at bias 1.5) | re-refines from the memory cache within ≈ 0.5 s; the telescope switch is a cut anyway; U20 measures the return |
| R17 | The transfer search finds no Kiesel periapsis in [7.5, 10] km (6° inclination, e = 0.02) | 2-D search over departure tick and burn; recorded relaxation to [7.0, 11.0] km |
| R18 | A displayed Frustum view is not covered by the in-frustum cap (`STREAMING.md:1132-1134`) | ≤ ≈ 900 chunks (D, A); frame-time gates; H-D1 |
| R19 | Points in front of geometry ignore the camera's clouds (A) | rare (transits, mostly from space); recorded |
| R20 | The exposure model and many content values are interim (A) | parameters marked; data, not code; E5 replaces the exposure model |
| R21 | Eight worlds: start-up time (ground maps, bakes, star query ≈ 85,000 cells) and memory | parallel builds and disk caches inside the single Settle; per-body base caches (443.5 MiB) |
| R22 | Patched conics differ strongly from n-body near Kiesel (Heimat's tide ≈ 62 % of Kiesel's pull at its SOI edge, D) | accepted by `PHYSIK.md:115`; routes and physics share the model |

---

## 12. Proposed changes (not applied; the orchestrator decides)

**ARCHITEKTUR.md**
1. **§2.2 spaces** (`ARCHITEKTUR.md:56, 60`): System = "inertial frame, origin at the root star's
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
4. **§3.1 table** (`ARCHITEKTUR.md:188`): cp-universe adds "reference frames and state conversion,
   galaxy placement, photometry, eclipses and insolation, `UniverseView`".
5. **§5.3 cp-render:** light slot in the G-buffer albedo alpha (`1 − slot/255`); HDR alpha = T,
   resolved by TAA; the `after_lighting`, `sky_layer` and `overlay_3d` passes through `FrameExtras`;
   per-object fade, light slot and ground-map set; `rebase`; pre-exposure with history rescale; the
   GpuObject flags layout; velocity for moving objects (E4 should, P2 must).
6. **§6 cp-universe** (`ARCHITEKTUR.md:510-512`): replace the bullet by a summary of this file:
   `Conic` (hybrid evaluator, any e, tick-exact analytic crossings, 64-byte encoding); `SoiTable`
   (scenes, 0.5 % margin, events, rails verdict, hand-over); level, altitude, r_K; atmosphere as a
   function of the level, every top inside r_K; photometry with a per-system distance scale;
   analytic eclipses; placement; `UniverseView`; optional schema keys with generator parameters as
   data; canonical hash and body table; and a reference to `docs/UNIVERSUM.md`.
7. **§6 cp-app** and **§5.4:** the universe scene `cpe universe run|shot|bench|probe`.
8. **§6 cp-save / cp-net** (`ARCHITEKTUR.md:547-563`): a save stores the universe identity
   (catalogue version and seed, system keys and canonical hashes) and the body table; joins compare
   the universe identity next to the content hash and per-body `GeneratorIdentity`; the universe
   itself is derived data.
9. **§7 budget** (`ARCHITEKTUR.md:584-585`): `sky_layer` (≤ 0.25 ms, ≤ 0.6 ms with the galaxy ray
   march) and `overlay_3d` (≤ 0.1 ms) inside the named 2.0 ms reserve; universe lighting (+0.2 ms)
   inside the lighting line; universe frame-thread work (≤ 0.5 ms) inside "rest 0.7".
10. **§8 scale ladder** (`ARCHITEKTUR.md:599-612`): another body = its octree while its edge spans
    ≥ 4 px, a flux-conserving hand-over from 4 to 2 px, a point below 2 px with the Lambertian-cube
    flux of its measured albedo; lit by its own record (sun, irradiance, eclipse visibility,
    planetshine, haze, the camera's atmosphere); the star = an analytic disc in the sky layer; other
    stars = energy-conserving splats after TAA within 50 pc, plus a Milky-Way panorama and a galaxy
    volume; the map = a logarithmic dolly zoom at the eye's FOV with frame rebases; a telescope = a
    Frustum view with its own focal length and an LOD focal cap, displayed full-screen.
11. **§9 E4 row** (`ARCHITEKTUR.md:623`): replace by gates U1–U26.
12. **§1 principle 2 and §4.4:** generators, generator parameters, atmospheres, photometry and
    placement are data in system files; `GeneratorIdentity.macro_hash` covers the parameters.
13. **§11:** add decisions D1–D34 below.

**PHYSIK.md**
- **P1** Rails row (`PHYSIK.md:95`): entry "radius ≥ r_K and no `BelowKepler` event before the arc
  leaves the SOI (atmosphere implied: validation keeps every atmosphere top inside r_K)"; exits "SOI
  exit, entry into a child's SOI, or r < r_K"; radius events analytic, child entries by conservative
  advancement.
- **P2** `PHYSIK.md:102`: "with a fixed number of Newton iterations" → "a pure function of (conic,
  tick) with a bounded number of evaluations: `solve_kepler` (≤ 3) for closed orbits with e ≤ 0.95,
  exactly 12 Laguerre–Conway steps otherwise".
- **P3** SOI (`PHYSIK.md:103`): membership by `SoiTable::scene_of` with `SOI_MARGIN` 0.005 (enter at
  0.995·R, leave at 1.005·R) at tick boundaries; the root star's scene is `FrameId::System`.
- **P4** Interface (`PHYSIK.md:289-293`): `UniverseView` as UNIVERSUM §4.3, implemented by
  `TickUniverse`, built once per tick.
- **P5** Forces (`PHYSIK.md:203`): air density from `UniverseView::air_density`, a C¹ function of the
  level altitude, exactly 0 at the top.
- **P6** A conic's μ is its centre's μ alone; body orbits keep μ_parent + μ_body.
- **P7** PoseBoard (`PHYSIK.md:281`): rails bodies are published as (stage, conic) and evaluated on
  demand, so B5 (`PHYSIK.md:310`) does not pay for every rails pose every tick.
- **P8** Save section (`PHYSIK.md:264`): `FrameId`s and scenes are written through the body table.

**STREAMING.md** (notes and optional requests to WP-D; E4 needs no E3 change)
- **S1** "E4 adds other grids' oriented boxes to the same test" (`STREAMING.md:1106`) → "E4 needs no
  cross-grid occlusion: far bodies are root-only (UNIVERSUM §5.6)".
- **S2** Every grid appears in every `StreamFrame` (E4 relies on it; `STREAMING.md:333-334` leaves it
  open).
- **S3** Optional H-D1 (Frustum-view core occlusion) and H-D2 (per-grid odometer).
- **S4** Stale citations: `daylight` is at `cp-app/src/scene/sky.rs:143` (cited as `:129` at
  `STREAMING.md:1332`); the telescope requirement is repo `docs/SPIELPLAN.md:140-147` (cited as
  `docs/STAND.md:140-142` in D9 at `STREAMING.md:1745`); `PIPELINE_COUNT` is 16
  (`cp-render/src/voxel/pipelines.rs:57`, cited as 11 at `STREAMING.md:820-821`); `GpuFrame` is 480 B
  (`layout.rs:897`, cited as 464 B at `STREAMING.md:846`).

**Content:** C1 (§10.2).

---

## 13. Decision log
| # | Decision | Reason | Rejected |
|---|---|---|---|
| D1 | Base design "bild" (judge totals bild 90, nahtlos 89, zukunft 85); grafts: analytic disc–polygon eclipses, mesh-measured albedo, generator parameters in system files, per-body ground maps, insolation and sky objects, identity and body table, telescope LOD cap, optics fields, hybrid conic with analytic crossings, lazy rails poses (zukunft); map opened at the eye pose, patched-conic transfer route, observer route, hook fallbacks and time-box, validation tightening, rebase helpers (nahtlos) | the image-first base with the best probe suite, strengthened where the judges argued for the others | — |
| D2 | Sky content after TAA in a pre-exposed layer weighted by the TAA-resolved T; points depth-tested, front points at full weight | no jitter or history on points (no twinkle under variance clipping and anti-flicker, `taa.wgsl:157-175`); antialiased occlusion; f16-safe; transits stay visible | splats before TAA; a hashed star field (`src/client/render/shaders/sky.wgsl:194-209`); T on every point (hides transits) |
| D3 | Pixel-integrated Gaussian σ 0.6 px, 5 × 5, renormalised | exact energy at every sub-pixel position | single-pixel points |
| D4 | Light slot in the free albedo alpha as `1 − slot/255` plus an 8 KiB universe blob | one byte and one branch; slot 0 keeps today's 1.0 | one sun for every pixel (Thalassa's phase off by 43–168°, D); a renderer per body |
| D5 | Own-body horizon from the gravity up (continuous) with E2's sun curve, plus the prototype's slab self-shadow | no seam along the diagonal ownership planes; the camera's face equals E2 | the owner-face terminator (hard switch at edges) |
| D6 | Eclipses by analytic disc–polygon visibility, one algorithm in f64 and f32 | no penumbra noise; square shadows; deterministic for the simulation | 16 or 64 disc samples; sphere formulas |
| D7 | Atmosphere density as a function of the level altitude; every top inside r_K; validation reach √3(R + top) | hydrostatic direction, C¹, constant on equipotentials (sea level at edges and corners 96–98 % of ρ0); rails need no atmosphere check; Relikt's air exceeds the old reach | a max-norm shell (corners beyond r_K on three bodies); a sphere (not cube-shaped near the ground) |
| D8 | One altitude `a = ρ − R` everywhere | one function on CPU and GPU | geopotential height on the CPU with max-norm on the GPU (bild's inconsistency) |
| D9 | One photometric distance scale per system, default from the first planet | physical star luminosities; the in-system sun is one solar constant | the catalogue's 1 L☉ at 8,192 km (4.5e11 W/m²); `4πR²σT⁴` of the 70 km sun with an artistic star gain |
| D10 | Telescope and map as full-screen Frustum views, one rendered camera per frame; PiP specified as CR-F9 | fits E3's API and the single-view renderer (`renderer.rs:210-212`) | two render calls per frame (cuts, jitter interleave, double uploads) |
| D11 | F = displayed subject (eye: N; telescope: target; map: focus), rebased on change | exact TAA for the subject without velocity; no cuts | F = SOI frame (smears the tracked target: ≈ 0.35 px per frame at 2°, ≈ 1.4 at 0.5°, D); anchor spheres around SOIs |
| D12 | The map opens at the eye pose with the eye's FOV and dollies at that FOV | no TAA cut and no full walk at opening (`taa.rs:125`; `STREAMING.md:1114-1115`) | a 50° map FOV; FOV zoom |
| D13 | Planetshine as an extra Lambert light | correct on mixed day and night faces | swapping the main light to the moon |
| D14 | Hybrid conic: `solve_kepler` for e ≤ 0.95, 12 Laguerre–Conway steps otherwise; analytic tick-exact crossings; cost gate | reuses the tested solver at a third of the cost; robust near e = 1 and radial; no 64-step bisection for radii | one universal path everywhere (≈ 3 × cost, A); 24 Newton steps; separate Barker branches |
| D15 | SOI margin 0.005 in physics; root → `FrameId::System` | no flapping along boundaries; events stay tick-exact against the shifted radii; strictness is a new decision, not stated by `PHYSIK.md:103` | memoryless membership; render anchors tied to SOIs |
| D16 | Speed law `f·(10 + a)` up to 2e7 m/s, Shift × 5 | continuous with E3 below 3 km; one LOD level per ≥ 0.69 s; the step stays below the TAA cut distance | E3's 3,000 m/s cap (≥ 12 min to Thalassa); Shift × 6 (every frame a cut above ≈ 500 m); `v = 1 s⁻¹·max(a, 1.7 m)` (1.7 m/s at eye height) |
| D17 | Generator parameters in the system file, opaque to cp-universe, hashed through the generator identity | one place per body; saves and joins pin them | `content/base/worlds/*.toml`; per-key code rules |
| D18 | No cross-grid occlusion; far bodies root-only | nothing to save at home-system distances | a cp-stream occluder API in E4 |
| D19 | Point flux from per-face albedo measured on root meshes | point and geometry share their colour and flux | a fixed albedo |
| D20 | Far-grid eye quantisation in cp-app | keeps far rotating lattices out of the odometer; invisible to LOD decisions | waiting for H-D2 |
| D21 | Non-displayed Primary at bias 1.5 | budget for the displayed view, quick return from the memory cache | equal priorities |
| D22 | Galactic orientation as data; home 60.2° through C1 | the Milky Way crosses the planets' band as in the real sky; cheap before saves of galaxy positions | axes parallel to the galaxy's forever; a hard-coded constant |
| D23 | `cpe universe` sub-command | two dispatch lines instead of edits to exhaustive scene matches | `SceneName::Universe` |
| D24 | One hook batch in E3 files after E3 lands, by their owners, time-boxed, each hook with a fallback and a test | ownership rule (`ARCHITEKTUR.md:654-655`); E3 images safe | E4 packages editing E3 files |
| D25 | Optional schema keys in side tables; `BodyDef`/`CubeDef` unchanged; `home.toml` only through C1 | struct literals and WP-G's code keep compiling; `home.toml` is WP-G's (`STREAMING.md:1592`) | new required keys; `#[non_exhaustive]` plus new fields; E4 owning `home.toml` |
| D26 | No cp-core change; `RefFrame`, `SimTime` and frame helpers live in cp-universe | P1 owns det.rs; E3 kept cp-core unchanged (`STREAMING.md:1765`) | new `FrameId` variants; cp-core frame helpers |
| D27 | Deterministic insolation, sun events and sky objects in cp-universe | servers decide sunlight and telescope discoveries without a renderer; route searches reuse them | renderer-side visibility |
| D28 | `canonical_hash` and `BodyTable` now | `FrameId` serialises a session-local id (`cp-core/src/ids.rs:168-180`); one small module | raw `BodyId`s in saves |
| D29 | One loaded system in E4; the body-id base rule as a data contract | no speculative multi-system code (`ARCHITEKTUR.md:665-666`) while warp keeps disjoint ids | a multi-system `Universe` now |
| D30 | Catalogue v1 unchanged; v2 a deferred option | the digest stays pinned; the beauty review decides on density | luminosity strata in E4 |
| D31 | Pre-exposure with history rescale and a 60,000 clamp | moonlit nights out of f16 subnormals; no overflow after a sudden day | pre-exposure without rescale (ghosting, overflow); no pre-exposure (banding) |
| D32 | Telescope LOD focal cap per instrument | bounds demand; telescope quality becomes a game stat | uncapped focal lengths only |
| D33 | The patched-conic transfer as an end-to-end gate | exercises `Conic`, `SoiTable`, hand-over and rebases together | free flight only |
| D34 | Lazy rails poses proposed for P4 | 2,000 rails poses per tick would take B5's whole budget | evaluating every rails body every tick |

**Corrections recorded during synthesis** (errors in the input designs, fixed above): the map FOV
must equal the eye's (a 50° map would cut, `taa.rs:125`); telescope foreground smear is ≈ 8 px per
frame at 1 km in 2° (Heimat's surface moves ≈ 16 m/s in Kiesel's locked frame), not 100 px;
strict SOI membership is not stated by `PHYSIK.md:103`; the prototype's star day factor applies to
scattered light that goes dark at night and would stay ≈ 0.40 under E2's night colours
(`cp-app/src/scene/sky.rs:152-168, 196`), so E4 relies on a night model and contrast instead; free
flight Heimat → Kiesel takes ≈ 17 s, not 13 s; `system.rs:201-205` is the system's display name,
body names are `BodyDef::display_name` (`body.rs:261`); Kiesel at 109 km spans 2.9°, not 2.6°; a 2°
telescope on Kiesel refines ≈ 430–520 chunks on four faces, not ≈ 55 on the near side; the
lighting-pass sun edge is a ≈ 14.5 px soft ramp in a 2° view, not 11 px steps; lava is in
`content/base/blocks/fluids.toml:14`, not `terrain.toml`; `PIPELINE_COUNT` is 16; the old
validation reach `√3R + h` does not bound the level-shaped air; inner planets reach closest approach
at new phase, so full-phase magnitudes at closest approach are unreachable; `CubeHillsConfig`
already has `#[serde(default, deny_unknown_fields)]`; `GpuObject.flags` is a free word apart from the
reserved velocity bit; `taa.wgsl` is free for E4 (`STREAMING.md:1574-1576`); a frame-wide solar
eclipse factor would darken the whole landscape although Kiesel's umbra is only ≈ 3.9 km wide; E3's
A16 itself demands identical PNG bytes, so U23 follows whatever criterion A16 is accepted with.

---

## 14. Lead decisions (2026-11-28)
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
