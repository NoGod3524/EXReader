#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Recompute the native bitmap and CJK comparison, with explicit resume boundaries."""
from argparse import ArgumentParser
from hashlib import sha256
import json
from math import isfinite
from pathlib import Path
from statistics import median

from check_pdf_zoom_20261221 import (
    DIRECTORY as ZOOM, FINAL_DLL, FINAL_GIT, PINNED, regression_checks,
    check_pair, numeric_sample, repeat_hotspots, run_pair,
)
from check_whole_2000_20261220 import (
    BASE, BEFORE_GIT, BEFORE_SHA, FILES, GOLDEN_FIELDS, GOLDEN_SHA, MANIFEST_SHA,
    READERS, REG_FILES, VERSIONS, digest, is_hex_digest, is_number,
    load_jsonl, measure, require, series_for, stat, utc_timestamp,
)

EVIDENCE = BASE / "whole-20261221"
AFTER_GIT = "8c34a4c74478e351777a8195ebfa5ff9faea0b85"
AFTER_SHA = "3a265157b77ed7dfc27abe665b6eca0f11b977081f5310a9285f3ccd1da6fcad"
BINARIES = {name: value for name, value in FILES.items() if not name.startswith("final-")}
BINARIES["final-8c34a4c.dll"] = [11486208, AFTER_SHA]
PREVIOUS = BASE / "whole-20261220"
PREVIOUS_REGRESSION = "dd72176b965825149c98b881711803e97823e5723b7ab96877e3acf15fd18a9e"
PREVIOUS_CLOCKS = {
    "default": "846bfdda89fca2116eb2293e25c04e68bf5e908076390a8ee2253312b87c0562",
    "fixed": "94be2c067ce8d85eab3213e133065e213d31d06fa4bf343b85b7975ee44d5ef3",
}
REGRESSIONS = {
    "baseline": (BEFORE_SHA, "cba8508ed2b6b87a4710e5e316b3666d2855036f9a755551037fcd2d5de96283"),
    "native": (AFTER_SHA, "bbbd3af863819b8254541578d4b1707ed6923d8d182e4617ec59239a8cc17864"),
}
# The prefix includes the schedule header, every complete record and their LFs.
# Times are the last flushed record and the next reader process start in UTC.
BREAKS = {
    "default": (1907, "4e2e4ecd0011b9df221a4a25bd9625379822a681dbb32e85a2805396797a8454",
                "2026-12-20T16:49:59+00:00", "2026-12-20T20:52:50+00:00"),
    "fixed": (482, "03367a36fce3553a712ee25b84ca82a4e0739c1ccfd198599bba78d97fe2ed47",
              "2026-12-20T23:10:25+00:00", "2026-12-21T14:29:11+00:00"),
}
UPDATED_GIT = "86785e43c10941150aa59b4ab8226b031f384ecc"
UPDATED_DLL = "783f4f3dc3a70b906fdc32817507a37e3a4f42c9a98d2b7efad03bd93b3b2cb5"
UPDATED_SIZE = 11512832
IMAGE_GIT = "98e9c8e72dae9985ea207335bcd0cc9f6c3c0d66"
IMAGE_DLL = "10e7eb90d9c9b0510eaec7a78606374276349c75f91766e5336edd96243690f0"
IMAGE_SIZE = 11514880
IMAGE_REGRESSION = "85e94cd36f140442b4c0d76496f37c8d19ed1848a4abc2b9123e28e433e0bb4d"
UPDATED_REGRESSION = "505bf582f189c71b9b68519b042a4da4c9a1bcec5bdb45b0343fb3df1e1182cd"
UPDATED_PAIR = "a91c6d342b1610d765b36cb4a476898bab9987c37f70e9a2b17852b592679e48"
UPDATED_RECHECK = "f2857c1c3f9d8b9a8835a936bc61364dff71983008cc840bd99a459bdc3b728d"

