"""Audit E5 G1/G5 image sets. Offline reader. No GPU work or image edits.

Use python -B -X utf8 docs/bench/e5/golden.py <directory>.
The phase in session.json selects the set: golden (40 captures at 100 %), focus
(High only) or own-scale (every tier once at its own render scale).
Every capture must be a separate cpe invocation. Reports never imply approval.
"""
import argparse
from datetime import datetime
import hashlib
import json
import math
from pathlib import Path
import re
import sys

from PIL import Image
import numpy as np

REPEATS = ("high", "ultra", "maximum")
TIERS = REPEATS + ("low", "medium")
SHOTS = ("noon", "dusk", "night", "cave", "orbit")
# Own render scales of content/base/render/tiers.toml. A changed tier fails the audit.
OWN_SCALE = dict(low=.7, medium=.85, high=1., ultra=1., maximum=1.33)
IDENTITY = ("renderer", "source", "index", "position", "orientation", "reference_frame",
            "fov_y", "tick", "fraction", "width", "height", "settings", "settings_hash",
            "adapter", "enabled_features", "build", "displayed_system_position",
            "displayed_system_orientation", "displayed_fov_y")
MASKS = {
    "noon": ("tree_shade", "sunlit", "horizon", "zenith"),
    "dusk": ("crescent", "dark_side", "sky"),
    "night": ("shadow", "moonlit", "riser", "ground"),
    "cave": ("near_pool_walls", "open_mouth"),
    "orbit": ("night_faces", "space", "corner_limb", "face_limb", "heimat"),
}
REGIONS = {shot:len(names) for shot,names in MASKS.items()}
CHECKS = dict(zip(SHOTS, (3, 3, 7, 3, 3)))
WEIGHTS = (2126, 7152, 722)
LINEAR = np.array([v/12.92 if v <= .04045 else ((v+.055)/1.055)**2.4
                   for v in (x/255 for x in range(256))])


def matrix():
    for tier in TIERS:
        for i in range(1, 3 if tier in REPEATS else 2):
            for name in SHOTS:
                yield tier, name, i


def key(tier, name, i):
    return f"{tier}-{name}-{i}"


def own_matrix():
    for tier in TIERS:
        for name in SHOTS:
            yield tier, name, 1


def coverage(phase, tiers):
    """What a verdict covers. Every set here is raster only."""
    own = phase == "own-scale"
    scales = {tier: OWN_SCALE[tier] if own else 1. for tier in tiers}
    return dict(render_scale=scales, dynamic_resolution=False,
                scale_policy="own" if own else "native",
                not_covered_at_own_scale=[] if own else
                    [tier for tier in TIERS if OWN_SCALE[tier] != 1.],
                ray_tracing_images="missing")


def check_scale(settings, tier, own):
    """The effective scale must be the one this set claims to show."""
    require(settings["dynamic_resolution"] is False, "dynamic resolution in a capture")
    expected = OWN_SCALE[tier] if own else 1.
    require(settings.get("scale_policy", "native") == ("own" if own else "native")
            and finite(settings["render_scale"])
            and math.isclose(settings["render_scale"], expected, abs_tol=1e-6),
            "wrong render scale")


def require(condition, label):
    if not condition:
        raise ValueError(label)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compare(a, b):
    require(a.shape == b.shape and a.ndim == 3 and a.shape[2] == 4 and a.size > 0,
            "empty images or inconsistent RGBA dimensions")
    delta = np.abs(np.subtract(a, b, dtype=np.int16))
    changed = int(np.count_nonzero(delta.any(axis=2)))
    pixels = a.shape[0] * a.shape[1]
    peak = int(delta.max())
    return dict(changed=changed, pixels=pixels, max_delta=peak,
                passed=changed * 2000 <= pixels and peak <= 2)


def same_capture(a, b):
    for k in IDENTITY:
        require(a[k] == b[k], f"capture identity changed: {k}")


def image(path, *, size=(1920, 1080)):
    with Image.open(path) as im:
        require(im.format == "PNG" and im.size == size, f"invalid image {path.name}")
        return np.asarray(im.convert("RGBA"))


