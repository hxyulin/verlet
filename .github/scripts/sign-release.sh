#!/bin/sh
# Read the Ed25519 private key from stdin. Only the verified signature is published.
set -eu

public_key=${1:?pass the trusted public key path}
openssl pkeyutl -sign -rawin -inkey /dev/stdin -in SHA256SUMS -out SHA256SUMS.sig
openssl pkeyutl -verify -rawin -pubin -inkey "$public_key" -in SHA256SUMS -sigfile SHA256SUMS.sig
