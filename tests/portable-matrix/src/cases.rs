//! What each component of the matrix must do on every backend.
//!
//! Controls are reached by keyboard, so a case needs no knowledge of where a
//! backend puts them.

use std::rc::Rc;

use portable_counter::{Counter, CounterProps};
use portable_widgets::{Gallery, GalleryProps};
use rake::portable::{Backend, Cx, Key, Setup};
use rake_view_conformance::{Harness, HarnessExt as _};

use crate::completed::{Card, CardProps, Toggle, ToggleProps};
use crate::converted::{Greeting, GreetingProps};
use crate::guide::{Disclosure, DisclosureProps, Signup, SignupProps, Tally, TallyProps};

use crate::notes::{
    Collection, Dispatch, Editors, Intent, NoteRow, NotesScreen, NotesScreenProps, OpenNote, Screen,
};

use crate::preview::{PreviewScreen, PreviewScreenProps};

fn mounted<H: Harness>(
    root: impl FnMut(&mut Setup<H::Backend>) -> rake_view_conformance::ViewOf<H> + 'static,
) -> H {
    let mut harness = H::new();

    harness.install_theme(false);
    harness.mount(root);

    harness
}

/// Moves focus `tabs` controls forward and presses Enter there.
fn activate<H: Harness>(harness: &mut H, tabs: usize) {
    for _ in 0..tabs {
        harness.press(Key::Tab);
    }

    harness.press(Key::Enter);
}

#[track_caller]
fn assert_shows<H: Harness>(harness: &mut H, expected: &str) {
    let texts = harness.texts().concat();

    assert!(
        texts.contains(expected),
        "{} does not show {expected:?}: {texts:?}",
        H::NAME
    );
}

fn counter<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Counter/>
    }
}

/// `examples/portable-counter`.
pub fn portable_counter<H: Harness>() {
    let mut harness = mounted::<H>(counter::<H::Backend>);

    assert_shows(&mut harness, "count is 0");
    assert_shows(&mut harness, "Row 3");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "count is 1");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Row 4");
}

fn gallery<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Gallery/>
    }
}

/// `examples/portable-widgets`.
pub fn portable_widgets<H: Harness>() {
    let mut harness = mounted::<H>(gallery::<H::Backend>);

    assert_shows(&mut harness, "Portable widgets");
    assert_shows(&mut harness, "Notes: 3");
    assert_shows(&mut harness, "Note 1");
}

fn tally<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Tally step={2} />
    }
}

/// Props, signals, memos and `Children<B>`.
pub fn guide_component<H: Harness>() {
    let mut harness = mounted::<H>(tally::<H::Backend>);

    assert_shows(&mut harness, "Count: 0");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Count: 2");
}

fn signup<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Signup/>
    }
}

/// The markup subset: an input, a role with state, a keyed loop and a button
/// that starts disabled.
pub fn guide_markup<H: Harness>() {
    let mut harness = mounted::<H>(signup::<H::Backend>);

    assert_shows(&mut harness, "Team");

    harness.press(Key::Tab);
    harness.type_text("Ada");

    assert_shows(&mut harness, "Typing Ada");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Thank you");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Joined");
}

#[rake::component]
fn Migrated<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <Greeting title={"Hello".to_owned()} start={5} />
    }
}

fn migrated<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Migrated/>
    }
}

/// What `rake migrate portable --component` writes.
pub fn migrated_component<H: Harness>() {
    let mut harness = mounted::<H>(migrated::<H::Backend>);

    assert_shows(&mut harness, "Hello");
    assert_shows(&mut harness, "Total 5");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Total 6");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Total 5");
}

#[rake::component]
fn Completed<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let open = cx.signal(false);

    rake::view! { cx =>
        <Card heading={"More".to_owned()}>
            <Toggle open={open} />
            <Disclosure open={open} />
        </Card>
    }
}

fn completed<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Completed/>
    }
}

/// What `rake migrate portable` finishes on its own, sharing one signal.
pub fn completed_components<H: Harness>() {
    let mut harness = mounted::<H>(completed::<H::Backend>);

    assert_shows(&mut harness, "More");
    assert_shows(&mut harness, "Toggle");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Shown");
}

#[rake::component]
fn Previewed<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let blurred = cx.signal(true);

    rake::view! { cx =>
        <PreviewScreen blurred={blurred} />
    }
}

