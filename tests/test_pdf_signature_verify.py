#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline detached signature tests. The checked-in fixture contains no key material beyond the public cert."""
from base64 import b64decode
from collections import namedtuple
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

UNSIGNED, COVERAGE, UNSUPPORTED, MALFORMED, MISMATCH, INVALID, VALID = range(7)
FIXTURE = Path(__file__).parent / "fixtures/pdf-signature-cases.json"


Check = namedtuple("Check", "state digest_bits rsa_bits has_certificate pss certificate_sha256")


def run(runner, crypto):
    fixture = json.loads(FIXTURE.read_bytes())
    prefix, suffix = fixture["prefix"].encode(), fixture["suffix"].encode()
    cades = prefix.replace(b"adbe.pkcs7.detached", b"ETSI.CAdES.detached")

    def assemble(signed, left=prefix):
        return left + b"<" + signed.hex().ljust(2*fixture["capacity"], "0").encode() + b">" + suffix

    def test(pdf, state, index=0):
        raw = subprocess.check_output([runner, "--verify", str(index)], input=pdf, timeout=30)
        *numbers, fingerprint = raw.decode("ascii").split()
        out = Check(*map(int, numbers), bytes.fromhex(fingerprint))
        assert out.state == state, (index, out.state, state)
        return out

    vectors = {k: b64decode(v) for k,v in fixture["signatures"].items()}
    assert set(vectors) == {"sha256", "sha384", "sha512", "direct", "pss", "cades"}
    raw = vectors["sha256"]
    pdf = assemble(raw)
    assert not test(pdf, UNSIGNED, 1).has_certificate
    assert not test(pdf+b"\n", COVERAGE).has_certificate
    test(pdf.replace(b"/ByteRange [0", b"/ByteRange [1"), COVERAGE)
    test(pdf.replace(b"/ByteRange", b"/NotARange"), COVERAGE)
    test(pdf.replace(b"adbe.pkcs7.detached", b"adbe.pkcs7.unknown_"), UNSUPPORTED)
    if not crypto:
        assert not test(pdf, UNSUPPORTED).has_certificate
        return
    for name, signature in vectors.items():
        left = cades if name == "cades" else prefix
        complete = assemble(signature, left)
        decision = test(complete, VALID)
        expected = {"sha384": 384, "sha512": 512}.get(name, 256)
        assert decision.digest_bits == expected and decision.rsa_bits == 2048, name
        assert decision.has_certificate and decision.pss == (name == "pss"), name
        assert bytes(decision.certificate_sha256).hex() == fixture["certificateSha256"], name
        # Change both a protected page instruction and the last signature octet separately.
        test(complete.replace(b"0 0 1 rg", b"1 0 0 rg"), INVALID if name == "direct" else MISMATCH)
        test(assemble(signature[:-1]+bytes([signature[-1]^1]), left), INVALID)
        test(assemble(signature+b"\1", left), MALFORMED)
    test(assemble(raw, cades), UNSUPPORTED)
    test(assemble(bytes.fromhex("30800000")), MALFORMED)
    test(assemble(raw[:24]), MALFORMED)
    version = bytes.fromhex("020101310f")
    assert raw.count(version) == 1
    test(assemble(raw.replace(version, bytes.fromhex("020100310f"))), MALFORMED)
    test(assemble(raw.replace(version, bytes.fromhex("020103310f"))), UNSUPPORTED)
    test(assemble(b"\x30\x84\xff\xff\xff\xff"), MALFORMED)
    # Signed attributes must identify the payload. A different attribute carrying
    # the same digest cannot replace messageDigest.
    oid = bytes.fromhex("06092a864886f70d010904")
    assert raw.count(oid) == 1
    test(assemble(raw.replace(oid, oid[:-1]+b"\x03")), MALFORMED)
    digest = sha256(prefix + suffix).digest()
    assert raw.count(digest) == 1
    test(assemble(raw.replace(digest, bytes(32))), MISMATCH)
    cert_id = bytes.fromhex(fixture["certificateSha256"])
    assert vectors["cades"].count(cert_id) == 1
    test(assemble(vectors["cades"].replace(cert_id, bytes(32)), cades), INVALID)
    salt = bytes.fromhex("a203020120")
    assert vectors["pss"].count(salt) == 1
    test(assemble(vectors["pss"].replace(salt, salt[:-1]+b"\x1f")), INVALID)
    print("Verified six detached CMS vectors and failure classifications")


