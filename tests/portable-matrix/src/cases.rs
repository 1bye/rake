//! What each component of the matrix must do on every backend.
//!
//! Controls are reached by keyboard, so a case needs no knowledge of where a
//! backend puts them.

use portable_counter::{Counter, CounterProps};
use portable_widgets::{Gallery, GalleryProps};
use rake::portable::{Backend, Key, Setup};
use rake_view_conformance::{Harness, HarnessExt as _};

use crate::completed::{Card, CardProps, Toggle, ToggleProps};
use crate::converted::{Greeting, GreetingProps};
use crate::guide::{Disclosure, DisclosureProps, Signup, SignupProps, Tally, TallyProps};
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