def validate_mask(bits, rows):
    require(0 < len(rows) <= 8 and int(bits.max()) < 1 << len(rows), "unknown region bit")
    for bit, row in enumerate(rows):
        require(row["bit"] == bit, "mask order")
        n = int(np.count_nonzero(bits & (1 << bit)))
        require(n == row["samples"], f"region {bit} reports {row['samples']} instead of {n}")


def thickness(mask):
    """Largest inscribed four-axis cross in the crescent. Gaps interrupt a run."""
    y,x = np.nonzero(mask)
    if not len(x):
        return None
    small = mask[y.min():y.max()+1, x.min():x.max()+1]

    def runs(a, diagonal):
        counts = np.zeros(a.shape, dtype=np.int32)
        counts[0] = a[0]
        for i in range(1,len(a)):
            counts[i] = a[i]
            counts[i,diagonal:] *= 1 + counts[i-1,:a.shape[1]-diagonal]
        return counts

    def span(a, diagonal=0):
        ahead = runs(a, diagonal)
        behind = runs(a[::-1,::-1], diagonal)[::-1,::-1]
        return 1 + (ahead + behind - 2) * (math.sqrt(2) if diagonal else 1)

    width = np.minimum(span(small), span(small.T).T)
    width = np.minimum(width, span(small, 1))
    width = np.minimum(width, span(small[:,::-1], 1)[:,::-1])
    return float(width.max())


def finite(x):
    return type(x) in (float,int) and math.isfinite(x)


def close(a,b):
    # Only for agreement of independently summed values. Never widen a gate.
    return finite(a) and finite(b) and math.isclose(a,b,rel_tol=1e-9,abs_tol=1e-14)


def pixel_stats(rgb):
    """Match the renderer's three distinct domains. These are display samples only."""
    r,g,b = (channel.astype(np.int32) for channel in rgb.T)
    code = (WEIGHTS[0]*r + WEIGHTS[1]*g + WEIGHTS[2]*b) / 10000.
    linear = [float(np.bincount(c, minlength=256) @ LINEAR)/len(rgb) for c in (r,g,b)]
    return dict(linear_rgb=linear, mean_code=float(code.mean()), min_code=float(code.min()),
                max_code=float(code.max()), codes_span=float(code.max()-code.min()),
                clipped_pixels=int(np.count_nonzero((r==255)|(g==255)|(b==255))),
                pixels_at_most_one_code=int(np.count_nonzero(code <= 1)))


