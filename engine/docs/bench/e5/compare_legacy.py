"""Offline provisional LICHT §12 G6(b) comparison of the default E4 preset.

python.exe -B -X utf8 docs/bench/e5/compare_legacy.py BEAUTY TRIAL --backend vulkan

BEAUTY contains the 49 original PNGs and sha256.json. Its parent is the
E4 run. TRIAL is a Trial.py e4compare directory inside its E5 package.
Use a separate invocation and a matching E4 reference for each backend.
Exit 0 means only a complete numeric match for this one backend. An accepted
E4 baseline and a repeat on both backends are separate owner decisions.
"""
import argparse
import datetime as dt
import hashlib
from io import BytesIO
import json
from pathlib import Path
import re
import sys

import numpy as np
from PIL import Image


BACKENDS = ("vulkan", "dx12")
CAMERAS = tuple(f"{i:02}" for i in range(49))
INVALID = (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError)


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def sha(path):
    return digest(path.read_bytes())


def sha_value(value):
    require(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value), "invalid SHA-256")
    return value


def data(raw):
    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "duplicate JSON key")
        return obj

    def reject(s):
        raise ValueError(f"non-finite JSON number: {s}")
    obj = json.loads(raw, object_pairs_hook=unique, parse_constant=reject)
    require(isinstance(obj, dict), "expected JSON object")
    return obj


def backend_of(text):
    # The same Vulkan log line also mentions the DX12 shader compiler.
    prefix = "[INFO cp_render::gpu::context] GPU device ready: "
    devices = [line for line in text.splitlines() if line.startswith(prefix)]
    require(len(devices) == 1, "missing or ambiguous device record")
    declared = re.findall(r" on ([^,\s]+), ", devices[0])
    require(len(declared) == 1 and declared[0] in BACKENDS, "unknown or ambiguous device backend")
    return declared[0]


def decode(raw):
    require(raw[:8] == b"\x89PNG\r\n\x1a\n" and raw[12:16] == b"IHDR"
            and raw[16:26] == bytes.fromhex("00000780 00000438 08 06"), "expected 1080p RGBA8 PNG")
    with Image.open(BytesIO(raw)) as im:
        require(im.format == "PNG" and im.mode == "RGBA" and im.size == (1920, 1080) and im.n_frames == 1,
                "invalid E4 image dimensions or format")
        return np.asarray(im)


def compare(old, new):
    require(old.shape == new.shape and old.ndim == 3 and old.shape[2] == 4 and old.size > 0
            and old.dtype == new.dtype == np.uint8, "expected matching RGBA8 images")
    delta = np.abs(np.subtract(old, new, dtype=np.int16))
    changed = int(np.count_nonzero(delta.any(axis=2)))
    pixels = old.shape[0] * old.shape[1]
    # G6(b) uses a per-camera pixel limit. The G1 channel limit does not apply.
    return dict(changed=changed, pixels=pixels, max_delta=int(delta.max()),
                changed_percent=100.0 * changed / pixels, passed=changed * 2000 <= pixels)


