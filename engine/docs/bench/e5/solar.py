"""Read the unmodified e5-33.png in a Trial.py numbered directory.

Run python.exe -B -X utf8 docs/bench/e5/solar.py NUMBERED_TRIAL
Exit 0 means the display measurements are available. This is not a G7 or U8 verdict.
"""
import argparse
import itertools
import json
from pathlib import Path
import re

import numpy as np
from rim import INVALID, data, decode_png, launch, require, sha


def unit(v):
    return v / np.linalg.norm(v)


# showcase/owner.rs, tour/poses.rs and route::camera. In units of a solar
# half-edge the pose needs no guessed physical radius or pixel segmentation.
CORNERS = np.array(list(itertools.product((-1., 1.), repeat=3)))
OUT = unit(np.array([1., .45, .7]))
RIGHT = unit(np.cross(-OUT, [0., 1., 0.]))
UP = np.cross(RIGHT, -OUT)
FOCAL = 540. / np.tan(np.pi / 6)


def project(rays):
    return [960., 540.] + (rays @ np.stack((RIGHT, -UP)).T) * (FOCAL / (-rays @ OUT))[..., None]


def pose():
    low, high = np.sqrt(3.), 12.
    for _ in range(40):
        mid = (low + high) / 2
        if np.ptp(project(CORNERS - OUT * mid)[:, 1]) > 648:
            low = mid
        else:
            high = mid
    return high * OUT


EYE = pose()
# Positive X, Y, Z faces. UV centres and penumbra radii in solar_face.wgsl.
SPOTS = (
    ((-.21,.04,.085), (.45,.52,.11), (-.55,-.47,.07)),
    ((.03,-.07,.085), (-.62,.21,.11), (.48,.61,.07)),
    ((.27,-.18,.085), (-.4,.46,.11), (-.52,-.35,.07)),
)
# Visible, nonzero loop anchors in solar.rs. The two other silhouette
# edges are quiet. Positive face and free axis fix the direction of shear.
LOOPS = ((0,2,.68,.026), (1,0,.78,.048), (1,2,.34,.057), (2,0,.21,.035))


def face_pixels(i):
    """Intersect actual pixel centres with the face. One cell spans 1/20 UV."""
    j, k = (i+1) % 3, (i+2) % 3
    quad = project(CORNERS[CORNERS[:, i] > 0] - EYE)
    left, top = np.floor(quad.min(axis=0)).astype(int)
    right, bottom = np.ceil(quad.max(axis=0)).astype(int)
    y, x = np.mgrid[top:bottom, left:right]
    ray = [(x+.5-960)*RIGHT[a]/FOCAL - (y+.5-540)*UP[a]/FOCAL - OUT[a] for a in range(3)]
    depth = (1-EYE[i]) / ray[i]
    u, v = EYE[j]+depth*ray[j], EYE[k]+depth*ray[k]
    valid = (depth > 0) & (np.maximum(abs(u), abs(v)) < .99)

    def derivative(axis, direction):
        return depth[valid]/FOCAL * (direction[axis] - ray[axis][valid]/ray[i][valid]*direction[i])

    # Largest singular value of dUV/dPixel, including perspective.
    a, b = derivative(j, RIGHT), derivative(k, RIGHT)
    c, d = derivative(j, UP), derivative(k, UP)
    sigma = (np.hypot(a+d, b-c) + np.hypot(a-d, b+c)) / 2
    return x[valid], y[valid], u[valid], v[valid], 1/(20*sigma)


def band(samples, name):
    return dict(projected_cell_px=name, count=len(samples),
                local_p05=float(np.percentile(samples, 5)) if len(samples) else None,
                local_p95=float(np.percentile(samples, 95)) if len(samples) else None)


def face(i, rgb, luminance):
    x, y, u, v, cell = face_pixels(i)
    radius = np.maximum(abs(u), abs(v))
    centre, edge = radius < .06, radius > .965
    signal = luminance[y, x]
    base = float(signal[centre].mean())
    require(base > 0, "black solar face centre")
    quiet = radius < .9
    faculae = []
    for a, b, r in SPOTS[i]:
        du, dv = (u-a)/r, (v-b)/r
        distance = np.hypot(du, dv)
        quiet &= distance >= 2
        across, outward = (-b*du+a*dv)/np.hypot(a,b), (a*du+b*dv)/np.hypot(a,b)
        crest = 1.24 + .12*across - .08*across**2
        lane = (abs(across+.35) > .26) & (outward > 1.05)
        ridge = signal[lane & (abs(distance-crest) < .06)]
        flank = signal[lane & (distance > 1.65) & (distance < 1.8)]
        faculae.append(dict(uv=[a,b], crest_px=len(ridge), flank_px=len(flank),
                            crest_minus_flank=float(ridge.mean()-flank.mean()) if len(ridge) and len(flank) else None))

    # On +Y a spot touches the centre. Also report the surrounding quiet
    # surface without silently substituting it for the centre measurement.
    inner = quiet & (radius < .20)
    inner_y = float(signal[inner].mean()) if inner.any() else 0.
    neighbours = (luminance[y-1,x]+luminance[y+1,x]+luminance[y,x-1]+luminance[y,x+1])/4
    quiet &= neighbours > 0
    local = signal[quiet]/neighbours[quiet]-1
    cell = cell[quiet]
    return dict(face="+"+"XYZ"[i], centre_samples=int(centre.sum()), edge_samples=int(edge.sum()),
                centre_rgb=rgb[y[centre],x[centre]].mean(axis=0).tolist(), centre_y=base,
                edge_to_centre=float(signal[edge].mean()/base), faculae=faculae,
                quiet_centre_samples=int(inner.sum()),
                edge_to_quiet_centre=float(signal[edge].mean()/inner_y) if inner_y else None,
                cell_bands=[band(local[cell <= 3], "<=3"), band(local[(cell>3)&(cell<6)], "3..6"),
                            band(local[cell >= 6], ">=6")])


