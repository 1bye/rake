//! Conformance cases, grouped by the RFC's shared-suite areas.

#![allow(missing_docs, reason = "each case is documented by its name")]

use std::cell::RefCell;
use std::rc::Rc;

pub mod conditional;
pub mod context;
pub mod controls;
pub mod events;
pub mod input;
pub mod keyed;
pub mod reactivity;
pub mod resources;
pub mod statics;
pub mod style;
pub mod unsupported;
pub mod widgets;

/// An ordered record of what components and handlers did.
#[derive(Clone, Default)]
pub struct Log(Rc<RefCell<Vec<String>>>);

impl Log {
    fn push(&self, entry: impl Into<String>) {
        self.0.borrow_mut().push(entry.into());
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.borrow_mut())
    }

    fn count(&self, entry: &str) -> usize {
        self.0.borrow().iter().filter(|seen| *seen == entry).count()
    }
}
