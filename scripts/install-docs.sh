#!/usr/bin/env sh
set -eu

archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
curl -fsSL --retry 3 https://github.com/rust-lang/mdBook/releases/download/v0.5.4/mdbook-v0.5.4-x86_64-unknown-linux-gnu.tar.gz -o "$archive"
printf '%s  %s\n' 3f28de05dafca9d0f2eab99c662116b0e37b89b1d96a08f8f430b9eeae958cd7 "$archive" | sha256sum -c -
tar -xzf "$archive" mdbook
