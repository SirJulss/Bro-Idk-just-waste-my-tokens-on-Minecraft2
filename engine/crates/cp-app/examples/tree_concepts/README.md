# E6 · Four ways to shape a crown

[Side-by-side comparison](sheets/comparison.png)

**I recommend 03.** The golden birch has a quiet edge, the evening oak holds broad pools of light, and the crown retains depth from below. Rim stability in motion needs testing.

### [01 · Sculpted masses](sheets/01-masses.png)
Merged low-poly volumes carry a painted gradient without leaves. This is the calmest option, though the birch looks carved.

### [02 · Painted clusters](sheets/02-clusters.png)
At 25 m, 130–192 hard-cut sprays share the normals of dark cores. Their edges look airy but can turn into slivers.

### [03 · Soft crown & rim](sheets/03-rim.png)
A smooth union of shoots produces one closed, mottled surface. Short, attached strokes break only its silhouette.

### [04 · Folded fans](sheets/04-fans.png)
Arched sprays fold down from the wood without cores. Gaps admit sunlight and expose block ends.

## Cost and integration

Crown at 25 m, **birch / oak / spruce**. [Counts by view](sheets/costs.csv)

| Study | Instances | Triangles | Overdraw | KiB | High forest GPU | After a cut | At 150 m | Integration |
|---|---:|---:|---:|---:|---:|---|---|---|
| 01 | 7 / 14 / 18 | 980 / 1,960 / 2,520 | 1.8 / 2.3 / 1.7 | 0.4 / 0.9 / 1.1 | ~0.36× | Regroup surviving tips | Coarse lobes | Low, shared meshes |
| 02 | 140 / 235 / 213 | 1,060 / 3,824 / 2,454 | 7.3 / 6.5 / 5.0 | 8.8 / 14.7 / 13.3 | ~0.79× | Drop supported sprays and cores | Expanded cores only | Medium, atlas and oriented cards |
| 03 | 148 / 242 / 299 | 2,534 / 5,374 / 5,612 | 1.9 / 2.2 / 1.8 | 57 / 120 / 127 | ~0.51× | Rebuild envelope and rim | Coarser surface only | High, mesh cache and contour selection |
| 04 | 220 / 860 / 414 | 1,760 / 6,880 / 3,772 | 11.8 / 18.5 / 10.6 | 14 / 54 / 26 | ~1.81× | Remove rooted fans | Fewer, wider folds | Medium, bent templates |

Overdraw counts samples before alpha and depth per visible foliage sample. Budget 64 B/instance plus 32 B/vertex and 16-bit indices for 03. Shared meshes and 256 KiB/species atlases excluded.

GTX 1080 High crown estimate, assuming one tree at 25 m and three at 60 m per species. Average triangle and pre-test sample ratios against current geometry (method 0, 1×). CPU estimates exclude mutual occlusion, shader differences and shadows. No GPU timings.

Cuts follow connected metre blocks. Spruce loses the affected tier. All four need L1/L2 crown silhouettes above visible trunks to replace distant columns. Lighting approximates wrap and transmission.

Run `tree_concepts` from `engine`, then `sheets.ps1` here. Frames go to `engine/target/tree-concepts/`.