TIMINGS = {
    "colors": {
        "default": "212f0e08ba66cdc5e325b794300766e34d25ef89a53fe78b058b9dbc3e7b56fc",
        "fixed": "aeaa49dd92a0072ebaae940b4d5421981e6ea99f3440aa9ce1729d34122c3446",
        "progress.txt": "0ecd9eff34ece4448b27c927bc9c05b9b0354fdde71c7742c24f76db9ee00527",
        "execution.json": "e03179c21037081ce098f1c02f3cd28f814805f2f2617344cad14950f4adbea1",
    },
    "repeat": {
        "default": "1749ef0c4b79c085c33b1b6d4d3409cefb1644eaba2bc5a76b7b980dab2bdf76",
        "fixed": "e86c3e3226b7ccc3851522934fd326354dd627c2d74ec19f3cdbd9a873df6394",
        "progress.txt": "13e0caa9d9c6ffb6fee85ea88fe64ce6e2e02e838b3ccbd5f76b9c7738afe4b5",
        "execution.json": "1444843b6c2ed3a6d98ce95b56a2a5170d3d9e2082563729e435e5fff4eb01dd",
    },
    "final": {
        "default": "2a99981a84a51811b4c5b1b989f0cf5b3a4e248fc59915f50f29e9c05937ca80",
        "fixed": "eed4c8ef31d37a43dc839657cf988f114722de1dd334e7fad975b5ebf8691393",
        "progress.txt": "9f3cc67bd3706498bf8821e303cf03d5fe3eb06f8331200abda0cc9f3081f98d",
        "execution.json": "77b4e8e7bcd52dd708272e694f5ffeb7365a0934d7d155985cb20d4e0ec73d92",
    },
    "resumed": {
        "default": "748cf882effcfdf0a1b7bb03cb29823164b18547d6272d717d6a5979594a171e",
        "fixed": "30903aae7ec920121ffa22d1dd77dd2d34255a327e78d27fa5673c13fdc89672",
    },
}
FOCUS = {
    "office_bitmap": ("office", "bitmap"),
    "office_first": ("office", "first"),
    "cjk_first": ("cjk", "first"),
    "cjk_bitmap": ("cjk", "bitmap"),
    "large_bitmap": ("large", "bitmap"),
    "large_first": ("large", "first"),
    "science_bitmap": ("science", "bitmap"),
    "science_first": ("science", "first"),
}


def index_rows(path, expected_sha, docs):
    require(digest(path) == expected_sha, f"{path}: unexpected file digest")
    header, rows, footer, _ = load_jsonl(path)
    by_id = {r["id"]: r for r in rows}
    require(len(rows) == len(by_id) == len(docs) and set(by_id) == {d["id"] for d in docs},
            f"{path}: missing or duplicate document")
    return header, by_id, footer


def check_regressions(folder, docs):
    _, before, _ = index_rows(BASE / "regression-widefill.jsonl", GOLDEN_SHA, docs)
    _, after, _ = index_rows(PREVIOUS / "regression-final.jsonl", PREVIOUS_REGRESSION, docs)
    changed = {key: [a["text"], after[key]["text"]]
               for key, a in before.items() if a["text"] != after[key]["text"]}
    require(set(changed) == {"rieti-0020", "acl24-0223"}, "unexpected text corrections")
    for reader, (dll, pin) in REGRESSIONS.items():
        header, by_id, footer = index_rows(folder / f"regression-{reader}.jsonl", pin, docs)
        # git is the harness checkout. engine_source identifies the loaded DLL.
        require(header["git"] == AFTER_GIT and header["engine_source"] == dll and
                header["files"] == dict(REG_FILES, **{"libexreader.dll": dll}), "regression build")
        require(header["all_pages"] is True and header["independent"] is False and
                header["width"] == 640 and header["lanes"] == 3 and header["timeout_s"] == 30,
                "regression protocol")
        require(utc_timestamp(header["start"], reader) < utc_timestamp(footer["end"], reader),
                "regression timestamps")
        for doc in docs:
            key = doc["id"]
            row = by_id[key]
            reference = (before if reader == "baseline" else after)[key]
            require(row["split"] == doc["split"] and row["pages"] == doc["pages"] and
                    row["draws"] == row["texts"] == doc["pages"] and not row["failed"],
                    f"{reader}/{key}: incomplete pages")
            for field in GOLDEN_FIELDS:
                require(row[field] == reference[field], f"{reader}/{key}: changed {field}")
                if field != "text":
                    require(row[field] == before[key][field], f"{reader}/{key}: {field} vs baseline")
    return {k: v["rgba"] for k, v in before.items()}, changed


