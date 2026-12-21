# E5 – Light and atmosphere (contract)

**Status** — Revised draft, 2026-12-17. The five decisions of 2026-12-08 are recorded in §15.
The owner's approval of the full text is pending. This draft grants no permission to change E4.

Read it with `ARCHITEKTUR.md` v6 (the "contract"), `UNIVERSUM.md` (E4) and `STREAMING.md` (E3). E5 is planned lean
(the owner and the lead, 2026-12-06): one design instead of three, few gates, and E4's measuring tools (the GPU lock,
the guard, the bench and the guarded reader). Budgets follow `ARCHITEKTUR.md` §7, not repo `docs/SPIELPLAN.md` B5
(the lead, 2026-12-07). The facts come from the two E5 fact sheets of 2026-12-07, re-read in the code on 2026-12-08.
Where E5 needs another contract to change, §16 lists the text; that contract stays authoritative until the lead
applies it.

**Conventions.**
- Units: m, s, ms, px, bytes; "px" = pixels of the 1080-line reference viewport at 60° vertical FOV. "Codes" =
  8-bit sRGB values of a shot, "linear" = decoded. "Lighting units" as in `UNIVERSUM.md`.
- *Shall* binds, *may* allows. **(A)** = assumed without measurement: the first E5 bench or beauty round confirms or
  corrects it, and a failed assumption is reported, never silently changed. **(D)** = derived here from cited values.
- `crate/path:line` is relative to `engine/crates/`; `R` = `cp-render/src`, `A` = `cp-app/src`,
  `SH` = `R/shader/wgsl/voxel/lighting.wgsl`; `docs/…` = `engine/docs/…`; "repo `docs/…`" = `docs/` at the
  repository root. Line numbers were read on 2026-12-08; builders locate code by the quoted names and re-read every
  file before changing it.
- L- and U-numbers are `UNIVERSUM.md`'s lead decisions (§14) and gates (§9), K- and A-numbers `STREAMING.md`'s. A
  time line is a GPU P99 at the High tier on the GTX 1080 at 1920 × 1080 over Vulkan, the bench's `p99_all` (L37 (5)).

## 1. Scope and non-goals

### 1.1 Scope
E5 replaces E4's interim light with the design of `ARCHITEKTUR.md` §7 in the universe renderer and gives the player
control over it:
1. **Shadows** (§4): three cascaded shadow maps to 384 m and contact shadows; they close the owner's finding of
   2026-12-06 (repo `docs/ideen/E5-licht-atmosphaere.md`).
2. **Ambient light** (§5): half-resolution GTAO and the light clipmap (sky visibility, block light).
3. **Atmosphere** (§6): each body's sky from its optics keys, aerial perspective, limb, night, dusk and eclipse
   terms, and the cloud layer at a fixed world height.
4. **Exposure, TAA, post** (§7): the exposure model with an enclosure meter and physical emission, the TAA rework
   that closes E3's O2, render scale with TAA upscaling, bloom, AgX, the distance soft transition.
5. **Tiers, ray tracing, settings, menu** (§8), and **the map sky's own budget** (§9, `UNIVERSUM.md` L37 (4)).
6. **The inherited conditions** (§10) and the **measurement** that accepts them (§11, §12).

### 1.2 Non-goals
| Not in E5 | Where | Reason |
|---|---|---|
| volumetric clouds, clouds seen on distant bodies or from orbit, wind, ground and morning fog | E7 | §6.7 supplies a flat local layer per body in E5 |
| ice halos and sun dogs on Glacia | E9 | ice-crystal weather, separate from the atmospheric limb |
| water, screen-space reflections | E7 | `ARCHITEKTUR.md` §7 rows Water and Reflections |
| far shadows beyond 384 m (§7's sun-swept shadow-height map) | after E6 (E6, 2026-12-20) | it needs a pass of its own while the lighting row is over budget; terrain 2.0 supplies the heights (`GELAENDE.md` §3.5); until then the body's own horizon shades beyond the cascades (§4.2) |
| finer LOD and longer view distance at Ultra and Maximum | E6 | E3's caps and E4's budgets are set at High; terrain 2.0 sets LOD anew |
| planetshine, haze and emission on the far cube and point | E7 (E6, 2026-12-20) | `UNIVERSUM.md` L32 (3) leaves them out (A until E5); below 20 px they are a few codes, and E7 redraws clouds and haze seen from space |
| palettes and themes per body (data package C2) | E6 | E6-1 of E4's beauty round 2 |
| path-traced stills; ray-traced reflections | after the owner's RTX card; E7 | not measurable on the GTX 1080; reflections belong to E7's pass |
| a second view in the same frame (CR-F9) | later | no E5 image needs it |
| pixel-integrated tonemapping of point sources | deferred | L33 leaves this option open. G6 still requires the U8 and U16 measurements. |
| main menu, key bindings, sound | E8, E10 | repo `docs/SPIELPLAN.md` |
| any change to the legacy renderer or the E2/E3 scenes | never | U11, A18 |

### 1.3 Preconditions and parallel work
- L38 (3) permits E5 preparation while E4 measurements finish. E4 has priority on the machine-wide
  GPU lock. The E4 daytime exception covers only its authorised series. Guarded timing runs and the
  idle recording require a quiet machine at night. No other build or GPU step may overlap them.
- WP-L0 starts after approval of this draft on the integrated E4 tree with the lighting and CPU work
  of L37 (6), (7). Until acceptance, label comparisons provisional and identify the exact integration
  revision, dirty inputs by digest, binary, backend and image manifest. Freeze the final reference for
  G6 (b) only when E4 is accepted. Repeat provisional comparisons against it.

## 2. Invariants (binding)
- **I1 Universe path only.** E5 changes the path of `VoxelRenderer::new` and `A/universe/`. The legacy renderer
  (`R/shader/legacy/**`, `VoxelRenderer::new_legacy`, `make_legacy_renderer` of the E2/E3 scenes) stays frozen.
- **I2 The default is E4.** `RenderSettings::default()`, the `e4` preset, turns every E5 stage off; the universe
  renderer then draws E4's images (U11, G6). The universe scene applies the chosen tier.
- **I3 Perception in live frames only.** E5's perception terms (night-face floor, scotopic tint, enclosure meter,
  totality exposure) never act in the photometer path (`light::calculate_controlled`, fixed exposure), so U13–U16
  measure the physical image.
- **I4 What E5 keeps from E4:** the direct sun C(e, a) of `UNIVERSUM.md` §6.2 with its dusk gain (U9 pins it to E2's
  daylight), A(E) and its adaptation times, the 60,000 clamp and the history rescale (H-F7), the sky layer and the
  pass order of §6.1, light slots and table, the eclipse model (§3.7, §6.3), the TAA cut rule `max(50 m, 0.1·a)`.
- **I5 Data, not code.** Tier values, the exposure constants of §7.1 and every ray-tracing knob are data (§8.3).
- **I6 Deterministic measurement.** Shots, benches and probes ignore the player's settings file.
  Existing commands without `--e5` keep the `e4` preset, including `universe shot --camera 0..48`.
  With `--e5` (followed by the shot name for §11.1), High is the default. Use
  `universe shot --camera <n> --e5` to compare a numbered E4 view at High. Only in E5 mode may
  callers supply either `--tier <name>` or `--settings <file>`. Reject conflicts. Render at 100 %
  with both governors off unless the test specifies otherwise. Settle exposure before capture.
  Record effective settings, hash and renderer in each report.
- **I7 Code rules.** Use existing dependencies. §8.2 scopes the sole approved experimental opt-in
  (§15 (1), `ARCHITEKTUR.md` §3.3). Create fewer than 64 pipelines at start-up (U22).
  Run each pass at most once per frame in declared order.

## 3. Frame anatomy

