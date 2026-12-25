//! Immutable shared details stay off the per-frame tree and are copied only for wire replies.

use super::{
    Element, MAX_CAPTURE_BYTES, MAX_SNAPSHOT_BYTES, ResolvedStyle, Snapshot, StyleOrigin, budget,
};
use serde::Serialize;
use serde_json::Value;

use std::{
    ops::{Deref, DerefMut},
    rc::Rc,
};

pub(super) struct Payload<T> {
    pub value: T,
    pub bytes: usize,
}

impl<T: Serialize> Payload<T> {
    pub fn new(value: T, limit: usize) -> Rc<Self> {
        let bytes = budget::size(&value, limit);

        Rc::new(Self { value, bytes })
    }
}

#[derive(Clone, Default)]
pub(super) struct Details {
    pub styles: Option<Rc<Payload<Value>>>,
    pub resolved: Option<Rc<Payload<ResolvedStyle>>>,
    pub hovered: bool,
    pub measured: bool,
}

impl Details {
    pub fn apply(&self, element: &mut Element) {
        element.styles = self.styles.as_ref().map(|style| style.value.clone());
        element.resolved = self.resolved.as_ref().map(|style| style.value.clone());

        if self.measured
            && let Some(resolved) = &mut element.resolved
        {
            resolved.hovered = self.hovered;

            if let Some(layout) = element.layout {
                let size = serde_json::json!({"width":format!("{}px", layout.width), "height":format!("{}px", layout.height)});

                resolved.properties["size"] = size.clone();

                for layer in &mut resolved.layers {
                    if layer.origin == StyleOrigin::Layout {
                        layer.properties["size"] = size.clone();
                    }
                }
            } else {
                resolved
                    .properties
                    .as_object_mut()
                    .map(|properties| properties.remove("size"));

                for layer in &mut resolved.layers {
                    if layer.origin == StyleOrigin::Layout {
                        layer
                            .properties
                            .as_object_mut()
                            .map(|properties| properties.remove("size"));
                    }
                }
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Captured {
    pub frame_sequence: String,
    pub tree: Snapshot,
    pub index_revision: String,
    pub details: Vec<Details>,
}

impl From<Snapshot> for Captured {
    fn from(mut tree: Snapshot) -> Self {
        let details = tree
            .elements
            .iter_mut()
            .map(|element| Details {
                styles: element
                    .styles
                    .take()
                    .map(|value| Payload::new(value, MAX_CAPTURE_BYTES)),
                hovered: false,
                measured: false,
                resolved: element
                    .resolved
                    .take()
                    .map(|value| Payload::new(value, MAX_CAPTURE_BYTES)),
            })
            .collect();

        Self {
            frame_sequence: tree.capture.clone(),
            index_revision: tree.capture.clone(),
            tree,
            details,
        }
    }
}

impl Captured {
    pub fn element(&self, index: usize) -> Element {
        let mut element = self.tree.elements[index].clone();

        if let Some(details) = self.details.get(index) {
            details.apply(&mut element);
        }

        element
    }

    /// The whole tree as one reply below [`MAX_SNAPSHOT_BYTES`]. Every boundary
    /// goes in first, then resolved styles, in tree order, while there is room.
    /// What had to be left out is said at the start of `coverage`.
    pub fn reply(&self) -> Snapshot {
        let mut reply = Snapshot {
            status: self.tree.status,
            capture: self.tree.capture.clone(),
            router_revision: self.tree.router_revision,
            locale: self.tree.locale.clone(),
            elements: Vec::new(),
            omitted: self.tree.omitted,
            coverage: self.tree.coverage.clone(),
        };

        // Room for the reply's envelope and the notes added to `coverage`.
        let mut bytes = budget::exact(&reply, MAX_SNAPSHOT_BYTES) + 1024;
        let mut styles = Vec::new();

        for index in 0..self.tree.elements.len() {
            let mut element = self.element(index);
            let resolved = element.resolved.take().map(compact);
            let size = budget::exact(&element, MAX_SNAPSHOT_BYTES) + 1;

            if bytes + size >= MAX_SNAPSHOT_BYTES {
                break;
            }

            bytes += size;
            reply.elements.push(element);
            styles.push(resolved);
        }

        let dropped = self.tree.elements.len() - reply.elements.len();
        let mut unstyled = 0;

        for (element, resolved) in reply.elements.iter_mut().zip(styles) {
            let Some(resolved) = resolved else {
                continue;
            };

            // The field's name and separators.
            let size = budget::exact(&resolved, MAX_SNAPSHOT_BYTES) + 16;

            if bytes + size < MAX_SNAPSHOT_BYTES {
                bytes += size;
                element.resolved = Some(resolved);
            } else {
                element.metadata_truncated = true;
                unstyled += 1;
            }
        }

        reply.omitted += dropped;

        let mut notes = String::new();

        if reply.omitted > 0 {
            notes = format!(
                "INCOMPLETE: {} boundaries are missing, {dropped} of them because they did not fit one reply; inspect_tree_page lists the retained ones. ",
                reply.omitted
            );
        }

        if unstyled > 0 {
            notes.push_str(&format!(
                "Resolved styles are left out of {unstyled} boundaries to fit one reply; inspect_element returns them. "
            ));
        }

        reply.coverage.insert_str(0, &notes);

        reply
    }

    #[cfg(test)]
    pub fn owned(&self) -> Snapshot {
        let mut snapshot = self.tree.clone();

        for (element, details) in snapshot.elements.iter_mut().zip(&self.details) {
            details.apply(element);
        }

        snapshot
    }
}

/// Drops what a resolved style can say without: the layer of GPUI defaults,
/// which holds whatever no other layer lists, and unset values.
fn compact(mut resolved: ResolvedStyle) -> ResolvedStyle {
    resolved
        .layers
        .retain(|layer| layer.origin != StyleOrigin::Default);
    drop_nulls(&mut resolved.properties);

    for layer in &mut resolved.layers {
        drop_nulls(&mut layer.properties);
    }

    resolved
}

fn drop_nulls(value: &mut Value) {
    if let Value::Object(fields) = value {
        fields.retain(|_, value| !value.is_null());
        fields.values_mut().for_each(drop_nulls);
    }
}

impl Deref for Captured {
    type Target = Snapshot;

    fn deref(&self) -> &Snapshot {
        &self.tree
    }
}

impl DerefMut for Captured {
    fn deref_mut(&mut self) -> &mut Snapshot {
        &mut self.tree
    }
}
