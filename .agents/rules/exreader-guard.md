---
trigger: always_on
---

Follow the root AGENTS.md and tools/exr-guard.md. Launch every background task through `python -I -B tools/exr_guard.py run --agent agy -- PROGRAM ARGS...`. Use a foreground child and the supplied EXR_QA_DIR and CARGO_TARGET_DIR. Never bypass the shared disk limits or start another round before cleanup succeeds.
