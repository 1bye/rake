//! The [`Backend`] implementation.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::{Rc, Weak};

use rake_view_core::portable::{
    Backend, ButtonSpec, Capabilities, Capability, ContainerSpec, Cx, Direction, ElementKind,
    EventHandlers, KeyedItem, Owner, Role, SemanticValues, Semantics, Setup, Signal,
    SourceLocation, Style, TextInputSpec, TextState,
};

use crate::host::Window;
use crate::node::{Field, Node, NodeKind, OwnerGuard, View};
use crate::style::{self, Resolved};

/// The in-memory backend: `view!` builds [`Node`]s that reactive effects keep
/// up to date.
pub struct RecordBackend;

/// The owners a keyed list keeps while the markup around it is rebuilt.
struct Rows<K>(HashMap<K, Owner>);

impl<K> Default for Rows<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

/// The branch a conditional keeps while the markup around it is rebuilt.
struct Branch<K>(Option<(K, Owner)>);

impl<K> Default for Branch<K> {
    fn default() -> Self {
        Self(None)
    }
}

/// Builds a row or branch under its own retained owner.
fn build_under(
    scope: &Cx,
    owner: Owner,
    window: &Rc<Window>,
    build: impl FnOnce(&mut Setup<RecordBackend>) -> View,
) -> View {
    let mut setup = Setup::new(Cx::new(scope.runtime(), owner), Rc::clone(window));

    build(&mut setup)
}

fn set_children(region: &Weak<Node>, children: Vec<View>, window: &Window) {
    if let Some(region) = region.upgrade() {
        // The previous children drop after the borrow ends: dropping them
        // disposes their effects.
        let previous = std::mem::replace(&mut *region.children.borrow_mut(), children);

        drop(previous);
        window.invalidate();
    }
}

/// Repaints when the theme a node resolves against is replaced.
fn watch_theme(cx: &Cx, resolved: &Resolved, window: &Rc<Window>) -> Option<OwnerGuard> {
    let theme = rake_theme::current(cx).filter(|_| resolved.themed())?;
    let mut owner = cx.child();
    let window = Rc::clone(window);

    owner.effect(move |cx| {
        let _ = theme.get(cx);

        window.invalidate();
    });

    Some(OwnerGuard(owner))
}

/// The parts of an element node that containers and buttons share.
struct Element {
    kind: ElementKind,
    id: Option<String>,
    aria_label: Option<String>,
    location: SourceLocation,
    style: Style,
    resolved: Resolved,
    role: Option<Role>,
    semantics: Semantics,
    control: bool,
}

fn element(
    cx: &mut Setup<RecordBackend>,
    element: Element,
    children: Vec<View>,
    events: EventHandlers,
) -> View {
    let window = Rc::clone(cx.ambient());
    let guard = watch_theme(cx.cx(), &element.resolved, &window);

    let semantics = element.semantics;
    let mut values_owner = semantics.is_reactive().then(|| cx.cx().child());

    let values = if values_owner.is_none() {
        semantics.values(cx.cx())
    } else {
        SemanticValues::default()
    };

    let node = Rc::new(Node {
        role: element.role,
        control: element.control,
        values: RefCell::new(values),
        _values_guard: values_owner.clone().map(OwnerGuard),
        id: element.id,
        aria_label: element.aria_label,
        location: element.location,
        style: element.style,
        resolved: element.resolved,
        children: RefCell::new(children),
        handler_cx: (!events.is_empty()).then(|| cx.cx().clone()),
        events: RefCell::new(events),
        _guard: guard,
        ..Node::empty(NodeKind::Element(element.kind))
    });

    if let Some(owner) = &mut values_owner {
        let target = Rc::downgrade(&node);

        owner.effect(move |cx| {
            let values = semantics.values(cx);

            if let Some(node) = target.upgrade()
                && *node.values.borrow() != values
            {
                *node.values.borrow_mut() = values;
                window.invalidate();
            }
        });
    }

    node
}

impl Backend for RecordBackend {
    type View = View;
    type NativeView = View;
    type Ambient = Rc<Window>;
    type Ext = ();

