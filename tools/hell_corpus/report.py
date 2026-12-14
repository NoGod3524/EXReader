#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the scorecard from measurements, without NumPy, engines, PDFs or network."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from math import ceil, isfinite
from pathlib import Path
from statistics import mean, median

from pdf_writer import CATEGORIES, ROOT

ENGINES = ("native", "wasm", "pdfjs")
LABELS = {"native": "Native", "wasm": "WASM", "pdfjs": "PDF.js"}
DEFAULT_OUT = ROOT / "build/f5/scorecard.md"
DINGBATS = "fonts-multilingual/base14-zapfdingbats"


def med(xs):
    xs = list(xs)
    return median(xs) if xs else None


def average(xs):
    xs = list(xs)
    return mean(xs) if xs else None


def rate(count, denominator):
    return 100*count/denominator if denominator else None


def speed(engine):
    """Median of paired sums. The two stage medians need not sum to this."""
    return med(o+r for o, r in engine.get("timings", []))


def relative_mad(engine):
    center = speed(engine)
    return 100*median(abs(o+r-center) for o, r in engine["timings"])/center


def paired(rows, engine):
    return [r for r in rows if "ssim" in r[engine]["vs_pdfjs"] and
            all(speed(r[e]) for e in (engine, "pdfjs"))]


def votes(ratios):
    """PDF.js cost divided by candidate cost, using a symmetric factor-of-1.10 band."""
    wins = sum(r > 1.1 for r in ratios)
    gaps = sum(r < 1/1.1 for r in ratios)
    return wins, len(ratios)-wins-gaps, gaps


def compare(rows, engine):
    """One document, one vote. Keep independent denominators for all five axes."""
    metrics = [r[engine]["vs_pdfjs"] for r in rows]
    visual = [m for m in metrics if "ssim" in m]
    text = [m for m in metrics if "text_exact" in m]
    nonempty = [m for m in text if m["chars_compared"]]
    timed = paired(rows, engine)
    ours, ref = (med(speed(r[e]) for r in timed) for e in (engine, "pdfjs"))
    ratios = [speed(r["pdfjs"])/speed(r[engine]) for r in timed]
    wins, ties, gaps = votes(ratios)
    exact_wins = sum(ratio > 1.1 and not r[engine]["vs_pdfjs"]["changed"] and
                     r[engine]["vs_pdfjs"].get("text_exact", False) for r, ratio in zip(timed, ratios))
    peaks = [r for r in rows if "ssim" in r[engine]["vs_pdfjs"] and
             all("peak_mib" in r[e] for e in (engine, "pdfjs"))]
    rss_votes = votes([r["pdfjs"]["peak_mib"]/r[engine]["peak_mib"] for r in peaks])
    outcomes = Counter((r[engine]["rendered"], r["pdfjs"]["rendered"]) for r in rows)
    return dict(
        documents=len(rows), opened=sum(r[engine]["opened"] for r in rows),
        rendered=sum(r[engine]["rendered"] for r in rows),
        open_pct=rate(sum(r[engine]["opened"] for r in rows), len(rows)),
        render_pct=rate(sum(r[engine]["rendered"] for r in rows), len(rows)),
        only_exr=outcomes[True, False], both=outcomes[True, True],
        only_pdfjs=outcomes[False, True], neither=outcomes[False, False],
        visual_pairs=len(visual), geometry_gaps=sum("geometry_mismatch" in m for m in metrics),
        ssim=average(m["ssim"] for m in visual), mae=average(m["mae"] for m in visual),
        exact_pct=average(m["exact_pct"] for m in visual), identical=sum(not m["changed"] for m in visual),
        text_pairs=len(text), text_exact=sum(m["text_exact"] for m in text),
        text_nonempty=len(nonempty), text_nonempty_exact=sum(m["text_exact"] for m in nonempty),
        text_pct=rate(sum(m["text_exact"] for m in nonempty), len(nonempty)),
        similarity=average(m["similarity"] for m in nonempty),
        timed=len(timed), median_ms=ours, pdfjs_ms=ref, speedup=ref/ours if ours else None,
        wins=wins, ties=ties, gaps=gaps, exact_wins=exact_wins, rss_pairs=len(peaks),
        rss_wins=rss_votes[0], rss_ties=rss_votes[1], rss_gaps=rss_votes[2],
        peak_mib=med(r[engine]["peak_mib"] for r in peaks), pdfjs_peak_mib=med(r["pdfjs"]["peak_mib"] for r in peaks),
    )


def summarize(rows):
    result = {"documents": len(rows), "pages": sum(r["pages"] or 0 for r in rows)}
    common = common_timings(rows)
    for engine in ENGINES:
        if engine == "pdfjs":
            opened = sum(r[engine]["opened"] for r in rows)
            rendered = sum(r[engine]["rendered"] for r in rows)
            values = dict(opened=opened, rendered=rendered, open_pct=rate(opened, len(rows)),
                          render_pct=rate(rendered, len(rows)))
        else:
            values = compare(rows, engine)
        values["text_ok"] = sum(r[engine]["text_ok"] for r in rows)
        values["white_targets"] = sum(len(r[engine].get("white_targets", [])) for r in rows)
        # Retain the common three-way comparison in JSON as well as the pairwise statistics.
        samples = [r[engine] for r in common]
        costs = sorted(speed(item) for item in samples)
        peaks = [item["peak_mib"] for item in samples]
        values["common"] = dict(
            documents=len(samples),
            median_open_ms=med(median(o for o, _ in s["timings"]) for s in samples),
            median_render_ms=med(median(t for _, t in s["timings"]) for s in samples),
            median_combined_ms=med(costs), p95_combined_ms=costs[ceil(.95*len(costs))-1] if costs else None,
            sum_combined_ms=round(sum(costs), 6), median_relative_mad_pct=med(relative_mad(s) for s in samples),
            median_peak_mib=med(peaks), max_peak_mib=max(peaks, default=None),
        )
        result[engine] = values
    return result


def groups(rows):
    yield "All", rows
    generated = [r for r in rows if r["source"] == "generated"]
    if generated:
        yield "Generated", generated
    for category in CATEGORIES:
        group = [r for r in rows if r["category"] == category]
        if group:
            yield category, group
    for name, tag in (("Showcase", "showcase"), ("Color fixtures", "pdf-color")):
        group = [r for r in rows if tag in r["tags"]]
        if group:
            yield name, group
    negatives = [r for r in rows if "oracle-rejection" in r["tags"]]
    if negatives:
        yield "Expected rejections", negatives


