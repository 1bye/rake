//! The strings of portable markup.
//!
//! GPUI reports a string to assistive technology only as [`gpui::Text`], under
//! an element id. A bare string has neither, and `view!` wraps its strings for
//! that reason. [`MarkupText`] does the same for portable markup, but only on a
//! frame that builds an accessibility tree: an id costs an allocation on every
//! frame it is laid out, which a window nothing is reading need not pay.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, SharedString, TextLayout, Window, accesskit,
};

use rake_reactive::OwnerId;
use rake_view_core::portable::{Setup, SourceLocation};

use super::{DirectNodes, GpuiDirectBackend};

/// What tells a text apart from the others under the same element id, the same
/// way on every frame.
pub(crate) enum TextKey {
    /// The one label inside a button, which has an id of its own.
    Label,
    /// A computed text, by the address of the slot its node retains.
    Computed(usize),
    /// A fixed string, by where it was written.
    Written {
        owner: OwnerId,
        location: SourceLocation,
        occurrence: u32,
    },
}

impl TextKey {
    fn element_id(&self) -> ElementId {
        let (name, key) = match self {
            Self::Label => ("rake:label", 0),
            Self::Computed(slot) => ("rake:computed-text", *slot as u64),
            Self::Written {
                owner,
                location,
                occurrence,
            } => {
                let mut hasher = DefaultHasher::new();

                (owner, location, occurrence).hash(&mut hasher);

                ("rake:text", hasher.finish())
            }
        };

        ElementId::NamedInteger(SharedString::new_static(name), key)
    }
}

/// One string of portable markup.
pub(crate) struct MarkupText {
    pub(crate) text: SharedString,
    key: TextKey,
    /// Where a test collects accessibility nodes, when one does.
    log: Option<Rc<RefCell<DirectNodes>>>,
}

/// What a [`MarkupText`] laid out.
pub(crate) enum TextBody {
    /// The string alone: nothing is reading the window.
    Bare(TextLayout),
    /// The [`gpui::Text`] that carries the accessibility node.
    Named(AnyElement),
}

impl MarkupText {
    pub(crate) fn new(
        text: SharedString,
        key: TextKey,
        log: Option<Rc<RefCell<DirectNodes>>>,
    ) -> Self {
        Self { text, key, log }
    }

    /// The fixed string written at `location` in this setup.
    pub(super) fn written(
        cx: &mut Setup<GpuiDirectBackend>,
        text: SharedString,
        location: &SourceLocation,
    ) -> Self {
        let key = TextKey::Written {
            owner: cx.cx().owner().id(),
            location: location.clone(),
            occurrence: cx.occurrence(location),
        };

        Self::new(text, key, cx.ambient().text_log())
    }
}

impl IntoElement for MarkupText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for MarkupText {
    type RequestLayoutState = TextBody;
    type PrepaintState = ();

    /// None, so that GPUI takes no node from this element: the node is the one
    /// of the [`gpui::Text`] inside.
    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    /// Read by the inspector.
    fn a11y_role(&self) -> Option<accesskit::Role> {
        Some(accesskit::Role::Label)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_value(self.text.to_string());
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if self.log.is_none() && !window.is_a11y_active() {
            let (layout_id, layout) = self.text.request_layout(id, inspector_id, window, cx);

            return (layout_id, TextBody::Bare(layout));
        }

        let text = gpui::Text::new(self.key.element_id(), self.text.clone());

        if let Some(log) = &self.log {
            log.borrow_mut().record_accessibility(&text, false);
        }

        let mut element = text.into_any_element();
        let layout_id = element.request_layout(window, cx);

        (layout_id, TextBody::Named(element))
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match body {
            TextBody::Bare(layout) => {
                self.text
                    .prepaint(id, inspector_id, bounds, layout, window, cx);
            }
            TextBody::Named(element) => {
                element.prepaint(window, cx);
            }
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        body: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        match body {
            TextBody::Bare(layout) => {
                self.text
                    .paint(id, inspector_id, bounds, layout, prepaint, window, cx);
            }
            TextBody::Named(element) => element.paint(window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portable::GpuiHooks;

    /// GPUI drops a node whose id another one has, and reads a changed id as
    /// another text, so ids differ within a pass and hold across passes.
    #[gpui::test]
    fn fixed_strings_keep_distinct_ids_across_passes(cx: &mut gpui::TestAppContext) {
        let (ncx, ambient) = cx.update(|app| {
            let hooks = GpuiHooks::new(app);
            let ambient = hooks.ambient();

            (hooks.runtime().root_cx(), ambient)
        });

        let pass = |ncx: &rake_reactive::Cx| {
            let mut setup = Setup::<GpuiDirectBackend>::new(ncx.clone(), ambient.clone());

            [(1, 1), (1, 1), (1, 9), (2, 1)].map(|(line, column)| {
                let location = SourceLocation::new("ids.rs", line, column);

                MarkupText::written(&mut setup, "same words".into(), &location)
                    .key
                    .element_id()
            })
        };

        let first = pass(&ncx);

        for (index, id) in first.iter().enumerate() {
            assert!(!first[index + 1..].contains(id), "{first:?}");
        }

        assert_eq!(pass(&ncx), first);
        assert_ne!(pass(&ncx.child())[0], first[0], "another owner");
    }
}
