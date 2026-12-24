//! What is left to rewrite once a component has its backend parameter.

use rake::portable::{Backend, Setup, Signal};

#[rake::component]
pub fn Card<B: Backend>(
    heading: String,
    children: Vec<AnyElement>,
    cx: &mut Setup,
) -> impl IntoElement {
    view! {
        gpui cx =>
        <div class="flex flex-col gap-2">
            <h2>{heading}</h2>
            <div>{children}</div>
        </div>
    }
}

#[rake::component]
pub fn Toggle<B: Backend>(open: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake_zgx::view! {
        <button
            id="toggle"
            aria-label="Toggle"
            on:click={
                move |cx| {
                    open.update(cx, |open| *open = !*open);
                }
            }
        >
            "Toggle"
        </button>
    }
}
