#!/usr/bin/env bash
set -eu

for package in rake-zgx rake-zgx-hello portable-counter-zgx portable-widgets-zgx; do
    tree=$(cargo tree --manifest-path crates/rake-zgx/Cargo.toml -p "$package" \
        -e normal --locked --prefix none)

    if grep -E '^[^[:space:]]*gpui' <<<"$tree"; then
        echo "$package has a GPUI dependency" >&2
        exit 1
    fi
done
