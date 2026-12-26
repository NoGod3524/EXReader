# EXReader 2.0 Apple client (macOS / iOS / iPadOS)

This directory contains the native SwiftUI/Objective-C++ EXReader 2.0 Apple client.
It links the EXReader 3.42.0 public SDK, the published product modules, and the
shared C++20 client core in `apps/reader/clients2` and portable sync engine in
`apps/reader/portable-sync2`.

- Build scripts: `scripts/`
- Native icon generator: `tools/MakeIcons.swift`
- Swift bridge and UI sources: `Sources/`
- Objective-C++ core bridge: `bridge/`
- Plists, entitlements and privacy manifest: `Resources/`
- CI workflow: `.github/workflows/exreader-2-apple.yml`
- Full documentation, coverage and limitations: [`docs/EXREADER-2-APPLE.md`](../../../docs/EXREADER-2-APPLE.md)

The normal UI contains no debug, account-gate or test controls. The hidden
`--exreader2-automation phase1|phase2|decks1|decks2` launch arguments are used
only by CI to exercise the actual app with real repository PDF/EPUB/CBZ/TXT and
PPT/PPTX fixtures; deck phases run in an isolated reset workspace.
