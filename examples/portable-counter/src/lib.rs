//! One component source driving both the GPUI and zgx proof leaves.

use std::cell::RefCell;
use std::rc::Rc;

use rake::portable::{Backend, Capability, Cx, Memo, Setup, Signal};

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

/// Small labeled chip.
///
/// Reactive props arrive as `Memo` handles created once by the caller's setup,
/// so the chip re-renders on both eager (zgx) and retained (GPUI) backends
/// without the parent view rebuilding.
#[rake::component]
pub fn Badge<B: Backend>(text: Memo<String>, emphasized: Memo<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <span>
            if emphasized.get(cx) {
                <strong class="text-accent font-bold">{text.get(cx)}</strong>
            } else {
                <span class="text-ink-muted">{text.get(cx)}</span>
            }
        </span>
    }
}

/// Lays out its children in a wrapping row.
#[rake::component]
pub fn ActionBar<B: Backend>(children: rake::portable::Children<B>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-row gap-2 flex-wrap">{children}</div>
    }
}

/// One keyed row rendered through a nested component tag.
///
/// `value` is tracked so prop updates reach the memoized badge text; `count`
/// is a `Signal` handle, which keeps the highlight reactive on eager backends
/// whose root build runs once.
#[rake::component]
pub fn CounterRow<B: Backend>(
    #[prop(track)] value: u32,
    count: Signal<u32>,
    cx: &mut Setup<B>,
) -> B::View {
    let badge_text = cx.memo(move |cx| format!("Row {}", value.get(cx)));
    let highlighted = cx.memo(move |cx| value.get(cx) == count.get(cx));

    rake::view! { cx =>
        <li class="flex-row gap-1 opacity-[0.95]">
            <Badge text={badge_text} emphasized={highlighted} />
            <strong>{value.get(cx)}</strong>
        </li>
    }
}

/// Counter with a signal-bound label, child components, and a keyed row list.
#[rake::component]
pub fn Counter<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let rows = cx.signal(vec![1_u32, 2, 3]);
    let next = cx.signal(4_u32);
    let badge_text = cx.memo(move |cx| format!("count is {}", count.get(cx)));
    let badge_emphasized = cx.memo(move |cx| count.get(cx) % 2 == 0);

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
                <Badge text={badge_text} emphasized={badge_emphasized} />
            </article>
            if B::supports(Capability::Inspection) {
                <p class="text-accent">"GPUI inspection capability is enabled"</p>
            } else {
                <p class="text-ink-muted">"zgx exposes no inspection capability yet"</p>
            }
            <ActionBar>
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
            </ActionBar>
            <ul id="rows" class="flex flex-col gap-1 overflow-y-scroll max-h-40 p-1">
                for row in rows.get(cx) {
                    <CounterRow id={row} value={row} count={count} />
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

/// Direct-lowering proof leaf.
///
/// [`direct_leaf_setup`] installs the leaf's signals once; [`DirectLeaf::view`]
/// re-runs the portable lowering on every render. This mirrors the setup/view
/// split the RFC proposes for `#[rake::component]` under direct lowering: the
/// production component macro will generate the same two-phase shape.
#[derive(Clone)]
pub struct DirectLeaf {
    /// Incremented by the increment button.
    pub count: Signal<u32>,
    /// Keyed row values.
    pub rows: Signal<Vec<u32>>,
    /// Next row value.
    pub next: Signal<u32>,
}

/// Installs the leaf's signals once, before the first construction pass.
pub fn direct_leaf_setup<B: Backend>(cx: &mut Setup<B>) -> DirectLeaf {
    DirectLeaf {
        count: cx.signal(0_u32),
        rows: cx.signal(vec![1_u32, 2, 3]),
        next: cx.signal(4_u32),
    }
}

impl DirectLeaf {
    /// Backend-generic view lowered through `view!(portable cx => ...)`.
    ///
    /// Exercises containers, classes, static and bound text, buttons,
    /// conditionals, and a keyed list — the same portable vocabulary `Counter`
    /// uses, minus component-macro sugar.
    pub fn view<B: Backend>(&self, cx: &mut Setup<B>) -> B::View {
        let count = self.count;
        let rows = self.rows;
        let next = self.next;

        rake::view! { portable cx =>
            <section class="flex flex-col gap-2 p-3 w-full">
                <h2 class="font-bold text-lg">"Direct lowering"</h2>
                <p class="text-[#444444]">
                    "Count: "
                    {count.get(cx)}
                    " ("
                    {count.get(cx) * 2}
                    ")"
                </p>
                <div class="flex flex-row gap-2">
                    <button
                        id="increment"
                        aria-label="Increment"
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
                </div>
                if count.get(cx).is_multiple_of(2) {
                    <p class="text-[#666666]">"even"</p>
                } else {
                    <p class="text-[#666666]">"odd"</p>
                }
                <ul class="flex flex-col gap-1">
                    for row in rows.get(cx) {
                        <li id={row} class="flex-row gap-1">
                            <span>"Row "</span>
                            <strong>{row}</strong>
                        </li>
                    }
                </ul>
            </section>
        }
    }
}

/// A `view!` helper invoked more than once under one owner.
///
/// Both invocations share source locations; the backend's
/// `(owner, location, occurrence)` identity must keep their reactive state
/// separate.
pub fn twin_card<B: Backend>(cx: &mut Setup<B>, label: Signal<u32>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex-row gap-1">
            <span>"card "</span>
            {label.get(cx)}
        </div>
    }
}
