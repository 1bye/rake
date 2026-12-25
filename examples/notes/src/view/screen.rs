//! The Fieldnotes screen, written once for every backend.
//!
//! The host owns the notebook, the keyboard shortcuts and the text editors,
//! which have no portable form. It describes what to show in a [`Screen`],
//! provides the editors as [`Editors`] context and carries out each [`Intent`].

use rake::portable::{Backend, ClickEvent, Cx, Memo, Setup, Signal};
use std::rc::Rc;

/// Which notes the list shows.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Collection {
    /// Every note that is not archived.
    #[default]
    All,
    /// Pinned notes that are not archived.
    Pinned,
    /// Archived notes.
    Archive,
}

impl Collection {
    /// The sidebar order.
    pub const EVERY: [Self; 3] = [Self::All, Self::Pinned, Self::Archive];

    /// The visible name.
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All notes",
            Self::Pinned => "Pinned",
            Self::Archive => "Archive",
        }
    }

    const fn id(self) -> &'static str {
        match self {
            Self::All => "notes.all",
            Self::Pinned => "notes.pinned",
            Self::Archive => "notes.archive",
        }
    }
}

/// What the person asked of the host.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    /// Create a note and start on its title.
    NewNote,
    /// Open a note in the editors.
    Open(u64),
    /// Save now.
    Save,
    /// Close the recovery notice.
    DismissNotice,
    /// Pin or unpin a note.
    Pin(u64),
    /// Archive or restore a note.
    Archive(u64),
    /// Copy the open note as Markdown.
    Copy,
    /// Try to open the library again.
    Retry,
}

/// Carries an [`Intent`] to the host.
pub type Dispatch = Rc<dyn Fn(Intent, &mut Cx)>;

/// One entry of the note list.
#[derive(Clone, PartialEq, Default)]
pub struct NoteRow {
    /// The note.
    pub id: u64,
    /// Its title, never empty.
    pub title: String,
    /// The first words of its body.
    pub preview: String,
    /// When it changed and how long it is.
    pub meta: String,
    /// Whether it is pinned.
    pub pinned: bool,
    /// Whether it is the open note.
    pub selected: bool,
}

/// The open note, apart from the text the editors hold.
#[derive(Clone, PartialEq)]
pub struct OpenNote {
    /// The note.
    pub id: u64,
    /// Whether it is pinned.
    pub pinned: bool,
    /// Whether it is archived.
    pub archived: bool,
    /// The line above the title.
    pub date: String,
    /// The word and character counts.
    pub counts: String,
}

/// Everything the screen shows, as the host last saw it.
#[derive(Clone, Default, PartialEq)]
pub struct Screen {
    /// Whether the library is open.
    pub ready: bool,
    /// The collection the rows belong to.
    pub collection: Collection,
    /// Notes in each collection, in [`Collection::EVERY`] order.
    pub counts: [usize; 3],
    /// The listed notes.
    pub rows: Vec<NoteRow>,
    /// Whether a search narrows the rows.
    pub searching: bool,
    /// The open note.
    pub open: Option<OpenNote>,
    /// Why the last save or load failed.
    pub error: Option<String>,
    /// What recovery did.
    pub notice: Option<String>,
    /// Whether changes are waiting to be saved.
    pub dirty: bool,
    /// Whether the title refused more text.
    pub title_limit: bool,
    /// Whether the body refused more text.
    pub body_limit: bool,
    /// Whether the open note was just copied.
    pub copied: bool,
}

/// The text fields, which have no portable form. Each returns its whole native
/// view, with the box around it.
///
/// A property cannot name the backend, so the host provides these as context:
/// `setup.cx().provide(editors)`.
pub struct Editors<B: Backend> {
    /// The list's search field.
    pub search: Rc<dyn Fn() -> B::NativeView>,
    /// The open note's title.
    pub title: Rc<dyn Fn() -> B::NativeView>,
    /// The open note's body.
    pub body: Rc<dyn Fn() -> B::NativeView>,
}

impl<B: Backend> Clone for Editors<B> {
    fn clone(&self) -> Self {
        Self {
            search: Rc::clone(&self.search),
            title: Rc::clone(&self.title),
            body: Rc::clone(&self.body),
        }
    }
}

fn editors<B: Backend>(cx: &mut Setup<B>) -> Editors<B> {
    cx.cx()
        .context::<Editors<B>>()
        .expect("the host provides the editors")
}

fn click(send: &Dispatch, intent: Intent) -> impl FnMut(ClickEvent, &mut Cx) + 'static {
    let send = Rc::clone(send);

    move |_, cx| send(intent, cx)
}

