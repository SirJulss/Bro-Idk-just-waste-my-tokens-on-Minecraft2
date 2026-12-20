"""C20 offline review of the original E5 camera poses 4 and 5.

Run python.exe -B -X utf8 docs/bench/e5/rim.py NUMBERED_TRIAL
The reader leaves every input untouched. Exit 0 means both measurements
are available. The numeric observations and the G7 decision are separate.
"""
import argparse
from datetime import datetime
import hashlib
from io import BytesIO
import json
import math
from pathlib import Path
import re
import sys

import numpy as np
from PIL import Image


INVALID = (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError)
WEIGHTS = np.array([2126, 7152, 722], dtype=np.int64)
SIDES = ("left", "right", "top", "bottom")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def data(path):
    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), "duplicate JSON key")
        return obj

    def reject(s):
        raise ValueError(f"non-finite JSON number: {s}")
    obj = json.loads(path.read_bytes(), object_pairs_hook=unique, parse_constant=reject)
    require(isinstance(obj, dict), "expected a JSON object")
    return obj


def decode_png(raw):
    require(raw[:8] == b"\x89PNG\r\n\x1a\n" and raw[12:16] == b"IHDR"
            and raw[16:26] == bytes.fromhex("00000780 00000438 08 06"), "expected 1080p RGBA8 PNG")
    with Image.open(BytesIO(raw)) as im:
        require(im.format == "PNG" and im.mode == "RGBA" and im.n_frames == 1, "wrong PNG format")
        return np.asarray(im)[:, :, :3]


OFFSETS = "Row-major u8. (dx+2) | ((dy+2)<<3), relative to the render centre."