### 3.1 Pass order (universe path, E5 stages on; new passes in bold)
1. `cull`, **`shadow_cull`** (compute: every resident item against each cascade's light volume);
2. `gbuffer`, `hiz`, `cull_late`, `gbuffer_late` (E3, unchanged), then the detail layer of plants and small shapes
   with its own pipeline, only in the live universe scene at tier High and above (`GELAENDE.md` §5.1; E6, 2026-12-20);
3. **`shadow_maps`** (depth only; cascades 0–1 every frame, cascade 2 every second frame);
4. `eclipse_tiles` (E4); **`clipmap`** (compute: occupancy of changed regions, sky visibility, block light);
5. **`contact`** (compute, full resolution, pixels within 50 m); **`gtao`** (compute, half resolution);
6. **`atmosphere`** (compute: the tables of §6.2, the froxels of §6.3); **`limb`** (compute, half resolution, only on
   frames with geometry beyond 8 km or the camera above half the air top, §6.4);
7. `lighting`, `after_lighting` (the existing passes, reading the E5 inputs);
8. `taa` (the E5 resolve, §7.2), optional debug `overdraw`, `far_terrain`, **`sky_bins`** (map frames only, §9), `sky_layer` (reads the completed bins on the map);
9. **`exposure`** (histogram, §7.1), **`bloom`**, **`soft`** (§7.4);
10. `composite` (AgX, bloom, sharpening, scotopic tint, dither), `bounds`, `overlay_3d`, `overlay` (HUD and menu).

At a render scale r below 1 (§7.2) the screen-sized passes up to item 7 run at render size, the rest at output size,
reading the depth by nearest-depth upscaling (`UNIVERSUM.md` §6.1, A). The ray-tracing stage (§8.2) adds `rt_build`,
`rt_shadows` and `rt_diffuse` in place of `shadow_maps`, `contact`, `gtao` and the clipmap's V within its range.

### 3.2 Budgets
| §7 row | E5 passes, planning split (A) | Gated line |
|---|---|---|
| Visibility 0.45 | E3's `cull` + `hiz` + `cull_late` ≤ 0.25 (A7); `shadow_cull` ≤ 0.20 (D) | `shadow_cull` ≤ 0.20 |
| G-buffer 1.9 | `gbuffer`, `gbuffer_late` (unchanged) | reported against 1.9, as E3's A7 |
| Shadows 2.0 | `shadow_maps` 1.7, `contact` 0.3 | 2.0 |
| Lighting 1.6 | `clipmap` 0.25, `gtao` 0.35, `lighting` 1.0 (E4's universe share ≤ 0.20, ≤ 0.35 on eclipse frames, inside) | 1.6 |
| Atmosphere + volumetrics 1.5 | `atmosphere` 0.8 (tables 0.1, froxels 0.7), `limb` 0.7 | 1.5 |
| Post 1.45 | `taa` 0.75, `exposure` 0.05, `bloom` 0.25, `soft` 0.2, `composite` 0.2 | 1.45 |
| Reserve 2.0 | `sky_layer` 0.25 (0.6 with the galaxy march), map sky 0.8 (§9), `far_terrain` 0.30, `overlay_3d` 0.10, `overlay` 0.10 (A) | E4's lines; map sky |
| Clouds 1.4, Water 1.0, Reflections 0.7 | E7 | — |

A row's value in a frame is the sum of its passes' timestamps, its line the P99 of that sum over the route's frames;
a frame without timestamps counts as slower than every measured one (L37 (5)). The split may move inside a row, the
row's line may not. These rows cover 8.9 of §7's 12.0 ms; E7's three rows keep 3.1 ms (D). E5's frame-thread CPU is
at most 0.2 ms P99, the part of §7's 0.7 ms rest that E4's 0.5 ms leaves (D). Preserve all four
E4 buckets in `universe.cpu_us`, including the reporting work inside views. Charge the additional
frame-thread preparation for E5 to a separate `e5_cpu_us` timer. Exclude nested E5 time from the
parent E4 timer, account for each interval exactly once and report the sum per frame. Gate each
timer separately on the same frames. Encoding and submit retain §7's own allocation.

**Decision: the lighting line stays 1.6 ms.** Today the pass reads 1.06–4.82 ms P99 on E4's routes
(`docs/bench/e4/e4-*.json`) and 2.3–3.0 ms on E2's hills (`docs/bench/e2-hills-abnahme.json`), with the screen-space
shadow march (2 × 32 steps, `SH:1017`), the 16-tap obscurance (`SH:929`) and the sky, cloud, fog, limb and thin-air
terms in one fragment shader (`shade_voxel`, `SH:1552`). E5 moves the march to `contact`, the obscurance to `gtao`
and the sky terms to the atmosphere row. Reason: §7 binds, and every other row already fills its share.

**Where the clouds are evaluated (2026-12-19).** Until 18 December the fragment shader evaluated §6.7's layer for
every pixel of the sky, of a distant body and of a mirroring surface: 12.4 ms of a 13.0 ms `lighting` pass under a
full sky. The `limb` pass now evaluates it once per half-resolution texel, the sky-view pass once per direction for
the sea's mirror, and `lighting` interpolates. Only still mirrors (ice) evaluate it themselves. The same texel
carries the layer's shadow on the ground. The cost counts in the Atmosphere row. A test keeps the layer out of the
other lighting paths. `measure/light_cost.rs` times every pass at fixed cameras. On 19 December neither row met its
line there; the guarded routes of G2 decide.

**Speed round of 20 December 2026 (A, daytime medians at fixed cameras, 1920 × 1080, GTX 1080, no verdict for G2).** All
passes together, before and after:

| View | before | after | `lighting` before | after |
|---|---|---|---|---|
| Glacia, ice (showcase 45) | 16.6 | 11.3 | 10.3 | 5.9 |
| Forest route, 5 s | 15.4 | 13.6 | 7.3 | 6.0 |
| Thalassa, ground (44) | 13.9 | 10.8 | 6.3 | 4.0 |
| Heimat, evening wood (1) | 13.2 | 11.7 | 5.8 | 5.0 |
| Zephyr, ground (46) | 13.0 | 11.6 | 5.2 | 4.6 |
| Ignis, ground (43) | 12.0 | 10.7 | 4.7 | 4.2 |
| Heimat, sunset (4) | 10.1 | 9.0 | 2.8 | 2.6 |
| Kiesel route, 2 s | 10.1 | 9.1 | 2.5 | 2.3 |
| Kiesel, ground (15) | 8.9 | 8.1 | 5.5 | 4.9 |
| Thalassa route, 40 s | 7.7 | 6.4 | 0.9 | 0.9 |
| Heimat from space (34) | 6.6 | 6.1 | 3.9 | 3.6 |

The lighting row (1.6 ms) is still broken wherever ground fills the image. What helped, so that later passes start from it:

- *Froxels end at the ground.* A column searches the depth of its own tile and half a tile around it. Behind the farthest
  receiver it only continues evenly, for the next frame's reprojection. Low in the air the sky never reads the volume.
- *Ice reads the mirrored sky.* In live frames still mirrors take the clouds from the sea's table. Their own evaluation per
  pixel cost 3.8 ms. Frames at fixed exposure keep it.
- *No table indexed while the shader runs.* A constant array with an index the compiler cannot know is copied into slow
  memory for every pixel. The shadow taps come as values now, worth 1.3 to 1.6 ms. The same holds for a vector's component.
- *Reads side by side.* Taps that wait for each other cost more than their number. The relief reads its four taps at once.
- *Turns.* While the image accumulates, neighbours and successive frames take turns with the two halves of the eight shadow taps.
- *No loop counters.* The modules of E5 alone (`create_e5_module`) are created without wgpu's counter in every loop, which kept the driver from
  unrolling them. Every loop in them must therefore end by itself. Programs that E4 and the E2 scenes share keep it, or
  their pixels change in the last bit (`legacy_items_keep_the_e2_look`).

### 3.3 Memory and pipelines (High, D)
Cascades 3 × 2048² `Depth32Float` and an `R8Unorm` foliage flag (48 + 12 MiB), contact mask and GTAO (3 MiB), froxels
160 × 90 × 64 `Rgba16Float` ping-pong (14.1 MiB), limb march (7.9 MiB), bloom in `Rg11b10Ufloat` (2.6 MiB), post
target (15.8 MiB), tables (< 0.5 MiB): about 104 MiB of targets, with E4's (about 87 MB, `STREAMING.md` §7) under
§7's 400 MB; clipmap, occupancy and block-light ping-pong 32 + 1 + 16 MiB, under §7's 100 MB. Pipelines: 27 today
(`R/voxel/pipelines.rs:60`); E5 adds at most 20 (A), the ray-tracing stage 3 more where it runs.

## 4. Shadows

### 4.1 Cascades
- **Caster light.** The sun. At night, once the sun is 2° below the camera's horizon and the planetshine source of
  `universe_extra` (Kiesel from Heimat) is above it, that source (A): moon shadows, as E5-6 asks. In that window both
  direct terms lie below the sky's, so the switch does not show.
- **Layout.** Three cascades of 2048² in one array, split at 24, 96 and 384 m (A). Each covers the bounding sphere of
  its slice of the view frustum, so its size does not change when the camera turns, and its light-space origin snaps
  to whole texels, so shadows do not crawl. The texel grid turns with the sun about the grid point next to each
  cascade's centre, not about the frame's origin at the body's centre (`fit.rs`, `Grid`): pinned there, Heimat's sun
  slid it over the ground at 18 m/s. A held sun keeps every frame bit for bit; a cut pins the grid at the origin.
  Cascade 2 renders every second frame (§7). Casters in front of the near plane keep their depth through
  `DEPTH_CLIP_CONTROL` (`R/gpu/features.rs`; active on the GTX 1080).
- **Casters.** `shadow_cull` tests every resident item of the grids that reach a cascade, not only those in view. A
  fading family member is drawn iff it keeps threshold 8, exactly and without dither (`STREAMING.md` §6.3). Cutout
  items (leaves) use an alpha-tested depth pipeline, so gaps in crowns pass sunlight.
- **Foliage.** Next to depth the pass writes whether the nearest caster is foliage. A receiver behind foliage gets
  E2's share of the sun through leaves (`SHADOW_FOLIAGE_LIGHT` 0.2, 0.04 under a low sun, `SH:1021-1029`), so woods
  keep the green shade E2's beauty rounds set (A).
- **Filtering.** Rotated Poisson PCF of 8 taps (A), rotated per pixel and frame and resolved by TAA (§7). The penumbra
  is the source's angular size times the receiver-to-blocker distance: a 4-tap blocker estimate at High, a 16-tap
  blocker search (PCSS) at Ultra and Maximum (A); Cinder's 2.7° sun softens shadows, Relikt's 0.4° sharpens them
  (repo `docs/PLANETEN.md` §5). Normal offset by texel size (A); cascades blend over the last 10 % of a slice, and the
  last fades out at the range's end.

### 4.2 Contact shadows and beyond the range
- **Contact shadows.** E2's screen-space march (`shadow_march`, `SH:1057`) trimmed to ≤ 16 steps over ≤ 1.5 m (A), on
  pixels within 50 m (§7), in its own pass; a step that leaves the screen counts as lit, the cascades carry the rest.
  The owner's finding came from the old march, 28 m long with "unknown counts as lit" (`SH:1018`, `SH:1075-1081`): a
  crown outside the image left the ground lit, and the image edge cast a straight shadow edge.
  At terrain silhouettes require an intersection with the reconstructed
  voxel along the finite light segment, including samples in expanded
  raster coverage. Keep the existing fallback for replacement normals.
- **Inside the cascades** the shadow map replaces the march, `sun_fleck` and the crown heuristics; the G-buffer's
  canopy `openness` stays for far canopy beyond them (A).
- **Beyond 384 m** the body's own horizon H_0 (`UNIVERSUM.md` §6.2), GTAO within 240 m and the clipmap's sky
  visibility shade the terrain; mountains cast no sun shadow there until E6. Far bodies keep E4's self-shadow and
  eclipse terms.

### 4.3 Shadow-range governor
The first governor of §7: while the Shadows row's P95 over 120 frames exceeds 2.0 ms the range shrinks by 10 % a step
down to 192 m, and below 1.6 ms it grows back (A). Then E3's LOD bias (`BiasGovernor`, `A/stream_glue.rs:567`,
unchanged), then the render scale (§7.2); the chain lives in a new `A/universe/governor.rs`.

## 5. Ambient light

### 5.1 GTAO
Ground-truth ambient occlusion at half resolution: 4 slice directions with 6 steps to each side over a world radius of
1.5 m, at most 64 px (A), only on pixels within 240 m, where no LOD fade occurs (§7); rotated per frame, accumulated by
a depth-tested temporal filter, upsampled by depth, multi-bounce colour from the albedo. It multiplies the sky and
block light and the specular ambient, and replaces `ambient_obscurance` (`SH:951`, 16 taps at full resolution). E3's
cavity terms of the terrain stay.

### 5.2 Light clipmap
Four levels of 128³ `Rgba8Unorm` at 1, 2, 4 and 8 m around the camera (§7): block light in RGB, sky visibility V in A.
- **Occupancy.** A bit volume per level, voxelised on the GPU from the quads of every resident item inside the level,
  refreshed where a level scrolls (toroidal, in whole cells) or an item was uploaded, removed or changed its fade (A).
  Reason: the voxels live on the CPU in snapshots, the quads already on the GPU; the work stays inside cp-render.
- **Sky visibility.** Per cell the share of the upper hemisphere about the body's up (`universe/body_shape.wgsl`)
  open within 64 m, from 8 fixed cones through the occupancy of the level and the coarser ones; every cell refreshed
  every 16 frames (A). Caves, overhangs and interiors lose the sky's light; open ground keeps V ≥ 0.95 (tested).
  Only bricks with a surface in themselves or a neighbour and those at the eye are refreshed, and none once nothing
  has scrolled, faded or been uploaded for a whole cycle: nobody reads the others, and the result repeats itself.
- **Block light.** Emissive cells inject their radiance (§7.1); energy-conserving propagation steps through free
  cells, only in 8³ bricks that hold light: 4 per frame on level 0, 2 on level 1, downsampled into levels 2–3;
  square-root encoding against 4 lighting units (A). It diffuses RGB radiance and is no per-block light level (the
  project does not port Minecraft mechanics). Lava (`content/base/blocks/fluids.toml`) is the only emitter today.
- **Use.** The lighting pass samples the finest level holding the pixel, blended over a level's outer 8 cells, half a
  cell along the normal: sky ambient × V × GTAO, block light × GTAO.

## 6. Atmosphere

### 6.1 Medium from the optics keys
- With ρ̂(a) = ρ_air(a)/ρ0 of `UNIVERSUM.md` §3.6 (constant on the level sets: a rounded cube near the ground, a
  sphere higher up), a body's air scatters β_R·ρ̂ (Rayleigh, `rayleigh_per_m`, RGB) and β_M·ρ̂ (Mie, `mie_per_m`,
  Cornette–Shanks phase with `mie_g`, single-scattering albedo 0.9 (A)) and absorbs β_A·ρ̂ (`absorption_per_m`, RGB);
  `tint` colours the Mie scattering (A). The keys exist in the schema, stored uninterpreted (§3.6, §3.9 there).
- **One medium with E4's sun.** Over a face centre the zenith optical depth (β_R + β_M/0.9 + β_A)·∫ρ̂ da shall equal
  the body's `extinction` within 1 % per channel (a content check), because E4's direct sun C(e, a) uses `extinction`
  (I4). For air with missing optics keys let I = ∫ρ̂ da > 0 in metres and m = 0.3 × the smallest
  channel of `extinction`. Set β_M = 0.9·m/I, β_R = (`extinction` − m)/I per channel, β_A = 0
  and `mie_g` = 0.8 (A). Return zero coefficients directly for airless bodies.
- **Content request C-E5 (data only).** Optics keys for Heimat, Ignis, Thalassa, Glacia, Zephyr and Relikt in
  `content/base/systems/home.toml`, chosen for repo `docs/PLANETEN.md` §2 and E5-5: Heimat blue, Ignis mustard
  (absorption in the blue), Thalassa pearl white (strong Mie), Zephyr lavender at horizon and limb, Glacia pale steel
  blue, Relikt's zenith at most 15 % of Heimat's at equal sun height with stars by day; values (A), tuned in the
  beauty rounds. Every existing number stays (U7). The home `canonical_hash` changes, so U23's golden of it is
  regenerated once with this reason (`ARCHITEKTUR.md` §2.7); no generator identity changes. Cinder stays airless.