/// The whole window: the library, or the wait for it.
#[rake::component]
pub fn NotesScreen<B: Backend>(
    screen: Signal<Screen>,
    collection: Signal<Collection>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    let ready = cx.memo(move |cx| screen.with(cx, |screen| screen.ready));

    rake::view! { cx =>
        <div class="size-full min-h-0 flex flex-col text-[13px] text-[#252d27] bg-[#fffefa]">
            if ready.get(cx) {
                <Workspace screen={screen} collection={collection} send={send.clone()} />
            } else {
                <Startup screen={screen} send={send.clone()} />
            }
        </div>
    }
}

#[rake::component]
fn Startup<B: Backend>(screen: Signal<Screen>, send: Dispatch, cx: &mut Setup<B>) -> B::View {
    let failed = cx.memo(move |cx| screen.with(cx, |screen| screen.error.is_some()));

    let status = cx.memo(move |cx| {
        screen.with(cx, |screen| {
            screen
                .error
                .clone()
                .unwrap_or_else(|| "Opening your workspace…".to_owned())
        })
    });

    rake::view! { cx =>
        <div
            id="notes.startup"
            class="size-full min-h-0 flex flex-col justify-center items-center gap-4 p-12"
        >
            <h1 class="min-w-0 text-[32px] font-semibold">"Fieldnotes"</h1>
            <p class="flex flex-col min-w-0 max-w-[500px] text-[#858b80]">{status.get(cx)}</p>
            if failed.get(cx) {
                <button
                    id="notes.retry-open"
                    class="flex flex-row items-center justify-center px-4 py-2 rounded-md bg-[#49674e] text-[#ffffff]"
                    on:click={click(&send, Intent::Retry)}
                >
                    "Try again"
                </button>
            }
            <p class="flex flex-col min-w-0 text-[12px] text-[#858b80]">
                "Your existing files will never be replaced by an empty library."
            </p>
        </div>
    }
}

#[rake::component]
fn Workspace<B: Backend>(
    screen: Signal<Screen>,
    collection: Signal<Collection>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    let help = cx.signal(false);

    rake::view! { cx =>
        <div id="notes.workspace" class="size-full min-h-0 flex flex-row">
            <Sidebar
                screen={screen}
                collection={collection}
                help={help}
                send={send.clone()}
            />
            <NoteList screen={screen} send={send.clone()} />
            <DocumentPane screen={screen} help={help} send={send.clone()} />
        </div>
    }
}

#[rake::component]
fn Sidebar<B: Backend>(
    screen: Signal<Screen>,
    collection: Signal<Collection>,
    help: Signal<bool>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    let shortcuts = if cfg!(target_os = "macos") {
        "⌘ N   New note\n⌘ F   Find a note\n⌘ S   Save now"
    } else {
        "Ctrl N   New note\nCtrl F   Find a note\nCtrl S   Save now"
    };

    rake::view! { cx =>
        <aside
            id="notes.sidebar"
            aria-label="Workspace"
            class="w-[190px] h-full shrink-0 flex flex-col border-r-1 p-5 bg-[#f0f1e9] border-[#e3e5dc]"
        >
            <header class="flex flex-row items-center gap-3 mb-8">
                <div
                    class="size-9 rounded-lg flex flex-row items-center justify-center text-[24px] bg-[#49674e] text-[#ffffff]"
                >
                    "f."
                </div>
                <h1 class="min-w-0 text-[20px] font-semibold">"Fieldnotes"</h1>
            </header>
            <div class="text-[10px] font-semibold mb-3 text-[#858b80]">"YOUR WORKSPACE"</div>
            <nav id="notes.collections" aria-label="Note collections" class="flex flex-col">
                for entry in Collection::EVERY {
                    <CollectionButton
                        id={entry.id()}
                        chosen={entry}
                        screen={screen}
                        collection={collection}
                    />
                }
            </nav>
            <button
                id="notes.new"
                aria-label="New note"
                class="flex flex-row items-center justify-center mt-5 px-3 py-3 rounded-md bg-[#49674e] text-[#ffffff]"
                on:click={click(&send, Intent::NewNote)}
            >
                "＋  New note"
            </button>
            <div class="flex-1" />
            <p class="flex flex-col min-w-0 text-[11px] leading-[22px] text-[#858b80]">
                {shortcuts}
            </p>
            <footer class="mt-5 pt-4 border-t-1 text-[11px] border-[#e3e5dc] text-[#858b80]">
                "●  On this device"
                <button
                    id="notes.help"
                    class="flex flex-row items-center justify-center mt-2 text-[11px] text-[#49674e]"
                    aria-expanded={help.get(cx)}
                    on:click={
                        move |cx| {
                            help.update(cx, |help| *help = !*help);
                        }
                    }
                >
                    "About & keyboard shortcuts"
                </button>
            </footer>
        </aside>
    }
}

