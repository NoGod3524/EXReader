#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify the 12 published Signet examples. Only test the bytes of each signed revision."""
import argparse
import ctypes as c
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from urllib.request import urlopen

from wild_catalog import Decision
from wild_forms import ROOT, require

COMMIT = "5a2f9dd4fc2f181967f9a6009028ae5d0a7f9180"
SOURCE = f"https://raw.githubusercontent.com/lsnepomuceno/signet-pdf/{COMMIT}/samples/"
INPUTS = {
    "certified.pdf": "b815a123ac80b1eb7b1a334507dbac0f2a479d37dfcf8f7ea9802ede6b264cd2",
    "legacy.pdf": "d42c9752348a4c3e5508b3537a7ad84c3f53cf39955374b13c01e8ffd29bdbb6",
    "object-stream.pdf": "410ea077acfee226422c2bb0922d0a6c8bc3a5318ee3b3c16d28a01a2e9b590c",
    "pades-b-b.pdf": "cddf2c266dacc0ef004608be9f41e908d636221db8bc5de1cca620fdbb9ec4a2",
    "pades-b-lt.pdf": "ceb4ed0b25fbffad7f0f0afc32b90d6ffbf5fc3ce16f1892a4e3a50b88cda4d4",
    "pades-b-lta.pdf": "d6749728e31f6fbd7d2d08b0c1f2212d748ef563c01d4e6515ea6bae2050aee9",
    "pades-b-t.pdf": "64afcc822b77352be36b316f60f04d3476f7de02ea636d95228a21c67b899c26",
    "signed-into-fields.pdf": "ec4d97ab2772ee34546c700245e6f2d0adb5f96e2e09164788af024fff3fbc05",
    "six-signatures.pdf": "9f6ce69a244d0a806a9f2ce7d6b1cb12e2e0071c8d46fedd07d6a21a9f0bbf9c",
    "tagged.pdf": "d7e5c11941220a853676ed7d2b7850299a82ccc16cfd2e3028a6fdf0c8ed6d15",
    "two-seals.pdf": "069a7f8f4cde1a517ff22c081dc8704ec5df0b4c6ba47a7fd1ce78d7775cd17f",
    "xref-stream.pdf": "75396552b84fd630addf26786c4a539a37838e1832c4d4c6e5f65986f7aefbf9"
}
PROFILES = ("/adbe.pkcs7.detached", "/ETSI.CAdES.detached")
STATES = ("unsigned", "incomplete-coverage", "unsupported", "malformed", "digest-mismatch",
          "invalid-signature", "valid")


class Field(c.Structure):
    _fields_ = [("strings", c.c_void_p*7), ("page", c.c_size_t), ("bounds", c.c_double*4),
                ("ranges", c.c_uint64*4), ("size", c.c_size_t), ("has", c.c_int), ("covers", c.c_int)]


class Report(c.Structure):
    _fields_ = [("integrity", Decision), ("ec", c.c_uint), ("imprint", c.c_uint), ("depth", c.c_uint),
                ("chain", c.c_int), ("revocation", c.c_int), ("utc", c.c_char*32)]


def native(library):
    dll = c.CDLL(str(library.resolve()))
    read, release, verify = dll.exr_pdf_signatures_read, dll.exr_pdf_signatures_free, dll.exr_pdf_signature_verify_ex
    fields, size = c.POINTER(Field), c.c_size_t
    read.argtypes = [c.c_char_p, size, c.POINTER(fields), c.POINTER(size), c.c_void_p]
    release.argtypes = [fields, size]
    release.restype = None
    verify.argtypes = [c.c_char_p, size, size, c.c_void_p, c.POINTER(Report), c.c_void_p]

    def inspect(data):
        ptr, count, results = fields(), size(), {}
        require(read(data, len(data), c.byref(ptr), c.byref(count), None) == 0, "Signature snapshot failed")
        try:
            for i in range(count.value):
                if not ptr[i].has:
                    continue
                report = Report()
                require(verify(data, len(data), i, None, c.byref(report), None) == 0, "No signature decision")
                decision = report.integrity
                require(not report.chain and not report.revocation, "Unexpected implicit trust")
                key = tuple(ptr[i].ranges)
                require(key not in results and bool(ptr[i].covers) == (sum(key[2:]) == len(data)), "Coverage")
                if decision.state == 6:
                    if c.string_at(ptr[i].strings[2]) == b"ETSI.RFC3161":
                        require(decision.cert and decision.digest == 512 and not decision.bits and
                                report.ec == 384 and report.imprint == 256 and report.utc == b"20260902025421Z",
                                "Unexpected timestamp signer")
                    else:
                        require(decision.cert and decision.digest == 256 and decision.bits == 2048, "Unexpected signer")
                require(0 <= decision.state < len(STATES), "Unknown verification state")
                results[key] = STATES[decision.state]
        finally:
            release(ptr, count)
        return results

    return inspect


def read_input(work, name, download):
    path = work/name
    if not path.exists() and download:
        with urlopen(SOURCE+name, timeout=45) as stream:
            data = stream.read(1024*1024+1)
        require(sha256(data).hexdigest() == INPUTS[name], name+" changed upstream")
        with path.open("xb") as output:
            output.write(data)
    data = path.read_bytes()
    require(sha256(data).hexdigest() == INPUTS[name], name+" input changed")
    return data


