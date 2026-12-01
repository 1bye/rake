//! Experimental HTML-like views with retained entities, typed actions and keyboard controls.

use rake::App;
use rake::gpui::prelude::*;

use rake::gpui::{
    self, Context, Entity, FocusHandle, KeyBinding, ScrollHandle, SharedString, Window, div, rgb,
};

use rake::overlay::{
    AnchorState, Dialog, OverlayAnchor, OverlayHost, OverlayHostState, OverlayState, Popover,
};

mod components;
mod documents;
mod inputs;
#[cfg(feature = "i18n")]
mod locale_demo;

#[derive(Clone, rake::Theme)]
struct Colors {
    surface: gpui::Rgba,
    ink: gpui::Rgba,
    hover: gpui::Rgba,
    panel: gpui::Rgba,
    line: gpui::Rgba,
    accent: gpui::Rgba,
    accent_focus: gpui::Rgba,
    focus: gpui::Rgba,
    success: gpui::Rgba,
    warning: gpui::Rgba,
}

impl Colors {
    fn dark() -> Self {
        Self {
            panel: rgb(0x22323d),
            line: rgb(0x61717c),
            accent: rgb(0x365849),
            accent_focus: rgb(0x46715e),
            focus: rgb(0x526857),
            success: rgb(0xb9dcbd),
            warning: rgb(0x6b4939),
            surface: rgb(0x18232b),
            ink: rgb(0xf0f4e8),
            hover: rgb(0x365849),
        }
    }

    fn light() -> Self {
        Self {
            panel: rgb(0xffffff),
            line: rgb(0x93a39d),
            accent: rgb(0xd4e3d8),
            accent_focus: rgb(0xb4cebe),
            focus: rgb(0xadc7b2),
            success: rgb(0x365849),
            warning: rgb(0xebcdbb),
            surface: rgb(0xf0f4e8),
            ink: rgb(0x18232b),
            hover: rgb(0xc7d8ca),
        }
    }

    fn install(dark: bool, cx: &mut gpui::App) {
        let (colors, mut semantic) = if dark {
            (Self::dark(), rake::theme::Semantic::dark())
        } else {
            (Self::light(), rake::theme::Semantic::light())
        };

        semantic.foreground = colors.ink.into();
        semantic.muted_foreground = colors.ink.into();
        semantic.surface = colors.panel.into();
        semantic.accent = colors.accent.into();

        rake::theme::install(cx, colors);
        rake::theme::install(cx, semantic);
    }
}

rake::theme!(Colors);

gpui::actions!(
    counter,
    [
        /// Increments an unlocked counter.
        Increment,
        /// Resets an unlocked counter.
        Reset,
        /// Toggles the history panel.
        ToggleHistory,
        /// Reverses the retained history rows.
        ReverseHistory,
        /// Toggles counter editing availability.
        ToggleLocked,
        /// Switches the ambient light/dark theme.
        ToggleTheme,
        /// Activates a retained history row.
        BumpRow,
    ]
);

struct HistoryItem {
    count: usize,
    clicks: usize,
    focus: FocusHandle,
}

impl HistoryItem {
    fn bump(&mut self, _: &BumpRow, _: &mut Window, cx: &mut Context<Self>) {
        self.clicks += 1;
        cx.notify();
    }
}

impl Render for HistoryItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        rake::native_view! {
            <li class="px-3 py-1 rounded-md bg-surface">
                <button
                    focus={&self.focus}
                    key-context="HistoryItem"
                    on:BumpRow={cx.listener(Self::bump)}
                    aria-label={format!("Count {}, row clicks {}", self.count, self.clicks)}
                    aria-keyshortcuts="B"
                    class="focus-visible:bg-accent"
                    on:click={|_, window, cx| window.dispatch_action(Box::new(BumpRow), cx)}
                >
                    {format!("Reached {} · row clicks: {}", self.count, self.clicks)}
                </button>
            </li>
        }
    }
}

struct Counter {
    count: usize,
    history: Vec<Entity<HistoryItem>>,
    show_history: bool,
    newest_first: bool,
    locked: bool,
    dark: bool,
    focus: FocusHandle,
    history_scroll: ScrollHandle,
    overlays: OverlayHostState,
    actions_anchor: AnchorState,
    actions_popup: OverlayState,
    documents_dialog: OverlayState,
    show_inputs: bool,
    inputs: Entity<inputs::Inputs>,
    documents: Entity<documents::Documents>,
    actions_hint: Entity<components::ActionsHint>,
}

impl Counter {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Colors::install(true, cx);
        let focus = cx.focus_handle();

        window.focus(&focus, cx);

        let overlays = OverlayHostState::new(cx);