def photometry(name, pixels, bits, g, zenith=None):
    """Replay the G1 reductions. Raw HDR and V are available as receipt data only."""
    issues = []
    labels = MASKS[name]
    regions = g["regions"]
    validate_mask(bits, regions)
    require(len(regions) == len(labels), "wrong number of regions")
    # Zenith is a separate image using the same bit plane. At night the
    # three detail masks are disjoint subsets of ground, likewise night
    # faces within Heimat in orbit.
    valid_bits = {"noon": (0,1,2,4,8,9,10,12), "dusk": (0,1,2,4),
                  "night": (0,8,9,10,12), "cave": (0,1,2), "orbit": (0,2,4,8,16,17)}
    if not np.isin(bits, valid_bits[name]).all():
        issues.append("invalid overlapping or detached masks")
    stats = {}
    for i, label in enumerate(labels):
        row = regions[i]
        if row.get("mask") != label:
            issues.append("expected mask " + label)
        src = zenith if label == "zenith" else pixels
        n = row["samples"]
        stats[label] = {}
        if type(n) is not int or n <= 0 or src is None:
            issues.append("no samples " + label)
            continue
        result = pixel_stats(src[:,:,:3][(bits & (1 << i)) != 0])
        for field, measured in result.items():
            saved = row.get(field)
            if field == "linear_rgb":
                agrees = (isinstance(saved,list) and len(saved)==3 and
                          all(close(a,b) for a,b in zip(saved,measured)))
            elif type(measured) is int:
                agrees = type(saved) is int and saved == measured
            else:
                agrees = close(saved, measured)
            if not agrees:
                issues.append(label+" missing or inconsistent "+field)
        count = row.get("radiance_samples")
        hdr = row.get("radiance_rgb")
        if label == "zenith":
            if count != 0 or hdr is not None:
                issues.append("zenith has no HDR plane")
        elif type(count) is not int or count != n or not isinstance(hdr,list) or len(hdr)!=3 or not all(
                finite(x) and x >= 0 for x in hdr):
            issues.append(label+" missing or invalid radiance samples")
        else:
            result["hdr"] = hdr
        result["clipped"] = result["clipped_pixels"]/n
        result["black"] = result["pixels_at_most_one_code"]/n
        stats[label] = result

    rows = {}
    for row in g["checks"]:
        key = row["check"]
        if key in rows:
            issues.append("duplicate check "+key)
        rows[key] = row

    def check(key, measured, accept):
        row = rows.pop(key, {})
        value = row.get("value")
        if not finite(measured) or not finite(value):
            issues.append("missing "+key)
        elif not close(value,measured):
            issues.append("inconsistent "+key)
        elif row.get("status") != "passed" or not accept(value) or not accept(measured):
            issues.append(key)

    def y(label, source="hdr"):
        rgb = stats[label].get(source)
        return sum(w*v for w,v in zip(WEIGHTS,rgb))/10000 if rgb is not None else None

    def ratio(a,b):
        return a/b if finite(a) and finite(b) and b > 0 else None

    def blue(label):
        hdr = stats[label].get("hdr")
        return ratio(hdr[2],sum(hdr)) if hdr else None

    def delta(a,b):
        return a-b if finite(a) and finite(b) else None

    def codes(label):
        return stats[label].get("mean_code")

    if name == "noon":
        z = stats["zenith"].get("linear_rgb")
        check("shade/sun linear Y in [0.15,0.45]",
              ratio(y("tree_shade","linear_rgb"),y("sunlit","linear_rgb")), lambda x: .15 <= x <= .45)
        check("zenith linear B/R >= 2",ratio(z[2],z[0]) if z else None,lambda x: x >= 2)
        check("horizon/zenith linear Y >= 1.2",
              ratio(y("horizon","linear_rgb"),y("zenith","linear_rgb")),lambda x: x >= 1.2)
    elif name == "dusk":
        check("crescent width >= 3 px",thickness((bits & 1)!=0),lambda x: x >= 3)
        check("crescent mean >= 40 codes",codes("crescent"),lambda x: x >= 40)
        check("dark side minus sky >= 5 codes",delta(codes("dark_side"),codes("sky")),lambda x: x >= 5)
    elif name == "night":
        for label in ("shadow","riser"):
            check(label+"/moonlit radiance in [0.15,0.25]",ratio(y(label),y("moonlit")),
                  lambda x: .15 <= x <= .25)
            check(label+" blue fraction above moonlit",delta(blue(label),blue("moonlit")),lambda x: x > 0)
            check(label+" minimum >= 3 codes (goal 5)",stats[label].get("min_code"),lambda x: x >= 3)
        check("ground fraction at most one code < 0.001",stats["ground"].get("black"),lambda x: x < .001)
    elif name == "cave":
        eye = "eye visibility <= 0.05"
        # Match the f32 threshold used by the GPU visibility reducer.
        check(eye,g.get("eye_visibility"),lambda x: 0 <= x <= float(np.float32(.05)))
        check("near walls mean >= 20 codes",codes("near_pool_walls"),lambda x: x >= 20)
        check("mouth clipped fraction <= 0.30",stats["open_mouth"].get("clipped"),lambda x: x <= .3)
    elif name == "orbit":
        check("night faces minus space >= 6 codes",delta(codes("night_faces"),codes("space")),
              lambda x: x >= 6)
        check("corner/face limb radiance in [0.75,1.25]",ratio(y("corner_limb"),y("face_limb")),
              lambda x: .75 <= x <= 1.25)
        check("Heimat clipped fraction <= 0.02",stats["heimat"].get("clipped"),lambda x: x <= .02)
    issues.extend("unexpected check "+label for label in rows)
    return issues