def validate(data):
    if data["schema"] != 1 or not data["documents"]:
        raise ValueError("unrecognized or empty measurements")
    rows, run = data["documents"], data["run"]
    for key in ("id", "sha256"):
        if len(set(r[key] for r in rows)) != len(rows):
            raise ValueError(f"duplicate {key}")
    if run["selection"]:
        requested = set(run["selection"])
        if (any(not {r["id"], r["category"]} & requested for r in rows)
                or requested - {r[k] for r in rows for k in ("id", "category")}):
            raise ValueError("measurements do not match the requested selection")
    else:
        keys = ("id", "path", "category", "tags", "source", "sha256", "bytes", "pages", "width", "tile")
        manifest = dict(schema=1, categories=dict(Counter(r["category"] for r in rows)),
                        documents=[{k: r[k] for k in keys} for r in rows])
        serialized = json.dumps(manifest, ensure_ascii=False, indent=2) + "\n"
        if sha256(serialized.encode()).hexdigest() != run["manifest_sha256"]:
            raise ValueError("incomplete or altered input manifest")
    for r in rows:
        if r["category"] not in CATEGORIES or not r["id"].startswith(r["category"] + "/"):
            raise ValueError(f"unknown category for {r['id']}")
    validate_measurements(rows, run)


def validate_measurements(rows, run, *, sampled=False):
    """Verify engine outputs after checking the corresponding input manifest."""
    for r in rows:
        expected = len(r["indices"]) if sampled else r["pages"] + int(bool(r["tile"]))
        if sorted(r["order"]) != sorted(ENGINES):
            raise ValueError(f"invalid engine order for {r['id']}")
        if (not 0 <= r["cpu_pct"] <= 100 or run["idle_percent"] < 100 and
                not 0 <= r.get("pre_cpu_pct", -1) <= round(run["idle_percent"], 2)):
            raise ValueError(f"invalid CPU sample for {r['id']}")
        for e in ENGINES:
            item = r[e]
            valid_count = item["pages"] > 0 and (r["pages"] is None or item["pages"] == r["pages"])
            if item["opened"] != (item["pages"] > 0) or item["text_ok"] and not valid_count:
                raise ValueError(f"inconsistent page count for {r['id']} {e}")
            if item["rendered"] and not 0 < item["peak_mib"] < float("inf"):
                raise ValueError(f"invalid peak RSS for {r['id']} {e}")
            complete = valid_count and item["targets"] == expected
            if item["rendered"] != complete or not 0 <= item["targets"] <= expected:
                raise ValueError(f"incomplete render for {r['id']} {e}")
            if item["text_ok"] != ("text_sha256" in item) or bool(item["targets"]) != ("rgba_sha256" in item):
                raise ValueError(f"missing or unexpected content digest for {r['id']} {e}")
            if "timings" in item:
                if (not item["rendered"] or len(item["timings"]) != run["rounds"]
                        or any(o < 0 or t <= 0 or not isfinite(o+t) for o, t in item["timings"])):
                    raise ValueError(f"incomplete timing for {r['id']} {e}")
            if e == "pdfjs":
                continue
            m = item["vs_pdfjs"]
            if ("text_exact" in m) != (item["text_ok"] and r["pdfjs"]["text_ok"]):
                raise ValueError(f"missing or unpaired text for {r['id']} {e}")
            if "text_exact" in m and m["text_exact"] != (item["text_sha256"] == r["pdfjs"]["text_sha256"]):
                raise ValueError(f"inconsistent text hashes for {r['id']} {e}")
            if "text_exact" in m:
                edits, chars = m["edits"], m["chars_compared"]
                lengths = (item["text_chars"], r["pdfjs"]["text_chars"])
                if (not 0 <= edits <= chars or m["text_exact"] != (edits == 0)
                        or not max(lengths) <= chars <= sum(lengths)
                        or m["similarity"] != (round(1-edits/chars, 8) if chars else 1)):
                    raise ValueError(f"invalid text metrics for {r['id']} {e}")
            both = item["rendered"] and r["pdfjs"]["rendered"]
            if ("ssim" in m) + ("geometry_mismatch" in m) != int(both):
                raise ValueError(f"missing or unpaired visual for {r['id']} {e}")
            if "ssim" in m and (not -1 <= m["ssim"] <= 1 or not 0 <= m["mae"] <= 255
                                or not m["pixels"] or not 0 <= m["changed"] <= m["pixels"]
                                or (m["changed"] == 0) != (item["rgba_sha256"] == r["pdfjs"]["rgba_sha256"])
                                or abs(m["exact_pct"] - (100 - 100*m["changed"]/m["pixels"])) > .000001):
                raise ValueError(f"invalid pixel metric for {r['id']} {e}")


def outcome_digest(data):
    """Bind the actual inputs, render plans and outputs independently of timing and tags."""
    outcomes = []
    for row in data["documents"]:
        entry = {k: row[k] for k in ("id", "sha256", "pages", "width", "tile")}
        if "indices" in row:
            entry["indices"] = row["indices"]
        for e in ENGINES:
            entry[e] = {k: row[e].get(k) for k in ("opened", "pages", "rendered", "targets", "text_ok",
                                                   "rgba_sha256", "text_sha256", "white_targets", "vs_pdfjs")}
        outcomes.append(entry)
    payload = json.dumps(outcomes, sort_keys=True, separators=(",", ":"), allow_nan=False)
    return sha256(payload.encode()).hexdigest()


def control_cases(rows):
    return [r for r in rows if r["source"] == "generated" and
            (r["id"] == DINGBATS or {"AP", "no-AP"}.intersection(r["tags"]))]


def check_controls(data, evidence_hash, controls):
    if controls["schema"] != 1 or controls["results_sha256"] != evidence_hash:
        raise ValueError("unrelated control results, rerun probe_content.py")
    checked = {}
    for row, probe in zip(control_cases(data["documents"]), controls["documents"], strict=True):
        if row["id"] != probe["id"] or probe.get("sha256") == row["sha256"]:
            raise ValueError(f"wrong control for {row['id']}")
        for engine in ENGINES:
            if row["id"] == DINGBATS:
                if not 0 <= probe[engine]["boxes"] <= probe[engine]["regions"]:
                    raise ValueError(f"invalid glyph counts for {engine}")
                continue
            if not probe.get("sha256"):
                raise ValueError("missing control hash")
            identical = probe[engine]["rgba_sha256"] == row[engine]["rgba_sha256"]
            changed, pixels = probe[engine]["changed"], probe[engine]["pixels"]
            paired = row["native" if engine == "pdfjs" else engine]["vs_pdfjs"]
            if (identical != (changed == 0) or not 0 <= changed <= pixels or pixels <= 0
                    or paired.get("pixels", pixels) != pixels):
                raise ValueError(f"invalid control count for {row['id']} {engine}")
        checked[row["id"]] = probe
    return checked


