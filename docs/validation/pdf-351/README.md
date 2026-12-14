# PDF compatibility follow-up

Yinuo Xu · 2026-12-14

The [original census](../blind/native-all.jsonl) recorded 351 incomplete PDFs. The development runs include only the 286 diagnostic failures. Keep the 65 incomplete holdout documents reserved. A complete render does not establish visual or text fidelity.

Follow the [build and download instructions](../INDEPENDENT_ENGINE_BENCHMARK.md) at each engine SHA. Windows x64 Core Ultra 7 256V, GCC 16.2.0, CMake 4.4.2, Ninja Release and cmake/deps.cmake pins. Place libexreader.dll and CMakeCache.txt under WORK/native and run `python -B tools/production_corpus/native_first.py WORK NEW.jsonl ENGINE_SHA --all-pages --diagnostic-failures`. Three lanes, 30 seconds per document, 640 px, one Liberation Sans fallback. The first record includes binary, manifest, script and font hashes. Subsequent rows retain stage failures.

## CIDSystemInfo

[Run 1](run-1.jsonl), ee268806f. Recognize internal def only for Registry, Ordering and Supplement entries in top-level ToUnicode CIDSystemInfo. Keep ordinary PDF dictionaries and nested values strict. PDF object, font and CMap tests passed, 396 frozen exports present. 78 documents rendered completely. Draws increased from 2,829 to 3,567 and text calls from 2,974 to 3,726. No document lost a successful page count. Twenty documents now expose a further UTF-16 or range error.
