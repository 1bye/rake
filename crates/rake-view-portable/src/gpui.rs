//! Experimental statically dispatched GPUI adapter.

use std::cell::RefCell;
use std::hash::Hash;

use rake_gpui::gpui::{
    self, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, px,
    rgb,
};

use rake_gpui::inspection::{self, InspectElement};

use crate::{Direction, PortableBackend, Runtime, Style};

/// GPUI prototype backend bound to the entity it should invalidate.
#[derive(Clone, Copy, Default)]
pub struct GpuiBackend {
    owner: Option<gpui::EntityId>,
}

impl GpuiBackend {
    /// Creates an adapter that only refreshes frames after input.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an adapter that notifies `owner` after prototype input.
    pub fn for_entity(owner: gpui::EntityId) -> Self {
        Self { owner: Some(owner) }
    }
}

fn apply(mut element: gpui::Div, style: Style) -> gpui::Div {
    if let Some(background) = style.background {
        element = element.bg(rgb(background));
    }

    if let Some(foreground) = style.foreground {
        element = element.text_color(rgb(foreground));
    }

    if let Some(padding) = style.padding {
        element = element.p(px(padding));
    }

    if let Some(gap) = style.gap {
        element = element.gap(px(gap));
    }

    if let Some(radius) = style.radius {
        element = element.rounded(px(radius));
    }

    if let Some(width) = style.width {
        element = element.w(px(width));
    }

    element
}

fn apply_stateful(
    mut element: gpui::Stateful<gpui::Div>,
    style: Style,
) -> gpui::Stateful<gpui::Div> {
    if let Some(background) = style.background {
        element = element.bg(rgb(background));
    }

    if let Some(foreground) = style.foreground {
        element = element.text_color(rgb(foreground));
    }

    if let Some(padding) = style.padding {
        element = element.p(px(padding));
    }

    if let Some(gap) = style.gap {
        element = element.gap(px(gap));
    }

    if let Some(radius) = style.radius {
        element = element.rounded(px(radius));
    }

    if let Some(width) = style.width {
        element = element.w(px(width));
    }

    element
}

impl PortableBackend for GpuiBackend {
    type View = gpui::AnyElement;

    fn container(
        &self,
        direction: Direction,
        style: Style,
        children: Vec<Self::View>,
    ) -> Self::View {
        let element = gpui::div().flex();

        let element = match direction {
            Direction::Row => element.flex_row(),
            Direction::Column => element.flex_col(),
        };

        apply(element, style).children(children).into_any_element()
    }

    fn text(&self, text: impl Into<String>, style: Style) -> Self::View {
        apply(gpui::div(), style)
            .child(
                inspection::inspect(gpui::Text::new_inaccessible(text.into().into()))
                    .inspect("portable.text-content"),
            )
            .inspect("portable.text")
            .into_any_element()
    }

    fn bound_text(
        &self,
        _runtime: Runtime,
        compute: impl Fn() -> String + 'static,
        style: Style,
    ) -> Self::View {
        // GPUI rebuilds this frame-time tree after its click adapter notifies
        // the owning view, so evaluating the closure once is correct here.
        self.text(compute(), style)
    }

    fn button(
        &self,
        id: &str,
        label: &str,
        style: Style,
        on_click: impl FnMut() + 'static,
    ) -> Self::View {
        let on_click = RefCell::new(on_click);
        let owner = self.owner;

        apply_stateful(gpui::div().id(id.to_owned()), style)
            .child(label.to_owned())
            .on_click(move |_, _, cx| {
                (on_click.borrow_mut())();

                if let Some(owner) = owner {
                    cx.notify(owner);
                } else {
                    cx.refresh_windows();
                }
            })
            .inspect_with(|| format!("portable.{id}"))
            .inspect_handler("click")
            .into_any_element()
    }

    fn keyed<T, K>(
        &self,
        _runtime: Runtime,
        items: impl Fn() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl Fn(T) -> Self::View + 'static,
    ) -> Self::View
    where
        T: 'static,
        K: Clone + Eq + Hash + 'static,
    {
        // GPUI's frame-time element state is keyed by element IDs inside a real
        // lowering. The prototype rows are stateless, so direct ordered
        // construction is the zero-cost adapter behavior.
        let _key = key;

        gpui::div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(items().into_iter().map(row))
            .inspect("portable.keyed-list")
            .into_any_element()
    }
}