def reference(beauty):
    run = beauty.parent
    raw = (beauty / "sha256.json").read_bytes()
    images = data(raw)
    require(set(images) == {n + ".png" for n in CAMERAS}, "incomplete E4 camera manifest")
    for value in images.values():
        sha_value(value)
    release = sha_value((run / "release.sha").read_text(encoding="ascii").strip())
    # E4-Gates.py retained the first failed preflight as inputs.json. The
    # continued run built the release against the second input manifest.
    inputs = run / ("inputs-2.json" if (run / "continued.json").exists() else "inputs.json")
    dirty = inputs.read_bytes()
    files = data(dirty)
    require(files, "empty E4 inputs")
    for value in files.values():
        sha_value(value)
    with (run / "pair/l36/probe-window.jsonl").open("rb") as f:
        line = f.readline()
    window = data(line)
    require(window["kind"] == "window" and re.fullmatch("[0-9a-f]{40}", window["git_head"])
            and type(window["git_dirty"]) is bool, "missing E4 integration revision")
    if run.name == "run-20261217-074557":
        # Bind this known pre-acceptance run even if a well-formed hash
        # has been substituted. These pins confer no approval on the set.
        require(release == "233e54deacaf73dff603f84be91b3ff856f9f9121b3d078045ae25fa47e1c31d"
                and digest(raw) == "497ea6b94ef93db4436f346248a906aacd293d04f65835945d21721061a6a669"
                and digest(dirty) == "cd0378ddce4d69d5bb3d2bb7f0c65d7f523b148d9ed396dda7c4d26ad8462ff1"
                and window["git_head"] == "c02699067efa8a66e5d3d6db2cc8bd0fe9f653cd"
                and window["git_dirty"], "changed provisional E4 inputs")
    return images, dict(run=run.name, release_sha256=release, manifest_sha256=digest(raw),
                        inputs=inputs.name, inputs_sha256=digest(dirty), git_head=window["git_head"],
                        git_dirty=window["git_dirty"], window_header_sha256=digest(line))


def supplement(beauty, proof, backend):
    """Keep the per-shot DX12 logs apart from the first series of the same E4 run."""
    if not beauty.name.startswith("beauty-dx12-"):
        return
    require(backend == "dx12" and re.fullmatch(r"beauty-dx12-[0-9]{8}-[0-9]{6}",beauty.name),
            "wrong backend or capture name")
    raw = (beauty/"capture.json").read_bytes()
    receipt = data(raw)
    require(receipt["provisional"] is True and receipt["backend"] == backend
            and receipt["lock"]["step"] == "E4-dx12-reference" and receipt["lock"]["pid"] > 0,
            "missing DX12 recording")
    for key in ("inputs_sha256","release_sha256","manifest_sha256"):
        require(receipt[key] == proof[key], "changed DX12 reference "+key)
    require(receipt["logs"] == {p.name:sha(p) for p in (beauty/f"beauty-{i}.log" for i in CAMERAS)},
            "changed DX12 camera log")
    proof["dx12_receipt_sha256"] = digest(raw)


def reference_frame(beauty, camera, expected, backend):
    path = beauty / (camera + ".png")
    raw = path.read_bytes()
    require(digest(raw) == expected, "E4 image hash mismatch")
    logs = beauty if beauty.name.startswith("beauty-dx12-") else beauty.parent
    log = (logs / f"beauty-{camera}.log").read_bytes()
    text = log.decode("utf-8-sig")
    require(backend_of(text) == backend, "wrong reference backend")
    # Use the per-camera device log, never the backend of an unrelated
    # probe, a directory name or the command-line request by itself.
    marker = f"[INFO cp_app] wrote {path} ({len(raw)} bytes)"
    require(text.splitlines()[-2:] == [marker, str(path)], "wrong E4 output log")
    return decode(raw), dict(sha256=expected, log_sha256=digest(log), backend=backend)


def session(trial, backend):
    package = trial.parent
    raw = (trial / "session.json").read_bytes()
    info = data(raw)
    require(info["phase"] == "e4compare" and info["backend"] == backend
            and info["provisional"] is True, "wrong comparison session")
    proof = data((package / "binary.json").read_bytes())
    require(info["binary"] == proof, "foreign package proof")
    tag = proof["tag"]
    manifest = (package / "E5-manifest.json").read_bytes()
    source = data(manifest)
    patch = sha_value(source["patch_sha256"])
    require(tag == package.name == "E5-" + patch[:12] and digest(manifest) == proof["manifest"]
            and sha(package / "cpe.exe") == proof["sha256"], "package digest mismatch")
    lock = info["lock"]
    require(lock["step"] == f"{tag}-{backend}-e4compare"
            and Path(lock["checkout"]) == package / "engine"
            and type(lock["pid"]) is int and lock["pid"] > 0, "wrong lock owner")
    return dict(session_sha256=digest(raw), binary_sha256=proof["sha256"], runner=sha_value(info["runner"]),
                build_sha256=sha_value(proof["build_sha256"]), manifest_sha256=digest(manifest),
                patch_sha256=patch, e4_basis_sha256=sha_value(source["e4_basis_sha256"]),
                tag=tag, backend=backend, lock_pid=lock["pid"])


