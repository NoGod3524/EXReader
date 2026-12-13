# XFA datasets in the two public cohorts

The [audit](irs-forms.json) covers all 200 distinct IRS files in the [first](../manifest.json) and [second](../holdout/manifest.json) cohorts, totalling 710 pages. Every file has an AcroForm and a catalog permissions entry. None has a calculation order. This is a read-only study.

| Dataset result | Files |
| --- | ---: |
| Packet array, at least one simple leaf | 187 |
| Packet array, datasets present but no simple leaves | 10 |
| Packet array without datasets | 3 |
| **Total** | **200** |

The native API, WASM and a separate pypdf 6.16.1 plus ElementTree reader agreed on every ordered path and value, including 3,898 nonempty values among 30,150 leaves. The reference reads the active catalog and decodes the datasets stream. It indexes sibling occurrences from zero, escapes literal dots in local names and skips data groups and non-plain content. Each SHA-256 covers alternating UTF-8 paths and values with a four-byte little-endian length before each string. The evidence stores counts, hashes and document identities. It omits the form contents.

## Reproduce

From the repository root, restore both sets of pinned PDFs using the [public study instructions](../README.md). Build the release DLL and use the corresponding Web module. Install pypdf for the live audit. The offline check needs neither the library nor pypdf.

```powershell
python -B tools/hell_corpus/wild_forms.py --library build/rel/libexreader.dll --out build/wild/irs-forms.json
python -B tools/hell_corpus/wild_forms.py --check tools/hell_corpus/wild/forms/irs-forms.json
```

## Editing and calculations

The [native tests](../../../../tests/test_pdf_form_dynamic.c) exercise generated PDFs with a standalone XDP stream, an array of packets, repeated elements, synchronized AcroForm widgets, range validation and chained calculations. They check that a rejected batch leaves no partial output. [Web tests](../../../../tests/test_wasm_reader.mjs) exercise direct and Worker editing, compressed data, rejected changes, missing glyphs and read-only pool snapshots. The [API contract](../../../../docs/API.md#exr_pdf_xfa_read) excludes arbitrary scripts and XFA template layout.

The [headless browser tests](../../../../tests/test_pdf_browser.mjs) exercised both execution modes in Chrome 158 and Firefox 159. Shared synthetic PDFs check a nested layer expression, a valid pinned RSA-PSS signature and a modified page, a compressed XFA packet, calculation on reopen and rejection of an out-of-range edit. With Playwright Core and the browsers installed as described in the [public study](../README.md), run the following from the repository root.

```powershell
python -B tests/pdf_parity_corpus.py
node tests/test_pdf_browser.mjs
node tests/test_pdf_browser.mjs --features-firefox
```
