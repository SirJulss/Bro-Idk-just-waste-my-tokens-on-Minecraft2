# E6 – Terrain 2.0 (contract)

**Status** — Approved by the owner on 2026-12-20 and binding since then; written by the lead from three independent designs and corrected after two independent
reviews tried to refute it (§14). Later changes are marked with their date.

Read it with `ARCHITEKTUR.md`, `STREAMING.md` (E3), `UNIVERSUM.md` (E4) and `LICHT.md` (E5). §13 lists the text that E6
changes in them; they stay authoritative until the lead applies it.

**Conventions.** Units are m, s, ms, px. *Shall* binds. **(M)** = measured, with the place; **(A)** = assumed, the named
package confirms or corrects it; **(O)** = the owner's decision; **(P)** = the lead's own proposal, shown by none of the
owner's images. `W` = `crates/cp-worldgen/src`. A time is on the reference machine (Ryzen 5 9600X, GTX 1080, 1080p, tier High).
**04-02** names the owner's image `04-Heimat__02-…`; the 24 images are the only template for looks (O, 2026-12-20).

---

**Open until package 2a has decided (re-check of 2026-12-20):** the estimate of §3.2, the edge rules K2w and K3 of §6, and rivers in the
distance (§4.2). The re-check found counterexamples to each; they are listed in those sections. Package 2a replaces the rules with measured
ones, and the lead then updates the text. No body switches before that.

---

## 1. What E6 delivers

### 1.1 The owner's decisions (2026-12-20)
1. Heimat's start landscape may be replaced completely and follows the three Heimat images.
2. Order: own colours for all eight bodies, then landscapes for Heimat, Kiesel, Ignis, then Glacia, Cinder, Thalassa,
   Relikt, Zephyr.
3. Relikt gets its ring, towers and walls. Every other planet holds one silent find. Nothing is explained.
4. Kiesel turns a corner towards Heimat.
5. Only the owner's own images are the template. Own identity, neither Minecraft nor Earth.
6. What the GTX 1080 cannot afford is not dropped: it becomes a higher graphics tier.
7. Grass, flowers, vines and ferns come first among the small shapes and also show near the player on the GTX 1080.
8. No work on clouds before E7, except plain defects.
9. Textures and plants are simple and calm, not photorealistic (said twice on 2026-12-20, for the grass and for the block textures).
10. The style of the game (2026-12-20): **"painted, with beautiful light, but also the brutality of space".** Light, air and scale are real, surfaces are painted. Heimat is
    warm and alive; the farther out, the harder the light, the emptier and larger the land. `STIL.md` makes it precise.

### 1.2 What each body must show
| Body | From the images | Building blocks (§4) |
|---|---|---|
| **Heimat** | staggered snow mountains with wooded feet (04-01, 04-02); plateau with a sheer reddish-grey cliff and **two** waterfalls (04-02); river with angular, stepped banks (04-01, 04-02); delta with sand-rimmed islands and a turquoise shelf (04-03); rock stacks in the wood, yellow-green plain with round ponds (04-03); ore in the rock wall (04-02); tall conifers, thick broadleaf trunks, one pink tree, ferns, foxglove, moss, vines (04-01, 04-02) | macro form, steps, rivers, rounds, ore, trees, plants |
| **Kiesel** | round craters with ring-shaped steps and flat floors, stepped hills on the horizon (05-01, 05-03); glittering ore walls (05-02); rubble and small crystals; Heimat low over the ground | rounds, steps, ore, rubble; the corner (§6) |
| **Ignis** | cones with craters and lava running down in stages (02-01, 02-02, 02-03); acid lake with a stepped island (02-01); lava gorge between column walls (02-02); sulphur on top faces, sulphur crystals, red ferns, white flower heads | cones, basins, rivers of lava, column grid, skins, plants |
| **Glacia** | fields of saw-toothed blades, giants that lean (06-01, 06-03); ice gorge with glowing column walls and an overhanging ice edge (06-02); black geyser cones; frosted shrubs | blades, steps, cones, spans |
| **Cinder** | mesas with column walls, rubble foot and turrets (01-01, 01-03); terraced plain; glowing cracks in ground and walls; dark red growths with ash (01-02) | steps, column grid, rounds, glow skin, plants |
| **Thalassa** | 1 m salt terraces that run on under water, a dead flat horizon, raised salt polygons (03-01 to 03-03) | steps, skins, sea basins |
| **Relikt** | ring higher than the mountains; arch ruins; round portal with violet light, violet seams in the ring, carved blocks; rugged red mountains with pale caps (08-01 to 08-03) | spans, builds, steps |
| **Zephyr** | islands at several heights, pointed below, stepped; dark rock with golden inclusions; bubble plants, coral, hanging roots (07-01 to 07-03) | spans, rock, plants |

Shown by none of the images, so (P) or from `PLANETEN.md`: caves, Heimat's other climate faces, the land right on a cube
edge, Relikt's corner towers and edge walls, Thalassa's plants, and all silent finds.

### 1.3 Not in E6
| Not in E6 | Where | Reason |
|---|---|---|
| moving water, waves, transparent bubbles, light inside the ice | E7 | §9 hands over the data |
| rain, falling ash, snow cover as weather, footprints | E9 | one layer of weather for all bodies |
| far shadows beyond 384 m | after E6 | needs its own pass while the lighting row is over budget; §3.5 supplies the heights |
| planetshine, haze and glow on far cubes and points (`LICHT.md` §1.2 gave them to E6) | E7 | E7 redraws clouds and haze seen from space; doing it twice helps nobody |
| chipped edges as geometry on the GTX 1080 | a texture recipe in E6; geometry from tier Ultra on (§5) | pipelines and lighting are full |
| machines and buildings of the images | phase II | they only give the scale here |

