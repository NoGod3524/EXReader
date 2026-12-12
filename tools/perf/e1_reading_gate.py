#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Measure the installed reading SDK. Register an original Actions freeze ZIP, then check."""
import argparse
from collections import defaultdict
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from measure_reading_real import (CONTRACT, EPUB_MEMORY, MANIFEST, SIGNATURE_FIELDS,
                                  execute, percentile, require, sha256)
from perf_policy import environment as host_environment

SDK = "3.42.0"
REGISTRY = ROOT / "tests/reading_real_e1/environments.json"
EXPORTER = "tools/perf/e1_reading_gate.py"
REPO = "NoGod3524/EXReader"
MATCH = ("runner_os", "runner_arch", "runner_image", "cpu_model", "compiler")
FORMULA = dict(latency_multiplier=1.25, byte_multiplier=1.05, memory_slack_bytes=1048576,
               human_review_multiplier=1.50)
LATENCY_HARD_FLOOR_MS = 1.0
TURNS = ("layout_ms", "render_ms", "total_ms")
ERRORS = (OSError, ValueError, KeyError, TypeError, IndexError, OverflowError,
          subprocess.SubprocessError, zipfile.BadZipFile)


def parse(data):
    def pairs(items):
        result = dict(items)
        require(len(result) == len(items), "Duplicate JSON key")
        return result

    def finite(token):
        value = float(token)
        require(math.isfinite(value), "Non-finite JSON number: " + token)
        return value

    return json.loads(data, object_pairs_hook=pairs, parse_float=finite, parse_constant=finite)


def encoded(value):
    return (json.dumps(value, sort_keys=True, indent=2, allow_nan=False) + "\n").encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def observe(build, binary, font):
    env = host_environment(build)
    env["cpu_model"] = env.pop("cpu")
    if sys.platform.startswith("linux"):
        # platform.processor() can return an ISA name when /proc has no model name.
        cpuinfo = Path("/proc/cpuinfo")
        model = re.search(r"^model name\s*:\s*(.+)$", cpuinfo.read_text() if cpuinfo.is_file() else "", re.M)
        env["cpu_model"] = model[1].strip() if model else "unknown"
        try:
            env["os_version"] = platform.freedesktop_os_release().get("VERSION_ID", "unknown")
        except OSError:
            env["os_version"] = "unknown"
    for key in ("os", "os_version", "kernel", "runner_label"):
        env[key] = env[key] or "unknown"
    for key in ("cores", "memory_bytes"):
        if type(env[key]) is not int or env[key] <= 0:
            env[key] = None
    flags = env.pop("flags")
    env["compiler_flags"] = {k: v for k, v in flags.items() if not k.endswith("-ADVANCED")} or "unknown"
    for field, var in (("runner_os", "RUNNER_OS"), ("runner_arch", "RUNNER_ARCH"),
                       ("runner_image", "ImageOS"), ("runner_image_version", "ImageVersion"),
                       ("source_sha", "GITHUB_SHA"), ("run_id", "GITHUB_RUN_ID"),
                       ("run_attempt", "GITHUB_RUN_ATTEMPT")):
        env[field] = os.environ.get(var) or "unknown"
    if env["source_sha"] == "unknown":
        try:
            env["source_sha"] = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        except (OSError, subprocess.SubprocessError):
            pass
    env.update(binary_sha256=sha256(binary), font_sha256=sha256(font),
               corpus_manifest_sha256=sha256(MANIFEST), exporter_sha256=sha256(ROOT / EXPORTER),
               raw_samples_sha256="unknown")
    if hasattr(os, "sched_getaffinity"):
        env["pinned_cpu"] = min(os.sched_getaffinity(0))
    return env


def plan():
    return [(book, i) for book in parse(MANIFEST.read_bytes())["files"] for i in range(1, 6)]


def raw_names(case, process):
    return (f"{case}-{process}.json", f"{case}-{process}.stderr.log")