def fmt(value, digits=2, suffix=""):
    return "—" if value is None else f"{value:.{digits}f}{suffix}"


def pct(value):
    return fmt(value, 1, "%")


def fraction(count, total):
    return f"{count}/{total} ({pct(rate(count, total))})" if total else "—"


def pair(n, w):
    return str(n) if n == w else f"{n} / {w}"


def table(lines, headers, rows, *, numeric=True):
    lines.append("| " + " | ".join(headers) + " |")
    lines.append("|:---|" + ("---:|" if numeric else ":---|")*(len(headers)-1))
    for row in rows:
        if len(row) != len(headers):
            raise ValueError("table row length mismatch")
        lines.append("| " + " | ".join(map(str, row)) + " |")
    lines.append("")


def common_timings(rows):
    return [r for r in rows if all("timings" in r[e] for e in ENGINES) and
            all("ssim" in r[e]["vs_pdfjs"] for e in ("native", "wasm"))]


def highlights(lines, rows):
    exclusive = [r for r in rows if r["pdfjs"]["rendered"] and
                 not r["native"]["rendered"] and not r["wasm"]["rendered"]]
    expected = sum("oracle-rejection" in r["tags"] for r in exclusive)
    damaged = sum(r["category"] == "recovery-damaged" for r in exclusive)
    if expected and damaged:
        others = [r for r in exclusive if "oracle-rejection" not in r["tags"] and r["category"] != "recovery-damaged"]
        if {Path(r["id"]).name for r in others} == {"pattern-colored", "pattern-uncolored", "form-depth-48"}:
            rest = " The other three were the two tiling patterns and a form nested 48 levels deep."
        else:
            rest = f" Another {len(others)} fell outside those groups." if others else ""
        lines.extend([f"**PDF.js alone completed {len(exclusive)} documents.** Of these, {expected} were "
                      f"expected EXReader rejections and {damaged} were damaged files." + rest, ""])
    common = common_timings(rows)
    generated = [r for r in common if r["source"] == "generated"]
    fixtures = [r for r in common if "pdf-color" in r["tags"]]
    if generated and fixtures:
        times = [median(speed(r[e]) for r in generated) for e in ENGINES]
        share = [rate(sum(speed(r[e]) for r in fixtures), sum(speed(r[e]) for r in common)) for e in ENGINES]
        fastest = min(ENGINES, key=lambda e: median(speed(r[e]) for r in common))
        lines.extend([f"**{LABELS[fastest]} had the lowest overall median** on the {len(common)} common cases. "
                      f"On the {len(generated)} comparable generated PDFs, median open + render times were "
                      f"**{times[0]:.2f} ms Native, {times[1]:.2f} ms WASM and {times[2]:.2f} ms PDF.js**. "
                      f"The {len(fixtures)} comparable color fixtures accounted for {pct(share[0])} of summed "
                      f"Native time, {pct(share[1])} of WASM time and {pct(share[2])} of PDF.js time.", ""])


def totals(lines, rows, stats):
    common = common_timings(rows)
    stress = [r for r in common if r["category"] == "stress-scale"]
    ref = stats["pdfjs"]["common"]["median_combined_ms"]
    summary = []
    for engine in ENGINES:
        item = stats[engine]
        timed = item["common"]
        total = timed["median_combined_ms"]
        peak = med(r[engine]["peak_mib"] for r in stress)
        summary.append([LABELS[engine], fraction(item["opened"], len(rows)),
                        fraction(item["rendered"], len(rows)),
                        fmt(timed["median_open_ms"], 3), fmt(timed["median_render_ms"], 3), fmt(total, 3),
                        fmt(ref/total if total else None, 2, "×"), pct(timed["median_relative_mad_pct"]),
                        fmt(peak, 1)])
    lines.append(f"All {len(rows)} documents count toward success. The timing columns use the {len(common)} "
                 "documents with complete, same-size output and repeat timings from all three engines.\n")
    table(lines, ["Engine", "Opened", "Rendered all", "Open ms", "Render ms",
                  "Combined ms", "PDF.js / engine", "Relative MAD", "Stress peak MiB¹"], summary)
    fidelity = []
    for e in ("native", "wasm"):
        s = stats[e]
        fidelity.append([LABELS[e], s["visual_pairs"], fmt(s["ssim"], 4), fmt(s["mae"]), pct(s["exact_pct"]),
                         s["identical"], fraction(s["text_nonempty_exact"], s["text_nonempty"]),
                         pct(100*s["similarity"] if s["similarity"] is not None else None),
                         fraction(s["text_exact"], s["text_pairs"])])
    table(lines, ["vs PDF.js", "Visual pairs", "SSIM", "MAE", "Exact RGB", "Identical rasters",
                  "Exact text²", "Similarity²", "Including empty"], fidelity)
    both = [r for r in rows if r["native"]["rendered"] and r["wasm"]["rendered"]]
    same = sum(r["native"]["rgba_sha256"] == r["wasm"]["rgba_sha256"] for r in both)
    text = [r for r in rows if r["native"]["text_ok"] and r["wasm"]["text_ok"]]
    same_text = sum(r["native"]["text_sha256"] == r["wasm"]["text_sha256"] for r in text)
    white = [r for r in rows if r["native"]["vs_pdfjs"].get("changed") == 0 and
             len(r["native"].get("white_targets", [])) == r["native"]["targets"]]
    zero_exact = [m for r in rows if (m := r["native"]["vs_pdfjs"]).get("ssim", 0) >= .99
                  and m["changed"] == m["pixels"]]
    lines.extend([
        f"¹ Median peak process RSS on {len(stress)} completed stress documents. "
        "² The primary text scores exclude pairs where both sides returned only empty text. "
        "One-sided omissions count as differences.",
        "",
        f"Native and WASM agreed on **{same}/{len(both)}** complete raster sets and "
        f"**{same_text}/{len(text)}** normalized text sets. "
        "An identical raster set means every pixel matched on every target. "
        f"Of the {stats['native']['identical']} Native matches against PDF.js, "
        f"{len(white)} were entirely white in both engines.", "",
    ])
    if zero_exact:
        lines.extend([f"**{len(zero_exact)} documents had SSIM ≥ 0.99 and zero exact RGB pixels** "
                      "between Native and PDF.js. A high luminance score can conceal a color shift across "
                      "the entire page.", ""])


