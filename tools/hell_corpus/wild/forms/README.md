# PDF forms, layers and signatures

## XFA datasets in the two public cohorts

The [audit](irs-forms.json) covers all 200 distinct IRS files in the [first](../manifest.json) and [second](../holdout/manifest.json) cohorts, totalling 710 pages. Every file has an AcroForm and a catalog permissions entry. None has a calculation order. This is a read-only study.

| Dataset result | Files |
| --- | ---: |
| Packet array, at least one simple leaf | 187 |
| Packet array, datasets present but no simple leaves | 10 |
| Packet array without datasets | 3 |
| **Total** | **200** |

The native API, WASM and a separate pypdf 6.16.1 plus ElementTree reader agreed on every ordered path and value, including 3,898 nonempty values among 30,150 leaves. The reference reads the active catalog and decodes the datasets stream. It indexes sibling occurrences from zero, escapes literal dots in local names and skips data groups and non-plain content. Each SHA-256 covers alternating UTF-8 paths and values with a four-byte little-endian length before each string. The evidence stores counts, hashes and document identities. It omits the form contents.

## Template and widget layout

The [layout run](layout.json) covers the same 200 inputs. Native and WASM returned matching field snapshots for **34,561 instances** from 34,472 template declarations. Each digest covers names, indexed paths, stored or calculated values, captions, choice values, flags, calculation states and coordinates rounded to thousandths of a point. Of these instances, 31,796 bind to 29,106 distinct scalar data paths. Repeated controls can share a value.

* **193 hybrid forms** contained 33,297 PDF widgets. Each widget matched one template instance by the entire qualified path. Independent pypdf enumeration agreed on the page and all four coordinates to within 0.001 point. These forms use the final PDF widget rectangles.
* **7 dynamic forms** contained one placeholder PDF page each. Chrome 158 with PDF.js 6.5.438 and XFA enabled produced 41 layout pages. The per-page counts agreed on all 1,154 body controls, including empty pages. The comparison counts inputs, text areas, buttons and select elements. It excludes signature boxes, hidden fields and master page counters. This test measures pagination and field counts. It does not assess branding, rich text or pixel alignment on dynamic pages.
* **27 formulas** produced numeric results. Two blank forms, `f1065sk2` and `f1065sk3`, had 2,383 unresolved date selectors. The [independent XML check](../../wild_layout.py) verifies that both named sibling inputs are absent for every such result. The reader keeps the existing value. This test set does not cover arbitrary scripts.

The [native invoice test](../../../../tests/test_pdf_form_dynamic.c) exercises repeated items, master pages, live totals, cancellation and atomic rejection. [Browser checks](../../../../tests/test_pdf_browser.mjs) type into controls, toggle a checkbox, preview the invoice, then save and reopen it in direct and Worker mode. All writes use original synthetic documents.

To repeat the live layout audit, restore both cohorts, prepare the pinned PDF.js distribution under the work directory and install Playwright as in the browser benchmarks. Set `CHROME` to the Chrome executable if needed.

```powershell
python -B tools/hell_corpus/wild_layout.py --work build/wild --library build/rel/libexreader.dll --out build/wild/layout.json
python -B tools/hell_corpus/wild_layout.py --check tools/hell_corpus/wild/forms/layout.json
```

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

## Layers, signature fields and XFA

The [authenticated replay](authenticated.json) inspected **1,000 of 1,000** documents. Native, WASM and pypdf agreed on the layer count, object numbers and decoded labels, the signature field counts and the XFA leaf counts. Label evidence is a digest of ordered object-number and name pairs. The 186 encrypted court opinions opened with their permitted empty user password and contributed 195 layers. Across the two cohorts, 191 files contain 204 layers. The three signature fields remain unsigned. No private keys or passwords are included in this evidence.