### 6.2 Tables
The `atmosphere` pass builds, for the environment body N:
- the **multiple-scattering table** (32 × 32 over altitude and sun elevation; the isotropic approximation of Hillaire
  2020) and the **sky irradiance table** E_sky(a, e) (64 × 16 (A): the sky's irradiance at altitude a on a surface
  facing its own up, the sun at elevation e above that up), whenever N or its optics change;
- every frame the **sky-view table** (192 × 108 about the camera's up, rows denser at the horizon (A)): 32 steps per
  ray (A) through N's real shell (`body_shape.wgsl` level → altitude → ρ̂), single scattering plus the
  multiple-scattering term; a second table for the moonlit sky (the planetshine source at its irradiance) while
  that source is up and the sun is below −6° (A).
  Use the centre ray for the solar sky. Where the body's night shadow
  exits within the angular footprint of the atmosphere's upper edge, blend
  continuously to four directions on a 2 × 2 Gauss grid (A). Average
  linear scattering and transmission before pre-exposure. The moon table
  keeps one direction per texel.

**Decision: the sun's transmittance inside the medium is E4's air-mass model** `exp(−k·m(e)·f(a))`
(`R/shader/wgsl/universe/light.wgsl`: `universe_air_mass`, `universe_column`), not a transmittance table. Reason: a
table assumes a sphere, N's shell is a rounded cube over its faces, and E4's model already matches E2's daylight
(U9). Background pixels read the sky-view table; the stellar core stays in the sky layer.

### 6.3 Aerial perspective and fog
On airless bodies omit atmospheric fog and scattering. Keep any local layer of §6.7 separate.
For bodies with air use one froxel volume of 160 × 90 × 64 with exponential slices to 8 km (§7).
Each froxel contains N's medium plus E2's height fog
(2.5e-4 /m, 300 m scale height, `A/scene/sky.rs`) as a second Mie component (A), lit by the sun with the cascades'
visibility within 384 m (shafts) and the cloud layer's shadow (§6.7), by the moonlit sky and by multiple scattering;
integrated front to back into in-scattering S and transmittance T, blended with the reprojected last frame (A).
Geometry becomes `L·T + S`. It replaces `fog_amount` and `fog_color` (`SH:1377`, `SH:603`) for slot 0.

### 6.4 Limb, orbit and far bodies
- **`limb`.** On frames with geometry beyond 8 km or the camera above half the air top, a half-resolution march of 48
  steps (A) through N's real shell continues the view ray from 8 km (or from the camera, above the air) to the depth
  or through the shell, upsampled by depth. With the density constant on the rounded level sets, the limb is round at
  edges and corners, without rays from max-norm heights (R7, E5-4); its colour comes from the optics, its strength
  from the path through the air.
- **Replaced when E5 is active.** The `e4` preset and legacy path keep
  `limb_glow`, `thin_air`, `LIMB_GLOW`, `THIN_AIR_COLOR` (`SH:517-580`), the
  cube-face fog rule (`FOG_OTHER_FACE_MAX`) and E3's space factor (`set_space`, `STREAMING.md` §6.9).
- **Far bodies** with air (slots ≥ 1) keep E4's own-haze formula (`UNIVERSUM.md` §6.2 item 2) with a colour from
  their own optics (a 16-entry table per body by sun elevation, computed on the CPU at load, A) instead of Heimat's
  palette; the camera's air over them is the sky-view table's transmittance and in-scattering in their direction.
- **The rim of a body in space (A, 19 December 2026, `universe/orbit.wgsl`).** The atmosphere pass holds the medium of N
  alone, so from airless Kiesel Heimat had no rim. Marching the air's level sets, which are cubes, also ends in points at
  the corners. In live frames the lighting pass therefore draws the rim of every resolved body with air on the open sky
  around it: the Euclidean distance between the ray and the reference cube (six bisections, no samples) falls off over
  0.07 and 0.22 scale heights (`rim.w`), and since 20 December 2026 (proposal) over a soft veil of 0.22 on the dark and 0.5
  on the sunlit side; air thinner than Heimat's counts up to 2.2 times its share. It takes the body's zenith extinction, the haze palette of the faces it hangs over and
  a warm tint towards the sun. Its width never falls below a pixel. N's own marched shell hands over to it between one and
  three times the height of the air top; over N's ground half of the haze stays. The rim fades with the analytic cube's share.
  Fixed-exposure frames upload no mask (`reserved_header[5]`), so U13–U15 measure bodies without it.

### 6.5 Night
- **Ambient per pixel.** Slot 0's sky ambient is E_sky(a_p, e_p) at the pixel's own up plus the moonlit sky and the
  night floor, times V and GTAO. It replaces `s_amb` (`universe_ambient`, `universe/light.wgsl`), which is 0 on every
  face at night, so the moonlit sky never reached the ground (R5, E5-6). No term carries the camera's day sky to a
  night face, so U9's night face seen from orbit stays below 5 % of the day face.
- **Night floor.** E4's ≈ 6e-9 lighting units (`UNIVERSUM.md` §6.5) becomes the zenith radiance of an airglow layer at
  85 % of the air top (A). Seen tangentially it brightens towards the limb: the lit ring of night sides with air
  (E5-3). Its zenith value stays, and with it U16's night zenith (≤ 1e-8) and the meter's floor.
- **Night faces (perception).** A resolved body's night faces keep at least 2 % (A) of its lit faces' luminance, so
  cubes do not read as open books (E5-3); below U9's 5 %. Moon shadows: §4.1; scotopic tint: §7.3.

### 6.6 Dusk and eclipses
- **Dusk.** The sky-view table replaces E2's palette sky (`daylight`, `A/scene/sky.rs`) in the universe path, so deep
  twilight darkens and the crescent and the planets show (R2, E5-2). The direct sun keeps C(e, a) (I4).
- **Eclipses.** On eclipse frames every sample of the sky-view table and of the froxels takes the sun's visible
  fraction at the sample (`universe_exact_eclipse`): the umbra's air darkens, sunlit air outside it lights a ring
  around the horizon. This replaces E4's zenith and horizon factors (`UNIVERSUM.md` §6.3, A). U14 reads the direct
  light and the sky layer's sun, which E5 leaves alone.
- **Corona (E5-1).** In totality the live exposure may rise to reveal the corona beside Kiesel.
  Aim for 15 codes and record the achieved profile. Keep the fainter ring if necessary (§15 (5)).
  U14 keeps exposure 1, the existing solar term and all of its limits.
- **The look of the air (art direction, live frames only, 19 December 2026).** The physical sky of one layer of a few
  kilometres sends a third to a sixth of the light of E4's palette sky: at noon the zenith shows as navy. Under a low
  sun the beam has lost its blue before it reaches the air overhead, and the meter, which sees only this weak sky, lifts the
  ground to a glaring yellow. The `air` rows of `content/base/render/clouds.toml` hold gains by solar elevation for the gas
  and the multiple scattering (RGB) and for the haze's forward lobe, the share of them that the sky's light on the ground,
  on the clouds and in the meter takes, an even share of the haze's light (`mist`) and the gains in orbit. They are
  named there as art direction. The first knot is neutral, so nights stay physical. An eclipse scales them by the sun's
  visible share. Fixed-exposure frames upload zeros, which are exactly the physical light: U13–U16 measure the same air as before.
- **Steps at dusk.** Between sunset and the end of twilight the rows of the sky view near the horizon take 96 steps
  instead of 32. With 32 the rows differed and the sky showed level stripes.
- **Two faces at an edge (proposal, live frames only, 20 December 2026).** Each face has its own sun, and the light of the
  air jumped at the plane of their edge. A point now takes the beam's extinction, the multiple scattering, the look and the
  sky's light on the ground from up to three faces. Their shares fall with the depth below each face's plane, over 0.15 of
  the half edge (A; 3.1 km on Heimat). The body's shadow in evenly scattered light softens alike; the haze's forward lobe
  keeps the true shadow, or the sun shines through the ground. The end of twilight of §6.5 waits for the sunlit air of a
  face up to twice that distance away. Fixed-exposure frames upload a width of zero: one face per point, as before.

- **What the eye keeps in the dark (proposal, A, K2, live frames of the eye only, 20 December 2026).** Where the exposure
  leaves nothing, the frame showed pure black: the moonless sky, the air over a night face beside a day, totality and every
  shadow without a sky. Pre-exposed lower bounds replace that black. Air shows at least 0.016 in night vision's blue-grey
  ([0.686, 1.003, 1.901]) times 1 − exp(−6 (1 − T)) against the sky, and times 1 − T in front of ground, with T its mean
  transmission: brighter at the horizon, nothing in space and little in Relikt's thin air. A brighter light stays, by
  (c⁴ + F⁴)^¼ per channel. A cloud shows 0.7 of the bound. Ground shows at least 0.05 (diffuse light over π, before its
  albedo). Shadows keep 0.1 of the sunlight beside them (after the clouds), less what the sky gives: nothing at Heimat's noon,
  all of it under black space. Close to totality, by (1 − visible)⁴, the sunlit air around the umbra adds a ring
  [1.5, 0.62, 0.2] · exp(−5 sin h) over violet [0.02, 0.018, 0.06], the ground takes [0.11, 0.075, 0.05], and the stars fade
  as under a sky of 0.04. The radiances of §6.5 do not change: the bounds act in the last pass, feed neither the sky view
  nor the meter, and are zero words at a fixed exposure.
- **The night side from space (proposal, A, 20 December 2026, after the owner's playtest).** The orbital shading of a body knew
  neither its sky's light nor the eye's bound on dark ground, so a night side that showed land and sea from low orbit went
  black farther out. In live frames each face of a resolved body now receives the irradiance of its own sky at sea level
  (the table of §6.5, through a visible sun, fading out between sines of 0.1 and 0.3), packed as three logarithmic codes in
  `face_albedo.w`. The eye's bound on ground rises from 0.05 on the ground to 0.06 in space with the surface's share in the
  exposure; far bodies take it only as far as the eye is in space. The terrain, the analytic cube and, at 0.22 of it, the
  cloud tops near and far share this light. By estimate the ground of a night face stays near 2 % of a day face, below U9's 5 %.
- **Dusk seen from space (proposal, A, 20 December 2026).** A round world has its dusk along the terminator, a cube along the
  edges between a sunlit and a dark face. There sunlight that has crossed 8 to 20 zenith columns of the body's own air
  colours the dark face in a band that falls off over 0.06 of the half edge, at most 0.12 pre-exposed, and the lowest part
  of the rim over 0.2 of it along the edge. The rim above stays blue, the sunlit face keeps its colours. Cloud tops take
  the reddened beam at a low sun and keep half of what that costs.
- **The look rounds of 20 December 2026 (proposal, A, live frames only).** Three rounds with three judges (nature, beauty,
  overall picture) on 21 views of Heimat and Kiesel.
  - *Rim.* Every outline of a cube is the edge between a face in view and a hidden one. The rim took its light from the hidden
    one and vanished where that lay in the night, as seen from Kiesel. The face in view now lights it as well.
  - *Air straight down.* The gains of the air's look (`clouds.toml`) fall by 85 % for sight lines steeper than 37 degrees from
    6 km up, or land that is green from space lies under a blue veil.
  - *Dusk.* The exposure loses up to half with the sun at the horizon, the sky's light on the ground turns violet and weaker
    after sunset, a low sun keeps two thirds of its colour on the ground and a quarter on leaves.
  - *Totality.* A corona around the moon, and the moon darker than the sky.
  - *Night.* Lit air and clouds outshine the stars. A full moon shows at 0.8 at most, so its maria stay visible. Airless night
    ground under a large neighbour gets up to 0.36 more of the eye's bound.
  - *Clouds from inside.* The sight line through the cloud around the eye ends after at most two thicknesses of the layer, air
    and self-shadow included, and a haze over the last 2.5 degrees closes the gap at the horizon. Folds of about 96 m with
    smaller ones on their flanks take the light from the sun's side. Clouds within 20 degrees of the moon get a silver edge.
  - *Airless ground.* Broad blotches of dust, and steps in the distance that no longer draw a line each. From space the
    shadow of the coarse ground map keeps at least 0.72 of the sun, or it blotches the body. In the sun the exposure may
    fall below its lower bound of 1 until the ground gets 4.4 before its albedo (`AIRLESS_GROUND_LIT`). Kiesel's noon stays
    as it is, and Cinder's ash no longer turns white.
  - *Behind a dark face.* Where a dark face is in view, the sun shines through all of the low air behind its outline. The rim
    there is gold, with red as dense as blue, up to twice as strong as the dusk along an edge.
  - *Sea.* The live sea has one filtered mirror for the sun and the moon (`voxel/sea_e5.wgsl`): the moon lays a broad, broken
    path of light on it, and the sun's reflection stays below the sun's own brightness in the sky.
- **Kiesel's ground (20 December 2026).** Craters in four sizes with terraced walls and central peaks, boulders of 1 to 4 m and
  soft edges of the dark plains are part of the terrain, so they change every mode, E4 and the frames at fixed exposure
  included. `universe_golden` still checks the old system with Kiesel's former parameters.
- **The sun from near and from afar (proposal, A, 19 December 2026, live frames only).** Between 0.2° and 6° of edge length
  the sky pass fades over the logarithm from the blaze to the surface in display light: a warm white middle, gold edges,
  cells, bright fields and spots, none of it at the display's white. Frayed threads, surges and short flames stand at fixed
  places on the cube's edges, and a faint glow follows the silhouette. From afar the point's size and its halo follow the
  flux before exposure, not a fixed 16 px radius at 8 % of the flux. The map, E4 and fixed-exposure frames keep the old sun;
  the filtered eyepiece keeps its light and takes the new prominences. A closed cloud layer hides the disc.
  In a planet's sky (proposal, 20 December 2026) the disc is about seven times brighter and tinted gold with the share
  of air before it, and a golden aureole of 2.6° e-folding, as bright as the sky behind it, lies over the grey forward
  haze within 9° of the sun. It goes with the sun's visible share. The corona of totality is unchanged.

### 6.7 Cloud layer at a fixed height
- Read a local layer per body key from `content/base/render/clouds.toml`. Store base and top in
  metres above the sea's level set, coverage in [0,1], linear RGB and a deterministic hole pattern
  (seed and width in metres). Check finite values, increasing heights, valid keys and coverage at
  load. Hash the table with the render settings. Keep the layer flat over a face and round across
  edges. Anchor its noise and height to the rotating body. The camera may cross the layer.
- The weather is a noise over body-fixed space (19 December 2026), no longer E4's pattern projected onto each face.
  Two octaves place the heaps, a wider one gathers them into fields and up to three finer ones round their edges. In the
  clear sky the finer ones fade out, where they would leave specks; in a closed layer they are 1.8 times deeper and wider (A). The
  shell can bend from one face to the next without a crease. The logistic inverse of the coverage sets the threshold.
  The sky under the layer (below 0.9 coverage) lets the part over another face fade out instead of hanging as a wall.
- **One weather per body (proposal, night of 19 December 2026; live frames only).** The clouds over the ground and the cover
  seen from space are one body-fixed field: broad weather with features of 2 to 9 km on Heimat, bent into swirls and bands,
  plus the layer's five octaves above. Where the broad weather is high the sky is overcast, where it is low it is clear, and
  heaps stand along the edge. View, self-shadow, cloud shadow, mirror and the cloud around the eye all read it. The mean is the
  row's `cover` (Heimat 0.3, art direction), else its coverage.
  `universe/orbit.wgsl` evaluates it at mid-height with the footprint of its pixel; octaves the footprint swallows widen the
  cloud's edge instead, so the cover keeps its place and its share. One 32-bit word per body (`reserved_tail[14..16]`, at most
  eight bodies) holds threshold, closed flag, colour, width, height and seed. It does not depend on the light slot.
  `cp_render::atmosphere::Weather` is the same function for the CPU. At load it fits the threshold to the mean cover of the
  body's row (4,096 points, within 0.02); `local_cover` gives the meter the cover over a place. Live froxels hold no
  cloud: there it turned into a blue haze in the steps of the slices. The aerial pass reads the layer from the eye on. Frames at fixed exposure carry no word and keep the even weather of their references.
- The light on the layer is two-stream (A): white where the sun reaches, the share 1/(1 + 0.11 τ) at the base, and a
  bright lining around the sun. Two samples towards the sun (0.05 and 0.14 of the width, four octaves) add up the cloud in
  the way, so the side away from it lies in shade and, at dusk, takes the sky's violet. A tinted layer takes its colour on
  again with its thickness: ash and sulphur have dark, full cores. The beam is the sun's at the height of the layer, hidden by the
  cube and not by the plane of the face, so clouds glow on after sunset.
- Heimat uses 1,600–1,900 m (A) and coverage 0.54, which keeps E4's meaning as the clear share. Cinder has a low grey ceiling
  with 1–3 km openings, Zephyr a sea of clouds below the 1.5 km island belt. Kiesel and Relikt
  have zero coverage. The remaining bodies use their own rows (repo `docs/PLANETEN.md` §5).
  Until the separate climate change lands, Cinder's local layer uses the body level directly.
  Keep its E4 air density zero and do not divide by ρ0 on airless bodies.
- The view ray crosses the mid-shell (≤ 4 secant steps on the level, A) and takes two density samples through the
  slab; inside the slab its density enters the froxels, so the camera flies through it. Lit through the slab by the
  sun with the two-stream light above; T for the sky layer stays `1 − cloud alpha` on background pixels.
  Keep the weather samples at ¼ and ¾ of the clipped chord. Weight each half by
  the mean of the same vertical smoothstep profile as in the froxels. Each taper
  spans 15 % of the layer height. Integrate in either direction and use the local
  value for a tangent. A full normal crossing has mean 0.85. Only the geometry
  needs finer sampling on a curved crossing.
  For the air in front of the layer, integrate the direct solar shadow
  weight between eye and cloud. Split the sight line at the changes
  of the limiting slab planes and integrate the soft edge on each
  interval. This keeps both weather samples and the indirect sky term.
- **Cloud shadows:** one coverage sample where the sun's ray crosses the mid-shell scales the direct light and the
  froxels' sun term. Full cover keeps 75 % of the sun from the ground, a black layer 92 % (A). The meter
  expects the same from the broad weather over the eye's own place (`Weather::local_cover`), under open and closed layers
  alike, as far as the row's `adapt` lets the eye follow.
- **Rate:** one evaluation per half-resolution texel, interpolated with a cubic on the sky. Towards the horizon (sine
  of the elevation below 0.35, A) a texel holds both its render rows, because the layer's bands narrow to two or three
  pixels there. An odd last row stands alone, at any render scale. A pixel at the edge of a cloud shadow, or without a
  texel at its own depth, looks the shadow up for itself. The mirror reads a 192 × 108 table over the directions of the
  sky view, blurred by the sea's ripples.
- **The layer from above and from space** (A, 20 December 2026, live frames only). Over the first 300 m above its top the
  aerial pass hands over from the sight line through the layer to one sample where it meets the middle of the shell
  (`e5_cloud_below`), at half resolution like the layer from below, in front of the ground and of the sky behind its edge. It is
  the weather described above, so no cloud moves, appears or vanishes. A second sample gives it relief: thick cloud is bright,
  a rise towards the sun shades the place behind it. The weather itself thins out before every edge of the cube, 0.6 to 4 km inside on
  Heimat as its noise runs (A): a cloud that reached the edge would end there in a straight line. A closed layer only
  breaks up there, or it would wear a frame from space (proposal, 20 December 2026). The row's cover is the mean inside that
  margin. N's cloud shadows stay on the ground.
  Between 1.5 and 3 half edges of height `universe/orbit.wgsl` takes over at the sharpness of the screen. It draws the same weather on every body
  with a layer, in every light slot, Cinder's ash included, on a cube at the height of the layer's middle. It ends at the
  silhouette and fades out between 60 and 20 px.
- **Decision: E4's fade with the camera's altitude stays** (`1 − smoothstep(2 km, 4 km, a)`). Reason: clouds from
  orbit are E7's (E7-2), and E4's probes from orbit (U13–U15; U14 from 60 km) measure without clouds. No wind (E7).

## 7. Exposure, TAA and post

### 7.1 Exposure
- **Kept (I4):** `P = daylight.exposure · A(E_eff)` with E4's meter, perception terms and adaptation
  (`UNIVERSUM.md` §2.3, §6.5). E_eff's sky term now comes from E_sky (§6.5); its night floor keeps its value.
- **What the live meter sees (A, 19 December 2026).** E_sky includes the look's share of §6.6. Under clouds
  the sun counts with their shade (proposal, 20 December 2026): 1 − 0.75 · c for a white layer and up to 1 − 0.92 · c for a
  dark one, c the local cover of §6.7's weather over the eye's own place, raised to the row's `adapt`. Until then only closed
  layers (coverage from 0.9) counted, with their mean cover. In space the sunlit rim of N's air, 0.005 of the sun's
  irradiance, caps P like a resolved face, or a body in front of the sun stands in a white frame.
  Proposal of 20 December 2026: near an edge the meter takes sun and sky of the faces by the same shares, and the factors of
  dusk by their geometric mean. On the dark side the exposure leaves the edge's value evenly in stops and later than the soft
  light, over three widths (9.2 km on Heimat); on the sunlit side it returns to the day's within 0.6. The sky beyond the edge
  and the soft light on the ground keep the level they show at the edge, and night ground keeps at least 0.13 before
  albedo, pre-exposed. The stars wait for the sky over the next face as well. From space the field meter's cap on N counts
  with the share of its outline that is sunlit, fully from 0.4, so a narrow bright strip does not darken the night side.
- **Enclosure meter (live only).** When the eye's sky visibility V_eye (the clipmap at the eye, mean of 8 cells) is
  below 0.3, the `exposure` pass's 64-bin log-luminance histogram of the resolved HDR (quarter resolution,
  centre-weighted) gives m = clamp(0.18/L̄, 1, 2^10), L̄ the mean of its middle 80 %; P_live = P·m^w with
  w = 1 − smoothstep(0.2, 0.3, V_eye) (all A). Use the maximum multiplier for a black frame.
  Compute the histogram from HDR scaled by the source frame's P/P_live, so the two-frame delay
  cannot feed the enclosure gain back into the measurement. Iterate until settled for shots.
  E4's meter sums sun, moon and sky at the eye and cannot see a cave around it. The
  histogram can, and the V gate leaves every open view, all E4 routes and probes included, at E4's P.