fn previewed<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <Previewed/>
    }
}

/// `examples/preview`: two buttons with computed labels over a keyed list.
pub fn preview_screen<H: Harness>() {
    let mut harness = mounted::<H>(previewed::<H::Backend>);

    assert_shows(&mut harness, "Clicks: 0");
    assert_shows(&mut harness, "Backdrop: native blur");
    assert_shows(&mut harness, "Scrollable row 40");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Clicks: 1");

    activate(&mut harness, 1);

    assert_shows(&mut harness, "Backdrop: opaque");
    assert_shows(&mut harness, "Clicks: 1");
}

/// Two notes, the first of them pinned, with `open` in the editors.
fn library(open: u64) -> Screen {
    let row = |id: u64, title: &str| NoteRow {
        id,
        title: title.to_owned(),
        preview: format!("Preview {id}"),
        meta: format!("Meta {id}"),
        pinned: id == 1,
        selected: id == open,
    };

    Screen {
        ready: true,
        counts: [2, 1, 0],
        rows: vec![row(1, "First note"), row(2, "Second note")],
        open: Some(OpenNote {
            id: open,
            pinned: open == 1,
            archived: false,
            date: format!("Date {open}"),
            counts: format!("Counts {open}"),
        }),
        ..Screen::default()
    }
}

/// Stands in for the GPUI host: it keeps the notebook's state and writes down
/// every intent.
#[rake::component]
fn NotesHost<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let screen = cx.signal(library(1));
    let collection = cx.signal(Collection::All);
    let log = cx.signal(String::new());

    let send: Dispatch = Rc::new(move |intent: Intent, cx: &mut Cx| {
        log.update(cx, |log| log.push_str(&format!("{intent:?};")));

        match intent {
            Intent::Open(id) => screen.set(cx, library(id)),
            Intent::Pin(_) => {
                screen.update(cx, |screen| {
                    if let Some(open) = &mut screen.open {
                        open.pinned = !open.pinned;
                    }
                });
            }
            _ => {}
        }
    });

    rake::view! { cx =>
        <div class="size-full flex flex-col">
            <p>{log.get(cx)}</p>
            <NotesScreen screen={screen} collection={collection} send={send.clone()} />
        </div>
    }
}

// A property cannot name the backend, so the host's editors are context.
fn notes_host<B: Backend>(native: fn(&'static str) -> B::NativeView, cx: &mut Setup<B>) -> B::View {
    cx.cx().provide(Editors::<B> {
        search: Rc::new(move || native("Search field")),
        title: Rc::new(move || native("Title field")),
        body: Rc::new(move || native("Body field")),
    });

    rake::view! { portable cx =>
        <NotesHost/>
    }
}

/// `examples/notes`: a sidebar, a keyed note list and the open note, with the
/// native editors between them.
pub fn notes_screen<H: Harness + 'static>() {
    let native = H::native_text;

    let mut harness = mounted::<H>(move |cx| notes_host::<H::Backend>(native, cx));

    for expected in [
        "Fieldnotes",
        "All notes",
        "First note",
        "Second note",
        "\u{25c6}",
        "Search field",
        "Title field",
        "Body field",
        "Counts 1",
        "Saved on this device",
    ] {
        assert_shows(&mut harness, expected);
    }

    // All, Pinned, Archive, New note.
    activate(&mut harness, 4);
    assert_shows(&mut harness, "NewNote;");

    // About: local to the screen, so no intent.
    activate(&mut harness, 1);
    assert_shows(&mut harness, "A quiet place to think.");

    // The second note. Its box changes under the control.
    activate(&mut harness, 2);
    assert_shows(&mut harness, "NewNote;Open(2);");
    assert_shows(&mut harness, "Counts 2");

    // Focus stayed on the row, so the next control is Save now.
    activate(&mut harness, 1);
    assert_shows(&mut harness, "Open(2);Save;");

    // Pin, twice without moving: the button is the same element after its
    // label changed.
    activate(&mut harness, 1);
    assert_shows(&mut harness, "\u{25c6} Pinned");
    harness.press(Key::Enter);
    assert_shows(&mut harness, "Save;Pin(2);Pin(2);");
    assert_shows(&mut harness, "\u{25c7} Pin note");
}
