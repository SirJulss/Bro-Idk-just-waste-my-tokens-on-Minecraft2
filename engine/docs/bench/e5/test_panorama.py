"""Synthetic U16 sidecars. No rendering, assets or catalogue required."""
import contextlib
import csv
import io
import json
from pathlib import Path
import tempfile
import unittest

import panorama


COMMON = "frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,pre_exposure,field,"
HELD = COMMON + "scene,sky_residual,isolated_star,input,sum_minus_input"
PIXELS = COMMON + "t_aperture_mean,sample,pixel_index,scene,isolated_star,panorama,sky,composite,t"
CENTRE = 540 * 1920 + 960


def fixture(root, tick, count=1, opaque=False, still=False):
    """Two equally frequent levels, with exact binary inputs and signed covariance shares."""
    held, pixels = [HELD.split(",")], [PIXELS.split(",")]
    selected, catalogue = [], []
    for rank in range(count):
        star = 10**18 + tick + rank
        selected.append(dict(star_id=star, rank_l36=rank, crowded=False))
        catalogue.append(dict(star_id=star, crowded=False,
                              input_flux_normalised_relative_std=.1/(rank+1)))
        series = {k: [] for k in ("x_px", "y_px", "field", "input", "t_undone", "t_centre",
                                    "t_aperture_max", "t_aperture_mean", "t_aperture_min")}
        for frame in range(64):
            b = 0 if still else frame % 2
            t = .5 + .25*b
            lo, hi = CENTRE-17, CENTRE+17
            prefix = [frame, rank, star, 960, 540, 1920, lo, hi, 2, 1]
            scene, isolated, background, rest = 2-.25*b, 2*t, 4*t, .125*b
            sky = background + isolated + rest
            for y in range(-2, 3):
                for x in range(-2, 3):
                    pixels.append(prefix + [t, "aperture", CENTRE+y*1920+x, scene, isolated,
                                            background, sky, scene+sky, t])
            low = 0 if opaque else .25
            for kind, at, tr in (("median_lo", lo, low), ("median_hi", hi, .75)):
                pixels.append(prefix + [t, kind, at, 2, 0, 4*tr, 4*tr, 2+4*tr, tr])
            residual = 50*(background + rest - 2*(low+.75))
            level = 50*(scene-2) + residual + 50*isolated
            held.append(prefix + [50*(scene-2), residual, 50*isolated, level, 0])
            sample = dict(x_px=960, y_px=540, field=1, input=level, t_undone=50,
                          t_centre=t, t_aperture_max=t, t_aperture_min=t, t_aperture_mean=t)
            for name in series:
                series[name].append(sample[name])
        a, b = series["input"][:2]
        std = (b-a)/(a+b)
        selected[-1]["clock_held"] = dict(series, frames=64, input_relative_std=std,
                                           input_flux_normalised_relative_std=std)
    for name, rows in (("held", held), ("panorama", pixels)):
        with (root/"layers"/f"u16-{name}-{tick}.csv").open("w", newline="") as stream:
            csv.writer(stream).writerows(rows)
    return dict(tick=tick, image_size_px=[1920, 1080], field_factor_centre_px=[960, 540],
                focal_length_px=935.3074360871937, classes={"a": {"tracks": catalogue}},
                o_u16_t=dict(tracks=selected, uncrowded_class_a_tracks=count,
                             flux_normalised_clock_held_tracks=count,
                             flux_normalised_clock_held_undefined_tracks=0,
                             flux_normalised_clock_held_input_relative_std_max=std))


class TraceTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root/"layers").mkdir()
        self.meta = self.root/"probe-shimmer.json"
        self.dark = self.root/"layers/u16-panorama-349425.csv"
        self.held = self.root/"layers/u16-held-349425.csv"
        self.make()

    def make(self, **kw):
        report = fixture(self.root, 349425, **kw)
        report["night_start"] = fixture(self.root, 214800, **kw)
        self.meta.write_text(json.dumps(dict(schema=3, probe="shimmer", data=report)))

    def test_signed_contributions_and_per_pixel_t_undo(self):
        result = panorama.evaluate(self.root)
        self.assertEqual(len(result["tracks"]), 2)
        track = result["tracks"][0]
        self.assertEqual(track["star_id"], 10**18+349425)
        self.assertAlmostEqual(track["input"]["relative_std"], 11/27)
        for key, share in dict(scene=-2, isolated_star=4, panorama=8, other_sky=1).items():
            self.assertAlmostEqual(track["components"][key]["variance_share"], share/11)
        self.assertEqual(track["inverse_t"]["panorama_before_t"]["mean"], 0)
        self.assertAlmostEqual(track["inverse_t"]["panorama_t_delta"]["variance_share"], 8/11)
        self.assertAlmostEqual(track["inverse_t"]["joint_t_delta"]["variance_share"], 12/11)
        self.assertAlmostEqual(track["remaining"]["variance_share"], 3/11)
        self.assertAlmostEqual(track["remaining"]["variance_ratio"], (3/11)**2)
        self.assertEqual(track["transmission"]["median_lo"]["mean"], .25)
        self.assertEqual(track["transmission"]["median_hi"]["mean"], .75)
        self.assertEqual(max(track["max_abs_error"].values()), 0)
        self.assertEqual(len(result["sha256"]), 5)

    def test_zero_transmission_and_zero_variance_are_not_imputed(self):
        self.make(opaque=True, still=True)
        track = panorama.evaluate(self.root)["tracks"][0]
        self.assertIsNone(track["inverse_t"]["panorama_before_t"])
        self.assertIsNotNone(track["inverse_t"]["isolated_before_t"])
        self.assertIsNone(track["inverse_t"]["joint_t_delta"])
        self.assertIsNone(track["remaining"]["variance_ratio"])
        self.assertIsNone(track["components"]["panorama"]["variance_share"])
        self.assertEqual(track["transmission"]["zeros"], 64)

    def test_on_sensor_median_parity_and_ring_membership(self):
        x, y = 19, 540
        mid = y*1920+x+17
        row = dict(median_lo_index=mid, median_hi_index=mid)
        # Leftmost column is outside the sensor. The remaining ring has 551 pixels.
        panorama.ring(row, x, y)
        with self.assertRaises(ValueError):
            panorama.ring(dict(row, median_hi_index=mid+1), x, y)
        with self.assertRaises(ValueError):
            panorama.ring(dict(row, median_lo_index=mid-1), x, y)

    def test_report_and_pixels_must_independently_reproduce_the_same_samples(self):
        original = self.meta.read_bytes()
        for key in ("t_undone", "t_centre", "t_aperture_mean", "input", "field"):
            doc = json.loads(original)
            held = doc["data"]["o_u16_t"]["tracks"][0]["clock_held"]
            held[key][2] += .01
            self.meta.write_text(json.dumps(doc))
            with self.subTest(key=key), self.assertRaises(ValueError):
                panorama.evaluate(self.root)
        for value in (b'{"schema": 3, "schema": 3}', b'{"value": NaN}'):
            self.meta.write_bytes(value)
            with self.assertRaises(ValueError):
                panorama.evaluate(self.root)

    def test_corrupt_rows_cannot_produce_a_measurement(self):
        for path, index, column, replacement in (
            (self.held, 1, "input", "3"), (self.held, 1, "field", "0"),
            (self.held, 1, "star_id", "1"), (self.held, 1, "sum_minus_input", "0.1"),
            (self.dark, 1, "scene", "nan"), (self.dark, 1, "isolated_star", "2"),
            (self.dark, 1, "panorama", "-1"), (self.dark, 1, "t", "1.1"),
            (self.dark, 1, "composite", "9"), (self.dark, 1, "pixel_index", "0"),
            (self.dark, 26, "pixel_index", str(CENTRE)), (self.dark, 27, "sample", "median_lo"),
            (self.dark, 27, "pre_exposure", "3"), (self.dark, 28, "t_aperture_mean", "0"),
        ):
            original = path.read_text()
            rows = original.splitlines()
            row = rows[index].split(",")
            row[rows[0].split(",").index(column)] = replacement
            rows[index] = ",".join(row)
            path.write_text("\n".join(rows))
            with self.subTest(column=column), self.assertRaises(ValueError):
                panorama.evaluate(self.root)
            path.write_text(original)

    def test_duplicate_missing_or_misranked_data_are_rejected(self):
        for path in (self.held, self.dark):
            text = path.read_text()
            lines = text.splitlines()
            for bad in (lines[:-1], lines+[lines[-1]], [lines[0]]+lines[2:]+[lines[-1]]):
                path.write_text("\n".join(bad))
                with self.assertRaises(ValueError):
                    panorama.evaluate(self.root)
            path.write_text(text)
        self.make(count=2)
        data = json.loads(self.meta.read_bytes())
        sources = data["data"]["classes"]["a"]["tracks"]
        sources[0]["input_flux_normalised_relative_std"] = .001
        self.meta.write_text(json.dumps(data))
        with self.assertRaises(ValueError):
            panorama.evaluate(self.root)

    def test_cli_emits_json_and_fails_closed(self):
        for code in (0, 1):
            if code:
                self.dark.unlink()
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(panorama.main([str(self.root)]), code)
            result = json.loads(out.getvalue())
            self.assertEqual(result["status"], "unmeasured" if code else "measured")
            self.assertNotIn("passed", result)


if __name__ == "__main__":
    unittest.main()