def arc_stats(red, inner, outer):
    return dict(samples=len(red), above_both_flanks=int(((red>inner)&(red>outer)).sum()),
                median_red_excess=float(np.median(red-(inner+outer)/2)))


def arc(red, free, positive, centre, radius):
    # solar.rs::loop_anchor. The upper portion of the outer strand and
    # matched controls on either side at the same chord coordinate.
    ends = np.full((2, 3), -1.)
    ends[:, positive], ends[1, free] = 1., 1.
    left, right = ends - EYE
    l, r = np.linalg.norm(left), np.linalg.norm(right)
    a, b = left/l, right/r
    normal = unit(np.cross(a, b))
    if normal @ OUT < 0:
        normal *= -1
    t = centre + radius*np.array([-1., 1.])
    lo, hi = t*r / ((1-t)*l + t*r)
    half = (hi-lo)/2
    angle = np.linspace(.22*np.pi, .78*np.pi, 21)
    h = np.sin(angle)
    x = (1 if free == (positive+1)%3 else -1)*(np.cos(angle)-.16*h*h)
    chord = a + ((lo+hi)/2+half*x[:,None])*(b-a)
    apex = h[:,None]*1.32*half*np.linalg.norm(b-a)*normal

    def trace(scale):
        xy = project(chord+scale*apex).astype(int)
        require(np.all((xy >= 0) & (xy < [1920,1080])), "off-screen loop")
        return red[xy[:,1], xy[:,0]]

    return dict(free_axis="XYZ"[free], positive_face="XYZ"[positive],
                **arc_stats(trace(1.), trace(.55), trace(1.45)))


def measure(codes):
    require(codes.shape == (1080,1920,3) and codes.dtype == np.uint8, "wrong RGB data")
    values = np.arange(256)/255
    rgb = np.where(values <= .04045, values/12.92, ((values+.055)/1.055)**2.4)[codes]
    luminance = rgb @ np.array([.2126,.7152,.0722])
    return dict(faces=[face(i,rgb,luminance) for i in range(3)],
                arcs=[arc(rgb[:,:,0], *anchor) for anchor in LOOPS])


def evaluate(root):
    png = Path(root).resolve()/"e5-33.png"
    receipt = png.with_suffix(".png.json")
    hashes = {p.name: sha(p) for p in (png, receipt)}
    proof = launch(png, 33, hashes)
    require(proof["recorded_sidecar_hashes"], "missing artifact hashes")
    shot = data(receipt)
    settings = shot["settings"]
    require(shot["source"] == "Camera(33)" and shot["renderer"] == "universe-e5"
            and (shot["width"],shot["height"]) == (1920,1080)
            and re.fullmatch("[0-9a-f]{16}", shot["settings_hash"])
            and settings["tier"] == "high" and settings["render_scale"] == 1
            and settings["dynamic_resolution"] is False and settings["custom"] is False,
            "wrong camera or preset")
    return dict(schema=1, conditions=["C9","C19"], status="measured", review_required=True,
                provenance=proof, sha256=hashes, settings_hash=shot["settings_hash"],
                method=("Linear sRGB display values. Rec.709 mean edge/centre Y at UV max norm "
                        "0.965..0.99 and below 0.06, including spots. Also shown for a quiet "
                        "centre below 0.20 excluding two penumbra radii. Local cell contrast is Y "
                        "relative to four neighbours away from spots. Facula and arc locations "
                        "are projected predictions. The arc control heights are 55% and 145%."),
                open_checks=["HDR modulation and fade with distance", "amber compared with E4",
                             "visual morphology", "U8", "G7"],
                **measure(decode_png(png.read_bytes())))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    try:
        result = evaluate(parser.parse_args().directory)
    except INVALID as exc:
        result = dict(status="unmeasured", issue=str(exc))
    print(json.dumps(result, indent=2, allow_nan=False))
    return int(result["status"] != "measured")


if __name__ == "__main__":
    raise SystemExit(main())
