# Cubeplanet Engine – Physics Contract (v5)

**Status:** binding for cp-physics and for every crate that feeds it (cp-voxel, cp-universe, cp-sim,
cp-content, cp-stream, cp-save, cp-net). Part of the architecture contract ARCHITEKTUR.md (§6
refers here). Synthesised on 2026-11-26 from three independent designs (gameplay-first, scale-first,
robustness-first) by a chief-architect review; the base is the robustness-first design. Implement
against this document; report contradictions instead of deviating silently. v4 (2026-11-28) replaces
the character controller (Characters and items; tests 11–13 and 25–29; budgets B6 and B7) at the
owner's request; ARCHITEKTUR.md §11 records it as v5. v5 (2026-11-30) applies E4's rails, SOI, atmosphere, tick view and persistence decisions (`UNIVERSUM.md` §§3–4, §12 P1–P8).

Milestones: **P1** physics core (headless, starts after E1, runs in parallel with E2–E7; step 0 is
the physics-facing cp-voxel API at the end of this file), **P2** contraptions, ground and water
vehicles, **P3** trains, flight, routes, **P4** space. Characters arrive with E8.

### `cp-physics` *(contract v5; milestones P1–P4)*

Rigid-body physics of voxel grids, characters and items for every body of the universe. It is deterministic (§2.5) and headless. Its cost grows with what moves and touches, never with the number of constructs or the size of the world (§1.1).

**Principles**
1. **Scenes.** There is one physics scene per SOI body, in that body's rotating frame (`FrameId::Body`), and one per system (`FrameId::System`) for everything outside all planetary SOIs. The root star is the centre of the system scene. Bodies interact only within their scene. Physics is not partitioned by site.
2. **Contacts.** Contacts come only from admissible surface features of the voxel geometry. Covered faces and internal edges never produce a normal.
3. **Mechanisms are prescribed.** Bearings, pistons, gantries, elevators, train cars and routed vehicles have integer joint state owned by the driving site. Physics places them analytically and never solves them as stiff constraints. Only passive couplings are solver joints.
4. **Forces.** Every force is evaluated once per tick from data aggregated on edit. Cost per tick is O(parts + wet runs + contacts + characters), never O(blocks).
5. **Stages.** Every body is in exactly one stage. Each stage is exact for its class, and changes happen at tick boundaries with exact state conversion. `Frozen` is the only approximation across LOD and never applies to anything a site drives.
6. **No damage.** Blocks and joints never take damage or break; impacts are events.

**Crate and ownership**
- `cp-physics` is deterministic and a hot crate.
  - Internal deps: `cp-core`, `cp-voxel`, `cp-universe`, `cp-jobs`. External: `smallvec`, `arrayvec`, `thiserror`, `log`.
  - It takes plain tables (`BlockTables::physics`, the `CharacterDef` table) and snapshots, never the registry. It knows no machines and no sites.
- `cp-physics` owns: bodies, mass properties, collision caches, broadphase, narrowphase, CCD, solver and joints, forces, characters and items, stages, rails, and its save section.
- `cp-sim` owns: the tick, sites, machines and networks, joint/train/route schedules, the non-physical state of players, and the `WindField`.
- **Ids.** `EntityId`s of constructs, characters and items are save-wide: one deterministic allocator hands out the lowest free slot first. Machine ids stay site-local. `MotionId = (GridId, u32)`.
- The body grid is placed in its scene with the `grid_offset` translation (§2.2).

**Tick** (60 Hz, run by `cp-sim`)
1. **Input, serial:**
   - Apply commands with arrival tick T, then voxel edits.
   - `apply_receipts`: wake bodies, update mass sums, invalidate caches, and re-check statically every motion whose swept volume a receipt touches. A block placed into a swept volume blocks that motion in this tick; the revocation reaches the site in this phase.
2. **Parallel:** sites advance T → T+1 while `step` runs. Both read state T (snapshots after step 1, `MotionBoard` T, messages with arrival T); each writes only its own state.
3. **Commit, serial:** apply job results in key order; publish snapshots and the `PoseBoard` for T+1; deliver messages and events with arrival T+1.

Sites and physics therefore see each other one tick late, as sites see each other.
- **Into physics:** controls, thrust per thruster group, shaft power and rpm, the mass of tanks, cargo and gas, anchor state.
- **Out of physics:** poses, motion load and blocking, impacts, landings, stage and SOI changes, splits.

**Data model** (f64 state in the scene root frame unless stated)
```rust
pub enum Stage { Active, FreeFlight, Asleep, Passenger { carrier: EntityId },
                 Rails(Conic), Prescribed(MotionId), Anchored, Frozen }
pub struct Body {
    pub id: EntityId, pub scene: FrameId, pub stage: Stage,
    pub com: DVec3, pub q: DQuat,           // body axes → scene axes, unit, canonical w >= 0
    pub v: DVec3, pub l: DVec3,             // com velocity; angular momentum about com, scene axes
    pub grids: SmallVec<[GridAttach; 1]>,   // >= 2 after docking, each with a fixed RelativeTransform
    pub slots: SmallVec<[MassSlot; 4]>,     // tanks, cargo, gas, passengers; <= 256
    pub sleep_ticks: u16,
}
pub struct MassSums { pub m: i64, pub s1: [i128; 3], pub s2: [i128; 6] }
// per grid, exact; unit u = 1/32 m in grid coordinates: m in grams, s1 = Σ m·p,
// s2 = Σ (m·p·pᵀ + j) as xx yy zz xy xz yz
pub struct MassSlot { pub at: IVec3 /* u, grid coordinates */, pub grams: i64 }
```
- **Mass.**
  - Each receipt cell and each slot change updates the sums by one O(1) integer step. The sums do not depend on the order of updates and equal a full recomputation.
  - m, com, I and I⁻¹ are derived in f64 when they change; ω = I_w⁻¹·(L − L_int).
  - A mass change keeps the grid's velocity field: v += ω × Δcom, ω is kept, L is recomputed.
  - Splits and merges conserve linear and angular momentum.
- **`BlockPhysics`.** Element type in `cp_core::block`, stored in `BlockTables::physics` and derived by cp-content from block definitions:
  - `mass_g: u32`: density × shape volume unless overridden.
  - `com: [u8; 3]`: centre of mass in u from the cell's min corner.
  - `j: [i64; 6]`: second moment about com in g·u², rounded once in the table.
  - `boxes: ArrayVec<[u8; 6], 4>`: collision boxes in 1/16 m, up to 24/16 m high. The part above the cell applies to characters and items only.
  - `coverage: [u16; 6]`: 4×4 bits per face.
  - `friction`, `restitution`: × 100. `traction`: character grip × 100 (5 to 150; 100 by default, 5 for ice).
  - `displaced: u8`: m³ × 255. `fluid`: kind and fill height in 1/16 m.
  - Flags: `SEALS`, `CLIMBABLE`, `ANCHOR`, `DECK` (top-only support for characters and items; see Characters and items).
  - Air is all zero. `OPAQUE` implies a full cube.
- **`ConstructShape`.** Per grid, rebuilt per dirty 4³ brick in the tick of the edit:
  - probe vertices with their normal cones, convex exposed edges, brick bounds, and 26 support points;
  - six drag panels (outside-air faces per face direction: area, centroid, second moment);
  - part lists: thrusters, gyros, lifting parts, rotors, wheels, seats, anchors.
  - Flood-fill data comes from jobs (see Forces).
- **`CollisionChunk` cache.** Key `(GridId, level-0 key, revision)`.
  - Contents: solid and partial masks (4 KiB each), a surface mask built from the padded chunk, and a 512-bit mask of 4³ bricks.
  - LRU limit 64 MB. Prewarmed in `Background` jobs for bodies that approach a bubble.
  - Caches never change results.
- **`Manifold`.** One per (pair, cluster), with at most 4 points `{ feature: u64, anchors relative to both coms, normal, separation, impulses n/t1/t2 }`, and at most 16 points per pair. A manifold is removed only when the narrowphase emits no point for it.

**Stages**
| Stage | Entry | Exit | Cost per tick |
|---|---|---|---|
| Active | default inside a bubble | see the other rows | full |
| FreeFlight | Active, no joint, no contact candidate within ‖v‖·2 s + 32 m | candidate found, command | ≈ 0.3 µs |
| Asleep | island point speed ‖v‖ + ‖ω‖·r < 0.05 m/s for 30 ticks, no actuator | contact by an awake body, receipt inside fat AABB + 1 cell, command, wind or current above the stored tolerance | 0 |
| Passenger | as Asleep, but all contacts are with one moving carrier | ‖a_t‖ > μ·‖a_n‖, or a_n pointing off the deck (carrier-frame acceleration at the body), other contact, receipt, command | O(1); mass counts in the carrier |
| Rails | 60 ticks without contact, joint or thrust; radius ≥ r_K and no BelowKepler event before the arc leaves its scene (every atmosphere top lies inside r_K); stationary spin | command; SOI exit, entry into a child's SOI, or r < r_K (radius events analytic, child entries by conservative advancement, scheduled at the first qualifying tick); overlap with the index of 1 s swept AABBs of awake bodies (rebuilt every 60 ticks) | 0 |
| Prescribed | grid driven by a `Motion` | its site releases it | 0 outside bubbles; inside, the contacts it pushes |
| Anchored | anchor part engaged, or staff lock | released | 0 (static collider) |
| Frozen | outside every bubble after 30 s of grace (≤ 32 bodies in grace, oldest first), eligible for no other stage | a bubble reaches it | 0; its time stops |