/// The control keeps its identity while the box inside it changes its colors,
/// so choosing a collection does not move keyboard focus.
#[rake::component]
fn CollectionButton<B: Backend>(
    chosen: Collection,
    screen: Signal<Screen>,
    collection: Signal<Collection>,
    cx: &mut Setup<B>,
) -> B::View {
    let selected = cx.memo(move |cx| collection.get(cx) == chosen);
    let count = cx.memo(move |cx| screen.with(cx, |screen| screen.counts[chosen as usize]));

    rake::view! { cx =>
        <div
            id={chosen.id()}
            role="button"
            aria-label={chosen.label()}
            class="w-full flex flex-col mb-1 rounded-md cursor-pointer"
            on:click={move |cx| collection.set(cx, chosen)}
        >
            if selected.get(cx) {
                <div
                    class="w-full flex flex-row items-center justify-between px-3 py-3 rounded-md bg-[#e0e6da] text-[#49674e]"
                >
                    {chosen.label()}
                    <span class="text-[11px]">{count.get(cx)}</span>
                </div>
            } else {
                <div
                    class="w-full flex flex-row items-center justify-between px-3 py-3 rounded-md bg-[#f0f1e9] text-[#70796b]"
                >
                    {chosen.label()}
                    <span class="text-[11px]">{count.get(cx)}</span>
                </div>
            }
        </div>
    }
}

#[rake::component]
fn NoteList<B: Backend>(screen: Signal<Screen>, send: Dispatch, cx: &mut Setup<B>) -> B::View {
    let title = cx.memo(move |cx| screen.with(cx, |screen| screen.collection.label()));
    let editors = editors(cx);
    let count = cx.memo(move |cx| screen.with(cx, |screen| screen.rows.len()));

    let ids = cx.memo(move |cx| {
        screen.with(cx, |screen| {
            screen.rows.iter().map(|row| row.id).collect::<Vec<_>>()
        })
    });

    let empty = cx.memo(move |cx| screen.with(cx, |screen| screen.rows.is_empty()));

    let nothing = cx.memo(move |cx| {
        if screen.with(cx, |screen| screen.searching) {
            "No notes found.\nTry a different word."
        } else {
            "A little room for something new.\nCreate a note to get started."
        }
    });

    {
        // `<native>` takes what it names, and the view runs again.
        let search = editors.search.clone();

        rake::view! { portable cx =>
            <section
                id="notes.list"
                aria-label="Notes"
                class="w-[286px] h-full shrink-0 flex flex-col border-r-1 bg-[#fafaf6] border-[#e3e5dc]"
            >
                <header class="p-5 pb-4">
                    <div class="flex flex-row items-center justify-between mb-4">
                        <h2 class="min-w-0 text-[22px] font-semibold">{title.get(cx)}</h2>
                        <span class="text-[11px] text-[#858b80]">{count.get(cx)}</span>
                    </div>
                    <native>{search()}</native>
                </header>
                <div id="notes.entries" class="flex-1 min-h-0 overflow-y-scroll px-3 pb-3">
                    if empty.get(cx) {
                        <p class="flex flex-col min-w-0 p-4 mt-8 leading-[24px] text-[#858b80]">
                            {nothing.get(cx)}
                        </p>
                    }
                    for note in ids.get(cx) {
                        <NoteCard
                            id={note}
                            note={note}
                            screen={screen}
                            send={send.clone()}
                        />
                    }
                </div>
            </section>
        }
    }
}

#[rake::component]
fn NoteCard<B: Backend>(
    note: u64,
    screen: Signal<Screen>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    let row = cx.memo(move |cx| {
        screen.with(cx, |screen| {
            screen
                .rows
                .iter()
                .find(|row| row.id == note)
                .cloned()
                .unwrap_or_default()
        })
    });

    let selected = cx.memo(move |cx| row.get(cx).selected);

    rake::view! { cx =>
        <div
            id={format!("notes.note.{note}")}
            role="button"
            aria-label={row.get(cx).title}
            class="w-full shrink-0 flex flex-col mb-2 rounded-lg cursor-pointer"
            on:click={click(&send, Intent::Open(note))}
        >
            if selected.get(cx) {
                <div
                    class="w-full flex flex-col items-start px-4 py-4 rounded-lg border-1 border-[#cdd6c3] bg-[#ffffff]"
                >
                    <NoteBody row={row} />
                </div>
            } else {
                <div
                    class="w-full flex flex-col items-start px-4 py-4 rounded-lg border-1 border-[#fafaf6] bg-[#fafaf6]"
                >
                    <NoteBody row={row} />
                </div>
            }
        </div>
    }
}