def trust(runner, crypto):
    fixture = json.loads(FIXTURE.with_name("pdf-trust-cases.json").read_bytes())
    material = {k: b64decode(v) for k, v in fixture["public"].items()}
    default = ("rootList", "issuerList")
    instant = "20261213000000Z"
    time = "20260501230046.125Z"

    def decision(key="document", roots=("root",), lists=default, at=instant, change=False, signature=False):
        prefix = fixture["timestampPrefix" if key.startswith("stamp") else "prefix"]
        if change:
            prefix = prefix.replace("0 0 1 rg", "1 0 0 rg")
        data = bytearray(b64decode(fixture["signatures"][key]))
        if signature:
            data[-1] ^= 1
        pdf = prefix + "<" + data.hex().ljust(2*fixture["capacity"], "0") + ">" + fixture["suffix"]

        def bundle(items):
            return "".join(material[x].hex() for x in items)

        check = subprocess.check_output([runner, "--report", bundle(roots), bundle(lists), at],
                                        input=pdf.encode(), timeout=30).decode().split()
        return None if check == ["argument"] else (*map(int, check[:-1]), check[-1])

    if not crypto:
        assert decision()[0] == decision("stamp")[0] == UNSUPPORTED
        return
    valid = (VALID, 384, 384, 0, 1, 3, 2, "-")
    assert decision() == valid, decision()
    assert decision(roots=("other", "root")) == valid
    assert decision(at="") == (VALID, 384, 384, 0, 0, 0, 0, "-")
    for key, curve in (("p256", 256), ("p521", 521)):
        assert decision(key) == (VALID, 384, curve, *valid[3:])
    assert decision("stamp") == (VALID, 512, 384, 256, 1, 3, 2, time), decision("stamp")
    assert decision("stamp", at="") == (VALID, 512, 384, 256, 0, 0, 0, time)
    assert decision("stamp", lists=("rootList", "revokedTime"))[6] == 3
    assert decision("stamp", at="20260501230046Z")[4:7] == (4, 3, 1)
    assert decision("stamp", at="20260501230047Z")[4:7] == (1, 3, 2)
    for key in ("stampWeakUsage", "stampWrongUsage", "stampWrongCert", "stampExpired"):
        fail = decision(key)
        assert fail[0] == INVALID and fail[4:] == (0, 0, 0, "-"), (key, fail)
    for key in ("document", "stamp"):
        changed = decision(key, change=True)
        assert changed[0] == MISMATCH and changed[4:] == (0, 0, 0, "-"), key
        assert decision(key, signature=True)[0] == INVALID
    for opts, expected in ((dict(roots=("other",)), 2), (dict(key="noIssuer"), 2),
                           (dict(at="20310101000000Z"), 3), (dict(at="20240229000000Z"), 4),
                           (dict(key="wrongUsage"), 5)):
        out = decision(**opts)
        assert (out[0], out[4], out[6]) == (VALID, expected, 1), (opts, out)
    for lists in ((), ("rootList",), ("issuerList",), (*default, "issuerList"), ("rootList", "future"),
                  ("rootList", "unverified"), ("rootList", "stale")):
        out = decision(lists=lists, at="20270101000000Z" if "stale" in lists else instant)
        assert out[4:7] == (1, 3, 1), (lists, out)
    for lists in (("rootList", "revoked"), ("revokedIssuer", "issuerList")):
        assert decision(lists=lists)[4:7] == (1, 3, 3), lists
    for root in ((), ("leaf",), ("issuerList",)):
        assert decision(roots=root) is None, root
    for invalid in ("20260229000000Z", "20260431000000Z", "20260101240000Z", "20260101000000X"):
        assert decision(at=invalid) is None
    print("Verified EC document signatures, timestamps, explicit roots and CRL status")


if __name__ == "__main__":
    enabled = "--no-crypto" not in sys.argv[2:]
    run(sys.argv[1], enabled)
    trust(sys.argv[1], enabled)
