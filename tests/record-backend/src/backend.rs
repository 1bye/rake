//! The [`Backend`] implementation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::{Rc, Weak};

use rake_view_core::portable::{
    Backend, ButtonSpec, Capabilities, Capability, ClickEvent, ContainerSpec, Cx, ElementKind,
    EventHandlers, Owner, Setup, SourceLocation, Style,
};

use crate::host::Window;
use crate::node::{Node, NodeKind, OwnerGuard, View};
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

/// The owner and state a reactive region keeps while the markup around it is
/// rebuilt, identified by `(owner, location, occurrence)`.
fn retained<T: Default + 'static>(
    cx: &mut Setup<RecordBackend>,
    location: &SourceLocation,
) -> (Cx, Rc<RefCell<T>>) {
    let occurrence = cx.occurrence(location);

    let mut scope = cx
        .cx()
        .scope_child(("record-region", location.clone(), occurrence));

    let state = scope.owner_context::<Rc<RefCell<T>>>().unwrap_or_else(|| {
        let state = Rc::<RefCell<T>>::default();

        scope.provide(Rc::clone(&state));

        state
    });

    (scope, state)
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
}

fn element(
    cx: &mut Setup<RecordBackend>,
    element: Element,
    children: Vec<View>,
    events: EventHandlers,
) -> View {
    let window = Rc::clone(cx.ambient());
    let guard = watch_theme(cx.cx(), &element.resolved, &window);

    Rc::new(Node {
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
    })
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
        Capabilities::of(&[Capability::Inspection])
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

        element(
            cx,
            Element {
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
        on_click: impl FnMut(ClickEvent, &mut Cx) + 'static,
        _ext: Self::Ext,
    ) -> Self::View {
        let mut resolved = style::resolve(
            rake_view_core::portable::Direction::Row,
            &spec.style,
            cx.ambient(),
        );

        resolved.layout.justify_content = taffy::AlignContent::CENTER;
        resolved.layout.align_items = taffy::AlignItems::CENTER;

        let events = EventHandlers {
            on_click: Some(Box::new(on_click)),
            ..EventHandlers::default()
        };

        element(
            cx,
            Element {
                kind: ElementKind::Button,
                id: spec.id,
                aria_label: Some(spec.aria_label.unwrap_or_else(|| spec.label.clone())),
                location: spec.location,
                style: spec.style,
                resolved,
            },
            vec![Node::text_view(spec.label)],
            events,
        )
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: Clone + 'static,
        K: Eq + Hash + Clone + 'static,
    {
        let (scope, rows) = retained::<Rows<K>>(cx, &location);
        let mut watcher = scope.child();
        let window = Rc::clone(cx.ambient());

        let node = Rc::new(Node {
            location: location.clone(),
            _guard: Some(OwnerGuard(watcher.clone())),
            ..Node::empty(NodeKind::Region)
        });

        let region = Rc::downgrade(&node);

        watcher.effect(move |cx| {
            let values = items(cx);

            // Without `PartialEq` on the items there is no telling which rows
            // changed, so every row is built again under its retained owner.
            cx.untracked(|| {
                let mut seen = HashSet::with_capacity(values.len());
                let mut children = Vec::with_capacity(values.len());

                for value in values {
                    let key = key(&value);

                    assert!(
                        seen.insert(key.clone()),
                        "duplicate key in a record keyed list at {}",
                        location.display()
                    );

                    let owner = *rows
                        .borrow_mut()
                        .0
                        .entry(key)
                        .or_insert_with(|| scope.child().owner());

                    children.push(build_under(&scope, owner, &window, |setup| {
                        row(value, setup)
                    }));
                }

                let removed = rows
                    .borrow_mut()
                    .0
                    .extract_if(|key, _| !seen.contains(key))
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
        let (scope, current) = retained::<Branch<K>>(cx, &location);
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