#[rake::component]
fn NoteBody<B: Backend>(row: Memo<NoteRow>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="w-full flex flex-col items-start">
            <div class="w-full flex flex-row items-start justify-between gap-2 mb-2">
                <div class="font-semibold text-[14px]">{row.get(cx).title}</div>
                if row.get(cx).pinned {
                    <span class="text-[11px] text-[#49674e]">"◆"</span>
                }
            </div>
            <p class="flex flex-col min-w-0 text-[12px] leading-[19px] text-[#92968c]">
                {row.get(cx).preview}
            </p>
            <span class="mt-3 text-[10px] text-[#858b80]">{row.get(cx).meta}</span>
        </div>
    }
}

#[rake::component]
fn DocumentPane<B: Backend>(
    screen: Signal<Screen>,
    help: Signal<bool>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    let failed = cx.memo(move |cx| screen.with(cx, |screen| screen.error.is_some()));
    let noticed = cx.memo(move |cx| screen.with(cx, |screen| screen.notice.is_some()));
    let title_limit = cx.memo(move |cx| screen.with(cx, |screen| screen.title_limit));
    let body_limit = cx.memo(move |cx| screen.with(cx, |screen| screen.body_limit));
    let open = cx.memo(move |cx| screen.with(cx, |screen| screen.open.is_some()));

    let error =
        cx.memo(move |cx| screen.with(cx, |screen| screen.error.clone().unwrap_or_default()));

    let notice =
        cx.memo(move |cx| screen.with(cx, |screen| screen.notice.clone().unwrap_or_default()));

    let status = cx.memo(move |cx| {
        screen.with(cx, |screen| {
            if screen.error.is_some() {
                "●  Save needs attention"
            } else if screen.dirty {
                "○  Saving…"
            } else {
                "●  Saved on this device"
            }
        })
    });

    {
        // A branch takes what it names, so each one gets its own handle.
        let dismiss = send.clone();
        let article = send.clone();

        rake::view! { portable cx =>
            <main id="notes.document" class="flex-1 min-w-0 h-full flex flex-col">
                <header
                    id="notes.document-header"
                    class="h-[68px] shrink-0 px-8 flex flex-row items-center justify-between border-b-1 border-[#e3e5dc]"
                >
                    <span class="text-[11px] text-[#858b80]">"PERSONAL  /  FIELDNOTES"</span>
                    <div class="flex flex-row items-center gap-4">
                        if failed.get(cx) {
                            <span class="text-[11px] text-[#b45d43]">{status.get(cx)}</span>
                        } else {
                            <span class="text-[11px] text-[#49674e]">{status.get(cx)}</span>
                        }
                        <button
                            id="notes.save"
                            class="flex flex-row items-center justify-center px-3 py-2 rounded-md border-1 border-[#e3e5dc]"
                            on:click={click(&send, Intent::Save)}
                        >
                            "Save now"
                        </button>
                    </div>
                </header>
                if failed.get(cx) {
                    <div
                        id="notes.save-error"
                        role="alert"
                        class="px-8 py-3 bg-[#ffefe4] text-[#965639]"
                    >
                        {error.get(cx)}
                    </div>
                }
                if noticed.get(cx) {
                    <div
                        id="notes.recovery"
                        class="px-8 py-3 flex flex-row justify-between gap-3 bg-[#eff3e9] text-[#49674e]"
                    >
                        {notice.get(cx)}
                        <button
                            id="notes.dismiss-recovery"
                            class="flex flex-row items-center justify-center"
                            on:click={click(&dismiss, Intent::DismissNotice)}
                        >
                            "Dismiss"
                        </button>
                    </div>
                }
                if title_limit.get(cx) {
                    <div
                        id="notes.title-limit"
                        role="alert"
                        aria-label="The title is limited to 1,024 bytes."
                        class="px-8 py-3 bg-[#ffefe4] text-[#965639]"
                    >
                        "The title is limited to 1,024 bytes."
                    </div>
                }
                if body_limit.get(cx) {
                    <div
                        id="notes.body-limit"
                        role="alert"
                        aria-label="This note has reached its editing limit. Copy or export it before adding more."
                        class="px-8 py-3 bg-[#ffefe4] text-[#965639]"
                    >
                        "This note has reached its editing limit. Copy or export it before adding more."
                    </div>
                }
                if help.get(cx) {
                    <section
                        id="notes.about"
                        class="mx-8 mt-5 p-5 rounded-lg leading-[24px] bg-[#f0f1e9]"
                    >
                        <p class="flex flex-col min-w-0">
                            "A quiet place to think. Fieldnotes saves notes on this device, without an account. Edits get a recovery checkpoint, then an automatic save after a short pause. Use Save now before unplugging a drive or copying the library. Archive keeps notes until you restore them."
                        </p>
                        <p class="flex flex-col min-w-0 mt-2 text-[#49674e]">
                            "Keyboard: Cmd/Ctrl N · new note   /   F · search   /   S · save   /   Z · undo"
                        </p>
                    </section>
                }
                if open.get(cx) {
                    <DocumentArticle screen={screen} send={article.clone()} />
                } else {
                    <div class="flex-1 flex flex-row items-center justify-center text-[#858b80]">
                        "Choose a note, or start with something new."
                    </div>
                }
            </main>
        }
    }
}

