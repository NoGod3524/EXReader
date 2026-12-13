# SPDX-License-Identifier: MIT
"""Paired measurements. Raw text and pixels exist only in temporary storage."""
from hashlib import sha256
import json
from statistics import mean
import unicodedata


def normalize(text):
    return " ".join(unicodedata.normalize("NFC", text).split())


def distance(a, b):
    """Exact code-point Levenshtein distance, Myers bit-vector recurrence."""
    if a == b:
        return 0
    if len(a) > len(b):
        a, b = b, a
    if not a:
        return len(b)
    masks = {}
    for i, ch in enumerate(a):
        masks[ch] = masks.get(ch, 0) | (1 << i)
    top = 1 << (len(a)-1)
    positive, negative, score = -1, 0, len(a)
    for ch in b:
        eq = masks.get(ch, 0)
        v = eq | negative
        h = (((eq & positive) + positive) ^ positive) | eq
        ph, mh = negative | ~(h | positive), positive & h
        score += bool(ph & top) - bool(mh & top)
        ph = (ph << 1) | 1
        positive = (mh << 1) | ~(v | ph)
        negative = ph & v
    return score


def text_metrics(left, right):
    """Keep page boundaries significant. Only a pair of empty pages scores a zero denominator."""
    if len(left) != len(right):
        raise ValueError("unpaired text pages")
    edits = total = 0
    first = None
    for index, (a, b) in enumerate(zip(left, right), 1):
        if first is None and a != b:
            first = index
        total += max(len(a), len(b))
        edits += distance(a, b)
    result = dict(text_exact=edits == 0, similarity=round(1-edits/total, 8) if total else 1.0,
                  edits=edits, chars_compared=total)
    if first is not None:
        result["first_text_diff"] = first
    return result