def category_tables(lines, summaries):
    lines.extend(["## Coverage and fidelity by category", "",
                  "O/R gives open and complete-render rates. Render W/T/G counts PDFs completed by EXReader "
                  "alone, both readers and PDF.js alone. Joint failures appear under Neither. Generated combines "
                  "the first nine categories. The ↳ rows are subsets of real-samples.", ""])
    coverage, quality, performance = [], [], []
    for name, group in summaries.items():
        n, w, p = (group[e] for e in ENGINES)
        label = name if name in CATEGORIES else f"**{name}**" if name in ("All", "Generated") else f"↳ {name}"

        def dual(key, formatter=str):
            return pair(formatter(n[key]), formatter(w[key]))

        def rates(item):
            return f"{pct(item['open_pct'])} / {pct(item['render_pct'])}"

        def renders(item):
            return f"{item['only_exr']}/{item['both']}/{item['only_pdfjs']}"

        coverage.append([label, group["documents"], group["pages"], rates(p), rates(n), rates(w),
                         pair(renders(n), renders(w)), dual("neither")])
        exact = pair(*(fraction(s["text_nonempty_exact"], s["text_nonempty"]) for s in (n, w)))
        quality.append([label, dual("visual_pairs"), dual("ssim", lambda v: fmt(v, 4)), dual("mae", fmt),
                        dual("exact_pct", pct), dual("identical"), exact,
                        dual("similarity", lambda v: pct(100*v if v is not None else None))])
        performance.append([label, dual("timed"), dual("pdfjs_ms", fmt),
                            fmt(n["median_ms"]), fmt(n["speedup"], 2, "×"), wtg(n),
                            fmt(w["median_ms"]), fmt(w["speedup"], 2, "×"), wtg(w)])
    table(lines, ["Category", "PDFs", "Pages", "PDF.js O/R", "Native O/R", "WASM O/R",
                  "Render W/T/G", "Neither"], coverage)
    lines.extend(["Shared values apply to both EXReader engines. Where the measurements differ, paired values "
                  "show Native then WASM. A dash means there were no eligible pairs.", ""])
    table(lines, ["Category", "Pairs", "SSIM ↑", "MAE ↓", "Exact RGB ↑", "Exact raster sets", "Exact text²",
                  "Similarity²"], quality)
    lines.extend(["Text and pixels measure agreement with PDF.js. They cannot determine which reader is correct.", ""])
    lines.extend(["## Median open + render time and win/tie/gap breakdown", "",
                  "Each cell in ms covers a whole document. The ratio divides the two medians on paired documents. "
                  "W/T/G counts individual speed wins, ties and gaps. An engine wins when its counterpart takes "
                  "over 1.10× as long. A ratio inside the symmetric band is a tie. Failed or unequal-size renders "
                  "have no speed vote. A fast result can still have poor visual fidelity.", ""])
    table(lines, ["Category", "Timed", "PDF.js ms", "Native ms", "×", "N W/T/G",
                  "WASM ms", "×", "W W/T/G"], performance)
    n, w = summaries["All"]["native"], summaries["All"]["wasm"]
    if n["wins"] or w["wins"]:
        matches = [f"**{v['exact_wins']}/{v['wins']} {label}**" for label, v in (("Native", n), ("WASM", w))
                   if v["wins"]]
        lines.extend(["Of the timing wins, " + " and ".join(matches) + " also matched PDF.js exactly on "
                      "every RGB pixel and every normalized text page, including empty pages.", ""])


def wtg(item, prefix=""):
    return "/".join(str(item[prefix + key]) for key in ("wins", "ties", "gaps"))


def memory(lines, rows, summaries):
    lines.extend(["## Peak process RSS on heavy documents", "",
                  "MiB, median / maximum of first-pass process high-water marks on complete triples. "
                  "The numbers include the Python or Node host, engine, input, page caches and RGBA readback. "
                  "They describe the cost of these configurations, including the runtime overhead.", ""])
    items = []
    for label, key in (("All", None), ("Stress", "stress-scale"), ("Many pages", "multi-page"),
                       ("High-DPI tiles", "tile"), ("Showcase", "showcase")):
        group = [r for r in common_timings(rows) if key is None or key in r["tags"] or key == r["category"]]
        if not group:
            continue
        peaks = [[r[e]["peak_mib"] for r in group] for e in ENGINES]
        items.append([label, len(group), *(f"{median(v):.1f} / {max(v):.1f}" for v in peaks)])
    table(lines, ["Cohort", "PDFs", "Native", "WASM", "PDF.js"], items)
    lines.extend(["<details><summary>Category medians and memory wins, ties and gaps</summary>", "",
                  "Peak RSS in MiB for same-size completed pairs. A reader wins when its counterpart uses "
                  "over 1.10× the memory. The PDF.js column uses the corresponding comparison set.", ""])
    items = []
    for name, group in summaries.items():
        if name not in CATEGORIES and name not in ("All", "Generated"):
            continue
        n, w = group["native"], group["wasm"]
        items.append([name, pair(n["rss_pairs"], w["rss_pairs"]),
                      pair(fmt(n["pdfjs_peak_mib"], 1), fmt(w["pdfjs_peak_mib"], 1)),
                      fmt(n["peak_mib"], 1), wtg(n, "rss_"), fmt(w["peak_mib"], 1), wtg(w, "rss_")])
    table(lines, ["Category", "Pairs", "PDF.js", "Native", "N W/T/G", "WASM", "W W/T/G"], items)
    lines.extend(["</details>", ""])


def tail_cost(lines, rows):
    lines.extend(["### Cost of the slow cases", "",
                  "Each column uses the same complete triples. P95 is the nearest-rank 95th percentile of "
                  "per-document medians in milliseconds. The sums estimate one pass in seconds by adding those "
                  "medians. These exclude process startup, verification and failed documents.", ""])
    common = common_timings(rows)
    meshes = [r for r in common if r["id"].startswith("real-samples/native-mesh")]
    cohorts = {"All": common, "Generated": [r for r in common if r["source"] == "generated"],
               "Showcase": [r for r in common if "showcase" in r["tags"]],
               "Color fixtures": [r for r in common if "pdf-color" in r["tags"]],
               "↳ `native-*`": [r for r in common if r["id"].startswith("real-samples/native-")],
               "↳ `native-mesh*`": meshes}
    items = []
    for label, group in cohorts.items():
        if not group:
            continue
        times = [sorted(speed(r[e]) for r in group) for e in ENGINES]
        items.append([label, len(group), *(fmt(ts[ceil(.95*len(ts))-1], 1) for ts in times),
                      *(fmt(sum(ts)/1000, 2) for ts in times)])
    table(lines, ["Cohort", "PDFs", "Native p95", "WASM p95", "PDF.js p95",
                  "Native sum s", "WASM sum s", "PDF.js sum s"], items)
    if meshes:
        times = [median(speed(r[e]) for r in meshes) for e in ENGINES]
        share = rate(sum(speed(r["native"]) for r in meshes), sum(speed(r["native"]) for r in common))
        lines.extend([f"The {len(meshes)} `native-mesh*` fixtures alone consumed **{pct(share)}** of summed "
                      f"Native time. Their medians were {times[0]:.2f} ms Native, {times[1]:.2f} ms WASM "
                      f"and {times[2]:.2f} ms PDF.js. Both ↳ rows are subsets of Color fixtures.", ""])


