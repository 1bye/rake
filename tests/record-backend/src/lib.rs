//! An in-memory portable backend that exists only for tests.
//!
//! [`RecordBackend`] builds a plain retained tree of [`Node`]s. [`Host`] drives
//! it with a pumped executor, lays it out with `taffy` and records what a
//! window would paint. It is written the way an out-of-tree backend author
//! would write one: against the public APIs of `rake-view-core`,
//! `rake-reactive` (re-exported by `rake_view_core::portable`) and
//! `rake-theme` only.
//!
//! It is the third-backend readiness check of
//! `docs/rfcs/renderer-agnostic-views.md`, phase 9, which lists what writing it
//! turned up.

mod backend;
mod host;
mod node;
mod style;

pub use backend::RecordBackend;
pub use host::{Host, Painted, Window};
pub use node::{Node, NodeKind, View};
pub use style::{Paint, Radius, Resolved, State};
