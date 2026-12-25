//! Fieldnotes' application-owned shell, using the shared notebook service and Rake lifecycle.
//!
//! [`screen`] is the portable view. This file keeps what has no portable form:
//! the text editors, the keyboard shortcuts, the clipboard and the lifecycle.

use crate::model::{MAX_BODY_BYTES, MAX_TITLE_BYTES};
use crate::{CreateNote, EditNote, Library, Note, Notebook, Repository, SaveNotes};

use screen::{
    Collection, Dispatch, Editors, Intent, NoteRow, NotesScreen, NotesScreenProps, OpenNote, Screen,
};

use futures::StreamExt;
use futures::channel::mpsc;

use rake::gpui::{
    self, AnyView, Bounds, ClipboardItem, Context, Entity, Focusable, Task, Window, WindowBounds,
    WindowOptions, div, point, prelude::*, px, rgb, size,
};

use rake::portable::{Cx, Signal};
use rake::portable_direct::GpuiDirectBackend;
use rake::prelude::*;
use rake::router::{GuardReason, MountError};
use rake::ui::input::{Input, InputAccessibility, InputEvent, InputState, Textarea, TextareaState};
use std::rc::Rc;

pub(crate) mod screen;
mod text_keys;
#[cfg(target_family = "wasm")]
mod web_accessibility;

const SEARCH_LABEL: &str = "Search notes";
const TITLE_LABEL: &str = "Note title";
const BODY_LABEL: &str = "Document body";

#[derive(Clone, Route)]
pub(crate) enum Destination {
    #[route(id = "notebook", path = "/")]
    Notebook,
}

#[rake::data]
struct ReloadNotebook {
    library: Option<Library>,
    revision: u64,
}

impl ReloadState for ReloadNotebook {
    const SCHEMA: &'static str = "fieldnotes.notebook";
    const VERSION: u32 = 1;
}

struct Views;

struct ModelChanged;

#[cfg(target_family = "wasm")]
struct WebFonts;

#[cfg(target_family = "wasm")]
impl gpui::Global for WebFonts {}