def data(path):
    def unique(pairs):
        obj = dict(pairs)
        require(len(pairs) == len(obj), "duplicate JSON key")
        return obj

    def reject(s):
        raise ValueError(f"non-finite number: {s}")
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique, parse_constant=reject)


def cloud_set(layers):
    bodies = {"cubeplanet:"+k for k in ("heimat", "cinder", "ignis", "thalassa", "glacia", "zephyr")}
    require(len(layers) == len(bodies) and {x["body"] for x in layers} == bodies,
            "C26 expected one capture for every nonzero layer in the E5 pack")


def soft_outputs(row, source, output, mask):
    """Recount the changed and mixed channels directly from the two float buffers."""
    require(len(source) == 32*16*32 and len(output) == 32*16*8, "C25 buffer sizes")
    require(mask.shape == (16,32,4) and np.all((mask == 0) | (mask == 255)), "C25 mask")
    old = np.frombuffer(source, dtype="<f4").reshape((16,32,8))[:, :, :4]
    new = np.frombuffer(output, dtype="<f2").reshape((16,32,4))
    changed = np.any(new != old, axis=2)
    mixed = np.any(new[:,:,[0,2,3]] != old[:,:,[0,2,3]], axis=2) | ~np.isfinite(new[:,:,1])
    require(np.array_equal(mask[:,:,1] != 0, changed), "C25 changes disagree with mask")
    require(np.array_equal(mask[:,:,2] != 0, mixed), "C25 mixed channels disagree with mask")
    eligible = mask[:,:,0] != 0
    for label, region in (("eligible", eligible), ("eligible_changes", eligible & changed),
                          ("protected_changes", ~eligible & changed), ("mixed", mixed)):
        require(np.count_nonzero(region) == row[label], "C25 mismatch in " + label)


def cloud_inputs(layer, evidence, mask):
    """Keep the original probe positions alongside the response, even for rejected rays."""
    n = layer["candidates"]
    require(type(n) is int and n >= layer["samples"] > 0, "C26 invalid sample count")
    require(evidence(layer["fixture_positions"]).stat().st_size == n*9*4*4,
            "C26 expected nine f32 vectors per ray")
    require(evidence(layer["inputs_and_results"]).stat().st_size == n*22*4,
            "C26 expected 22 f32 fields per ray")
    require(mask.shape == (1, n, 4), "C26 mask shape")
    require(np.all((mask == 0) | (mask == 255)), "C26 mask codes")
    require(np.count_nonzero(mask[:, :, 0]) == layer["samples"], "C26 selected samples")