- **Physical emission.** Emissive radiance is `albedo · emissive · K_e` with K_e = 4.0 lighting units (A),
  pre-exposed like all radiance: lava glows at night and is modest at noon. This replaces E4's emission that was not
  pre-exposed (`UNIVERSUM.md` §6.5, R20).

### 7.2 TAA
- **O2 (`STREAMING.md` K6).** The resolve reads the fade code of the 3 × 3 neighbourhood (albedo alpha;
  `fade_code_fading`, `R/shader/wgsl/voxel/common.wgsl:206`). Where a ramp member is present the current frame
  weighs at least 1/3 (A), the anti-flicker term is skipped and the clip box is the neighbourhood's min and max.
  Reason: at rest the history blends 1/32 per frame (`R/voxel/taa.rs`) and lags the 250 ms dither dissolve by most of
  its change; when the ramp ends the box collapses onto the end state and clips the whole lag in one frame. With 1/3
  the lag left at the end is about two of the 16 levels, (1/15)·(3 − 1) ≈ 0.13 of the change (D). The builder may
  tune the weight within [1/4, 1/2] against G4; G4 does not move.
- **Upscaling.** Render scale r per axis 50–200 % in the settings, 70–100 % under the governor: the resolve runs at
  output size, reconstructs the current sample from the jittered render-size neighbourhood (A) and keeps the 16 Halton
  phases, which match the 16-frame rotation of the fade dither (`STREAMING.md` §6.3). The composite sharpens
  scene colour before adding `sky_layer`, by 0.2 at r = 1 up to 0.5 at r = 0.7. Keep stars, points,
  the sun and their glare out of the sharpening kernel (U8, U16). The governor lowers r in 5 % steps while the frame's GPU P95 exceeds 15.5 ms and raises
  it below 13 ms (A).
- **Hull edges (R8).** The clip box ignores neighbours of another light slot (material B), so the history is not
  sharpened across a far body's hull edge; WP-L6 makes T and the body's light complementary at partial coverage in
  `far_terrain`.
- Unchanged: the history format, the 60,000 clamp, the P_n/P_{n−1} rescale, the cut rule and its declared cuts.