#[rake::component]
fn DocumentArticle<B: Backend>(
    screen: Signal<Screen>,
    send: Dispatch,
    cx: &mut Setup<B>,
) -> B::View {
    // One memo for each value shown, so the buttons stay the same elements, and
    // keep focus, while the note changes under them.
    let note = cx.memo(move |cx| screen.with(cx, |screen| screen.open.clone()));
    let date = cx.memo(move |cx| note.get(cx).map(|note| note.date).unwrap_or_default());
    let counts = cx.memo(move |cx| note.get(cx).map(|note| note.counts).unwrap_or_default());
    let pinned = cx.memo(move |cx| note.get(cx).is_some_and(|note| note.pinned));
    let archived = cx.memo(move |cx| note.get(cx).is_some_and(|note| note.archived));
    let copied = cx.memo(move |cx| screen.with(cx, |screen| screen.copied));

    let editors = editors(cx);
    let pin = Rc::clone(&send);
    let archive = Rc::clone(&send);

    {
        // `<native>` takes what it names, and the view runs again.
        let title = editors.title.clone();
        let body = editors.body.clone();

        rake::view! { portable cx =>
            <article
                id="notes.document-content"
                class="flex-1 min-h-0 flex flex-col px-[54px] pt-10 pb-5"
            >
                <header class="flex flex-row items-center justify-between mb-5">
                    <span class="text-[11px] text-[#858b80]">{date.get(cx)}</span>
                    <div class="flex flex-row gap-4 text-[11px] text-[#49674e]">
                        <button
                            id="notes.pin"
                            aria-label={
                                if pinned.get(cx) {
                                    "Unpin note"
                                } else {
                                    "Pin note"
                                }
                            }
                            class="flex flex-row items-center justify-center"
                            on:click={
                                let send = Rc::clone(&pin);

                                move |_, cx| {
                                    if let Some(note) = note.get(cx) {
                                        send(Intent::Pin(note.id), cx);
                                    }
                                }
                            }
                        >
                            {
                                if pinned.get(cx) {
                                    "◆ Pinned"
                                } else {
                                    "◇ Pin note"
                                }
                            }
                        </button>
                        <button
                            id="notes.archive-note"
                            aria-label={
                                if archived.get(cx) {
                                    "Restore note"
                                } else {
                                    "Archive note"
                                }
                            }
                            class="flex flex-row items-center justify-center"
                            on:click={
                                let send = Rc::clone(&archive);

                                move |_, cx| {
                                    if let Some(note) = note.get(cx) {
                                        send(Intent::Archive(note.id), cx);
                                    }
                                }
                            }
                        >
                            {
                                if archived.get(cx) {
                                    "Restore"
                                } else {
                                    "Archive"
                                }
                            }
                        </button>
                    </div>
                </header>
                <native>{title()}</native>
                <div class="w-12 h-[2px] mt-3 mb-7 bg-[#d6dece]" />
                <native>{body()}</native>
                <footer
                    class="flex flex-row justify-between items-center pt-5 border-t-1 text-[11px] border-[#e3e5dc] text-[#858b80]"
                >
                    <span>{counts.get(cx)}</span>
                    <button
                        id="notes.copy"
                        aria-label="Copy as Markdown"
                        class="flex flex-row items-center justify-center text-[#49674e]"
                        on:click={click(&send, Intent::Copy)}
                    >
                        {
                            if copied.get(cx) {
                                "Copied ✓"
                            } else {
                                "Copy as Markdown ↗"
                            }
                        }
                    </button>
                </footer>
            </article>
        }
    }
}