def scaled_resolve(meta):
    """Follow the selected pass even when ceil rounding leaves both extents unchanged."""
    size = (meta["width"], meta["height"])
    render = tuple(meta["render_size"])
    scaled = render != size
    settings = meta.get("settings", {})
    if "render_scale" in settings:
        value = settings["render_scale"]
        require(type(value) in (float, int) and 0.5 <= value <= 2., "invalid render scale")
        # Match RenderSettings::scale_ratio on the recorded f32, including
        # for captures predating the explicit pass flag.
        ratio = math.floor(float(np.float32(value)) * 10000 + 0.5)
        require(render == tuple((n*ratio+9999)//10000 for n in size),
                "render scale and dimensions disagree")
        scaled = ratio != 10000
    flag = meta.get("scaled_resolve", scaled)
    require(type(flag) is bool and (flag or render == size)
            and ("render_scale" not in settings or flag == scaled), "invalid resolve mode")
    return flag


def decode_offsets(meta, raw):
    """Validate packed inspection offsets against both raster and filter bounds."""
    w,h = meta["width"],meta["height"]
    rw,rh = meta["render_size"]
    require(len(raw) == w*h and scaled_resolve(meta), "invalid scaled offset payload")
    packed = np.frombuffer(raw,dtype=np.uint8).reshape(h,w)
    offsets = np.stack((packed & 7,packed >> 3),axis=-1).astype(np.int8)-2
    require(np.all(abs(offsets) <= 2), "foreground offset outside the resolve neighbourhood")
    for axis,(render,output) in enumerate(((rw,w),(rh,h))):
        require(type(render) is int and render > 0, "invalid render dimensions")
        px = np.arange(output, dtype=np.int64)
        if axis:
            px = px[:,None]
        chosen = (2*px+1)*render//(2*output) + offsets[:,:,axis]
        require(np.all((chosen >= 0) & (chosen < render)), "foreground outside the render grid")
        jitter = meta["jitter_ndc"][axis] * (0.5 if axis == 0 else -0.5)
        centre = ((px+.5)/output+jitter)*render
        # Cover f32 projection rounding and the receipt's NDC decimal encoding.
        radius = .5*(1+render/output)
        require(np.all(abs(chosen+.5-centre) <= radius + 4*np.finfo(np.float32).eps*render),
                "foreground outside the resolve footprint")
    return offsets


def project(meta, offsets=None):
    """Intersect the reference cube in body metres independently of observed terrain."""
    w, h = meta["width"], meta["height"]
    rw, rh = meta["render_size"]
    require(all(type(k) is int and k > 0 for k in (w, h, rw, rh)), "invalid dimensions")
    p = np.asarray(meta["position"], dtype=float)
    q = np.asarray(meta["orientation"], dtype=float)
    jitter = np.asarray(meta["jitter_ndc"], dtype=float)
    require(p.shape == (3,) and q.shape == (4,) and jitter.shape == (2,)
            and np.isfinite(np.concatenate([p, q, jitter])).all(), "invalid camera")
    r, fov = float(meta["half_edge_m"]), float(meta["fov_y"])
    require(0 < fov < math.pi and 0 < r < max(abs(p)), "invalid reference cube")
    norm = np.linalg.norm(q)
    require(math.isclose(norm, 1, abs_tol=1e-5), "invalid pose rotation")
    x, y, z, s = q / norm
    rotation = np.array([
        [1-2*(y*y+z*z), 2*(x*y-z*s), 2*(x*z+y*s)],
        [2*(x*y+z*s), 1-2*(x*x+z*z), 2*(y*z-x*s)],
        [2*(x*z-y*s), 2*(y*z+x*s), 1-2*(x*x+y*y)],
    ])

    def ndc(render, output):
        texel = (2*np.arange(output)+1) * render // (2*output)
        return (2*texel+1)/render - 1

    # FrameCamera keeps the output aspect even if the scaled dimensions
    # round independently. NDC y increases upwards. Forward is local -Z.
    tan = math.tan(fov / 2)
    dx = (ndc(rw, w) - jitter[0]) * tan * w/h
    dy = (-ndc(rh, h) - jitter[1]) * tan
    hit = np.zeros((h, w), dtype=bool)
    for begin in range(0, h, 64):
        block = hit[begin:begin+64]
        u,v = dx,dy[begin:begin+64,None]
        if offsets is not None:
            d = offsets[begin:begin+64]
            u = u + d[:,:,0]*(2*tan*w/h/rw)
            v = v - d[:,:,1]*(2*tan/rh)
        near = np.zeros(block.shape)
        far = np.full(block.shape, np.inf)
        for pos, (a, b, c) in zip(p, rotation):
            direction = a*u + b*v - c
            flat = direction == 0
            safe = np.where(flat, 1, direction)
            left, right = (-r-pos)/safe, (r-pos)/safe
            near = np.maximum(near, np.where(flat, 0, np.minimum(left, right)))
            parallel_end = np.inf if abs(pos) <= r else -np.inf
            far = np.minimum(far, np.where(flat, parallel_end, np.maximum(left, right)))
        block[:] = far > near
    return hit


def side(rgb, labels, vertical, reverse):
    """Scan from one screen edge to the outermost target pixel on each line."""
    if vertical:
        rgb, labels = rgb.swapaxes(0, 1), labels.T
    if reverse:
        rgb, labels = rgb[:, ::-1], labels[:, ::-1]
    target = labels == 1
    rows = np.flatnonzero(target.any(axis=1))
    first = target[rows].argmax(axis=1)
    cols = first[:, None] + np.array([-2, -1, 0, 1])
    bounded = (cols[:, 0] >= 0) & (cols[:, -1] < labels.shape[1])
    nearby = labels[rows[:, None], cols.clip(0, labels.shape[1]-1)]
    clear = bounded & (nearby == [0, 0, 1, 1]).all(axis=1)
    blocked = (nearby == 2).any(axis=1)
    stats = dict(crossings=len(rows), lines=int(clear.sum()), clipped=int((~bounded).sum()),
                 obstructed=int(blocked.sum()), unsupported=int((bounded & ~blocked & ~clear).sum()))
    if not clear.any():
        return stats
    rows, cols = rows[clear], cols[clear]
    samples = rgb[rows[:, None], cols].astype(np.int64)
    # Keep integer 1/10000-code units through the inclusive one-code check.
    codes = samples @ WEIGHTS
    peak = np.maximum(codes[:, 1], codes[:, 2])
    excess = peak - np.maximum(codes[:, 0], codes[:, 3])
    rgb_diff = (np.maximum(samples[:, 1], samples[:, 2])
                - np.maximum(samples[:, 0], samples[:, 3]))
    def profile(row):
        x, y = cols[row], int(rows[row])
        if reverse:
            x = labels.shape[1] - 1 - x
        coords = [[y, k] if vertical else [k, y] for k in x.tolist()]
        index = 1 if codes[row, 1] >= codes[row, 2] else 2
        return dict(xy=coords[index], sample_xy=coords, y_codes=(codes[row]/10000).tolist(),
                    rgb=samples[row].tolist(), rgb_excess=rgb_diff[row].tolist(),
                    signed_excess_codes=int(excess[row])/10000)

    # A large downward step elsewhere must not obscure the location of R8.
    brightest = int(excess.argmax())
    return dict(stats, over_one=int((excess > 10000).sum()),
                outside_one=int((np.abs(excess) > 10000).sum()),
                max_overshoot_codes=max(0, int(excess.max())) / 10000,
                max_absolute_codes=int(np.abs(excess).max()) / 10000,
                max_rgb_overshoot=np.maximum(0, rgb_diff.max(axis=0)).tolist(),
                worst=profile(int(np.abs(excess).argmax())),
                overshoot_peak=profile(brightest) if excess[brightest] > 0 else None)


def profiles(rgb, labels):
    sides = {name: side(rgb, labels, i >= 2, i % 2 == 1) for i, name in enumerate(SIDES)}
    usable = [s for s in sides.values() if s["lines"]]
    report = dict(sides=sides, body_pixels=int((labels == 1).sum()),
                  lines=sum(s["lines"] for s in usable))
    if usable:
        for key in ("max_overshoot_codes", "max_absolute_codes"):
            report[key] = max(s[key] for s in usable)
    return report


def assess(rgb, meta, labels, offsets=None):
    require(rgb.dtype == np.uint8 and rgb.shape == (meta["height"], meta["width"], 3),
            "image and pose dimensions differ")
    shape = project(meta, offsets)
    projected = profiles(rgb, shape)
    issues = []
    result = dict(status="unmeasured", within_one_code=None, overshoot_within_one_code=None,
                  projected=projected, issues=issues)
    if scaled_resolve(meta) and offsets is None:
        issues.append("missing scaled foreground offsets")
        return result
    if labels is None:
        issues.append("missing synchronized body mask")
        return result
    require(labels.shape == shape.shape and labels.dtype == np.uint8 and (labels <= 2).all(),
            "invalid body mask")
    observed = profiles(rgb, labels)
    overlap = int((shape & (labels == 1)).sum())
    occluded = int((shape & (labels == 2)).sum())
    result.update(observed=observed, common_body_pixels=overlap, projected_occlusions=occluded,
                  disagreement_pixels=int((shape != (labels == 1)).sum()))
    if type(meta["moon_pixels"]) is not int or meta["moon_pixels"] != observed["body_pixels"]:
        issues.append("body count differs from the synchronized mask receipt")
    if not overlap:
        issues.append("no shared Kiesel pixels")
    if occluded:
        issues.append("other geometry covers the projected body")
    for group in ("projected", "observed"):
        for name, row in result[group]["sides"].items():
            if not row["lines"] or row["clipped"] or row["obstructed"] or (
                    group == "observed" and row["unsupported"]):
                issues.append(f"{group} {name} has missing or obstructed samples")
    if not issues:
        result.update(status="measured", within_one_code=observed["max_absolute_codes"] <= 1,
                      overshoot_within_one_code=observed["max_overshoot_codes"] <= 1)
    return result


def launch(path, number, hashes):
    step_path = path.with_suffix(".step.json")
    step = data(step_path)
    session_path = path.parent / "session.json"
    session = data(session_path)
    require(session["phase"] == "numbered" and step["backend"] == session["backend"]
            and session["backend"] in ("vulkan", "dx12"), "wrong trial session")
    binary = step["binary_sha256"]
    require(binary == session["binary"]["sha256"] and re.fullmatch("[0-9a-f]{64}", binary),
            "different executable")
    argv = step["argv"]
    require(Path(argv[0]).name == "cpe.exe"
            and argv[1:-1] == ["universe", "shot", "--camera", str(number), "--e5",
                               "--tier", "high", "--out"]
            and Path(argv[-1]) == path, "different camera, tier or output")
    start = datetime.fromisoformat(step["start"])
    end = datetime.fromisoformat(step["end"])
    require(start.tzinfo and end.tzinfo and start < end and type(step["pid"]) is int
            and step["pid"] > 0 and type(step["exit_code"]) is int and step["exit_code"] == 0,
            "invalid process record")
    for ext in ("stdout", "stderr"):
        log = path.with_suffix("." + ext)
        require(sha(log) == step[ext+"_sha256"], "changed capture log")
        require(not re.search(rb"validation error|uncaptured wgpu error|device lost|panicked at",
                              log.read_bytes(), re.I), "GPU failure in capture log")
    require(step["output_sha256"] == hashes[path.name], "image digest mismatch")
    if "artifacts_sha256" in step:
        manifest = step["artifacts_sha256"]
        require(isinstance(manifest, dict), "invalid artifact manifest")
        for name, value in hashes.items():
            if name != path.name:
                require(manifest.get(name) == value, f"unverified {name}")
        for name, value in manifest.items():
            require(Path(name).name == name and (name == path.name or name.startswith(path.name+"."))
                    and (path.parent/name).resolve().parent == path.parent,
                    "foreign artifact")
            require(sha(path.parent/name) == value, f"changed {name}")
    return dict(step_sha256=sha(step_path), session_sha256=sha(session_path),
                binary_sha256=binary, backend=step["backend"], pid=step["pid"],
                start=step["start"], end=step["end"],
                recorded_sidecar_hashes="artifacts_sha256" in step)


def capture(root, number):
    path = root / f"e5-{number:02}.png"
    header = root / (path.name+".rim.json")
    mask = root / (path.name+".rim.bin")
    receipt = root / (path.name+".json")
    meta = data(header)
    shot = data(receipt)
    require(meta["condition"] == "C20" and meta["source"] == f"camera-{number}"
            and meta["reference_frame"] == "cubeplanet:kiesel"
            and shot["source"] == f"Camera({number})", "wrong numbered pose")
    require(meta["mask_format"] == "Row-major u8. 0 sky, 1 Pebble, 2 other geometry.",
            "unknown geometry mask")
    require(meta["renderer"] == shot["renderer"] == "universe-e5"
            and meta["settings_hash"] == shot["settings_hash"]
            and re.fullmatch("[0-9a-f]{16}", meta["settings_hash"])
            and meta["settings"]["tier"] == shot["settings"]["tier"] == "high",
            "wrong renderer or settings")
    require((meta["width"], meta["height"]) == (shot["width"], shot["height"])
            and type(meta["tick"]) is int and 0 <= meta["fraction"] < 1, "bad size or time")
    raw = path.read_bytes()
    rgb = decode_png(raw)
    require(rgb.shape == (meta["height"], meta["width"], 3), "wrong output size")
    hashes = {path.name: hashlib.sha256(raw).hexdigest(),
              header.name: sha(header), receipt.name: sha(receipt)}
    labels = None
    if mask.is_file():
        payload = mask.read_bytes()
        hashes[mask.name] = hashlib.sha256(payload).hexdigest()
        if len(payload) == rgb.shape[0]*rgb.shape[1]:
            values = np.frombuffer(payload, dtype=np.uint8)
            if (values <= 2).all():
                labels = values.reshape(rgb.shape[:2])
    offsets = None
    if scaled_resolve(meta):
        source = root/(path.name+".rim.offsets.bin")
        require(meta.get("offset_format")==OFFSETS and source.is_file(), "missing foreground offsets")
        payload = source.read_bytes()
        hashes[source.name] = hashlib.sha256(payload).hexdigest()
        offsets = decode_offsets(meta,payload)
    result = assess(rgb, meta, labels, offsets)
    result.update(sha256=hashes, tick=meta["tick"], fraction=meta["fraction"], adapter=meta["adapter"],
                  settings_hash=meta["settings_hash"])
    try:
        result["launch"] = launch(path, number, hashes)
        require(result["launch"]["backend"] == meta["adapter"]["backend"],
                "camera backend differs from the trial")
    except INVALID as exc:
        result["issues"].append(str(exc))
        result.update(status="unmeasured", within_one_code=None, overshoot_within_one_code=None)
    return result


def evaluate(root):
    root = Path(root).resolve()
    cameras, errors = {}, []
    for number in (4, 5):
        try:
            cameras[str(number)] = capture(root, number)
        except INVALID as exc:
            cameras[str(number)] = dict(status="unmeasured", issues=[str(exc)])
    complete = all(c["status"] == "measured" for c in cameras.values())
    if complete:
        a, b = cameras["4"], cameras["5"]
        if (a["settings_hash"] != b["settings_hash"] or a["adapter"] != b["adapter"]
                or a["launch"]["session_sha256"] != b["launch"]["session_sha256"]
                or datetime.fromisoformat(a["launch"]["end"]) > datetime.fromisoformat(b["launch"]["start"])):
            errors.append("incompatible or overlapping camera launches")
            complete = False
    return dict(schema=1, condition="C20", status="measured" if complete else "unmeasured",
                review_required=True, issues=errors, cameras=cameras,
                within_one_code=all(c["within_one_code"] for c in cameras.values()) if complete else None,
                overshoot_within_one_code=all(c["overshoot_within_one_code"] for c in cameras.values())
                if complete else None,
                method=("Scan rows from left and right and columns from top and bottom. "
                        "Use the first body crossing in each direction. Sample the sky, outer rim, "
                        "inner rim and interior in sequence. Use unmodified Rec.709 display codes. "
                        "Compare the brighter rim pixel to the brighter reference. Report absolute "
                        "difference and positive overshoot separately. RGB peaks are diagnostic. "
                        "Coordinates start at the top left. Counts are scanlines per direction. "
                        "Observed profiles use the synchronized mask. Projected profiles use "
                        "independent ray intersections with the reference cube."))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    result = evaluate(parser.parse_args().directory)
    json.dump(result, sys.stdout, indent=2, allow_nan=False)
    print()
    return 0 if result["status"] == "measured" else 1


if __name__ == "__main__":
    sys.exit(main())