### 7.3 Bloom, tonemapping, scotopic tint
- **Bloom:** energy-conserving, 4 % of the scene HDR (A), a six-level chain at half resolution in `Rg11b10Ufloat`
  (the format §7 reserves for it), added before AgX. The sky layer keeps its own glare (`UNIVERSUM.md` §2.3) and is
  not bloomed (U8, U16).
- **AgX** stays (`R/shader/wgsl/common/agx.wgsl`, its look and the output dither of `composite.wgsl`).
- **Scotopic tint (live only).** As P rises from 1e3 to 1e5 (A), the scene HDR, not the sky layer, moves up to 60 %
  towards its own luminance tinted (0.92, 0.97, 1.10) (A): the eye's loss of colour at night (E5-6).
  For visible slot-zero geometry, apply a saturating rod response before AgX (A).
  With pre-exposed luminance y, grey g=0.18 and tint weight w, its added value
  in the same tint is (g/8) · smoothstep(0,0.12,w) · y/(y+g/512) ·
  (1−smoothstep(0,g/4,y)). True black stays black and the response is monotone.
  Leave the raw HDR readback, physical probes, exposure meter and sky unchanged.
  At grazing light on an airless surface the field meter can see a bright
  planet beside dark gravel. For the live eye only, allow the same rod
  response to adapt locally before bloom (A). Use the surface fraction of
  the meter times 1−smoothstep(0°,15°,solar elevation) for its weight q.
  Set q=0 in a fixed exposure, air, map, orbit, eyepiece or probe. Pack q
  as unorm16 in the high half of the existing soft effects word.
  Let s be the smaller of unfiltered and filtered luminance, and a the
  larger of both and the weighted mean of the same filter taps clamped
  to [0,g/4], including the centre. The local response is
  q · (g/8) · s/(s+g/512) · (1−smoothstep(0,g/4,a)).
  Use the larger of the two rod responses once. Bloom alone cannot trigger
  local adaptation. Occluded neighbours, other bodies and bright ground
  do not provide a substitute signal for a black centre.

### 7.4 Distance soft transition (repo `docs/SPIELPLAN.md`, the owner's idea of 2026-12-05)
- **Band blur (required):** pixels whose fade code shows a ramp get a 3 × 3 depth-aware blur among pixels of the same
  band (A); everything else stays sharp.
- **Haze blur (menu "Dunst-Unschärfe", on by default):** slot-0 terrain only (light slot 0 in material B), radius
  1.5 px · (1 − Y(T))^1.5 with T the aerial transmittance of §6.3 (A); never other bodies, sun, stars, sky, telescope
  or map. One compute pass `soft` after TAA, ≤ 0.2 ms, into the post target; the history keeps the plain resolve.

## 8. Tiers, ray tracing, settings, menu

### 8.1 Quality tiers
The tier a player picks is data (`content/base/render/tiers.toml`, A) and separate from the hardware class
`QualityTier` (`R/gpu/caps.rs:126`), which only suggests one: Low and Medium as E0 classifies them, High for the
baseline class (the GTX 1080), Ultra where the adapter also reports ray queries (A). Maximum is never suggested.

| Knob | Low | Medium | High (§7) | Ultra | Maximum |
|---|---|---|---|---|---|
| cascades | 1 × 1024², 64 m | 2 × 1536², 192 m | 3 × 2048², 384 m, cascade 2 every 2nd frame | 4 × 2048², 768 m | 5 × 4096², 1,536 m, every frame |
| penumbra | fixed | fixed | blocker estimate | PCSS | PCSS |
| contact shadows | off | 8 steps | 16 steps, 50 m | 24 steps | 32 steps |
| GTAO | off | half, 2 directions | half, 4 directions | full, 4 | full, 8 |
| clipmap | 2 levels | 3 levels | 4 × 128³ | 4 × 128³ | 4 × 192³ |
| froxels | off (sky-view table only) | 80 × 45 × 32 | 160 × 90 × 64 | 160 × 90 × 128 | 320 × 180 × 128 |
| limb march | quarter, 24 steps | half, 32 | half, 48 | full, 48 | full, 96 |
| bloom | off | on | on | on | on |
| render scale | 70 % | 85 % | 100 % | 100 % | 133 % |
| ray tracing | — | — | — | where reported: shadows, diffuse 1 bounce | where reported: + 2 bounces |

E6 adds two rows, plants and small shapes by tier and the size of far cells: 6 px up to High, 5 px on Ultra, 4 px on
Maximum, each with its own streaming caps (`GELAENDE.md` §5.2; E6, 2026-12-20).

Values other than High's are (A). Until E6's package 13 no tier changes LOD, view distance or a streaming cap (§1.2). High is the binding
floor on the GTX 1080; Ultra and Maximum have no line there and are reported.
Report allocated bytes by resource class at all tiers. Ultra's depth array uses 64 MiB and its
RGBA8 clipmap 32 MiB. Maximum uses 320 MiB and 108 MiB respectively, before flags, occupancy
and temporal copies (D). Refuse unsupported allocations with a diagnostic. Report any fallback
under its effective tier and leave the requested tier unmeasured.

### 8.2 Ray-tracing stage
- **When.** Require the default-off Cargo feature `ray-query`, an explicit runtime request and
  adapter support for `wgpu::Features::EXPERIMENTAL_RAY_QUERY` (wgpu-types 30.0.1,
  `features.rs:1060`, native Vulkan only). The GTX 1080 reports no ray queries under
  Vulkan or DX12 (repo `docs/STAND.md`; `docs/gpu/caps.md`) and takes the raster path.
- **Opt-in.** Experimental features need `DeviceDescriptor::experimental_features` set to
  `ExperimentalFeatures::enabled()`, an `unsafe fn` (wgpu-types 30.0.1, `tokens.rs`); the workspace denies `unsafe`
  (`engine/Cargo.toml:61`), and `ARCHITEKTUR.md` §3.3 requires the lead's approval and a `// SAFETY:` comment.
  Scope the exception to one call in `R/gpu/context.rs` behind all three checks. §4.5's whitelist is unchanged,
  and its test `nothing_is_wanted_that_needs_the_experimental_opt_in` (`R/gpu/features.rs`) stays true. §15 (1).
- **What it renders.** Sun and moon shadows from the source's angular size (soft area shadows) and diffuse light (sky
  visibility, occlusion and n bounces, which pick up emissive surfaces) within its range, replacing `shadow_maps`,
  `contact`, `gtao` and the clipmap's sky visibility there. Reflections come with E7, path-traced stills later.
- **Acceleration structures.** One BLAS per resident chunk mesh within range, its quads as `Float32x3` triangles (two
  per quad; the format every ray-query adapter accepts, wgpu-types `allowed_vertex_formats_for_blas`), built when the
  mesh uploads under a per-frame budget (A); one TLAS per frame from instances in camera-relative render space. The
  CPU prepares triangles and instances, so both are tested without an RT adapter.
- **Knobs (data, `[graphics.ray_tracing]`, defaults in brackets, A):** `rays_per_pixel` 0.25–4 (1), `bounces` 0–4
  (1), `denoise` `off`, `temporal` or `spatiotemporal` (`spatiotemporal`), `resolution` 0.25–1.0 (0.5), `range_m`
  32–2,048 (256), `as_update` `every_frame`, `every_n` with `n`, or `on_change` (`on_change`).
- **Tested now:** the CPU inputs; every RT shader validates through `wgpu::naga` for a `ShaderTarget` with
  `Capabilities::RAY_QUERY` (`R/shader/validate.rs`; naga 30 parses `enable wgpu_ray_query;`), and the library's
  baseline check skips these files; G5's selection test. RT image tests are "not measurable" until the owner's RTX
  card (expected during E6), never "passed".

### 8.3 Settings file
`%LOCALAPPDATA%\Cubeplanet\settings.toml` on Windows, `$XDG_CONFIG_HOME/cubeplanet/settings.toml` (else
`~/.config/cubeplanet/`) elsewhere, after the mesh cache's rule (`A/stream_glue.rs::default_cache_dir`);
`CP_SETTINGS` overrides. TOML through the `toml` and `serde` crates cp-app declares. Every key is optional; unknown
keys are kept and logged; a malformed file falls back to the suggested tier with a log line. The menu writes it.
```toml
version = 1
[graphics]
tier = "high"              # low, medium, high, ultra, maximum or custom
render_scale = 1.0         # per axis, 0.5–2.0
dynamic_resolution = true  # the render-scale governor, 0.7–1.0
frame_limit = 0            # frames per second, 0 = none
vsync = true               # AutoVsync or AutoNoVsync
fov_deg = 60.0             # 50–100 (A)
shadows = "high"           # off or a tier name, likewise ambient_occlusion and volumetrics
ambient_occlusion = "high"
volumetrics = "high"
clouds = true
haze_blur = true
[graphics.custom]          # any knob of tiers.toml, over the chosen tier
[graphics.ray_tracing]     # the knobs of §8.2
enabled = false
```

### 8.4 Graphics menu
- In `cpe universe run`: F10 opens and closes it (A; F1, M, T, Tab, F and 1–5 are taken, `A/universe/run.rs`), Esc
  closes it while open. Keyboard: ↑ ↓ choose a row, ← → change its value, Enter steps it. Mouse: a click selects a
  row or steps its value, the wheel steps the selected row. While open, the mouse is free and the camera stands.
- A plain list of labels on a solid dark panel over the left third (A), drawn by the overlay (`R/overlay/mod.rs`) in
  the engine's bitmap font; each row "name · value · cost", the cost the measured P50 of the stage's passes over 120
  frames ("–" without timestamps). No explanatory sentences, gradients, glass, glow, emoji or animation (the owner's
  rule, repo `docs/SPIELPLAN.md`); the effect shows at once in the image beside it.
- The owner specified English throughout the game on 2026-12-17. Use English for the window,
  HUD, controls, map, star information and all menu strings. Keep the menu strings in one table.
  The rows are Quality, Resolution, Dynamic resolution, Frame limit, VSync, Field of view, Shadows,
  Ambient occlusion, Volumetrics, Clouds, Haze blur and Ray tracing ("Unavailable" without ray queries).
  Localise display names without changing content keys, seeds, stored worlds or E4 reference captures.
- A change applies in the next frame where it can, VSync through the surface's present mode (fixed `AutoVsync` today,
  `A/universe/run.rs:100`); ray tracing after a restart, because the device feature is requested at creation.

## 9. The map sky's budget
- **Line.** On map frames `sky_layer` + `sky_bins` ≤ 0.8 ms P99 over all map frames of `zoom`, guarded; the galaxy
  march keeps its 0.6 ms on the frames from 300 pc, eye frames keep `sky_layer`'s 0.25 ms on `night` (U22). Reason:
  0.8 ms is the march's 0.6 plus 0.2 ms for the catalogue; with `far_terrain` (0.30), `overlay_3d` (0.10) and the
  overlay (0.10) the map uses 1.3 of the reserve's 2.0 ms (D).
- **Today.** Beyond the nearest star the map splats all 75,334 catalogue stars of `zoom` and marches the galaxy on
  every pixel from 30 pc; single unguarded runs read 0.70 and 0.95 ms P99 and up to about 2.2 ms (L37).