---

## 2. The generator

**Decision T1: one generator, `cubeplanet:cube_land`.** Building blocks are code; every number, rule, palette and list is data.
A ninth body is a new file (I15). `cubeplanet:cube_hills` version 8 stays as it is, with its golden hashes, for the frozen
scenes (§8) and for every body that has not switched yet.

**Decision T2: one height per column, plus few extra spans.** The ground of a column is one height. Islands, leaning blades,
ring, arches and overhangs are further solid spans `[bottom, top)`, which come only from the site plan (§3.4): at most three per
level-0 column. A far cell touches many columns, so its list holds up to eight; a site plan that would need more is rejected on loading,
never cut short. A chunk asks the bins its footprint touches; where they are empty no list is built. Caves are the one subtraction (§4.6).
Core and hull follow from the extremes of all forms, caves and the excess of §3.2 included.

### 2.1 The height
For the point `P` of a column on the reference cube and level `L` with cell size `s = 2^L`:

```text
u_L = M_L(P) − valley(P)                    macro form; its shortest wavelength ≥ 4 · the tallest step
t_L = Σ w_i(P) · (T_i(u_L + φ(P)) − φ(P))   steps of the landforms at P; w_i ≥ 0, Σ w_i = 1, independent of the height
f_L = rounds, cones, basins, river bed applied to t_L, each monotone in the height
H_L = f_L − carve_L(P) − jitter             both ≥ 0: fine detail only takes away
```

`T(u) = S · (n + g(f))` with `n = ⌊u/S⌋`, `f = u/S − n`, and `g` rising gently over the tread (slope 0.12) and steeply over the riser
(share `r` of the step); so `T(u) ≤ u`. The gentle tread is needed: a level tread flips a whole row of cells between two levels
(`cube_lod.rs`). `φ` shifts the steps along a 2 km channel so that they do not read as contour lines.

- **The tallest step is 64 m.** Higher walls are two steps. A step stays on every level whose cell is not larger than the step, at the same
  place, because `M` is the same there.
- **Column grid:** in rock, blocks of 2 × 2 or 4 × 4 columns share one height, lowered by up to `jitter_m`. The blocks are aligned to the
  lattice, so that every cell from level 2 on holds whole blocks. That makes the square columns of 01-03, 02-02 and 06-02, and saves
  75 or 94 % of the height samples on level 0 there.
- **What only adds** (crater rims, cones, stacks) names its greatest height; §3.2 uses it.
- Each operation states three things separately: monotone in the height, its interval over a footprint, its greatest lift. Being monotone
  alone bounds nothing where weights, phase or valley change inside a cell.

### 2.2 Types (sketch)
```rust
pub struct LandDef {            // from TOML, wholly in the macro_hash
    pub macro_form: MacroForm, pub landforms: Vec<Landform>, pub select: Select,
    pub rounds: Vec<RoundClass>, pub blades: Option<BladeField>, pub plan: PlanDef,
    pub rim: RimDef, pub climate: [FaceClimate; 6], pub skins: Vec<Skin>,
    pub plants: Vec<PlantClass>, pub ores: Vec<OreClass>,
}
impl Form {                     // an enum, not trait objects: a new form must answer all four
    fn eval(&self, level: u8, p: DVec3, at: &mut Ground);
    fn rest(&self, level: u8, p: DVec3) -> f64;          // the most that level leaves out upwards
    fn interval(&self, levels: (u8, u8), foot: &Footprint) -> Interval;
    fn last_level(&self) -> u8;
}
pub struct SitePlan { reaches, cones, basins, islands, builds, landmarks, bins }   // §3.4
pub struct WaterSite { level_m: i32, bed_m: f64, kind: FluidKind, flow, next, edge_port }   // §9
```

### 2.3 Data
`home.toml` names the generator and a land file; `content/base/land/<body>.toml` holds the body's land. Value ranges stand next to the
fields and are checked on loading. In a land file a partly given palette is an error: in `cube_hills` a missing
role silently falls back to Heimat's block.
The climate per face comes from this file and replaces `FACE_CLIMATES` (`W/cube/field.rs`).

### 2.4 Crates
| Crate | Change |
|---|---|
| `cp-worldgen` | new module `land/`; `cube/` unchanged |
| `cp-app` | a third cube generator, loading of land files, the site plan as a loading job, the tier of the plants |
| `cp-universe` | `locked_direction` (§6) |
| `cp-content`, `cp-proctex` | blocks; recipes for rock with inclusions, cracks (also glowing), ice, crusts |
| `cp-render` | the detail layer (§5); only sea water is drawn at sea level in the distance, rivers and lakes keep their height (§4.2); a flag for rock that stays stepped in the distance |
| `cp-mesh`, `cp-voxel`, `cp-stream` | none planned |

Today several tools accept only `CubeSource::Hills`: cover and mirrored planes (`cp-app/src/universe/generators.rs`), forest route,
showcase ground, golden ground mask, far silhouette, holes. Package 2b gives them common queries (cover, mirror, surface, start place, trees,
roles) instead.

---

## 3. Far levels, time and memory

### 3.1 The problem (M)
The game draws the far levels from `render_cover`, which takes up to 4,761 fine heights per chunk. The gate of `STREAMING.md` §4.9 fills
without it and does not see the cost. Measured on 2026-12-20 (`cube_timing.rs`: `heimat_cover_timing`, `kiesel_timing`):

| Mean fill in ms | L0 | L1 | L2 | L3 | L4 | L5 | L6 | L7 | L8 | L9 |
|---|---|---|---|---|---|---|---|---|---|---|
| Heimat, covered | 1.5 | 1.6 | 1.7 | 2.5 | 3.0 | 3.3 | 3.2 | 8.7 | 8.9 | 9.0 |
| Kiesel, covered | 1.9 | 1.9 | 1.9 | 1.9 | 4.5 | 7.0 | 7.2 | — | — | — |

