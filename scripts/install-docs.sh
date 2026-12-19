#!/usr/bin/env sh
set -eu

archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
install_tool() {
    curl -fsSL --retry 3 "$1" -o "$archive"
    printf '%s  %s\n' "$2" "$archive" | sha256sum -c -
    tar -xzf "$archive" "$3"
}

install_tool https://github.com/rust-lang/mdBook/releases/download/v0.5.4/mdbook-v0.5.4-x86_64-unknown-linux-gnu.tar.gz \
    3f28de05dafca9d0f2eab99c662116b0e37b89b1d96a08f8f430b9eeae958cd7 mdbook
install_tool https://github.com/badboy/mdbook-mermaid/releases/download/v0.17.1/mdbook-mermaid-v0.17.1-x86_64-unknown-linux-gnu.tar.gz \
    9afcfa5b8463afe606d48595a7ae338564302903e626ea5b6edb8007d29393a5 mdbook-mermaid