def trial_frame(trial, camera, proof, previous):
    path = trial / f"e4-{camera}.png"
    receipt = path.with_suffix(".step.json").read_bytes()
    step = data(receipt)
    backend = proof["backend"]
    command = [str(trial.parent / "cpe.exe"), "universe", "shot", "--camera",
               str(int(camera)), "--out", str(path)]
    require(step["argv"] == command, "wrong E4 preset, arguments or output")
    require(step["backend"] == backend and step["binary_sha256"] == proof["binary_sha256"],
            "inconsistent launch identity")
    require(type(step["exit_code"]) is int and step["exit_code"] == 0
            and type(step["pid"]) is int and step["pid"] > 0 and step["pid"] != proof["lock_pid"],
            "missing or failed process")
    start = dt.datetime.fromisoformat(step["start"])
    end = dt.datetime.fromisoformat(step["end"])
    require(start.utcoffset() is not None and end.utcoffset() is not None and start < end
            and (previous is None or previous <= start), "invalid or overlapping launch times")
    err = path.with_suffix(".stderr").read_bytes()
    out = path.with_suffix(".stdout").read_bytes()
    raw = path.read_bytes()
    require(digest(err) == step["stderr_sha256"] and digest(out) == step["stdout_sha256"]
            and digest(raw) == step["output_sha256"], "trial artifacts changed")
    text = err.decode("utf-8-sig")
    require(backend_of(text) == backend, "wrong actual trial backend")
    require(out.decode("utf-8-sig").splitlines() == [str(path)] and
            f"[INFO cp_app] wrote {path} ({len(raw)} bytes)" in text.splitlines(),
            "trial produced a different output")
    meta = dict(sha256=digest(raw), step_sha256=digest(receipt), stdout_sha256=digest(out),
                stderr_sha256=digest(err), backend=backend, pid=step["pid"],
                start=step["start"], end=step["end"])
    return decode(raw), meta, end


def evaluate(beauty, trial, backend):
    errors, comparisons = {}, {}
    report = dict(schema=1, gate="G6(b)", backend=backend, provisional=True, g6_approved=False,
                  status="unmeasured", numeric_passed=False, limit_percent=0.05, cameras=len(CAMERAS),
                  scope="One provisional backend. Repeat on Vulkan and DX12 with accepted E4 references.",
                  errors=errors, comparisons=comparisons)
    try:
        require(backend in BACKENDS, "choose vulkan or dx12")
        beauty, trial = Path(beauty).resolve(), Path(trial).resolve()
        images, report["reference"] = reference(beauty)
        supplement(beauty, report["reference"], backend)
        if report["reference"]["run"] == "run-20261217-074557":
            require(backend == "vulkan", "the provisional 2026-12-17 reference covers Vulkan only")
        report["trial"] = session(trial, backend)
    except INVALID as exc:
        errors["series"] = str(exc)
        return report
    previous = None
    for camera in CAMERAS:
        try:
            old, ref = reference_frame(beauty, camera, images[camera + ".png"], backend)
            new, step, previous = trial_frame(trial, camera, report["trial"], previous)
            comparisons[camera] = dict(reference=ref, trial=step, **compare(old, new))
        except INVALID as exc:
            errors[camera] = str(exc)
    if not errors and len(comparisons) == len(CAMERAS):
        passed = all(row["passed"] for row in comparisons.values())
        report.update(numeric_passed=passed,
                      status="provisional_match" if passed else "provisional_difference")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("beauty", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--backend", required=True, choices=BACKENDS)
    args = parser.parse_args()
    result = evaluate(args.beauty, args.trial, args.backend)
    json.dump(result, sys.stdout, indent=2, allow_nan=False)
    print()
    return 0 if result["numeric_passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