def collect(args, attempts, contract):
    raw = args.output / "raw"
    raw.mkdir()
    require(hasattr(os, "sched_setaffinity") and os.sched_getaffinity(0),
            "Linux CPU affinity is required for measurements")
    with tempfile.TemporaryDirectory() as temporary:
        for book, i in plan():
            source = args.corpus / book["path"]
            # Both streaming hashes prime the OS file cache before every fresh child.
            require(source.stat().st_size == book["size"] and sha256(source) == book["sha256"],
                    "Corpus identity changed: " + book["id"])
            require(sha256(args.font) == contract["font_sha256"], "Pinned font digest mismatch")
            mode = book["format"].lower()
            pages = ",".join(map(str, book["selected_pages"])) if mode == "pdf" else "-"
            out, err = raw_names(book["id"], i)
            item = execute([args.binary.resolve(), mode, source, args.font, temporary, pages],
                           raw / out, raw / err, contract["process_timeout_seconds"], affinity=True)
            item.update(case=book["id"], process=i)
            attempts.append(item)
            print(f"{book['id']} {i}/5: exit={item['exit_code']}", flush=True)


def uint(value):
    return type(value) is int and value >= 0


def timing(value):
    return type(value) in (int, float) and 0 <= value and math.isfinite(value)


def process_metrics(raw, book, contract):
    """Validate the native operation plan before any sample can contribute to a percentile."""
    mode = book["format"].lower()
    require(raw["success"] is True and raw["stage"] == "complete" and type(raw["status"]) is int
            and raw["status"] == 0 and type(raw["schema"]) is int and raw["schema"] == 1 and raw["mode"] == mode
            and raw["engine_version"] == SDK and type(raw["engine_abi"]) is int and raw["engine_abi"] == 1,
            "Incomplete process or wrong SDK/ABI")
    samples = raw["samples"]
    references = book["selected_pages"] if mode == "pdf" else []
    phases = (["first"] + ["sequential"] * contract["sequential_turns"] +
              ["random"] * contract["random_turns"] + ["reference"] * len(references))
    require([s["phase"] for s in samples] == phases, "Incomplete or reordered operation plan")
    metrics = {k: [raw[k]] for k in ("open_ms", "font_open_ms", "first_visible_ms", "peak_rss_bytes")}
    require(all(timing(raw[k]) for k in ("open_ms", "font_open_ms", "first_visible_ms"))
            and uint(raw["baseline_peak_rss_bytes"]) and uint(raw["peak_rss_bytes"])
            and raw["peak_rss_bytes"] >= raw["baseline_peak_rss_bytes"] and raw["peak_rss_bytes"] > 0,
            "Invalid startup timing/RSS")
    require(abs(raw["first_visible_ms"] - raw["open_ms"] - raw["font_open_ms"] -
                samples[0]["total_ms"]) <= 0.000003, "Incorrect first-visible timing")
    memory = ("bitmap_bytes",)
    if mode == "pdf":
        require(raw["page_count"] == book["source_structure"]["pages"] and uint(raw["fixed_directory_bytes"]),
                "Invalid PDF page count or directory bytes")
        metrics["fixed_directory_bytes"] = [raw["fixed_directory_bytes"]]
        memory += ("directory_metadata_bytes",)
    else:
        memory += EPUB_MEMORY + ("layout_bytes",)
    signatures, routes = {}, []
    random = contract["seed"]
    fallbacks = 0
    for index, s in enumerate(samples):
        phase, part, page = s["phase"], s["part"], s["page"]
        require(uint(part) and uint(page), "Invalid page route")
        if phase in ("first", "sequential"):
            if mode == "pdf":
                require((part, page) == (0, index % raw["page_count"]), "Wrong sequential PDF route")
            elif routes:
                prev_part, prev_page = routes[-1]
                require((part, page) == (prev_part, prev_page + 1) or (part > prev_part and page == 0),
                        "Wrong sequential EPUB route")
            else:
                require(page == 0, "Wrong first page")
            routes.append((part, page))
        elif phase == "random":
            random = (random * 1664525 + 1013904223) & 0xffffffff
            target = (0, random % raw["page_count"]) if mode == "pdf" else routes[random % len(routes)]
            require((part, page) == target, "Wrong random route")
        else:
            ref_index = index - (len(samples) - len(references))
            require((part, page) == (0, references[ref_index]), "Wrong reference page")
        require(all(timing(s[k]) for k in TURNS) and
                abs(s["total_ms"] - s["layout_ms"] - s["render_ms"]) <= 0.000003, "Invalid turn timing")
        require(all(uint(s[k]) for k in memory) and uint(s["explicit_snapshot_bytes"])
                and s["explicit_snapshot_bytes"] == 0, "Invalid memory or explicit snapshot")
        require(all(uint(s[k]) and 0 < s[k] <= 4096 for k in ("width", "height"))
                and s["bitmap_bytes"] >= 4 * s["width"] * s["height"], "Invalid RGBA dimensions")
        require(all(re.fullmatch("[0-9a-f]{16}", s[k]) for k in ("pixel_hash", "text_hash", "position_hash"))
                and all(uint(s[k]) for k in ("text_start", "text_end", "text_bytes", "position_items"))
                and s["text_bytes"] == s["text_end"] - s["text_start"], "Invalid page signature")
        route = f"{part}/{page}"
        signature = {k: s[k] for k in SIGNATURE_FIELDS}
        require(signatures.setdefault(route, signature) == signature, "Repeated page signature changed: " + route)
        epub = contract["epub"]
        if mode == "epub":
            require(s["peak_workspace_bytes"] <= epub["workspace_budget"] and s["layout_bytes"] > 0 and
                    s["cache_bytes"] <= epub["page_cache_budget"] and s["checkpoint_bytes"] <= epub["checkpoint_budget"],
                    "EPUB memory bound exceeded")
        fallback = s["oversize_fallback"]
        require(uint(fallback) and fallback <= 1, "Invalid fallback flag")
        if fallback:
            require(mode == "epub" and phase == "random" and s["cache_rejection_status"] == 6
                    and s["layout_bytes"] > epub["page_cache_budget"] and 0 < s["failed_cache_ms"] <= s["layout_ms"],
                    "Unproven oversize fallback")
            fallbacks += 1
        else:
            require(s["cache_rejection_status"] == 0 and s["failed_cache_ms"] == 0, "Hidden cache rejection")
        if phase in ("sequential", "random"):
            for field in TURNS:
                metrics.setdefault(f"{phase}_{field}", []).append(s[field])
    require(uint(raw["oversize_fallbacks"]) and raw["oversize_fallbacks"] == fallbacks,
            "Fallback count differs from measured routes")
    metrics["oversize_fallbacks"] = [fallbacks]
    for field in memory:
        metrics[field] = [max(s[field] for s in samples)]
    return metrics, signatures


