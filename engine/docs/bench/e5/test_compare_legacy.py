"""CPU-only tests for LICHT §12 G6(b). No GPU work or image writing."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

import compare_legacy as legacy


def record(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


class ThresholdTests(unittest.TestCase):
    def test_exact_limit_is_inclusive_and_peak_is_only_diagnostic(self):
        old = np.zeros((2, 1000, 4), dtype=np.uint8)
        new = old.copy()
        new[0, 1] = (255, 255, 255, 255)
        report = legacy.compare(old, new)
        self.assertEqual(report["changed"], 1)
        self.assertEqual(report["pixels"], 2000)
        self.assertEqual(report["max_delta"], 255)
        self.assertTrue(report["passed"])
        self.assertFalse(legacy.compare(old[:, :-1], new[:, :-1])["passed"])
        new[1, 0, 3] = 1
        self.assertFalse(legacy.compare(old, new)["passed"])
        with self.assertRaises(ValueError):
            legacy.compare(old, new[1:])

    def test_adapter_line_matters_not_the_shader_compiler(self):
        line = "[INFO cp_render::gpu::context] GPU device ready: GTX on vulkan, DX12 shader compiler fxc"
        self.assertEqual(legacy.backend_of(line), "vulkan")
        for text in ("DX12 shader compiler", line + "\n" + line, line.replace("vulkan", "unknown"),
                     line + " fallback on dx12, unknown"):
            with self.assertRaises(ValueError):
                legacy.backend_of(text)

    def test_bad_manifest_or_png_never_becomes_a_match(self):
        for raw in (b'{"00.png":"A","00.png":"B"}', b'{"value":NaN}', b"[]"):
            with self.assertRaises(ValueError):
                legacy.data(raw)
        with self.assertRaises(ValueError):
            legacy.decode(b"invalid image")


class ProvenanceTests(unittest.TestCase):
    """Provide real manifests, launch logs and hashes, substituting only PNG decode."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        self.beauty = root / "reference/beauty"
        self.beauty.mkdir(parents=True)
        run = self.beauty.parent
        self.tag = "E5-" + "a"*12
        self.package = root / self.tag
        self.trial = self.package / "series"
        self.trial.mkdir(parents=True)
        (self.package / "engine").mkdir()
        self.backend = "vulkan"
        self.cpe = self.package / "cpe.exe"
        self.cpe.write_bytes(b"test executable")
        self.manifest = self.package / "E5-manifest.json"
        record(self.manifest, dict(patch_sha256="a"*64, e4_basis_sha256="b"*64))
        self.proof = dict(tag=self.tag, sha256=legacy.sha(self.cpe), log="example.log",
                          manifest=legacy.sha(self.manifest), build_sha256="c"*64)
        record(self.package / "binary.json", self.proof)
        self.receipt = self.trial / "session.json"
        self.release = run / "release.sha"
        self.release.write_text("d"*64, encoding="ascii")
        record(run / "inputs.json", {"Cargo.toml": "e"*64})
        window = run / "pair/l36/probe-window.jsonl"
        window.parent.mkdir(parents=True)
        record(window, dict(kind="window", git_head="f"*40, git_dirty=True))
        self.expected = {}
        for i in range(49):
            shot = self.beauty / f"{i:02}.png"
            shot.write_bytes(f"legacy camera {i}".encode())
            self.expected[shot.name] = legacy.sha(shot)
        record(self.beauty / "sha256.json", self.expected)
        self.prepare(self.backend)
        self.pixels = np.zeros((1, 2000, 4), dtype=np.uint8)
        decoder = patch.object(legacy, "decode", return_value=self.pixels)
        self.decode = decoder.start()
        self.addCleanup(decoder.stop)

    def prepare(self, backend):
        lock = dict(step=f"{self.tag}-{backend}-e4compare", checkout=str(self.package / "engine"), pid=120)
        record(self.receipt, dict(binary=self.proof, phase="e4compare", provisional=True,
                                  lock=lock, backend=backend, runner="b"*64))
        ready = f"[INFO cp_render::gpu::context] GPU device ready: GTX on {backend}, DX12 shader compiler fxc\n"
        for i in range(49):
            ref = self.beauty / f"{i:02}.png"
            out = self.trial / f"e4-{i:02}.png"
            out.write_bytes(f"candidate camera {i}".encode())

            def written(path):
                return f"[INFO cp_app] wrote {path} ({path.stat().st_size} bytes)\n"

            log = self.beauty.parent / f"beauty-{i:02}.log"
            log.write_text(ready + written(ref) + str(ref) + "\n", encoding="utf-8")
            err, stdout = out.with_suffix(".stderr"), out.with_suffix(".stdout")
            err.write_text(ready + written(out), encoding="utf-8")
            stdout.write_text(str(out) + "\n", encoding="utf-8")
            record(out.with_suffix(".step.json"), dict(
                argv=[str(self.cpe), "universe", "shot", "--camera", str(i), "--out", str(out)],
                binary_sha256=self.proof["sha256"], stderr_sha256=legacy.sha(err),
                stdout_sha256=legacy.sha(stdout), output_sha256=legacy.sha(out), pid=400+i,
                exit_code=0, backend=backend, start=f"2026-12-17T22:{i:02}:01+01:00",
                end=f"2026-12-17T22:{i:02}:04+01:00"))

    def evaluate(self, backend="vulkan"):
        report = legacy.evaluate(self.beauty, self.trial, backend)
        self.assertTrue(report["provisional"])
        self.assertFalse(report["g6_approved"])
        return report

    def test_dx12_supplement_needs_its_own_logs_and_the_original_release(self):
        run = self.beauty.parent
        self.beauty = run / "beauty-dx12-20261217-230000"
        self.beauty.mkdir()
        for item in (run/"beauty").iterdir():
            (self.beauty/item.name).write_bytes(item.read_bytes())
        self.prepare("dx12")
        # A log beside an unrelated Vulkan series is never evidence for this one.
        self.assertFalse(self.evaluate("dx12")["numeric_passed"])
        logs = {}
        for i in range(49):
            name = f"beauty-{i:02}.log"
            path = self.beauty / name
            path.write_bytes((run / name).read_bytes())
            logs[name] = legacy.sha(path)
        proof = dict(release_sha256="d"*64, backend="dx12", provisional=True,
                     lock=dict(step="E4-dx12-reference",pid=234),
                     inputs_sha256=legacy.sha(run/"inputs.json"),
                     manifest_sha256=legacy.sha(self.beauty/"sha256.json"),logs=logs)
        record(self.beauty/"capture.json",proof)
        report = self.evaluate("dx12")
        self.assertTrue(report["numeric_passed"], report["errors"])
        for field in ("inputs_sha256","release_sha256","manifest_sha256"):
            record(self.beauty/"capture.json",{**proof,field:"f"*64})
            self.assertFalse(self.evaluate("dx12")["numeric_passed"])
        record(self.beauty/"capture.json",proof)
        (self.beauty/"beauty-02.log").write_bytes(b"edited")
        self.assertFalse(self.evaluate("dx12")["numeric_passed"])

    def test_full_set_is_provisional_even_on_exact_agreement(self):
        report = self.evaluate()
        self.assertTrue(report["numeric_passed"], report["errors"])
        self.assertEqual(len(report["comparisons"]), 49)
        self.assertEqual(self.decode.call_count, 98)
        self.assertEqual(json.loads(json.dumps(report, allow_nan=False)), report)
        self.assertFalse(self.evaluate("dx12")["numeric_passed"])
        self.prepare("dx12")
        self.assertTrue(self.evaluate("dx12")["numeric_passed"])
        self.assertFalse(self.evaluate("vulkan")["numeric_passed"])

    def test_hashes_alone_do_not_prove_the_requested_backend_or_destination(self):
        proof = legacy.session(self.trial, "vulkan")
        path = self.trial / "e4-00.step.json"
        step = json.loads(path.read_bytes())
        for suffix, before, after in (("stderr", "vulkan", "dx12"), ("stdout", "00.png", "01.png")):
            log = self.trial / ("e4-00." + suffix)
            raw = log.read_bytes()
            log.write_bytes(raw.replace(before.encode(), after.encode()))
            record(path, {**step, suffix + "_sha256":legacy.sha(log)})
            with self.assertRaises(ValueError):
                legacy.trial_frame(self.trial, "00", proof, None)
            log.write_bytes(raw)

    def test_one_camera_exceeding_limit_cannot_hide_in_aggregate(self):
        bad = self.pixels.copy()
        bad[0, :2, 1] = 1
        self.decode.side_effect = lambda raw: bad if raw == b"candidate camera 48" else self.pixels
        result = self.evaluate()
        self.assertEqual(result["status"], "provisional_difference")
        self.assertEqual(result["comparisons"]["48"]["changed"], 2)
        self.assertFalse(result["numeric_passed"])

    def test_missing_and_modified_evidence_never_passes(self):
        for path in (self.beauty / "48.png", self.beauty / "sha256.json", self.release,
                     self.trial / "e4-02.step.json", self.trial / "e4-03.png",
                     self.trial / "e4-04.stdout", self.trial / "e4-05.stderr",
                     self.receipt, self.manifest, self.cpe):
            original = path.read_bytes()
            try:
                path.unlink()
                with self.subTest(missing=path.name):
                    self.assertFalse(self.evaluate()["numeric_passed"])
                path.write_bytes(b"wrong evidence")
                with self.subTest(modified=path.name):
                    self.assertFalse(self.evaluate()["numeric_passed"])
            finally:
                path.write_bytes(original)

    def test_trial_rejects_mixed_starts_or_foreign_commands(self):
        path = self.trial / "e4-07.step.json"
        step = json.loads(path.read_bytes())
        for change in (dict(exit_code=1), dict(pid=0), dict(backend="dx12"),
                       dict(binary_sha256="1"*64), dict(output_sha256="1"*64),
                       dict(start="2026-12-17T22:06:02+01:00"),
                       dict(end=step["start"]), dict(argv=step["argv"] + ["--e5"]),
                       dict(argv=step["argv"][:-1] + ["e4-07.png"])):
            with self.subTest(change=change):
                record(path, {**step, **change})
                self.assertFalse(self.evaluate()["numeric_passed"])
        record(path, step)
        session = json.loads(self.receipt.read_bytes())
        for change in (dict(phase="numbered"), dict(backend="dx12"), dict(provisional=False)):
            record(self.receipt, {**session, **change})
            self.assertFalse(self.evaluate()["numeric_passed"])

    def test_missing_or_mixed_e4_backend_is_unmeasured(self):
        path = self.beauty.parent / "beauty-14.log"
        path.write_text(path.read_text(encoding="utf-8").replace("vulkan", "dx12"), encoding="utf-8")
        self.assertEqual(self.evaluate()["status"], "unmeasured")
        path.unlink()
        self.assertFalse(self.evaluate()["numeric_passed"])


if __name__ == "__main__":
    unittest.main()
