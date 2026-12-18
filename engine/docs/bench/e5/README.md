# E5 diagnostic captures

This development preview is opt-in. The E4 comparison path keeps its original
labels for pixel comparisons. Both milestones are still under review.

## Run the preview

From the repository root, use PowerShell and the pinned dependency versions.

```powershell
cd engine
cargo run --release --locked -p cp-app -- universe run --e5
```

The preview uses English names and controls, a separate player profile and
mesh cache, and the same GPU lock as the comparison path. Close the window
before running diagnostics. The named diagnostic views run separately from
the interactive preview. See the [controls](../../../../README.md#controls).

The standard build uses the raster path. The optional `cp-app/ray-query`
feature requires a separate build, a supported Vulkan device and an explicit
selection in the graphics menu.

## Interface and preview checks

The optional `flight-ui` and `graphics-ui` diagnostics use camera 00 with
the production overlay. They never read the player profile. The flight
hint stays visible for the capture. The settings panel uses the specified
measurement tier, so its scale and timing rows can differ from live play.
Read the adjacent JSON evidence and inspect the original pixels. Neither
view replaces a numbered camera or a G1 fixture.

The five High-only development previews use the same poses and settings
as the first High exposures of G1. The separate `evaluate_focus` reader
requires the matching session phase and five unique captures. It leaves
G1, G5 and owner approval open even when all preview checks succeed.

## Reading archived measurements

The following readers only inspect recorded files. They use the existing
Python environment with NumPy and Pillow. A complete case includes its
settings, camera, adapter, hashes of the outputs and per-process records.

- `golden.py DIRECTORY` verifies the 40 G1/G5 captures and 15 repeat pairs.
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
