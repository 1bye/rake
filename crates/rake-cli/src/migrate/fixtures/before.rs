//! A GPUI component the codemod can move to every backend by itself.

use rake::reactive::Setup;

#[rake::component]
pub fn Greeting(title: String, start: u32, cx: &mut Setup) -> impl IntoElement {
    let taps = cx.signal(0_u32);
    let total = cx.memo(move |cx| start + taps.get(cx));

    view! {
        <div class="flex flex-col gap-2 p-4">
            <h2>{title}</h2>
            <span>"Total " {total}</span>
            <button on:click={move |_, _, cx| taps.update(cx, |taps| *taps += 1)}>"Tap"</button>
            <button on:click={move |_, _, cx| taps.set(cx, 0)}>"Reset"</button>
        </div>
    }
}
