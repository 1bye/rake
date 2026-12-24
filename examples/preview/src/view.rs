//! The preview screen, written once for every backend. Only the window
//! backdrop is native, so the host owns that effect and shares the choice.

use rake::portable::{Backend, Setup, Signal};

/// Rows of the scroll region.
const ROWS: u32 = 40;

/// A click counter, a backdrop toggle and a scrolling list.
///
/// The ids are what `scripts/test-preview-native.py` looks up in the inspector.
#[rake::component]
pub fn PreviewScreen<B: Backend>(blurred: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    let count = cx.signal(0_u32);
    let clicks = cx.memo(move |cx| format!("Clicks: {}", count.get(cx)));

    let backdrop = cx.memo(move |cx| {
        if blurred.get(cx) {
            "Backdrop: native blur".to_owned()
        } else {
            "Backdrop: opaque".to_owned()
        }
    });

    // The labels change, and a portable `button` takes static text only, so
    // both controls are elements with the button role.
    rake::view! { cx =>
        <div id="preview-root" class="size-full flex flex-col p-6 gap-4 bg-surface text-ink">
            <h1 class="text-2xl">"Native macOS preview"</h1>
            <p>"The translucent area uses the real macOS window backdrop."</p>
            <div class="flex gap-3">
                <div
                    id="preview-increment"
                    role="button"
                    aria-label={clicks.get(cx)}
                    class="flex flex-row items-center justify-center px-4 py-2 rounded-md bg-accent cursor-pointer"
                    on:click={
                        move |cx| {
                            count.update(cx, |count| *count += 1);
                        }
                    }
                >
                    {clicks.get(cx)}
                </div>
                <div
                    id="preview-blur"
                    role="button"
                    aria-label={backdrop.get(cx)}
                    class="flex flex-row items-center justify-center px-4 py-2 rounded-md bg-accent cursor-pointer"
                    on:click={
                        move |cx| {
                            blurred.update(cx, |blurred| *blurred = !*blurred);
                        }
                    }
                >
                    {backdrop.get(cx)}
                </div>
            </div>
            <div id="preview-scroll" class="flex-1 min-h-0 overflow-y-scroll flex flex-col">
                // Keyed rows sit in a column of their own, which the parent's
                // gap does not reach, so each row carries its spacing.
                for row in (1..=ROWS).collect::<Vec<_>>() {
                    <p
                        id={format!("preview-row-{row}")}
                        class="p-3 mb-2 rounded-md bg-surface-raised"
                    >
                        {format!("Scrollable row {row}")}
                    </p>
                }
            </div>
        </div>
    }
}