- **Method.** On map frames the compute pass `sky_bins` adds each catalogue star's 5 × 5 pixel-integrated splat
  (σ 0.6 px, `UNIVERSUM.md` §2.3) to a fixed-point flux buffer with integer atomics, whose sums commute, so still
  frames stay bit-identical; the sky pass reads it once. Glare only for the frame's 256 brightest stars (A); peaks
  below 2^−12 skipped as today; flux conserved within 1e-3 (a test like U8's). Eye and telescope frames keep E4's
  splats (U8, U16).

## 10. Inherited conditions
E4's conditions follow the owner's acceptance of 2026-12-08 (`UNIVERSUM.md` L38 (3)): round 2's open E4 items O4, O6,
O7 and the rest of O8, and every finding scoped to E5 (E5-1 to E5-9 of round 2, R8 of round 1; round 1's R2–R7 live
on in E5-2 to E5-8). The O-, E5- and R-numbers are those of the syntheses of E4's beauty rounds 1 and 2.

| # | Condition | Source | Solved in | Check |
|---|---|---|---|---|
| C1 | tree shadows vanish near the camera or end at a straight edge; streaks in the shade | the owner, 2026-12-06 | §4 | G3; G1 `noon` |
| C2 | O2: brightness step at a fade ramp's end (72.5 % of 400 families within 0.25) | `STREAMING.md` K6 | §7.2 | G4 |
| C3 | E3's beauty backlog: the light and atmosphere actions of its rounds 1–6 | `STREAMING.md` K4 | §6, §7 | goals of G7's first round |
| C4 | the map sky's own budget | `UNIVERSUM.md` L37 (4) | §9 | G2 |
| C5 | scattering tables, limb glow, shadow maps, auto exposure | `UNIVERSUM.md` §1.2 | §4, §6, §7.1 | G1 |
| C6 | the interim exposure model; emission not pre-exposed | `UNIVERSUM.md` §6.5, R20 | §7.1 | G1 `cave`; G6 |
| C7 | O4, black ground under full Heimat | round 2 | test shot 16 at its original pose and report the source elevation there separately from `kiesel-ground` | G7 on the new view, ground median ≥ 20 codes, readable relief and ≤ 2 % of Heimat clipped. G6 retains U9 and U13–U15 |
| C8 | O6: the map: the player's orbit in 21 in its own colour or dash, labelled lines and diamond in 20, "you are here" at system scale, sun labels clear of the glare, Kiesel's point not hiding Heimat's | round 2 | WP-L6 | G7 on 20, 21; U19 (G6) |
| C9 | O7: the sun cube's granulation faded by projected cell size, granules ±3–5 %, deeper amber, edge ≤ 0.8 of the centre, faculae | round 2 | WP-L6 | G7 on 33; U8 (G6) |
| C10 | rest of O8: sunlit faces that collapse to 1 px at a terminator weighted by coverage and kept under the clip (14, 19); Thalassa's coast in the 1° eyepiece at ≤ 2 px per cell (11) | round 2 | WP-L6 | a 1/30 s pair at 14 or 19 (G7); U20, U22 (G6) |
| C11 | E5-1, corona in totality | rounds 1–2, §15 (5) | §6.6 | G7 on 5, Kiesel's disc ≥ 30 % darker in linear luminance than the adjacent sky. Record the ring within 40 px on four sides against the 15-code goal and its falloff over ≥ 25 px. U14 binds (G6) |
| C12 | E5-2, physical dusk | rounds 1–2 (R2) | §6.6, §11 | G1 `dusk`, G7 on `planets-dusk` with blue Thalassa and orange Ignis |
| C13 | E5-3: night sides; Heimatshine on Kiesel's ground | rounds 1–2 (R6) | §6.5, §11 | G1 `orbit`; `kiesel-ground`, `kiesel-high`, `thalassa-terminator` (G7) |
| C14 | E5-4: halos from scattering and path length, round at the corners | rounds 1–2 (R7) | §6.4 | G1 `orbit`; portraits 34, 37–41 (G7) |
| C15 | E5-5: a sky per body | round 2; repo `docs/SPIELPLAN.md` | §6.1, C-E5 | ground views 42–47: Relikt's zenith ≤ 15 % of Heimat's with stars, Ignis mustard, Thalassa pearl, Zephyr lavender (G7) |
| C16 | E5-6, night ambient on every face, soft moon shadows, scotopic desaturation | rounds 1–2 (R5) | §4.1, §6.5, §7.3 | G1 `night`, including the shadow and riser code floors |
| C17 | E5-7: telescope shots | rounds 1–2 (R3) | §11.2 | G7 |
| C18 | E5-8: framings of 18, 20, 22 and 23 | rounds 1–2 (R4) | §11.2; named stars in WP-L6 | G7 |
| C19 | E5-9: protuberance arcs at the sun cube's edges | round 2 | WP-L6 | G7 on 33; U8 (G6) |
| C20 | R8: Kiesel's rim pixels overshoot sky and interior by 2–4 codes | round 1 | §7.2, WP-L6 | rim within 1 code of the larger of sky and interior in 4 and 5 (A) (G7) |
| C21 | far cube and point with planetshine, haze and emission | `UNIVERSUM.md` L32 (3) | E6 (§1.2) | — |
| C22 | the lift test's proposed E5 gates (rope and deck shadows, the sunlit underside at night) and its copied light terms (LR8) | `UNIVERSUM.md` §8.6.6 | the opt-in lift scene (L35) renders with E5 and calls §6's functions; its checks are reported, not gated | — |
| C23 | picture-in-picture (CR-F9) | `UNIVERSUM.md` §1.2 | later (§1.2) | — |
| C24 | pixel-integrated tonemapping of point sources | `UNIVERSUM.md` L33 | deferred (§1.2) | G6 |
| C25 | the distance soft transition | repo `docs/SPIELPLAN.md` | §7.4 | G1 mask checks in §11.1 and G2 timing |
| C26 | local cloud layers at fixed world heights | repo `docs/PLANETEN.md` §5 | §6.7 | G1 layer checks in §11.1 and G7 |
| C27 | U16, Zephyr at the night start only | L39 (4) | retain the crowded flag and report the neighbour and its flux ratio | G6 repeats the same case and checks the four pan values against 2 %. All other U16 clauses bind |
| C28 | U17, possible residual Kiesel cracks | L29, L38 (2) | only counts explicitly accepted with conditions carry to E6 | G6 retains the level-0 oracle. List each residual case and reject new cracks, greater counts or any other failure |
| C29 | RT image verification | §8.2, §15 (1) | first available capable RTX adapter, track through E6 if still pending | G5 reports RT images separately until measured |

### 10.1 Provisional implementation notes, 2026-12-17

Follow-up tests, 2026-12-18

- L29 includes the first coarse fluid cell straddling sea level. The L4
  and L5 surfaces at 21,856 m must both descend 11 m to 21,845 m. E5
  sets the unused ground.w component of GpuFrame to one. In this mode
  the old half-cell limit extends to strictly less than a whole cell at
  level 4 and above. Keep the existing edge exclusion, never raise a
  surface, and never move the bottom through a full cell. E5 applies the
  render frame's water radius only to a grid in the same frame (object
  bit 4 clear). A foreign grid has no matching sea radius. The E4 and
  legacy paths retain zero. Mirror the displacement only in the
  displayed-level diagnostic. The level-zero oracle stays unchanged.
- After the two G3 motion paths, record a separate 64-frame control at
  the same fixed pose. Include the normal jitter, sample rotations and
  cascade update schedule. The control cannot replace either motion test.
- Select and blend cascades by the distance from the eye, for the direct
  light, the local floor return and the froxels. By the depth along the
  camera axis, turning the head alone moved a ground point between two
  shadow resolutions. Each cascade therefore also covers the slice down
  to near / sqrt(1 + dx² + dy²), with dx and dy the frustum's half-widths
  at unit depth. High at 60° keeps its texel sizes.
- The shadow probe reports the scatter in squares of 25, 6.25 and 1.5625 cm
  around the same cell centres. It separates different sample points
  within a cell from changes at one point and takes part in no verdict.
- Centre the 4-, 8- and 16-tap shadow patterns with isotropic second
  moments. For each of the eight PCF taps compare the adjacent caster
  depths on the receiver plane before bilinear interpolation. Outside
  the cascade the light is unobstructed. A radius of at most one texel
  permits reusing a 4 × 4 block, otherwise read the four corners per tap.
  At High this costs four blocker reads plus 16 or 32 depth reads and
  the leaf classification of blockers. Verify the extra work separately.
- With a malformed or unreadable player profile, mark settings temporary
  in the English overlay and title. Keep restart-only controls read-only,
  never overwrite the profile and close the session without saving it.
- Slot 0 uses its sky irradiance directly. Applying E2's ambient factor
  again scaled the same moonlit sky down to 33 % a second time.
  Nearby vertical faces sample the G-buffer one metre in front of the
  face at the lower L0 plane. On all six faces the grid origin has
  integer body coordinates. The original 0.8 m vertical offset sampled
  too far in front of the wall when seen from low angles and missed
  the floor altogether near the top. The return represents the lower hemisphere,
  weighted by its projected solid angle. Use the actual diffuse
  reflectance, normal and cascade visibility of a visible local floor
  within 4 m. Approximate the incident sky and horizon at the wall.
  The estimate fades near the screen edge and at 48–64 m. A missing,
  hidden, distant or off-screen floor contributes zero. Ray-traced
  diffuse lighting already accounts for this path.
- The home cloud pattern uses E4's 153600 m coordinate period. Evaluate
  the phase in body space before orienting the face and blend across
  the wrap over the finest octave. This keeps the layer stationary
  as the camera moves. Check the original noon and dusk images with
  their actual clouds and the unchanged masks.
- The daytime meter's rise at dusk is paired with the visual sky gain
  from `scene/sky.rs`. Interpolate its denominator with the same surface
  weight as the daylight exposure. Store the loss as f32 bits in
  `reserved_header[0].x` during E5 eye perception with air. A zero
  word is neutral. Attenuate only visible solar scattering in the air
  march and the solar illumination of clouds. Keep reflected light,
  night glow, transmittance, the terrain irradiance, meter and physical
  measurements independent of this display adjustment.
- At the U15 transition the environment body already uses L17's
  footprint filter. The detailed surface uses full S/T. For unresolved
  terrain on N, crossfade complete paths (surface through S/T to
  surface with own haze) over 8–20 radii in altitude. This retains
  a visible atmosphere above the night side at orbital distances and
  avoids traversing one column twice. Pack
  the same local palette on both sides of the slot change. Normalize
  the spectral ratios to the Rec. 709 luminance of the E4 reference
  tint (0.45, 0.62, 0.90), reducing the common scale when needed to
  fit the gamut. Matching only the strongest channel gave neutral
  atmospheres an unintended flux increase. Outside the
  terrain, retain the true shell at 300 km above Home and retire S
  and 1−T together over 20–25 radii in altitude, before the environment
  can change at 25 or 27.5 radii. Check the whole near-to-far chain.
- The shadow filter uses the apparent angular radius of the actual
  star seen from the observer, with the eclipse corner bound kept
  separate. The fixed radius of E2 is retained on the legacy path.
- In E5, grass responds to the direction of the illuminating body.
  Evaluate the blade lobe against the reflected source at night with
  the receiver's local horizon, self-shadow and caster visibility.
  For one secondary diffuse return from a visible floor, evaluate
  four depth comparisons on the donor's plane, then interpolate
  visibility. Direct light reflected by this floor is not attenuated
  by its own obstruction of the receiver's sky. Its diffuse sky term
  retains local visibility and GTAO.
- A rough backlit leaf redistributes part of the forward transmission
  into a diffuse lobe. The diffuse coefficient 2/(4+2) is the projected
  mean of the existing fourth-power lobe at normal incidence. The
  shadow pass still supplies the caster transmission exactly once.
- On the upward hemisphere add the first diffuse reflection of incident
  sky from the clipmap's occluded directions. Estimate their reflectance
  ρ by local albedo, as in GTAO. V·(1−V)·ρ·max(0,n·up) is zero with no
  sky access and in full sky. Together with V the weight stays ≤ 1.
  The downward hemisphere samples the nearest visible floor from up
  to four integral planes. Use its projected solid angle within 4 m,
  require a clear midpoint and compare the donor's shadow only once.
- C1 removes screen-space crown estimates from E5. The final cascade blends
  into the ground map's canopy factor over its last tenth. The same weight
  applies to direct and diffuse light. A diffuse cone that crosses leaves
  retains §4.1's daylight transmission once. An opaque cell farther along
  the cone still blocks it. This extra mask costs 1 MiB at High.
- C13 distributes the live night-face floor across the surface. For local
  reflectance luminance y and that face's mean m in [0,1], multiply its
  target by (1+y)/(1+m). The mean target is unchanged when integrated
  over the materials of the face, and each target stays below the U9 limit
  of 5 % for the §6.5 floor of 2 %. Planetshine or emission already above
  the local target stays intact. A point, a map or a photometer frame gets
  no extra light. Compare the measured faces after atmospheric transport
  separately from this surface calculation.
- C14 reconstructs the air column at the render-pixel centres actually
  sampled by the reduced-resolution pass, including odd image sizes.
  At 2:1, the samples lie at 1.5, 3.5, … render pixels on each axis.
  At silhouettes the filter keeps only neighbours on the same side.
