#!/bin/bash
# SPDX-License-Identifier: MIT
# Reject credential-like content before uploading build artifacts.
set -euo pipefail

for directory in "$@"; do
  [ -d "$directory" ] || continue
  found="$(find "$directory" -type f \( \
    -name '*.p12' -o -name '*.pfx' -o -name '*.pem' -o -name '*.key' \
    -o -name '*.jks' -o -name '*.keystore' -o -name '*.mobileprovision' \
    -o -name '*.provisionprofile' -o -name 'id_rsa*' -o -name 'id_ed25519*' \
    -o -name '.env' -o -name '.env.*' \) -print -quit)"
  if [ -n "$found" ]; then
    echo "Refusing to upload credential-like file: $found" >&2
    exit 1
  fi
done
echo "Artifact safety scan passed (no keys, profiles, keystores or env files)."
