#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Generate public, test-only ECDSA and timestamp vectors.

Optional regeneration needs cryptography, asn1crypto and OpenSSL 3. Each
invocation uses new ephemeral keys. The offline test suite needs none of them.
"""
import argparse
from base64 import b64encode
from datetime import datetime, timezone
from hashlib import sha256, sha512
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from asn1crypto import cms, tsp, x509 as asn
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import pkcs7

from generate_pdf_signatures import template

DER, PEM = serialization.Encoding.DER, serialization.Encoding.PEM
TIME = x509.oid.ExtendedKeyUsageOID.TIME_STAMPING
DOC = x509.ObjectIdentifier("1.3.6.1.5.5.7.3.36")


def date(year):
    return datetime(year, 1, 1, tzinfo=timezone.utc)


def issue(label, serial, parent=None, *, ca=False, usage=None, critical=True, curve=ec.SECP384R1):
    key = ec.generate_private_key(curve())
    name = x509.Name([x509.NameAttribute(x509.oid.NameOID.COMMON_NAME, "EXReader Test "+label)])
    signer = parent[0] if parent else key
    builder = (x509.CertificateBuilder().subject_name(name).issuer_name(parent[1].subject if parent else name)
               .serial_number(serial).public_key(key.public_key())
               .not_valid_before(date(2025)).not_valid_after(date(2030))
               .add_extension(x509.BasicConstraints(ca, None), critical=True)
               .add_extension(x509.KeyUsage(not ca, False, False, False, False, ca, ca, False, False), critical=True))
    if usage:
        builder = builder.add_extension(x509.ExtendedKeyUsage([usage]), critical)
    return key, builder.sign(signer, hashes.SHA384())


def revocations(issuer, revoked=None, start=2026, end=2028, signer=None):
    builder = (x509.CertificateRevocationListBuilder().issuer_name(issuer[1].subject)
               .last_update(date(start)).next_update(date(end)))
    if revoked:
        item = x509.RevokedCertificateBuilder().serial_number(revoked[1].serial_number).revocation_date(date(2026))
        builder = builder.add_revoked_certificate(item.build())
    return builder.sign((signer or issuer)[0], hashes.SHA384()).public_bytes(DER)


def timestamp(data, identity, intermediate, *, binding=True, year=2026):
    key, leaf = identity
    cert = asn.Certificate.load(leaf.public_bytes(DER))
    info = tsp.TSTInfo({
        "version": "v1", "policy": "1.2.3.4.5",
        "message_imprint": {"hash_algorithm": {"algorithm": "sha256"}, "hashed_message": sha256(data).digest()},
        "serial_number": 101, "gen_time": datetime(year, 5, 1, 23, 0, 46, 125000, tzinfo=timezone.utc),
        "accuracy": {"seconds": 1, "millis": 42}, "ordering": True, "nonce": 34242,
        "tsa": asn.GeneralName(name="directory_name", value=cert.subject)
    })
    attrs = cms.CMSAttributes([
        {"type": "content_type", "values": ["tst_info"]},
        {"type": "message_digest", "values": [sha512(info.dump()).digest()]},
        {"type": "signing_certificate_v2",
         "values": [{"certs": [{"cert_hash": sha256(cert.dump()).digest() if binding else bytes(32)}]}]},
    ])
    signature = key.sign(attrs.dump(), ec.ECDSA(hashes.SHA512()))
    signer = {"version": "v1", "sid": {"issuer_and_serial_number":
              {"issuer": cert.issuer, "serial_number": cert.serial_number}},
              "digest_algorithm": {"algorithm": "sha512"}, "signed_attrs": attrs,
              "signature_algorithm": {"algorithm": "sha512_ecdsa"}, "signature": signature}
    body = cms.SignedData({
        "version": "v3", "digest_algorithms": [{"algorithm": "sha512"}],
        "encap_content_info": {"content_type": "tst_info", "content": info},
        "certificates": [cert, asn.Certificate.load(intermediate[1].public_bytes(DER))],
        "signer_infos": [signer],
    })
    return cms.ContentInfo({"content_type": "signed_data", "content": body}).dump()


def generate(openssl):
    root = issue("Root", 1, ca=True)
    other = issue("Other", 2, ca=True)
    intermediate = issue("Issuer", 3, root, ca=True)
    doc = issue("Document", 4, intermediate, usage=DOC)
    tsa = issue("Time", 5, intermediate, usage=TIME)
    noncritical = issue("Advisory", 6, intermediate, usage=TIME, critical=False)
    fixture = template(3072)
    timestamp_prefix = fixture["prefix"].replace("adbe.pkcs7.detached", "ETSI.RFC3161".ljust(19))
    assert len(timestamp_prefix) == len(fixture["prefix"])
    payload = (fixture["prefix"]+fixture["suffix"]).encode()
    stamped = (timestamp_prefix+fixture["suffix"]).encode()

    def detached(identity, add_issuer=True):
        builder = (pkcs7.PKCS7SignatureBuilder().set_data(payload)
                   .add_signer(identity[1], identity[0], hashes.SHA384()).add_certificate(root[1]))
        if add_issuer:
            builder = builder.add_certificate(intermediate[1])
        return builder.sign(DER, [pkcs7.PKCS7Options.Binary, pkcs7.PKCS7Options.DetachedSignature])

    cases = {
        "document": detached(doc), "noIssuer": detached(doc, False),
        "wrongUsage": detached(tsa),
        "p256": detached(issue("Small", 7, intermediate, curve=ec.SECP256R1)),
        "p521": detached(issue("Large", 8, intermediate, curve=ec.SECP521R1)),
        "stamp": timestamp(stamped, tsa, intermediate),
        "stampWeakUsage": timestamp(stamped, noncritical, intermediate),
        "stampWrongUsage": timestamp(stamped, doc, intermediate),
        "stampWrongCert": timestamp(stamped, tsa, intermediate, binding=False),
        "stampExpired": timestamp(stamped, tsa, intermediate, year=2031),
    }
    assert max(map(len, cases.values())) <= fixture["capacity"]
    # Cross-check positive paths and the PDF imprint with a second implementation.
    with TemporaryDirectory() as tmp:
        ca, data, token = [Path(tmp)/name for name in ("root.pem", "data.bin", "token.der")]
        ca.write_bytes(root[1].public_bytes(PEM))
        data.write_bytes(payload)
        verify_at = ["-attime", str(int(date(2027).timestamp())), "-CAfile", ca]
        for name in ("document", "p256", "p521"):
            result = subprocess.run([openssl, "cms", "-verify", "-binary", "-inform", "DER",
                                     "-purpose", "any", *verify_at, "-content", data],
                                    input=cases[name], check=True, stdout=subprocess.PIPE)
            assert result.stdout == payload
        data.write_bytes(stamped)
        token.write_bytes(cases["stamp"])
        subprocess.run([openssl, "ts", "-verify", "-token_in", "-data", data, "-in", token, *verify_at], check=True)

    public = {
        "root": root[1].public_bytes(DER), "other": other[1].public_bytes(DER),
        "leaf": doc[1].public_bytes(DER), "rootList": revocations(root),
        "issuerList": revocations(intermediate), "revoked": revocations(intermediate, doc),
        "revokedIssuer": revocations(root, intermediate), "revokedTime": revocations(intermediate, tsa),
        "stale": revocations(intermediate, end=2027), "future": revocations(intermediate, start=2027),
        "unverified": revocations(intermediate, signer=other),
    }

    def encode(items):
        return {k: b64encode(v).decode() for k, v in items.items()}

    return {**fixture, "timestampPrefix": timestamp_prefix, "signatures": encode(cases), "public": encode(public)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openssl", default="openssl")
    args = parser.parse_args()
    path = Path(__file__).resolve().parents[1]/"tests/fixtures/pdf-trust-cases.json"
    path.write_bytes((json.dumps(generate(args.openssl), indent=2)+"\n").encode())
