//! One set of portable components, mounted on every backend.
//!
//! [`matrix_suite!`] runs the same component source on whatever implements
//! [`rake_view_conformance::Harness`]; each backend's conformance test invokes
//! it. The cases are about whether a component compiles, mounts and answers
//! its controls, not about layout, which the conformance suite covers.
//!
//! [`guide`] holds the samples of `docs/guides/portable-views.md`, and
//! [`converted`] and [`completed`] are what `rake migrate portable` writes.

pub mod cases;
pub mod guide;

/// The screen of `examples/notes`. Its notebook and text editors stay in the
/// GPUI host, so a case stands in for both.
#[path = "../../../examples/notes/src/view/screen.rs"]
pub mod notes;

/// The screen of `examples/preview`, which its own crate builds for GPUI only.
#[path = "../../../examples/preview/src/view.rs"]
pub mod preview;

#[path = "../../../crates/rake-cli/src/migrate/fixtures/completed.rs"]
pub mod completed;
#[path = "../../../crates/rake-cli/src/migrate/fixtures/after.rs"]
pub mod converted;

/// Declares the matrix tests for one harness, in a module named `matrix`.
#[macro_export]
macro_rules! matrix_suite {
    ($harness:ty) => {
        $crate::matrix_suite!(@cases $harness;
            portable_counter
            portable_widgets
            guide_component
            guide_markup
            migrated_component
            completed_components
            preview_screen
            notes_screen
        );
    };
    (@cases $harness:ty; $($case:ident)+) => {
        mod matrix {
            use super::*;

            $(
                #[test]
                fn $case() {
                    $crate::cases::$case::<$harness>();
                }
            )+
        }
    };
}