    const NAME: &'static str = "record";

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View {
        native()
    }

    fn capabilities() -> Capabilities {
        Capabilities::of(&[Capability::Inspection, Capability::TextInput])
    }

    fn root(
        cx: &mut Setup<Self>,
        mut build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        // The same owner, in a new pass: a component instantiated again keeps
        // the components nested in its markup. Unmounting is the mount
        // owner's job, see `Host::mount`.
        let mut setup = Setup::new(cx.cx().clone(), Rc::clone(cx.ambient()));

        build(&mut setup)
    }

    fn container(
        cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let kind = spec.kind.unwrap_or(ElementKind::Div);

        if kind == ElementKind::LineBreak {
            return Node::text_view("\n");
        }

        let resolved = style::resolve(spec.base_direction(), &spec.style, cx.ambient());
        let role = spec.role();
        let control = spec.is_focusable(&events);

        element(
            cx,
            Element {
                role,
                control,
                semantics: spec.semantics,
                kind,
                id: spec.id,
                aria_label: spec.aria_label,
                location: spec.location,
                style: spec.style,
                resolved,
            },
            children,
            events,
        )
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        Node::text_view(text)
    }

    fn bound_text(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        let mut owner = cx.cx().child();
        let window = Rc::clone(cx.ambient());

        let node = Rc::new(Node {
            location,
            _guard: Some(OwnerGuard(owner.clone())),
            ..Node::empty(NodeKind::Text)
        });

        let target = Rc::downgrade(&node);

        owner.effect(move |cx| {
            let text = compute(cx);

            if let Some(node) = target.upgrade()
                && *node.text.borrow() != text
            {
                *node.text.borrow_mut() = text;
                window.invalidate();
            }
        });

        node
    }

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let mut resolved = style::resolve(Direction::Row, &spec.style, cx.ambient());

        resolved.layout.justify_content = taffy::AlignContent::CENTER;
        resolved.layout.align_items = taffy::AlignItems::CENTER;

        let role = Some(spec.role());

        let text = match spec.computed_label {
            Some(label) => Self::bound_text(cx, spec.location.clone(), move |cx| label.get(cx)),
            None => Node::text_view(spec.label.clone()),
        };

