#!/usr/bin/env bash
# Sign only the manifest produced from the merged revision, never a PR artifact.
set -euo pipefail
umask 077
assets=${1:?release directory required}
public=${2:?Ed25519 public key required}
: "${CORANTO_UPDATE_SIGNING_KEY:?Missing release signing key}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
printf '%s\n' "$CORANTO_UPDATE_SIGNING_KEY" >"$tmp/key.pem"
unset CORANTO_UPDATE_SIGNING_KEY
openssl pkey -in "$tmp/key.pem" -pubout -outform DER -out "$tmp/key.der"
# Ed25519 SubjectPublicKeyInfo has a fixed 12-byte prefix.
actual=$(od -An -v -tx1 "$tmp/key.der" | tr -d ' \n')
[[ "$actual" == "302a300506032b6570032100$(cat "$public")" ]] || {
  echo "Update signing key does not match the desktop public key" >&2
  exit 1
}
(cd "$assets" && sha256sum --check --strict SHA256SUMS)
openssl pkeyutl -sign -rawin -inkey "$tmp/key.pem" -in "$assets/SHA256SUMS" -out "$tmp/signature"
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$tmp/key.der" \
  -in "$assets/SHA256SUMS" -sigfile "$tmp/signature"
install -m 644 "$tmp/signature" "$assets/SHA256SUMS.sig"
