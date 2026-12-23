# Parallel PDF rendering after the image optimizations

Yinuo Xu · 2026-12-23 UTC

For **1,807 of 2,000 PDFs**, rendering with up to four workers after page one
finished faster than serial rendering. The median speedup across PDFs was
**1.78×**. Both modes matched the recorded pixels for all 40,280 pages
when checked by document. This experiment leaves the default reader
scheduling unchanged.

We tested the [image changes](https://github.com/NoGod3524/EXReader/commit/98e9c8e72dae9985ea207335bcd0cc9f6c3c0d66)
with the same C++ driver, input order, font and machine as in
the [earlier comparison](../corpus/README.md). The [process log](execution.json)
spans 2026-12-22 23:51:28 through 2026-12-23 00:40:58 UTC.
The timing tables use paired samples within this run.

## Rendering times

| Measurement (ms) | Serial P50 | Four P50 | Serial P95 | Four P95 | Serial P99 | Four P99 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First native bitmap | 7.36 | 7.15 | 22.48 | 22.00 | 42.46 | 41.97 |
| Whole PDF | 47.60 | 27.37 | 351.43 | 140.83 | 633.38 | 226.23 |

The first-page clock runs from opening the PDF to its first native
bitmap. The other threads start afterwards. First-page differences
therefore include normal scheduling variation. The
[four-reader comparison](../../whole-20261221/README.md) times the first RGBA page,
so its first-page numbers measure a different endpoint.

## Effect of document length

1,580 of the 1,584 documents with at least five pages finished
faster. Their median speedup was 1.99×. The single-page case uses
one thread in both modes. With two pages, the cost of starting another
thread and opening a separate document can exceed the work left to do.

| Pages | PDFs | Faster with four | Median speedup | Serial P50 (ms) | Four P50 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 190 | 112 | 1.01× | 5.31 | 5.07 |
| 2 | 123 | 49 | 0.98× | 6.15 | 6.54 |
| 3–4 | 103 | 66 | 1.10× | 11.01 | 10.60 |
| 5–8 | 133 | 129 | 1.91× | 84.13 | 42.12 |
| 9–16 | 542 | 542 | 1.78× | 47.70 | 27.47 |
| 17–32 | 650 | 650 | 1.97× | 75.83 | 36.39 |
| 33–64 | 240 | 240 | 2.36× | 133.29 | 55.99 |
| 65+ | 19 | 19 | 2.48× | 463.73 | 171.62 |

### Which PDFs benefited

All 1,560 documents of six pages or more finished faster with four
workers. Four of the 24 five-page documents took longer. All four were
short government documents that already took under 10 ms in serial
mode. The cutoff describes this sample on one machine at 640 pixels.
It can move with the content and the cost of opening another handle.
Extra time is computed before rounding.

| Five-page PDF | Serial (ms) | Four workers (ms) | Extra time (ms) |
| --- | ---: | ---: | ---: |
| `congress116-0056` | 9.58 | 10.30 | 0.73 |
| `congress116-0093` | 9.63 | 10.80 | 1.17 |
| `congress116-0051` | 7.82 | 8.10 | 0.29 |
| `congress116-0077` | 7.45 | 9.21 | 1.75 |

Across the two full tests, median speedup changed from 2.06× to 1.78×.
The whole-document median of serial times moved from 57.69 ms to
47.60 ms. The parallel median moved from 28.05 ms to 27.37 ms.
These comparisons span separate runs with different machine loads.
The [same-run four-reader test](../../whole-20261221/README.md) pairs
the two EXReader revisions directly using serial page delivery.

## Whole-document times by category

| Group | Faster with four | Median speedup | P95 serial / four (ms) | P99 serial / four (ms) |
| --- | ---: | ---: | ---: | ---: |
| Archives | 249 / 250 | 2.57× | 600.52 / 201.31 | 703.94 / 227.19 |
| CJK | 200 / 200 | 2.24× | 436.96 / 163.79 | 728.62 / 381.90 |
| Engineering | 113 / 150 | 1.02× | 269.81 / 118.63 | 463.24 / 192.19 |
| Financial | 250 / 250 | 1.53× | 36.65 / 15.59 | 41.46 / 17.62 |
| Forms | 62 / 100 | 1.03× | 35.07 / 31.17 | 75.24 / 42.12 |
| Government | 145 / 250 | 1.02× | 45.02 / 19.82 | 898.72 / 406.57 |
| Large | 150 / 150 | 2.35× | 180.44 / 68.57 | 213.00 / 78.39 |
| Office | 200 / 200 | 1.71× | 34.52 / 17.94 | 40.79 / 20.60 |
| Science | 300 / 300 | 1.89× | 342.07 / 170.16 | 557.88 / 385.43 |
| Textbooks | 138 / 150 | 1.80× | 145.18 / 63.54 | 172.83 / 86.42 |

We take each document's median time per mode across eight timed rounds
and compare the two. Speedup is the median of serial time divided by
parallel time per document. A win requires a strictly lower time.
P95 and P99 use nearest ranks.

All 200 Office documents, 200 CJK reports, 150 large PDFs and 300
scientific papers finished faster with four workers. Short forms and
government documents had much smaller median gains.

## Peak memory

| Process | Peak working set (MiB) | Peak commit (MiB) |
| --- | ---: | ---: |
| [Serial](serial.tsv) | 157.0 | 160.1 |
| [Four workers](lead4.tsv) | 454.7 | 460.4 |

These peaks come from separate processes rendering the whole corpus
once in each mode. Each worker keeps its own document and font handles.
Peak working set grew by 297.8 MiB. Include that cost when selecting
a worker count for long documents. Reading only a few pages may have a different cost.

## Verification

The [input](input.txt) covers the complete [manifest](../../manifest.json).
The [paired records](pair.tsv) contain one validation round and eight
timed rounds per PDF in balanced order. The [verifier](../../../../../tools/production_corpus/check_worker_pair_20261222.py)
checks the recorded DLL and font identities, the driver, inputs, pixel
hashes, execution records, timings and memory samples. Run it from the repository root.

```powershell
python -B -X utf8 tools/production_corpus/check_worker_pair_20261222.py --images
```

For fresh timings, follow the [build and run instructions](../corpus/README.md#reproduction)
using the Windows x64 Release DLL from `98e9c8e` and this folder's
`input.txt`. The two input lists have the same SHA-256 digest.
