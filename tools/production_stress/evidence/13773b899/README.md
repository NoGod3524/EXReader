# Windows lifecycle evidence

Yinuo Xu · 2026-12-15

The clean 13773b899 candidate ran with Node 26.0.0. Both headers record binary, script, fixture and module hashes. The distributed WASM came from [the Emscripten 4.0.21 build](../../../../docs/validation/blind-2/PERFORMANCE.md).

* [Cycle review](cycles/summary.json) passed all counts, concurrency at 1/2/4/8, isolation, save and rollback checks in 120.575 s. WASM linear memory stayed at 16 MiB. First and second half handle medians were 194 and 198. Process polling and sampled runtime memory have different clocks and rates.
* [Reading log](partial/samples.jsonl) is **INCOMPLETE**. The operator requested a stop after approximately 8 h 19 min. The last 60-page checkpoint recorded 29,580 turns. The host terminated this single process, so the wrapper reported exit -1. The completion marker is absent and the reviewer rejects this capture. It cannot count toward a continuous 24-hour pass or be concatenated with another session.
* Two GitHub runs ([first](https://github.com/NoGod3524/EXReader/actions/runs/49471074035), [second](https://github.com/NoGod3524/EXReader/actions/runs/49471490866)) were advisory on unregistered hosts. The [third](https://github.com/NoGod3524/EXReader/actions/runs/49471942538) passed [strict E1 review](e1.json) on Xeon 8573C with 40 processes, eight books and zero warnings.

Run from the repository root with the same candidate inputs. A new reading capture needs one uninterrupted Windows host and a fresh directory. The reviewer compares the first and last hour or half-runs for short sessions. Slopes are descriptive.

~~~powershell
python -B tools/production_stress/review_session.py tools/production_stress/evidence/13773b899/cycles
python -B tools/production_stress/review_e1.py (git rev-parse 13773b899) 49471942538
./tools/production_stress/windows.ps1 -Mode reading -OutputDirectory C:/EXReaderRuns/reading-01
python -B tools/production_stress/review_session.py C:/EXReaderRuns/reading-01
~~~
