"""CPU-only contract tests for the G1 comparison and matrix."""
import unittest
import json
from copy import deepcopy
from unittest.mock import patch
from pathlib import Path
from tempfile import TemporaryDirectory

import numpy as np

import golden


def region(label, bit, rgb, hdr):
    """Reference for a constant patch of one pixel."""
    code = sum(w*v for w,v in zip((2126,7152,722),rgb))/10000
    linear = [v/12.92 if v <= .04045 else ((v+.055)/1.055)**2.4 for v in (x/255 for x in rgb)]
    return dict(mask=label, bit=bit, samples=1, mean_code=code, min_code=code,
                max_code=code, codes_span=0, linear_rgb=linear, radiance_rgb=hdr,
                radiance_samples=int(hdr is not None), clipped_pixels=int(255 in rgb),
                pixels_at_most_one_code=int(code <= 1))


def checks(pairs):
    return [dict(check=k, status="passed", value=v) for k,v in pairs]


class PhotometryTests(unittest.TestCase):
    def test_noon_uses_zenith_companion_and_linear_srgb(self):
        image = np.array([[[5]*3,[15]*3,[35]*3]], dtype=np.uint8)
        above = np.array([[[8,10,20],[0]*3,[0]*3]], dtype=np.uint8)
        bits = np.array([[9,2,4]], dtype=np.uint8)
        regions = [region(label,i,image[0,i].tolist(),[1]*3) for i,label in enumerate(
                   ("tree_shade","sunlit","horizon"))]
        regions.append(region("zenith",3,[8,10,20],None))
        y = lambda i: sum(v*w for v,w in zip(regions[i]["linear_rgb"],(.2126,.7152,.0722)))
        r,_,b = regions[-1]["linear_rgb"]
        rows = checks([("shade/sun linear Y in [0.15,0.45]",y(0)/y(1)),
                       ("zenith linear B/R >= 2", b/r),("horizon/zenith linear Y >= 1.2",y(2)/y(3))])
        report = dict(regions=regions, checks=rows)
        audit = lambda sky: golden.photometry("noon",image,bits,report,sky)
        self.assertEqual(audit(above),[])
        self.assertTrue(audit(None))
        self.assertTrue(audit(image))
        rows[0]["value"] = 5/15
        self.assertTrue(audit(above))

    def test_orbit_limb_uses_hdr_instead_of_displayed_brightness(self):
        bits = np.array([[17,2,4,8]],dtype=np.uint8)
        values = [6,0,2,5]
        image = np.array([[[v]*3 for v in values]], dtype=np.uint8)
        regions = [region(label,i,[v]*3,[h]*3) for i,(label,v,h) in enumerate(zip(
            ("night_faces","space","corner_limb","face_limb","heimat"),
            values+[6],(1,0,.75,1,1)))]
        rows = checks([("night faces minus space >= 6 codes",6),
                       ("corner/face limb radiance in [0.75,1.25]",.75),
                       ("Heimat clipped fraction <= 0.02",0)])
        audit = lambda: golden.photometry("orbit", image,bits,dict(regions=regions,checks=rows))
        self.assertEqual(audit(),[])
        for value in (.7499,1.2501):
            regions[2]["radiance_rgb"] = [value]*3
            rows[1]["value"] = value
            self.assertTrue(audit())

    def test_dusk_checks_full_aperture_and_both_luminance_limits(self):
        bits = np.array([[1,1,1,2],[1,1,1,4],[1,1,1,0]], dtype=np.uint8)
        image = np.repeat(np.choose(bits,[0,40,6,0,1])[:,:,None],3,axis=2).astype(np.uint8)
        regions = [region(label,i,[v]*3,[1]*3) for i,(label,v) in enumerate(
            (("crescent",40),("dark_side",6),("sky",1)))]
        regions[0].update(samples=9,radiance_samples=9)
        rows = checks([("crescent width >= 3 px",3),("crescent mean >= 40 codes",40),
                       ("dark side minus sky >= 5 codes",5)])
        audit = lambda: golden.photometry("dusk",image,bits,dict(regions=regions,checks=rows))
        self.assertEqual(audit(),[])
        rows[0]["value"] = 3.1
        self.assertTrue(audit())

    def test_cloud_probe_replays_anchor_interface_and_light_from_raw_inputs(self):
        height = np.array([0,1750,100,800,1599.5,1600.5,1750,1899.5,1900.5])
        positions = np.zeros((1,9,4),dtype="<f4")
        positions[0,:,2] = 20480+height
        positions[0,:,3] = height
        data = np.zeros((1,22),dtype="<f4")
        data[0,:3] = positions[0,0,:3]
        data[0,4:8] = data[0,8:12] = positions[0,1]
        data[0,12:] = [1.,1.,.25,1.,1.,1.,.25,.25,1.,1.]
        mask = np.array([[[255]*4]], dtype=np.uint8)
        layer = dict(body="cubeplanet:heimat",base_m=1600,top_m=1900,radius_m=20480,
                     expected_height_m=1750,mean_direct_clouds=.25,mean_direct_off=1.,
                     anchors_passed=True,interface_passed=True,zero_coverage_differences=0)
        self.assertEqual(golden.cloud_checks(layer,positions,data,mask),[])
        for column, value in ((4,1.1),(11,1751.01),(14,1.),(15,-1.),(17,0.),(18,1.),(21,0.)):
            other = data.copy()
            other[0,column] = value
            self.assertTrue(golden.cloud_checks(layer,positions,other,mask),column)
        bad = positions.copy()
        bad[0,3,2] += 3
        self.assertTrue(golden.cloud_checks(layer,bad,data,mask))

    def test_night_requires_actual_hdr_counts_ratios_and_bluer_shadows(self):
        blue = [0.19, 0.19, 0.25]
        rgb = [[4]*3, [8]*3, [4]*3]
        image = np.array([rgb], dtype=np.uint8)
        mask = np.array([[9,10,12]], dtype=np.uint8)
        regions = [region(label,i,rgb[i],hdr) for i,(label,hdr) in enumerate(
            (("shadow",blue), ("moonlit",[1]*3), ("riser",blue)))]
        ground = region("ground",3,[4]*3,[(2*x+1)/3 for x in blue])
        ground.update(samples=3, radiance_samples=3, max_code=8, codes_span=4,
                      mean_code=16/3, linear_rgb=[16/3/255/12.92]*3)
        regions.append(ground)
        rows = []
        for name in ("shadow", "riser"):
            rows.extend(checks([
                (name+"/moonlit radiance in [0.15,0.25]", .19+.06*.0722),
                (name+" blue fraction above moonlit", .25/.63-1/3),
                (name+" minimum >= 3 codes (goal 5)", 4)]))
        rows.extend(checks([("ground fraction at most one code < 0.001",0)]))
        fixture = dict(checks=rows, regions=regions)
        audit = lambda g: golden.photometry("night", image, mask, g)
        self.assertEqual(audit(fixture), [])
        for key, bad in [("radiance_samples",0), ("radiance_rgb",None),
                         ("radiance_rgb",[.19,.25,.19]), ("radiance_rgb",[.30]*3),
                         ("radiance_rgb",[0.,float("nan"),1.]), ("min_code",5),
                         ("mask","moonlit")]:
            other = deepcopy(fixture)
            other["regions"][0][key] = bad
            self.assertTrue(audit(other), key)
        other = deepcopy(fixture)
        other["checks"][0]["value"] = .3
        self.assertTrue(audit(other))
        other["checks"][0] = deepcopy(rows[1])
        self.assertTrue(audit(other))
        other = deepcopy(fixture)
        other["checks"].pop()
        other["regions"][2]["radiance_rgb"] = None
        issues = " ".join(audit(other))
        self.assertIn("riser", issues)
        self.assertIn("ground fraction", issues)

    def test_cave_visibility_and_one_channel_clipping_cannot_hide_behind_status(self):
        pixels = np.array([[[20,20,20],[254,1,1]]], dtype=np.uint8)
        bits = np.array([[1,2]], dtype=np.uint8)
        rows = checks([("eye visibility <= 0.05",.05), ("near walls mean >= 20 codes",20),
                       ("mouth clipped fraction <= 0.30",0)])
        regions = [region("near_pool_walls",0,[20]*3,[1]*3), region("open_mouth",1,[254,1,1],[1]*3)]
        audit = lambda: golden.photometry("cave", pixels, bits, dict(
            regions=regions, checks=rows, eye_visibility=rows[0]["value"]))
        self.assertEqual(audit(), [])
        for value in (None, -.01, .05001, False):
            rows[0]["value"] = value
            self.assertTrue(audit())
        rows[0]["value"] = .0495
        self.assertEqual(audit(), [])
        self.assertTrue(golden.photometry("cave", pixels, bits, dict(
            regions=regions, checks=rows, eye_visibility=.0505)))
        self.assertTrue(golden.photometry("cave", pixels, bits, dict(regions=regions, checks=rows)))
        rows[0]["value"] = 0
        pixels[0,1,0] = 255
        regions[1] = region("open_mouth",1,[255,1,1],[1]*3)
        rows[2]["value"] = 1
        self.assertTrue(audit())

    def test_dusk_width_requires_both_diagonals_and_a_contiguous_cross(self):
        self.assertIsNone(golden.thickness(np.zeros((1,1), dtype=bool)))
        self.assertEqual(golden.thickness(np.ones((3,7), dtype=bool)), 3.)
        self.assertEqual(golden.thickness(np.eye(7, dtype=bool)), 1.)
        cross = np.zeros((7,7), dtype=bool)
        cross[3,:] = cross[:,3] = True
        self.assertEqual(golden.thickness(cross), 1.)

    def test_focus_is_exactly_five_processes_and_is_never_an_acceptance(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            session = {"phase":"focus", "backend":"vulkan", "binary":{"sha256":"a"*64}}
            meta = root/"session.json"
            meta.write_text(json.dumps(session))
            self.assertEqual(len(golden.evaluate_focus(root)["errors"]), 5)
            for i, name in enumerate(golden.SHOTS):
                path = root/(golden.key("high",name,1)+".png")
                path.write_bytes(b"fixture")
                for ext in (".stdout", ".stderr"):
                    path.with_suffix(ext).write_bytes(b"")
                row = dict(exit_code=0, backend="vulkan", pid=7+i,
                    start=f"2026-12-17T22:0{i}:00+01:00", end=f"2026-12-17T22:0{i}:01+01:00",
                    binary_sha256="a"*64, stdout_sha256=golden.sha(path.with_suffix(".stdout")),
                    stderr_sha256=golden.sha(path.with_suffix(".stderr")), output_sha256=golden.sha(path),
                    artifacts_sha256={path.name:golden.sha(path)},
                    argv=["cpe.exe","universe","shot","--e5",name,"--tier","high","--out",str(path)])
                path.with_suffix(".step.json").write_text(json.dumps(row))
            def read(path, tier, shot):
                self.assertEqual(tier, "high")
                identity = dict(adapter={"backend":"vulkan"},enabled_features="none",build="release",
                                settings=dict(render_scale=1., dynamic_resolution=False),
                                settings_hash="0"*16)
                return dict(identity=identity,sha256={path.name:golden.sha(path)},issues=[])
            with patch.object(golden, "capture", side_effect=read):
                result = golden.evaluate_focus(root)
                self.assertTrue(result["focus_numeric"], result["errors"])
                self.assertEqual(len(result["captures"]), 5)
                for flag in ("g1_numeric","g5_rendered"):
                    self.assertFalse(result[flag])
                self.assertEqual(result["owner_approval"],"pending")
                self.assertFalse(golden.evaluate(root)["g1_numeric"])
                extra = root/"high-noon-2.step.json"
                extra.write_text("{}")
                self.assertFalse(golden.evaluate_focus(root)["focus_numeric"])
                extra.unlink()
                meta.write_text(json.dumps({**session,"phase":"golden"}))
                self.assertFalse(golden.evaluate_focus(root)["focus_numeric"])


class ScaleTests(unittest.TestCase):
    def test_every_set_accepts_only_the_scale_it_claims(self):
        native = dict(render_scale=1., dynamic_resolution=False)
        for tier, scale in golden.OWN_SCALE.items():
            # The engine records an f32.
            own = dict(native, render_scale=float(np.float32(scale)), scale_policy="own")
            golden.check_scale(native, tier, False)
            golden.check_scale(own, tier, True)
            for settings, kept in ((native, True), (own, False),
                                   (dict(own, render_scale=.6), True),
                                   (dict(own, dynamic_resolution=True), True),
                                   (dict(native, dynamic_resolution=True), False)):
                with self.assertRaises(ValueError):
                    golden.check_scale(settings, tier, kept)

    def test_own_scales_follow_the_tier_table(self):
        table = (Path(golden.__file__).parents[3]/"content/base/render/tiers.toml").read_text("utf-8")
        for tier, scale in golden.OWN_SCALE.items():
            row = table.split(f"[tiers.{tier}]")[1].split("[tiers.")[0]
            self.assertIn(f"render_scale = {scale}", row)

    def test_verdicts_name_their_scale_and_the_missing_ray_tracing(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            report, passed = golden.audit(root)
            self.assertFalse(passed)
            for verdict in ("g1_numeric", "g5_rendered"):
                scope = report["coverage"][verdict]
                self.assertEqual(set(scope["render_scale"].values()), {1.})
                self.assertEqual(scope["not_covered_at_own_scale"], ["maximum", "low", "medium"])
                self.assertEqual(scope["ray_tracing_images"], "missing")
            (root/"session.json").write_text(json.dumps({"phase":"own-scale"}))
            report, passed = golden.audit(root)
            self.assertFalse(passed or report["g1_numeric"] or report["g5_rendered"])
            self.assertEqual(len(report["errors"]), 25)
            self.assertEqual(report["coverage"]["render_scale"], golden.OWN_SCALE)


class Tests(unittest.TestCase):
    def test_trial_rejects_bad_exit_backend_stale_image_and_validation_error(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root/"high-noon-1.png"
            path.write_bytes(b"fixture")
            logs = [path.with_suffix(ext) for ext in (".stdout", ".stderr")]
            logs[0].write_bytes(b"")
            logs[1].write_bytes(b"GPU device ready: Test on vulkan, high tier")
            step = path.with_suffix(".step.json")
            invocation = ["cpe.exe", "universe", "shot", "--e5", "noon", "--tier",
                          "high", "--out", str(path)]
            session = {"phase":"golden", "backend":"vulkan", "binary":{"sha256":"a"*64}}
            row = dict(exit_code=0, backend="vulkan", pid=7, argv=invocation,
                       start="2026-12-17T22:00:00+01:00", end="2026-12-17T22:00:05+01:00",
                       binary_sha256="a"*64, stdout_sha256=golden.sha(logs[0]),
                       stderr_sha256=golden.sha(logs[1]), output_sha256=golden.sha(path))
            step.write_text(json.dumps(row))
            run = golden.process(path, "high", "noon", session, "vulkan")
            self.assertEqual(run["pid"],7)
            artifacts = {path.name:golden.sha(path),path.name+".masks.png":"7"*64}
            step.write_text(json.dumps({**row, "artifacts_sha256":artifacts}))
            golden.process(path, "high", "noon", session, "vulkan", artifacts)
            with self.assertRaises(ValueError):
                golden.process(path, "high", "noon", session, "vulkan", {path.name:golden.sha(path)})
            for field, invalid in (("backend","dx12"), ("argv",invocation[:-1]),
                    ("pid",0), ("binary_sha256","b"*64), ("output_sha256","b"*64),
                    ("start",row["end"]), ("stderr_sha256","b"*64), ("exit_code",1)):
                step.write_text(json.dumps({**row, field:invalid}))
                with self.assertRaises(ValueError):
                    golden.process(path, "high", "noon", session, "vulkan")
            logs[1].write_bytes(logs[1].read_bytes()+b"\nwgpu error: Validation Error")
            step.write_text(json.dumps({**row, "stderr_sha256":golden.sha(logs[1])}))
            with self.assertRaises(ValueError):
                golden.process(path, "high", "noon", session, "vulkan")

    def test_cloud_layer_set_cannot_omit_or_duplicate_a_world(self):
        layers = [dict(body="cubeplanet:"+k) for k in (
            "heimat", "cinder", "ignis", "thalassa", "glacia", "zephyr")]
        golden.cloud_set(layers)
        for invalid in [layers[:-1], layers[1:]+layers[1:2], layers+layers[:1]]:
            with self.assertRaises(ValueError):
                golden.cloud_set(invalid)

    def test_distance_softening_rechecks_mask_against_binary_samples(self):
        a = np.zeros((16,32,8), dtype="<f4")
        b = a[:,:,:4].astype("<f2")
        m = np.zeros((16,32,4), dtype=np.uint8)
        m[:,:,3] = 255
        b[4,3,1] = 0.5
        m[4,3,0:2] = 255
        counts = dict(eligible=1, eligible_changes=1, protected_changes=0, mixed=0)
        golden.soft_outputs(counts, a.tobytes(), b.tobytes(), m)
        for corrupt in (a.tobytes()[:-1], a.tobytes()+bytes(1)):
            with self.assertRaises(ValueError):
                golden.soft_outputs(counts, corrupt, b.tobytes(), m)
        for c in (0,1,2,3):
            bad = b.copy()
            bad[0,7,c] = 1
            with self.assertRaises(ValueError):
                golden.soft_outputs(counts, a.tobytes(), bad.tobytes(), m)
        m[4,3,0] = 0
        with self.assertRaises(ValueError):
            golden.soft_outputs(counts, a.tobytes(), b.tobytes(), m)

    def test_cloud_masks_use_one_row_and_cannot_replace_the_main_frame(self):
        with patch.object(golden.Image, "open") as op:
            im = op.return_value.__enter__.return_value
            im.format, im.size = "PNG", (7, 1)
            im.convert.return_value = np.zeros((1, 7, 4), dtype=np.uint8)
            self.assertEqual(golden.image(Path("fixture.png"), size=(7, 1)).shape, (1, 7, 4))
            with self.assertRaises(ValueError):
                golden.image(Path("capture.png"))

    def test_cloud_reports_need_all_original_vectors_and_results(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            layer = dict(fixture_positions="locations", inputs_and_results="data",
                         samples=1, candidates=2, mask_png="mask")
            mask = np.array([[[255,255,255,255], [0,255,0,255]]], dtype=np.uint8)
            (root/"locations").write_bytes(bytes(2*9*4*4))
            (root/"data").write_bytes(bytes(2*22*4))
            evidence = lambda name: root/name
            golden.cloud_inputs(layer, evidence, mask)
            with self.assertRaises(ValueError):
                golden.cloud_inputs({**layer, "samples":2}, evidence, mask)
            with self.assertRaises(ValueError):
                golden.cloud_inputs(layer, evidence, mask[:, :1])
            (root/"locations").write_bytes(bytes(9*4*4))
            with self.assertRaises(ValueError):
                golden.cloud_inputs(layer, evidence, mask)
            (root/"locations").write_bytes(bytes(2*9*4*4))
            (root/"data").write_bytes(bytes(2*21*4))
            with self.assertRaises(ValueError):
                golden.cloud_inputs(layer, evidence, mask)

    def test_u23_inclusive_limit_counts_pixels_once(self):
        a = np.zeros((2, 1000, 4), dtype=np.uint8)
        b = a.copy()
        b[0, 0] = (2, 2, 2, 0)
        self.assertEqual(golden.compare(a, b), dict(changed=1, pixels=2000, max_delta=2, passed=True))
        self.assertFalse(golden.compare(a[:, :-1], b[:, :-1])["passed"])
        b[0, 1, 0] = 1
        self.assertFalse(golden.compare(b, a)["passed"])

    def test_wide_pixel_error_fails_even_at_low_fraction(self):
        a = np.full((2, 2000, 4), 255, dtype=np.uint8)
        b = a.copy()
        b[1, 10, 0] = 252
        self.assertFalse(golden.compare(a, b)["passed"])
        self.assertEqual(golden.compare(b, a)["max_delta"], 3)
        with self.assertRaises(ValueError):
            golden.compare(b, a[:, :-1])

    def test_g1_is_thirty_separate_processes_and_g5_adds_ten(self):
        matrix = list(golden.matrix())
        self.assertEqual(len(set(matrix)), 40)
        for tier in golden.TIERS:
            for name in golden.SHOTS:
                self.assertIn((tier, name, 1), matrix)
                self.assertEqual((tier, name, 2) in matrix, tier in golden.REPEATS)

    def test_empty_tree_cannot_pass_or_pretend_to_be_an_approved_set(self):
        with TemporaryDirectory() as tmp:
            report = golden.evaluate(Path(tmp))
            self.assertFalse(report["g1_numeric"])
            self.assertFalse(report["g5_rendered"])
            self.assertEqual(len(report["errors"]), 40)
            self.assertEqual(report["owner_approval"], "pending")

    def test_masks_are_checked_against_the_report(self):
        mask = np.array([[1, 3], [3, 0]], dtype=np.uint8)
        rows = [{"bit": 0, "samples": 3}, {"bit": 1, "samples": 2}]
        golden.validate_mask(mask, rows)
        with self.assertRaises(ValueError):
            golden.validate_mask(mask, rows[:1])
        rows[1]["samples"] = 1
        with self.assertRaises(ValueError):
            golden.validate_mask(mask, rows)

    def test_camera_and_settings_change_invalidate_repeats(self):
        expected = dict.fromkeys(golden.IDENTITY, "same")
        golden.same_capture(expected, expected)
        for key in ("position", "orientation", "adapter", "settings_hash", "settings", "tick", "fraction",
                    "enabled_features", "displayed_system_position", "displayed_system_orientation", "displayed_fov_y"):
            with self.subTest(key=key):
                with self.assertRaises(ValueError):
                    golden.same_capture(expected, {**expected, key: "different"})


if __name__ == "__main__":
    unittest.main()