P99 over levels 0–6: Heimat 6.2 ms, Kiesel 9.8 ms; allowed are 3.0 mean and 6.0 P99.

### 3.2 Decision T3: an estimate with a guard instead of probes
From level 4 on, a cell takes its top from the level's own samples:

```text
five      = 4 corners and centre of (u_L + rest_L), on the cell as it is really drawn (lattice offset, mirrored planes)
top(u)    = row of the greatest T over every landform with weight in one of the samples
likely    = top(max five + ½ · spread)      spread = max five − min five
possible  = top(max five + 1 · spread)
if possible = likely: take it
otherwise the four quarters of the cell decide the same way; a quarter still in doubt takes `possible`
then      + the greatest height of every rounded form the level has dropped; kept forms by their interval over the cell
```

`rest_L` bounds the dropped octaves, weighted locally (no mountains, no rest of mountains); for the squared ridges it is
`A · mask · (top² − r²)`. A valley counts with its smallest cut over the cell. Corners are shared between neighbours. Land or sea and
the material follow the centre, except for ground that rises out of the sea cell, as today.

**Still too weak (re-check, 2026-12-20).** Two cells skip the guard and miss ground, both with 64 m steps and four ridge octaves: seed 14159, face −X, level 6,
corner (−17,877, −7,765): 0.65 cells; seed 14160, face +Z, level 6, corner (−1,813, 6,827): 0.34 cells. In both, a crest stands 1.2 to 1.4
spreads above the highest sample. And with several landforms the greatest `T` is wrong in both directions: too high where a landform has 1 % weight, too low where its
weight grows between the samples. Package 2a replaces `possible` by a bound of the **whole weighted height function** over the cell, phase, valley,
column grid and forms included, and splits or fills the cells that stay undecided. Both cells and the known case become fixed tests.

**It is an estimate, not a proof.** So `classify`, `subtree_empty` and `shape` use only the proven intervals of §2, the hull of the covered
source includes the largest possible excess, row rounding and mirror shift, and G2 scans whole faces. The root level and a level without
room in the root box stay uncovered, as today. The covered source has its own cache identity; the plain source, its queries and the root
meshes of D19 stay point sampled.

Today's cover also underrates fresh crater rims: `hidden_rim` uses the factor 0.045, the rims are drawn with 0.067
(`W/cube/craters.rs`). The kept forms' interval replaces it.

### 3.3 Evidence (M)
`W/cube/far_bound.rs` goes over every cell on the middle 36 × 36 km of Heimat's +Z face (on level 4 a third of the rows) on land with 64 m
steps, with the engine's noise and lattice, against a fine search of the true top. Cells whose spread leaves no room for a miss are skipped, by an
assumption of its own: about a fifth to a third got the fine search. One seed, one face:

| | L4 | L5 | L6 | L7 | L8 | L9 |
|---|---|---|---|---|---|---|
| cells | 1,687,500 | 1,263,376 | 315,844 | 78,400 | 19,600 | 4,900 |
| ½ spread alone: cells too low / deepest miss in cells | 5 / 1.18 | 12 / 1.61 | 12 / 0.32 | 1 / 0.15 | 0 | 0 |
| **with the guard: cells too low** | **0** | **0** | **0** | **0** | **0** | **0** |
| with the guard: mean rows too high | 0.08 | 0.08 | 0.08 | 0.30 | 0.13 | 0.22 |
| samples per cell, guard (without it 5) | 5.9 | 6.0 | 6.3 | 6.8 | 5.9 | 6.0 |

So this table shows that the guard is better and cheap, **not** that it is sufficient. A first draft took ½ of the spread alone and found no miss in 36,000 random cells. The review then named one: 51 m of a mountain missing on
level 5, because an error of 12 m in `u` jumped over a 64 m step. Hence the guard, and hence whole faces instead of samples in G2. Fine
probes as today, without their refinement, missed up to 5.6 % of random cells on the same land.

With shared corners a chunk needs about two samples per cell plus about one for the guard, at 0.5 µs each: 1.2 to 1.8 ms for the heights (D),
against 9 ms for the whole fill on levels 7 to 9 today. **Not measured:** rounds, rivers, spans, several landforms in one cell, cube edges,
mirrored levels, other seeds and the real fill. Package 2a starts with these, before anything rests on them.

**The price** is land that stands 0.1 to 0.3 rows too high from level 4 on. Whether the switch from level 3 to 4 stays within A10 is measured
at the same time. Fallbacks: less carving; the estimate already on level 3; today's probes for the ridges only.

### 3.4 Decision T4: no baked maps, a site plan instead
One design proposed baked 16 m maps. They come to 1.9 GB uncompressed for the eight bodies, take minutes to hours to bake, and a foreign
system could not be generated on the fly. Nothing in the images needs them. `ARCHITEKTUR.md` §6's macro maps and its stream-power erosion
are dropped.

What needs a view of the whole body stands in the **site plan**: a pure function of land file, shape and seed, computed on loading
with integers, kept in memory, shipped nowhere. It holds rivers, cones, basins, islands, builds, landmarks and 256 m bins. Target:
≤ 0.3 s of worker time per body and ≤ 8 MB for Heimat (A, package 3), inside the 3 s start-up of `UNIVERSUM.md` §6.8.

