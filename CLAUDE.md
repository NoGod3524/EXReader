# EXReader agent requirements

Read [AGENTS.md](AGENTS.md) before work. All background agents, subagents, builds, QA and packaging must run in a live EXReader job. From the repository root use `python -I -B tools/exr_guard.py run --agent NAME -- PROGRAM ARGS...`. Inherit its environment and keep temporary work in `EXR_QA_DIR`. Do not detach, redirect output to an unmanaged cache or start another round after a failed disk check. The shared cache ceiling is 15 GiB and the free-space floor is 50 GiB.
Trim idle test binaries at 10 GiB. Keep the 15 GiB hard stop.
