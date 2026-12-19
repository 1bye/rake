//! One component source driving both the GPUI and zgx proof leaves.

use std::cell::RefCell;
use std::rc::Rc;

use rake::portable::{Backend, Capability, Cx, Setup, Signal};

#[derive(Clone, Copy)]
struct Handles {
    count: Signal<u32>,
    rows: Signal<Vec<u32>>,
    next: Signal<u32>,
}

/// Shared control state installed by the component for development commands.
///
/// The proof leaves use this handle to drive the exact same signal mutations
/// as the buttons in the shared view. It is intentionally not part of the
/// view tree; renderers still receive only the shared `Counter` component.
#[derive(Clone, Default)]
pub struct CounterControl {
    handles: Rc<RefCell<Option<Handles>>>,
}

impl CounterControl {
    fn handles(&self) -> Option<Handles> {
        *self.handles.borrow()
    }

    fn install(&self, count: Signal<u32>, rows: Signal<Vec<u32>>, next: Signal<u32>) {
        *self.handles.borrow_mut() = Some(Handles { count, rows, next });
    }

    /// Increments the counter and returns the formatted state.
    pub fn increment(&self, cx: &mut Cx) -> Option<String> {
        let handles = self.handles()?;

        handles.count.update(cx, |value| *value += 1);

        self.state(cx)
    }

    /// Appends the next row and returns the formatted state.
    pub fn add_row(&self, cx: &mut Cx) -> Option<String> {
        let handles = self.handles()?;
        let value = handles.next.get(cx);

        handles.rows.update(cx, |rows| rows.push(value));
        handles.next.update(cx, |next| *next += 1);

        self.state(cx)
    }

    /// Reverses the rows and returns the formatted state.
    pub fn reverse(&self, cx: &mut Cx) -> Option<String> {
        let handles = self.handles()?;

        handles.rows.update(cx, |rows| rows.reverse());

        self.state(cx)
    }

    /// Removes the last row and returns the formatted state.
    pub fn remove_row(&self, cx: &mut Cx) -> Option<String> {
        let handles = self.handles()?;

        handles.rows.update(cx, |rows| {
            rows.pop();
        });

        self.state(cx)
    }

    /// Formats the current observable counter state.
    pub fn state(&self, cx: &Cx) -> Option<String> {
        let handles = self.handles()?;
        let count = handles.count.get(cx);
        let rows = handles.rows.get(cx);

        Some(format!("count={count}; rows={rows:?}"))
    }
}

/// Counter with a signal-bound label and a keyed row list.
#[rake::component]
pub fn Counter<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let rows = cx.signal(vec![1_u32, 2, 3]);
    let next = cx.signal(4_u32);

    if let Some(control) = cx.cx().context::<CounterControl>() {
        control.install(count, rows, next);
    }

    rake::view! { cx =>
        <section class="flex flex-col gap-4 p-4 w-full bg-surface text-ink">
            <h1 class="text-heading">"Portable counter"</h1>
            <article
                class="flex flex-col gap-1 rounded-card border border-line p-2 bg-surface-raised"
            >
                <p>
                    <span>"Shared source, "</span>
                    <strong>"typed portable styles"</strong>
                    <em>", two backends"</em>
                </p>
                <p>"Count: " {count.get(cx)}</p>
            </article>
            if B::supports(Capability::Inspection) {
                <p class="text-accent">"GPUI inspection capability is enabled"</p>
            } else {
                <p class="text-ink-muted">"zgx exposes no inspection capability yet"</p>
            }
            <button
                id="increment"
                aria-label="Increment"
                class="rounded-control border border-line bg-surface-raised px-3 py-2 text-body"
                on:click={
                    move |cx| {
                        count.update(cx, |value| *value += 1);
                    }
                }
            >
                "Increment"
            </button>
            <button
                id="add-row"
                aria-label="Add row"
                class="rounded-control border border-line bg-surface-raised px-3 py-2 text-body"
                on:click={
                    move |cx| {
                        let value = next.get(cx);
                        rows.update(cx, |rows| rows.push(value));
                        next.update(cx, |next| *next += 1);
                    }
                }
            >
                "Add row"
            </button>
            <button
                id="reverse"
                aria-label="Reverse"
                class="rounded-control border border-line bg-surface-raised px-3 py-2 text-body"
                on:click={
                    move |cx| {
                        rows.update(cx, |rows| rows.reverse());
                    }
                }
            >
                "Reverse"
            </button>
            <button
                id="remove"
                aria-label="Remove"
                class="rounded-control border border-line bg-surface-raised px-3 py-2 text-body"
                on:click={
                    move |cx| {
                        rows.update(cx, |rows| {
                            rows.pop();
                        });
                    }
                }
            >
                "Remove"
            </button>
            <ul id="rows" class="flex flex-col gap-1 overflow-y-scroll max-h-40 p-1">
                for row in rows.get(cx) {
                    <li id={row} class="flex-row gap-1 opacity-[0.95]">
                        <span>"Row "</span>
                        <strong>{row}</strong>
                    </li>
                }
            </ul>
            <p class="text-ink-muted">
                "Line one"
                <br/>
                "line two"
            </p>
        </section>
    }
}