def showcase(lines, rows):
    examples = [r for r in rows if "showcase" in r["tags"]]
    if not examples:
        return
    lines.extend(["## Showcase documents", "",
                  "These files are shown separately because the small color controls outnumber them. "
                  "The first text difference is a one-based page number.", ""])
    items = []
    for row in examples:
        n, w = (row[e]["vs_pdfjs"] for e in ("native", "wasm"))

        def both(key, formatter=str):
            return pair(*(formatter(m[key]) if key in m else "—" for m in (n, w)))

        items.append([f"[{Path(row['path']).name}](../../{row['source']})", row["pages"],
                      both("ssim", lambda v: fmt(v, 4)),
                      both("worst_target") if row["pages"] > 1 else "1", both("first_text_diff"),
                      both("similarity", lambda v: fmt(v*100, 2, "%")),
                      *(fmt(speed(row[e])) for e in ENGINES)])
    table(lines, ["File", "Pages", "SSIM", "Lowest SSIM page", "First text diff", "Similarity",
                  "Native ms", "WASM ms", "PDF.js ms"], items)


def confirmed_text(row, ours, theirs):
    """Check proposed readings of a one-page synthetic case against all three captures."""
    def digest(value):
        return sha256(json.dumps([value], ensure_ascii=False).encode()).hexdigest()

    return all(row[e].get("text_sha256") == digest(theirs if e == "pdfjs" else ours) for e in ENGINES)


def gray_probe(row):
    """Identify uniform swatches by reproducing the complete measured frame hashes."""
    if row["id"] != "real-samples/groupgray" or row["width"] != 320:
        return ""
    levels = {}
    for gray in range(256):
        rgba = bytes((gray, gray, gray, 255)) * (320 * 320)
        frames = [dict(slot=0, width=320, height=320, hash=sha256(rgba).hexdigest())]
        levels[sha256(json.dumps(frames, sort_keys=True).encode()).hexdigest()] = gray
    n, w, p = (levels.get(row[e].get("rgba_sha256")) for e in ENGINES)
    if None in (n, w, p):
        return ""
    return (f"Uniform gray levels were {n} Native, {w} WASM and {p} PDF.js. "
            "The [group test](../../tests/test_pdf_groupcs.c#L222-L226) expects 124–134.")


