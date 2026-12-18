"""Audit U16's clock-held panorama sidecars. No rendering or gate decision.

Run python -B panorama.py RUN. The five original files remain untouched.
Exit 0 means the traces reconcile. Exit 1 means evidence is absent or invalid.
"""
import argparse
import csv
import hashlib
import io
import json
import math
from pathlib import Path
import statistics
import sys


N = 64
W, H = 1920, 1080
BASE = ("frame,rank_l36,star_id,x_px,y_px,width,median_lo_index,median_hi_index,"
        "pre_exposure,field,")
HELD = BASE + "scene,sky_residual,isolated_star,input,sum_minus_input"
PIXELS = BASE + ("t_aperture_mean,sample,pixel_index,scene,isolated_star,"
                 "panorama,sky,composite,t")
INTS = {"frame", "rank_l36", "star_id", "width", "median_lo_index", "median_hi_index",
        "pixel_index"}
SERIES = ("x_px", "y_px", "input", "field", "t_centre", "t_aperture_mean",
          "t_aperture_min", "t_aperture_max", "t_undone")
COMPONENTS = ("scene", "isolated_star", "panorama", "other_sky")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def numeric(value):
    require(type(value) in (float, int) and math.isfinite(value), "invalid number")
    return value


def finite(text):
    return numeric(float(text))


def unique(pairs):
    result = dict(pairs)
    require(len(pairs) == len(result), "duplicate report key")
    return result


def compare(value, expected, label, errors=None, atol=1e-12):
    delta = abs(numeric(value)-numeric(expected))
    require(math.isclose(value, expected, rel_tol=1e-11, abs_tol=atol),
            f"{label} mismatch ({value} vs {expected})")
    if errors is not None:
        errors[label] = max(errors.get(label, 0.), delta)


def integer(text):
    require(text.isascii() and text.isdecimal(), f"invalid index {text!r}")
    return int(text)


def read_rows(raw, header, entries):
    names = header.split(",")
    reader = csv.reader(io.StringIO(raw.decode("utf8"), newline=""), strict=True)
    require(next(reader, None) == names, "incorrect CSV header")
    counts = 0
    for row in reader:
        require(len(row) == len(names), f"column count at line {reader.line_num}")
        item = {key: (val if key == "sample" else integer(val) if key in INTS else finite(val))
                for key, val in zip(names, row)}
        counts += 1
        require(counts <= entries, "extra CSV rows")
        yield item
    require(counts == entries, "missing CSV rows")


def selected(section):
    """Repeat L36's ranking on the reported class A pan, before reading held samples."""
    require(section["image_size_px"] == [W, H]
            and section["field_factor_centre_px"] == [W/2, H/2], "invalid sensor")
    compare(section["focal_length_px"], 540/math.tan(math.pi/6), "focal length")
    report = section["o_u16_t"]
    catalogue = section["classes"]["a"]["tracks"]
    require(all(type(t["crowded"]) is bool and type(t["star_id"]) is int for t in catalogue)
            and len({t["star_id"] for t in catalogue}) == len(catalogue), "invalid class A")
    candidates = [t for t in catalogue if not t["crowded"]]

    def scatter(t):
        value = t["input_flux_normalised_relative_std"]
        if value is None:
            return math.inf
        require(numeric(value) >= 0, "negative scatter")
        return value

    expected = sorted(candidates, key=scatter, reverse=True)[:5]
    count = len(expected)
    require(count > 0 and report["uncrowded_class_a_tracks"] == len(candidates)
            and report["flux_normalised_clock_held_tracks"] == count, "invalid L36 counts")
    picked = [t for t in report["tracks"] if t["rank_l36"] is not None]
    require(len(picked) == count and all(type(t["rank_l36"]) is int for t in picked),
            "missing or extra ranked track")
    picked.sort(key=lambda t: t["rank_l36"])
    for rank, track in enumerate(picked):
        require(track["rank_l36"] == rank and track["crowded"] is False
                and type(track["star_id"]) is int
                and track["star_id"] == expected[rank]["star_id"], "wrong L36 identity or rank")
        held = track["clock_held"]
        require(held["frames"] == N and all(isinstance(held[k], list) and len(held[k]) == N
                                             for k in SERIES), "incomplete clock-held series")
    return picked


