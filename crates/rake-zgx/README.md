# rake-zgx

Experimental phase-one zgx desktop backend for Rake.

`rake-zgx` connects the renderer-independent `rake-core` router, command
transport, services and managed-work scheduler to zgx desktop windows. It does
not depend on GPUI, `rake-gpui` or the `rake-app` facade.

The public API is unstable. Applications provide a `ZgxRouteMount`, whose
fallible asynchronous preparation produces owned page data and whose synchronous
mount construction returns a declarative zgx `View`. `App` owns the zgx event
loop handoff, implements Rake's `WindowHost` contract, forwards user close
requests through guarded router close/quit decisions, and polls the router plus
optional local control server on a zgx-driven local executor.

## Lockfile isolation

This crate and `examples/zgx-hello` form a small Cargo workspace rooted at this
manifest. The shared lockfile is `crates/rake-zgx/Cargo.lock`.

They are deliberately excluded from the main workspace lockfile because zgx
0.1.3 depends on `zgx-taffy` and wgpu 29 while the main workspace already uses
other taffy/wgpu lines. Keeping the backend in the main lockfile would either
add a third wgpu line to every workspace resolution or force unrelated GPUI
dependency churn. zgx-desktop also has a Linux-only exact `blocking = 1.6.2`
dependency. Cargo resolves target-specific dependencies in the shared semver
universe, so `rake-core` now accepts `blocking` 1.6 or later. The main lockfile
continues to select blocking 1.7.0; this isolated zgx lockfile selects 1.6.2.

Use the manifest explicitly when building or testing:

```sh
cargo test --manifest-path crates/rake-zgx/Cargo.toml -p rake-zgx --locked
cargo run --manifest-path crates/rake-zgx/Cargo.toml -p rake-zgx-hello --locked
```

## Phase-one gaps

This is not feature parity with `rake-gpui`. Not yet implemented: `view!`
lowering for zgx, theme/widgets, menus/shortcuts, inspection, development reload
reattachment, zgx-dom/web support, window-state persistence, and native display
verification in CI.