def cloud_checks(layer, locations, rows, mask):
    """Reconstruct the archived C26 experiment on the interior of the +Z face."""
    home = layer["body"] == "cubeplanet:heimat"
    r = layer["radius_m"]
    base,top = layer["base_m"],layer["top_m"]
    require(all(finite(x) for x in (r,base,top)) and r > 0 and 0 <= base < top,
            "C26 invalid geometry")
    target = 1750. if home else (base+top)/2
    issues = []
    if layer.get("expected_height_m") != target or (base+top)/2 != target:
        issues.append("unexpected layer midpoint")
    if not np.isfinite(locations).all() or not np.isfinite(rows).all():
        return ["non-finite C26 inputs or output"]
    locations,rows = locations.astype(np.float64),rows.astype(np.float64)

    def height(p):
        # All C26 probes are above a face interior. Here the symmetric
        # rounded maximum equals z exactly. Apply the actual outer blend.
        z = p[...,2]
        if np.any((z < r) | (z-np.abs(p[...,:2]).max(axis=-1) < 1.25*3*r/256)):
            issues.append("probe outside upper face interior")
        t = np.clip((z-r-r/20)/(.325*r),0.,1.)
        return z-r + t**3*(10+t*(-15+6*t))*(np.sqrt((p*p).sum(axis=-1))-z)

    levels = height(locations[:,:,:3])
    expected = [target,100,800,base-.5,base+.5,target,top-.5,top+.5]
    if (not np.array_equal(rows[:,:3],locations[:,0,:3]) or
            np.any(abs(levels-locations[:,:,3]) >= .01) or
            np.any(abs(levels[:,1:]-expected) >= .01)):
        issues.append("fixture heights or receiver disagree")
    selected = (rows[:,20] > 0) & (rows[:,17] >= .5) if home else np.ones(len(rows),dtype=bool)
    if not np.array_equal(selected,mask[0,:,0]!=0) or not selected.any():
        return issues + ["wrong or empty covered patch"]
    a,b = rows[:,4:7],rows[:,8:11]
    anchored = (((a-b)**2).sum(axis=1) <= 1.)
    for level in (height(a),height(b),rows[:,7],rows[:,11]):
        anchored &= abs(level-target) <= 1.
    if (not np.array_equal(anchored,mask[0,:,1]!=0) or not anchored[selected].all() or
            layer.get("anchors_passed") is not True):
        issues.append("anchor separation or height")
    trans = rows[:,12:17]
    crossed = (((trans>=0.) & (trans<=1.)).all(axis=1) & (trans[:,0]==1.) &
               (trans[:,-1]==1.) & (trans[:,1:-1].min(axis=1)<1.))
    if not np.array_equal(crossed, mask[0,:,2]!=0):
        issues.append("interface mask mismatch")
    if home:
        if not crossed[selected].all() or layer.get("interface_passed") is not True:
            issues.append("interface transmittance")
        on,off = (float(rows[selected,i].mean()) for i in (18,20))
        if (not on < off or not close(layer.get("mean_direct_clouds"),on) or
                not close(layer.get("mean_direct_off"),off)):
            issues.append("direct light on/off")
        if layer.get("zero_coverage_differences") != 0 or np.any(rows[:,20]!=rows[:,21]):
            issues.append("zero coverage changes direct light")
    return issues


def companions(path, receipt, artifacts):
    def evidence(name):
        require(name.startswith(path.name+".") and Path(name).name == name, "foreign fixture")
        item = path.with_name(name)
        require(item.stat().st_size > 0, f"empty fixture {name}")
        artifacts[name] = sha(item)
        return item

    zenith = image(evidence(path.name + ".zenith.png"))
    extra = receipt["golden"]["companions"]
    soft = extra["C25"]
    cloud = extra["C26"]
    issues = []
    require((soft["width"], soft["height"]) == (32,16), "C25 input size")
    source = evidence(soft["input"]).read_bytes()
    require(len(soft["cases"]) == 4 and {r["case"] for r in soft["cases"]} ==
            {"Band", "Haze", "Map", "Telescope"}, "incomplete C25")
    for row in soft["cases"]:
        n = row["samples"]
        require(n == soft["width"] * soft["height"] and n > 0, "C25 fixture size")
        soft_outputs(row, source, evidence(row["output"]).read_bytes(),
                     image(evidence(row["mask_png"]), size=(32,16)))
        changes = row["eligible_changes"]
        observed = changes > 0 if row["case"] in ("Band", "Haze") else changes == 0
        if row["status"] != "passed" or not observed or row["mixed"] or row["protected_changes"]:
            issues.append("C25 " + row["case"])
    require(cloud["tick"] == receipt["tick"] and cloud["fixed_exposure"] == 1, "C26 noon tick or exposure")
    require(cloud["cloud_table_hash"] == receipt["settings"]["clouds_hash"], "C26 changed cloud table")
    cloud_set(cloud["layers"])
    if not cloud["layers"] or any(x["status"] != "passed" for x in cloud["layers"]):
        issues.append("C26 cloud layers")
    for layer in cloud["layers"]:
        if layer.get("samples", 0) <= 0:
            issues.append("C26 missing samples " + layer["body"])
            continue
        mask = image(evidence(layer["mask_png"]), size=(layer["candidates"], 1))
        cloud_inputs(layer, evidence, mask)
        positions = np.fromfile(path.with_name(layer["fixture_positions"]),dtype="<f4").reshape(-1,9,4)
        values = np.fromfile(path.with_name(layer["inputs_and_results"]),dtype="<f4").reshape(-1,22)
        issues.extend("C26 "+layer["body"]+" "+issue for issue in cloud_checks(layer,positions,values,mask))
    for fixture in ("C25", "C26"):
        if extra[fixture]["status"] != "passed":
            issues.append(fixture)
    return issues, zenith


