# Painted

**“Painted, with beautiful light, but also the brutality of space.”**

The owner’s 24 images set the colours, shapes and mood. Keep the scale of the garden below the
mountains, the tiny mine lights in the crater and the rust plain under the ring. Light, air and
motion follow physics. Paint both worlds with the same brush.

## One metre at a time

Work at **16 px/m**, with three to five flat tones. Group marks into 3–6 px strokes. Join
strokes into larger slabs. Let the middle tones carry the area. A one-pixel mark needs a
parent shape, such as a lip on a stone or a glint inside an ore lens.

| | Home | Out there |
|---|---|---|
| Feeling | A place to stay. Warm ground, shelter, signs of care. | A place indifferent to you. Long silences, empty ground, one point of heat. |
| Form | Overlap rounded strokes. Wear down rims. Let moss and lichen gather in hollows. | Break a plate along one long fault. Offset the two edges. Scour the exposed face and leave dust in its lee. |
| Value | Aim for ΔL* 10–20 in the host, lower on tinted meadow. | Aim for ΔL* 24–34 on rock and ice, 20–22 on dust. Keep large faces quiet. Reserve extremes for splits and cut edges. |
| Hue | Push shadows toward blue-violet and light toward straw. | Keep moon greys nearly neutral. Cool the breaks. Reserve one saturated accent per view. |

Measure ΔL* from darkest to lightest visible **albedo** in CIELAB (sRGB, D65), before
biome tint or lighting. Separate ore, seams and crust from the host. Push shadows toward
OKLab hue 280° and highlights toward 84°. For a 0.05 lightness step, add about 0.016 chroma
at home, 0.008 on outer rock and 0.004 on Kiesel. Preserve full biome tint on grass, oak leaves and water.
Keep one connected opening per leaf tile, about 2% of its area. Give a bright seam 2–4 px
per 256 px of rock. Only a deposit or vein needs more.

| Body | Colour cue |
|---|---|
| Heimat | Honey light over moss and blue slate. Pink blossom or copper draws the eye. |
| Thalassa | Pearl salt above clear turquoise shallows. Let the level horizon feel endless. |
| Kiesel | Silver ejecta and charcoal mare. Save saturated blue for Heimat overhead. |
| Cinder | Ash, scorched slate and black slag. One ember-red break. |
| Ignis | Sulphur yellow on upper basalt faces. Let lava own the light. |
| Glacia | White wind crust, blue depth and a cyan fracture edge. |
| Zephyr | Plum crags with a single exposed gold vein. |
| Relikt | Oxide red, dark glass and a thin violet seam echoed by the ring. |

## Across disciplines

Costs below are estimates. Keep the limits in [LICHT.md](LICHT.md) §§6–7 and 11.

- **Light and exposure.** Let empty space reach black. Hold Heimat tree shade at 15–45% of sunlit ground at noon and risers at 15–25% of moonlit ground at night. Keep fewer than 0.1% of night ground pixels at code 1 or below on an 8-bit scale. Use the actual solar diameter `2 asin(radius / distance)`, about 0.98° at Heimat, 2.67° at Cinder and 0.41° at Relikt. Cost is exposure tuning and shot checks in the existing passes.
- **Haze.** Separate wooded ridges with air. Leave airless rims sharp. Cost is per-body tuning. Local dust adds overdraw.
- **Grade.** Protect warm highlights, cool shade and neutral machine enamel. Avoid a global saturation boost. Cost is one adjustment in the existing colour pass.
- **Trees and rocks.** Stagger crown masses, leave light between boughs and break cliffs into stepped shelves. Cost scales with exposed faces and shadow casters.
- **Plants.** Let dense flat blades move in broad gusts. Catch low sun on tips and crown edges. Cost scales with blade count, alpha overdraw and shadow distance.
- **Machines and effects.** Keep cream panels, orange bands and sparse cyan indicators readable at scale. Place steam, sparks and glow at working parts. Cost comes from model draws, transparent layers and local lights.

Review a 6 × 6 repeat at full and quarter size. Reject visible frames, scattered holes,
photographic grain, baked cast shadows and identical centre marks. Match the alpha-weighted
linear mean across seeds. Check dusk, night, 30 m and the 624 m handover in motion.
