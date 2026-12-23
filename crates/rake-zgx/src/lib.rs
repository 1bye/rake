//! Experimental zgx desktop backend for Rake.
//!
//! This crate is phase-one integration infrastructure. It connects `rake-core`'s
//! headless router, command transport and managed work to zgx desktop windows
//! without depending on GPUI. The route mount contract is deliberately narrow:
//! fallible preparation produces owned data, synchronous mount construction
//! produces a declarative zgx view, and the router retains a disposable handle.
//!
//! The API is unstable and does not yet implement Rake's GPUI feature parity.
//! See `docs/backends/zgx.md` in the repository for current gaps.

mod app;
mod driver;
mod host;
mod keyed;
mod mount;

pub use app::{App, AppBuilder, Error};
#[doc(hidden)]
pub use keyed::keyed_view;
pub use mount::{ZgxMountContext, ZgxRouteMount};

pub use zgx;
pub use zgx_desktop;

/// Converts a typed zgx component struct into its declarative view.
///
/// The unified `rake::view!` zgx lowering calls this trait for uppercase
/// component tags. Implementations can return `zgx::compose::component` when
/// they need a mount context.
pub trait ZgxComponent {
    /// Builds the component's declarative zgx view.
    fn into_view(self) -> zgx::compose::View;
}

pub mod portable;