def ring(row, cx, cy):
    def area(radius):
        return ((min(W-1, cx+radius)-max(0, cx-radius)+1)
                * (min(H-1, cy+radius)-max(0, cy-radius)+1))

    lo, hi = row["median_lo_index"], row["median_hi_index"]
    for index in (lo, hi):
        d = max(abs(index % W-cx), abs(index//W-cy))
        require(index < W*H and 17 <= d <= 20, "median outside the on-sensor ring")
    require((lo == hi) == bool((area(20)-area(16)) % 2), "median parity")


def read_sidecars(read, section, tracks):
    tick = section["tick"]
    count = N * len(tracks)
    rows = {}
    exposure = {}
    for r in read_rows(read(f"layers/u16-held-{tick}.csv"), HELD, count):
        rank, i = r["rank_l36"], r["frame"]
        key = (rank, i)
        require(key not in rows and i < N and rank < len(tracks), "invalid or duplicate held row")
        require(r["star_id"] == tracks[rank]["star_id"] and r["width"] == W, "held identity")
        require(r["pre_exposure"] > 0 and
                exposure.setdefault(i, r["pre_exposure"]) == r["pre_exposure"], "inconsistent P")
        p = tracks[rank]["clock_held"]
        for name in ("field", "x_px", "y_px"):
            compare(r[name], p[name][i], name)
        x, y = r["x_px"], r["y_px"]
        require(2 <= x < W-2 and 2 <= y < H-2, "incomplete aperture")
        phi = (1 + ((x-W/2)**2 + (y-H/2)**2) / section["focal_length_px"]**2)**1.5
        compare(r["field"], phi, "field factor")
        ring(r, int(x), int(y))
        rows[key] = (r, {}, {})

    for r in read_rows(read(f"layers/u16-panorama-{tick}.csv"), PIXELS, count*27):
        key = (r["rank_l36"], r["frame"])
        require(key in rows, "unknown pixel track or frame")
        ref, aperture, medians = rows[key]
        require(all(r[k] == ref[k] for k in BASE.rstrip(",").split(",")), "pixel identity")
        index = r["pixel_index"]
        role = r["sample"]
        require(0 <= r["t"] <= 1 and 0 <= r["t_aperture_mean"] <= 1, "invalid T")
        require(all(r[k] >= 0 for k in ("scene", "sky", "panorama", "isolated_star", "composite")),
                "negative raw light")
        require(r["t"] > 0 or r["panorama"] == 0, "panorama behind opaque pixel")
        if role == "aperture":
            require(index not in aperture, "duplicate aperture pixel")
            aperture[index] = r
        else:
            require(role in ("median_lo", "median_hi") and role not in medians
                    and index == ref[role+"_index"], "wrong median pixel")
            medians[role] = r
    return rows


def frame_parts(row, aperture, medians, report, errors):
    f = row["frame"]
    x, y = row["x_px"], row["y_px"]
    positions = [(int(y)+dy)*W+int(x)+dx for dy in range(-2, 3) for dx in range(-2, 3)]
    require(set(aperture) == set(positions) and len(medians) == 2, "incomplete 5x5 or median")
    ap = [aperture[k] for k in positions]
    lo, hi = medians["median_lo"], medians["median_hi"]
    require((lo["composite"], lo["pixel_index"]) <= (hi["composite"], hi["pixel_index"]),
            "median order")
    if lo["pixel_index"] == hi["pixel_index"]:
        require(all(lo[k] == hi[k] for k in lo if k != "sample"), "unequal duplicated median")
    trans = [v["t"] for v in ap]
    mean = math.fsum(trans)/25
    all_pixels = ap + [lo, hi]
    for v in all_pixels:
        compare(v["scene"]+v["sky"], v["composite"], "pixel_composite", errors, 1e-22)
        compare(v["t_aperture_mean"], mean, "pixel_t_mean", errors)
    # Interpolate between pixel centres, exactly as Track::sample does for T.
    u, v = x-.5, y-.5
    i, j = int(u), int(v)
    fx, fy = u-i, v-j
    def horizontal(iy):
        ix = iy*W + i
        return (1-fx)*aperture[ix]["t"] + fx*aperture[ix+1]["t"]
    centre = (1-fy)*horizontal(j) + fy*horizontal(j+1)
    for name, value in (("t_centre", centre), ("t_aperture_mean", mean),
                        ("t_aperture_min", min(trans)), ("t_aperture_max", max(trans))):
        compare(value, report[name][f], name, errors)

    scale = row["pre_exposure"]/row["field"]
    def light(k):
        return scale * (math.fsum(v[k] for v in ap) - 12.5*(lo[k]+hi[k]))

    scene, sky, pano, composite = map(light, ("scene", "sky", "panorama", "composite"))
    star = scale * math.fsum(v["isolated_star"] for v in ap)
    other = scale * (math.fsum(v["sky"]-v["panorama"]-v["isolated_star"] for v in ap)
                     - 12.5*((lo["sky"]-lo["panorama"])+(hi["sky"]-hi["panorama"])))
    y = numeric(report["input"][f])/row["field"]
    for name, value in (("scene", scene), ("isolated_star", star),
                        ("sky_residual", sky-star), ("input", composite)):
        compare(value, row[name], name, errors)
    summed = row["scene"] + row["sky_residual"] + row["isolated_star"]
    compare(summed-row["input"], row["sum_minus_input"], "held_roundoff", errors)
    compare(summed, y, "held_sum", errors)
    compare(composite, y, "composite", errors)
    compare(scene+star+pano+other, y, "four_terms", errors)
    compare(pano+other, row["sky_residual"], "sky_split", errors)

    # Inversion is diagnostic. Never fill in missing light behind a T=0 sample.
    zero = sum(p["t"] == 0 for p in all_pixels)
    source = None
    if not zero:
        source = scale * (math.fsum(p["panorama"]/p["t"] for p in ap)
                          - 12.5*(lo["panorama"]/lo["t"] + hi["panorama"]/hi["t"]))
    clear = None
    if min(trans) > 0:
        unattenuated = math.fsum(p["isolated_star"]/p["t"] for p in ap)
        compare(unattenuated, report["t_undone"][f], "isolated_t_undone", errors, 1e-21)
        clear = scale*unattenuated
    else:
        require(report["t_undone"][f] is None, "opaque star with a T-undone measurement")
    return dict(input=y, scene=scene, isolated_star=star, panorama=pano, other_sky=other,
                aperture=scale*math.fsum(p["panorama"] for p in ap),
                ring=-12.5*scale*(lo["panorama"]+hi["panorama"]),
                panorama_before_t=source, isolated_before_t=clear, zeros=zero,
                centre=centre, mean=mean, median_lo=lo["t"], median_hi=hi["t"],
                mean_minus_median=mean-.5*(lo["t"]+hi["t"]))


def deviations(values):
    mean = statistics.fmean(values)
    return [v-mean for v in values]


def stats(values):
    return dict(mean=statistics.fmean(values), std=statistics.pstdev(values))


def difference_corr(values, other):
    def changes(v):
        return deviations([b-a for a, b in zip(v, v[1:])])
    x, y = changes(values), changes(other)
    den = math.hypot(*x)*math.hypot(*y)
    return math.fsum(a*b for a, b in zip(x, y))/den if den else None


def analyze(track, rows):
    rank = track["rank_l36"]
    report = track["clock_held"]
    errors = {}
    frames = []
    for i in range(N):
        try:
            frames.append(frame_parts(*rows[rank, i], report, errors))
        except ValueError as exc:
            raise ValueError(f"rank {rank}, frame {i}, {exc}") from exc
    def series(key):
        return [r[key] for r in frames]

    values = series("input")
    dev = deviations(values)
    ss = math.fsum(d*d for d in dev)
    summary = stats(values)
    relative = summary["std"]/summary["mean"] if summary["mean"] > 0 else None
    if relative is None:
        require(report["input_flux_normalised_relative_std"] is None, "undefined input scatter")
    else:
        compare(relative, report["input_flux_normalised_relative_std"], "relative_std", errors)
    summary["relative_std"] = relative

    def contribution(x):
        cross = math.fsum(a*b for a, b in zip(deviations(x), dev))
        return dict(stats(x), variance_share=cross/ss if ss else None)

    parts = {k: contribution(series(k)) for k in COMPONENTS}
    shares = math.fsum(v["variance_share"] for v in parts.values()) if ss else None
    residual = [r["scene"]+r["isolated_star"]+r["other_sky"] for r in frames]
    remaining = contribution(residual)
    remaining["variance_ratio"] = math.fsum(x*x for x in deviations(residual))/ss if ss else None
    detail = {k: contribution(series(k)) for k in ("aperture", "ring")}
    inverse = {}
    for component, prefix in (("panorama", "panorama"), ("isolated_star", "isolated")):
        before = series(prefix+"_before_t")
        complete = None not in before
        inverse[prefix+"_before_t"] = contribution(before) if complete else None
        inverse[prefix+"_t_delta"] = (
            contribution([a-b for a, b in zip(series(component), before)]) if complete else None)
    inverse["joint_t_delta"] = None
    if not sum(series("zeros")):
        inverse["joint_t_delta"] = contribution([
            r["panorama"]-r["panorama_before_t"]+r["isolated_star"]-r["isolated_before_t"]
            for r in frames])
    transmission = dict(zeros=sum(series("zeros")))
    for name in ("centre", "mean", "median_lo", "median_hi", "mean_minus_median"):
        t = series(name)
        transmission[name] = dict(stats(t), difference_corr_input=difference_corr(t, values),
                                  difference_corr_panorama=difference_corr(t, series("panorama")))
    return dict(rank=rank, star_id=track["star_id"], frames=N, input=summary,
                components=parts, variance_share_sum=shares, remaining=remaining, panorama_terms=detail,
                inverse_t=inverse, transmission=transmission, max_abs_error=errors)


def evaluate(root):
    root = Path(root)
    digests = {}

    def read(name):
        raw = (root/name).read_bytes()
        digests[name] = hashlib.sha256(raw).hexdigest()
        return raw

    doc = json.loads(read("probe-shimmer.json"), object_pairs_hook=unique,
                     parse_float=finite, parse_constant=finite)
    require(doc["schema"] == 3 and doc["probe"] == "shimmer", "not a shimmer report")
    data = doc["data"]
    results = []
    for section, tick in ((data, 349425), (data["night_start"], 214800)):
        require(section["tick"] == tick, "wrong U16 instant")
        try:
            tracks = selected(section)
            rows = read_sidecars(read, section, tracks)
            batch = [dict(tick=tick, **analyze(t, rows)) for t in tracks]
            relative = [r["input"]["relative_std"] for r in batch]
            held = section["o_u16_t"]
            require(relative.count(None) == held["flux_normalised_clock_held_undefined_tracks"],
                    "incorrect undefined count")
            peak = max((x for x in relative if x is not None), default=None)
            saved = held["flux_normalised_clock_held_input_relative_std_max"]
            if peak is None:
                require(saved is None, "undefined maximum")
            else:
                compare(peak, saved, "peak relative std")
            results.extend(batch)
        except (KeyError, ValueError, TypeError, csv.Error) as exc:
            raise ValueError(f"tick {tick}, {exc}") from exc
    return dict(schema=1, status="measured", condition="U16", sha256=digests, tracks=results,
                method=[
                    "Diagnostics only. The original L36 measurements and decision remain unchanged.",
                    "Per frame use P/field times the aperture sum minus 25 times the mean of "
                    "the two recorded composite median samples. The isolated star uses only the aperture.",
                    "Signed variance shares are cov(component,input)/var(input). Correlated terms "
                    "can cancel. The four components sum to the input. Zero variance gives null.",
                    "other_sky includes neighbouring sources and blend rounding. Their individual "
                    "values cannot be identified from these pixels.",
                    "remaining sums the three non-panorama components at the original medians. "
                    "variance_ratio compares its own variance with the input variance.",
                    "panorama_terms and inverse_t are alternative breakdowns of the same components. "
                    "The T delta is observed minus pixelwise T-undone at fixed indices. This preserves "
                    "air extinction. joint_t_delta sums the two T deltas for star and panorama. "
                    "Any zero T makes the affected inversion unavailable for the track.",
                    "Transmission correlations use first differences. They do not establish causality. "
                    "Only the two selected ring pixels were recorded, so the full ring cannot be re-sorted."
                ])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    root = parser.parse_args(argv).directory
    try:
        result = evaluate(root)
        output = json.dumps(result, indent=2, allow_nan=False)
    except (OSError, ValueError, TypeError, KeyError, IndexError, ArithmeticError, csv.Error) as exc:
        print(json.dumps(dict(schema=1, condition="U16", status="unmeasured", error=str(exc))))
        return 1
    print(output)
    return 0


if __name__ == "__main__":
    sys.exit(main())