def replay(attempts, read_raw):
    expected = plan()
    require(len(expected) == len(attempts) == 40, "Expected 40 fresh processes")
    contract = parse(CONTRACT.read_bytes())
    pooled, signatures = {}, {}
    for (book, i), attempt in zip(expected, attempts):
        case = book["id"]
        require((case, i) == (attempt["case"], attempt["process"]) and type(attempt["exit_code"]) is int
                and attempt["exit_code"] == 0 and "failure" not in attempt, f"Failed or missing process: {case}/{i}")
        out, err = raw_names(case, i)
        data = read_raw("raw/" + out)
        require(attempt["stdout"] == out and attempt["stderr"] == err and digest(data) == attempt["stdout_sha256"]
                and digest(read_raw("raw/" + err)) == attempt["stderr_sha256"], f"Raw digest mismatch: {case}/{i}")
        values, pages = process_metrics(parse(data), book, contract)
        require(signatures.setdefault(case, pages) == pages, f"Page signatures changed between processes: {case}/{i}")
        pool = pooled.setdefault(case, defaultdict(list))
        for field, samples in values.items():
            pool[field].extend(samples)
    return dict(p95={case: {k: percentile(v, .95) for k, v in fields.items()}
                     for case, fields in pooled.items()}, canonical_signatures=signatures)


def limit(field, p95):
    if field.endswith("_ms"):
        return p95 * FORMULA["latency_multiplier"]
    if field in ("oversize_fallbacks", "explicit_snapshot_bytes"):
        return p95
    # Integer arithmetic implements floor(p95 * 1.05) exactly, including at byte boundaries.
    return p95 * 105 // 100 + FORMULA["memory_slack_bytes"]