- **Bubbles.** Every player character has one. A body enters at 1,024 m and leaves at 1,280 m, measured to its AABB in the scene frame. Outside every bubble, a FreeFlight body that gets a contact candidate freezes, and prescribed grids are not placed.
- **r_K** = √3 · (half edge + space_start + space_width), from cp-universe. Beyond it the potential is exactly −μ/r; with the prototype's parameters for Home it is 48.8 km.
- **Rails** use `cp_universe::Conic::state_at(tick)` as a pure function of (conic, tick). Non-radial closed orbits with e ≤ 0.95 use `solve_kepler` (≤ 3 `sin_cos` evaluations). All others use exactly 12 Laguerre–Conway steps. A massless body's conic uses only its centre's μ. Orbits of celestial bodies keep μ_parent + μ_body. Scheduled events live in a hierarchical timer wheel keyed by (tick, EntityId), with levels of 64, 4,096 and 262,144 ticks.
- **SOI.** At tick boundaries `SoiTable::scene_of` classifies each island's com with its current scene and `SOI_MARGIN = 0.005`. Enter a child at d < 0.995 R, leave at d ≥ 1.005 R. The root maps to `FrameId::System`. Save and replicate the current scene. Conversion through the ephemeris and `BodyFrame` is exact.

**Time stepping**
- Forces are computed once per tick and held over the substeps. There are no speed-dependent substeps.
- **Islands with contacts or joints:** TGS-Soft with 4 substeps, h = 1/240 s. Each substep:
  1. v += h·(g + fictitious + F/m), with drag implicit (backward Euler on the 3×3 damping matrix); L += h·τ; ω = I_w⁻¹·(L − L_int).
  2. Warm start, then 1 solve iteration.
  3. x += h·v and q ← exp(½·ω·h)·q, computed exactly through `det::sin_cos`; normalise; canonicalise to w ≥ 0.
  4. 1 relax iteration.

  After the substeps come restitution and impulse storage.