def check_record(row, index, doc, rgba):
    key = doc["id"]
    require(set(row) == {"id", "pages", "hashes", "runs", "details", "regression_rgba"} and
            row["id"] == key and row["pages"] == doc["pages"], f"manifest row {index + 1}")
    hashes = row["hashes"]
    require(set(hashes) == set(READERS) and all(is_hex_digest(v) for v in hashes.values())
            and hashes["baseline"] == hashes["native"] and row["regression_rgba"] == rgba,
            f"{key}: pixel mismatch")
    require(len(row["runs"]) == len(row["details"]) == 8, f"{key}: rounds")
    for i, (run, details) in enumerate(zip(row["runs"], row["details"])):
        offset = (index + i) % len(READERS)
        order = READERS[offset:] + READERS[:offset]
        if i >= 4:
            order = order[::-1]
        require(tuple(run) == tuple(details) == order, f"{key} round {i}: reader rotation")
        for name in READERS:
            detail = details[name]
            require(set(detail) == {"first", "bitmap"}, f"{key}: timing fields")
            times = (run[name], detail["first"], detail["bitmap"])
            require(all(is_number(t) and isfinite(t) and 0 < t <= times[0] for t in times),
                    f"{key} round {i}: inconsistent {name} timings")


def verify_schedule(folder, run, schedule, docs, rgba):
    path = folder / run / (schedule + ".jsonl")
    header, rows, footer, raw = load_jsonl(path)
    git, sha, files = AFTER_GIT, AFTER_SHA, BINARIES
    before, before_sha = BEFORE_GIT, BEFORE_SHA
    if run == "final":
        git, sha = FINAL_GIT, FINAL_DLL
        files = {name: spec for name, spec in BINARIES.items() if not name.startswith("final-")}
        files[f"final-{git[:7]}.dll"] = [11500544, sha]
    elif run == "repeat":
        before, before_sha = AFTER_GIT, AFTER_SHA
        git, sha = UPDATED_GIT, UPDATED_DLL
        files = {name: spec for name, spec in BINARIES.items() if not name.startswith("base-")}
        files[f"final-{git[:7]}.dll"] = [UPDATED_SIZE, sha]
    elif run == "colors":
        before, before_sha = UPDATED_GIT, UPDATED_DLL
        git, sha = IMAGE_GIT, IMAGE_DLL
        files = {name: spec for name, spec in BINARIES.items() if not name.startswith(("base-", "final-"))}
        files[f"final-{before[:7]}.dll"] = [UPDATED_SIZE, before_sha]
        files[f"final-{git[:7]}.dll"] = [IMAGE_SIZE, sha]
    expected = dict(schema="whole-2000-v1", start=header["start"], schedule=schedule,
                    git=git, after_git=git, before_git=before,
                    manifest=MANIFEST_SHA, documents=2000, pages=40280, rounds=8,
                    width=640, breakdown=True, versions=VERSIONS, files=files,
                    baseline_sha256=before_sha, native_sha256=sha)
    if schedule == "fixed":
        expected["cpu"] = 6
    require(header == expected, f"{path}: unexpected protocol or runtime")
    start = utc_timestamp(header["start"], schedule)
    end = utc_timestamp(footer["end"], schedule)
    require(start < end and len(rows) == len(docs), f"{path}: incomplete schedule")
    for index, (row, doc) in enumerate(zip(rows, docs)):
        check_record(row, index, doc, rgba[doc["id"]])
    info = dict(start=header["start"], end=footer["end"], wall_seconds=int((end-start).total_seconds()),
                sha256=sha256(raw).hexdigest())
    if run == "resumed":
        boundary, pin, last, restart = BREAKS[schedule]
        prefix = b"".join(raw.splitlines(keepends=True)[:boundary+1])
        require(sha256(prefix).hexdigest() == pin, f"{path}: changed checkpoint prefix")
        stop = utc_timestamp(last, schedule)
        resumed = utc_timestamp(restart, schedule)
        require(start < stop < resumed < end, "resume timeline")
        info["pause_seconds"] = int((resumed-stop).total_seconds())
        info["checkpoint"] = dict(completed=boundary, prefix_sha256=pin,
                                  last_flush=last, next_start=restart)
    require(info["sha256"] == TIMINGS[run][schedule], f"{path}: unrecognized timing bytes")
    return rows, info


