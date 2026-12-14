# SPDX-License-Identifier: MIT
"""Require strict E1 acceptance for an exact release commit. Run from a full checkout."""
import argparse
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "perf"))
import e1_reading_gate as e1


def review(source, run, attempt):
    require = e1.require
    require(re.fullmatch("[0-9a-f]{40}", source) and run > 0 and attempt > 0,
            "Expected a full commit SHA and positive run and attempt")
    info = e1.github(f"runs/{run}/attempts/{attempt}")
    require(info["path"] == ".github/workflows/reading-perf-e1.yml"
            and info["head_sha"] == source and info["conclusion"] == "success"
            and str(info["id"]) == str(run) and info["run_attempt"] == attempt,
            "Wrong workflow, source or run status")
    name = f"reading-perf-e1-{run}-{attempt}"
    records = e1.github(f"runs/{run}/artifacts?name={name}")["artifacts"]
    require(len(records) == 1 and records[0]["name"] == name and not records[0]["expired"],
            "Missing or expired E1 artifact")
    data = subprocess.check_output(["gh", "api", f"repos/{e1.REPO}/actions/artifacts/{records[0]['id']}/zip"])
    require("sha256:" + e1.digest(data) == records[0]["digest"], "Artifact digest changed")
    registry, budgets = e1.read_registry(e1.REGISTRY)
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        # Replay only the gate's named records. Never run the downloaded artifact.
        summary = e1.parse(archive.read("summary.json"))
        env = summary["environment"]
        require(summary["schema"] == 1 and summary["mode"] == "check" and env["source_sha"] == source
                and env["run_id"] == str(run) and env["run_attempt"] == str(attempt)
                and env["exporter_sha256"] == e1.exporter_at(source)
                and env["corpus_manifest_sha256"] == registry["corpus_manifest_sha256"]
                and env["font_sha256"] == e1.parse(e1.CONTRACT.read_bytes())["font_sha256"]
                and env["raw_samples_sha256"] == e1.digest(e1.encoded(summary["attempts"]))
                and re.fullmatch("[0-9a-f]{64}", env["binary_sha256"]), "Wrong E1 provenance")
        results = e1.replay(summary["attempts"], archive.read)
        require(e1.encoded(results) == e1.encoded(summary["results"]), "Raw results changed")
        gate = e1.compare(env, results, budgets)
        require(e1.encoded(gate) == archive.read("gate.json")
                and all(e1.encoded(summary[k]) == e1.encoded(v) for k, v in gate.items()),
                "Gate differs from local replay")
        require(gate["accepted"] and not gate["advisory"] and gate["environment_id"] in budgets,
                "No strict acceptance for this environment")
        require(budgets[gate["environment_id"]]["provenance"]["run_id"] != str(run), "Freeze run reused")
        return dict(artifact=records[0]["digest"], environment=env, accepted=True, warnings=gate["warnings"],
                    processes=len(summary["attempts"]), books=len(results["canonical_signatures"]))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source")
    parser.add_argument("run", type=int)
    parser.add_argument("--attempt", type=int, default=1)
    args = parser.parse_args()
    print(json.dumps(review(args.source, args.run, args.attempt), indent=2))