        Self {
            actions_anchor: overlays.anchor(),
            actions_popup: overlays.popover(cx),
            documents_dialog: overlays.dialog(cx),
            show_inputs: false,
            inputs: cx.new(|cx| inputs::Inputs::new(window, cx)),
            documents: cx.new(|cx| documents::Documents::new(cx)),
            actions_hint: cx.new(|_| components::ActionsHint),
            overlays,
            count: 0,
            history: Vec::new(),
            show_history: true,
            newest_first: true,
            locked: false,
            dark: true,
            focus,
            history_scroll: ScrollHandle::new(),
        }
    }

    fn increment(&mut self, _: &Increment, _: &mut Window, cx: &mut Context<Self>) {
        if self.locked {
            return;
        }

        self.count += 1;
        let count = self.count;

        self.history.push(cx.new(|cx| HistoryItem {
            count,
            clicks: 0,
            focus: cx.focus_handle(),
        }));

        if self.history.len() > 5 {
            self.history.remove(0);
        }

        cx.notify();
    }

    fn reset(&mut self, _: &Reset, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked || self.count == 0 {
            return;
        }

        self.count = 0;
        // The focused history row may be removed below; keep keyboard dispatch live.
        window.focus(&self.focus, cx);
        self.history.clear();
        cx.notify();
    }

    fn toggle_history(&mut self, _: &ToggleHistory, window: &mut Window, cx: &mut Context<Self>) {
        self.show_history = !self.show_history;

        if !self.show_history {
            window.focus(&self.focus, cx);
        }

        cx.notify();
    }

    fn reverse_history(&mut self, _: &ReverseHistory, _: &mut Window, cx: &mut Context<Self>) {
        if self.history.len() < 2 {
            return;
        }

        self.newest_first = !self.newest_first;
        cx.notify();
    }

    fn toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        self.dark = !self.dark;
        Colors::install(self.dark, cx);
        cx.notify();
    }

    fn toggle_locked(&mut self, _: &ToggleLocked, _: &mut Window, cx: &mut Context<Self>) {
        self.locked = !self.locked;
        cx.notify();
    }
}

impl Counter {
    fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = &window;

        if self.show_inputs {
            return rake::native_view! {
                <div
                    class="size-full flex flex-col items-center justify-center p-6 bg-surface text-ink"
                    tab-navigation={true}
                >
                    <div class="w-full max-w-[600px] flex flex-col gap-3">
                        <h1>"Base text inputs"</h1>
                        <view entity={&self.inputs} />
                        <button
                            id="close-inputs"
                            class="px-4 py-2 rounded-md border border-line focus-visible:bg-accent"
                            on:click={
                                cx.listener(|this, _, window, cx| {
                                    this.show_inputs = false;
                                    window.focus(&this.focus, cx);
                                    cx.notify();
                                })
                            }
                        >
                            Back to counter
                        </button>
                    </div>
                </div>
            }.into_any_element();
        }

        let reset_disabled = self.locked || self.count == 0;

        let increment_shortcut = if cfg!(target_os = "macos") {
            "Meta+I"
        } else {
            "Control+I"
        };