impl RouteViews<Destination> for Views {
    fn mount(
        &self,
        _: &Destination,
        page: PageContext<Destination>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Result<AnyView, MountError> {
        #[cfg(target_family = "wasm")]
        if !cx.has_global::<WebFonts>() {
            cx.text_system()
                .add_fonts(vec![
                    std::borrow::Cow::Borrowed(
                        include_bytes!("../assets/fonts/NotoSansJP-Regular.otf").as_slice(),
                    ),
                    std::borrow::Cow::Borrowed(
                        include_bytes!("../assets/fonts/NotoColorEmoji.ttf").as_slice(),
                    ),
                ])
                .map_err(|error| MountError(format!("Cannot load document fonts: {error}")))?;
            cx.set_global(WebFonts);
        }

        window.set_window_title("Fieldnotes");
        let notebook = page
            .services()
            .get::<Notebook>()
            .map_err(|error| MountError(error.to_string()))?;

        let store = notebook.clone();
        let captured = notebook.clone();

        let restored = page
            .entry()
            .reload_state::<ReloadNotebook>()
            .map_err(|error| MountError(error.to_string()))?;

        if let Some(restored) = restored
            && let Some(library) = restored.library
        {
            notebook
                .restore_pending(library, restored.revision)
                .map_err(|error| MountError(error.to_string()))?;
        }

        page.entry()
            .on_reload(move || {
                ReloadNotebook {
                    library: if captured.is_dirty() {
                        Some(
                            captured
                                .library()
                                .ok_or_else(|| ReloadError::State("Library is opening.".into()))?,
                        )
                    } else {
                        None
                    },
                    revision: captured.revision(),
                }
                .checkpoint()
            })
            .map_err(|error| MountError(error.to_string()))?;
        let guard = notebook.clone();

        page.entry()
            .on_dispose(move |_context| {
                let guard = guard.clone();

                async move {
                    if !guard.is_dirty() {
                        return GuardResult::Allow;
                    }

                    match guard.flush().await {
                        Ok(_) => GuardResult::Allow,
                        Err(error) => {
                            let retry = guard.clone();

                            GuardResult::Ask(DecisionRequest {
                                message: format!("Your latest changes could not be saved: {error}"),
                                choices: vec![
                                    DecisionChoice::proceed("save", "Retry save").prepare(
                                        move || {
                                            let retry = retry.clone();
                                            async move {
                                                retry
                                                    .flush()
                                                    .await
                                                    .map(|_| ())
                                                    .map_err(|error| GuardReason(error.to_string()))
                                            }
                                        },
                                    ),
                                    DecisionChoice::proceed("discard", "Close without saving"),
                                    DecisionChoice::cancel("cancel", "Keep writing"),
                                ],
                            })
                        }
                    }
                }
            })
            .map_err(|error| MountError(error.to_string()))?;
        text_keys::bind(cx);
        let view = cx.new(|cx| NotesView::new(page.clone(), notebook.clone(), window, cx));

        focus_editor(&view.read(cx).body.clone(), window, cx);
        let weak = view.downgrade();
        let context = window.to_async(cx);

        page.on_event(move |_: ModelChanged| {
            let mut context = context.clone();

            context
                .update(|window, cx| {
                    weak.update(cx, |view, cx| {
                        view.sync(window, cx);
                        cx.notify();
                    })
                })
                .map_err(|error| TaskError::Failed(error.to_string()))?
                .map_err(|error| TaskError::Failed(error.to_string()))
        })
        .map_err(|error| MountError(error.to_string()))?;
        page.activity("fieldnotes.observe", move |run| {
            let store = store.clone();

            async move {
                let mut sequence = u64::MAX;

                loop {
                    store.changed(sequence).await;
                    sequence = store.sequence();
                    run.publish(ModelChanged)?;
                }
            }
        })
        .map_err(|error| MountError(error.to_string()))?;
        let auto = notebook.clone();

        page.activity("fieldnotes.autosave", move |_| {
            let auto = auto.clone();

            async move {
                auto.autosave().await;

                Ok(())
            }
        })
        .map_err(|error| MountError(error.to_string()))?;
        let loaded = notebook.clone();

        view.update(cx, |view, cx| {
            view._load = cx.spawn(async move |view, cx| {
                let result = loaded.load().await;

                if let Err(error) = result {
                    rake::error!(%error, "Notebook could not open");
                }

                let _ = view.update(cx, |_, cx| cx.notify());
            });
        });

        Ok(view.into())
    }
}

struct NotesView {
    page: PageContext<Destination>,
    notebook: Rc<Notebook>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    search: Entity<InputState>,
    query: String,
    /// Written by the sidebar and by a new note.
    collection: Signal<Collection>,
    /// What the portable components show, described again at each render.
    screen: Signal<Screen>,
    /// Owns the signals this view writes.
    neutral: Cx,
    /// Carries the screen's intents to [`Self::act`].
    send: Dispatch,
    _intents: Task<()>,
    selected: Option<Note>,
    sequence: u64,
    #[cfg(target_family = "wasm")]
    web_accessibility: Option<web_accessibility::WebAccessibility>,
    _dirty: Rc<dyn Fn(bool)>,
    _load: Task<()>,
    title_limit_reached: bool,
    body_limit_reached: bool,
    copied: bool,
}

impl NotesView {
    fn new(
        page: PageContext<Destination>,
        notebook: Rc<Notebook>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = text_input(TITLE_LABEL, "Untitled note", window, cx);
        let view = cx.weak_entity();

        title.update(cx, |title, cx| {
            let view = view.clone();

            title.set_validator(
                move |value, cx| {
                    if value.len() <= MAX_TITLE_BYTES {
                        return true;
                    }

                    let view = view.clone();

                    cx.defer(move |cx| {
                        let _ = view.update(cx, |view, cx| {
                            view.title_limit_reached = true;
                            cx.notify();
                        });
                    });

                    false
                },
                cx,
            );
        });

        cx.subscribe_in(&title, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.title_limit_reached = false;
                let value = input.read(cx).value();

                if let Err(error) =
                    update_selected(&this.notebook, this.selected.as_mut(), &value, true)
                {
                    rake::warn!(%error, "Could not edit note title");
                    this.sync(window, cx);
                    let value = this.selected.as_ref().map_or("", |note| &note.title);

                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }

                cx.notify();
            }
        })
        .detach();
        let body = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .grapheme_editing()
                .max_bytes(MAX_BODY_BYTES, move |cx| {
                    let view = view.clone();

                    cx.defer(move |cx| {
                        let _ = view.update(cx, |view, cx| {
                            view.body_limit_reached = true;
                            cx.notify();
                        });
                    });
                })
                .placeholder("Start with a thought…");