def focus(rows, docs, metric):
    med = {k: series_for(rows, metric, k) for k in READERS}
    data = {k: stat(v) for k, v in med.items()}
    data["documents"] = len(rows)
    data["pages"] = sum(doc["pages"] for doc in docs)
    ours = med["native"]
    best = [min(p, m) for p, m in zip(med["pdfium"], med["mupdf"])]
    data["slower_than_both"] = [d["id"] for d, n, p, m in
                               zip(docs, ours, med["pdfium"], med["mupdf"]) if n > max(p, m)]
    comparisons = {}
    for name, values in (("baseline", med["baseline"]), ("pdfium", med["pdfium"]),
                         ("mupdf", med["mupdf"]), ("faster_reference", best)):
        comparisons[name] = {
            "wins": sum(a < b for a, b in zip(ours, values)),
            "ties": sum(a == b for a, b in zip(ours, values)),
            "losses": [d["id"] for d, a, b in zip(docs, ours, values) if a > b],
            "median_paired_ratio": median(a / b for a, b in zip(ours, values)),
        }
    data["paired"] = comparisons
    return data


def focus_groups(rows, docs):
    out = {}
    for label, (category, metric) in FOCUS.items():
        indices = [i for i, d in enumerate(docs) if d["category"] == category]
        out[label] = focus([rows[i] for i in indices], [docs[i] for i in indices], metric)
        if category == "cjk":
            for lang, source, n in (("zh", "ssaZh", 6), ("ja", "rieti", 186), ("ko", "ssaKo", 8)):
                ids = [i for i in indices if docs[i]["source"] == source]
                require(len(ids) == n, "CJK language split")
                out[lang+"_"+metric] = focus([rows[i] for i in ids], [docs[i] for i in ids], metric)
    return out


def speed_check(rows, schedule, baseline_unchanged):
    """Use only unchanged readers for a same-document host speed diagnostic."""
    ref_path = PREVIOUS / (schedule + ".jsonl")
    require(digest(ref_path) == PREVIOUS_CLOCKS[schedule], "previous timing identity")
    _, old, _, _ = load_jsonl(ref_path)
    require([r["id"] for r in old] == [r["id"] for r in rows], "different timing order")
    split = BREAKS[schedule][0]
    result = []
    for start, stop in ((0, split), (split, len(rows))):
        ratios = {}
        controls = ("baseline", "pdfium", "mupdf") if baseline_unchanged else ("pdfium", "mupdf")
        for name in controls:
            here = series_for(rows[start:stop], "bitmap", name)
            there = series_for(old[start:stop], "bitmap", name)
            ratios[name] = median(x/y for x, y in zip(here, there))
        result.append({"start_rank": start + 1, "end_rank": stop, "ratio_to_previous": ratios})
    return result


# The runner prints a progress record after the nine passes on each PDF.
# Preserve the intervening diagnostics verbatim in the LF-normalised log.
ICC_ERROR = "MuPDF error: format error: cmsOpenProfileFromMem failed"
GS_ERROR = "MuPDF error: syntax error: cannot find ExtGState resource 'gs0'"
DIAGNOSTICS = {
    "indot-0100": (ICC_ERROR, 9),
    "acl24-0111": (GS_ERROR, 486),
    "indot-0086": (ICC_ERROR, 9),
}


def progress_lines(content, docs, schedules=("default", "fixed")):
    lines = iter(content.splitlines())
    records = []
    affected = {s: {} for s in schedules}
    for schedule in schedules:
        for doc in docs:
            line = next(lines, None)
            message, count = DIAGNOSTICS.get(doc["id"], (None, 0))
            for _ in range(count):
                require(line == message and next(lines, None) == "",
                        f"{doc['id']}: missing or unexpected MuPDF diagnostic")
                line = next(lines, None)
            if count:
                affected[schedule][doc["id"]] = {"message": message, "count": count}
            require(line and line.startswith(schedule + " "), f"{doc['id']}: missing progress")
            records.append(line)
    require(next(lines, None) is None, "unexpected trailing output")
    return records, affected


def without_diagnostics(rows, docs):
    """Sensitivity check only. The main comparison uses every document."""
    keep = [i for i, d in enumerate(docs) if d["id"] not in DIAGNOSTICS]
    require(len(keep) == 1997, "diagnostic subset")
    subset = [rows[i] for i in keep]
    return dict(documents=len(keep), pages=sum(docs[i]["pages"] for i in keep),
                excluded=sorted(DIAGNOSTICS),
                timings={metric: {k: stat(series_for(subset, metric, k)) for k in READERS}
                         for metric in ("bitmap", "first", "rgba")})


