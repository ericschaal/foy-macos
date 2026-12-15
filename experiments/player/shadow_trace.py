"""Compare observed receiver depth and screen-space shadows in a private capture."""
import argparse
from array import array
import json
import math
from pathlib import Path
import statistics
import sys

from PIL import Image

if __package__:
    from .flicker import _capture
else:
    from flicker import _capture


def load_trace(folder, width, height, count):
    info = json.loads((folder / "shadow.json").read_text(encoding="utf-8-sig"))
    if not (0 < info["near"] < info["far"] and 0 < info["fov"] < 175
            and abs(info["aspect"] - width / height) < .001 and type(info["reversed"]) is bool
            and info["depth_index"] == count // 2 and len(info["matrices"]) == count):
        raise ValueError("Invalid shadow camera")
    for frame in info["matrices"]:
        if len(frame) != 4 or any(len(m) != 3 or any(len(row) != 4 or not all(map(math.isfinite, row))
                                                    or math.hypot(*row[:3]) == 0 for row in m) for m in frame):
            raise ValueError("Invalid projection data")
    plane = width * height
    depth, mask = folder / "depth.f32", folder / "mask.r8"
    if depth.stat().st_size != plane * 4 or mask.stat().st_size != plane * count:
        raise ValueError("Unexpected depth or shadow size")
    samples = array("f", depth.read_bytes())
    if sys.byteorder != "little":
        samples.byteswap()
    if (not all(0 <= z <= 1 for z in samples) or min(samples) == max(samples)):
        raise ValueError("No usable depth data")
    with mask.open("rb") as stream:
        for i in range(count):
            sample = stream.read(plane)
            if len(sample) != plane or sample.count(sample[0]) == plane:
                raise ValueError(f"No screen-space shadow contrast at frame {i}")
    return info, samples


def verify_trace(folder, width, height, count):
    """Require the complete color sequence at the same resolution as both readbacks."""
    _, size, _ = _capture(folder, count)
    if size != (width, height):
        raise ValueError("Shadow capture dimensions differ from the main camera")
    load_trace(folder, width, height, count)


def point(info, u, v, depth):
    """Top-left normalized screen coordinates to camera space, forward positive."""
    near, far = info["near"], info["far"]
    t = depth if info["reversed"] else 1 - depth
    z = 1 / (t / near + (1 - t) / far)
    k = z * math.tan(math.radians(info["fov"] * .5))
    return (2*u - 1) * k * info["aspect"], (1 - 2*v) * k, z


def cascade(pos, spheres):
    hits = [math.dist(pos, s[:3]) < s[3] for s in spheres]
    if any(a and not b for a, b in zip(hits, hits[1:])):
        raise ValueError("Non-nested cascade membership")
    return hits.index(True) if any(hits) else len(hits)


def split_planes(info, study):
    """Unity's Close Fit split fractions partition the range after the near plane."""
    d = study["distance"]
    splits = study["split_m"]
    if not (info["near"] < d <= info["far"] and len(splits) == 3 and 0 < splits[0] < splits[1] < splits[2] < d):
        raise ValueError("Invalid shadow distance or splits")
    return [info["near"] + s*(1-info["near"]/d) for s in splits] + [d]


def highpass_correlation(left, right):
    """Estimate correlation of second differences, excluding constant offsets and linear drift."""
    aa = bb = ab = 0.
    for i in range(1, len(left) - 1):
        a = [x - 2*y + z for x, y, z in zip(*left[i-1:i+2], strict=True)]
        b = [x - 2*y + z for x, y, z in zip(*right[i-1:i+2], strict=True)]
        ab += math.sumprod(a, b)
        aa += math.sumprod(a, a)
        bb += math.sumprod(b, b)
    return round(ab / math.sqrt(aa * bb), 5) if aa * bb else None


def analyze(folder, region, *, expected=90, flip=True):
    path, (w, h), times = _capture(folder, expected)
    info, depths = load_trace(folder, w, h, expected)
    x, y, width, height = region
    if not (0 <= x < x+width <= w and 0 <= y < y+height <= h):
        raise ValueError("Invalid region")
    with (folder.parent / "events.jsonl").open(encoding="utf-8-sig") as file:
        events = [json.loads(row) for row in file if '"cascade"' in row or '"shadow_trace"' in row]
    group = [e for e in events if e["event"] == "cascade" and e["case"] == folder.name]
    study, = [e for e in events if e["event"] == "shadow_trace" and e["case"] == folder.name]
    if [r["i"] for r in group] != list(range(4)) or study["turn"] >= .1 or study["travel"] >= .05:
        raise ValueError("Expected fixed camera with four cascades")
    spherical = study["projection"] == 1
    spheres = [row["sphere"] for row in group]
    planes = split_planes(info, study)
    counts = [0]*5
    z = []
    for j in range(y, y + height):
        offset = (h - 1 - j if flip else j) * w
        for i in range(x, x + width):
            pos = point(info, (i + .5)/w, (j + .5)/h, depths[offset + i])
            index = cascade(pos, spheres) if spherical else sum(pos[2] >= s for s in planes)
            counts[index] += 1
            z.append(pos[2])
    z.sort()
    region_box = (x, y, x + width, y + height)
    masks, colors = [], []
    with path.open("rb") as rgb, (folder / "mask.r8").open("rb") as mask:
        for _ in times:
            m = Image.frombytes("L", (w, h), mask.read(w*h))
            c = Image.frombytes("RGBA", (w, h), rgb.read(w*h*4))
            if flip:
                m = m.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
            masks.append(m.crop(region_box).tobytes())
            colors.append(c.crop(region_box).convert("L").tobytes())
    pitch = []
    for row in group:
        pitch.append([round(1 / (size * math.hypot(*axis[:3])), 6)
                      for axis, size in zip(row["rows"][:2], (row["atlas"], row["height"]))])
    return dict(case=folder.name, samples=len(z), region=list(region), flip=flip,
                depth_m=[round(z[int((len(z)-1)*q)], 2) for q in (.10, .50, .90)],
                mean_mask=round(statistics.mean(masks[info["depth_index"]]), 2),
                mask_luma_correlation=highpass_correlation(masks, colors),
                cascade_pixels=counts[:4], outside=counts[4], texel_m=pitch)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--region", type=int, nargs=4, required=True, metavar=("X", "Y", "W", "H"))
    parser.add_argument("--top-down", action="store_false", dest="flip", help="Depth and mask start at the top")
    options = parser.parse_args()
    print(json.dumps(analyze(**vars(options)), indent=2))
