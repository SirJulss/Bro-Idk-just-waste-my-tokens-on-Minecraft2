# C22 · Space elevator lighting

**Open.** The opt-in lift scene is absent from this E5 development tree. No lift
images, shadow measurements or LR8 comparisons are available. [LICHT §10,
C22](../../LICHT.md#10-inherited-conditions) asks for a report and assigns no
acceptance gate.

## Dependency on the revised scene

[UNIVERSUM §8.6](../../UNIVERSUM.md#86-lift-test-l35-opt-in-not-acceptance-evidence-not-e4-scope)
and decision L35 (18) record the owner's correction. The deck belongs in space.
The old 960 m scene is superseded. The proposed 40 km altitude is still under
review. The project status defers the lift until E4 acceptance and a revision of
the brief. The lift command, scene loader, statics and thin geometry renderer
have no implementation to connect to E5 here.

The original deck shadow angles depend on its height. As an illustration,
using the old slab formula at the proposed altitude changes the two depression
angles from 2.84° and 2.60° to 62.98° and 60.92°. Both estimates are illustrative.
The revision needs to revisit the placement, loads, viewing positions
and expected shadow geometry together. Static force balance and the dynamic
test of a hanging deck answer different questions. L35 (17–18) leaves the
dynamic test to P2/P4.

## Rendering issue found by inspection

The thin geometry design in UNIVERSUM §8.6.3.1 relies on drawing into the sky
target with a signed source term `c * (L * P - x * B)`. Here `c` is coverage,
`L * P` is the pre-exposed rope or box radiance and `B` is the resolved scene
colour available to the sky pass. The subtraction cancels the covered share
of the scene when the composite adds `x * B` back.

In the E5 path, [ExtrasContext](../../../crates/cp-render/src/extension.rs)
provides the resolved colour before post-processing. The
[renderer](../../../crates/cp-render/src/voxel/renderer.rs) runs
`record_sky` before the [soft pass](../../../crates/cp-render/src/shader/wgsl/post/soft.wgsl).
Filtering, bloom and night tint can change the scene colour to `B'` before
[composite](../../../crates/cp-render/src/shader/wgsl/voxel/composite.wgsl)
adds the sky. Reusing the earlier correction would leave a linear RGB error
of `c * x * (B' - B)` even at full coverage. This is a predicted integration
error. There is no rendered lift case from which to measure it yet.

## Recommendations for the revised brief

- Check whether thin geometry can use the same scene colour as the final
  composite. One option to evaluate is a coverage operation after the soft
  pass and before AgX. Repeat LR6, LG1b and LN8 with post-processing enabled
  and disabled, including partial coverage at a bright limb.
- Share the §6 lighting calculations with the lift at each receiver position.
  Include the body's own horizon, direct and reflected light, local sky
  irradiance, atmospheric scattering and transmission. Compare facets with
  the equivalent terrain material under LR8 and LG3.
- Check separately how ropes, legs and the deck cast and receive shadows.
  Report the tether shadow line, deck lighting, leg shadows and illumination
  of the counterweight underside using the revised poses. Preserve the
  original gate verdicts and list any unmeasured cases explicitly.
