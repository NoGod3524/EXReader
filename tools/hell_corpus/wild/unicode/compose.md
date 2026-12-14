# Recovering composite glyphs and reading mixed scripts

Both EXReader runtimes opened the same 1,000 public documents and extracted all
13,550 pages in each configuration. Each raw UTF-8 page contributes its byte
length and its bytes to the document hash. Every document hash agreed between
Native and WASM. The previous counts come from the [earlier audit](README.md).

| Font configuration | Previous U+FFFD | Current U+FFFD | Files | Pages | Current U+0000 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Liberation Sans [first](first-compose.json) · [second](second-compose.json) | 968 | 811 | 16 | 24 | 2 |
| Same five faces [first](first-compose-five.json) · [second](second-compose-five.json) | 242 | 74 | 4 | 6 | 2 |
| Seven faces [first](first-compose-seven.json) · [second](second-compose-seven.json) | — | 41 | 3 | 3 | 0 |

The five-face run adds SimHei, Calibri Light, Cambria Math at collection index 1
and Calibri. The seven-face run also uses [Font Awesome 5 Free Solid](https://github.com/FortAwesome/Font-Awesome/tree/5.15.4/otfs)
and [Roboto Regular](https://github.com/googlefonts/roboto-2/blob/main/src/hinted/Roboto-Regular.ttf).
The input fingerprints are in each JSON header. Consumers supply their own font
bytes. The reader does not download these faces or search the host automatically.

## What changed

- [ArabTeX](https://ftp.up.pt/pub/CTAN/language/arabic/arabtex/doc/pdf/arabdoc.pdf#page=18)
  combines fragments into letters. For the supported horizontal xnsh14 runs the
  reader pairs overlaid marks with a unique stem, orders the letters and preserves
  their page boxes. A marked-content boundary blocks composition across it.
  The [symbol definitions](https://mirrors.ibiblio.org/CTAN/language/arabic/arabtex/mfinput/xarbsymb.mf)
  identify forms and marks. Ambiguous groups retain their original text.
- Anonymous Type 3 blackboard glyphs require compatible [bbm](https://ctan.org/pkg/bbm)
  metrics, the expected naming and matrix conventions, and a one-bit mask. A digit
  one also needs two vertical stems. LaTeX [line segments and arrowheads](https://mirrors.ibiblio.org/CTAN/fonts/latex/mf/line.mf)
  produce their directional symbols. These are drawing components. Their mathematical
  meaning still depends on their placement.
- An identity-mapped TrueType composite can recover two Devanagari marks when
  the embedded glyph references and both ToUnicode entries agree. A SimSun
  full-width ellipsis also requires the expected three-contour geometry.
- With the matching reference face, equal outlines can be distinguished by exact
  horizontal advance. [OpenType substitutions](https://learn.microsoft.com/en-us/typography/opentype/spec/gsub)
  and [MATH constructions](https://learn.microsoft.com/en-us/typography/opentype/spec/math)
  supply additional candidates. A missing two-letter Latin ligature can map to two
  letters in one span. Two explicit NUL entries in paper 312 matched the reference
  fi ligature. CID CFF identification checks the family, contour structure and all
  point coordinates, allowing bounded rounding when design grids differ.
  Icon names and private codes must match a [public alias](https://github.com/FortAwesome/Font-Awesome/blob/6.7.2/metadata/icons.json).
- Reading order is a separate word permutation. The new horizontal bidi option
  handles opposite-direction runs and numeric groups within a line. The geometric
  model supports up to eight columns and different column layouts above and below a
  heading. These heuristics cannot infer arbitrary table semantics or repair a
  single word whose characters were serialized in reverse. Web consumers can read
  `textLayer(page, { bidi: true }).readingText`. All byte ranges refer to `text`.

## Verification

The paired comparison against `228de36d8` identified 26 changed pages in 21 files
with one face and 30 pages in 25 files with five. The seven-face comparison against
the previous five identified 35 pages in 27 files. Every changed page previously
contained U+FFFD or NUL. The replay checked the order and contents of previously
known non-whitespace runs. This check cannot establish the intended Unicode value
of every recovered character.

The remaining seven-face cases are paper 199 page 16 with 38 Mangal glyphs,
paper 609 page 14 with one unnamed bitmap glyph and paper 904 page 3 with two
Cambria Math glyphs. The audit keeps those positions visible.

Run the offline evidence check with
`python -B tests/check_wild_corpus.py -k composed_unicode`.
For a live comparison, build the measured revision, restore the public corpus and
PDF.js package, and pass the additional font files in the order above. For example,
in a Windows checkout with the reference fonts available locally:

```powershell
$faces = @('C:/Windows/Fonts/simhei.ttf', 'C:/Windows/Fonts/calibril.ttf',
           'C:/Windows/Fonts/cambria.ttc', 'C:/Windows/Fonts/calibri.ttf',
           'build/fonts/fa5.otf', 'build/fonts/roboto.ttf')
node tools/hell_corpus/check_recovered_text.mjs build/wild @faces
```

To repeat either cohort, use `tools/hell_corpus/wild_unicode.py --check-wasm`
with its manifest, library and work directory. For the reference runs supply
`--face PATH INDEX` for every face starting with Liberation Sans. Use index 0
except for Cambria Math. The raw comparison depends on the two specific binaries
named above and in the JSON evidence.
