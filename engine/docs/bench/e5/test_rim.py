"""CPU fixtures for the C20 reader. No renderer, image edits or screen captures."""
import json
import math
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

import rim


def camera(n=4):
    return dict(width=16, height=16, position=[0, 0, 5], orientation=[0, 0, 0, 1],
                render_size=[16, 16], jitter_ndc=[0, 0], half_edge_m=1., fov_y=math.pi/2,
                condition="C20", source=f"camera-{n}", tick=6, fraction=0,
                reference_frame="cubeplanet:kiesel", renderer="universe-e5",
                settings_hash="1"*16, settings={"tier": "high"}, adapter={"backend":"vulkan"},
                moon_pixels=16, mask_format="Row-major u8. 0 sky, 1 Pebble, 2 other geometry.")


def pixels():
    rgb = np.full((16, 16, 3), 100, dtype=np.uint8)
    rgb[6:10, 6:10] = 140
    labels = np.zeros((16, 16), dtype=np.uint8)
    labels[6:10, 6:10] = 1
    return rgb, labels


class GeometryTests(unittest.TestCase):
    def test_scaled_resolve_at_rounded_native_size_keeps_its_neighbour(self):
        rgb, ids = pixels()
        meta = dict(camera(), scaled_resolve=True, jitter_ndc=[0.03125, 0.],
                    settings={"tier": "high", "render_scale": 0.9999})
        self.assertEqual(rim.assess(rgb, meta, ids)["status"], "unmeasured")
        raw = np.full((16, 16), 18, dtype=np.uint8)
        raw[8, 5] += 1
        offsets = rim.decode_offsets(meta, raw.tobytes())
        expected = ids.copy()
        expected[8, 5] = 1
        np.testing.assert_array_equal(rim.project(meta, offsets), expected)
        for bad in (camera(), dict(meta, scaled_resolve=False),
                    dict(meta, scaled_resolve=1), dict(meta, render_size=[8, 8])):
            with self.assertRaises(ValueError):
                rim.decode_offsets(bad, raw.tobytes())

    def test_scaled_evidence_needs_full_offsets_on_real_foreground_texels(self):
        rgb, ids = pixels()
        meta = dict(camera(),render_size=[8,8],jitter_ndc=[.0625,0.])
        self.assertEqual(rim.assess(rgb,meta,ids)["status"],"unmeasured")
        # Bias 2 in each three-bit lane. At output x=5 the footprint
        # overlaps the render texel to the right as well as the centre.
        raw = np.full((16,16), 18, dtype=np.uint8)
        raw[8,5] += 1
        offsets = rim.decode_offsets(meta,raw.tobytes())
        expected = ids.copy()
        expected[8,5] = 1
        np.testing.assert_array_equal(rim.project(meta,offsets),expected)
        for bad in (raw.tobytes()[:-1],raw.tobytes()+b"\x00"):
            with self.assertRaises(ValueError):
                rim.decode_offsets(meta,bad)
        for code in [17,10,23,58,82]:
            invalid = raw.copy()
            invalid[0,0] = code
            with self.assertRaises(ValueError):
                rim.decode_offsets(meta,invalid.tobytes())

    def test_pinhole_intersects_the_near_face_and_uses_pixel_centres(self):
        # At a distance of 4 from the near face a focal length of 8 puts
        # its corners at 6 and 10. Only centres 6.5 through 9.5 lie inside.
        _, expected = pixels()
        np.testing.assert_array_equal(rim.project(camera()), expected)
        half = math.sqrt(0.5)
        turned = dict(camera(), position=[5, 0, 0], orientation=[0, half, 0, half])
        np.testing.assert_array_equal(rim.project(turned), expected)
        away = dict(camera(), orientation=[0, 1, 0, 0])
        self.assertFalse(rim.project(away).any())

    def test_output_rays_use_the_exact_inspection_texel_and_jitter_signs(self):
        _, expected = pixels()
        low = dict(camera(), render_size=[8, 8])
        np.testing.assert_array_equal(rim.project(low), expected)
        low["jitter_ndc"] = [0.25, 0.25]
        shifted = np.zeros_like(expected)
        shifted[4:8, 8:12] = 1
        np.testing.assert_array_equal(rim.project(low), shifted)
        for bad in (dict(fov_y=0.), dict(orientation=[0.]*4), dict(position=[0., 0., 0.]),
                    dict(render_size=[8, 0]), dict(jitter_ndc=[0., float("nan")])):
            with self.assertRaises(ValueError):
                rim.project(dict(camera(), **bad))

    def test_inclusive_one_code_and_both_limb_pixels_in_all_directions(self):
        for side, x, y in (("left", 5, 8), ("right", 9, 8), ("top", 8, 6), ("bottom", 8, 10)):
            with self.subTest(side=side):
                rgb, ids = pixels()
                rgb[y, x] = 141
                within = rim.assess(rgb, camera(), ids)
                self.assertEqual(within["status"], "measured")
                self.assertTrue(within["within_one_code"])
                self.assertEqual(within["observed"]["lines"], 16)
                rgb[y, x] = 142
                over = rim.assess(rgb, camera(), ids)
                self.assertFalse(over["within_one_code"])
                item = over["observed"]["sides"][side]
                self.assertEqual(item["over_one"], 1)
                self.assertEqual(item["max_overshoot_codes"], 2)
                self.assertEqual(item["worst"]["xy"], [x, y])
                self.assertEqual(item["worst"]["rgb_excess"], [2, 2, 2])

    def test_negative_deviation_and_brighter_sky_are_reported_separately(self):
        rgb, ids = pixels()
        rgb[8, 4] = 160
        rgb[8, 5] = 155
        side = rim.assess(rgb, camera(), ids)["observed"]["sides"]["left"]
        self.assertEqual(side["max_overshoot_codes"], 0)
        self.assertIsNone(side["overshoot_peak"])
        self.assertEqual(side["max_absolute_codes"], 5)
        self.assertEqual(side["over_one"], 0)
        self.assertEqual(side["outside_one"], 1)
        rgb[7, 5] = 142
        side = rim.assess(rgb, camera(), ids)["observed"]["sides"]["left"]
        self.assertEqual(side["overshoot_peak"]["xy"], [5, 7])
        self.assertEqual(side["worst"]["xy"], [5, 8])
        self.assertEqual(side["overshoot_peak"]["signed_excess_codes"], 2)
        self.assertEqual(side["worst"]["signed_excess_codes"], -5)
        rgb[8, 5] = 162
        self.assertEqual(rim.assess(rgb, camera(), ids)["observed"]["max_overshoot_codes"], 2)

    def test_missing_foreground_and_nonintersecting_evidence_cannot_pass(self):
        rgb, ids = pixels()
        front = ids.copy()
        front[8, 7] = 2
        beside = ids.copy()
        beside[8, 5] = 2
        foreign = np.zeros_like(ids)
        foreign[1:4, 1:4] = 1
        for labels in (None, np.zeros_like(ids), front, beside, foreign):
            result = rim.assess(rgb, camera(), labels)
            self.assertEqual(result["status"], "unmeasured")
            self.assertIsNone(result["within_one_code"])
            self.assertEqual(result["projected"]["lines"], 16)
        with self.assertRaises(ValueError):
            rim.assess(rgb, camera(), ids[:, :-1])
        ids[8, 7] = 3
        with self.assertRaises(ValueError):
            rim.assess(rgb, camera(), ids)

    def test_bad_mask_counts_and_missing_inner_reference_cannot_silently_disappear(self):
        rgb, ids = pixels()
        self.assertIsNone(rim.assess(rgb, dict(camera(), moon_pixels=17), ids)["within_one_code"])
        ids[5, 6] = 1
        probe = rim.assess(rgb, dict(camera(), moon_pixels=17), ids)
        self.assertEqual(probe["observed"]["sides"]["left"]["unsupported"], 1)
        self.assertIsNone(probe["within_one_code"])

    def test_an_obstructing_body_outside_the_silhouette_does_not_change_the_reference(self):
        rgb, ids = pixels()
        ids[0] = 2
        rgb[0] = 255
        report = rim.assess(rgb, camera(), ids)
        self.assertEqual(report["status"], "measured")
        self.assertEqual(report["projected"], report["observed"])

    def test_codes_use_integer_rec709_and_signed_rgb_deltas(self):
        rgb, ids = pixels()
        rgb[8, 6] = (255, 0, 0)
        side = rim.assess(rgb, camera(), ids)["observed"]["sides"]["left"]
        self.assertEqual(side["worst"]["y_codes"], [100., 100., 54.213, 140.])
        self.assertEqual(side["worst"]["rgb_excess"], [115, -40, -40])
        self.assertEqual(side["max_rgb_overshoot"], [115, 0, 0])


