//! The retained tree: what [`crate::RecordBackend`] records.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rake_view_core::portable::{
    Cx, ElementKind, EventHandlers, Role, SemanticValues, Signal, SourceLocation, Style, TextState,
    ThemeColor, ThemeRadius,
};

use crate::style::Resolved;

/// The backend's view handle.
pub type View = Rc<Node>;

/// What a node stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// A semantic element or a button.
    Element(ElementKind),
    /// A text run.
    Text,
    /// A keyed list or a conditional. It has no box of its own: its children
    /// take part in its parent's layout.
    Region,
}

/// Disposes an owner, with its effects and subtree, when the node holding it
/// is dropped.
pub(crate) struct OwnerGuard(pub(crate) Cx);

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        self.0.owner().dispose(&self.0);
    }
}

/// What a text field node adds to its element.
pub(crate) struct Field {
    pub(crate) state: RefCell<TextState>,
    pub(crate) value: Signal<String>,
    pub(crate) disabled: Cell<bool>,
}

/// One node of the recorded tree.
pub struct Node {
    /// What the node stands for.
    pub kind: NodeKind,
    /// The authored identifier.
    pub id: Option<String>,
    /// The accessible name: the `aria-label`, else a button's visible label.
    /// A text field's child is its visible text: the value, or the placeholder
    /// while the value is empty.
    pub aria_label: Option<String>,
    /// The authored role, else the tag's.
    pub role: Option<Role>,
    /// The authored element location.
    pub location: SourceLocation,
    /// The authored style, unchanged.
    pub style: Style,
    /// The part of the style the backend lays out and paints.
    pub resolved: Resolved,
    pub(crate) text: RefCell<String>,
    pub(crate) children: RefCell<Vec<View>>,
    pub(crate) events: RefCell<EventHandlers>,
    /// The reactive context event handlers run in.
    pub(crate) handler_cx: Option<Cx>,
    pub(crate) field: Option<Field>,
    pub(crate) _guard: Option<OwnerGuard>,
    /// The computed name and states, kept current by an effect.
    pub(crate) values: RefCell<SemanticValues>,
    pub(crate) _values_guard: Option<OwnerGuard>,
    /// A button, or a control role with a handler.
    pub(crate) control: bool,
}

impl Node {
    pub(crate) fn empty(kind: NodeKind) -> Self {
        Self {
            kind,
            id: None,
            aria_label: None,
            location: SourceLocation::default(),
            style: Style::default(),
            resolved: Resolved::default(),
            text: RefCell::default(),
            children: RefCell::default(),
            events: RefCell::default(),
            handler_cx: None,
            field: None,
            _guard: None,
            role: None,
            values: RefCell::default(),
            _values_guard: None,
            control: false,
        }
    }

    /// The accessible name now.
    pub fn name(&self) -> Option<String> {
        self.values
            .borrow()
            .name
            .clone()
            .or_else(|| self.aria_label.clone())
    }

    /// The computed name and states now.
    pub fn values(&self) -> SemanticValues {
        self.values.borrow().clone()
    }

    /// Whether the `disabled` state is true now.
    pub fn is_disabled(&self) -> bool {
        self.values.borrow().disabled == Some(true)
            || self
                .field
                .as_ref()
                .is_some_and(|field| field.disabled.get())
    }

    /// Whether it takes focus now: a control or a text field that is enabled.
    pub fn is_focusable(&self) -> bool {
        (self.control || self.field.is_some()) && !self.is_disabled()
    }

    /// A static text node, also the backend's native view for `<native>`.
    pub fn text_view(text: impl Into<String>) -> View {
        Rc::new(Self {
            text: RefCell::new(text.into()),
            ..Self::empty(NodeKind::Text)
        })
    }

    /// The text of a text node; empty for every other kind.
    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }

    /// The node's children in document order.
    pub fn children(&self) -> Vec<View> {
        self.children.borrow().clone()
    }

    /// Whether activation or keys are handled here.
    pub fn has_handlers(&self) -> bool {
        !self.events.borrow().is_empty()
    }

    /// The theme colour role painted as this node's background.
    pub fn themed_background(&self) -> Option<ThemeColor> {
        match self.resolved.background {
            Some(crate::Paint::Role(role)) => Some(role),
            _ => None,
        }
    }

    /// The theme radius role of this node's corners.
    pub fn themed_radius(&self) -> Option<ThemeRadius> {
        match self.resolved.radius {
            Some(crate::Radius::Role(role)) => Some(role),
            _ => None,
        }
    }
}
