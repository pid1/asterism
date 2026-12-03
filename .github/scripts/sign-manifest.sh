#!/usr/bin/env bash
# Signs an update manifest body with the Ed25519 private key in the
# OTA_SIGNING_KEY environment variable (PEM, as `openssl genpkey -algorithm
# ed25519` writes it), checks the signature against the expected public key,
# and writes the manifest (body + signature).
#
#   OTA_SIGNING_KEY=... sign-manifest.sh BODY PUBLIC_KEY.pem OUT_MANIFEST
#
# Only OpenSSL and coreutils run while the key is on disk. The key is never
# echoed (no `set -x`), lives in a mode-600 temporary file for the one
# `openssl` call, and is removed on every exit path. Fails closed: no key, a
# key that does not match PUBLIC_KEY, or a signature that does not verify
# all exit non-zero.
set -euo pipefail
umask 077

if [ $# -ne 3 ]; then
  echo "usage: OTA_SIGNING_KEY=... $0 BODY PUBLIC_KEY.pem OUT_MANIFEST" >&2
  exit 2
fi
body=$1 public=$2 out=$3

if [ -z "${OTA_SIGNING_KEY:-}" ]; then
  echo "::error::OTA_SIGNING_KEY is empty: the release-signing environment has no signing key. Refusing to publish unsigned updates (docs/development.md, \"Release signing\")." >&2
  exit 1
fi
if [ "$(wc -c < "$body")" -ne 120 ]; then
  echo "::error::$body is not a 120-byte manifest body" >&2
  exit 1
fi

work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ota-sign.XXXXXX")
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$OTA_SIGNING_KEY" > "$work/key.pem"
unset OTA_SIGNING_KEY

openssl pkeyutl -sign -rawin -inkey "$work/key.pem" -in "$body" -out "$work/sig.bin"
rm -f "$work/key.pem"

if [ "$(wc -c < "$work/sig.bin")" -ne 64 ]; then
  echo "::error::the key did not produce an Ed25519 signature (is it an Ed25519 key?)" >&2
  exit 1
fi
# Proves the secret is the private half of the public key the image embeds.
openssl pkeyutl -verify -rawin -pubin -inkey "$public" -in "$body" -sigfile "$work/sig.bin" >/dev/null
cat "$body" "$work/sig.bin" > "$out"
echo "signed $out with the key for $public"