class ReceiptTests(unittest.TestCase):
    def test_numbered_pair_requires_the_same_unmodified_output_and_geometry(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(rim, "decode_png") as read:
            root = Path(tmp)
            rgb, ids = pixels()
            read.return_value = rgb
            binary = "a"*64

            def put(path, obj):
                path.write_text(json.dumps(obj), encoding="utf-8")

            put(root / "session.json", dict(phase="numbered", backend="vulkan",
                                             binary={"sha256": binary}))
            for n in (4, 5):
                stem = f"e5-{n:02}"
                path = root / (stem + ".png")
                path.write_bytes(b"fixture" + bytes([n]))
                meta = camera(n)
                put(root / (path.name + ".json"), dict(meta, source=f"Camera({n})"))
                put(root / (path.name + ".rim.json"), meta)
                (root / (path.name + ".rim.bin")).write_bytes(ids.tobytes())
                out = root / (stem + ".stdout")
                err = root / (stem + ".stderr")
                out.write_bytes(b"capture")
                err.write_bytes(b"device")
                if n == 5:
                    put(root / (path.name+".corona.json"), dict(condition="C11"))
                hashes = {path.name + suffix: rim.sha(root/(path.name+suffix))
                          for suffix in ("", ".json", ".rim.json", ".rim.bin", ".corona.json")
                          if (root/(path.name+suffix)).is_file()}
                put(root / (stem + ".step.json"),
                    dict(backend="vulkan", pid=n, exit_code=0, binary_sha256=binary,
                         start=f"2026-12-17T22:0{n}:00+01:00", end=f"2026-12-17T22:0{n}:03+01:00",
                         argv=[str(root/"cpe.exe"), "universe", "shot", "--camera", str(n),
                               "--e5", "--tier", "high", "--out", str(path)],
                         stdout_sha256=rim.sha(out), stderr_sha256=rim.sha(err),
                         output_sha256=rim.sha(path), artifacts_sha256=hashes))
            result = rim.evaluate(root)
            self.assertEqual(result["status"], "measured", result)
            self.assertTrue(result["within_one_code"])
            self.assertEqual(json.loads(json.dumps(result, allow_nan=False)), result)
            self.assertEqual(result["cameras"]["5"]["adapter"]["backend"], "vulkan")
            head = root / "e5-05.png.rim.json"
            step = root / "e5-05.step.json"
            original, recorded = head.read_bytes(), step.read_bytes()
            for bad in (dict(adapter={"backend":"dx12"}), dict(moon_pixels=0),
                        dict(reference_frame="cubeplanet:heimat"), dict(mask_format="unknown")):
                put(head, dict(camera(5), **bad))
                info = json.loads(recorded)
                info["artifacts_sha256"][head.name] = rim.sha(head)
                put(step, info)
                self.assertEqual(rim.evaluate(root)["status"], "unmeasured")
            head.write_bytes(original)
            step.write_bytes(recorded)
            extra = root / "e5-05.png.corona.json"
            old = extra.read_bytes()
            extra.write_bytes(b"other")
            self.assertEqual(rim.evaluate(root)["status"], "unmeasured")
            extra.write_bytes(old)
            mask = root / "e5-05.png.rim.bin"
            mask.write_bytes(bytes(256))
            self.assertEqual(rim.evaluate(root)["status"], "unmeasured")
            mask.unlink()
            result = rim.evaluate(root)
            self.assertEqual(result["status"], "unmeasured")
            self.assertEqual(result["cameras"]["5"]["projected"]["lines"], 16)
            mask.write_bytes(ids.tobytes())
            (root / "e5-04.png").write_bytes(b"edited")
            self.assertEqual(rim.evaluate(root)["status"], "unmeasured")


if __name__ == "__main__":
    unittest.main()