            state.set_accessibility(
                InputAccessibility::new(Some(gpui::accesskit::Role::MultilineTextInput))
                    .with_label(Some(BODY_LABEL.into()))
                    .with_placeholder(Some("Start with a thought…".into())),
            );

            state
        });

        cx.subscribe_in(&body, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.body_limit_reached = false;
                let value = input.read(cx).value();

                if let Err(error) =
                    update_selected(&this.notebook, this.selected.as_mut(), &value, false)
                {
                    rake::warn!(%error, "Could not edit note body");
                    this.sync(window, cx);
                    let value = this.selected.as_ref().map_or("", |note| &note.body);

                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }

                cx.notify();
            }
        })
        .detach();

        let search = text_input(SEARCH_LABEL, "Search your notes…", window, cx);

        cx.subscribe(&search, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = input.read(cx).value().to_string();
                cx.notify();
            }
        })
        .detach();
        #[cfg(target_family = "wasm")]
        let web_accessibility = web_accessibility::WebAccessibility::new(
            [
                search.read(cx).focus_handle(cx),
                title.read(cx).focus_handle(cx),
                body.read(cx).focus_handle(cx),
            ],
            window,
            cx,
        );

        // A portable handler has no window, so it queues what it wants for this
        // task, which runs with one.
        let (intents, mut received) = mpsc::unbounded();

        let send: Dispatch = Rc::new(move |intent, _| {
            let _ = intents.unbounded_send(intent);
        });

        let pending = cx.spawn_in(window, async move |view, cx| {
            while let Some(intent) = received.next().await {
                let acted = view.update_in(cx, |view, window, cx| view.act(intent, window, cx));

                if acted.is_err() {
                    break;
                }
            }
        });

        let mut neutral = rake::portable::gpui::runtime(cx).root_cx().child();
        let collection = neutral.signal(Collection::All);
        let screen = neutral.signal(Screen::default());

        cx.on_release(|view, _| view.neutral.owner().dispose(&view.neutral))
            .detach();

        let entry = page.entry();

        let dirty = notebook.observe_dirty(move |dirty| {
            let _ = entry.set_dirty(dirty);
        });

        Self {
            page,
            notebook,
            title,
            body,
            search,
            query: String::new(),
            collection,
            screen,
            neutral,
            send,
            _intents: pending,
            selected: None,
            sequence: 0,
            #[cfg(target_family = "wasm")]
            web_accessibility,
            _dirty: dirty,
            _load: Task::ready(()),
            title_limit_reached: false,
            body_limit_reached: false,
            copied: false,
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.notebook.library().and_then(|library| {
            library
                .selected
                .and_then(|id| library.notes.into_iter().find(|note| note.id == id))
        });

        if let Some(note) = selected {
            // Reset both histories on a document switch, including equal field values.
            // On the same note, only replace fields changed outside the editor.
            let previous = self
                .selected
                .as_ref()
                .filter(|previous| previous.id == note.id);

            let reset = previous.is_none();

            if previous.is_none_or(|previous| previous.title != note.title) {
                self.title.update(cx, |input, cx| {
                    input.set_value(note.title.as_str(), window, cx)
                });
            }

            if previous.is_none_or(|previous| previous.body != note.body) {
                self.body.update(cx, |input, cx| {
                    input.set_value(note.body.as_str(), window, cx)
                });
            }

            if reset {
                self.title_limit_reached = false;
                self.body_limit_reached = false;
                self.copied = false;
            }

            window.set_window_title(&format!("{} — Fieldnotes", note.display_title()));
            self.selected = Some(note);
        } else if self.selected.take().is_some() {
            self.title_limit_reached = false;
            self.body_limit_reached = false;
            self.title
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.body
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn dispatch<C: rake::control::ApplicationCommand>(&mut self, command: C) {
        self.sequence += 1;
        let key = format!(
            "fieldnotes-{}-{}",
            self.page.entry().id().map(|id| id.value()).unwrap_or(0),
            self.sequence
        );

        if let Err(error) = self.page.dispatch(command, key) {
            rake::error!(%error, "Notebook command rejected");
        }
    }

    fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.collection
            .set_if_changed(&self.neutral, Collection::All);
        self.query.clear();
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dispatch(CreateNote {
            title: String::new(),
            body: String::new(),
        });
        focus_editor(&self.title, window, cx);
        cx.notify();
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.platform || modifiers.control;

        if event.keystroke.key == "tab" && !command && !modifiers.alt {
            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }

            cx.stop_propagation();

            return;
        }

        if command {
            match event.keystroke.key.as_str() {
                "n" => self.new_note(window, cx),
                "s" => self.dispatch(SaveNotes {
                    checkpoint_only: false,
                }),
                "f" | "k" => focus_editor(&self.search, window, cx),
                _ => return,
            }

            cx.stop_propagation();
        }
    }

    fn act(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        match intent {
            Intent::NewNote => self.new_note(window, cx),
            Intent::Open(id) => {
                let _ = self.notebook.select(id);

                self.sync(window, cx);
                cx.notify();
            }
            Intent::Save => self.dispatch(SaveNotes {
                checkpoint_only: false,
            }),
            Intent::DismissNotice => self.notebook.dismiss_notice(),
            Intent::Pin(id) => {
                let _ = self.notebook.pin(id);
            }
            Intent::Archive(id) => {
                let _ = self.notebook.archive(id);
            }
            Intent::Copy => self.copy(cx),
            Intent::Retry => self.retry(cx),
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(library) = self.notebook.library()
            && let Some(note) = library
                .notes
                .iter()
                .find(|note| Some(note.id) == library.selected)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(format!(
                "# {}\n\n{}\n",
                note.display_title(),
                note.body
            )));
            self.copied = true;
            cx.notify();
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        let notebook = self.notebook.clone();

        self._load = cx.spawn(async move |view, cx| {
            let _ = notebook.load().await;
            let _ = view.update(cx, |_, cx| cx.notify());
        });
    }

    /// What the screen shows now.
    fn describe(&self, collection: Collection) -> Screen {
        let library = self.notebook.library();
        let query = self.query.to_lowercase();
        let notes = library.as_ref().map_or(&[][..], |library| &library.notes);

        let selected = library.as_ref().and_then(|library| {
            library
                .notes
                .iter()
                .find(|note| Some(note.id) == library.selected)
        });

        let listed = |note: &Note, collection| match collection {
            Collection::All => !note.archived,
            Collection::Pinned => note.pinned && !note.archived,
            Collection::Archive => note.archived,
        };

        let mut rows: Vec<_> = notes
            .iter()
            .filter(|note| listed(note, collection))
            .filter(|note| {
                query.is_empty()
                    || note.title.to_lowercase().contains(&query)
                    || note.body.to_lowercase().contains(&query)
            })
            .collect();

        rows.sort_by_key(|note| {
            (
                std::cmp::Reverse(note.modified_ms),
                std::cmp::Reverse(note.id),
            )
        });

        Screen {
            ready: library.is_some(),
            collection,
            counts: Collection::EVERY
                .map(|collection| notes.iter().filter(|note| listed(note, collection)).count()),
            rows: rows
                .into_iter()
                .map(|note| note_row(note, selected.is_some_and(|open| open.id == note.id)))
                .collect(),
            searching: !query.is_empty(),
            open: selected.map(|note| OpenNote {
                id: note.id,
                pinned: note.pinned,
                archived: note.archived,
                date: format!("{}  ·  PERSONAL NOTE", relative_date(note.modified_ms)),
                counts: format!(
                    "{} words   ·   {} characters",
                    note.word_count(),
                    note.body.chars().count()
                ),
            }),
            error: self.notebook.error(),
            notice: self.notebook.notice(),
            dirty: self.notebook.is_dirty(),
            title_limit: self.title_limit_reached,
            body_limit: self.body_limit_reached,
            copied: self.copied,
        }
    }

    /// The text fields, which stay GPUI entities.
    fn editors(&self, cx: &mut Context<Self>) -> Editors<GpuiDirectBackend> {
        let search = self.search.clone();
        let search_focus = search.read(cx).focus_handle(cx);
        let title = self.title.clone();
        let title_focus = title.read(cx).focus_handle(cx);
        let body = self.body.clone();
        let body_focus = body.read(cx).focus_handle(cx);

        Editors {
            search: Rc::new(move || {
                rake::view! {
                    <div
                        id="notes.search"
                        focus={&search_focus}
                        class="h-9 px-3 py-1 rounded-md flex text-[13px] leading-[22px]"
                        style={|s| s.bg(rgb(0xeeefe8))}
                    >
                        {fill_input(Input::new(&search))}
                    </div>
                }
                .into_any_element()
            }),
            title: Rc::new(move || {
                rake::view! {
                    <div id="notes.title" focus={&title_focus} class="h-[60px] shrink-0">
                        {fill_input(Input::new(&title))}
                    </div>
                }
                .into_any_element()
            }),
            body: Rc::new(move || {
                rake::view! {
                    <div id="notes.body" focus={&body_focus} class="flex-1 min-h-0">
                        {fill_input(Textarea::new(&body))}
                    </div>
                }
                .into_any_element()
            }),
        }
    }
}