        rake::native_view! {
            <div
                class="size-full flex flex-col items-center justify-center p-6 bg-surface text-ink"
                role={gpui::accesskit::Role::Group}
                aria-label="Counter"
                focus={&self.focus}
                key-context="Counter"
                tab-navigation={true}
                on:Increment={cx.listener(Self::increment)}
                on:Reset={cx.listener(Self::reset)}
                on:ToggleHistory={cx.listener(Self::toggle_history)}
                on:ReverseHistory={cx.listener(Self::reverse_history)}
                on:ToggleLocked={cx.listener(Self::toggle_locked)}
                on:ToggleTheme={cx.listener(Self::toggle_theme)}
            >
                <components::Card
                    id={"counter-card".into()}
                    header={
                        <div class="flex flex-col gap-2">
                            <h1>HTML-like views. Native GPUI.</h1>
                            <p class="text-sm">
                                <strong>Typed components.</strong> Retained state. <em>Native actions.</em>
                            </p>
                        </div>
                    }
                    footer={
                        Some(rake::native_view! {
                            <p class="text-xs">
                                Card header and footer are typed slots; its body contains retained history views.
                            </p>
                        }.into_any_element())
                    }
                >
                    <components::Badge
                        id={"editing-status".into()}
                        label={
                            if self.locked {
                                "Locked".into()
                            } else {
                                "Editing enabled".into()
                            }
                        }
                        highlighted={self.locked}
                    />
                    <p class="text-3xl font-bold">Count: {self.count.to_string()}</p>

                    if self.locked {
                        <p>Counter locked. Increment and Reset are disabled.</p>
                    } else if self.count == 0 {
                        <p>Click Increment to get started.</p>
                        <p id="selectable-guide" select-text>
                            "Select and copy this "
                            <strong>"styled paragraph"</strong>
                            " with a "
                            <a id="inline-guide" href="https://example.org/">
                                "working inline link that can wrap across lines"
                            </a>
                            "."
                        </p>
                        <a id="standalone-guide" href="https://example.org/">"Open the guide"</a>
                    } else {
                        <p>You have counted {self.count.to_string()} times.</p>
                    }

                    <p
                        class="text-sm"
                        wrap={true}
                        max-lines={2}
                        ellipsis={true}
                    >
                        <strong>Rich text preview.</strong> Count <span class="text-success">{self.count.to_string()}</span>: styled runs wrap together in one paragraph, including <em>italic text</em> and Unicode such as café, 你好 and {"🙂"}.
                        This preview stops at two lines, while the complete text remains available to accessibility.
                        More content demonstrates the ellipsis.
                    </p>
                    <p class="text-xs" wrap={false} ellipsis={true}>
                        <span class="font-semibold">Single-line title: </span>
                        A deliberately long document title that demonstrates truncation without splitting the text into separate layout elements or cutting through UTF-8 characters.
                    </p>

                    <div class="flex flex-row flex-wrap gap-2">
                        <button
                            id="increment"
                            disabled={self.locked}
                            aria-label="Increment counter"
                            aria-keyshortcuts={increment_shortcut}
                            class="px-4 py-2 rounded-md font-semibold disabled:opacity-40 bg-accent focus-visible:bg-accent-focus"
                            on:click={|_, window, cx| window.dispatch_action(Box::new(Increment), cx)}
                        >
                            Increment
                        </button>
                        <button
                            id="reset"
                            disabled={reset_disabled}
                            aria-keyshortcuts="Escape"
                            class="px-4 py-2 rounded-md border disabled:opacity-40 border-line focus-visible:bg-accent"
                            on:click={|_, window, cx| window.dispatch_action(Box::new(Reset), cx)}
                        >
                            Reset
                        </button>
                        <button
                            id="toggle-history"
                            class="px-4 py-2 rounded-md border border-line focus-visible:bg-accent"
                            aria-label={
                                if self.show_history {
                                    "Hide history"
                                } else {
                                    "Show history"
                                }
                            }
                            aria-expanded={self.show_history}
                            aria-keyshortcuts="H"
                            on:click={
                                |_, window, cx| window.dispatch_action(Box::new(ToggleHistory), cx)
                            }
                        >
                            if self.show_history {
                                Hide history
                            } else {
                                Show history
                            }
                        </button>
                        <OverlayAnchor state={self.actions_anchor.clone()}>
                            <button
                                id="actions"
                                aria-label="More actions"
                                aria-expanded={self.actions_popup.is_open()}
                                aria-description="Open actions or browse a virtualized list of 10,000 documents"
                                class="px-4 py-2 rounded-md border border-line focus-visible:bg-accent"
                                tooltip={
                                    {
                                        let hint = self.actions_hint.clone();
                                        move |_, _| hint.clone().into()
                                    }
                                }
                                on:click={
                                    cx.listener(|this, _, window, cx| {
                                        this.actions_popup.open(window, cx);
                                    })
                                }
                            >
                                More actions
                            </button>
                        </OverlayAnchor>
                        <button
                            id="toggle-lock"
                            class="px-4 py-2 rounded-md border border-line focus-visible:bg-accent"
                            aria-label={
                                if self.locked {
                                    "Unlock counter"
                                } else {
                                    "Lock counter"
                                }
                            }
                            aria-keyshortcuts="L"
                            on:click={
                                |_, window, cx| window.dispatch_action(Box::new(ToggleLocked), cx)
                            }
                        >
                            if self.locked {
                                Unlock counter
                            } else {
                                Lock counter
                            }
                        </button>
                    </div>
                    <button
                        class="px-4 py-2 rounded-md hover:bg-hover focus-visible:bg-hover"
                        aria-keyshortcuts="T"
                        on:click={|_, window, cx| window.dispatch_action(Box::new(ToggleTheme), cx)}
                    >
                        Switch theme
                    </button>
                    <button
                        id="try-inputs"
                        class="px-4 py-2 rounded-md border border-line focus-visible:bg-accent"
                        on:click={
                            cx.listener(|this, _, _, cx| {
                                this.show_inputs = true;
                                cx.notify();
                            })
                        }
                    >
                        Try text inputs
                    </button>
                    <p class="text-xs">
                        "⌘/Ctrl+I: increment · Esc: reset · H: history · R: reorder · L: lock"
                    </p>

                    if self.show_history {
                        <section class="flex flex-col gap-2">
                            <div class="flex flex-row items-center justify-between">
                                <h2 class="text-lg">Recent counts</h2>
                                <button
                                    id="reverse-history"
                                    disabled={self.history.len() < 2}
                                    aria-keyshortcuts="R"
                                    class="text-sm px-3 py-1 rounded-md border disabled:opacity-40 border-line focus-visible:bg-accent"
                                    on:click={
                                        |_, window, cx|
                                            window.dispatch_action(Box::new(ReverseHistory), cx)
                                        }
                                >
                                    Reverse order
                                </button>
                            </div>
                            <p class="text-xs">
                                Click a row, then press R: its state and focus follow it. B activates the focused row.
                            </p>
                            if self.history.is_empty() {
                                <p>No entries yet.</p>
                            }
                            <ul
                                class="flex flex-col gap-1 max-h-[150px] overflow-y-scroll"
                                scroll={&self.history_scroll}
                            >
                                if self.newest_first {
                                    for item in self.history.iter().rev() {
                                        <view entity={&item} />
                                    }
                                } else {
                                    for item in &self.history {
                                        <view entity={&item} />
                                    }
                                }
                            </ul>
                        </section>
                    }

                    {
                        div()
                            .text_xs()
                            .child("Existing GPUI elements embed with {expression}.")
                    }
                </components::Card>
            </div>
        }.into_any_element()
    }
}