### 3.5 Budgets
| What | Line |
|---|---|
| fill with cover, each level 0 to root, each body | mean ≤ 3.0 ms, P99 over all levels ≤ 6.0 ms |
| eight children at once | ≤ 12 ms mean |
| chunks (forecast / hard) | 4,400 / 5,500 resident, 1,120 / 1,400 visible |
| plants on High | ≤ 0.8 ms GPU in the forest (§5.3) |
| the rest of E6 on High | ≤ 0.5 ms GPU, from pairs of runs: frozen and new system at like cameras (ground, wood, ice, space), each cost switchable |
| whole frame on High | P99 < 16.6 ms on U22's routes, as before |
| detail layer (A) | ≤ 8 MB on High, ≤ 64 MB on Maximum; ≤ 2 ms worker time per 32 m chunk |
| pipelines | fewer than 64; a test counts 63 today (`e5_rt_placeholder_frees_four_pipeline_slots_including_both_maps`), so §5 must free what it adds |

A 64 m crest map (highest ground, water, colour; 9.8 MB for Heimat) is computed lazily when a user of it exists: the visibility test of
landmarks first, far shadows later.

---

## 4. The building blocks

### 4.1 Landforms
A body has several landforms, chosen from two slow channels and the climate of the face. Heimat starts with eight: snow range, cliff
plateau, high forest, stack forest, yellow plain, brown coast, cold and dry variants for the other faces (P). The others have two to four. More are
data. (`SPIELPLAN.md`'s 12–20 per face would be more than 70 landscapes; the variety test of §7 decides whether eight are enough.)

### 4.2 Rivers, falls, lakes, delta
In the site plan, in this order, with integers only (heights in 1/256 m, 64-bit sums); a lake or river is one area with one level:
1. Height without any river valley, `round(256 · t)` from `M` and the steps, at nodes every 256 m on all faces (153,600 on Heimat).
2. Outlets: sea nodes, named sinks (lava lakes), and on a face with neither its lowest node.
3. Priority flood, key (height, node number): outlets have no receiver, every other node drains to a neighbour of the same face that was settled
   earlier; so no cycles, a forest of trees.
4. Catchment times moisture down the trees; from a threshold on a node is a river; width 3 to 34 m.
5. Lines between the nodes, curves, and at the mouth of a large river five to nine arms with a sand fan (04-03). A reach may have
   **several** successors; their flows add up to the river's.
6. Lines, the joined water areas (arms, mouths and lakes that touch count as one) and the levels that are possible for each reach.
7. Levels in whole metres, never rising downstream; lakes with an outflow at their level where the bed would cut deeper than 60 m. **Every drop is a
   fall:** one column of fluid over the whole width of the river, with rock behind it up to the upper bed and the lower reach at its foot. A network
   without a solution is planned anew with the next seed, in a fixed order.
8. Last the ground: bed, back walls, and banks **made, not searched**: at least 1 m above the level within 2 m beside the joined water area, on its
   dry side only, so that mouths and arms stay open.
   Large drops are placed where the river crosses a step, as in 04-02; a step crossed at an even
   level is only a gorge.

Then the finished grid is checked (G5). Lava and acid use the same network with other sources and sinks; acid becomes its own fluid and block.
Cube edges are watersheds in E6; a reach carries a field for an edge port, so that E7 can let water cross.

**In the distance.** Levels 1 to 3: a cell that the line of a river crosses is water at the reach's level, so that a 3 m brook does not break
up. Levels 4 and 5: main rivers and falls. From level 6 on: the valley and the colour of the ground map. Today the renderer lowers every fluid
near sea level to it (`water_drop` in `gbuffer.wgsl`): a river 3 m up would drop by 3 m on level 3. Only blocks marked as sea may be lowered, in
the shader, its CPU twins (`voxel/coarse.rs`, `measure/holes.rs`) and the shadows alike.
**Open:** a cell can hold two levels, or a river and a 60 m wall (34 m of water beside rock in one cell of level 5 would hide 49 m of rock), and lakes
need their own last level. Package 3 gives such cells parts of their own or refines them; where rock and water compete, rock wins and the water
is drawn as a part on top.

**The start place** (04-01, 04-02) is searched in the plan: a level site of at least 24 × 32 m by a river, ore in a wall within 80 m, the cliff
with two falls within 450 to 900 m in view, snow mountains behind. If no place fits, the search widens the distances in a fixed order.

### 4.3 Rounds, cones, basins
One form with a table of `(distance / radius, height)`, steps, and a metric that is round or square. It generalises Kiesel's craters: placement
by 3D distance across edges, deepest bowl and highest rim per size class, the range taken at the knots. Classes: craters, rock stacks, ponds,
geysers, mesa turrets. Cones over 1 km radius and basins with their own fluid level stand in the site plan.

### 4.4 Blades
06-01 shows saw teeth of upright columns: a height per column is enough for the fields (6 to 25 m). The giants of 06-03 (40 to 90 m) lean by
about 20° and are spans. Small blades fade into a raised ground at level 4, giants at level 7.

### 4.5 Spans: islands, ring, arches, overhangs
Each is a closed form that yields its interval per column, rounded outwards on far levels: top up, bottom down. Two spans that then touch
become one. Islands: outline disturbed by noise, top with 2 m steps, underside as a stepped cone with spikes. Ring (08-01 to 08-03): mean
radius 2,000 m, section about 220 × 160 m, crest 1,800 m above ground, violet seams. These forms keep a distance from the edges so that each
lies on one face. Relikt's twelve edge walls and eight corner towers (`PLANETEN.md` §3) are no spans but functions of the place by rule K3,
with a fixed height. Overhangs (01-01, 05-02, 06-02) are ledges of up to 6 m at cliffs.
`PLANETEN.md` puts Zephyr's islands 1.5 to 3.5 km up; at a half edge of 9.5 km that would change the outline from space by up to a third
(U12). Package 12 starts with 250 to 1,400 m and settles the height by the forecast.

### 4.6 Skins, rock, ore
A skin picks blocks from height, slope, climate, landform and nearness to water: snow, ash, sulphur, salt and moss on top faces only.
**Textures stay simple (O, 2026-12-20: not "so unbelievably realistic"):** the game's 16 px per metre, few calm tones per block, shapes that read from afar; no
photographic grain, no fine noise. Inclusions, cracks, chips and crusts are few, large and plain. The images give colour and mood here, not surface detail.
Rock gets a recipe with inclusions in the body's colour. New rock recipes are not smoothed in the distance, so cliffs stay stepped (style
point 2); meadow, sand and snow stay smooth. Ore lies in lenses and veins within rock and shows in cliffs (04-02, 05-02). Caves (P) are tubes
of 2 to 8 m radius on levels 0 to 2, filled from level 3 on, first on Heimat only, at most 160 m deep; the core starts below them.

