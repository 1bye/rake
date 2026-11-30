//! One counter application written against the experimental portable backend trait.

use rake_view_portable::{Direction, PortableBackend, Runtime, Signal, Style, Theme};

/// One keyed row in the prototype list.
#[derive(Clone, Debug)]
pub struct Row {
    /// Stable row identity preserved across reorder.
    pub id: u32,
}

/// Shared application state for either backend.
pub struct CounterModel {
    /// Runtime that owns all prototype signals.
    pub runtime: Runtime,
    /// Counter value displayed as signal-driven text.
    pub count: Signal<i32>,
    /// Keyed rows in display order.
    pub rows: Signal<Vec<Row>>,
    /// Next stable row key.
    pub next_id: Signal<u32>,
}

impl CounterModel {
    /// Creates the initial counter and three keyed rows.
    pub fn new(runtime: Runtime) -> Self {
        Self {
            rows: runtime.signal(vec![Row { id: 1 }, Row { id: 2 }, Row { id: 3 }]),
            next_id: runtime.signal(4),
            count: runtime.signal(0),
            runtime,
        }
    }
}

/// Builds the complete prototype view through static backend dispatch.
///
/// This is the one application view implementation shared by the GPUI and zgx
/// entry points. It intentionally uses the prototype's narrow primitive subset;
/// the RFC defines the production vocabulary rather than treating these methods
/// as a proposed public API.
pub fn counter_view<B: PortableBackend>(
    backend: &B,
    model: &CounterModel,
    theme: Theme,
) -> B::View {
    let text_style = Style::text(&theme);
    let button_style = Style::button(&theme);

    let count = model.count.clone();

    let count_text = backend.bound_text(
        model.runtime.clone(),
        move || format!("Count: {}", count.get()),
        text_style,
    );

    let count = model.count.clone();

    let increment = backend.button("increment", "Increment", button_style, move || {
        count.update(|value| *value += 1)
    });

    let rows = model.rows.clone();
    let next_id = model.next_id.clone();

    let add = backend.button("add-row", "Add row", button_style, move || {
        let id = next_id.get();

        next_id.update(|value| *value += 1);
        rows.update(|rows| rows.push(Row { id }));
    });

    let rows = model.rows.clone();

    let remove = backend.button("remove-row", "Remove row", button_style, move || {
        rows.update(|rows| {
            if rows.len() > 1 {
                rows.pop();
            }
        });
    });

    let rows = model.rows.clone();

    let reorder = backend.button("reorder-rows", "Reverse rows", button_style, move || {
        rows.update(|rows| rows.reverse());
    });

    let controls = backend.container(
        Direction::Row,
        Style {
            gap: Some(8.),
            ..Style::default()
        },
        vec![increment, add, remove, reorder],
    );

    let rows = model.rows.clone();
    let row_backend = backend.clone();

    let keyed = backend.keyed(
        model.runtime.clone(),
        move || rows.get(),
        |row| row.id,
        move |row| {
            row_backend.container(
                Direction::Row,
                Style::row(&theme),
                vec![row_backend.text(format!("Stable row key {}", row.id), text_style)],
            )
        },
    );

    backend.container(
        Direction::Column,
        Style::surface(&theme),
        vec![
            backend.text("Portable counter", text_style),
            count_text,
            controls,
            keyed,
        ],
    )
}