fn fill_input(input: impl IntoElement) -> impl IntoElement {
    div().size_full().min_h_0().flex().child(input)
}

fn text_input(
    label: &'static str,
    placeholder: &'static str,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut state = InputState::new(window, cx)
            .grapheme_editing()
            .line_breaks_as_spaces()
            .placeholder(placeholder);

        state.set_accessibility(
            InputAccessibility::new(Some(gpui::accesskit::Role::TextInput))
                .with_label(Some(label.into()))
                .with_placeholder(Some(placeholder.into())),
        );

        state
    })
}

fn focus_editor<T: Focusable>(editor: &Entity<T>, window: &mut Window, cx: &mut gpui::App) {
    let focus = editor.read(cx).focus_handle(cx);

    window.focus(&focus, cx);
}

fn update_selected(
    store: &Notebook,
    loaded: Option<&mut Note>,
    text: &str,
    title: bool,
) -> Result<(), String> {
    let loaded = loaded.ok_or("Select a note first.")?;
    let library = store.library().ok_or("Library is not ready.")?;

    let note = library
        .notes
        .iter()
        .find(|note| library.selected == Some(loaded.id) && note.id == loaded.id)
        .ok_or("The selected note changed. Please try your edit again.")?;

    let (saved, loaded) = if title {
        (&note.title, &mut loaded.title)
    } else {
        (&note.body, &mut loaded.body)
    };

    if saved != loaded {
        return Err("This note changed elsewhere. Its latest version is being loaded; please try your edit again.".into());
    }

    if saved != text {
        store
            .edit(EditNote {
                id: note.id,
                expected_version: note.version,
                title: title.then(|| text.into()),
                body: (!title).then(|| text.into()),
            })
            .map_err(|error| error.to_string())?;
        *loaded = text.into();
    }

    Ok(())
}