def diagnostics(lines, rows, checks):
    lines.extend(["## Top Remaining Gaps for Fortresses 1–4", "",
                  "Each ID works with `--only`. Differences need attribution. PDF.js can also return incomplete "
                  "content. The synthetic text examples and gray levels below are checked against the recorded "
                  "output hashes.", ""])
    items = []

    def key(row):
        return f"`{row['id']}`"

    def candidates(group, engine="native"):
        return [(r, r[engine]["vs_pdfjs"]) for r in group]

    recovery = [r for r in rows if r["category"] == "recovery-damaged"]
    if recovery:
        misses = [r for r in recovery if r["pdfjs"]["rendered"] and not r["native"]["rendered"]]
        if misses:
            sample = next((r for r in misses if "rebuild" in r["tags"]), misses[0])
            failed_open = sum(not r["native"]["opened"] for r in misses)
            items.append(["1 · Recovery", key(sample), f"Of {len(misses)} damaged files that PDF.js rendered "
                          f"and Native missed, {failed_open} failed to open and {len(misses)-failed_open} "
                          "failed during rendering. Check cross-reference reconstruction first."])
        diffs = [(r, m) for r, m in candidates(recovery) if m.get("text_exact") is False]
        if diffs:
            items.append(["1 · Revision choice", key(diffs[0][0]),
                          f"Text differs in {len(diffs)} recovered {'file' if len(diffs) == 1 else 'files'}. "
                          "Check which content stream was used."])
        by_name = {r["id"].split("/")[-1]: r for r in recovery}
        short, full = by_name.get("flate-tail-6"), by_name.get("preamble-physical")
        if short and full:
            counts = [(e, short[e].get("text_chars"), full[e].get("text_chars")) for e in ENGINES]
            partial = [f"{LABELS[e]} recovered {n} of {total}" for e, n, total in counts
                       if short[e]["rendered"] and n is not None and total and n < total]
            if partial:
                items.append(["1 · Partial recovery", key(short), " · ".join(partial)
                              + ". Counts compare extracted characters with the intact control."])

    def lowest(label, group, hint, engine="native"):
        visible = [(r, m) for r, m in candidates(group, engine) if "ssim" in m]
        if visible:
            r, m = min(visible, key=lambda x: x[1]["ssim"])
            if r["id"] in checks and "changed" in checks[r["id"]][engine]:
                probe = checks[r["id"]]
                hint = (f"Removing `/Annots` changed {probe[engine]['changed']:,} pixels in {LABELS[engine]} "
                        f"and {probe['pdfjs']['changed']:,} in PDF.js.")
            items.append([label, key(r), f"{LABELS[engine]} SSIM {m['ssim']:.4f}, MAE {m['mae']:.2f}, "
                          f"{m['exact_pct']:.1f}% exact pixels. {hint}"])

    fonts = [r for r in rows if r["category"] in ("fonts-multilingual", "layout-typography")
             or (r["category"] == "stress-scale" and "text" in r["tags"])]
    lowest("2 · Font rendering", fonts, "Check glyph widths and baseline alignment at small sizes.")
    if DINGBATS in checks:
        probe = checks[DINGBATS]
        counts = ", ".join(f"{LABELS[e]} {probe[e]['boxes']}/{probe[e]['regions']}" for e in ENGINES)
        items.append(["2 · Glyph fallback", f"`{DINGBATS}`", f"Hollow boxes among separated symbols — "
                      f"{counts}. Check glyph coverage independently of Unicode extraction."])
    text = [(r, m) for r, m in candidates(rows) if m.get("text_exact") is False
            and r["category"] != "recovery-damaged"]
    if text:
        r, m = min(text, key=lambda x: x[1]["similarity"])
        hint = f"Compare page {m['first_text_diff']} before normalization."
        if r["id"] == DINGBATS and confirmed_text(r, "✡✢✣✤✥✦ ❁❂❃❄❅❆", "ABCDEF abcdef"):
            hint = "EXReader extracted dingbats. PDF.js returned the underlying codes as `ABCDEF abcdef`."
        items.append(["2 · Text", key(r), f"{m['edits']} edits, {100*m['similarity']:.1f}% similarity. " + hint])
        for r, m in text:
            if r["id"] == "fonts-multilingual/differences" and confirmed_text(r, "éÁ ﬁﬂ Ω", "éÁ fifl Ω"):
                items.append(["2 · Ligatures", key(r), "EXReader kept `ﬁﬂ` while PDF.js produced `fifl`. "
                              "NFC preserves this difference."])
            if r["id"] == "fonts-multilingual/type3-vector" and confirmed_text(r, "EXREXR", "EXR EXR"):
                single = sum("Type3" in case["tags"] and metric["edits"] == 1 for case, metric in text)
                items.append(["2 · Line breaks", key(r), f"{single} Type 3 files differ by one edit. "
                              "Here EXReader returned `EXREXR` and PDF.js returned `EXR EXR`."])
    patterns = [r for r in rows if "tiling" in r["tags"] and r["pdfjs"]["rendered"] and not r["native"]["rendered"]]
    if patterns:
        details = [r["native"]["errors"][0].partition(" / ")[2] for r in patterns]
        items.append(["3 · Tiling", "<br>".join(key(r) for r in patterns), "Native returned " +
                      " and ".join(f"“{s}”" for s in details) + ". Check Pattern resources and color selection."])
    lowest("3 · Paint", [r for r in rows if r["category"] in ("color-blending", "vectors-shadings",
           "images-compression")], "Check the source pixels before compositing.")
    controls = [r for r in rows if "pdf-color" in r["tags"] and "ssim" in r["native"]["vs_pdfjs"]]
    if controls:
        sample = max(controls, key=lambda r: r["native"]["vs_pdfjs"]["mae"])
        m = sample["native"]["vs_pdfjs"]
        hint = gray_probe(sample) or "Check the declared group space and the repository color oracle."
        items.append(["3 · Color difference", key(sample), f"Peak color-fixture MAE {m['mae']:.2f} with SSIM "
                      f"{m['ssim']:.4f}. " + hint])
    controls = [r for r in common_timings(rows) if "pdf-color" in r["tags"]]
    if controls:
        slow = max(controls, key=lambda r: speed(r["native"])/speed(r["pdfjs"]))
        items.append(["3 · Color cost", key(slow), f"Largest relative Native slowdown among color fixtures. "
                      f"Native {speed(slow['native']):.1f} ms, WASM {speed(slow['wasm']):.1f} ms, "
                      f"PDF.js {speed(slow['pdfjs']):.1f} ms. Profile group compositing."])
    lowest("3 · Appearances", [r for r in rows if {"AP", "no-AP"}.intersection(r["tags"])],
           "Compare the paired AP and no-AP documents.")
    deep = [r for r in rows if "Form" in r["tags"] and not r["native"]["rendered"] and r["pdfjs"]["rendered"]]
    if deep:
        items.append(["3 · Nested forms", key(deep[0]), "Native reported “" +
                      deep[0]["native"]["errors"][0].partition(" / ")[2] + "”. PDF.js completed the page."])
    stress = [r for r in rows if r["category"] == "stress-scale" or "showcase" in r["tags"]]
    timed = common_timings(stress)
    if timed:
        worst = max(timed, key=lambda r: speed(r["wasm"])-speed(r["native"]))
        items.append(["4 · Whole document", key(worst), "Largest WASM minus Native time on stress and showcase files. "
                      f"WASM {speed(worst['wasm']):.2f} ms, Native {speed(worst['native']):.2f} ms, "
                      f"PDF.js {speed(worst['pdfjs']):.2f} ms. Use as a full-load control for range tests."])
        largest = max(timed, key=lambda r: r["wasm"]["peak_mib"])
        items.append(["4 · Working set", key(largest), f"Highest heavy-set WASM peak "
                      f"{largest['wasm']['peak_mib']:.1f} MiB. Native used {largest['native']['peak_mib']:.1f} MiB "
                      f"and PDF.js {largest['pdfjs']['peak_mib']:.1f} MiB."])
    table(lines, ["Fortress", "Reproduction ID", "Observed result and next check"], items, numeric=False)


def failures(lines, rows, checks):
    lines.extend(["## Failure accounting", ""])
    # Keep expected rejections visible, without presenting them as defects.
    negatives = [r for r in rows if "oracle-rejection" in r["tags"]]
    if negatives:
        other = summarize([r for r in rows if "oracle-rejection" not in r["tags"]])
        limits = sum("EXR_LIMIT" in r["tags"] for r in negatives)
        lines.extend([
            "The [shading oracle](../../tests/fixtures/pdf-color/shading-function-manifest.json) and "
            "[group tests](../../tests/test_pdf_groupcs.c) "
            f"expect {len(negatives)-limits} format and {limits} limit rejections. All {len(negatives)} "
            "count in the raw totals above. A successful PDF.js call may paint a fallback or leave the page white.",
            "",
            f"Outside these negative controls, Native rendered {other['native']['rendered']}/{other['documents']}, "
            f"WASM {other['wasm']['rendered']}/{other['documents']} and PDF.js "
            f"{other['pdfjs']['rendered']}/{other['documents']}. Damaged documents remain in this count.", "",
        ])
    count_rows = []
    for e in ENGINES:
        incomplete = sum(r[e]["rendered"] and "timings" not in r[e] for r in rows)
        count_rows.append([LABELS[e], sum(not r[e]["opened"] for r in rows),
                           sum(r[e]["opened"] and not r[e]["rendered"] for r in rows),
                           sum(r[e]["opened"] and not r[e]["text_ok"] for r in rows),
                           incomplete, sum(bool(r[e].get("warnings")) for r in rows),
                           sum(len(r[e].get("white_targets", [])) for r in rows)])
    table(lines, ["Engine", "No open", "Open but incomplete", "Text failed after open",
                  "Missing timings after render", "PDFs with warnings", "White targets"], count_rows)
    canvas = [r for r in rows if any("OffscreenCanvas" in w for w in r["pdfjs"].get("warnings", []))]
    if canvas:
        lines.extend([f"PDF.js warned that missing OffscreenCanvas support in Node may affect {len(canvas)} "
                      "appearances. The affected cases were " +
                      ", ".join(f"`{Path(r['id']).name}`" for r in canvas) + ".", ""])
    one_white = [r for r in rows if "ssim" in r["native"]["vs_pdfjs"]
                 and r["native"].get("white_targets") != r["pdfjs"].get("white_targets")]
    if one_white:
        for engine, peer in (("native", "pdfjs"), ("pdfjs", "native")):
            difference = [r for r in one_white if set(r[engine].get("white_targets", [])) -
                          set(r[peer].get("white_targets", []))]
            if difference:
                examples = ", ".join(f"`{Path(r['id']).name}`" for r in difference[:6])
                lines.extend([f"{LABELS[engine]} returned white where {LABELS[peer]} drew content on "
                              f"{len(difference)} documents including {examples}.", ""])
    lines.extend(["White targets include intentional empty or fully clipped scenes. The JSON retains worker errors, "
                  "up to six distinct document warnings, target counts, per-document digests and the first text "
                  "mismatch. The browser distribution’s one-time Node legacy-build advisory is omitted.", ""])
    variants = []
    for category, label in (("annotations", "Annotations"), ("forms-navigation", "Form fields")):
        for tag in ("AP", "no-AP"):
            group = [r for r in rows if r["id"] in checks and r["category"] == category and tag in r["tags"]]
            if group:
                counts = [sum(checks[r["id"]][e]["changed"] > 0 for r in group) for e in ENGINES]
                means = [average(r[e]["vs_pdfjs"]["ssim"] for r in group if "ssim" in r[e]["vs_pdfjs"])
                         for e in ("native", "wasm")]
                variants.append([label, "Yes" if tag == "AP" else "No", len(group), *counts,
                                 pair(*(fmt(value, 4) for value in means))])
    if variants:
        lines.extend(["### Did the annotation or widget affect the page?", "",
                      "The untimed [controls](../../tools/hell_corpus/baseline.controls.json) reproduce each "
                      "original raster, then remove just the page’s `/Annots` array with equal-length whitespace. "
                      "Engine columns count documents where at least one pixel changed. A border alone can "
                      "count. Unchanged pixels mean the annotation had no visible effect in this canvas pass. "
                      "SSIM compares the original pages to PDF.js.", ""])
        table(lines, ["Cases", "Explicit `/AP`", "PDFs", "Native", "WASM", "PDF.js", "Mean SSIM"], variants)