def check_execution(folder, run, docs, report):
    """Verify the process times and all 4,000 flushed progress records."""
    events = {}
    for name in ("progress.txt", "execution.json"):
        path = folder / run / name
        require(digest(path) == TIMINGS[run][name], f"{path}: execution record identity")
        events[name] = path.read_text(encoding="ascii")
    meta = json.loads(events["execution.json"])
    require(set(meta) == {"id", "began", "end", "exit_code"} and type(meta["id"]) is int and meta["id"] > 0
            and meta["exit_code"] == 0, f"{run}: process did not exit successfully")
    start, stop = (utc_timestamp(meta[k], k) for k in ("began", "end"))
    records, meta["diagnostics"] = progress_lines(events["progress.txt"], docs)
    require(len(records) == 2 * len(docs), f"{run}: incomplete progress log")
    for index, schedule in enumerate(("default", "fixed")):
        record = report[schedule]["record"]
        # Schedule timestamps discard fractional seconds.
        require(start.replace(microsecond=0) <= utc_timestamp(record["start"], schedule)
                < utc_timestamp(record["end"], schedule) <= stop, f"{run}: process bounds")
        elapsed = 0
        for i, doc in enumerate(docs):
            line = records[index * len(docs) + i]
            prefix = f"{schedule} {i+1:4d}/2000 {doc['id']} pages={doc['pages']} elapsed="
            require(line.startswith(prefix), f"{run}: unexpected progress at {schedule} {i+1}")
            fields = line[len(prefix):].split(":")
            require(len(fields) == 3 and all(len(n) == 2 and n.isdigit() for n in fields),
                    f"{run}: invalid elapsed time")
            h, m, s = map(int, fields)
            now = h*3600 + m*60 + s
            require(m < 60 and s < 60 and now >= elapsed, f"{run}: elapsed time reset")
            elapsed = now
        record["progress_seconds"] = elapsed
        require(abs(elapsed - record["wall_seconds"]) <= 5, f"{run}/{schedule}: clock mismatch")
    return meta


