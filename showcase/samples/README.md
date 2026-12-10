# Sample PDFs

| File | Origin | What it exercises |
| --- | --- | --- |
| [shs.pdf](shs.pdf) | NIST, *Secure Hash Standard*, FIPS PUB 180-4, August 2015. Original, unmodified federal publication. | A published 36-page technical book with dense text, mathematics and embedded fonts. |
| [atlas.pdf](atlas.pdf) | Original EXReader artwork, MIT. | Sixteen plates, each with text, clipping, Bézier curves and 54 stroked contours. |
| [stream.pdf](stream.pdf) | Original EXReader artwork, MIT. | A single uncompressed content stream paints 57,600 individually colored rectangles. |

The generator pins the NIST file by SHA-256 and writes both original PDFs deterministically. The NIST file retains its own notices. [Publication record](https://csrc.nist.gov/pubs/fips/180-4/upd1/final) · [NIST terms](https://www.nist.gov/open/license) · [Generator](../prepare_assets.py)