- **Unconstrained bodies:** one kick-drift-kick step per tick in the rotating frame with exact frame transport (port of the prototype's `Gravity::step` and its attitude transport). Drag enters each kick implicitly, as in the substeps.
- **Fictitious forces:** Coriolis and centrifugal terms always apply in body scenes. Tides and third bodies are omitted (patched conics).
- **Guard rails:**
  - ‖ω‖ ≤ 50 rad/s for dynamic bodies.
  - A non-finite value restores the body's state of tick T with v = ω = 0, puts it to sleep and emits `Quarantined`.
  - Penetration > 0.5 m lasting 30 ticks is resolved positionally, 0.2 m per tick, without adding velocity.

**Collision**
- **Broadphase** per scene:
  - Two dynamic AABB trees: one for awake bodies, one for asleep, kinematic and anchored bodies. Fat margin 0.1 m + 2·‖v‖·Δt. Rotating prescribed grids use the AABB of a full turn.
  - Terrain is a query, not a proxy: a body's AABB is tested against level-0 classes (`region_may_collide`), then against brick masks.
  - Static and kinematic bodies never join islands. Pairs are sorted by (EntityId, EntityId).
- **Narrowphase, grid A against grid B.** The same algorithm serves construct–construct and construct–terrain. It runs in the integer frame of the grid that owns the target face.
  1. **Candidate brick pairs:** A's surface bricks, as OBBs, against B's brick mask.
  2. **Vertex probes:**
     - A's exposed lattice vertices (1 m spacing; box corners in partial cells) are tested against B's solid cells within the speculative margin, then B's against A.
     - The normal cone of a lattice vertex is a function of the 2×2×2 occupancy around it (a 256-entry table).
  3. **Edge probes:** A's convex exposed edges against B's, segment against segment, inside candidate brick pairs.
  4. **Admissibility (normative).** This rule is what removes internal edges.
     - A probe vertex carries its outward normal cone: {n} on a flat face, the arc between two normals on a convex edge, three normals at a convex corner. Concave vertices and edges are not probes.
     - A probe may pair only with a target face whose normal n satisfies −n ∈ cone (widened by 2°), and only if the probe projects into that face.
     - An edge pair is admissible only if the normal arcs of the two edges intersect.
     - A penetrating probe takes the shallowest admissible exposed face of its cell. Ties go to the face whose plane it crossed since tick T, then to the lower face index.
     - Covered faces are never targets. The rule applies equally to penetrating and to speculative probes.
  5. **Reduction** per cluster (owner grid, face direction); clusters of the two owners whose normals agree within 2° merge. Keep the deepest point, the point farthest from it, then two points that maximise the area. Ties are broken by feature id.
- **Partial cells** use their ≤ 4 boxes. A box face is exposed unless the neighbour's `coverage` hides it.
- **CCD.**
  - Speculative margin: 0.02 m + ‖v_rel‖·Δt, at most 1 m.
  - A body that moves more than 0.5 m in a tick also casts voxel-DDA rays from its 26 support points and its com along the relative motion. It is clamped to TOI − 0.02 m and keeps its velocity.
- **Material pairing:** μ = √(μa·μb); restitution = max(ea, eb), applied above 1 m/s.
- **Fallback** if the P1 gate fails: box SAT per candidate cell pair, restricted by the same admissibility rule.

**Solver**
- **TGS-Soft** (Box2D v3 "soft step"):
  - Contacts: 30 Hz, ζ = 10, push-out ≤ 3 m/s, linear slop 5 mm.
  - Joints: 60 Hz, ζ = 2. P1 may raise ζ to 5 against test 16 and must record the change.
  - 2 friction rows per contact point; fixed iteration counts.
- **Order.** Constraints are sorted by (pair, feature), islands by their smallest EntityId. Islands with more than 1,024 constraints use a deterministic greedy graph colouring at every thread count.
- **Passive joints:**
  - revolute: free bearing or hinge, with limits and brake torque;
  - prismatic;
  - spherical: towbar, coupling;
  - distance: rope with min/max length and spring; a winch is a length motor with rated force;
  - wheel.

  A motor is a target speed with a maximum force or torque; above it, it slips.
- **Wheel** (no wheel bodies):
  - 1–3 suspension rays; spring tuned to the sprung mass (2 Hz, ζ = 0.5, travel 0.3 m).
  - Longitudinal and lateral rows, bounded by μ × the normal impulse of the same substep.
  - Drive torque min(P/ω, grip) from the shaft message; rolling resistance 0.015.
  - The reaction acts on the body that was hit.

**Prescribed motion**
```rust
pub struct Motion {
    pub id: MotionId, pub child: GridId, pub parent: GridId,   // parent: body grid or construct grid
    pub at_t: RelativeTransform, pub at_t1: RelativeTransform,  // child -> parent, from integer joint state
    pub twist: Twist,                                           // analytic v and ω relative to the parent
    pub capacity: f64, pub axis: DVec3,                         // N·m or N along `axis`
    pub riders: bool,
}
pub struct MotionBoard(Vec<Motion>); // sorted by id; published by sites with their state for tick T
```
- **Joint coordinates** are integers owned by sites: angle in 2⁻³² turn, linear position in 1/4096 m, and an increment per tick.
  - They are exactly additive (`advance(n)`).
  - `at_t1` and `twist` are computed from them through `det::sin_cos`, never by differencing poses.
- **Committing a move.** A site commits the next increment only after `swept_clear` succeeds. The query checks the parent body's grids, static grids, and the tick-T poses of other prescribed grids.
- **Rooted on a body grid:**
  - The child is kinematic (infinite mass) and pushes dynamic bodies and characters.
  - A body or character pinned against static geometry blocks it with `MotionBlocked { id, safe }` (arrival T+1; overshoot ≤ 2 increments).
  - Passive joints (ropes, hinges, couplings) may connect dynamic bodies to the child. Their reactions and the contacts on the child are reported as `MotionLoad` about `axis`, exactly as for construct-rooted motion, so a motor feels what hangs on it (owner requirement 2026-11-26: swing carousels with free-hanging blocks must work through real centripetal dynamics; acceptance test 24).
- **Rooted on a construct:**
  - The child joins the parent body. Mass properties include it at its current pose; its tensor is rotated each tick.
  - L_int = Σ (I_child·ω_rel + m·r × v_rel). Its contacts carry its surface velocity.
  - The reaction about `axis` is reported every tick as `MotionLoad`, for the stress model. Above `capacity` for 3 ticks → `MotionBlocked`.
- **Riders:** `riders = false` for grids that rotate about an axis more than 45° from gravity. They push characters but never carry them.
- **Trains and routes.** Train cars (track state in cp-sim) and routed vehicles are prescribed the same way.
- **Docking and welding** merge grids into one body; there is no weld constraint.

**Forces** (each once per tick)
- **Gravity:** the SOI body's potential from cp-universe, at the com. Bodies with a bounding radius > 16 m add the gradient torque from the exact second moment and a finite-difference gradient (3 samples, 1 m apart).
- **Thrust:**
  - Thrusters sharing an axis and throttle group act as one: force plus torque.
  - Mass flow ṁ = F/(Isp·g₀), with Isp per part (default 300 s). Fuel is integer grams in slots.
  - Gyros apply a bounded torque. There is no energy limiter.
- **Aero:**
  - Six drag panels with Newtonian pressure F = −½·ρ·1.05·A·max(0, v_rel·n)²·n at the panel centroid, plus rotational damping from the panel's second moment.
  - Lift comes only from lifting parts: wings, control surfaces, sails, and rudders and keels in water. They merge into coplanar panels and use the prototype polar: C_L = 5.5·α up to 14°, continuous stall to 0 at 90°, C_D = 0.025 + 0.065·C_L² + 1.4·sin²α.
  - Propellers and rotors use the prototype's power-bounded actuator disk with reaction torque; their spin enters L_int.
  - `UniverseView::air_density` supplies kg/m³ as a C¹ function of level altitude through the atmosphere, exactly zero at and above the top.
  - Acceptance test 30 checks the drag panels (owner requirement 2026-12-06: a wool parachute over a wooden basket proves air resistance).
- **Buoyancy:**
  - Each construct caches runs of displacing cells (solid, or sealed air) along the grid axis closest to the water normal.
  - Each run carries a spill level, found by a priority flood through unsealed faces from outside water. An open hull therefore floats until water tops the gunwale, and a hole below the waterline floods.
  - Each tick, a water plane fitted to ≤ 9 `FluidSampler` samples clips every run. That gives the exact volume, centroid and righting moment.
  - Water drag uses the panels with water density and the sampled current.
- **Balloons:** gas pockets. Lift ρ_air·V·g acts at the pocket centroid; the gas temperature follows the prototype's heat model (exact exponential).
- **Wind:** `WindField::sample(scene, point, tick)` at panels and parts; deterministic. A tornado is a Rankine vortex with updraft on a seeded track. On a supported body the horizontal wind force is capped at 0.5 × weight. Anchored bodies are immune.
- **Fluids:** `FluidSampler::sample(scene, point) -> Option<FluidSample { surface, normal, velocity, density }>`. Until the E7 fluid channel arrives, it reads FLUID cells (fill heights, flow from levels). Coupling is one-way.
- **Derived-data jobs** compute outside air, spill levels, gas pockets and connectivity after edits. Spill levels are recomputed when the tilt to the water normal changes by more than 5° or the waterline by more than 0.25 m.
  - Jobs are pure functions of saved state and commit exactly at issue tick + 4. A late job is waited for.
  - An edit to an input grid re-issues the job in that tick.

**Characters and items**
- **Controller:** kinematic, not a solver body.
  - `character_step(state, def, input, kit, view)` runs per character and tick, in the parallel phase. It is a pure function of the tick-T state, the character's `CharacterDef`, the `Character` command with arrival T, and `WorldView`.
  - `CharacterDef` is a plain `cp_core` type. cp-content builds the player's from `player.toml` and one per animal species from its species file, with the same keys; `Registry::characters()` lists them and `content_hash` covers them. cp-physics reads them as the plain table `WorldView::characters`, indexed by the def id in the character's state. Below, `section.key` is followed by the player default. No size, speed or threshold is a code constant.
  - Abilities (`abilities.*`): jump, sprint, mantle, vault, hang, climb, swim. All true for players; a species file that omits them gets false.
  - Characters never collide with characters or items.
- **Body.**
  - An axis-aligned box in the character's reference grid: the grid it stands on or last stood on, otherwise the SOI body's grid. State is f64 in that grid's coordinates.
  - Collision uses `BlockPhysics::boxes`, including the part above the cell.
  - Footprint `body.width_m` 0.5 m, square. Heights: `body.stand_m` 1.70 m, `body.crouch_m` 1.25 m, `body.prone_m` 0.75 m.
  - Up U is one of the six grid directions, D = −U. The foot point is the centre of the box's D face. The feet cube is the cube of edge `body.width_m` standing on the foot point; it lies inside every posture box.
  - Posture: the requested posture if its box fits, else the next lower one that fits; it rises as soon as the requested box fits. A posture change keeps the foot point (swimming: see there).
  - Eye (simulated; the camera and the reach origin): foot point + up_p × the eye height (`body.eye_stand_m` 1.55, `body.eye_crouch_m` 1.10, `body.eye_prone_m` 0.60 m) of the highest posture ≤ requested whose box fits at the current pose, re-evaluated every tick, maneuvers included. A segment cast from the centre of the box's U face to that point stops the eye at the skin before the first collision box, so it never lies inside a block. up_p is defined under Lean; cp-app eases the drawn camera over `view.step_ease_s`.
- **Kit** (from cp-sim with each command): worn gear mass m_gear (suit and backpack modules included), carried mass m_carry (a heavy object in both arms), `assist_kg`, a traction floor τ_min (default 0), a swim factor (default 1), ability bits.
  - m_tot = `body.mass_kg` 80 kg + m_gear + m_carry.
  - Load factor λ = min(`load.lambda_max` 1.5, (m + max(m_gear − assist_kg, f)) / (m + f)), with m = `body.mass_kg` and f = `load.free_kg` 10 kg. Inventory has no mass.
  - m_carry > 0 forbids sprint, jump, mantle, hang and climb and sets the gait to `move.carry`.
- **Apparent gravity:** g_app = g(x) − a_com of the reference grid's body, sampled at the feet-cube centre, averaged over 6 ticks and limited to 3 g; no rotational terms. g = ‖g_app‖. When the reference grid changes, the 6 samples are carried into the new grid's axes through `BodyFrame`.
  - Near regime (default): the character falls along D with g. Tangential parts are ignored, so cube-edge bands and accelerating carriers never push characters sideways.
  - Far regime: airborne, and either ‖v‖ > `air.far_speed` 50 m/s or nothing may collide within `air.far_height_m` 64 m along D: `region_may_collide` over the footprint's column is false (it never generates) and no construct AABB meets the column. The full g_app plus the body scene's Coriolis and centrifugal terms act, with KDK and drag, as for bodies. U changes only by rule (b), without turning v. Returning to the near regime keeps v.
- **Feel factors** (`det::powf`; s = g_f / `feel.g_ref` 9.81 m/s²). g_f is the SOI body's surface gravity (`BodyDef.surface_gravity`) while the reference grid is that body's grid, else g. Feel is therefore the same on a body's faces, edges and corners.
  - f_jump = s^−`feel.jump_exp` (0.6);
  - f_grip = max(`feel.grip_floor` 0.25, s^`feel.grip_exp` (0.5));
  - f_air = s^`feel.air_exp` (0.75);
  - f_speed = clamp(s^`feel.speed_exp` (0.15), `feel.speed_min` 0.70, `feel.speed_max` 1.05);
  - f_time = s^`feel.time_exp` (0.25) · √λ.

  They shape only the character's own push-offs, grip and maneuver times. Jump speeds, falls and items use the local g.
- **Changing U.** q is the position relative to the body centre; dominance compares |q·a| exactly, ties as `Face::from_dominant_axis`. Every change of U turns the look with the character: by the quarter turn about U_old × U_new (a half turn about the face frame's a axis for opposite axes; at an attach, the rotation from the transferred up to the new U). The camera therefore stays continuous while up_p eases. U changes only by these rules:
  - **(a) Crest roll** (SOI body grid; grounded; not held by the crouch guard). A tangential move along axis V takes the foot point across, or starts with it beyond, the lip c where its support ends and the support box's face with normal V is exposed.
    - Condition: q·V ≥ |q·U| at c (V points outwards and dominates), and the requested posture (else a lower one) fits with the foot point at c + skin along V and up V.
    - Then the move stops at c; U ← V; v, the look and the rest of the move turn by the quarter turn about U_old × V. The turn is a signed axis permutation, so it is exact. There is no airborne tick.
    - Otherwise the lip is an ordinary ledge and rule (b) applies after the character leaves it.
    - At most 2 rolls per tick (corners).
  - **(b) Air flip** (SOI body grid; airborne, swimming or in the far regime). G is the dominant signed axis of q at the feet-cube centre. Conditions:
    - q·G − |q·U| ≥ `edge.flip_m` 1.0 m;
    - a footprint cast along D and a cast of the re-oriented box along G, both over `edge.keep_m` 3 m, hit nothing;
    - a posture fits on the feet cube along G.

    Then the box shrinks to the feet cube, U ← G, the box regrows to the highest posture ≤ requested that fits, v and the look turn by the quarter turn (in the far regime v is kept), and `crest` becomes none. The feet cube is invariant, so a flip cannot jam. Floors within 3 m and enclosures never flip.
  - **(c) Wall rule** (any grid, grounded): when −g_app has been more than `edge.wall_deg` 60° from U for `edge.wall_ticks` 10 ticks and a posture fits on the feet cube along the axis closest to −g_app, U becomes that axis through the feet cube; v is not turned. On a construct grid it runs before the riding angle detach. A floor built past a cube edge of Home stays walkable for about 64 m (Kiesel 8.6 m); the wall stop keeps every gait off the rest, so (c) sheds only characters that jump beyond the line or whose carrier tilts.
  - **(d)** On a construct grid U is set at attach to the axis closest to −g_app and then changes only by (c). When floating ends, on respawn and on teleport, U is the axis closest to −g_app.
  - Pure angular hysteresis is not allowed near ground: the field turns 1/edge_rounding rad per metre (0.24°/m on Home, 1.78°/m on Kiesel), so 3° would let a character fall 12.6 m down the next face of Home.
  - Simulated in 2D with these rules: every jump over a crest flips once and lands ≤ 4.2 m (Home) or ≤ 14.6 m (Kiesel) down the next face at ≤ 4.6 m/s (Home), 4.8 m/s (Ignis), 2.4 m/s (Kiesel); a loping sprint crosses by one roll or one flip and lands at ≤ 2.7 m/s; a 10 m drop along the diagonal flips 7 times; a character shed by (c) on a floor 64 m past a crest of Home falls 65 m beside the floor and lands at 26 m/s, hence the wall stop.
- **Lean** (up_p, part of the state; eye, camera and drawn body follow it).
  - While grounded with q·V ≥ |q·U| − `edge.lean_m` for a tangent axis V, one crest search finds the lips of the support that satisfy the condition of (a) within L = `edge.lean_m` 3.0 m of the foot point. The nearest is stored as `crest` (axes U_c, V_c, lip line in 1/16 m). Airborne, `crest` is kept while the foot point is within L of the line and until an air flip; otherwise it is none.
  - d = (p − c)·V_c − (p − c)·U_c at the foot point: the surface distance from the lip, negative before it.
  - Target: with a crest, |d| < L/2 and U ∈ {U_c, V_c}: cos β·U_c + sin β·V_c (`det::sin_cos`), β = 90°·S(clamp(d/L + ½, 0, 1)), S(x) = x²·(3 − 2x). Otherwise U.
  - up_p turns towards the target by at most `edge.turn_deg_tick` 4° per tick.
  - Results: a walk at 4 m/s leans 90° over 0.75 s (peak 180°/s); a character standing on the lip keeps 45°; an air flip is followed within 23 ticks and never nods the camera back.
- **Input** (`PhysicsCommand::Character`, quantized): move 2 × i8/127; yaw u16 and pitch i16 in 2⁻¹⁶ turn, absolute, in the right-handed frame (a, b) of U's face (the §2.3 texturing frame, a × b = U), with the U face (3 bits) and the reference grid they were composed in; buttons jump, sprint, crouch, prone, gear action; the kit.
  - If the composed-in frame differs from the host's at T, the host converts the look through the quarter turns or `BodyFrame` between them.
  - Pitch stays within ±89°. A quarter-turn change of U keeps the pitch and adds whole quarter turns (multiples of 16,384) to the yaw.
- **Locomotion** (Δt = 1/60 s; v relative to the support, v = v_u·U + v_t):
  - **Wish.** w = m·v_max; m is the move input turned into the tangent plane by yaw (‖m‖ ≤ 1).
    - v_max = f_speed · f_wade · base. base: `move.run` 4.0 m/s; `move.sprint` 6.5 m/s (sprint held, standing, m within `move.sprint_cone_deg` 45° of yaw); `move.crouch` 1.6; `move.prone` 1.0; `move.carry` 2.6.
    - f_wade = 1 − `move.wade` 0.6·i; i is the fraction of `body.stand_m` under a fluid surface.
  - **Air and wind.** u = `WindField::sample` at the box centre, relative to the reference grid; k = ½·ρ·cda/m_tot with cda = `body.cda_m2` 0.6 m² (× `body.cda_low` 0.6 crouched or prone) and ρ from cp-universe (0 when airless). This is the only aerodynamic force.
    - Airborne (Air, Far and Float modes), after gravity: v ← u + (v − u)/(1 + k·‖v − u‖·Δt).
    - Grounded: no implicit drag. Before the ground step v_t gains the tangential part of k·‖u − v‖·(u − v)·Δt, its magnitude capped at `wind.ground_cap` 0.5·g·Δt. The part along U acts only where it exceeds g, and then lifts the character off.
  - **Ground** (supported along D). Δ = w − v_t, split into Δ_∥ along v̂ = v_t/‖v_t‖ (along w when v_t = 0) and the rest Δ_⊥. Each part moves by at most a·Δt:
    - speeding up (Δ_∥ > 0): a = `move.accel` 16 m/s², or `move.sprint_accel` 5 m/s² once a step at `move.accel` would take ‖v_t‖ above `move.run`·f_speed; both × f_grip·max(τ, `move.start_traction` 0.25);
    - slowing (Δ_∥ < 0): a = `move.brake` 24 m/s² × f_grip·τ;
    - Δ_⊥: a = `move.accel` × f_grip·τ.
    - τ = max(τ_min, traction/100) of the support block (`BlockPhysics::traction`: default 100, ice 5).
  - **Air.** With ‖w‖ > 0: v_t moves towards w by at most `move.air_accel` 3.0 m/s²·f_air·Δt, but ‖v_t‖ never rises above max(its value before the step, ‖w‖). Without input v_t is unchanged. Then v_u −= g·Δt.
  - **Lope.** While sprinting with g_f < `lope.below` 4.5 m/s²: after `lope.contact_ticks` 6 grounded ticks, v_u = √(2·g·`lope.apex_m` (0.20 m)).
  - **Position.** p += ½·(v_old + v_new)·Δt, exact for constant acceleration; then the sweeps.
  - **Jump** (ability). Triggered by a jump press while grounded, within `jump.coyote_ticks` 6 ticks after leaving support without a jump, or at landing within `jump.buffer_ticks` 6 ticks after a press.
    - v_u = (1 − i)·√(2·g·h_j), h_j = min(`jump.apex_cap_m` 4.0, `jump.apex_m` 0.5·f_jump)/λ. v_t is kept; there is no other boost.
    - Releasing jump while v_u > `jump.cut` 0.5 × the launch speed sets v_u to that value, once per jump.
    - No jump while prone or with i ≥ `jump.max_immersion` 0.5; a jump press then starts only maneuvers.
  - Results on Home (closed form): run reached in 15 ticks, stop in 10 ticks over 0.33 m; sprint 30 ticks later, back to run in 7 ticks, stop over 0.88 m; at sprint speed the velocity turns at 141°/s; apex 0.50 m, 0.64 s airborne; on ice run in 1.0 s, stop over 6.7 m.
- **Sweeps** (every tick, every mode):
  - Order: along D first, then the larger, then the smaller tangential component. Skin 1 mm. Each is an exact interval clip against every box of every swept cell.
  - Step-up ≤ `move.step_m` 9/16 m, grounded, no input: up, forward, down.
  - Corner assist: a tangential sweep stopped before `move.corner_trigger` 0.5 of its length may shift the box along the other tangent axis by ≤ `move.corner_m` 0.15 m at ≤ `move.corner_speed` 2.0 m/s when the shift frees it.
  - Auto-duck: a tangential sweep that the crouch box could make and the standing box cannot is made crouched; the requested posture stays standing. Prone is entered only on request.
  - Crouch guard (grounded, crouch or prone requested): no tangential move takes the foot point more than `guard.lean_m` 0.20 m past a lip without support within step_m below; the component along the lip is kept. It also holds at lips that would roll.
  - Walk guard (`guard.walk` true; grounded, standing requested, not sprinting, no jump pressed within the coyote time): the foot point does not leave support where a footprint cast along D finds neither support nor fluid ≥ `fall.water_depth_m` deep within min(`fall.soft`²/(2·g), `guard.walk_max_m` 16 m). A lip that would roll counts as support. Home: 2.15 m.
  - Wall stop (grounded, every gait): no tangential move takes the foot point onto support where the field at the new foot point, g(x) − a_com, is more than `edge.wall_deg` from −U; the component along the boundary is kept. Home: about 64 m out on a floor built past a crest (Kiesel 8.6 m); unbuilt terrain stays below 55°.
  - Bound per tick: ≤ 10 axis sweeps (3, step-up 3, corner assist 1, rolls 2, flip 1), 1 ledge or lower probe, 1 crest search, 2 guard casts, 2 flip casts, 1 far test, 1 fluid-depth cast, 2 posture fits, 1 eye cast, 2 field samples.
- **Maneuvers** (ability mantle) are kinematic paths: pure functions of their start values and the tick count.
  - Paths are swept with the prone box every tick. A blocked tick aborts to the last free pose with v = 0, airborne.
  - Duration N(h) = round(60·f_time·(`mantle.base_s` 0.15 + `mantle.per_m_s` 0.20·h + t_g)) ticks; t_g = `mantle.grab_s` 0.25 when started airborne or from a hang, else 0. Home: 1 m in 21 ticks, 1.5 m in 27.
  - **Ledge probe.** Runs on a jump press, and each tick while jump is held airborne with −`hang.catch_speed` (6.0 m/s) ≤ v_u ≤ `mantle.probe_vu_max` 1.0 m/s.
    - Direction p: the tangent axis closest to w, or to yaw if ‖m‖ < `mantle.dir_input_min` 0.3. Region: `mantle.probe_m` 0.6 m in front of the box face along p, across the box width.
    - The ledge is the lowest top of a collision box in the region, at height h above the foot point. A hit needs h ∈ (step_m, `mantle.max_m` 25/16 m] when grounded or wading; h ∈ (step_m, `mantle.hands_m` 1.90 m] when airborne or hanging; when swimming, a top 0 < top − surface ≤ `swim.exit_m` 1.0 m above the fluid surface (h is still measured from the foot point: a 1.0 m quay is h = 2.40 m).
    - Target: the foot point on that top, `mantle.inset_m` 0.30 m past the lip along p, with the prone box free.
    - A hit on a grounded or swimming jump press starts a mantle instead of a jump.
  - **Mantle.** Rise along U to h + skin during the first `mantle.rise_fraction` 0.6 of N(h), then move to the target; each part follows a smoothstep. End posture: the highest ≤ requested that fits. Exit: v_t = `mantle.exit_keep` 0.5·w if w·p ≥ 0, else 0; v_u = 0. Home: a jump-grab of a 2 m wall pulls up in 43 ticks; out of the water onto a 1.0 m quay in 38.
  - **Running mantle.** If ‖v_t‖ ≥ `mantle.run_min_speed` 3.0 m/s at the trigger and h ≤ `mantle.run_max_m` 17/16 m: N × `mantle.run_factor` 0.7, exit v_t = `mantle.run_keep` 0.8·‖v_t,start‖·p. Home: 1 m in 15 ticks.
  - **Vault** (ability). Used when the top is shallower than the inset, the obstacle is ≤ `mantle.vault_depth_m` 0.5 m deep and the box fits beyond it within ±step_m of the start level. Path: rise, over, down, in N(h) + round(60·`mantle.vault_s` 0.15) ticks. Home: a 1.5 m fence with a 0.25 m top in 36.
  - **Lower.** At a lip where the crouch guard holds the character, a jump press with w over the lip, in any posture, starts it when a footprint cast finds support at a depth s ≤ `mantle.hands_m` below the lip: the foot point moves over the lip to `body.width_m`/2 + skin past it and down onto that support in N(s) ticks (t_g = 0), sweeping the prone box; end posture as for a mantle. With no support within hands_m the press enters a hang instead. Home: 1 m in 21 ticks.
  - **Hang** (ability). Pose: box against the wall, foot point hands_m below the top, v = 0, no gravity; the lip's grid is the support.
    - Entry: from a guard-held lip without support within hands_m (a path of N(hands_m) ticks, t_g = 0); or an airborne ledge probe hit whose target is not free or with crouch held.
    - Tangent input along the lip moves at `hang.shimmy` 1.0 m/s while the lip continues and the box fits. Jump pulls up (a mantle with h = hands_m; Home 47 ticks). A new crouch press lets go.
  - **Under-build lift.** A receipt that puts collision boxes into the lowest `mantle.lift_max_m` 17/16 m of a grounded character's box moves it in that tick along U onto the new top + skin, with v_u = 0, if its box fits there; otherwise the push-out rule applies. Only the drawn camera eases. cp-sim refuses a player's own placement of collision boxes into that player's box; DECK cells are exempt.
  - **Auto-mantle** is a cp-app input option. It presses jump when the ledge probe along the wish finds a ledge ≤ `mantle.auto_max_m` 17/16 m while ‖v_t‖ ≥ `mantle.run_min_speed` (a running mantle), or after w has pushed against such a ledge for `mantle.auto_ticks` 9 ticks. The simulation sees only the jump.
- **Climbing** (ability). Starts when the box touches (≤ `climb.touch_m` 0.05 m) or overlaps a CLIMBABLE cell and w points toward it or jump is held. No gravity.
  - Toward it or jump held: up at `climb.up` 2.0 m/s. Away: down at `climb.down` 2.5 m/s. Crouch: slide at `climb.slide` 4.0 m/s. No input: hold. Along the surface `climb.side` 1.2 m/s. All × f_speed.
  - A jump press with w away pushes off: v_t = `climb.push_off` 2.0 m/s, v_u = `climb.push_off_up` 0.5·√(2·g·h_j). Leaving the top starts a mantle. A downward climb that reaches support ends in Ground mode; leaving every CLIMBABLE cell ends it in Air mode.
  - DECK: the top face of a DECK cell supports characters and items in Ground or Air mode whose foot point was at or above it at T; in Climb mode, and in the tick a crouch starts climbing down, DECK tops are ignored. The cell has no other collision for them. Crouch on a DECK above a CLIMBABLE cell starts climbing down.
- **Swimming** (ability). Starts at i ≥ `swim.enter` 0.8 (1.36 m of water) and ends at i < `swim.leave` 0.7. g is ignored.
  - On entry Landed is emitted (Landing); then v_u relative to the fluid × `swim.entry_keep` 0.4.
  - With input, v approaches w₃ + u_fluid at `swim.accel` 4.0 m/s²; w₃ is the move input turned by yaw and pitch × `swim.speed` 1.8 m/s (`swim.sprint` 2.6 m/s) × the kit's swim factor. Without input, v approaches u_fluid at `swim.brake` 3.0 m/s².
  - Jump or crouch held adds ±`swim.vertical` 1.6 m/s along U. Without vertical input near the surface, v_u approaches clamp(`swim.surface_gain` 4 s⁻¹·(target − eye), ±`swim.surface_speed` 1.0 m/s); the target is `swim.eye_above_m` 0.15 m above the surface.
  - Box: standing at the surface, prone when the eye is ≥ `swim.prone_depth_m` 0.3 m below it. A switch moves the foot point so that the eye point stays, if the new box fits there. Without the ability a character wades and sinks.
- **Floating** (P4). Starts at g < `float.enter` 0.5 m/s², ends at g > `float.leave` 0.6 m/s². No gravity; drag as above; U and the box are kept.
  - Push-off: touching a collision box (≤ `float.touch_m` 0.05 m) with the 3D wish (yaw and pitch) pointing away from it (cosine ≥ `float.push_cos` 0.3) adds up to `float.push` 2.5 m/s along the wish, at most once per `float.push_ticks` 30 ticks of contact.
  - Grab: crouch held while touching a CLIMBABLE cell brakes the relative velocity to 0 at `float.grab_brake` 6 m/s²; movement along it at `float.rail` 1.0 m/s.
- **Landing.** Emitted at the tick support along D is regained outside swimming, and at the tick swimming starts (floating: at a contact that removes speed along its normal).
  - v_i is the speed along D at contact, relative to the support or the fluid: √(v_old² + 2·a·s_c), with a = (v_new − v_old)/Δt and s_c the distance moved along D before the contact; at a swim entry, v_u before `swim.entry_keep`.
  - Bands; every threshold × `fall.water_factor` 2.0 at a swim entry into fluid ≥ `fall.water_depth_m` 1.5 m deep (a footprint cast from the surface):
    - v_i ≤ `fall.soft` 6.5 m/s: no effect;
    - v_i ≤ `fall.roll` 12.0 m/s: roll for `fall.roll_s` 0.25 s, with v_max × `fall.roll_speed` 0.6 and no jump;
    - v_i < `fall.fatal` 20.0 m/s: hurt, severity (v_i − roll)/(fatal − roll);
    - otherwise fatal.
  - Emitted as `Landed { id, speed, band }`. cp-sim owns health, death and respawn. Respawn and teleport set the pose and v = 0, choose U by (d) and clear maneuvers.
  - Home with air: soft to 2.18 m, roll to 7.60 m, fatal from 22.6 m; into deep water soft to 9.0 m, fatal from 151 m.
- **Riding:**
  - A character attaches to a grid after `riding.attach_ticks` 2 ticks of support on it.
  - It detaches after `riding.detach_ticks` 30 ticks unsupported outside the grid's AABB + `riding.detach_margin_m` 2 m, or when g_app has been more than `riding.detach_angle_deg` 60° from D for `riding.detach_angle_ticks` 10 ticks and rule (c), which runs first, finds no posture that fits.
  - Pose, velocity, look, up_p and the g_app samples transfer exactly through `BodyFrame`, with no impulse. Jumps stay in the reference frame. Maneuver paths run in their support's grid.
  - Seats fix the character in the seat's grid. Dismounting box-casts 6 candidate places in that grid (stand, else crouch, else prone); relative velocity is 0.
  - `riding.centrifugal` in `player.toml` (default 0) scales a horizontal centrifugal acceleration ω²·r of a rotating reference grid, opposed by the character's ground friction: 0 keeps standing characters carried, 1 is physical. Seated characters always move with their seat, so a seat on a swinging chair swings out with it.
- **One-way coupling:**
  - The character's weight (m_tot × g) acts at its foot point; while hanging, at the lip.
  - Walking into a body under `coupling.push_mass_kg` 2,000 kg pushes it with at most `coupling.push_n` 300 N.
  - Towline (P2): a rope from a point `coupling.rope_height_m` 1.0 m above the foot point to a dynamic body pulls with at most `coupling.pull_n` 400 N. While it is at that force, the character's speed away from the anchor is limited to the anchor's speed at T. On a prescribed grid the pull enters that motion's `MotionLoad`.
  - Other grids that overlap the character push it out along admissible normals at ≤ `coupling.push_out` 3 m/s. A crushed character moves to the nearest free cell within `coupling.crush_search_m` 3 m (by distance, then +U first, then axis order).
- **Items** are 0.25 m boxes with the same sweeps, air drag and unscaled g. They follow rule (b) and the DECK rule and have no maneuvers. They fall asleep after 10 grounded ticks; on moving grids they become passengers.
- **Animals** use this controller with their own `CharacterDef`, driven by AI commands through the same input. Width 0.25–2.0 m, height 0.25–3.0 m; the feet cube has edge min(width, height). With default abilities a 1 m fence holds them on every body.
- **Gear.** E8 provides the kit only. Gear that adds a mode (glider, grapple, jet, magnet boots, thrusters) is specified with its game step and must stay within the bound per tick.
- **State** (saved; hashed in fixed order): def id, reference grid, U, foot point, v, look (yaw, pitch), up_p, `crest`, posture, mode (Ground, Air, Far, Mantle, Vault, Lower, Hang, Climb, Swim, Float, Seat) with its tick counter and fixed path values, the previous tick's buttons, coyote, buffer, cut, lope and wall counters, roll-landing ticks, the riding attach, detach and angle counters, the float contact counter, the 6 g_app samples, support, kit. There is no 20 Hz phase.
- **Reach** (cp-sim): `reach.build_m` 4.0 m and `reach.use_m` 3.0 m from the simulated eye; the host accepts `reach.tolerance_m` 0.25 m more.
- **Presentation** (cp-app, not simulated; `view.*`): vertical FOV 60°, never changed by movement (FOV changes cut TAA); the camera eases over 0.1 s after steps, posture changes and lifts; landing dip 0.02 m per m/s, at most 0.2 m, recovering over 0.3 s; step bob ≤ 0.03 m, can be turned off; third person 3.0 m behind, shortened by a sphere cast. Engine test cameras keep their 1.7 m eye as rendering references.

**Routes** (P3)
- Owned by cp-sim: a deterministic function tick → pose in a body frame. Segments are cubic Hermite curves; coasts are conics.
- A route is either recorded from a piloted run, or compiled from waypoints with the vehicle's point-mass model (duration, fuel, feasibility; recompiled on edit).
- Near and far, the vehicle is prescribed. A failed `swept_clear` holds it and raises `RouteBlocked`.
- When a player takes the controls, the vehicle becomes Active at a tick boundary with the route's analytic velocity.

**Determinism, saves, co-op**
- **Determinism:** §2.5 applies, plus:
  - f64 and scalar glam types only. glam's vector `min`, `max`, `clamp`, `min_element` and `max_element` are disallowed because they call `f64::min`/`max`.
  - Fixed iteration counts; the sorted orders defined above.
  - Jobs write disjoint slots, and results are applied in key order. No float atomics.
- **Save section `physics`** holds everything the next tick reads: bodies with stage and counters, manifolds with impulses, joints, characters with their mode, counters, look and lean (Characters and items, State), items, the timer wheel, and pending job inputs. Persist scene and frame body references (including the rails centre) through the save's key-sorted `BodyTable`. Restore current scene before the next SOI query. Rails use the 64-byte `Conic` encoding (`UNIVERSUM.md` §3.4).
- **State hash:** `state_hash()` (fixed field order, little-endian) is compared every 60 ticks in tests and in co-op diagnostics.
- **Co-op**, as in §6 cp-net: the host is authoritative. A client predicts its own character (a pure function of snapshot and inputs) and the construct it pilots, with rollback of up to 8 ticks and 100 ms correction blending.

**Threading**
- The sim thread plus at most 3 `Critical` workers.
- In parallel: forces per body, narrowphase per pair, solve per island (largest first), characters, derived-data jobs.
- Serial: receipts, broadphase, island building, stages, events.
- Work packets own their data: `VoxelSnapshot` clones; island state is moved in and out. `JobSystem::par_for` is not used per tick, because it starts threads on every call.

**Interface**
`UniverseView` is the trait in `UNIVERSUM.md` §4.3. cp-sim constructs one `TickUniverse` per tick and shares its frame slice through `WorldView.universe`. P4 publishes rails entries on `PoseBoard` as scene and stage `Rails(conic)`. A consumer evaluates the requested tick on demand, so publishing the board costs no per-tick evaluation of the 2,000 rails poses in B5.
```rust
impl PhysicsWorld {
    pub fn new(config: PhysicsConfig) -> Self;
    pub fn apply(&mut self, view: &WorldView, commands: &[PhysicsCommand]);          // sorted
    pub fn apply_receipts(&mut self, view: &WorldView, receipts: &[EditReceipt]) -> Vec<PhysicsEvent>;
    pub fn step(&mut self, view: &WorldView, jobs: &JobSpawner) -> StepOutput;        // events, messages
    pub fn poses(&self) -> &PoseBoard;        // scene + T/T+1 poses, or a lazy rails entry (P4)
    pub fn residency(&self) -> &[SimAnchor];  // level-0 boxes for cp-stream: swept AABB over 2 s + 32 m
    pub fn report(&self, body: EntityId) -> Option<BuildReport>; // mass, com, inertia, buoyancy centre,
                                              // draft, lift and drag centres, drag panel areas,
                                              // thrust/weight, Δv
    pub fn write_section(&self, bodies: &BodyTable, out: &mut Vec<u8>) -> Result<(), PhysicsError>;
    pub fn read_section(bytes: &[u8], bodies: &BodyTable) -> Result<Self, PhysicsError>;
    pub fn state_hash(&self) -> u64;
}
pub struct WorldView<'a> {
    pub tick: Tick, pub voxels: &'a VoxelSnapshot, pub tables: &'a [BlockPhysics],
    pub universe: &'a dyn UniverseView, pub motions: &'a MotionBoard,
    pub wind: &'a dyn WindField, pub fluid: &'a dyn FluidSampler,
    pub characters: &'a [CharacterDef],   // by def id, from Registry::characters()
}
pub fn swept_clear(view: &WorldView, motion: &Motion, to: &RelativeTransform) -> Result<(), Blocked>;
pub fn raycast(view: &WorldView, world: &PhysicsWorld, scene: FrameId, ray: DRay, filter: HitFilter)
    -> Option<Hit>;
// PhysicsCommand: Spawn, Assemble, Disassemble, Dock, Undock, Control, Drive, MassSlot, Character,
//                 Seat, Anchor, TakeControl
// PhysicsEvent:   Impact, Landed, MotionBlocked, MotionLoad, StageChanged, SoiChanged, Split,
//                 Quarantined, RouteBlocked
```

**Budgets** (release build, 9600X, sim thread + 3 workers, nothing else running)
| Scene | Content | Target |
|---|---|---|
| B1 harbour | 300 awake constructs of 500 blocks, one ship of 20,000 blocks, ≈ 1,500 contact points, 200 items, 4 characters; 10,000 asleep, 2,000 on rails, 1,000 prescribed | ≤ 2.5 ms wall P99, no tick > 4 ms, ≤ 6 ms CPU |
| B2 | 100 awake vehicles of 500 blocks in ground contact | ≤ 3 ms on 1 thread, ≤ 1 ms on 4 |
| B3 | two hulls of 20,000 blocks with 100 m² of contact; two of 50,000 blocks with 400 m² | contact generation ≤ 0.2 ms and ≤ 0.5 ms, 1 thread |
| B4 | pile of 1,000 crates | ≤ 3 ms at peak, all asleep within 10 s |
| B5 | 10,000 asleep, 2,000 on rails, 1,000 in free flight | ≤ 0.4 ms; ≤ 5 ns per asleep body |
| B6 | one character; descent from orbit to the ground at 300 m/s, then 60 s of random traversal across a cube edge on block terrain | ≤ 20 µs per tick, ≤ 5 µs median on the ground; counter "physics waited for generation" = 0 |
| B7 | 4 players and 64 animals walking on block terrain | ≤ 0.3 ms per tick P99 on 1 thread |

**Acceptance tests**
- Every test drives `PhysicsWorld::step` (from E8 on also `Sim::tick`) on real snapshots, from scenario files that `cpe physics-lab` replays. There are no test-only code paths.
- Gravity is a uniform 9.81 m/s² unless stated otherwise.

| # | Test | Target | Gate |
|---|---|---|---|
| 1 | Seam slide: 8×1×4 m hull, μ = 0, at 5 and 20 m/s across ≥ 100 block and chunk seams, yaw 0°, 17°, 30° and 45°, started 1 mm sunk | speed loss < 0.5 %; normal speed < 0.01 m/s; yaw drift < 0.1° | P1 |
| 2 | As test 1, with μ = 0.5 from 10 m/s | stops after 10.2 m ± 2 %; normal impulse per tick within ±5 % of m·g·Δt | P1 |
| 3 | Crate on a 20° slope, μ = 0.5 | creeps < 1 cm per minute | P1 |
| 4 | 10-crate column; 15-box pyramid; mass ratios 1:20, 1:100 and 1:1,000; 1 kg on a 10⁷ kg station | drift < 1 cm in 60 s; asleep within 2 s; jitter < 1 mm/s | P1 |
| 5 | Narrowphase against a brute-force enumeration of all feature pairs under the same admissibility rule, 100,000 random poses, partial blocks included | identical contact sets; separations within 1e-9 m; covered faces never emit | P1 |
| 6 | Bodies of 1 m and 5 m at 1,000 m/s against a 1-block wall, 1,000 random angles each | no pass-through | P1 |
| 7 | 5,000-block construct dropped obliquely from 200 m | after contact never faster than 2 × impact speed; at rest within 5 s; penetration < 0.5 m; no NaN | P1 |
| 8 | Mass sums after random edits, cargo and fuel changes, compared with full recomputation | identical integers; bit-identical f64 properties | P1 |
| 9 | 10 minutes of B1 with 1, 2, 4 and 9 workers, dev and release builds, save and resume at tick 18,000 | identical state hash every tick | P1 (B1 grows with P2–P4) |
| 10 | Gravity port: −∇Φ against central differences, across all cube edges and corners | agreement < 1e-6 relative; no jump > 1e-9 relative | P1 |
| 11 | Locomotion: 1,000 scripted input runs on flat ground and on random block terrain with partial blocks, at g = 1.62, 3.7, 4.0, 6.0, 7.0, 9.0, 9.81 and 10.5 m/s², airless and with ρ = 1.225 kg/m³, gear 0–40 kg, traction 5–150, still air and wind of 0–40 m/s, against a slow reference controller (same formulas; brute force over every box within 8 m and in the columns of the guard casts; `region_may_collide` for the far test; no caches) | identical state every tick; airless jump apex within g·Δt²/8 + 1e-9 m of h_j (Home 0.500 m, Kiesel bare 1.473 m); rest → run and run → rest within 1 tick and 1 cm of the closed form (Home 15 and 10 ticks, 0.33 m; Kiesel 29 and 19 ticks, 0.48 m; Home ice 60 ticks and 6.67 m); 9/16 m rises taken without input, 10/16 m not; a 1 m ledge mantled in N(1 m) ticks at every g (Home 21, Kiesel bare 13); wind changes a grounded v_t by at most `wind.ground_cap`·g·Δt per tick; airless Landed speed = √(2·g·drop) within 1e-9 relative; Landed bands switch between 6.4/6.6, 11.9/12.1 and 19.9/20.1 m/s | E8 |
| 12 | Cube edges: 10,000 random runs (run, sprint, crouch, prone, jump, mantle, lower, hang) across all 12 edges and 8 corners of Home and Kiesel; 20 % of crests built up with towers of 1–20 m, walls, houses, tunnels, gapped floors and floors 0–80 m past the crest; 2,000 running jumps and 2,000 loping sprints over unbuilt crests on every body; 200 drops of 1–50 m along the diagonal planes | never inside a block; never stuck > 1 s; every run, and every sprint where g_f ≥ `lope.below`, over an unbuilt crest is one roll with no airborne tick and speed kept within 1e-9 relative; a loping sprint crosses by one roll or exactly one air flip with Landed ≤ `fall.soft`; q·U > 0 after every roll; 0 rolls in 1,000 crouch walks along crests; every crest jump has exactly one air flip and Landed ≤ `fall.soft`; no air flip with support within 3 m along D or inside an enclosure; on floors past a crest no walk or run passes the `edge.wall_deg` line, and rule (c) sheds jumpers beyond it, never before; diagonal drops: flips ≤ 2 + path/`edge.flip_m`, impact² ≤ 1.01·2·g_max·(sum of the axis distances fallen); up_p never turns more than 4° per tick and never turns back after an air flip; jump-grab heights at crests and corners equal those at face centres within 1 mm | E8 |
| 13 | Riding: turntable at 32 rpm, r = 5 m, 10 min; 20 jumps on a ship yawing at 0.5 rad/s; 100 seat cycles on a 16 rpm rotor on a ship at 20 m/s; 1,000 random boardings of a yawing ship; 100 mantles and 100 hangs on a deck rolling ±10° at 0.1 Hz; a deck heeled to 70° and back | drift < 1 cm; every landing on deck ± 0.1 m; never inside a block, relative speed < 0.5 m/s; no fall-through; every mantle ends on its ledge ± 1 cm; on the heeled deck rule (c) re-orients standing characters and none detaches while a posture fits | E8 |
| 25 | Traversal thresholds on all eight bodies, bare and with the body's default kit, at a face centre, a crest and a corner: ledges 0–4 m and ceilings 0.5–2.5 m in 1/16 m steps; a 1 × 2 m door approached 100 times within ±40° and up to 0.15 m off-centre; a 1 × 1.5 m gap; a 1 × 1 m tunnel with a bend; a 1 × 1 m window 1 m above the floor in a 1 m thick wall; fences (0.25 m top) and walls of 24/16 m; a 16 m DECK scaffold tower placed from inside; a 20 m ladder; water 0.45 and 2 m deep with a quay 1.0 m above it; 1,000 walks and 1,000 crouch walks towards drops of 1–20 m, also in 1.5 m high caves | step iff h ≤ 9/16 m; grounded mantle iff 9/16 < h ≤ 25/16 m with the prone box free on top; fences vaulted; jump-grab iff the lip is ≤ h_j + 1.90 m above the take-off level: 2 m walls on every body, 3 m walls only on Kiesel, every grab height ≥ 0.20 m from a whole metre and equal at face, crest and corner; each posture passes an opening iff its box + 2 mm fits; door, gap, tunnel and window passed without stopping (the window by a mantle and a drop, or with crouch held by a mantle and a lower); the tower climbed down within 16/(`climb.down`·f_speed) s + 1 s; wading speed = (1 − 0.6·i)·run ± 2 %; rest with the eye 0.15 ± 0.02 m above the surface; quay reached by one mantle from swimming (Home 38 ticks); 0 walk drops deeper than `fall.soft`²/(2g), auto-ducked walks included; 0 crouch drops deeper than 9/16 m; the eye never inside a collision box | E8 |
| 26 | Co-op prediction: 10 min of recorded inputs covering every mode (rolls, flips, mantles, lowers, hangs, ladders, swimming, riding), replayed on a client with 0–8 ticks of rollback and remote edits arriving 1–8 ticks late; commands composed one roll, flip or attach out of date; a client whose `player.toml` differs; save and resume inside every maneuver | predicted state bit-identical to the host's whenever both saw the same inputs and receipts; a stale look converted into the host's frame within one quantum; the differing client refused at join (content hash); state hash identical across save/resume and every 60 ticks | E8 |
| 27 | Animals: `CharacterDef`s of 0.25 × 0.25, 1.0 × 1.5 and 2.0 × 3.0 m (width × height) with mixed ability bits through tests 12 and 25; 10,000 random AI walks in a pen of 1 m fences on Home and Kiesel | never inside a block; never stuck > 1 s; every threshold follows its definition; no animal with default abilities leaves the pen | E8 |
| 14 | Bearings at 0.1–256 rpm and trains on S-curves, 1 h | pose error vs analytic < 1e-9 m; ω error < 1e-9 rad/s every tick; w ≥ 0 | P2 |
| 15 | Free station whose rotor spins up | angular momentum error < 1e-9 relative | P2 |
| 16 | Free 2 t rotor on a 50 t ship pitching ±10° at 0.2 Hz, 10 min; rope holding a static 10 t load | anchor error RMS < 0.5 mm, max < 3 mm; rope stretch < 0.5 % | P2 |
| 17 | Piston pushes a character against a wall; a block is placed into a windmill's swept volume | piston blocked, penetration < 5 cm; bearing blocked in the same tick | P2 |
| 18 | Closed 10×4×3 m hull of 300 kg/m³; holes below and above the waterline; open boat loaded until water reaches the gunwale; top-heavy boat | draft 0.9 m ± 2 cm; floods only through the lower hole; sinks only past the gunwale; capsizes | P2 |
| 19 | 100 kg cart on a 200 t ship rolling ±10° at 0.1 Hz, then at rest | does not tip; jitter < 1 mm/s at rest | P2 |
| 24 | Swing carousel: a prescribed turntable at 2–20 rpm with four 3 m ropes, each holding a free 100 kg block at radius R = 4 m; a loose crate (μ = 0.5) on the deck; spin-up, 10 min steady, stop | steady rope angle θ satisfies tan θ = ω²·(R + L·sin θ)/g within 1 %; the crate slides off once ω²·r > μ·g; the motor's `MotionLoad` includes the rope reactions; after stopping, the blocks swing down and come to rest; no energy gain | P2 |
| 29 | Towline on Home and Kiesel: a 100 kg and a 2 t sled (μ = 0.3) on a 5 m line; a 1 t cart pushed | rope force ≤ 400 N ± 1 %; the 100 kg sled follows at run speed within 5 s; the 2 t sled never moves and the character is never pulled backwards; push ≤ 300 N ± 1 % | P2 |
| 30 | Wool parachute: a hemispherical dome of 1 m blocks of 100 kg/m³ (the scenario's wool; cells whose centre lies 7 m ≤ d < 8 m from the dome centre, upper half, opening down: 352 cells, 35.2 t, 208 m² facing down; no gas emitter) on eight 10 m ropes, taut at release, from the bottom-face centres of the rim cells centred at (±7.5, ±2.5) and (±2.5, ±7.5) m off the dome axis to the four top corners of a basket of 750 kg/m³ blocks (3 × 3 m floor, 1 m perimeter walls: 17 cells, 12.75 t, 9 m² facing down), two ropes per corner; the same basket alone. Each pair is released upright and at rest in the same tick, 40 m apart, wind calm, with a player character on the ground beside the landing points: (a) on Home with the basket floors at altitude 1,000 m over the +Z face centre; (b) on Kiesel (airless) over a point of the +Y face away from its edges whose ground lies below 30 m, with the dome's top below altitude 137.5 m (R/20, uniform field) | Home: the down-facing drag panels hold 208 m² (dome) and 9 m² (basket), and the dome holds no gas pocket; from 5 s after release until its basket floor is 10 m above the surface, each rig's combined-com speed along the local vertical agrees within 1 % with an RK4 reference from rest (h = 1/2,400 s) of dv/dt = g_eff − ½·ρ(a)·1.05·A·v²/m (parachute 217 m² and 47.95 t, basket 9 m² and 12.75 t), with g_eff = ‖∇(Φ − ½·‖Ω × r‖²)‖ and ρ = `UniverseView::air_density`, both at that com; the basket alone lands first with the parachute still ≥ 150 m up (planned: basket 15.1 s and 115.8 m/s, parachute then 305 m up, landing 4.8 s later at 60.1 m/s); after 5 s the line from the basket's com to the dome's com stays within 5° of the local vertical and no rope's attachment distance is more than 1 cm below its length; E = Σ(½·m·v² + ½·ω·I·ω + m·Φ_eff) plus the rope spring energy never rises by more than 1e-9·m·g·1 m per tick. Kiesel: each rig's vertical com speed equals 1.62 m/s²·t within 1e-9 relative at every tick; the two basket floors stay level within 0.1 m and land within one tick of each other; no rope's attachment distance changes by more than 1 mm | P2 |
| 20 | Rails, prescribed motion and routes advanced in event jumps vs tick by tick | identical at sync points | P3 |
| 21 | Flight lab: trimmed glider; airship; propeller test stand | glider stable for 60 s at 30 m/s and recovers from a 20° stall; airship lift = displaced air ± 1 %; propeller static thrust = prototype formula ± 1 % | P3 |
| 22 | Active KDK, 100 orbits in the Kepler region; 1 h through the cube zone; rails, 100 periods; switching active ↔ rails every 100 s for 10 orbits; SOI change Home → Kiesel | ΔE/E < 1e-7; Jacobi constant within 1e-5, no trend; back to start within 1e-6 m; deviation < 1 m; change within ±1 tick, jump < 1 mm and 1 mm/s | P4 |
| 23 | Rocket with Δv = 2·v_esc launched vertically (regression test for the prototype's energy limiter) | leaves the SOI | P4 |
| 28 | Floating: push-offs and handholds in a station at 0 and 0.3 m/s², 10 min; 1,000 transitions through 0.5/0.6 m/s² | never inside a block; push-off Δv ≤ 2.5 m/s, at most one per 30 ticks of contact; momentum unchanged while touching nothing (1e-12 relative); a grab stops within v²/(2·6 m/s²) + 1 cm; U unchanged while floating; U on leaving = the axis closest to −g_app | P4 |

Test 30 shows braking, not floating. A canopy of full 1 m blocks never floats, at any size or density, because its mass grows with its drag area: the dome carries about 170 kg per m² of drag area (the whole parachute 221 kg), and even a weightless canopy over the 12.75 t basket would fall at 29.9 m/s at a = 0. A landing on Home within `fall.soft` (6.5 m/s) needs the whole rig, load included, at ≤ 2.8 kg per m² of drag area, which takes thin cloth parts (partial cells with an overridden `mass_g`) and a light basket. The drag panels must then count the box faces of partial cells, which this contract does not yet define; a cloth-parachute test follows once thin parts are specified. The panels see only the area along the motion, so a flat disc over the same 208 columns brakes as much as the dome and, being lighter, falls slower (48.6 m/s). The scenario brings its own 100 and 750 kg/m³ blocks, as test 18's hull does. The planned Fallschirm gear of characters (SPIELPLAN) is a separate thing.

---

## P1 step 0: physics-facing cp-voxel API

E1 built cp-voxel as specified in ARCHITEKTUR.md §5.1. Before the physics core starts, cp-voxel gains
the following API. Existing E1 signatures keep compiling (new functions or wrappers, never silent
behaviour changes); cp-app and cp-worldgen must still build.

The answer is not "nothing beyond §5.1". Physics needs seven items from E1. Four of them change public signatures or invariants that cp-mesh, cp-stream and cp-save will also consume, so adding them after E1 would break those crates: items 1, 3, 4 and 6. The other three (2, 5, 7) only add API, but P1 starts right after E1 and needs them on day one.

**1. Per-cell level-0 changes in every receipt (breaking)**
```rust
pub struct EditReceipt { pub grid: GridId, pub cells: Vec<CellChange>, /* existing: dirty keys, class changes */ }
pub struct CellChange { pub cell: IVec3, pub before: BlockStateId, pub after: BlockStateId }
```
- `before` and `after` are composite states (base ⊕ override), listed in application order. A revert to `UNCHANGED` reports the base state; `UNCHANGED` itself never appears.
- Consumers:
  - O(1) integer mass sums;
  - waking bodies;
  - collision-cache invalidation;
  - swept-volume re-checks of prescribed motion in the same tick;
  - connectivity and split jobs;
  - later, network sync.
- Test: the list equals a cell-by-cell diff of the composites before and after.

**2. Palette-aware masks, shared with the mesher (additive)**
- `ChunkData::mask_where(&self, table: &[bool]) -> CellMask`
  - `table` is indexed by `BlockStateId` and evaluated once per palette entry.
  - `Uniform` chunks take O(1); a paletted chunk takes ≤ 5 µs.
- `PaddedChunk::mask_where(&self, table: &[bool]) -> PaddedMask` (34³ bits), for exposed faces across chunk borders.
- The binary greedy mesher's opacity columns use the same code.
- Test: equals a per-cell flag test.

**3. One snapshot for all grids (invariant)**
- `VoxelWorld` may stay per grid as the mutable owner. The simulation, however, needs one `VoxelSnapshot` that covers every grid, body and construct alike: a persistent map from `GridId` to grid snapshot.
- It clones in O(1), is `Send + Sync` and immutable, and its results never depend on cache state (generate-on-miss is deterministic).
- Every query takes a `GridId`.

**4. Construct grids (invariant)**
- `EmptySource`: a `BaseSource` that is all air. `classify` returns `Empty`, `subtree_empty` returns true, `fill` writes `AIR`.
- A grid without a generator costs ≤ 1 KB plus its chunk data, so 5,000 grids fit in ≤ 5 MB.
- Queries:
  - `bounds(grid) -> Option<IAabb>`: tight over non-air cells, maintained per edit;
  - `non_air_count(grid)`;
  - `chunks(grid)`: the level-0 keys with non-air cells, in sorted order.
- Negative cell coordinates are supported everywhere.

**5. Atomic cell transfer between grids (additive; may be built on `apply`)**
```rust
pub fn transfer(from: &mut VoxelWorld, to: &mut VoxelWorld, cells: &[IVec3], map: GridMap,
                rotate: &dyn Fn(BlockStateId, Orientation) -> BlockStateId) -> (EditReceipt, EditReceipt);
pub struct GridMap { pub orientation: Orientation, pub offset: IVec3 }
```
- Either both receipts happen or neither does. Cells are handled in a deterministic order.
- Used for contraption assembly and disassembly, construct splits and grid merges.
- cp-voxel never sees the registry; the caller passes `Registry::rotated` as `rotate`.

**6. Flag-filtered queries (breaking against the current §5.1 signature)**
- `raycast(grid, origin, dir, max_dist, flags: BlockFlags) -> Option<RayHit>`.
- `ray_cells(grid, origin, dir, max_dist, visit: impl FnMut(IVec3, Face, f64 /*entry*/, f64 /*exit*/) -> ControlFlow<()>)`. This is an exact DDA visitor: physics tests partial shapes per cell itself.
- `overlaps(grid, aabb, flags)`.
- `for_each_cell(grid, IAabb, flags, f)`, in index order.

**7. Fast level-0 reads and skipping empty space (additive)**
- `state(grid, cell) -> BlockStateId`: ≤ 25 ns on a resident chunk.
- `states_in(grid, IAabb, &mut [BlockStateId])`: in index order.
- `region_may_collide(grid, IAabb, solid: &[bool]) -> bool`: conservative and O(log n), using `classify` and `subtree_empty` plus an index of edited chunks. It lets large or high-flying bodies skip thousands of chunk keys; ocean chunks without SOLID cells take O(1).

**Keep as already contracted**
- `revision(grid, key)`: O(1), monotonic, changes when the 1-cell halo changes.
- The simulation reads level 0 only.
- The snapshot is mutated only at tick boundaries.

**cp-stream, later (E3) but fixed now**
- Simulation anchors are boxes of level-0 chunks with a priority. Physics supplies one per active body: its AABB swept over 2 s + 32 m, at most 2,048 chunks; `Empty` chunks are skipped.
- cp-stream counts blocking simulation reads, so the "physics waited" gate can be measured.
