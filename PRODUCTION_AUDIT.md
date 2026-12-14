# Production audit · 2026-12-14

Yinuo Xu

Base and upstream main matched at c82d84150d04888b2c7b07f9a26be5c3051587a8. The working tree was clean. No open issues returned by gh issue list. Recent merges #294 (saves and PDF), #295 (reader and validation), #296 (cropped zoom). No existing remote production-readiness-ecosystem branch. Leave other feature branches untouched. Main [E1](https://github.com/NoGod3524/EXReader/actions/runs/49212839664) and [Pages](https://github.com/NoGod3524/EXReader/actions/runs/49212839658) completed successfully. Latest release v3.42.0 points at fc1c1faf7ecd5e613fae115104303fe17b2cece0. Its binaries predate these merges.

| Area | Inspection | Decision |
|---|---|---|
| Public PDF | Parsed both tools/hell_corpus/wild manifests. 500 + 500 unique hashes, 6,729 + 6,821 pages | Keep separate from fresh holdout |
| [Historical runs](tools/hell_corpus/wild/integration/README.md) | f9f6fdc11 has six configurations, 442 complete and 30 expected rejects in separate 472 suite | Preserve labels. Reuse isolated workers. Prior browser timings and historical 612 Windows tests are NOT VERIFIED for a new build |
| [Public interface](docs/API.md) | 532 documented, 396 values counted in tools/abi/contract.json | Recheck exports against actual library |
| Build and distribution | .github/workflows/release-packages.yml, Python pyproject, Node package, JNI and Swift sources, vcpkg and Homebrew, private wasm/package.json | Distinguish checkout, tested installation and registry |
| Reading | [zoom](tools/hell_corpus/wild/zoom.md), showcase/reader.mjs, wasm/worker-pool.mjs and range.mjs, eight reading-real documents | Keep image budget, test consumer workflows |
| Stability | Existing reliability.yml and E1 policy, AUDIT_BACKLOG.md records an older baseline | Separate ongoing usage from short CI, retain CPU registration |

Recheck with git ls-remote origin refs/heads/main, gh pr list --state all, gh run list -b main, gh release list and git rev-list -1 v3.42.0. The evidence below this baseline belongs to individual runs. No release or merge authorized.
