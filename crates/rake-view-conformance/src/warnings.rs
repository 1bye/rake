//! Captures the skip-and-warn diagnostics backends emit through `tracing`.

use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

/// One captured skip warning.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Warning {
    /// Backend that skipped the item.
    pub backend: String,
    /// Skipped utility or property.
    pub item: String,
    /// Authored `file:line:column`.
    pub location: String,
}

impl Visit for Warning {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "backend" => value.clone_into(&mut self.backend),
            "item" => value.clone_into(&mut self.item),
            "location" => value.clone_into(&mut self.location),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        // `%value` fields arrive as `Debug` wrappers around `Display` output.
        self.record_str(field, &format!("{value:?}"));
    }
}

struct Collector(Arc<Mutex<Vec<Warning>>>);

impl Subscriber for Collector {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        *metadata.level() <= Level::WARN && metadata.target().starts_with("rake")
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut warning = Warning::default();

        event.record(&mut warning);

        if !warning.item.is_empty() {
            self.0
                .lock()
                .expect("warning collector poisoned")
                .push(warning);
        }
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

/// Runs `run` and returns the skip warnings it emitted on this thread.
pub fn capture_warnings<R>(run: impl FnOnce() -> R) -> (R, Vec<Warning>) {
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let value = tracing::subscriber::with_default(Collector(Arc::clone(&warnings)), run);
    let captured = warnings.lock().expect("warning collector poisoned").clone();

    (value, captured)
}