def measure(args):
    import pypdf
    inspect = native(args.library)
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    version = subprocess.check_output([args.openssl, "version"], text=True).strip()
    documents = []
    for name, digest in INPUTS.items():
        data = read_input(work, name, args.download)
        current, cases = inspect(data), []
        with pypdf.PdfReader(BytesIO(data)) as reader:
            fields = [field["/V"] for field in reader.get_fields().values()
                      if field.get("/FT") == "/Sig" and field.get("/V")]
            require(len(fields) == len(current), name+" field count")
            for field in fields:
                key, profile = tuple(field["/ByteRange"]), str(field["/SubFilter"])
                zero, left, right, size = key
                end = right+size
                case = dict(byte_range=list(key), profile=profile, current=current[key])
                cases.append(case)
                timestamp = profile == "/ETSI.RFC3161"
                require((timestamp or profile in PROFILES) and zero == 0 and 0 < left < right < end <= len(data), name)
                # The archive can have a different field order. Match ByteRange
                # in the actual prior PDF, never just a field index or name.
                revision = data[:end]
                case["revision"] = inspect(revision)[key]
                require(revision.startswith(b"%PDF-1."), name)
                changed = revision[:7]+(b"6" if revision[7:8] == b"5" else b"5")+revision[8:]
                case["changed"] = inspect(changed)[key]
                cms = bytes.fromhex(data[left+1:right-1].decode("ascii"))
                if timestamp:
                    # Verify the encapsulated content independently, then compare
                    # this pinned TSTInfo's SHA-256 messageImprint with both PDFs.
                    tst = subprocess.check_output([args.openssl, "cms", "-verify", "-binary", "-inform", "DER",
                                                   "-noverify"], input=cms, timeout=30)
                    header = bytes.fromhex("3082017602010106042a030401302f300b06096086480165030402010420")
                    require(tst.startswith(header) and b"20260902025421Z" in tst, name+" timestamp structure")
                    imprint = tst[len(header):len(header)+32]
                    for sample, valid in ((revision, True), (changed, False)):
                        require((sha256(sample[:left]+sample[right:]).digest() == imprint) == valid,
                                name+" signed message imprint")
                    case.update(timestamp_utc="20260902025421Z", ec_bits=384, imprint_bits=256, digest_bits=512)
                    continue
                with TemporaryDirectory(dir=work) as folder:
                    payload = Path(folder)/"detached.bin"
                    for sample, valid in ((revision, True), (changed, False)):
                        payload.write_bytes(sample[:left]+sample[right:])
                        result = subprocess.run([args.openssl, "cms", "-verify", "-binary", "-inform", "DER",
                                                 "-content", payload, "-noverify"],
                                                input=cms, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, timeout=30)
                        require(result.returncode == (0 if valid else 4), name+" OpenSSL mismatch")
        documents.append(dict(name=name, sha256=digest, size=len(data), signatures=cases))
    subprocess.run(["node", Path(__file__).with_suffix(".mjs"), work],
                   input=json.dumps(documents).encode(), check=True, timeout=120)
    return dict(schema=2, commit=COMMIT, openssl=version, pypdf=pypdf.__version__, documents=documents,
                native_sha256=sha256(args.library.read_bytes()).hexdigest(),
                wasm_sha256=sha256((ROOT/"wasm/exreader.wasm").read_bytes()).hexdigest())


def check(report):
    require(report["schema"] in (1, 2) and report["commit"] == COMMIT, "Wrong study")
    require([d["name"] for d in report["documents"]] == list(INPUTS), "Incomplete sample")
    for key in ("native_sha256", "wasm_sha256"):
        require(len(bytes.fromhex(report[key])) == 32, "Invalid build digest")
    current = earlier = timestamps = 0
    for doc in report["documents"]:
        name = doc["name"]
        require(doc["sha256"] == INPUTS[name] and doc["signatures"], name)
        ends = set()
        for item in doc["signatures"]:
            zero, a, b, c = item["byte_range"]
            end = b+c
            require(zero == 0 and 0 < a < b < end <= doc["size"] and end not in ends, name+" range")
            ends.add(end)
            if item["profile"] == "/ETSI.RFC3161":
                require(end == doc["size"], name+" timestamp coverage")
                if report["schema"] == 1:
                    require(item["current"] == "unsupported", name+" historical timestamp")
                else:
                    require(item["current"] == item["revision"] == "valid" and item["changed"] == "digest-mismatch"
                            and item["timestamp_utc"] == "20260902025421Z" and item["imprint_bits"] == 256
                            and item["ec_bits"] == 384 and item["digest_bits"] == 512, name+" timestamp")
                timestamps += 1
                continue
            require(item["profile"] in PROFILES and item["revision"] == "valid" and
                    item["changed"] == "digest-mismatch", name+" detached CMS")
            if end == doc["size"]:
                require(item["current"] == "valid", name+" current")
                current += 1
            else:
                require(item["current"] == "incomplete-coverage", name+" prior")
                earlier += 1
    return dict(documents=len(INPUTS), current=current, earlier=earlier, timestamps=timestamps)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", type=Path)
    parser.add_argument("--library", type=Path)
    parser.add_argument("--work", type=Path, default=ROOT/"build/wild/signed")
    parser.add_argument("--download", action="store_true", help="Fetch missing pinned public examples")
    parser.add_argument("--openssl", default="openssl")
    parser.add_argument("--out", type=Path, default=ROOT/"build/wild/signed.json")
    args = parser.parse_args()
    if args.check:
        print(check(json.loads(args.check.read_bytes())))
    elif args.library:
        evidence = measure(args)
        print(check(evidence))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_bytes((json.dumps(evidence, indent=2)+"\n").encode())
    else:
        parser.error("Pass --library or --check")