        element(
            cx,
            Element {
                role,
                control: true,
                semantics: spec.semantics,
                kind: ElementKind::Button,
                id: spec.id,
                aria_label: Some(spec.aria_label.unwrap_or_else(|| spec.label.clone())),
                location: spec.location,
                style: spec.style,
                resolved,
            },
            vec![text],
            events,
        )
    }

    fn button_with_children(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        direction: Direction,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let resolved = style::resolve(direction, &spec.style, cx.ambient());

        element(
            cx,
            Element {
                role: Some(spec.role()),
                control: true,
                semantics: spec.semantics,
                kind: ElementKind::Button,
                id: spec.id,
                aria_label: spec.aria_label,
                location: spec.location,
                style: spec.style,
                resolved,
            },
            children,
            events,
        )
    }

    fn text_input(
        cx: &mut Setup<Self>,
        spec: TextInputSpec,
        value: Signal<String>,
        mut disabled: impl FnMut(&mut Cx) -> bool + 'static,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let window = Rc::clone(cx.ambient());
        let mut resolved = style::resolve(Direction::Row, &spec.style, &window);

        // The default size of a text field, under the classes.
        let size = &mut resolved.layout.size;

        if size.width == taffy::Dimension::auto() {
            size.width = taffy::Dimension::length(240.);
        }

        if size.height == taffy::Dimension::auto() {
            resolved.layout.min_size.height = taffy::LengthPercentageAuto::length(28.);
        }

        let mut owner = cx.cx().child();
        let content = Node::text_view("");

        let node = Rc::new(Node {
            id: spec.id,
            aria_label: spec.aria_label,
            location: spec.location,
            style: spec.style,
            resolved,
            role: Some(Role::TextBox),
            children: RefCell::new(vec![Rc::clone(&content)]),
            events: RefCell::new(events),
            handler_cx: Some(cx.cx().clone()),
            field: Some(Field {
                // The effect below writes the value before anything can type.
                state: RefCell::new(TextState::default()),
                value,
                disabled: Cell::new(false),
            }),
            _guard: Some(OwnerGuard(owner.clone())),
            ..Node::empty(NodeKind::Element(ElementKind::TextInput))
        });

        let target = Rc::downgrade(&node);
        let placeholder = spec.placeholder;

        owner.effect(move |cx| {
            let value = value.get(cx);
            let off = disabled(cx);

            let Some(node) = target.upgrade() else {
                return;
            };

            let Some(field) = &node.field else {
                return;
            };

            field.state.borrow_mut().write(&value);
            field.disabled.set(off);
            *content.text.borrow_mut() = if value.is_empty() {
                placeholder.clone()
            } else {
                value
            };
            window.invalidate();
        });

        node
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: KeyedItem,
        K: Eq + Hash + Clone + 'static,
    {
        let (scope, rows) = cx.region::<Rows<K>>(&location);
        let mut watcher = scope.child();
        let window = Rc::clone(cx.ambient());

        let node = Rc::new(Node {
            location: location.clone(),
            _guard: Some(OwnerGuard(watcher.clone())),
            ..Node::empty(NodeKind::Region)
        });

        let region = Rc::downgrade(&node);
        // Rows built by this call's `row`. Rebuilding the markup around the
        // list calls `keyed` again with new closures, which builds every row
        // anew under its retained owner.
        let mut built = HashMap::<K, (T, View)>::new();

        watcher.effect(move |cx| {
            let values = items(cx);

            cx.untracked(|| {
                let mut next = HashMap::with_capacity(values.len());
                let mut children = Vec::with_capacity(values.len());

                for value in values {
                    let key = key(&value);

                    assert!(
                        !next.contains_key(&key),
                        "duplicate key in a record keyed list at {}",
                        location.display()
                    );

                    let view = match built.remove(&key) {
                        Some((item, view)) if item == value => view,
                        _ => {
                            let owner = *rows
                                .borrow_mut()
                                .0
                                .entry(key.clone())
                                .or_insert_with(|| scope.child().owner());

                            build_under(&scope, owner, &window, |setup| row(value.clone(), setup))
                        }
                    };

                    children.push(Rc::clone(&view));
                    next.insert(key, (value, view));
                }

                built = next;

                let removed = rows
                    .borrow_mut()
                    .0
                    .extract_if(|key, _| !built.contains_key(key))
                    .map(|(_, owner)| owner)
                    .collect::<Vec<_>>();

                for owner in removed {
                    owner.dispose(&scope);
                }

                set_children(&region, children, &window);
            });
        });

        node
    }

    fn conditional<K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut select: impl FnMut(&mut Cx) -> K + 'static,
        mut branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        K: PartialEq + Clone + 'static,
    {
        let (scope, current) = cx.region::<Branch<K>>(&location);
        let mut watcher = scope.child();
        let window = Rc::clone(cx.ambient());

        let node = Rc::new(Node {
            location,
            _guard: Some(OwnerGuard(watcher.clone())),
            ..Node::empty(NodeKind::Region)
        });

        let region = Rc::downgrade(&node);
        let mut built = false;

        watcher.effect(move |cx| {
            let selected = select(cx);

            let kept = current
                .borrow()
                .0
                .as_ref()
                .and_then(|(key, owner)| (*key == selected).then_some(*owner));

            if kept.is_some() && built {
                return;
            }

            cx.untracked(|| {
                let owner = kept.unwrap_or_else(|| {
                    // Disposed before its replacement is built.
                    if let Some((_, owner)) = current.borrow_mut().0.take() {
                        owner.dispose(&scope);
                    }

                    let owner = scope.child().owner();

                    current.borrow_mut().0 = Some((selected.clone(), owner));

                    owner
                });

                let view = build_under(&scope, owner, &window, |setup| {
                    branch(selected.clone(), setup)
                });

                built = true;
                set_children(&region, vec![view], &window);
            });
        });

        node
    }
}