### 4.7 Trees and large plants
Conifers of 18 to 34 m, broadleaf trees with trunks of 2 to 3 m, the pink tree (its shape exists) on mild banks. Large kinds stand on their
own 24 m grid, so that the search window of the others does not grow. No Heimat tree or green grass anywhere else. Zephyr's bubbles are pale and
opaque until E7; red growths on Cinder and Ignis, frosted shrubs on Glacia.

### 4.8 Landmarks and finds
At most one place per 3 km cell of the site plan, and cells may stay empty; each place takes the kind that is farthest from its like.
Heimat needs at least six kinds. Natural kinds are forms the plan already knows
(fall cliff, snow peak, cone, mesa, giant blade, large island, crater wall). Silent finds (P, one each): Heimat a carved stone by the river, Kiesel
a broken mast on the far side, Ignis a gate half in basalt, Glacia a camp in the ice, Cinder a scorched floor plan, Thalassa a tide
gauge tower, Zephyr a wind harp. No text, no marker, no log entry.

---

## 5. Plants and small shapes

### 5.1 Decision T5: a detail layer of its own around the player
The first draft put plants into the chunk meshes. The reviews refuted that: level 0 reaches 312 m, so about 98 % of the plants on High would be
stored and processed without being seen; a change of tier would return old meshes from the cache; plants would leave the boxes that culling
uses; and shadow maps, light clipmap, ray queries and the holes view would draw them as full block faces.

So plants and small shapes are **not** part of the meshes. A ring of 32 m chunks around the eye, sized by the tier, holds short lists of
instances: cell, shape, turn, size, tint. A worker builds a list from the finished voxel data, edits included: for each ground or wall cell with
a free side the plant rules of the land file and a hash of body seed and cell decide. Shapes come from one table of small rectangles (origin,
two edges, texture window, sway), so grass, flower heads, ferns, vines, crystals, splinters, icicles and chipped edges are data.

- Looks only: no block states, no collision, nothing to save, no network messages. Same seed, same plants for everybody.
- Digging or building rebuilds the lists of all chunks the receipt names, face neighbours included (grass on the top cell belongs to the chunk below), and swaps
  them in the same frame as the meshes, at most two frames after the receipt (A11). Revision and tier invalidate older jobs.
- It draws into the G-buffer after the blocks, with its own vertex shader: normal of the ground, both sides equally lit, sway at this and the
  previous time for the motion vectors. Capture clocks stand still. Towards the limit plants shrink to where they are attached.
- It exists only in the live universe scene at tier High and above. Scenes E2 and E3, all images at fixed exposure and the probes for holes,
  silhouettes and photometry never create it, so U11 and G6 of `LICHT.md` cannot be touched.
- **Plants cast no shadows** on any tier, contact shadows and obscurance included (O, 2026-12-20: grass "needs no shadows"). The darker root of each blade gives the
  depth. They still receive the shadows of trees, cliffs and the body.
- **It needs one pipeline, and none is free.** A live E5
  session builds four of E4's light variants and never uses them (`lighting_active`, `lighting_eclipse`, both `simple_lighting` in `voxel/pipelines.rs`).
  Package 5a leaves them out there; with the new one that makes 60. The limit stays. Clipmap and ray-traced shadows leave the plants out.

### 5.2 Tiers
| | Low, Medium | High (GTX 1080) | Ultra | Maximum |
|---|---|---|---|---|
| grass, flowers, ferns, vines | off | to about 40 m (A) | dense, to 96 m | very dense, to 192 m |
| rubble, splinters, crystals, icicles, chipped edges | off | off unless the budget holds | to 64 m | to 128 m |
| sway | — | on | on | on |
| shadows cast by plants | — | none | none | none |
| far cells (package 13) | 6 px | 6 px | 5 px | 4 px |

Finer far cells cost chunks: 5 px about 1.4 times, 4 px 2.25 times as many (D). Package 13 sets chunk, pool and memory limits per tier first;
today's are tuned for High. Ultra and Maximum can be checked for their look on the GTX 1080, **not for their speed**: that stays "not measured"
until the owner's RTX card is here. Real wind follows in E9.

