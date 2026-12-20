"""Take one E5 image set for golden.py. Night only, under the machine-wide GPU lock.

Build first (cargo build --release -p cp-app), then run from engine/ through gpu-lock.ps1:

    powershell -NoProfile -ExecutionPolicy Bypass -File docs/bench/e4/pair/gpu-lock.ps1
        -Step e5-own-scale -Exe python
        -ArgList "-B -X utf8 docs/bench/e5/capture.py own-scale target/e5/own-scale"

Phases: golden (40 captures at 100 %), focus (High once), own-scale (every tier once at its
own render scale). Each capture is a separate cpe process. The directory must be new. It
receives the images, their receipts, session.json and evaluation.json. Exit 0 means that
every check of golden.py passed. Neither the runner nor the reader approves an image.
"""
import argparse
from datetime import datetime
import json
import os
from pathlib import Path
import subprocess
import sys

import golden

ENGINE = Path(__file__).resolve().parents[3]


def is_night(now):
    return now.hour >= 22 or now.hour < 6


def cases(phase):
    if phase == "own-scale":
        return list(golden.own_matrix())
    if phase == "focus":
        return [("high", name, 1) for name in golden.SHOTS]
    return list(golden.matrix())


def command(cpe, phase, tier, name, out):
    scale = ["--scale", "own"] if phase == "own-scale" else []
    return [str(cpe), "universe", "shot", "--e5", name, "--tier", tier, *scale, "--out", str(out)]


def record(path, data):
    with path.open("x", encoding="utf-8") as f:
        json.dump(data, f, indent=2, allow_nan=False)
        f.write("\n")


def artifacts(out):
    """The image and every file the engine wrote beside it."""
    return {p.name: golden.sha(p) for p in sorted(out.parent.iterdir())
            if p.name == out.name or p.name.startswith(out.name + ".")}


def run(argv, out, binary, backend, env):
    logs = {ext: out.with_suffix("." + ext) for ext in ("stdout", "stderr")}
    start = datetime.now().astimezone().isoformat()
    with logs["stdout"].open("xb") as stdout, logs["stderr"].open("xb") as stderr:
        child = subprocess.Popen(argv, cwd=ENGINE, env=env, stdout=stdout, stderr=stderr)
        code = child.wait()
    end = datetime.now().astimezone().isoformat()
    files = artifacts(out)
    return dict(start=start, end=end, argv=argv, pid=child.pid, exit_code=code,
                backend=backend, binary_sha256=binary, output_sha256=files.get(out.name),
                artifacts_sha256=files,
                **{ext + "_sha256": golden.sha(path) for ext, path in logs.items()})


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("phase", choices=("golden", "focus", "own-scale"))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--cpe", type=Path, default=ENGINE/"target/release/cpe.exe")
    parser.add_argument("--backend", choices=("vulkan", "dx12"), default="vulkan")
    args = parser.parse_args()
    golden.require(os.environ.get("CP_GPU_LOCK"), "start this through gpu-lock.ps1")
    cpe = args.cpe.resolve()
    root = args.directory.resolve()
    root.mkdir(parents=True)
    binary = golden.sha(cpe)
    record(root/"session.json", dict(phase=args.phase, backend=args.backend, provisional=True,
                                     binary=dict(path=cpe.name, sha256=binary),
                                     runner=golden.sha(Path(__file__))))
    # No setting of the caller's shell may reach a capture.
    env = {k: v for k, v in os.environ.items() if not k.startswith("CP_") or k == "CP_GPU_LOCK"}
    env.update(CP_BACKEND=args.backend, CP_LOG="info")
    for tier, name, index in cases(args.phase):
        golden.require(is_night(datetime.now()), "captures run between 22:00 and 06:00")
        golden.require(golden.sha(cpe) == binary, "the binary changed during the set")
        out = root/(golden.key(tier, name, index) + ".png")
        print(datetime.now().isoformat(timespec="seconds"), out.name, flush=True)
        step = run(command(cpe, args.phase, tier, name, out), out, binary, args.backend, env)
        record(out.with_suffix(".step.json"), step)
        if step["exit_code"]:
            print("failed, see", out.with_suffix(".stderr"), flush=True)
    result, passed = golden.audit(root)
    record(root/"evaluation.json", result)
    verdicts = {k: v for k, v in result.items() if isinstance(v, bool)}
    print(json.dumps(dict(verdicts, coverage=result["coverage"], errors=result["errors"]), indent=2))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