def method(lines, data, evidence_hash, controls_hash):
    run, rows = data["run"], data["documents"]
    build = run.get("build", {})
    compiler = ""
    if all(k in build for k in ("cmake", "CMAKE_GENERATOR", "CMAKE_BUILD_TYPE", "CMAKE_C_COMPILER_ID",
                                "CMAKE_C_COMPILER_VERSION", "CMAKE_C_FLAGS_RELEASE", "EXR_ENABLE_IMAGE_AVIF")):
        compiler = (f" CMake {build['cmake']}, {build['CMAKE_GENERATOR']} {build['CMAKE_BUILD_TYPE']}, "
                    f"{build['CMAKE_C_COMPILER_ID']} {build['CMAKE_C_COMPILER_VERSION']} "
                    f"(`{build['CMAKE_C_FLAGS_RELEASE']}`), AVIF {build['EXR_ENABLE_IMAGE_AVIF']}.")
    pre = [r["pre_cpu_pct"] for r in rows if "pre_cpu_pct" in r]
    busy = [r["cpu_pct"] for r in rows]
    zlib = f" (zlib {run['zlib']})" if "zlib" in run else ""
    flags = "".join(f" `{flag}`" for flag in run["node_flags"])
    gate = (f"Each triplet waited for CPU use ≤{run['idle_percent']:g}% over 0.5 s. "
            f"Median pre-run load was {median(pre):.1f}%." if pre else "CPU gating was disabled.")
    lines.extend([
        "## Method and replay", "",
        f"- The run used EXReader {run['version']} at `{run['revision']}` on {run['host']}, {run['cpu']}. "
        f"Python {run['python']}{zlib}, NumPy {run['numpy']}, Node {run['node']}{flags}, "
        f"PDF.js {run['pdfjs']} and @napi-rs/canvas {run['canvas']}." + compiler,
        "- Every page is rendered on white at 640 px wide after cropping and rotation, with 320 px for color "
        "fixtures, 960 px for dense operations and 1440 px for CAD. The three tile cases add a 1024 × 768 "
        "device-space crop at 288, 576 or 864 dpi. Opening requires at least one page. Complete rendering "
        "requires the expected page count and all outputs on the capture pass.",
        "- The bundled WASM reader and native C ABI use the same Liberation Sans fallback. PDF.js uses the "
        "checked-in browser distribution in headless Node, local standard fonts, CMaps and codecs with system "
        "fonts disabled. Annotations use the canvas display pass. DOM overlays, clicking, form edits, outline "
        "semantics, range requests and cancellation are outside these scores.",
        "- Visual metrics require matching dimensions on every target. SSIM uses 8 × 8 non-overlapping BT.601 "
        "luma windows, replicated edges, population moments and constants 2.55² and 7.65². MAE is the mean "
        "absolute RGB channel error on 0–255. SSIM and MAE average targets per document. Exact RGB counts pixels "
        "matching in all three channels across its targets. Each document has one vote in the final means.",
        "- Normalize each page to Unicode NFC, collapse whitespace and trim. Keep case, punctuation and page "
        "boundaries. Exact match requires every page. Similarity is 1 minus summed code-point Levenshtein "
        "distances divided by summed longer-page lengths. Text is scored independently of rendering.",
        f"- One fresh process per engine and document, six rotating execution orders, {run['timeout_s']} s "
        "timeout per process. First pass captures pixels, process peak RSS before extraction and page text. "
        f"Each of {run['rounds']} timed trials reopens the in-memory input and renders all targets. "
        "Trials include page retrieval, lazy resource loads, canvas setup and RGBA readback. They exclude "
        "runtime initialization, input and output file transfers, text extraction, hashing and teardown. "
        "A changed target hash on any repeat disqualifies the timing. "
        "Timing medians are per document, then across documents. The combined median uses paired sums. "
        "Relative MAD is the median across documents of each document’s median absolute deviation divided "
        "by its median combined time.",
        f"- {gate} Median system load during the triplets was {median(busy):.1f}% including the benchmark, "
        f"with {sum(v > 50 for v in busy)} above 50%. The win/tie/gap band is descriptive. Scheduling noise "
        "can exceed it even after waiting for a quiet start.",
        "- The [generator](../../tools/hell_corpus/generate.py) uses original geometry, text and bitmaps, "
        "[MIT test fonts](../../tests/fixtures/fonts/README.md) and synthetic test codec payloads. "
        "The embedded CID cases use geometric stand-ins to measure mapping and advances. The Type 3 cases "
        "draw original glyphs. "
        "[Showcase provenance](../../showcase/samples/README.md) includes the original NIST publication with its "
        "notices. No external PDF collection or platform font is downloaded. The color inventory excludes files "
        "named bad, truncated, budget or degenerate and the type-99 freeform rejection case.",
        *(["- The optional [content probes](../../tools/hell_corpus/probe_content.py) use the same workers and "
           "one verification repeat. On the two ZapfDingbats lines, split ink below RGB 128 at empty rows and "
           "columns. A hollow box has four fully inked edges and an empty central half in both dimensions."]
          if controls_hash else []),
        "",
        "### Reproduce from the repository root", "",
        "Use the engine revision above with this suite present. Match Python and zlib for byte-identical "
        "compressed inputs. The self-tests use the standard library "
        "and additionally check pixel arithmetic when NumPy is installed. Replay the committed JSON offline with "
        "the final command by substituting `tools/hell_corpus/baseline.json` for the fresh results file.", "",
        "```powershell",
        "python tests/check_hell_corpus.py",
        "New-Item -ItemType Directory -Force build/f5/tmp | Out-Null",
        '$env:TEMP = $env:TMP = (Resolve-Path build/f5/tmp).Path',
        '$env:SSL_CERT_FILE = "$env:APPDATA\\Python\\Python314\\site-packages\\certifi\\cacert.pem"',
        "$env:CURL_CA_BUNDLE = $env:SSL_CERT_FILE",
        "cmake -S . -B build/f5 -G Ninja -DCMAKE_BUILD_TYPE=Release -DEXR_ENABLE_IMAGE_AVIF=OFF "
        "-DEXR_BUILD_TESTS=OFF -DEXR_BUILD_INSTANT_READER=OFF",
        "cmake --build build/f5 --target exreader --parallel 3",
        f"python -m pip install numpy=={run['numpy']}",
        f"npm.cmd install --prefix build/f5/node --ignore-scripts --no-audit --no-fund --save-exact "
        f"@napi-rs/canvas@{run['canvas']} node-win-x64@{run['node'].lstrip('v')}",
        "python tools/hell_corpus/generate.py",
        f"python tools/hell_corpus/run_benchmark.py --rounds {run['rounds']} "
        f"--idle-percent {run['idle_percent']:g} --timeout {run['timeout_s']}" +
        "".join(f" --only {value}" for value in run["selection"]),
        *(["python tools/hell_corpus/probe_content.py build/f5/results.json"] if controls_hash else []),
        "python tools/hell_corpus/report.py build/f5/results.json --out build/f5/scorecard.md "
        "--summary build/f5/summary.json",
        "```", "",
        "Use `--only category/name` for a single case or `--only category` for a slice. Starting another run "
        "replaces the work directory’s checkpoint. `--resume` requires matching inputs, code and settings. "
        "The report automatically reads the adjacent `.controls.json` file when present. Regenerate it "
        "after changing the measurements.", "",
        "Add `--check-repeat tools/hell_corpus/baseline.json` to the report command to compare a fresh run "
        "with the published input hashes, render plans, success flags, raster and text digests, and quality "
        "metrics. Timing, RSS and diagnostic strings are excluded from this comparison.", "",
        "<details><summary>Run identity and SHA-256</summary>", "",
        f"UTC {data['start_utc']} to {data['end_utc']}.", "",
        "```text",
        f"Results   {evidence_hash}",
        *([f"Controls  {controls_hash}"] if controls_hash else []),
        f"Outcomes  {outcome_digest(data)}",
        f"Manifest  {run['manifest_sha256']}",
        f"Native    {run['native_sha256']}",
        f"WASM      {run['wasm_sha256']}",
        f"PDF.js    {run['pdfjs_zip_sha256']}",
        *([f"Node      {run['node_sha256']}"] if "node_sha256" in run else []),
        f"Runner    {run['runner_sha256']}",
        "```", "", "</details>", "",
    ])


