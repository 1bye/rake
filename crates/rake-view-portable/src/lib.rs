//! Experimental renderer-neutral reactive state, theme and view traits.
//!
//! This crate backs the renderer-agnostic views RFC prototype. It is not a
//! stable API and is not published. The GPUI adapter exists only to compare a
//! static-dispatch implementation with the zgx implementation in `rake-zgx`.

mod backend;
mod reactive;
mod theme;

#[cfg(feature = "gpui")]
pub mod gpui;

pub use backend::{Direction, PortableBackend, Style};
pub use reactive::{Runtime, Signal, Subscription};
pub use theme::{Color, Theme};