def verify(folder):
    path = BASE / "manifest.json"
    require(digest(path) == MANIFEST_SHA, "wrong manifest")
    docs = json.loads(path.read_bytes())["documents"]
    require(len(docs) == len({d["id"] for d in docs}) == 2000 and
            sum(d["pages"] for d in docs) == 40280, "manifest shape")
    rgba, changes = check_regressions(folder, docs)
    final_path = ZOOM / "regression.jsonl"
    require(digest(final_path) == PINNED["regression.jsonl"], "wrong final regression")
    updated_path = folder / "repeat" / "regression.jsonl"
    require(digest(updated_path) == UPDATED_REGRESSION, "wrong updated regression")
    image_path = folder / "colors" / "regression.jsonl"
    require(digest(image_path) == IMAGE_REGRESSION, "wrong image regression")
    summary = dict(manifest=MANIFEST_SHA,
                   image_regression=regression_checks(image_path, docs, commit=IMAGE_GIT, binary=IMAGE_DLL),
                   updated_regression=regression_checks(updated_path, docs, commit=UPDATED_GIT, binary=UPDATED_DLL),
                   final_regression=regression_checks(final_path, docs),
                   text_changes=changes, runs={})
    pair = folder / "repeat" / "native-pair.jsonl"
    require(digest(pair) == UPDATED_PAIR, "wrong updated pair")
    require(digest(folder / "repeat" / "native-recheck.jsonl") == UPDATED_RECHECK, "wrong native recheck")
    bins = (FINAL_DLL, UPDATED_DLL)
    panel = numeric_sample(docs)
    summary["updated_pair"] = check_pair(pair, panel, binaries=bins)
    summary["updated_recheck"] = repeat_hotspots(pair, panel, folder / "repeat" / "native-recheck.jsonl", bins)
    canonical = None
    for name in TIMINGS:
        prior = {"repeat": AFTER_GIT, "colors": UPDATED_GIT}.get(name, BEFORE_GIT)
        report = {"baseline": prior, "candidate": {
            "final": FINAL_GIT, "repeat": UPDATED_GIT, "resumed": AFTER_GIT, "colors": IMAGE_GIT
        }[name]}
        for sched in ("default", "fixed"):
            rows, info = verify_schedule(folder, name, sched, docs, rgba)
            hashes = [r["hashes"] for r in rows]
            if canonical is None:
                canonical = hashes
            require(hashes == canonical, f"{name}/{sched}: cross-run pixel mismatch")
            report[sched] = dict(record=info, measurements=measure(rows, docs),
                                 focus=focus_groups(rows, docs),
                                 controls=speed_check(rows, sched, prior == BEFORE_GIT))
            if name != "resumed":
                report[sched]["without_mupdf_diagnostics"] = without_diagnostics(rows, docs)
        require(utc_timestamp(report["default"]["record"]["end"], name) <=
                utc_timestamp(report["fixed"]["record"]["start"], name), "overlapping schedules")
        if name != "resumed":
            report["execution"] = check_execution(folder, name, docs, report)
        report["persistent_losses"] = {}
        for key in FOCUS:
            first = report["default"]["focus"][key]["paired"]
            second = report["fixed"]["focus"][key]["paired"]
            report["persistent_losses"][key] = {
                k: sorted(set(v["losses"]).intersection(second[k]["losses"]))
                for k, v in first.items()
            }
        summary["runs"][name] = report
    return summary


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, nargs="?", default=EVIDENCE)
    parser.add_argument("--write", action="store_true", help="regenerate summary and SHA256SUMS")
    parser.add_argument("--native-pair", type=Path, nargs=4, metavar=("WORK", "PRIOR", "UPDATED", "OUT"))
    parser.add_argument("--repeat-hotspots", type=Path, nargs=4, metavar=("WORK", "PRIOR", "UPDATED", "OUT"))
    args = parser.parse_args()
    if args.native_pair or args.repeat_hotspots:
        manifest = BASE / "manifest.json"
        require(digest(manifest) == MANIFEST_SHA, "wrong manifest")
        entries = json.loads(manifest.read_bytes())["documents"]
        panel = numeric_sample(entries)
        bins = (FINAL_DLL, UPDATED_DLL)
        if args.native_pair:
            run_pair(panel, *args.native_pair, binaries=bins)
        if args.repeat_hotspots:
            pair = EVIDENCE / "repeat" / "native-pair.jsonl"
            require(digest(pair) == UPDATED_PAIR, "wrong selection panel")
            *inputs, target = args.repeat_hotspots
            repeat_hotspots(pair, panel, target, bins, repeat=inputs)
        return
    folder = args.folder
    result = verify(folder)
    summary = (json.dumps(result, indent=2) + "\n").encode("utf-8")
    files = [f"{run}/{s}.jsonl" for run in TIMINGS for s in ("default", "fixed")]
    files.append("repeat/regression.jsonl")
    files.append("colors/regression.jsonl")
    files.append("repeat/native-pair.jsonl")
    files.append("repeat/native-recheck.jsonl")
    files.extend(f"{run}/{s}" for run in TIMINGS if run != "resumed" for s in ("execution.json", "progress.txt"))
    files.extend(f"regression-{k}.jsonl" for k in REGRESSIONS)
    checks = "".join(f"{digest(folder / file)}  {file}\n" for file in files)
    checks += f"{sha256(summary).hexdigest()}  summary.json\n"
    for file, data in (("summary.json", summary), ("SHA256SUMS", checks.encode("ascii"))):
        if args.write:
            (folder / file).write_bytes(data)
        else:
            require((folder / file).read_bytes() == data, f"{file}: stale output")
    print("Verified 2,000 PDFs / 40,280 pages per schedule and all five full-page text regressions.")
    for name, report in result["runs"].items():
        for sched in ("default", "fixed"):
            print(f"{name}/{sched}: 192,000 valid timings, reader order and hashes verified")
            for key in FOCUS:
                f = report[sched]["focus"][key]
                wins = f["paired"]["faster_reference"]["wins"]
                print(f"  {key}: {wins}/{f['documents']} faster than both (P50/P95/P99 in ms)")
                for reader in READERS:
                    s = f[reader]
                    print(f"    {reader:8} {s['p50']:.3f} / {s['p95']:.3f} / {s['p99']:.3f}")


if __name__ == "__main__":
    main()
