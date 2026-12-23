//! Covers: public view! diagnostics and offending-token source spans.
//! Real: Rust compiler, facade resolution, macro parser and expansion.
//! Doubles: none.
//! Requires: gpui and the installed Rust toolchain; no GPU execution.

#![cfg(feature = "gpui")]

#[test]
fn view_diagnostics() {
    let tests = trybuild::TestCases::new();

    tests.compile_fail("tests/ui/view/*.rs");
    // Reactive components resolve through a props builder and report their own
    // errors (covered by rake-view-syntax unit tests), so these pin the concrete path.
    #[cfg(not(feature = "experimental-reactive"))]
    tests.compile_fail("tests/ui/view/concrete/*.rs");
    // Kit adds Hsla conversions, so rustc's implementation help differs.
    #[cfg(feature = "kit")]
    tests.compile_fail("tests/ui/view/kit/*.rs");
    #[cfg(not(feature = "kit"))]
    tests.compile_fail("tests/ui/view/base/*.rs");
}