fn relative_date(ms: u64) -> String {
    let age = crate::model::now_ms().saturating_sub(ms) / 1000;

    match age {
        0..=59 => "Just now".into(),
        60..=3599 => format!("{} min ago", age / 60),
        3600..=86399 => "Today".into(),
        86400..=172799 => "Yesterday".into(),
        _ => format!("{} days ago", age / 86400),
    }
}

fn note_row(note: &Note, selected: bool) -> NoteRow {
    let preview = note
        .body
        .split_whitespace()
        .take(18)
        .collect::<Vec<_>>()
        .join(" ");

    NoteRow {
        id: note.id,
        title: note.display_title().to_owned(),
        preview: if preview.is_empty() {
            "Your next thought starts here…".to_owned()
        } else {
            preview
        },
        meta: format!(
            "{}  ·  {} words",
            relative_date(note.modified_ms),
            note.word_count()
        ),
        pinned: note.pinned,
        selected,
    }
}

impl Render for NotesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(window, cx);

        #[cfg(target_family = "wasm")]
        if let Some(accessibility) = &self.web_accessibility {
            accessibility.sync(
                window,
                self.notebook.library().is_some(),
                self.selected.is_some(),
            );
        }

        let font = gpui::Font {
            fallbacks: cfg!(target_family = "wasm").then(|| {
                // shortcut: Cosmic selects emoji automatically until GPUI's explicit
                // family loader stops rejecting fonts without a Latin 'm' glyph.
                gpui::FontFallbacks::from_fonts(vec!["Noto Sans JP".into()])
            }),
            ..gpui::font("IBM Plex Sans")
        };

        let collection = self.collection;
        let screen = self.screen;
        let next = self.describe(collection.get(&self.neutral));

        screen.set_if_changed(&self.neutral, next);
        // Conditionals and rows follow through effects. Run them now, so this
        // frame already shows the new state. This has to come before the setup:
        // a flush during it drops the reads it has tracked.
        rake::portable::gpui::runtime(cx).flush();

        let editors = self.editors(cx);
        let send = Rc::clone(&self.send);
        let mut setup = rake::portable::gpui::setup(window, cx);

        setup.cx().provide(editors);
        // Choosing a collection renders this view again.
        collection.get(setup.cx());

        rake::view!(gpui setup =>
            <div
                class="size-full min-h-0 flex flex-col"
                gpui:style={|element| element.font(font)}
                gpui:key-context="Fieldnotes"
                gpui:on-key-down={cx.listener(Self::key)}
            >
                <NotesScreen screen={screen} collection={collection} send={send} />
            </div>
        )
    }
}

pub(crate) fn application() -> rake::App<Destination> {
    let repository = Repository::application();

    let delay = std::env::var("RAKE_NOTES_AUTOSAVE_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| (100..=60_000).contains(value));

    let notebook = Notebook::configured(
        repository,
        std::time::Duration::from_millis(delay.unwrap_or(700)),
    );

    let config = RouterConfig {
        default_mode: TabMode::Live,
        ..Default::default()
    };

    rake::App::new("dev.rake.fieldnotes")
        .service(notebook)
        .expect("one notebook service")
        .routes(Views)
        .router(config)
        .workspace_chrome(false)
        .control(ControlConfig::FromEnvironment)
        .commands(Notebook::commands().expect("unique notebook commands"))
        .window_options(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(80.), px(80.)),
                size(px(1220.), px(820.)),
            ))),
            window_min_size: Some(size(px(960.), px(640.))),
            ..Default::default()
        })
}
