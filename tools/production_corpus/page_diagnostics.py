"""Page-level diagnostics for timeouts. These never count as timed document passes."""
from argparse import ArgumentParser
from hashlib import sha256
import json
import multiprocessing as mp
import os
from pathlib import Path

import native_first as native


def chunk(work, row, first, end, pipe):
    os.chdir(work / "node")
    data = (work / "corpus" / row["file"]).read_bytes()
    if sha256(data).hexdigest() != row["sha256"]:
        raise ValueError("Input mismatch")
    reader = native.Reader(work / "native/libexreader.dll")
    try:
        if reader.open(data) != row["pages"]:
            raise ValueError("Page count mismatch")
        parts = []
        for page in range(first, end):
            w, h, rgba = reader.render(page, 640, None)
            text = reader.text(page)
            parts.append((f"{page}:{w}:{h}:".encode() + sha256(rgba).digest(),
                          f"{page}:".encode() + sha256(text.encode()).digest(), text.count("\ufffd")))
        reader.close()
        pipe.send(parts)
    finally:
        reader.destroy()
        pipe.close()


def compare(work, report, baseline, output):
    from text_recovery import read_run
    work = work.resolve()
    old, run = read_run(baseline), read_run(report)
    header = json.loads(report.read_bytes().splitlines()[0])
    manifest = native.ROOT / "docs/validation/blind/manifest.json"
    for path in (manifest, work / "native/libexreader.dll", work / "node/build/pdfjs" / native.FONT):
        if native.digest(path) != header["files"][path.name]:
            raise ValueError(f"Changed input {path.name}")
    with output.open("x", encoding="utf8") as out:
        for row in json.loads(manifest.read_bytes())["documents"]:
            key = row["id"]
            if run[key].get("error") != "TimeoutError":
                continue
            pixels, strings = sha256(), sha256()
            replacements = 0
            for first in range(0, row["pages"], 128):
                end = min(first+128, row["pages"])
                receiver, sender = mp.Pipe(duplex=False)
                proc = mp.Process(target=chunk, args=(work, row, first, end, sender))
                proc.start()
                sender.close()
                try:
                    if not receiver.poll(native.TIMEOUT):
                        proc.terminate()
                        raise TimeoutError((key, first, end))
                    parts = receiver.recv()
                finally:
                    receiver.close()
                    proc.join()
                if proc.exitcode or len(parts) != end-first:
                    raise RuntimeError((key, first, end))
                for image, text, count in parts:
                    pixels.update(image)
                    strings.update(text)
                    replacements += count
            print(json.dumps(dict(id=key, diagnostic_only=True, pages=row["pages"], chunk_size=128,
                                  replacement=replacements, rgba=pixels.hexdigest(), text=strings.hexdigest(),
                                  same_rgba=old[key]["rgba"] == pixels.hexdigest(),
                                  same_text=old[key]["text"] == strings.hexdigest())), file=out, flush=True)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    for name in ("work", "report", "baseline", "output"):
        parser.add_argument(name, type=Path)
    compare(**vars(parser.parse_args()))
