# E5 · Round 1 observation list

**Pending.** The first E5 image round has yet to run. [LICHT §§10–12](../../LICHT.md#10-inherited-conditions)
sets the goals. Numbers identify E4 poses. Named E5 views may change pose or time.

Keep cameras, times and settings fixed across rounds. Revisit 5, 7, 11, 13, 14, 19, 21 and 32–48.
Keep motion pairs 24–31 separate. Three judges review independently under
[ARCHITEKTUR §9](../../ARCHITEKTUR.md#9-milestones-and-acceptance). The owner compares High with
Maximum and decides after at most three rounds. Recheck G2–G4 and G6 after each fix.

## What to inspect

| Item | Views | Observation or measurement still needed |
|---|---|---|
| C1 | `noon`, `shadow-near` pair, `shadow-over` | Watch for streaks, straight cutoffs and lost shadows when crowns leave the frame. G3 requires ≥ 98% agreement on shared 0.25 m cells from below and 40 m above. Outside penumbrae, per-cell standard deviation ≤ 2/255 through a 40° yaw and 2 m sidestep, 64 frames each. Include moon shadows at `night`. |
| C3 | `noon`, `night`, `orbit`, 48 | Revisit E3 rounds 1–6 on lighting and atmosphere, especially canopy shade, night relief, horizon depth and ridge lighting. |
| C5 | Five G1 shots | Inspect scattering, limb glow, shadows and exposure. At `noon`, flat tree shade at 15–45% of sunlit linear luminance, zenith linear B/R ≥ 2, horizon luminance ≥ 1.2× zenith. |
| C6 | `cave` | Check lava emission and exposure with both pool and mouth visible. Eye visibility ≤ 0.05, walls within 4 m ≥ 20 codes, mouth clipping ≤ 30%. Retain G6 photometry. |
| C7 | 16 and `kiesel-ground` | Record source elevation separately at 16. In the new view require readable blue-green relief, ground median ≥ 20 codes and ≤ 2% clipping on Heimat. Retain U9 and U13–U15. |
| C8 | 20 `map-orbit`, 21 | Check labelled lines and diamond, distinct player orbit colour or dash, system-scale “you are here”, labels clear of sun glare and Heimat visible behind Kiesel’s marker. Repeat U19. |
| C9 | 33 | Check deeper amber, faculae, projected-size fade of granulation, ±3–5% modulation and edge brightness ≤ 0.8× centre. Repeat U8. |
| C10 | 11, 14 pair, 19 | Check coverage and clipping on one-pixel sunlit faces at 14 and 19, including 1/30 s motion at 14. At 11 measure Thalassa’s coast at ≤ 2 px per cell in the 1° eyepiece. Repeat U20 and U22. |
| C11 | 5 | Kiesel’s disc ≥ 30% darker than adjacent sky in linear luminance. Record four ring profiles within 40 px against the 15-code goal and falloff over ≥ 25 px. Preserve U14 even if the corona must be fainter. |
| C12 | `dusk` replaces 4, `planets-dusk` replaces 8 | Crescent ≥ 3 px wide and ≥ 40 codes, dark side ≥ 5 codes above sky. Check blue Thalassa and orange Ignis as two unclipped points. |
| C13 | 17 `orbit`, 16 `kiesel-ground`, 14 `kiesel-high`, 19 `thalassa-terminator` | Check reflected light. Both Kiesel views need horizon and ≥ 30% ground. At 17 require night faces ≥ 6 codes above space and ≤ 2% clipping on Heimat. |
| C14 | 17, 34, 37–41 | Check rounded atmospheric limbs, especially corners. At 17 require corner radiance within ±25% of face-centre limb radiance. |
| C15 | 42–47 | Compare each sky. Check mustard Ignis (43), pearl Thalassa (44), lavender Zephyr (46) and stars over Relikt (47) with zenith ≤ 15% of Heimat’s. |
| C16 | `night` at 2’s time | Check soft moon shadows, ambient and desaturation. Shadows and risers bluer than moonlit ground at 15–25% of its radiance, ≥ 3 codes across both masks (aim ≥ 5), no black stair edges, < 0.1% of ground at ≤ 1 code. |
| C17 | 9–10 `tele-relief`, 26–27 `tele-track`, 12 `tele-points` | Readable relief at 3–10° solar elevation. Track a textured target with ≥ 50% lit field and ≤ 5 pixels changing by > 32 codes beyond tracking. Count ≥ 100 stars at ≥ 20 codes in a 1° field within 15° of the galactic plane. |
| C18 | 18 `interplanetary`, 20 `map-orbit`, 22 `map-neighbours`, 23 `map-galaxy` | Check diagonal band with visible core, full Heimat–Kiesel orbit, 5–10 named neighbours with distances and galaxy tilted 25–60° spanning ≥ 60% of the width. |
| C19 | 33 | Inspect prominence arcs at cube edges. Retain U8. |
| C20 | Original 4 and 5 | Require Kiesel’s rim within 1 code of the brighter of sky and interior. Measure 4 separately from `dusk`. |

## Separate evidence

For G1, capture `noon`, `dusk`, `night`, `cave` and `orbit` twice at High, Ultra and Maximum.
Require ≤ 0.05% differing pixels and no channel difference > 2/255. Keep masks, inputs and counts.
Missing samples remain unmeasured. G5 requires all tiers to render without validation errors, Low and Medium once each.

| Item | Evidence still needed or assigned elsewhere |
|---|---|
| C2 | G4 fade probe across four flying routes, two passes. Largest luminance step ≤ 0.25 of total change in ≥ 99% of ≥ 200 measured families. |
| C4 | G2 guarded High `zoom` measurements of map sky including `sky_bins`, P99 ≤ 0.8 ms. |
| C21 | E6 owns planetshine, haze and emission on far cubes and points. |
| C22 | [Lift report](lift.md) remains open. The opt-in scene is absent. Rope and deck shadows, underside lighting at night and LR8 have no image evidence or E5 gate. |
| C23 | Picture-in-picture is assigned to a later milestone. |
| C24 | Pixel-integrated point-source tonemapping is deferred. Repeat U8 and U16 under G6. |
| C25 | G1 before tonemapping. Each isolated blur must change ≥ 1 eligible pixel. No changes outside the fade ramp for band blur or slot-0 terrain for haze. No mixing across protected boundaries. Haze leaves maps and telescopes unchanged. Measure G2 cost. |
| C26 | At the `noon` tick, sight one mark from 100 and 800 m. Require 1,750 ± 1 m altitude and ≤ 1 m separation. Repeat at each enabled body’s mid-height. Cross both interfaces with finite transmission in [0,1] and attenuation inside. At fixed exposure require less mean direct light under cloud and identical zero-coverage values. Inspect the local layers in G7. |
| C27 | Repeat U16 at Zephyr’s night start. Preserve the crowded flag, report the neighbour and flux ratio and check all four pan values against 2%. Keep every other U16 clause. |
| C28 | Retain U17’s level-0 oracle and list every residual Kiesel crack. Only explicitly accepted counts may carry to E6. Reject new cracks, greater counts or any other failure. |
| C29 | Report RT images separately in G5 on the first capable RTX adapter. Track through E6 if still unavailable. |

## CPU evidence available before review

Local development logs from 2026-12-17 recorded exit 0 for these checks. Image evidence remains open.

- `a-hint-green2.log` (163 tests) covers camera searches, mask geometry, aperture and tracking
  calculations, map markers, C25/C26 fixtures and the C27/C28 reporting rules.
- `r-late-green1.log` (130) and `r-late-opt-green1.log` (133) cover shader validation,
  shadow fitting, sky flux, solar modulation, TAA and ray-query layouts.
- `e5-optics-pin2.log` (2) checks the home-system and state hashes.
  `c10-green1.log` (70) and `u24-green2.log` (6) cover eyepiece demand and the 24-pose forecast.
  Effective coastline detail still needs camera 11.