def visual(a, b):
    """Full RGB errors and 8x8 luminance SSIM. Require the same coordinate grid."""
    import numpy as np

    if a.shape != b.shape or a.ndim != 3 or a.shape[2] != 4 or not a.size:
        raise ValueError("expected equal nonempty RGBA rasters")
    if a.dtype != np.uint8 or b.dtype != np.uint8:
        raise ValueError("expected bytes")

    def moments(p):
        # BT.601 luma on the white-background, 8-bit device RGB samples.
        y = .299*p[:, :, 0] + .587*p[:, :, 1] + .114*p[:, :, 2]
        if any(n % 8 for n in y.shape):
            y = np.pad(y, ((0, -y.shape[0] % 8), (0, -y.shape[1] % 8)), mode="edge")
        w = y.reshape(y.shape[0]//8, 8, -1, 8).transpose(0, 2, 1, 3).reshape(-1, 64)
        m = w.mean(axis=1)
        w -= m[:, None]
        return m, w

    pixels = a.shape[0]*a.shape[1]
    error = changed = windows = 0
    ssim_sum = 0.0
    c1, c2 = 2.55**2, 7.65**2
    # Bound comparison memory independently of page height. Stripes end at
    # whole 8-pixel rows so that padding occurs only at the image boundary.
    for row in range(0, a.shape[0], 256):
        x, y = a[row:row+256, :, :3], b[row:row+256, :, :3]
        delta = np.abs(x.astype(np.int16) - y)
        error += int(delta.sum())
        changed += int(np.count_nonzero(delta.any(axis=2)))
        u, s = moments(x)
        v, t = moments(y)
        covariance = (s*t).mean(axis=1)
        variance = (s*s).mean(axis=1) + (t*t).mean(axis=1)
        scores = ((2*u*v+c1)*(2*covariance+c2))/((u*u+v*v+c1)*(variance+c2))
        ssim_sum += float(scores.sum())
        windows += len(scores)
    return dict(ssim=ssim_sum/windows, mae=error/(3*pixels), pixels=pixels, changed=changed)


def capture(folder, row, raw, rounds):
    """Validate the worker's evidence before crediting a complete document."""
    import numpy as np

    text_pages = len(row["indices"]) if "indices" in row else row["pages"]
    expected = text_pages + int(bool(row["tile"]))
    pages = raw["pages"]
    valid = pages > 0 and (row["pages"] is None or pages == row["pages"])
    surfaces = raw["surfaces"]
    frames, blank = {}, []
    for surface in surfaces:
        slot = surface["slot"]
        if not 0 <= slot < expected or slot in frames:
            raise ValueError(f"invalid raster slot {slot}")
        data = (folder / f"{slot}.rgba").read_bytes()
        if sha256(data).hexdigest() != surface["hash"]:
            raise ValueError("raster digest mismatch")
        frame = np.frombuffer(data, np.uint8).reshape(surface["height"], surface["width"], 4)
        if not frame.size or not (frame[:, :, 3] == 255).all():
            raise ValueError("expected opaque output on white")
        if slot == text_pages and frame.shape[:2] != (row["tile"]["h"], row["tile"]["w"]):
            raise ValueError("invalid tile dimensions")
        if frame.min() == 255:
            blank.append(slot + 1)
        frames[slot] = surface

    text = raw["text"]
    text_ok = valid and len(text) == text_pages and all(isinstance(s, str) for s in text)
    normalized = [normalize(s) for s in text] if text_ok else None
    result = dict(opened=pages > 0, pages=pages, rendered=valid and len(frames) == expected,
                  targets=len(frames), text_ok=text_ok)
    if normalized is not None:
        result["text_chars"] = sum(map(len, normalized))
        result["text_sha256"] = sha256(json.dumps(normalized, ensure_ascii=False).encode()).hexdigest()
    if frames:
        result["rgba_sha256"] = sha256(json.dumps(surfaces, sort_keys=True).encode()).hexdigest()
        if "indices" in row:
            result["sizes"] = [[s["width"], s["height"]] for s in surfaces]
    if blank:
        result["white_targets"] = blank
    for key in ("warnings", "errors"):
        if raw.get(key):
            result[key] = raw[key]
    if "peak_mib" in raw:
        result["peak_mib"] = round(raw["peak_mib"], 4)
    timings = raw["timings"]
    if (result["rendered"] and len(timings) == rounds and
            all(s.startswith("text ") for s in raw["errors"])):
        result["timings"] = [[round(o, 6), round(r, 6)] for o, r in timings]
    return result, normalized, frames


def compare(candidate, reference, left, right):
    """Pair only complete documents. Preserve extraction even when drawing failed."""
    import numpy as np

    ours, a, frames = candidate
    theirs, b, targets = reference
    metrics = {}
    if a is not None and b is not None:
        metrics.update(text_metrics(a, b))
        if "sizes" in ours and len(a) > 1:
            metrics["text_by_target"] = [text_metrics([x], [y])["similarity"] for x, y in zip(a, b)]
    if not ours["rendered"] or not theirs["rendered"]:
        return metrics

    def raster(folder, surface):
        path = folder / f"{surface['slot']}.rgba"
        return np.fromfile(path, np.uint8).reshape(surface["height"], surface["width"], 4)

    samples = []
    for slot in sorted(targets):
        f, g = frames[slot], targets[slot]
        sizes = [[s["width"], s["height"]] for s in (f, g)]
        if sizes[0] != sizes[1]:
            metrics["geometry_mismatch"] = dict(target=slot+1, sizes=sizes)
            return metrics
        samples.append(visual(raster(left, f), raster(right, g)))
    pixels = sum(s["pixels"] for s in samples)
    changed = sum(s["changed"] for s in samples)
    metrics.update(ssim=round(mean(s["ssim"] for s in samples), 8),
                   mae=round(mean(s["mae"] for s in samples), 8),
                   exact_pct=round(100*(pixels-changed)/pixels, 6), pixels=pixels, changed=changed)
    if len(samples) > 1:
        worst = min(range(len(samples)), key=lambda i: samples[i]["ssim"])
        metrics.update(worst_target=worst+1, worst_ssim=round(samples[worst]["ssim"], 8))
        if "sizes" in ours:
            metrics["ssim_by_target"] = [round(s["ssim"], 8) for s in samples]
    return metrics
