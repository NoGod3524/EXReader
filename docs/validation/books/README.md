# Published EPUB input register

The [manifest](manifest.json) was frozen in `a21f532f5e98ef56cf4a791806d606f6553382dc` before the SDK run. It contains 376 editions (354,372,545 bytes) toward the 500 target. The shortfall is 124. Four are familiar E1 controls. The convenience sample overrepresents one Chinese template and Buddhist literature. No Japanese novel or vertical Japanese coverage has been established.

| Source and selection | Files | Intended use |
|---|---:|---|
| [E1 registered originals](../../../tools/reading_corpus/real-v1.json) | 4 | Original US public-domain Project Gutenberg editions from local Git history, preserving publisher terms |
| [Chinese Classical Public Books](https://github.com/JINGBODAI/ChineseClassicaPublicBooks/tree/d7f74662e9fd2ca4f604efa71b9edc89f666e0bc) | 199 | Public-domain classics as represented by the publisher |
| [Global Great Books](https://github.com/spinchange/Great-Books-of-the-World/tree/dbf0edac65d8250e4f8e973d94672658c7a8475e) | 26 | Public-domain English editions according to the US collection README |
| [Open Buddhist University](https://github.com/buddhist-uni/smallepubs/tree/44790fd2f4a833ac31ff5eebb17658455dd52d18) | 147 | Publicly provided reading copies. Publisher describes mixed licenses. Keep unmodified for local noncommercial reading tests. Review individual rights before any wider use. |

The collector used one archive per GitHub revision and made no Gutenberg requests. It took every EPUB in each archive in path order. No raw publications are attached. All SHA-256 digests were unique. For 375 parseable packages a second digest covers the ordered HTML members with markup and byte whitespace stripped. None collided. This heuristic cannot identify every alternate edition or translation. The XML error on `buddhist-0345.epub` is retained and the file is included. OPF language codes are supplied metadata and can be wrong.

From the repository root with full Git history, curl and Python 3.14.7, use a dedicated local output folder.

```sh
python -B tools/production_books/collect.py build/production-books
python -B tools/production_books/features.py build/production-books/epub
```

The first command verifies against the existing manifest and refuses conflicting files. The [feature inventory](features.json) reports byte-pattern matches in HTML and CSS members. A match may include unused styles or comments. It does not imply successful pagination, visual fidelity or interaction support. The largest member size is an input length proxy only.
