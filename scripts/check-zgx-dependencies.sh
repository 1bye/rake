#!/usr/bin/env bash
set -eu

for package in rake-zgx rake-zgx-macros rake-zgx-hello; do
    tree=$(cargo tree --manifest-path crates/rake-zgx/Cargo.toml -p "$package" \
        -e normal --locked --prefix none)

    if grep -E '^[^[:space:]]*gpui' <<<"$tree"; then
        echo "$package has a GPUI dependency" >&2
        exit 1
    fi
done