- C8 and C18 use local chart names in the E5 viewer. Near the system, a moon marker fades
  into the parent marker when their footprints coincide. Both astronomical positions and
  catalogue identifiers are retained. The labels include distance from the home system in pc.
  Camera 28 exposed simultaneous old and new copies of two names during zoom.
  E5 retains the 0.25 s transition of UNIVERSUM §7.2 but moves a single label
  and its leader between placements. If the swept rectangle is obstructed,
  the old placement fades out before the replacement fades in. The E4
  comparison path still uses its original two-label blend.
- C10 adds a precision request for the targeted body in the standard 1° eyepiece only.
  Within the circular aperture, a body fitting the eyepiece asks for cells of at most 2 px
  before budget pressure, using the existing refinement and scheduling code. For a body
  filling more than the aperture let r be the projected reference edge divided by the
  aperture diameter. Multiply the extra demand by t²(3−2t) for t = clamp(2−r,0,1).
  This retains the full request for Thalassa in camera 11 and ordinary close-up sampling
  when the viewer sees half an edge or less. The unconditional request gave 3,030
  primary chunks for U24 pose 8 against the unchanged limit of 1,120. Use the same
  intersection and weighting in live streaming and forecasting. Field of view, global
  limits, streaming bias, the eye and all other views retain their previous definitions.
  This is a proposed extension to STREAMING §7.2. Check effective resolution in
  camera 11, then U20 and the timing gates.
  Camera 14 has a second E5 capture two simulation ticks later, with the intervening frame.
- U20, the return from the telescope. On the ground E5's GPU time holds the eye at bias 1.5, so
  its cut contains nodes kept only by the merge hysteresis. The telescope's demand raises the
  pressure levers, the undisplayed Primary loses its skyline and silhouette gains, and those nodes
  merge; at the same bias a leaf splits only above e = 1, so they do not come back (82.72 % kept).
  With `--e5` the streamer therefore remembers, when a telescope opens, which nodes the Primary
  had split, their skyline flags and the lever step. While it is open nothing changes. When it
  closes, the levers return to that step and for 20 s the remembered nodes split at the merge
  threshold 1 / 1.15. Caps, admission and the levers' rules stay. The map does not use this. The E5
  governor also keeps the eye's own bias while a telescope is displayed: a cheap eyepiece must not
  hand the eye bias 1.0.
  This is a proposed extension to STREAMING §7.2 and §7.5.
- The black steps of the first beauty round (`shadow-near`, `shadow-over`, camera 42) were no shadow or bias fault: the
  walls and feet of the steps had almost no light of their own. Two causes, both in the ambient term:
  (a) A wall has half of the sky behind itself. Its weight (0.59 of level ground) already leaves that out, but V found
  the wall again and the GTAO found the floor below it, and their product counted a step twice. The sky light now takes
  min(V, GTAO), related to the half of the sky that a wall can see (`e5_sky_access`). Block light keeps the GTAO alone.
  (b) §6.7's cloud shadow takes up to 0.75 of the beam and gave nothing back, although the sky shows white clouds.
  Open ground in the shade had 8.8 % of the sunlit ground's light at `noon`, and none under the ash of airless Cinder.
  Half of what the layer takes now reaches the ground below it as diffuse light in the layer's colour, scaled by its
  coverage (`e5_cloud_fill`, A). It fades with the layer (2–4 km) and follows the sun alone, so nothing changes at
  night, from orbit, or over bodies without a layer. The meter does not see it. `noon` measures 0.31 instead of 0.16
  for tree shade, `night` stays within its limits (risers 0.20). Ray-traced diffuse light does not have it yet.
- Proposal, 2026-12-20 (the owner's flight round Heimat: no stars in space, lit blocks on the night side, hard dark
  lines along the mountains). All of it belongs to live frames of the eye. The map, the telescope's stars, E4 and frames
  with a fixed exposure keep their light, so U9 and U13–U16 measure what they did.
  - **Stars (§7.1).** One sunlit face holds P near 1, the dark-adapted eye is at 1e6. The stars, the panorama and bodies
    below 4 px take their own adaptation, 1e6 in the dark and 4e5 beside a sunlit body or the sun. It fades
    geometrically while the sky's own light shows between 0.01 and 0.08: none at Heimat's noon, full over Relikt by day.
    The panorama's luminance approaches 0.05 at most, or the galactic centre stands in the sky like a second sun.
  - **Relief from space (§6.4).** A far level's cell covers several pixels. Its upright sides lean three quarters towards
    up. What they receive beyond level ground comes in over the sun's first six degrees, because the smooth cube's
    shadow knows no crests. Level ground keeps its light, and with it a thin crescent.
    On slot 0 both fade in between 4 and 16 km.
  - **Night faces (§6.5).** The 2 % stay. Their response to the ground's albedo falls to 0.3 and the tint turns blue.
