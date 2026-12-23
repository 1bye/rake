#!/usr/bin/env bash
set -eu

check_tree() {
    local tree
    tree=$(cargo tree -p rake-core -e normal --locked --prefix none "$@")

    if grep -E '^[^[:space:]]*gpui' <<<"$tree"; then
        echo "rake-core has a GPUI dependency (${*:-native})" >&2
        return 1
    fi
}

check_tree
check_tree --target wasm32-unknown-unknown

# The web-crash example uses the facade's default features and dev-dependencies.
# Skip host build dependencies and proc macros, which can use native crates.
for package in rake-core rake-app; do
    tree=$(cargo tree -p "$package" -e normal,dev,no-proc-macro --locked \
        --prefix none --target wasm32-unknown-unknown)
    if grep -E '^errno v' <<<"$tree"; then
        echo "$package has an errno dependency (wasm32-unknown-unknown)" >&2
        exit 1
    fi
done

# rake-reactive, rake-view-core, the conformance suite and the record test backend
# are renderer-neutral: neither GPUI nor zgx may appear in their dependency graphs.
for package in rake-reactive rake-theme rake-view-core rake-view-conformance rake-record-backend rake-ui-core; do
    for target in "" "--target wasm32-unknown-unknown"; do
        tree=$(cargo tree -p "$package" -e normal --locked --prefix none $target)
        if grep -Ei '^[^[:space:]]*(gpui|zgx)' <<<"$tree"; then
            echo "$package has a renderer dependency (${target:-native})" >&2
            exit 1
        fi
    done
done
