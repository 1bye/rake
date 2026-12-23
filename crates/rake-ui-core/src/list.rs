//! Keyed lists.

use std::hash::Hash;

use rake::portable::{Backend, ContainerSpec, Cx, ElementKind, Setup, SourceLocation};

use crate::tokens;

/// Everything that describes one list apart from its rows.
#[derive(Clone, Debug)]
pub struct ListOptions {
    id: String,
    name: Option<String>,
}

impl ListOptions {
    /// A list with this identity.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: None,
        }
    }

    /// Names the list for assistive technology.
    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());

        self
    }
}

/// Builds a list whose rows follow `items` by key.
///
/// `key` must identify the item itself, never its position: a row keeps its
/// state while its key stays in the list. `row` builds the content of one row;
/// the widget supplies the list item around it.
///
/// Rows sit in a column of their own, spaced by their padding. Whether a
/// retained row shows changed item data depends on the backend, so read values
/// that change from signals.
#[track_caller]
pub fn list<B, T, K>(
    cx: &mut Setup<B>,
    options: ListOptions,
    items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
    key: impl Fn(&T) -> K + 'static,
    mut row: impl FnMut(T, &mut Setup<B>) -> B::View + 'static,
) -> B::View
where
    B: Backend,
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + Clone + 'static,
{
    let location = tokens::caller();

    cx.scope(("rake-ui::list", options.id), |cx| {
        let row_location = location.clone();

        let rows = B::keyed(cx, location.clone(), items, key, move |item, cx| {
            let content = row(item, cx);

            wrap(
                cx,
                ElementKind::ListItem,
                tokens::LIST_ROW,
                None,
                content,
                row_location.clone(),
            )
        });

        wrap(
            cx,
            ElementKind::List,
            "flex flex-col",
            options.name,
            rows,
            location,
        )
    })
}

fn wrap<B: Backend>(
    cx: &mut Setup<B>,
    kind: ElementKind,
    classes: &str,
    name: Option<String>,
    child: B::View,
    location: SourceLocation,
) -> B::View {
    let spec = ContainerSpec {
        kind: Some(kind),
        aria_label: name,
        style: tokens::style(classes, &location),
        class: Some(classes.to_owned()),
        location,
        ..ContainerSpec::default()
    };

    B::container(
        cx,
        spec,
        vec![child],
        Default::default(),
        Default::default(),
    )
}