For applications that have opened a PDF, use the [document APIs](../../../../include/exr/pdf.h) and [read-only form snapshots](../../../../include/exr/pdf_edit.h). They reuse the active reader. The original raw-input APIs keep their unencrypted input requirement. The independent [encrypted fixture](../../../../tests/fixtures/pdf-crypto/README.md) requires a nonempty password and exercises layers, navigation, a form widget, a datasets packet and an unsigned signature field.

### Historical raw-input results

The [catalog audit](catalog.json) starts with the same 1,000 files used for the [all-page replay](../full/replay.json). For each file, the native library and Web module inspected layer, signature and XFA snapshots. pypdf independently identified the encryption flag, layer count, signature fields and XFA presence. The IRS audit above provides the independent counts for data leaves.

| Read-only result | Files | Items |
| --- | ---: | ---: |
| Unencrypted files inspected | 814 | |
| Encrypted inputs rejected by all three raw snapshot APIs | 186 | |
| Optional content groups | 5 | 9 |
| Signature fields, all unsigned | 2 | 3 |
| XFA leaves | 187 | 30,150 |

The last three rows are subsets of the first. The encrypted files still participate in rendering. Their snapshot counts remain unknown. An empty snapshot is a different result. Each of the three unsigned fields also returned `unsigned` when verified.

In the initial check, ten files without XFA exceeded the decompression limit on unrelated streams. The reader now opens just the objects needed for a snapshot. The writer still checks all streams before copying a source revision. A [regression test](../../../../tests/test_pdf_form_dynamic.c) checks both paths with a broken stream.

## Detached signatures and document timestamps

The [signature evidence](signed.json) uses twelve separate [Signet PDFs](https://github.com/lsnepomuceno/signet-pdf/tree/5a2f9dd4fc2f181967f9a6009028ae5d0a7f9180/samples). The [audit script](../../signed_samples.py) pins each input by SHA-256. These examples are outside the public cohorts.

* Ten detached signatures cover the complete input. Twelve more cover earlier revisions. The latter returned `incomplete-coverage` when the reader received the latest file.
* The test supplied each signed revision separately, matching its field by byte range. Native, Web, Worker and OpenSSL verified all 22 detached signatures on the corresponding revisions. All four rejected all 22 copies with a changed byte in the covered PDF header.
* The [second run](verified-signatures.json) repeated the detached checks and verified the previously unsupported archival timestamp in `pades-b-lta.pdf`. The CMS token uses P-384 with SHA-512. Its SHA-256 message imprint covers this PDF revision. OpenSSL verified the signed timestamp content with `-noverify`. Python independently compared the imprint to both versions. All three EXReader entry points accepted the original and rejected the changed header. These public measurements cover integrity only.
* The separate [synthetic vectors](../../../../tests/fixtures/pdf-trust-cases.json) include an explicit root, intermediate, wrong issuer, usage constraints, expired certificates and revoked leaf and issuer cases. [Regeneration](../../../generate_pdf_trust.py) creates fresh ephemeral keys with cryptography and asn1crypto. OpenSSL checks the positive chains and document timestamp before writing the public fixture. The offline tests need no signing key or network.

To run the additional live checks, restore the cohorts as above. Use the same library and Web module for all three audits. Install OpenSSL 3 for the live signature comparison. Use `--openssl` to select a specific executable. The offline checks need only Python and the published evidence.

```powershell
python -B tools/hell_corpus/wild_catalog.py --library build/rel/libexreader.dll --out build/wild/authenticated.json
python -B tools/hell_corpus/signed_samples.py --library build/rel/libexreader.dll --download --out build/wild/signed.json
python -B tools/hell_corpus/wild_catalog.py --check tools/hell_corpus/wild/forms/catalog.json
python -B tools/hell_corpus/wild_catalog.py --check tools/hell_corpus/wild/forms/authenticated.json
python -B tools/hell_corpus/signed_samples.py --check tools/hell_corpus/wild/forms/signed.json
python -B tools/hell_corpus/signed_samples.py --check tools/hell_corpus/wild/forms/verified-signatures.json
```
