//! One component source driving both the GPUI and zgx proof leaves.

use rake::portable::{Backend, Setup};

/// Counter with a signal-bound label and a keyed row list.
#[rake::component]
pub fn Counter<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let rows = cx.signal(vec![1_u32, 2, 3]);
    let next = cx.signal(4_u32);

    rake::view! { cx =>
        <section class="flex flex-col gap-4 p-4">
            <p>"Portable counter"</p>
            <p>"Count: " {count.get(cx)}</p>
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
            <button
                id="reverse"
                aria-label="Reverse"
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
            <div id="rows" class="flex flex-col gap-1">
                for row in rows.get(cx) {
                    <div id={row}>
                        <p>"Row " {row}</p>
                    </div>
                }
            </div>
        </section>
    }
}
