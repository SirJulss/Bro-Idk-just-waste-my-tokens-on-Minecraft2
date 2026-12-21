# E5 diagnostic captures

The engine in this archive is a provisional development copy. The unmerged E4
candidate is identified by the source hashes in `E4-basis.json`. Its working
tree and the accepted backend references must remain separate. This copy
does not confer acceptance on either milestone.

## Reproducing the source

Use the complete engine in the ZIP or the matching patch against the exact
E4 inputs. Verify the SHA-256 files first. The default build is offline
with the existing lock file. The optional `cp-app/ray-query` feature has a
separate build. It still requires a supported Vulkan device and the player's
explicit setting. The default startup, including GTX 1080, requires no
experimental GPU feature.

The playable preview uses English names and controls, an independent player
profile and mesh cache, and the same machine-wide GPU lock as the engine.
Use `Play Cubeplanet.cmd` from the playable package after diagnostics have
finished. The named diagnostic views are separate from the live window.
E4 comparison images keep their original text for pixel comparison.

## Interface and preview checks

The optional `flight-ui` and `graphics-ui` diagnostics use camera 00 with
the production overlay. They never read the player profile. The flight
hint stays visible for the capture. The settings panel uses the specified
measurement tier, so its scale and timing rows can differ from live play.
Read the adjacent JSON evidence and inspect the original pixels. Neither
view replaces a numbered camera or a G1 fixture.

`night-air-<metres>` looks from that height over the start towards the sun,
which stands 20 degrees below the horizon at tick 352,883 (U16's crossing). It
shows whether the sky stays dark while climbing through the air.

`shot --e5 colours --out sheet.png` measures colour gate G9 of `GELAENDE.md` §7: the eight cube
bodies from the ground at noon and from space in one session, the single images and
`sheet.png.json` beside the sheet. The JSON holds every pair's CIEDE2000 for ground albedo, noon
images and space images, and the colour that the system file states for each body.

The five High-only development previews use the same poses and settings
as the first High exposures of G1. The separate `evaluate_focus` reader
requires the matching session phase and five unique captures. It leaves
G1, G5 and owner approval open even when all preview checks succeed.

## Render scale

Shots, benches and probes render every tier at 100 % with both governors off.
G1 and G2 are defined there. Low (70 %), Medium (85 %) and Maximum (133 %)
therefore look different in play. `--scale own` renders the scale with which
the tier or settings file starts in live play. Dynamic resolution stays off.
The report then records `scale_policy` as `own`, and its `settings_hash` never
matches one at 100 %. Reports at 100 % keep their original fields and hash.
The G2 reader refuses runs with `--scale own`.

`capture.py PHASE DIRECTORY` takes a set for `golden.py` through `gpu-lock.ps1`,
only between 22:00 and 06:00. Its phases are `golden` (40 captures at 100 %),
`focus` (High once) and `own-scale` (each tier once, 25 captures). An own-scale
set reports `own_scale_rendered` and `own_scale_numeric` and leaves G1 and G5
open. The `coverage` entry of every evaluation names the scales behind each
verdict and the missing ray-tracing images. G5 can therefore reach at most
"passed without RT images".

## Reading archived measurements

The following readers only inspect recorded files. They use the existing
Python environment with NumPy and Pillow. A complete case includes its
settings, camera, adapter, hashes of the outputs and per-process records.

- `golden.py DIRECTORY` verifies the 40 G1/G5 captures and 15 repeat pairs.
  It chooses the focus or own-scale checks from the phase in `session.json`.
  C25 comes from the two raw float buffers and the mask. C26 includes all
  six enabled worlds with input positions and measured ray data.
  At scaled resolution the inspector records the same foreground texel
  selected by temporal resolve. The first eight diagnostic pixels also
  carry the exact eye visibility used by the exposure pass. The reader
  can verify the recorded aggregate HDR colours and displayed codes.
  The individual HDR texels are not archived.
- `compare_legacy.py BEAUTY TRIAL --backend vulkan` checks all 49 numbered
  default-preset images. Repeat with `dx12` and matching reference files.
  The result applies only to the backend under test and remains provisional.
  Extra DX12 captures from the same E4 release keep their own per-camera
  logs and a separate manifest under `beauty-dx12-YYYYMMDD-HHMMSS`.
- `panorama.py DIRECTORY` verifies the optional U16 held-clock pixel traces.
  The original composite ring fixes both median indices. The extra pass
  reuses that frame's sky parameters and depth to isolate the background.
  The result attributes variance without changing the U16 verdict.
- `rim.py DIRECTORY` inspects moon edges in E5 cameras 4 and 5. Check the
  actual values and sample coverage. A successful process only establishes
  that the measurements are available.
- Read `e5-11.png.coast.json` for the projected size of resident cells on
  Thalassa. A conservative upper bound above 2 px needs further examination.
- Read `e5-47.png.zenith.json` with its three images. The comparison uses
  matched solar elevation above the local horizon. The original ground view
  and the G1 noon capture have their own fixed times.
- E5 probes for positions, phases, eclipse and handover retain the raw
  observations. Their `G6` section applies the same E4 evaluator to each
  one separately. U12 and U14 still require their matching test suites.
  Never fill missing evidence with an earlier renderer's report.

Use [the first visual review checklist](round1.md) and [the lift status](lift.md)
with the [lighting design](../../LICHT.md). Keep missing data, measurements
outside tolerance, and owner decisions distinct. The image readers do not run
a benchmark, replace the overnight U22 procedure or give a visual approval.
