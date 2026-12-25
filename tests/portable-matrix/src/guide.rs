//! The portable samples of `docs/guides/portable-views.md`.
//!
//! The guide copies the marked regions; `tests/guide.rs` fails when the two
//! differ.

use rake::portable::{Backend, Setup, Signal};

// snippet:component
/// A titled card around whatever the caller puts in it.
#[rake::component]
pub fn Panel<B: Backend>(
    title: String,
    children: rake::portable::Children<B>,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { cx =>
        <section class="flex flex-col gap-2 p-4 rounded-card border border-line">
            <h2 class="text-heading">{title}</h2>
            <div class="flex flex-col gap-1">{children}</div>
        </section>
    }
}

/// The body runs once per instance; the signals live as long as it does.
#[rake::component]
pub fn Tally<B: Backend>(step: u32, cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let label = cx.memo(move |cx| format!("Count: {}", count.get(cx)));

    rake::view! { cx =>
        <Panel title={"Tally".to_owned()}>
            <p>{label.get(cx)}</p>
            <button
                id="add"
                aria-label="Add"
                on:click={
                    move |cx| {
                        count.update(cx, |count| *count += step);
                    }
                }
            >
                "Add"
            </button>
        </Panel>
    }
}
// end snippet

// snippet:plan
/// Items of a keyed loop are compared to tell which rows changed.
#[derive(Clone, PartialEq)]
pub struct Plan {
    id: u32,
    name: &'static str,
}
// end snippet

// snippet:markup
#[rake::component]
pub fn Signup<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let name = cx.signal(String::new());
    let agreed = cx.signal(false);
    let status = cx.signal(String::new());
    let waiting = cx.memo(move |cx| !agreed.get(cx));

    let plans = cx.signal(vec![
        Plan {
            id: 1,
            name: "Free",
        },
        Plan {
            id: 2,
            name: "Team",
        },
    ]);

    rake::view! { cx =>
        <div class="flex flex-col gap-2 p-4">
            <h2 class="text-heading">"Sign up"</h2>
            <input
                aria-label="Name"
                placeholder="Your name"
                value={name}
                on:input={move |event, cx| status.set(cx, format!("Typing {}", event.text))}
            />
            <div
                id="terms"
                role="checkbox"
                aria-label="Accept the terms"
                aria-checked={agreed.get(cx)}
                class="px-2 py-1 rounded-control border border-line hover:bg-surface-raised focus-ring"
                on:click={
                    move |cx| {
                        agreed.update(cx, |agreed| *agreed = !*agreed);
                    }
                }
            >
                "Accept the terms"
            </div>
            <ul class="flex flex-col gap-1">
                for plan in plans.get(cx) {
                    <li id={plan.id}>{plan.name}</li>
                }
            </ul>
            <button
                id="join"
                aria-label="Join"
                class="px-3 py-2 rounded-control border border-line disabled:opacity-50"
                disabled={waiting.get(cx)}
                on:click={move |cx| status.set(cx, "Joined".to_owned())}
            >
                "Join"
            </button>
            if agreed.get(cx) {
                <p class="text-ink-muted">"Thank you"</p>
            }
            <p>{status.get(cx)}</p>
        </div>
    }
}
// end snippet

// snippet:signal-prop
/// A `Signal` passed down is a shared handle: either side may write it.
#[rake::component]
pub fn Disclosure<B: Backend>(open: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-1">
            <button
                id="details"
                aria-label="Details"
                on:click={
                    move |cx| {
                        open.update(cx, |open| *open = !*open);
                    }
                }
            >
                "Details"
            </button>
            if open.get(cx) {
                <p>"Shown"</p>
            }
        </div>
    }
}
// end snippet

// snippet:button-markup
/// Markup in a button is laid out as in a `div`, and `aria-label` names it.
#[rake::component]
pub fn Star<B: Backend>(starred: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    let label = cx.memo(move |cx| if starred.get(cx) { "Unstar" } else { "Star" });

    rake::view! { cx =>
        <button
            id="star"
            aria-label={label.get(cx)}
            class="flex flex-row items-center gap-2 px-3 py-2 rounded-control border border-line"
            on:click={
                move |cx| {
                    starred.update(cx, |starred| *starred = !*starred);
                }
            }
        >
            <span class="text-accent">"★"</span>
            <span>{label.get(cx)}</span>
        </button>
    }
}
// end snippet

// snippet:children-after
#[rake::component]
pub fn Card<B: Backend>(
    heading: String,
    children: rake::portable::Children<B>,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-2">
            <h2>{heading}</h2>
            <div>{children}</div>
        </div>
    }
}
// end snippet