impl Render for Counter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = self.content(window, cx).into_any_element();

        let footer = rake::native_view! {
            <div class="flex flex-row gap-2">
                <button
                    class="px-3 py-2 rounded-md border border-line focus-visible:bg-accent"
                    on:click={
                        cx.listener(|this, _, window, cx| {
                            this.documents
                                .update(cx, |documents, cx| documents.jump(4_999, window, cx));
                        })
                    }
                >
                    Jump to 5,000
                </button>
                <button
                    class="px-3 py-2 rounded-md border border-line focus-visible:bg-accent"
                    on:click={
                        cx.listener(|this, _, window, cx| {
                            this.documents_dialog.close(window, cx);
                        })
                    }
                >
                    Close
                </button>
            </div>
        }
        .into_any_element();

        let view = &*self;

        rake::native_view! {
            <OverlayHost state={view.overlays.clone()} body={body}>
                <Popover state={view.actions_popup.clone()} anchor={view.actions_anchor.clone()}>
                    <p class="font-semibold">Document actions</p>
                    <button
                        disabled={view.locked}
                        class="px-3 py-2 rounded-md bg-accent focus-visible:bg-focus disabled:opacity-40"
                        on:click={
                            cx.listener(|this, _, window, cx| {
                                this.actions_popup.close(window, cx);
                                this.increment(&Increment, window, cx);
                            })
                        }
                    >
                        Increment counter
                    </button>
                    <button
                        class="px-3 py-2 rounded-md border border-line focus-visible:bg-accent"
                        on:click={
                            cx.listener(|this, _, window, cx| {
                                this.documents_dialog.open(window, cx);
                            })
                        }
                    >
                        Browse 10,000 documents
                    </button>
                    <button
                        class="px-3 py-2 rounded-md focus-visible:bg-accent"
                        on:click={
                            cx.listener(|this, _, window, cx| {
                                this.actions_popup.close(window, cx);
                            })
                        }
                    >
                        Close actions
                    </button>
                </Popover>
                <Dialog
                    state={view.documents_dialog.clone()}
                    title={SharedString::from("Document browser")}
                    footer={Some(footer)}
                >
                    <view entity={&view.documents} />
                </Dialog>
            </OverlayHost>
        }
    }
}

/// Configures the same macro-authored view on native and browser hosts.
pub fn application() -> App {
    App::new("com.example.rake.view")
        .control(rake::control::ControlConfig::FromEnvironment)
        .root(|_, window, cx| mount_counter(window, cx))
}

fn mount_counter(window: &mut Window, cx: &mut gpui::App) -> gpui::AnyView {
    let increment = if cx.platform_info().os == gpui::OperatingSystem::Mac {
        "cmd-i"
    } else {
        "ctrl-i"
    };

    cx.bind_keys([
        KeyBinding::new(increment, Increment, Some("Counter")),
        KeyBinding::new("escape", Reset, Some("Counter")),
        KeyBinding::new("h", ToggleHistory, Some("Counter")),
        KeyBinding::new("r", ReverseHistory, Some("Counter")),
        KeyBinding::new("l", ToggleLocked, Some("Counter")),
        KeyBinding::new("t", ToggleTheme, Some("Counter")),
        KeyBinding::new("b", BumpRow, Some("HistoryItem")),
    ]);

    cx.new(|cx| Counter::new(window, cx)).into()
}

#[rake::app]
fn app() -> impl rake::__private::AppFactoryOutput {
    #[cfg(feature = "i18n")]
    return locale_demo::application();

    #[cfg(not(feature = "i18n"))]
    application()
}

#[cfg(all(test, feature = "view-test-support"))]
mod tests;