def budget_for(summary):
    env = summary["environment"]
    require(summary["mode"] == "freeze" and summary["problems"] == [] and
            env["raw_samples_sha256"] == digest(encoded(summary["attempts"])), "Incomplete freeze evidence")
    for key in MATCH:
        require(isinstance(env[key], str) and env[key].strip() and env[key] != "unknown",
                "Unidentified freeze environment: " + key)
    for key in ("runner_label", "runner_image_version", "os", "os_version", "kernel"):
        require(isinstance(env[key], str) and env[key].strip(), "Missing environment field: " + key)
    for key in ("cores", "memory_bytes"):
        require(env[key] is None or (uint(env[key]) and env[key] > 0), "Invalid " + key)
    require(env["compiler_flags"] == "unknown" or isinstance(env["compiler_flags"], dict)
            and env["compiler_flags"] and all(isinstance(v, str) for v in env["compiler_flags"].values()),
            "Missing compiler flags")
    for key in ("binary_sha256", "exporter_sha256", "raw_samples_sha256"):
        require(re.fullmatch("[0-9a-f]{64}", env[key]), "Missing digest: " + key)
    require(env["font_sha256"] == parse(CONTRACT.read_bytes())["font_sha256"]
            and env["corpus_manifest_sha256"] == sha256(MANIFEST), "Wrong font or corpus")
    require(re.fullmatch("[0-9a-f]{40}", env["source_sha"]) and
            all(re.fullmatch("[1-9][0-9]*", env[k]) for k in ("run_id", "run_attempt")), "Missing CI identity")
    command = summary["command"]
    require(isinstance(command, list) and command[:3] == ["python3", EXPORTER, "freeze"]
            and len(command) == 13 and set(command[3::2]) == {"--binary", "--build", "--corpus", "--font", "--output"}
            and all(isinstance(v, str) and v for v in command), "Missing freeze command")
    provenance = {k: env[k] for k in ("source_sha", "run_id", "run_attempt", "raw_samples_sha256", "exporter_sha256")}
    provenance.update(command=command, statistical_method="nearest-rank", environment=env)
    observed = summary["results"]
    return dict(schema=1, sdk_version=SDK, provenance=provenance, formula=FORMULA,
                baseline_p95=observed["p95"], canonical_signatures=observed["canonical_signatures"],
                limits={case: {k: limit(k, v) for k, v in metrics.items()}
                        for case, metrics in observed["p95"].items()})


def entry_for(budget):
    identity = {k: budget["provenance"]["environment"][k] for k in MATCH}
    env_id = digest(encoded(identity))
    return dict(id=env_id, **identity, budget_path=f"environments/{env_id}/budgets.json",
                budget_sha256=digest(encoded(budget)))


def exporter_at(source):
    return digest(subprocess.check_output(["git", "show", f"{source}:{EXPORTER}"], cwd=ROOT))


def verify_zip(path):
    # Read only the exact expected members. Never extract paths from an uploaded ZIP.
    members = {"summary.json", "derived/budgets.json", "environment_entry.json", "reading-real-benchmark"}
    for book, process in plan():
        members.update("raw/" + name for name in raw_names(book["id"], process))
    with zipfile.ZipFile(path) as archive:
        files = [info for info in archive.infolist() if not info.is_dir()]
        require(len(files) == len(members) and {f.filename for f in files} == members and
                all(f.file_size <= (128 if f.filename == "reading-real-benchmark" else 8) * 1024 * 1024
                    for f in files), "Unexpected freeze archive inventory")
        summary = parse(archive.read("summary.json"))
        require(summary["schema"] == 1 and summary["passed"] is True and summary["accepted"] is False,
                "Expected a successful baseline-only freeze")
        require(digest(archive.read("reading-real-benchmark")) == summary["environment"]["binary_sha256"],
                "Freeze binary digest mismatch")
        results = replay(summary["attempts"], archive.read)
        require(encoded(results) == encoded(summary["results"]), "Freeze summary differs from raw samples")
        budget = budget_for(summary)
        require(archive.read("derived/budgets.json") == encoded(budget), "Budget differs from raw-derived formula")
        entry = entry_for(budget)
        require(archive.read("environment_entry.json") == encoded(entry), "Freeze entry or budget digest changed")
    source = budget["provenance"]["source_sha"]
    require(exporter_at(source) == budget["provenance"]["exporter_sha256"], "Exporter differs from freeze source")
    return entry, budget