def render(data, evidence_hash, controls=None):
    validate(data)
    checks = check_controls(data, evidence_hash, json.loads(controls)) if controls is not None else {}
    rows, run = data["documents"], data["run"]
    summaries = {name: summarize(group) for name, group in groups(rows)}
    total = summaries["All"]
    generated = sum(r["source"] == "generated" for r in rows)
    tiles = sum(bool(r["tile"]) for r in rows)
    partial = "Selected cases · " if run["selection"] else ""
    evidence = ("The selection is recorded in the measurements." if run["selection"] else
                "[Category scores](../../tools/hell_corpus/baseline.summary.json) · "
                "[Per-document measurements and failures](../../tools/hell_corpus/baseline.json)")
    lines = [f"# {partial}EXReader vs PDF.js {run['pdfjs']}", "",
             f"**{len(rows)} distinct PDFs · {total['pages']} pages · {tiles} additional "
             f"tile{'s' if tiles != 1 else ''} · `{run['revision'][:9]}`**", "",
             f"{generated} generated documents, {sum('showcase' in r['tags'] for r in rows)} showcase documents "
             f"and {sum('pdf-color' in r['tags'] for r in rows)} repository color fixtures. " + evidence, "",
             "## Five-dimensional scorecard", ""]
    busy = [r["cpu_pct"] for r in rows]
    if median(busy) > 50:
        lines.extend([f"**Shared-host timing.** Median system CPU use was {median(busy):.1f}% during capture. "
                      "Scheduling delays affect the wall times and can change which engine wins. The ratios below "
                      "describe this run only.", ""])
    highlights(lines, rows)
    totals(lines, rows, total)
    diagnostics(lines, rows, checks)
    category_tables(lines, summaries)
    tail_cost(lines, rows)
    memory(lines, rows, summaries)
    showcase(lines, rows)
    failures(lines, rows, checks)
    method(lines, data, evidence_hash, sha256(controls).hexdigest() if controls is not None else None)
    return "\n".join(lines), summaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--summary", type=Path, help="also emit aggregate statistics as JSON")
    parser.add_argument("--check-repeat", type=Path, action="append", default=[],
                        help="require identical inputs and non-performance outcomes in another results file")
    args = parser.parse_args()
    raw = args.results.read_bytes()
    data = json.loads(raw)
    controls = args.results.with_suffix(".controls.json")
    markdown, summary = render(data, sha256(raw).hexdigest(), controls.read_bytes() if controls.is_file() else None)
    for path in args.check_repeat:
        other = json.loads(path.read_bytes())
        validate(other)
        if outcome_digest(data) != outcome_digest(other):
            raise ValueError(f"input or output mismatch with {path}")
        print(f"Identical outcomes for {path}")
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(markdown, encoding="utf-8", newline="\n")
    if args.summary:
        args.summary.parent.mkdir(parents=True, exist_ok=True)
        args.summary.write_text(json.dumps(summary, indent=2, allow_nan=False) + "\n", encoding="utf-8", newline="\n")
    print(f"{summary['All']['documents']} documents, wrote {args.out}")


if __name__ == "__main__":
    main()