def capture(path, tier, name):
    receipt = path.with_suffix(".png.json")
    r = data(receipt)
    require(r["source"] == name and r["index"] == 1 and r["renderer"] == "universe-e5", "wrong shot")
    require(r["settings"]["tier"] == tier and re.fullmatch("[0-9a-f]{16}", r["settings_hash"]), "wrong preset")
    require(r["build"] == "release" and (r["width"], r["height"]) == (1920, 1080), "capture format")
    require("EXPERIMENTAL" not in r["enabled_features"], "experimental device in raster run")
    require(len(r["position"]) == 3 and len(r["orientation"]) == 4, "camera")
    pixels = image(path)
    artifacts = {path.name: sha(path), receipt.name: sha(receipt)}
    g = r["golden"]
    require(g["mask_png"] == path.name + ".masks.png", "foreign mask")
    mask = path.with_name(g["mask_png"])
    artifacts[mask.name] = sha(mask)
    issues = []
    if len(g["checks"]) != CHECKS[name]:
        issues.append("incomplete checks")
    for view in ("depth", "normal", "slot", "hdr", "shadow"):
        if g.get("has_"+view) is not True:
            issues.append("missing "+view)
    zenith = None
    if name == "noon":
        if g.get("has_zenith") is not True:
            issues.append("missing zenith")
        extra, zenith = companions(path, r, artifacts)
        issues.extend(extra)
    issues.extend(photometry(name, pixels, image(mask)[:,:,0], g, zenith))
    if g.get("image_status") != "passed":
        issues.append("image status "+str(g.get("image_status")))
    if g["status"] != "passed":
        issues.append(g["status"])
    return dict(identity={k: r[k] for k in IDENTITY}, sha256=artifacts, issues=issues,
                evidence="PNG codes and linear RGB recomputed; HDR means and eye visibility from receipt",
                checks=g["checks"], pipelines=r["pipelines"], vram=r["vram"], clipmap=r["clipmap_bytes"])


def process(path, tier, name, session, backend, artifacts=None, *, phase="golden"):
    """Verify the archived invocation before counting an image as a rendered frame."""
    meta = path.with_suffix(".step.json")
    row = data(meta)
    if artifacts is not None:
        require(row["artifacts_sha256"] == artifacts, "changed or incomplete capture evidence")
    require(phase in ("golden","focus","own-scale") and session["phase"] == phase and row["exit_code"] == 0,
            "failed or unrelated run")
    if phase == "focus":
        require(tier == "high" and name in SHOTS and path.name == key(tier,name,1)+".png",
                "unexpected focus capture")
    require(backend in ("vulkan", "dx12") and backend == session["backend"] == row["backend"],
            "wrong backend")
    digest = row["binary_sha256"]
    require(digest == session["binary"]["sha256"] and re.fullmatch("[0-9a-f]{64}", digest),
            "different binaries")
    start, end = [datetime.fromisoformat(row[k]) for k in ("start", "end")]
    require(start.tzinfo and end.tzinfo and start < end and type(row["pid"]) is int and row["pid"] > 0,
            "invalid process record")
    argv = row["argv"]
    scale = ["--scale", "own"] if phase == "own-scale" else []
    require(argv and Path(argv[0]).name == "cpe.exe"
            and argv[1:-1] == ["universe", "shot", "--e5", name, "--tier", tier, *scale, "--out"]
            and Path(argv[-1]).name == path.name and sha(path) == row["output_sha256"],
            "different output or command")
    for ext in ("stdout", "stderr"):
        log = path.with_suffix("."+ext)
        require(sha(log) == row[ext+"_sha256"], "changed process log")
        require(not re.search(rb"validation error|uncaptured wgpu error|device lost|panicked at",
                              log.read_bytes(), re.I), "GPU failure in process log")
    return dict(pid=row["pid"], start=row["start"], end=row["end"], sha256=sha(meta))


