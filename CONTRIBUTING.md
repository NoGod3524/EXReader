# Reproducing an SDK issue

Start with the [integration guide](docs/INTEGRATION.md). Check a known fixture and your own document on the same binary. Record the package checksum, OS, architecture, source revision, page index, dimensions and stage. Preserve the first unsuccessful attempt. Compare both pixel output and extracted text when possible.

Share only documents you may redistribute. A public URL with a SHA-256 or an original minimal reproduction is preferable. Avoid private content or signed documents containing personal information. For confidential reports follow [SECURITY.md](SECURITY.md).

For a change, include a focused regression and list the consumers tested. Keep native and web results separate. Preserve existing ABI symbols, memory limits, expected rejections and E1 baselines. Run the relevant tests from [the release review](docs/reports/PRODUCTION_READINESS_REPORT.md). Explain changes to pixels, geometry, text or layout. Keep package publication separate from code review.