- Proposal, 2026-12-20 (second round: exposure). Live E5 frames only.
  - **Hand-over of the environment (§6.4, §7.1).** Kiesel takes and gives up the eye's environment while Heimat fills a
    third of the frame. Before either hand-over the environment body is already shaded as the far body it becomes
    (`handover`, from 0.45 to 0.78 of the neighbour's altitude, never near the ground). The meter's rules for a narrow
    sunlit strip and for the rim of the air follow every body with a look of its own instead of the environment.
  - **Eyepiece (§7.1).** The field meter of the telescope counts a body by the light that comes through the clouds in front
    of it: one sample of the detailed weather on the displayed axis, with the opacity of the cloud's core and the fade over
    distance (the broad weather alone expected 91 % where 7 % came through). By day the ground's light still holds the
    exposure. A replay at a frozen exposure keeps the broad weather.
  - **Night faces (§6.5).** The floor follows an eclipse. It stayed at 2 % of the full light, so Kiesel kept a white side in
    Heimat's umbra.
- The default and optional RT builds have separate CPU checks. Without hardware query
  support the image part of C29 stays open. Use the actual exposure, camera and adapter
  receipts from the capture series for evaluation.

## 11. Showcase, golden images, routes

### 11.1 Golden images
`cpe universe shot --e5 <name> --tier <tier> --out f.png` at High, Ultra and Maximum. The checks read the PNG and the
debug views of the same camera; E5 appends Shadow (17), Ambient (18), BlockLight (19), Cascade (20) and Aerial (21)
to `R/debug_view.rs`.

| Name | View | Checks (every tier) |
|---|---|---|
| `noon` | Heimat near S at the first tick with the sun ≥ 60° (searched), eye 1.7 m at a forest edge, hills to the horizon, the cloud layer overhead (A) | flat ground in tree shade at 15–45 % of sunlit flat ground's linear luminance; zenith linear B/R ≥ 2.0; horizon luminance ≥ 1.2 × the zenith's (A) |
| `dusk` | S with the sun at −10° to −12° and Kiesel's evening crescent (replaces shot 4; E5-2) | crescent ≥ 3 px wide and ≥ 40 codes; its dark part ≥ 5 codes over the sky |
| `night` | S, full Kiesel high, sun −20° (shot 2's time), trees and risers in view (E5-6) | shadows and risers at 15–25 % of moonlit ground's linear radiance and bluer than it. Require ≥ 3 codes across the shadow and riser masks, aim for ≥ 5, no black stair edges. Under 0.1 % of ground pixels at ≤ 1 code |
| `cave` | the test cave below, eye 10 m inside, the lava pool and the lit mouth in view | V ≤ 0.05 at the eye; walls within 4 m of the pool ≥ 20 codes; ≤ 30 % of the mouth's pixels clipped (A) |
| `orbit` | Heimat from 300 km, three faces, terminator over an edge (shot 17's camera) | night faces ≥ 6 codes over space; limb radiance over a corner within ±25 % of that over a face centre (A); ≤ 2 % of Heimat's pixels clipped |

**G1 companion checks at each tier.** Save the fixture inputs, masks, sample counts and results
alongside the five shots. Missing samples leave a check unmeasured.

- C25 uses a high-contrast fixture with known depth, slot, band and fade codes. Run each blur
  alone and compare the input and output of `soft` before tonemapping. Require zero changes
  outside the ramp for band blur and outside slot-0 terrain for haze blur. Neither may mix
  samples across a protected boundary. Haze must leave map and telescope views unchanged.
  Require at least one changed eligible pixel per effect to catch a disabled shader.
- C26 uses the `noon` tick and a marked patch of Heimat's layer. From 100 and 800 m above the
  same face, aim at the same body-fixed mid-layer point. Reconstruct the hit and require height
  1,750 ± 1 m and ≤ 1 m separation (A). Cross both interfaces vertically and check finite
  transmittance in [0,1] with attenuation inside. Compare the direct term on sunlit, unoccluded
  terrain under a covered patch with clouds on and off at fixed exposure. Require lower mean
  direct light under the patch and identical values over a zero-coverage fixture. Repeat the
  world-anchor check for each enabled body using its own mid-height.

**Test cave** (shots only, `A/universe/fixtures.rs`): from the first hillside within 300 m of S with a slope ≥ 30°, a
tunnel 20 × 4 × 3 m falling 5° into a 6 m chamber with a 2 × 2 m lava pool (A), applied as voxel edits through the
streamer's edit groups (`STREAMING.md` §6.5) before the shot settles; touched root chunks are rebuilt for D19 (L37 (1)).

### 11.2 The rest of the E5 showcase
| E5 shot | E4 shot | View | Goal (G7) |
|---|---|---|---|
| `shadow-near`, `shadow-over` | — | under a tree whose crown leaves the frame, as repo `docs/img/e5-schatten-nah.webp`; the same ground from 40 m above (A), as `e5-schatten-ueberblick.webp`; a 1/30 s pair at `shadow-near` | G3 |
| `planets-dusk` | 8 | sun −8° to −12°, Thalassa and Ignis in view | two unclipped points, Thalassa bluish and Ignis orange |
| `kiesel-ground` | 16 | Kiesel's night under full Heimat, with horizon and ≥ 30 % ground | C7; ground ≥ 20 codes, blue-green |
| `kiesel-high` | 14 | with horizon and ≥ 30 % ground | C13 |
| `thalassa-terminator` | 19 | 100 km over Thalassa at its terminator | C13 |
| `tele-relief` | 9, 10 | the sun 3–10° over the observed face | relief readable (E5-7) |
| `tele-track` pair | 26, 27 | a lit, textured target, ≥ 50 % of the field lit | ≤ 5 px change by > 32 codes beyond the tracking |
| `tele-points` | 12 | 1° within 15° of the galactic plane (A) | ≥ 100 stars of ≥ 20 codes |
| `interplanetary` | 18 | rolled so that the band runs diagonally with its core in view | E5-8 |
| `map-orbit` | 20 | the whole orbit between Heimat and Kiesel | E5-8, O6 |
| `map-neighbours` | 22 | 5–10 named neighbour stars with distances | E5-8 |
| `map-galaxy` | 23 | tilted 25–60°, ≥ 60 % of the width | E5-8 |

Judged again with their E4 cameras: 5, 7, 11, 13, 14, 19, 21, 32–48. E4's fixed set 0–31 (`FIXED_SHOTS`) stays
unchanged; Kiesel keeps its face lock (S-1 of round 2), which U6, U13 and U14 pin.

### 11.3 Routes
| Route | Content | Length |
|---|---|---|
| `forest` | §7's benchmark scene (1): Heimat at the first tick after t = 0 with the sun ≥ 60° at S; low flight 30 m over the forest near S at 60 m/s for 30 s, then 10 s under a tree turning by 90° (A) | ≈ 40 s |
| `orbit` | §7's scene (3): 300 km over Heimat at the terminator with the limb in view, 20 s of slow yaw, then 20 s of descent to 10 km (A) | ≈ 40 s |

Deterministic functions of route time like E4's (`UNIVERSUM.md` §8.3). §7's scene (2), the coast, waits for E7.

## 12. Acceptance gates
| # | Gate | Method | Threshold |
|---|---|---|---|
| G1 | golden images | §11.1's five cameras at High, Ultra and Maximum, each shot twice | every check of §11.1 at every tier; repeat shots within U23's tolerance (≤ 0.05 % of pixels, no channel off by > 2/255); the owner approves the set (G7). The approved High images go to `docs/img/e5/` with a manifest of cameras, settings and image hashes |
| G2 | frame budget | High at 100 %, both governors off, on U22's eight routes plus `forest` and `orbit`. Apply L36 (7)–(11) with the lock, idle recording, guard log, guarded reader and first three valid paced Vulkan runs per route. Report the largest value | On each route at High, Shadows ≤ 2.0, Lighting ≤ 1.6, Atmosphere ≤ 1.5, Post ≤ 1.45 ms, `shadow_cull` ≤ 0.20 ms, map sky ≤ 0.8 ms on `zoom`. Frame P99 < 16.6 ms and no frame > 20 ms. Separate E5 CPU P99 ≤ 0.2 ms (§3.2). High memory limits are VRAM < 3 GB, targets ≤ 400 MB and clipmaps ≤ 100 MB. Pipelines < 64. Report G-buffer and E3 visibility against §7. Report Ultra and Maximum times and bytes separately |
| G3 | shadow stability | `cpe universe probe shadows --e5` at the shadow pair and at `night` (moon), reading the Shadow view and depth on ground cells of 0.25 m | Near and overhead views agree on ≥ 98 % of the cells both see (shadowed when visibility < 0.5). For a 40° yaw over 64 frames and a 2 m sideways move over 64 frames at `shadow-near`, per-cell std ≤ 2/255 outside the penumbra cells (A) |
| G4 | TAA brightness jump (E3's O2) | `cpe probe fade --renderer universe --e5` with A9's method under `STREAMING.md` K3, K5 and K6 on the four flying routes in two passes, rendered by `VoxelRenderer::new` with the E5 resolve | the largest per-frame luminance step ≤ 0.25 of the family's total change in ≥ 99 % of ≥ 200 measured families |
| G5 | tiers and ray tracing | cp-render and cp-app tests, `cpe caps`, separate RT image report | Suggest High on GTX 1080. Test all combinations of Cargo feature, adapter support and setting (§8.2). Require zero experimental features on GTX 1080 and “Unavailable” in the menu. Compare BLAS and TLAS inputs with a reference and validate all RT shaders with `Capabilities::RAY_QUERY`. Until RT images are measurable, keep that part open (C29) and report at most “passed without RT images”. Require every tier to render the golden cameras without validation errors (Low and Medium once), keyboard access to every applicable setting, byte-identical settings round trip and changes effective next frame except for the restart in §8.4 |
| G6 | E4 regression | (a) U11 and U26 as defined. (b) Default `e4` preset on E4 cameras 0–48 against the accepted reference of §1.3; it reads the frozen pack `content/frozen/e4`, as `cpe universe run`, `shot`, `bench` and `probe` do without `--e5` (E6, 2026-12-20). (c) High with the original U1–U24 methods, U22 timings from G2 and the paired E4 lighting delta from separate guarded `e4` replays | (a) Original limits. (b) ≤ 0.05 % differing pixels on Vulkan and DX12 against the corresponding backend. (c) Keep every numeric limit, including the E4 CPU P99 ≤ 0.5 ms (§3.2). Report original U16 and U17 results and any explicitly accepted C27–C28 conditions separately. No automatic changes to verdicts. U23 uses the §6.1 home hash. Record the 2026-12-08 U25 decision separately from the reopened 7/10 goal |
| G7 | beauty | at most three rounds on the E5 showcase (§11) with the three judges of `ARCHITEKTUR.md` §9; each round's goals fixed before it from the checks of §10 and §11; the owner compares High with Maximum | G2–G4 and G6 hold after every fix; then the owner decides; open findings move to the milestone that changes that part of the image |
| G8 | workspace | `check.ps1` | green |

## 13. Work packages
Ownership is disjoint; `R` and `A` as in the conventions, other paths relative to `engine/`. A package edits only its
paths and requests changes elsewhere (`ARCHITEKTUR.md` §10); a reviewer other than the builder checks every package;
GPU steps run under the lock.

**WP-L0 — frame, settings, integration.** Owns `R/voxel/{pipelines.rs, renderer.rs, layout.rs, mod.rs}`,
`R/frame_graph/**`, `R/{lib.rs, debug_view.rs}`, `R/shader/mod.rs`, `R/shader/wgsl/voxel/{lighting.wgsl,
common.wgsl}`, new `R/settings.rs`, `A/universe/{frame.rs, options.rs}`,
`A/{lib.rs, universe.rs, cli.rs}` (module declarations and dispatch), new `A/settings.rs`, new
`A/universe/governor.rs`, new `content/base/render/tiers.toml`.
- Day 0, before the others: every pass of §3.1 declared with frozen inputs, outputs and binding layouts, off by
  default; `RenderSettings` and the per-frame `LightFrame` uniform frozen; one WGSL include per package with frozen
  signatures (stubs returning E4's values) and the signature of `A/universe/exposure.rs`; render-size and output-size
  transients; the five debug views; the options `--tier`, `--settings`, `--e5`, `--renderer` and the new names.
- Then the governors (§4.3, §7.2), the render scale and the `e4` preset; merges the packages (§13.1). Tests: U11 at
  the defaults, G6 (b), settings parsing and round trip.

**WP-L1 — shadows.** Owns new `R/voxel/shadow.rs`, new `R/shader/wgsl/voxel/{shadow.wgsl, shadow_cull.wgsl,
contact.wgsl, shadow_sample.wgsl}`, new `A/universe/measure/shadows.rs`. Delivers §4. Tests: cascade fitting and texel
snapping (CPU), caster selection under the threshold-8 rule (GPU), G3.

**WP-L2 — GTAO and light clipmap.** Owns new `R/voxel/{gtao.rs, clipmap.rs}`, new `R/shader/wgsl/voxel/{gtao.wgsl,
clipmap.wgsl, ambient_sample.wgsl}`. Delivers §5. Tests: open plane V ≥ 0.95, closed box V = 0, a lava cell's light
falling monotonically and stopped by a wall, GTAO on a step against a reference integration (A).

**WP-L3 — atmosphere, night, clouds.** Owns new `R/atmosphere/**` with its WGSL, `R/shader/wgsl/universe/light.wgsl`,
`A/universe/light.rs` (it calls WP-L4's meter), `crates/cp-universe/src/atmosphere.rs` with its tests,
`content/base/systems/home.toml` (C-E5 only), `content/base/render/clouds.toml` and U23's golden of the home hash. Delivers §6 and E_eff's sky term.
Tests: optics against `extinction` for every body; the sky-view table against an f64 CPU march in 100 directions
within 2 % (A); night ambient on a synthetic night face.

**WP-L4 — exposure, TAA, post.** Owns `R/voxel/taa.rs`, `R/shader/wgsl/voxel/{taa.wgsl, composite.wgsl}`, new
`R/post/**`, new `A/universe/exposure.rs`, `A/probe/fade.rs` and the renderer choice in `A/bench/stream.rs`. Delivers
§7. Tests: G4; bloom energy within 1 %; the band blur touches ramp pixels only.

**WP-L5 — ray-tracing stage.** Owns the default-off feature in `crates/{cp-render,cp-app}/Cargo.toml`,
`R/gpu/{context.rs, options.rs, report.rs}` (the opt-in and its report line), new
`R/rt/**`; regenerates `docs/gpu/caps.{md,json}`. Delivers §8.2. Tests: G5's RT parts. Starts once WP-L1 and WP-L2
have frozen their stage outputs.

**WP-L6 — sky, map, far bodies.** Owns `R/{sky, map}/**`, `R/shader/wgsl/sky/**`, `R/voxel/far_body.rs`,
`R/shader/wgsl/universe/far_body.wgsl`, `A/universe/{map.rs, maps.rs, telescope.rs}`. Delivers §9, O6, O7, E5-9, the rest of
O8, R8's `far_terrain` part, the corona's profile for E5-1 and E5-8's named stars. Tests: U8, U19 and U20 unchanged;
`sky_bins` flux.

**WP-L7 — menu.** Owns new `A/universe/menu.rs`, `A/universe/{run.rs, hud.rs}`, `R/overlay/font.rs`. Delivers §8.4
and E5's rows in the F1 HUD. Tests: the menu's state machine without a GPU (every row by keyboard), a headless render
of the panel.

**WP-L8 — measurement and showcase.** Owns `A/universe/{route.rs, showcase.rs, showcase/**}`, `A/universe/measure/**`
except `shadows.rs`, new `A/universe/fixtures.rs`, `docs/bench/e5/**`, `docs/img/e5/**`. Delivers the routes `forest`
and `orbit`, the test cave, the E5 showcase with its golden evaluator, E5's lines in the guarded reader
(`measure/acceptance/evaluate/`) and the report of G1–G8. Tests: route determinism (U23's rule); reader tests as for
`UNIVERSUM.md` L36 (11).

### 13.1 Build order
1. Day 0: WP-L0 alone, closed by G6 (b) and U11. Then WP-L1, WP-L2, WP-L3, WP-L4, WP-L6, WP-L7 and WP-L8 in
   parallel; WP-L5 after WP-L1 and WP-L2.
2. Merges, each keeping G6 (b) and U11: WP-L1 (shadows, which E6 and E8 need first), WP-L3, WP-L2, WP-L4, WP-L7,
   WP-L6, WP-L5, WP-L8.
3. G1–G6 and G8 on the integrated tree, guarded runs at night after E4's; then the beauty rounds (G7).

## 14. Risks
| # | Risk | Mitigation |
|---|---|---|
| R1 | Recorded full lighting pass 4.82 ms on `transfer` and 2.55 ms on `night`, respectively 3.22 and 0.95 ms over the entire 1.6 ms row | Measure the full row and its passes on both routes before integrating WP-L3. Track the paired E4 delta separately. Move the march, obscurance and sky terms to their respective passes |
| R2 | Recorded TAA on `transfer` and `thalassa` takes 0.77 and 0.81 ms, 0.02 and 0.06 above its split. With the planned 0.70 ms of other passes, the estimates reach 1.47 and 1.51 ms | Before integrating WP-L4, measure TAA and the per-frame Post sum on both routes with fade codes at 100 % and report upscaling separately. Test a shared-memory compute resolve if needed |
| R3 | G4's higher weight shows the dither during ramps | the band blur of §7.4 smooths it after TAA; the weight is tuned within [1/4, 1/2] |
| R4 | E5's sky changes E_eff and so U16's night P | the floor keeps its value; G6 runs U16 at High; a failure is fixed in the rendering, never in U16 |
| R5 | casters on the `forest` route exceed `shadow_maps`' 1.7 ms | cascade 2 every second frame; alpha-tested depth only for cutout items; the governor in play |
| R6 | RT images unavailable on the GTX 1080 | CPU and validation tests now. Keep C29 open for the RTX card and disable the feature by default |
| R7 | the GPU lock is busy with E4's remaining measurements | Give E4 priority. Use a separate authorised window for E5. Guarded runs stay at night |

## 15. Owner decisions of 2026-12-08
1. Permit one scoped call to `ExperimentalFeatures::enabled()` under §8.2, behind a default-off Cargo feature.
2. Move distant shadows, higher-tier terrain detail and range, and extra lighting on bodies below
   20 px to E6. Reflections follow in E7, path-traced stills after the RTX upgrade and picture-in-picture later.
3. E5 supplies data-driven flat cloud layers for each body (§6.7). Glacia's ice halos and sun dogs move to E9.
4. Use the test tunnel and lava pool near S for the cave golden image (§11.1).
5. Accept a fainter corona where necessary to preserve U14 (§6.6).

## 16. Amendments on approval
This draft changes no other file. On approval the lead applies: `ARCHITEKTUR.md` §4.5 (`EXPERIMENTAL_RAY_QUERY` only
through §8.2's opt-in under §15 (1)), §7 (far shadows with E6; "Until E5, a space factor …" ends with E5 in
the universe path; the map sky's 0.8 ms in the reserve paragraph) and §9's E5 row ("gates G1–G8 of `LICHT.md` §12");
`UNIVERSUM.md` §6.5 and R20 (to §7.1), L32 (3) (its (A) moves to E6) and §1.2 (to `LICHT.md`); `STREAMING.md` §14 K6
(O2 closes with G4); repo `docs/ideen/E5-licht-atmosphaere.md` and `docs/PLANETEN.md` §5 (to `LICHT.md` and the
owner's answer to §15 (3)).