def github(path):
    if os.environ.get("GITHUB_ACTIONS") == "true":
        # Public Actions metadata is readable without adding actions:read to the job.
        with urllib.request.urlopen(f"https://api.github.com/repos/{REPO}/actions/{path}", timeout=30) as response:
            return parse(response.read())
    return parse(subprocess.check_output(["gh", "api", f"repos/{REPO}/actions/{path}"]))


def verify_origin(budget, zip_hash):
    """Use Actions' independent ZIP digest; consistent but locally invented evidence is insufficient."""
    env = budget["provenance"]
    run_id, attempt, source = env["run_id"], env["run_attempt"], env["source_sha"]
    resource = f"runs/{run_id}/attempts/{attempt}"
    run = github(resource)
    require(str(run["id"]) == run_id and str(run["run_attempt"]) == attempt and run["head_sha"] == source
            and run["path"] == ".github/workflows/reading-perf-e1.yml" and run["event"] == "workflow_dispatch"
            and run["status"] == "completed" and run["conclusion"] == "success", "Wrong freeze run identity/status")
    jobs = github(resource + "/jobs")["jobs"]
    require(len(jobs) == 1 and jobs[0]["name"] == "reading-perf-e1-freeze" and
            jobs[0]["conclusion"] == "success" and jobs[0]["head_sha"] == source, "Wrong freeze job")
    name = f"reading-perf-e1-{run_id}-{attempt}"
    artifacts = github(f"runs/{run_id}/artifacts?name={name}")["artifacts"]
    require(len(artifacts) == 1 and artifacts[0]["name"] == name and
            artifacts[0]["digest"] == "sha256:" + zip_hash, "Archive differs from GitHub's freeze artifact")


def read_registry(path):
    data = parse(path.read_bytes())
    require(set(data) == {"schema", "sdk_version", "corpus_manifest_sha256", "environments"} and
            type(data["schema"]) is int and data["schema"] == 1 and data["sdk_version"] == SDK and
            data["corpus_manifest_sha256"] == sha256(MANIFEST) and isinstance(data["environments"], list),
            "Invalid E1 registry")
    budgets = {}
    for row in data["environments"]:
        env_id = row["id"]
        require(re.fullmatch("[0-9a-f]{64}", env_id) and env_id not in budgets, "Invalid/duplicate environment ID")
        folder = path.parent / "environments" / env_id
        require(folder.resolve().is_relative_to(path.parent.resolve()), "Environment directory escapes registry")
        archive = folder / "freeze.zip"
        require(sha256(archive) == row["artifact_sha256"], "Registered freeze archive digest mismatch")
        entry, budget = verify_zip(archive)
        require(row == dict(entry, artifact_sha256=row["artifact_sha256"]), "Registry and frozen environment differ")
        require((folder / "budgets.json").read_bytes() == encoded(budget), "Committed budget differs from freeze")
        if budgets:
            require(budget["canonical_signatures"] == next(iter(budgets.values()))["canonical_signatures"],
                    "Registered canonical signatures disagree")
        budgets[env_id] = budget
    return data, budgets


def verify_new_origins(registry, budgets):
    """A PR cannot authorize a fabricated ZIP by rewriting both the raw data and its registry hash."""
    if not budgets or os.environ.get("GITHUB_ACTIONS") != "true":
        return
    event = os.environ["GITHUB_EVENT_NAME"]
    if event == "workflow_dispatch":
        base = "refs/remotes/origin/main"
    else:
        payload = parse(Path(os.environ["GITHUB_EVENT_PATH"]).read_bytes())
        base = payload["pull_request"]["base"]["sha"] if event == "pull_request" else payload["before"]
        require(re.fullmatch("[0-9a-f]{40}", base), "Invalid base commit")
    prior = subprocess.run(["git", "show", f"{base}:tests/reading_real_e1/environments.json"],
                           cwd=ROOT, capture_output=True)
    trusted = parse(prior.stdout)["environments"] if prior.returncode == 0 else []
    for entry in registry["environments"]:
        if entry not in trusted:
            verify_origin(budgets[entry["id"]], entry["artifact_sha256"])


