# GPUI Pre 0.3.11

This is the Apache-2.0 crates.io release of `gpui-pre` 0.3.11 with presentation layers added.
Examples and benches are omitted from the vendored copy.

The local changes are:

- `src/presentation.rs`: the `presentation_layer` element and
  `Window::{set_presentation_transform, presentation_transform}`.
- `src/scene.rs`: presentation markers in paint operations and scene composition.
- `src/window.rs`: storing the transforms and presenting the composed scene.
- `src/app/test_context.rs`: a frame-request helper for tests.
- `tests/presentation.rs`: behavior coverage.

Changing a transform presents the last painted scene again and skips render, layout, prepaint and
paint. GPUI holds no animation state: Rake's `motion` module steps its springs from
`Window::on_next_frame`, which requests frames without dirtying the window. Offsets snap to whole
device pixels. Hit testing stays at the laid-out position, and opacity applies per primitive rather
than to a flattened group. Surfaces move but do not fade.

Run the coverage from this directory with
`cargo test --features test-support --test presentation`.
