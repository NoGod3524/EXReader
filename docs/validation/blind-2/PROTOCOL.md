# Second public PDF census protocol

Yinuo Xu · 2026-12-14

Freeze all input decisions before running EXReader. The engine under test is the Windows Release at a5bba1dfc78ca0de874f0e011faf7ea813bef385, with 3 independent worker lanes, a 640-pixel raster width and a 30-second per-document deadline. Attempt opening, rendering and text extraction on each page in one all-page run. Preserve all failures, timeouts and any partial diagnostics. Timeouts have unknown page and replacement counts. Nonwhite pages cannot prove visual accuracy. No throughput ranking is intended.

## Population

Retain the original ten quotas. Include 300 scientific papers, 250 financial reports, 250 government or legal documents, 250 scanned historical issues, 200 Office-generated PDFs, 200 CJK publications, 150 engineering drawings, 150 textbook chapters, 100 forms and 150 large reports. Chapters and separate issues are individual documents. The sample is document-independent subject to the matching rules below. Publishers and templates may recur. Neither a random population sample nor an unseen-publisher test is claimed.

Use only public issuer links listed by the [source definitions](../../../tools/production_corpus/fresh_sources.mjs). This includes ACL proceedings, fiscal and legal publications, historical register issues, academic discussion papers, government translations, highway drawings, publisher or author-hosted teaching material, and public forms. PDFs are downloaded outside Git for local interoperability testing. Retain issuer terms and notices. No permission to redistribute documents is assumed. Do not bypass restrictions, sign in or follow protected links. Pause a host after 403, 429 or 503. Keep intake failures in the record. The source index reflects the public pages at intake. They can change afterwards.

Exclude non-PDF responses, redirects, files over 12 MiB, missing page counts and pdfinfo errors. Require at least 30 pages for large reports, a Microsoft or Office creator field for the Office group, and AcroForm or XFA for forms. Record input size, SHA-256, date, page count, reported creator and producer, source and category. Store only evidence and URLs in Git. Do not use extraction content, raster comparisons, runtime, or the engine's success to replace samples.

## Selection and reuse

Use the first published 2,000-document census, including exclusion URLs, both earlier 500-file manifests, the standard PDF manifest and Git-tracked PDF bytes as exclusion inputs. Compare normalized URLs, SHA-256 and sorted stream fingerprints where available. Stream fingerprints ignore object numbering outside streams and XMP packets. They cannot reliably catch re-encodings, translations, or all near duplicates. Earlier manifests without stream digests provide only URL and available byte hashes.

Persist separate local indexes for each source, ordered by a fixed hash of the URL. Screen up to the category quota plus twelve eligible candidates per source or until the list ends. In each category, use a separate seeded URL ordering and keep the first distinct eligible documents. Reject incomplete quotas. Assign every fifth item from a third ordering based on the content digest to the holdout. The resulting 1,600 diagnostic and 400 holdout documents keep the original category proportions. Do not use individual holdout failures to tune code. Keep any later diagnostic runs separate.

## Reproduction

Use Node 24, Python 3 and Poppler pdfinfo. Supply a new external WORK directory. For a new collection, run the index and fetch commands first. Freeze requires complete local intake records and an empty manifest destination. Verify reproduces the selection from those records. For a published manifest, use replay instead to obtain and verify the selected files. Changing an issuer file will stop replay.

~~~sh
node --use-system-ca tools/production_corpus/fresh.mjs WORK index
node --use-system-ca tools/production_corpus/fresh.mjs WORK fetch
node tools/production_corpus/fresh.mjs WORK freeze
node tools/production_corpus/fresh.mjs WORK verify
node --use-system-ca tools/production_corpus/fresh.mjs WORK replay
~~~

Commit the manifest before extraction. Supply WORK/native/libexreader.dll, the matching CMakeCache.txt and WORK/node/build/pdfjs/standard_fonts/LiberationSans-Regular.ttf from the pinned PDF.js archive. The census records the actual input and runner hashes. Keep the original native-all.jsonl and create new output paths for any repeats.

~~~sh
python -B tools/production_corpus/native_first.py WORK docs/validation/blind-2/native-all.jsonl a5bba1dfc78ca0de874f0e011faf7ea813bef385 --fresh --all-pages
python -B tools/production_corpus/fresh_report.py docs/validation/blind-2
~~~
