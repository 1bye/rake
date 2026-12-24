//! A GPUI component the codemod can move to every backend by itself.

#[rake::component]
pub fn Greeting<B: rake::portable::Backend>(
    title: String,
    start: u32,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    let taps = cx.signal(0_u32);
    let total = cx.memo(move |cx| start + taps.get(cx));

    rake::view! {
        <div class="flex flex-col gap-2 p-4">
            <h2>{title}</h2>
            <span>"Total " {total.get(cx)}</span>
            <button
                id="tap"
                aria-label="Tap"
                on:click={
                    move |cx| {
                        taps.update(cx, |taps| *taps += 1);
                    }
                }
            >
                "Tap"
            </button>
            <button
                id="reset"
                aria-label="Reset"
                on:click={
                    move |cx| {
                        taps.set(cx, 0);
                    }
                }
            >
                "Reset"
            </button>
        </div>
    }
}
