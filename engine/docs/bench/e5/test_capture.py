"""CPU-only contract tests between the capture runner and the reader."""
from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
import os
import sys
import unittest
from unittest.mock import patch

import capture
import golden


class Tests(unittest.TestCase):
    def test_each_phase_takes_its_own_matrix(self):
        self.assertEqual([len(capture.cases(p)) for p in ("golden", "focus", "own-scale")], [40, 5, 25])
        self.assertEqual({tier for tier, _, _ in capture.cases("own-scale")}, set(golden.TIERS))

    def test_captures_stay_at_night(self):
        for hour, night in ((21, False), (22, True), (0, True), (5, True), (6, False), (14, False)):
            self.assertEqual(capture.is_night(datetime(2026, 12, 19, hour)), night)

    def test_a_step_passes_the_reader_of_its_phase_only(self):
        for phase in ("golden", "focus", "own-scale"):
            with TemporaryDirectory() as tmp:
                out = Path(tmp).resolve()/"high-noon-1.png"
                argv = capture.command(Path("cpe.exe"), phase, "high", "noon", out)
                # A stand-in process writes the output. The recorded command stays the real one.
                fake = [sys.executable, "-c", f"open({str(out)!r},'wb').write(b'x')"]
                step = capture.run(fake, out, "a"*64, "vulkan", dict(os.environ))
                step["argv"] = argv
                capture.record(out.with_suffix(".step.json"), step)
                session = dict(phase=phase, backend="vulkan", binary=dict(sha256="a"*64))
                files = {out.name: golden.sha(out)}
                golden.process(out, "high", "noon", session, "vulkan", files, phase=phase)
                other = "golden" if phase == "own-scale" else "own-scale"
                with self.assertRaises(ValueError):
                    golden.process(out, "high", "noon", dict(session, phase=other), "vulkan",
                                   files, phase=other)

    def test_no_capture_without_the_gpu_lock(self):
        with TemporaryDirectory() as tmp, patch.dict(os.environ, clear=False) as env:
            env.pop("CP_GPU_LOCK", None)
            new = Path(tmp)/"set"
            with patch.object(sys, "argv", ["capture.py", "own-scale", str(new)]):
                with self.assertRaisesRegex(ValueError, "gpu-lock"):
                    capture.main()
            self.assertFalse(new.exists())


if __name__ == "__main__":
    unittest.main()