@contextmanager
def registry_writer(registry):
    lock = registry.with_suffix(".lock")
    lock.touch(exist_ok=False)
    try:
        yield
    finally:
        lock.unlink()


def register(artifact, registry):
    # Prepare every file off to the side. The registry is the single atomic publication point.
    with tempfile.TemporaryDirectory(dir=registry.parent) as temp:
        stage = Path(temp)
        archive = stage / "freeze.zip"
        shutil.copyfile(artifact, archive)
        entry, budget = verify_zip(archive)
        entry["artifact_sha256"] = sha256(archive)
        verify_origin(budget, entry["artifact_sha256"])
        # Exclusive writer prevents concurrent imports from losing one another's registry rows.
        with registry_writer(registry):
            data, budgets = read_registry(registry)
            if entry in data["environments"]:
                return entry
            require(entry["id"] not in budgets, "Environment already has a different frozen budget")
            for previous in budgets.values():
                require(budget["canonical_signatures"] == previous["canonical_signatures"],
                        "New freeze changed canonical signatures")
                for case, values in budget["baseline_p95"].items():
                    require(values["oversize_fallbacks"] <= previous["limits"][case]["oversize_fallbacks"],
                            "New freeze exceeds frozen fallback bound: " + case)
            folder = registry.parent / "environments" / entry["id"]
            require(folder.resolve().is_relative_to(registry.parent.resolve()), "Environment directory escapes registry")
            folder.mkdir(parents=True, exist_ok=True)
            budget_file = stage / "budgets.json"
            budget_file.write_bytes(encoded(budget))
            for staged in (budget_file, archive):
                dest = folder / staged.name
                if dest.exists():
                    require(sha256(dest) == sha256(staged), "Conflicting import: " + str(dest))
                else:
                    staged.replace(dest)
            data["environments"].append(entry)
            staged = stage / "registry.json"
            staged.write_bytes(encoded(data))
            staged.replace(registry)
    return entry


def gate_for(env, budgets):
    same = next((key for key, b in budgets.items() if all(
        b["provenance"]["environment"][k] == env[k] for k in MATCH)), None)
    return dict(environment_id=same, cross_environment=same is None, advisory=same is None,
                accepted=False, human_review_required=False, human_review=[], breaches=[], warnings=[],
                comparisons={}, problems=[], passed=False)


def compare(env, results, budgets):
    gate = gate_for(env, budgets)
    same = gate["environment_id"]
    for env_id, b in budgets.items():
        if results["canonical_signatures"] != b["canonical_signatures"]:
            gate["problems"].append(f"Canonical page signatures changed against {env_id}")
        for case, fields in results["p95"].items():
            for field in ("oversize_fallbacks", "explicit_snapshot_bytes"):
                if field in b["limits"][case] and fields[field] > b["limits"][case][field]:
                    gate["problems"].append(f"{case}: {field} exceed frozen bound for {env_id}")
        if same and env_id != same:
            continue
        rows = []
        for case, fields in results["p95"].items():
            for field, observed in fields.items():
                baseline = b["baseline_p95"][case][field]
                maximum = b["limits"][case][field]
                review_limit = baseline * FORMULA["human_review_multiplier"]
                row = dict(case=case, metric=field, observed_p95=observed, baseline_p95=baseline, limit=maximum,
                           ratio=observed / baseline if baseline else ("infinity" if observed else None))
                rows.append(row)
                if field.endswith("_ms"):
                    # Keep the frozen limit as a warning and allow for shared-VM timing noise.
                    hard_limit = max(review_limit, baseline + LATENCY_HARD_FLOOR_MS)
                    row.update(limit=hard_limit, warning_limit=maximum)
                    if same and observed > hard_limit:
                        gate["breaches"].append(row)
                        gate["human_review"].append(row)
                    elif same and observed > maximum:
                        gate["warnings"].append(row)
                elif same:
                    if observed > maximum:
                        gate["breaches"].append(row)
                    if observed > review_limit:
                        gate["human_review"].append(row)
        gate["comparisons"][env_id] = rows
    gate["human_review_required"] = bool(gate["human_review"])
    gate["passed"] = not (gate["problems"] or gate["breaches"] or gate["human_review"])
    gate["accepted"] = bool(same and gate["passed"])
    return gate


