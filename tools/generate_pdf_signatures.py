#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Regenerate synthetic public CMS vectors with an ephemeral test-only key.

This optional step needs cryptography and OpenSSL 3. The SDK and tests only use the public
fixture. Each regeneration creates a new key and certificate, so hashes change.
"""
import argparse
import base64
from datetime import datetime, timezone
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.hazmat.primitives.serialization import pkcs7


def template():
    capacity = 2048
    gap = "<"+"0"*(capacity*2)+">"
    placeholder = "0000000000 0000000000 0000000000"
    paint = "0 0 1 rg 1 1 6 6 re f"
    objects = ["<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 7 0 R] >> >>",
               "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
               "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 8 8] /Contents 4 0 R >>",
               f"<< /Length {len(paint)} >>\nstream\n{paint}\nendstream",
               "<< /FT /Sig /T (Approval) /V 6 0 R >>",
               "<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached "
               f"/ByteRange [0 {placeholder}] /Contents {gap} >>",
               "<< /FT /Sig /T (Unsigned) >>"]
    pdf = "%PDF-1.7\n"
    locations = ["0000000000 65535 f \n"]
    for i, item in enumerate(objects, 1):
        locations.append(f"{len(pdf):010d} 00000 n \n")
        pdf += f"{i} 0 obj\n{item}\nendobj\n"
    start = len(pdf)
    pdf += "xref\n0 8\n"+"".join(locations)
    pdf += f"trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    begin = pdf.index(gap)
    end = begin+len(gap)
    pdf = pdf.replace(placeholder, f"{begin:010d} {end:010d} {len(pdf)-end:010d}", 1)
    return dict(prefix=pdf[:begin], suffix=pdf[end:], capacity=capacity)


def generate(openssl):
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "EXReader synthetic test")])
    cert = (x509.CertificateBuilder().subject_name(subject).issuer_name(subject).public_key(key.public_key())
            .serial_number(101).not_valid_before(datetime(2025, 1, 1, tzinfo=timezone.utc))
            .not_valid_after(datetime(2035, 1, 1, tzinfo=timezone.utc)).sign(key, hashes.SHA256()))
    fixture = template()
    fixture["certificateSha256"] = cert.fingerprint(hashes.SHA256()).hex()
    data = (fixture["prefix"]+fixture["suffix"]).encode()
    vectors = {}
    for name, digest in (("sha256", hashes.SHA256()), ("sha384", hashes.SHA384()), ("sha512", hashes.SHA512()),
                         ("direct", hashes.SHA256()), ("pss", hashes.SHA256())):
        opts = pkcs7.PKCS7Options
        scheme = padding.PSS(mgf=padding.MGF1(digest), salt_length=digest.digest_size) if name == "pss" else None
        signature = (pkcs7.PKCS7SignatureBuilder().set_data(data)
                     .add_signer(cert, key, digest, rsa_padding=scheme)
                     .sign(serialization.Encoding.DER, [opts.DetachedSignature, opts.Binary,
                            opts.NoAttributes if name == "direct" else opts.NoCapabilities]))
        if len(signature) > fixture["capacity"]:
            raise ValueError("Insufficient placeholder")
        vectors[name] = base64.b64encode(signature).decode()
    # The temporary signing key is generated only for this example. Export
    # just the certificate fingerprint and the detached signatures.
    with TemporaryDirectory() as temp:
        public, payload = Path(temp)/"public.pem", Path(temp)/"payload.bin"
        public.write_bytes(cert.public_bytes(serialization.Encoding.PEM))
        cades = data.replace(b"adbe.pkcs7.detached", b"ETSI.CAdES.detached")
        assert len(data) == len(cades)
        payload.write_bytes(cades)
        key_data = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                     serialization.NoEncryption())
        private = Path(temp)/"synthetic.pem"
        private.write_bytes(key_data)
        signed = subprocess.run([openssl, "cms", "-sign", "-binary", "-nosmimecap", "-md", "sha256",
                                 "-cades", "-in", payload, "-signer", public, "-inkey", private,
                                 "-outform", "DER"], check=True, stdout=subprocess.PIPE)
        private.unlink()
        vectors["cades"] = base64.b64encode(signed.stdout).decode()
        for name, b64 in vectors.items():
            value = base64.b64decode(b64)
            assert len(value) <= fixture["capacity"]
            expected = cades if name == "cades" else data
            payload.write_bytes(expected)
            checked = subprocess.run([openssl, "cms", "-verify", "-binary", "-noverify", "-inform", "DER",
                                      "-content", payload], input=value, check=True, stdout=subprocess.PIPE)
            if checked.stdout != expected:
                raise ValueError("Unexpected detached content " + name)
    return {**fixture, "signatures": vectors}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--openssl", default="openssl")
    args = parser.parse_args()
    args.out.write_bytes((json.dumps(generate(args.openssl), indent=2)+"\n").encode())
