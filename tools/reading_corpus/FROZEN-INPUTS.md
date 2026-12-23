# Fixed raw inputs

`frozen-inputs.json` binds the eight existing `real-v1.json` documents to the R2
archive from [accepted core run 49458650701](https://github.com/NoGod3524/EXReader/actions/runs/49458650701).
`collect.py cached` checks the run and archive identities, ZIP digest and
exact document membership. It verifies each file's size and SHA-256 before
writing new inputs. It reruns independent structure inspection and fetches
current publisher license pages with the existing required-terms checks.
It copies no previous SDK or reference results.

`collect` still fetches publisher originals directly; `discover` retains source
discovery. Neither silently falls back to the archive. Direct identity failures
now record the observed size, SHA and final URL.

The previous archive from run 44823373053 expired on December 20, 2026.
The replacement contains the same four EPUBs and four PDFs. We verified
the archive digest and checked the archived license records against the
collection log. All eight file sizes and hashes match the original manifest.
GitHub lists the replacement's expiry as January 14, 2027 at 03:56 UTC.
Missing, expired or changed evidence stops collection. Future runs still
need a retained copy of the same originals.

Cloud diagnostic 39986016184 recovered all eight exact originals and passed
current license/structure checks. Its independent publisher probe observed
different bytes at the same pg84 URL. The diagnostic grants no engine or budget
acceptance. R2/R3 must still run on current sources. Full identities are in
[the diagnostic record](../../docs/validation/reading-frozen-inputs-39986016184.json).
