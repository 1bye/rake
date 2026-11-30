//! Experimental adapter for `rake-view-portable`'s static backend contract.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use rake_view_portable::{Direction, PortableBackend, Runtime, Style, Subscription};
use zgx::compose::View;
use zgx::style::Styled as _;

/// zgx prototype backend bound to zgx's shared reactive runtime.
#[derive(Clone)]
pub struct ZgxPortableBackend {
    runtime: zgx::reactive::Runtime,
}

impl ZgxPortableBackend {
    /// Creates the adapter for one zgx application runtime.
    pub fn new(runtime: zgx::reactive::Runtime) -> Self {
        Self { runtime }
    }
}

fn styled(mut view: View, style: Style) -> View {
    if let Some(background) = style.background {
        view = view.bg(zgx::style::rgb(background));
    }

    if let Some(foreground) = style.foreground {
        view = view.text_color(zgx::style::rgb(foreground));
    }

    if let Some(padding) = style.padding {
        view = view.p(padding);
    }

    if let Some(gap) = style.gap {
        view = view.gap(gap);
    }

    if let Some(radius) = style.radius {
        view = view.rounded(radius);
    }

    if let Some(width) = style.width {
        view = view.w(width);
    }

    view
}

fn bridge(
    runtime: &Runtime,
    zgx_runtime: &zgx::reactive::Runtime,
) -> (zgx::reactive::Signal<u64>, Subscription) {
    let revision = zgx_runtime.signal(0_u64);

    let subscription = runtime.subscribe({
        let revision = revision.clone();

        move || {
            revision.update(|value| *value = value.wrapping_add(1));
        }
    });

    (revision, subscription)
}

impl PortableBackend for ZgxPortableBackend {
    type View = View;

    fn container(
        &self,
        direction: Direction,
        style: Style,
        children: Vec<Self::View>,
    ) -> Self::View {
        let view = match direction {
            Direction::Row => zgx::compose::row(),
            Direction::Column => zgx::compose::column(),
        };

        styled(view, style).children(children)
    }

    fn text(&self, text: impl Into<String>, style: Style) -> Self::View {
        styled(zgx::compose::text(text), style)
    }

    fn bound_text(
        &self,
        runtime: Runtime,
        compute: impl Fn() -> String + 'static,
        style: Style,
    ) -> Self::View {
        let (revision, subscription) = bridge(&runtime, &self.runtime);

        styled(
            zgx::compose::text_signal(move || {
                let _runtime = &runtime;
                let _subscription = &subscription;
                revision.with(|_| ());
                compute()
            }),
            style,
        )
    }

    fn button(
        &self,
        id: &str,
        label: &str,
        style: Style,
        on_click: impl FnMut() + 'static,
    ) -> Self::View {
        styled(zgx::compose::button(), style)
            .id(id.to_owned())
            .child(zgx::compose::text(label.to_owned()))
            .on_click(on_click)
    }

    fn keyed<T, K>(
        &self,
        runtime: Runtime,
        items: impl Fn() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl Fn(T) -> Self::View + 'static,
    ) -> Self::View
    where
        T: 'static,
        K: Clone + Eq + Hash + 'static,
    {
        let (revision, subscription) = bridge(&runtime, &self.runtime);
        let values = Rc::new(RefCell::new(HashMap::<K, T>::new()));
        let keys = {
            let values = Rc::clone(&values);

            move || {
                let _runtime = &runtime;
                let _subscription = &subscription;
                revision.with(|_| ());
                values.borrow_mut().clear();

                let mut keys = Vec::new();
                for item in items() {
                    let key = key(&item);
                    values.borrow_mut().insert(key.clone(), item);
                    keys.push(key);
                }
                keys
            }
        };

        let build = move |key: K, _cx: &mut zgx::compose::Context| {
            let item = values
                .borrow_mut()
                .remove(&key)
                .expect("portable zgx keyed row value missing for a new key");

            row(item)
        };

        zgx::compose::keyed(keys, build).gap(6.)
    }
}