### 5.3 Who pays
The forest takes 13.6 ms (a daytime median, E5's present clouds included). E7 brings 3.1 ms of new rows and takes today's clouds out again, up
to 2.4 ms. The margin is therefore small, and the plants must be earned: package 5a saves time in the light first (soft light at half
resolution, the next step of `LICHT.md` §3.2) and reports saving and cost separately, at the same camera.

**A floor for High (O, decision 7):** grass, flowers and ferns on at least half of the meadow and forest floor within 24 m, vines on banks and
trunks there. A gate that passes because the plants became invisible is worthless. If the floor does not fit, the lead tells the owner with
numbers instead of thinning further.

---

## 6. Cube edges and Kiesel's corner

**Decision T6: rules of the place replace land bridge, dike and height cap.** They are tried in isolation first (package 2a).
- **K1, one point:** every height, material, anchor and river is a function of the point `P` on the cube, never of the face. Both faces
  compute the same bits at an edge.
- **K2, dry edges:** `H(P) ≥ min(0, 1.5 · s − δ)`, with `δ` the distance to the edge and `s` the cell size: Kiesel's rule today
  (`dry_support`).
- **K2w, wet edges:** K2 would keep a dry strip of 1.5 cells, 768 m on level 9, and so forbid the sea at the edge that 05-01 and 05-03 show.
  Where the ground at the edge lies below the sea, K2 does not apply: every cell inside the reference cube is ground or water, never air, and
  no water lies beyond it.
- **K3, wedge:** beyond an edge the ground falls by 1 m per metre. With the overhangs `e_i = max(0, |q_i| − R)`, a cell with at least two
  overhangs is solid where `Σ e_i < H*`. `H*` is the smallest of the height at the edge point and the heights half a cell further in on
  **every** face that meets there. This is symmetric in the faces, and each solid cell outside has a solid neighbour further in, so no bar
  floats (the review found one for the height at the edge alone). Until now a mountain went on beyond the edge as a straight bar, which is why
  heights were capped; with the wedge it becomes a ridge, and mountains may reach the edge.

**Counterexamples (re-check, 2026-12-20).** K3 on level 3 at Heimat's negative corner: cell centres lie 7 m inside, not half a cell, so a solid corner cell can have
six neighbours of air. K2w: the centre of a water cell lies inside, but its drawn face reaches 3 m beyond the edge on level 3 and 171 m on level 9. Package 2a uses the real
inner cell centres, demands for every solid cell outside a chain of solid face neighbours to the ground, and limits the drawn corners of the sea to the
reference cube in shader, CPU twins, shadows and holes view alike.

**The sea up to the edge** is the first trial of package 2a, with the holes view on levels 0 to 9: earlier, far levels showed back faces there.
If it fails, a 1.5 m sill in the colour of the coast stays, without the strip of meadow behind it. Thalassa keeps a salt wall on purpose.

**Kiesel:** a key `locked_direction = [-1, 1, 1]` turns the body by a fixed rotation `Q` before its locked spin: orientation =
tilt · R_y(angle) · Q, with `Q` the smallest rotation that takes the direction to −X (for the exact opposite: half a turn about +Y). An absent
key leaves all hashes as they are. Spin axis, tilt and libration stay. Heimat then stands about 35° above the horizon on three faces instead of at
the zenith of one, closer to 05-01 to 05-03. For a cube of one albedo the full moon keeps its brightness (`Σ nᵢ² = 1`); with the faces' real
albedos it shifts by their spread and is measured anew, like U12 to U16, image 32, the `kiesel` route and the poses on "the near face".

---

## 7. Acceptance

A gate that passes a dull picture or rejects a good one for no reason is wrong; each names the case it was checked against in thought.

| # | Gate | Method and threshold | Checked against |
|---|---|---|---|
| **G1** | bounds | plain and covered source: 300 random land files within the allowed ranges, 200 footprints each, a quarter at edges: every value inside its interval; `classify`, `subtree_empty`, `shape` never contradict `fill` | a form without a bound cannot be added: the `match` fails to compile |
| **G2** | cover | every cell of one whole face per body on every level that is covered there (Kiesel ends at 6), the other faces and three seeds by 10⁶ columns, all spans: none above the far cell by more than 0.25 cells, at most 1 cell in 100,000 at all; mean excess ≤ 0.35 rows; an opening of three free cells stays open to level 5. §3.3's known case is a fixed test | random samples missed the 51 m error; filling everything to the hull fails the excess and the openings |
| **G3** | time | §3.5 with cover on every level; a third of the chunks hold a wall, river or span | a flat body passes easily, hence the forced share |
| **G4** | edges and levels | `cube_seams` and `cube_lod` with today's thresholds, but with test places taken from the real wedge: today's look where the old bar stood and would test air; 12 edges, 8 corners, both sources, mixed levels; A10; L19 cracks 0 | — |
| **G5** | fluids | no free side face of a fluid except falls; levels never rise downstream; each fall has rock behind it over its whole width; also where levels of detail meet; 500 reaches and all lakes | — |
| **G6** | repetition | 600 tiles of 1,024 m per body (smaller on small bodies), heights at 16 m, best-fit curved surface removed, normalised; best correlation over eight turns and mirrors for pairs that do not overlap: maximum ≤ 0.92, P99.9 ≤ 0.80, over at least 10,000 valid pairs. Flat tiles are counted apart and their share is limited per body | one crater everywhere scores 1.00; pure noise passes, so G7 exists |
| **G7** | variety | 60 walks of 10 km (half an edge on small bodies), every 250 m a profile within 300 m: relief, share of walls, water, wood. A change counts only if a **measured** value changes by a fixed least amount over at least 250 m, not the name of the landform. Heimat: no 4 km without change, ≤ 5 % empty points (relief < 6 m, no water, wood or landmark). Other bodies carry own limits with a reason | Thalassa's empty horizon (03-01) is right and would fail Heimat's numbers |
| **G8** | landmarks | any two ≥ 1,200 m apart, two alike ≥ 4 km (or 0.2 edges); from 2,000 points on land at eye height 90 % see one within 4 km, at least 1.5° high and half visible, tested against the real spans; distance is the shortest way over the surface. Thalassa: only near coasts | the floor of a gorge (06-02) sees none, hence not 100 % |
| **G9** | colour | CIEDE2000, D65, on the mean of linear pixels: ≥ 15 for all 28 pairs of ground albedo and of ground images at noon with the sky masked; from space for 27 pairs | Thalassa and Zephyr are 90 % cloud from space: that pair waits for E7 |
| **G10** | the 24 images | a table lists for each of the 24 images its terrain part, package and camera. The table names each image's required elements (both falls in 04-02). Three judges see the shot next to the image; every required element must be found by at least two. And eight unlabelled ground images: each judge 7 of 8 right | eight equal hill worlds in different colours pass G9 and fail here |
| **G11** | the rest stays | frozen scenes: U11's 31 images and I14, E4's cameras 0 to 48 in the original `e4` preset with their exposure and route history, on Vulkan and DX12, as `LICHT.md` G6 (b) asks. U11 includes A1–A19 with the route `check-edge`, where it is already red by one pixel (382 for 381, the owner's decision is open); E6 must not add to it. New system: U6, U7, U12–U18, U22–U24, GPU lines of §3.5 | — |

G6's numbers come from a simulation, the others are (A). In package 7 the test programs are written first and tried on worlds made bad on
purpose; then the numbers are frozen. No threshold is loosened to turn a gate green. The first large release needs G1 to G8 and G11 on its three bodies and their three pairs of G9; G9 in
full and G10 follow at the end. Beauty: at most three rounds at the end; the owner judges the pictures at the checkpoints of §10.

---

## 8. Transition

**Freezing the system file alone is not enough:** the old scenes also read today's blocks, materials and texture recipes.
- The **whole pack** `content/base` (96 KB of text) is copied to `content/frozen/e4/`. Existing recipe names keep their output byte for byte;
  new looks get new names.
- A named switch chooses the pack; today `scene/cube.rs`, `universe/worlds.rs`, `universe/tour.rs` and `content_check.rs` in `cp-app` each find
  their files on their own.

| Reads the frozen pack | Reads the new pack |
|---|---|
| scenes E2 and E3 with their shots, routes, probes and benches; U11, I14 | the game, its routes, U12 to U18, U22 to U24, photometry |
| E4's cameras 0 to 48 in the `e4` preset, built-in defaults included | E5's showcase, the owner's 24 cameras |
| recorded voxels and silhouettes of `cube_hills`; the old hash pins | new pins beside the old ones |

- Fixed places of today's land (night route with its tick, forest route, noon camera) are searched anew on the new land.
- Bodies switch one by one by naming the new generator. Until E6 is accepted, `cube_land` counts as unreleased; still **every change of its
  output raises a build number in its identity**, or the caches would return old land. After acceptance `ARCHITEKTUR.md` §6 holds in full.
- `[body.climate]` and the zone rules of `PLANETEN.md` §1 enter the system data; only derived generator parameters enter the terrain identity.
  Absent keys leave hashes unchanged.

## 9. Handover to E7
A read-only query returns up to four water sites at a place, from top to bottom: level, bed, kind, flow direction and size, next reach, edge port.
Sea depth is a function of the place: Thalassa's shallows 0 to 6 m over at least 60 % of the sea, basins of 400 to 700 m in the middle of each
face. Several levels per place are in the type from the start, so water in caves and canals needs no second interface.

**For E7 to settle:** `PLANETEN.md` wants Thalassa's waves in opposite phase on neighbouring faces. Three faces meet at a corner and cannot all be
opposite to each other. Three phases, one per pair of opposite faces, would work.

---

## 10. Packages

Each ends with a playable build and, per changed body, a picture next to the owner's image.

| # | Content | After it you see | Needs | Measured anew |
|---|---|---|---|---|
| **0** | freeze the pack, the switch, all readers sorted by §8 | nothing new, on purpose | — | U11, I14, cameras 0–48 |
| **1** | **eight colours:** full own palettes with the twelve prepared blocks, no Heimat trees elsewhere; then **Kiesel's corner** | eight worlds in eight colours; the moon as a cube with phases, Heimat over Kiesel's horizon | 0 | G9, U6, U12–U16, route `kiesel` |
| **2a** | trial without the game: the estimate with rounds, several landforms and edges; the wedge; sea at the edge; a box island, an arch and two islands above each other; time per block; chunk forecast with the highest cliff | pictures of the trial | 0 | G1, G2, G3 in small; decides the types |
| **2b** | `cube_land` with landforms, steps, column grid, climate per face, ore lenses, today's trees; common queries for all tools; Heimat switches | stepped mountains, cliffs and plateaus on Heimat | 1, 2a | G1–G4, A10, U17, U18, U24 |
| **3** | site plan, rivers, falls, lakes, delta, rivers in the distance, the new start place | the start by the river with two falls and snow mountains (04-02), the delta from above (04-03) | 2b | G3, G5, start-up time |
| **4** | trees and rock stacks of Heimat | high dense wood, the pink tree | 2b | G3, G-buffer, A10 |
| **5a** | free the pipelines, save light time, the detail layer with grass and flowers on **today's** meadow | first grass and flowers at your feet | 0 | GPU pairs, pipelines |
| **5b** | ferns, vines, density by landform, sway, the tiers | plants as in 04-01 and 04-02, dense on Ultra and Maximum | 4, 5a | the floor and the line of §5.3 |
| **6** | recipes: inclusions, chipped look, cracks, glow, crusts; rock that stays stepped | ore glints, moss, sulphur, glowing cracks | 1, 5a | lighting row, flicker, U11 |
| **7** | the programs for G6 to G8; Kiesel: rounds as data, hills, maria, rubble blocks | 05-01 to 05-03 | 2b | U13–U15, cracks |
| **8** | Ignis: cones, basins, columns, lava and acid, its plants | 02-01 to 02-03 | 3, 5b, 6, 7 | G9, U17 |
| **9** | landmarks and the finds of the first three bodies | a goal on the horizon almost everywhere | 3, 7, 8 | G6–G8 |
| — | **first large release: Heimat, Kiesel, Ignis** | | 4, 5b, 9 | G1–G8, G11, three pairs of G9 |
| **10** | spans; Glacia | blade fields, ice gorge with overhang, geysers | 3, 5b, 6, 7 | G2 with spans, U24 |
| **11** | Cinder, then Thalassa | mesas with glowing cracks; salt terraces and shallows | 3, 5b, 6, 7, 10 | G9, U15, U17 |
| **12** | Relikt with ring, arches, edge walls, corner towers; then Zephyr | 08-01 to 08-03; 07-01 to 07-03 | 5b, 6, 9, 10 | U12, U16, U24 |
| **13** | Ultra and Maximum: rubble, crystals, icicles, chipped edges; finer far cells, longer view | the top tiers clearly richer | 5b | memory, chunks; speed only with the RTX card |
| **14** | caves | caves with ore | 3, 6 | G3, U24 |
| **15** | foreign systems by the same rules, the slider panel | generated worlds | 12 | I15, 100,000 load checks |
| **16** | beauty rounds (at most three), all gates | — | all | all |

**At the same time:** after 0 run 1, 2a and 5a. After 2b run 3, 4 and 7, and 6 once 5a has left the shaders. Package 2b creates every variant of
`Form` empty and one file per form, so that later packages do not meet in one place. `home.toml`, `land/mod.rs`, `assets.rs`, the block lists and
the shaders each have one owner at a time; one person renews golden hashes per merge. GPU steps run one after another through the lock. Prototypes may start early, but 4 and 5b are accepted after 3 (banks), 10
after the first large release, 12 after 11. U24's
forecast gains poses through the ring, between islands and along blades in 2a. Finds of the later bodies come with their packages.

**Checkpoints with the owner:** after 1 (colours), after 2b (height and look of the steps: they shape all eight worlds and are mere numbers),
after 3 (the start place), after 5b (plants), at the first large release, at the end.

If time gets short, packages leave from the back: 15, 14. They are then postponed by the owner's word, not quietly.

## 11. Risks
| Weight | Risk | Early test | Fallback |
|---|---|---|---|
| high | the far cover misses ground or stands too high, so that land jumps when you come closer | package 2a, before any body rests on it | §3.3 |
| high | P99 of the fill at edges, in woods and at rivers | a time per building block from package 2a on | fewer centres on far levels, wider column grid, smaller classes only near |
| high | walls and islands need too many chunks | the forecast (no GPU) with the highest cliff and box islands in package 2a | tallest step 48 m; fewer island belts |
| high | GPU time: more walls, trees and plants while the lighting row is over its line | paired runs after each package | §5.3; less jitter far from walls |
| high | no pipeline can be freed for the detail layer | first day of package 5a | plants inside the cutout pipeline, by a branch in its shader |
| medium | steps look like contour lines; the judges of E3 disliked clay-like bands | three pictures with different numbers after package 2b | the phase `φ`, steps only on slopes, mixed heights |
| medium | rivers look artificial without erosion | a plan view of the network as a picture before any voxel | 128 m nodes, wider valleys by catchment |
| medium | sea at the edge shows holes | package 2a | the sill |
| medium | stepped rock and inclusions flicker in the distance | camera pan as in the speed round | smoothing per recipe |
| medium | plants cost more overdraw than expected | 10,000 blades at today's forest camera in 5a | lower radius on High, never below the floor |

## 12. Contradictions found and how they are settled
1. `STREAMING.md` §4.9 measures without cover → G3 measures with it.
2. `ARCHITEKTUR.md` §5.1 wants the same point rule on every level; the cover lifts → two sources, two rules, written down as such.
3. `ARCHITEKTUR.md` §6 (baked maps, erosion) against the 3 s start and generated systems → T4.
4. `STREAMING.md` §4.3 and §4.7 describe an older land bridge and version → they hold for `cube_hills` only.
5. `PLANETEN.md` §3: blades of 2 to 6 m, no growths on Cinder, white ring light, rounded domes on Kiesel → the images win: tall blades, red growths, violet
   seams, stepped hills.
6. `PLANETEN.md` §1.5 keeps green for Heimat, 07-01 shows a little dark green on an island → it is left out.
7. The notes expected the corner to change the full moon's brightness → only by the spread of the faces' albedos (§6).
8. `LICHT.md` §3.3 expects at most 47 pipelines → a test counts 63; §5.1 frees what it adds.

## 13. Text that changes elsewhere once this is approved
`ARCHITEKTUR.md` §6 (cp-worldgen: `cube_land`, site plan instead of macro maps, cube-frame rules), §7 (macro map memory row), §8 (far surfaces
tinted by the ground maps), §9 (E6's acceptance; E9 keeps wind and weather but not the plants themselves); `STREAMING.md` §4.9 (cover in the
gate); `UNIVERSUM.md` L29 (the estimate with guard for the new source, only sea is lowered), §2.4 (Kiesel), §8.5 (images 42 to 47); `LICHT.md`
§1.2 (far shadows after E6, far cubes in E7), §3.1 (the detail layer in the G-buffer), §8.1 (plants and far cells per tier), G6 (b) (frozen pack).

## 14. What the reviews changed (2026-12-20)
Two reviewers who had not written the draft tried to refute it and reported 39 findings. The lead checked the decisive ones in the code or by
measurement. The largest changes: the guard in T3 with the scan of whole faces (a counterexample was reproduced); plants as a layer of their
own instead of in the meshes; the order of the river plan, banks and falls; K2w and the corrected wedge; the frozen pack instead of one file;
rivers must not sink to the sea in the distance; packages 0, 2a and 5a. Left to the pictures as matters of taste: 64 m steps, eight landforms on
Heimat, the height of Zephyr's islands, the look of the silent finds.

A re-check the same day found ten remaining errors. Plain ones are corrected in the text; the far estimate, the edge rules and rivers in the distance are
open and belong to packages 2a and 3 (see the note before §1).
