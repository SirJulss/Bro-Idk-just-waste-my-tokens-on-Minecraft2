"""CPU-only camera-33 geometry, pixel arithmetic and Trial provenance checks."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

import solar


class SolarTests(unittest.TestCase):
    def test_portrait_has_three_faces_and_the_authored_height(self):
        corners = np.array(list(solar.CORNERS))
        xy = solar.project(corners - solar.EYE)
        self.assertAlmostEqual(np.ptp(xy[:, 1]), 648., places=6)
        self.assertTrue(np.all(solar.EYE > 1.))
        for axis in range(3):
            x, y, u, v, cell = solar.face_pixels(axis)
            self.assertGreater(len(x), 1000)
            p = np.ones((len(x), 3))
            p[:, (axis+1) % 3], p[:, (axis+2) % 3] = u, v
            self.assertTrue(np.allclose(solar.project(p - solar.EYE), np.column_stack((x, y)) + 0.5))
            self.assertTrue(np.all(cell > 0))

    def test_a_flat_signal_has_no_cell_or_arc_contrast_and_is_not_approved(self):
        measurements = solar.measure(np.broadcast_to(np.array([205, 121, 67], np.uint8), (1080, 1920, 3)))
        self.assertEqual(len(measurements["arcs"]), 4)
        for arc in measurements["arcs"]:
            self.assertEqual(arc["above_both_flanks"], 0)
            self.assertAlmostEqual(arc["median_red_excess"], 0.)
        for face in measurements["faces"]:
            self.assertAlmostEqual(face["edge_to_centre"], 1.)
            self.assertAlmostEqual(face["centre_rgb"][1], ((121/255 + 0.055)/1.055)**2.4)
            self.assertGreater(face["centre_rgb"][0], face["centre_rgb"][1])
            for band in face["cell_bands"]:
                if band["count"]:
                    self.assertAlmostEqual(band["local_p95"], 0.)
        self.assertNotIn("passed", measurements)

    def test_arc_excess_uses_both_local_flanks(self):
        r = solar.arc_stats(np.array([.6,.7,.1]), np.array([.4,.8,.2]), np.array([.2,.3,.2]))
        self.assertEqual(r["samples"], 3)
        self.assertEqual(r["above_both_flanks"], 1)
        self.assertAlmostEqual(r["median_red_excess"], .15)

    def test_loop_and_flank_samples_miss_the_cube_even_after_pixel_rounding(self):
        project = solar.project
        reads = []
        def verify(rays):
            xy = project(rays)
            px = np.floor(xy) + .5
            directions = (-solar.OUT + (px[:,0:1]-960)*solar.RIGHT/solar.FOCAL
                          - (px[:,1:2]-540)*solar.UP/solar.FOCAL)
            near = (1-solar.EYE)/directions
            far = (-1-solar.EYE)/directions
            self.assertTrue(np.all(np.minimum(near,far).max(axis=1) > np.maximum(near,far).min(axis=1)))
            reads.append(len(px))
            return xy
        red = np.broadcast_to(0., (1080,1920))
        with patch.object(solar, "project", side_effect=verify):
            for anchor in solar.LOOPS:
                solar.arc(red, *anchor)
        self.assertEqual(reads, [21]*12)

    def test_spot_free_centre_is_reported_alongside_the_raw_ratio(self):
        rgb = np.broadcast_to(np.array([.3,.2,.1]), (1080,1920,3))
        light = np.broadcast_to(.25, (1080,1920))
        face = solar.face(1, rgb, light)
        self.assertAlmostEqual(face["edge_to_quiet_centre"], 1.)
        self.assertGreater(face["quiet_centre_samples"], 0)
        self.assertEqual([b["count"] for b in face["cell_bands"][1:]], [0,0])

    def test_black_frame_cannot_measure_centre_ratios(self):
        with self.assertRaises(ValueError):
            solar.measure(np.zeros((1080, 1920, 3), dtype=np.uint8))

    def test_only_the_recorded_high_camera_can_be_measured(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            def put(name, obj):
                (root / name).write_text(json.dumps(obj), encoding="utf-8")
            p = root / "e5-33.png"
            p.write_bytes(b"fixture for mocked decoder")
            receipt = root / "e5-33.png.json"
            put(receipt.name, dict(source="Camera(33)", renderer="universe-e5", width=1920, height=1080,
                                   settings_hash="1"*16, settings=dict(tier="high", render_scale=1,
                                   dynamic_resolution=False, custom=False)))
            for ext in ("stdout", "stderr"):
                p.with_suffix("." + ext).write_bytes(b"")
            put("session.json", dict(phase="numbered", backend="vulkan", binary=dict(sha256="c"*64),
                                     provisional=True))
            step = dict(argv=["cpe.exe","universe","shot","--camera","33","--e5","--tier","high","--out",str(p)],
                        start="2026-12-17T22:00:00+01:00", end="2026-12-17T22:01:00+01:00",
                        pid=3, exit_code=0, binary_sha256="c"*64, backend="vulkan",
                        stdout_sha256=solar.sha(p.with_suffix(".stdout")), stderr_sha256=solar.sha(p.with_suffix(".stderr")),
                        output_sha256=solar.sha(p), artifacts_sha256={f.name: solar.sha(f) for f in (p, receipt)})
            def run(record):
                put("e5-33.step.json", record)
                with patch.object(solar, "decode_png"), patch.object(solar, "measure", return_value={"faces":[] }):
                    return solar.evaluate(root)
            self.assertEqual(run(step)["provenance"]["backend"], "vulkan")
            for bad in (dict(backend="dx12"), dict(output_sha256="d"*64), dict(artifacts_sha256={}),
                        dict(argv=[s if s!="33" else "32" for s in step["argv"]])):
                with self.assertRaises(ValueError):
                    run(dict(step, **bad))
            receipt.write_bytes(b"{}")
            with self.assertRaises((ValueError, KeyError)):
                run(step)


if __name__ == "__main__":
    unittest.main()