def measure(args, command):
    output = args.output
    output.mkdir(parents=True, exist_ok=False)
    summary = dict(schema=1, mode=args.mode, command=command, attempts=[], problems=[], accepted=False)
    gate = dict(passed=False, accepted=False, human_review_required=False, problems=[])
    try:
        registry, budgets = read_registry(REGISTRY)
        verify_new_origins(registry, budgets)
        contract = parse(CONTRACT.read_bytes())
        env = observe(args.build, args.binary, args.font)
        summary["environment"] = env
        gate = gate_for(env, budgets)
        require(env["font_sha256"] == contract["font_sha256"], "Pinned font digest mismatch")
        if args.mode == "freeze":
            require(os.environ.get("GITHUB_ACTIONS") == "true" and os.environ.get("GITHUB_REPOSITORY") == REPO
                    and os.environ.get("GITHUB_EVENT_NAME") == "workflow_dispatch", "Freeze requires an Actions dispatch")
            require(env["source_sha"] == subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                    "Freeze checkout differs from workflow source")
            retained = output / "reading-real-benchmark"
            shutil.copyfile(args.binary, retained)
            require(sha256(retained) == env["binary_sha256"], "Benchmark changed during capture")
        try:
            collect(args, summary["attempts"], contract)
        finally:
            env["raw_samples_sha256"] = digest(encoded(summary["attempts"]))
        require(sha256(args.binary) == env["binary_sha256"], "Benchmark changed during sampling")
        results = replay(summary["attempts"], lambda name: (output / name).read_bytes())
        summary["results"] = results
        gate = compare(env, results, budgets)
        if args.mode == "freeze":
            gate["accepted"] = False
            require(gate["passed"], "Freeze failed deterministic or same-environment checks")
            budget = budget_for(summary)
            (output / "derived").mkdir()
            (output / "derived/budgets.json").write_bytes(encoded(budget))
            (output / "environment_entry.json").write_bytes(encoded(entry_for(budget)))
        else:
            if gate["environment_id"]:
                origin = budgets[gate["environment_id"]]["provenance"]
                require(re.fullmatch("[0-9a-f]{40}", env["source_sha"]) and
                        all(re.fullmatch("[1-9][0-9]*", env[k]) for k in ("run_id", "run_attempt"))
                        and env["run_id"] != origin["run_id"], "Strict verification needs a separate identified run")
            summary["accepted"] = gate["accepted"]
    except ERRORS as exc:
        gate.update(passed=False, accepted=False)
        gate["problems"].append(str(exc))
    summary.update(gate)
    (output / "summary.json").write_bytes(encoded(summary))
    if args.mode == "check":
        (output / "gate.json").write_bytes(encoded(gate))
    print(json.dumps({k: v for k, v in gate.items() if k != "comparisons"}, allow_nan=False))
    return int(not gate["passed"])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    for mode in ("freeze", "check"):
        p = modes.add_parser(mode)
        for arg in ("binary", "corpus", "font", "build", "output"):
            p.add_argument("--" + arg, type=Path, required=True)
    p = modes.add_parser("register", help="import an original GitHub Actions artifact ZIP (gh authentication)")
    p.add_argument("--artifact", type=Path, required=True)
    argv = sys.argv[1:] if argv is None else argv
    args = parser.parse_args(argv)
    try:
        if args.mode == "register":
            print(json.dumps(register(args.artifact, REGISTRY)))
            return 0
        return measure(args, ["python3", EXPORTER, *argv])
    except ERRORS as exc:
        print(str(exc), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