def _read_series(root, cases, phase):
    receipts, comparisons, errors, presets = {}, {}, {}, {}
    device = None
    session_file = root / "session.json"
    previous = None
    for tier, name, index in cases:
        k = key(tier, name, index)
        path = root / (k + ".png")
        try:
            session = data(session_file)
            require(session["phase"] == phase, "different capture series")
            item = capture(path, tier, name)
            identity = item["identity"]
            check_scale(identity["settings"], tier, phase == "own-scale")
            record = process(path, tier, name, session, identity["adapter"]["backend"],
                             item["sha256"], phase=phase)
            start = datetime.fromisoformat(record["start"])
            require(previous is None or start >= previous, "overlapping or reused process record")
            previous = datetime.fromisoformat(record["end"])
            item["process"] = record
            signature = [identity[x] for x in ("adapter", "enabled_features", "build")]
            if device is None:
                device = signature
            require(signature == device, "device change")
            preset = (identity["settings_hash"], identity["settings"])
            require(presets.setdefault(tier, preset) == preset, "preset changed")
            receipts[k] = item
            if index == 2:
                first = key(tier, name, 1)
                same_capture(receipts[first]["identity"], identity)
                original = root / (first+".png")
                comparisons[k] = compare(image(original), image(path))
        except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError) as exc:
            errors[k] = str(exc)
    return dict(schema=2, phase=phase,
                session_sha256=sha(session_file) if session_file.is_file() else None,
                owner_approval="pending", errors=errors, captures=receipts, pairs=comparisons)


def _unexpected(root, cases, result, phase):
    expected = {key(*case)+".step.json" for case in cases}
    for record in root.glob("*.step.json"):
        if record.name not in expected:
            result["errors"][record.name] = f"unexpected process in {phase} series"


def evaluate_own_scale(root):
    """Every tier once as a player first sees it. Evidence beside G1, never instead of it."""
    cases = list(own_matrix())
    result = _read_series(root, cases, "own-scale")
    _unexpected(root, cases, result, "own-scale")
    rendered = not result["errors"] and len(result["captures"]) == len(cases)
    numeric = rendered and all(not item["issues"] for item in result["captures"].values())
    return dict(result, own_scale_rendered=rendered, own_scale_numeric=numeric,
                g1_numeric=False, g5_rendered=False, coverage=coverage("own-scale", TIERS))


def evaluate_focus(root):
    """Audit the five single High invocations only. No acceptance or repeat evidence."""
    cases = [("high",name,1) for name in SHOTS]
    result = _read_series(root, cases, "focus")
    _unexpected(root, cases, result, "focus")
    numeric = (not result["errors"] and len(result["captures"]) == len(cases)
               and all(not item["issues"] for item in result["captures"].values()))
    return dict(result, focus_numeric=numeric, g1_numeric=False, g5_rendered=False,
                coverage=coverage("focus", ("high",)))


def evaluate(root):
    result = _read_series(root, matrix(), "golden")
    receipts, comparisons, errors = result["captures"], result["pairs"], result["errors"]
    needed = [key(t, n, i) for t, n, i in matrix() if t in REPEATS]
    numeric = (all(k in receipts and not receipts[k]["issues"] and k not in errors for k in needed)
               and len(comparisons) == 15 and all(v["passed"] for v in comparisons.values()))
    return dict(result, g1_numeric=numeric, g5_rendered=len(receipts) == 40 and not errors,
                coverage=dict(g1_numeric=coverage("golden", REPEATS),
                              g5_rendered=coverage("golden", TIERS)))


def audit(root):
    """Pick the reader by the recorded phase and say whether its own checks passed."""
    try:
        phase = data(root/"session.json")["phase"]
    except (OSError, ValueError, KeyError, TypeError):
        phase = "golden"
    if phase == "own-scale":
        result = evaluate_own_scale(root)
        return result, result["own_scale_numeric"]
    if phase == "focus":
        result = evaluate_focus(root)
        return result, result["focus_numeric"]
    result = evaluate(root)
    return result, result["g1_numeric"] and result["g5_rendered"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    result, passed = audit(args.directory)
    json.dump(result, sys.stdout, indent=2, allow_nan=False)
    print()
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
