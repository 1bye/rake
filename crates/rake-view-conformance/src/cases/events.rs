//! Area 7: click, key and focus normalization.

use std::cell::RefCell;
use std::rc::Rc;

use rake::portable::{
    Backend, ClickEvent, Cx, Key, KeyEvent, KeyEventKind, Modifiers, PointerButton, Setup,
    ThemeColor,
};

use super::Log;
use crate::{Harness, HarnessExt, Outcome, ensure, ensure_eq};

type Clicks = Rc<RefCell<Vec<ClickEvent>>>;
type Keys = Rc<RefCell<Vec<KeyEvent>>>;

fn clickable<B: Backend>(button: Clicks, area: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col gap-4 items-start">
            <button
                id="target"
                aria-label="Target"
                class="bg-accent w-20 h-10"
                on:click={
                    {
                        let button = button.clone();

                        move |event, _cx: &mut Cx| button.borrow_mut().push(event)
                    }
                }
            >
                "Target"
            </button>
            <div
                class="bg-danger w-20 h-10"
                on:click={
                    {
                        let area = area.clone();

                        move |_event: ClickEvent, _cx: &mut Cx| area.push("area")
                    }
                }
            >
            </div>
        </div>
    }
}

fn mount_clickable<H: Harness>(h: &mut H) -> (Clicks, Log) {
    let button = Clicks::default();
    let area = Log::default();
    let (mounted_button, mounted_area) = (button.clone(), area.clone());

    h.mount(move |setup| {
        clickable::<H::Backend>(mounted_button.clone(), mounted_area.clone(), setup)
    });

    (button, area)
}

pub fn click_reports_position_modifiers_and_button<H: Harness>(h: &mut H) -> Outcome {
    let (button, area) = mount_clickable(h);

    let target = h
        .marked(ThemeColor::Accent)
        .first()
        .copied()
        .ok_or("the button did not paint")?;

    let (x, y) = (target.x + 5., target.y + 7.);

    let modifiers = Modifiers {
        shift: true,
        alt: true,
        ..Modifiers::default()
    };

    h.click_at(x, y, modifiers);

    let events = std::mem::take(&mut *button.borrow_mut());

    ensure_eq!(events.len(), 1, "one activation per click");
    ensure_eq!(events[0].modifiers, modifiers, "click modifiers");
    ensure_eq!(events[0].button, PointerButton::Primary, "click button");
    ensure!(
        (events[0].position.x - x).abs() <= 1. && (events[0].position.y - y).abs() <= 1.,
        "click position {:?} is not ({x}, {y})",
        events[0].position
    );

    h.click_marked(ThemeColor::Danger, 0)?;
    ensure_eq!(area.take(), vec!["area".to_owned()], "container click");
    ensure!(button.borrow().is_empty(), "the container click leaked");

    Ok(())
}

pub fn secondary_click_reports_secondary_button<H: Harness>(h: &mut H) -> Outcome {
    let (button, _area) = mount_clickable(h);

    let (x, y) = h
        .marked(ThemeColor::Accent)
        .first()
        .copied()
        .ok_or("the button did not paint")?
        .center();

    h.secondary_click_at(x, y);

    let buttons = button
        .borrow()
        .iter()
        .map(|event| event.button)
        .collect::<Vec<_>>();

    ensure_eq!(
        buttons,
        vec![PointerButton::Secondary],
        "secondary activation is not delivered"
    );

    Ok(())
}

fn typing<B: Backend>(keys: Keys, clicks: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div
            class="flex flex-col items-start"
            on:key-down={
                {
                    let keys = keys.clone();

                    move |event, _cx: &mut Cx| keys.borrow_mut().push(event)
                }
            }
            on:key-up={
                {
                    let keys = keys.clone();

                    move |event, _cx: &mut Cx| keys.borrow_mut().push(event)
                }
            }
        >
            <button
                id="target"
                aria-label="Target"
                class="bg-accent w-20 h-10"
                on:click={
                    {
                        let clicks = clicks.clone();

                        move |_event: ClickEvent, _cx: &mut Cx| clicks.push("click")
                    }
                }
            >
                "Target"
            </button>
        </div>
    }
}

/// Mounts a key-listening container and focuses its button by clicking it.
fn mount_typing<H: Harness>(h: &mut H) -> Result<(Keys, Log), String> {
    let keys = Keys::default();
    let clicks = Log::default();
    let (mounted_keys, mounted_clicks) = (keys.clone(), clicks.clone());

    h.mount(move |setup| typing::<H::Backend>(mounted_keys.clone(), mounted_clicks.clone(), setup));
    h.click_marked(ThemeColor::Accent, 0)?;
    clicks.take();

    Ok((keys, clicks))
}

pub fn keys_bubble_from_a_focused_button<H: Harness>(h: &mut H) -> Outcome {
    let (keys, _clicks) = mount_typing(h)?;

    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };

    let chord = Modifiers {
        control: true,
        meta: true,
        alt: true,
        ..Modifiers::default()
    };

    for (key, modifiers) in [
        (Key::Escape, Modifiers::default()),
        (Key::ArrowLeft, shift),
        (Key::PageDown, Modifiers::default()),
        (Key::Character("k".into()), chord),
    ] {
        h.key_down(key.clone(), modifiers, false);
        h.key_up(key.clone(), modifiers);

        let events = std::mem::take(&mut *keys.borrow_mut());

        let seen = events
            .iter()
            .map(|event| (event.kind, event.key.clone(), event.modifiers, event.repeat))
            .collect::<Vec<_>>();

        ensure_eq!(
            seen,
            vec![
                (KeyEventKind::Down, key.clone(), modifiers, false),
                (KeyEventKind::Up, key.clone(), modifiers, false),
            ],
            "normalized key events"
        );
    }

    h.key_down(Key::Character("a".into()), Modifiers::default(), false);
    h.key_down(Key::Character("a".into()), Modifiers::default(), true);

    let events = std::mem::take(&mut *keys.borrow_mut());

    ensure_eq!(
        events.iter().map(|event| event.repeat).collect::<Vec<_>>(),
        vec![false, true],
        "auto-repeat flag"
    );
    ensure_eq!(
        events[0].text.clone(),
        Some("a".to_owned()),
        "key text for a character"
    );

    Ok(())
}

pub fn focused_button_activates_from_the_keyboard<H: Harness>(h: &mut H) -> Outcome {
    let (_keys, clicks) = mount_typing(h)?;

    for key in [Key::Enter, Key::Space] {
        h.press(key.clone());
        ensure_eq!(
            clicks.take(),
            vec!["click".to_owned()],
            "keyboard activation with {key:?}"
        );
    }

    Ok(())
}

// No reactive read anywhere, so nothing asks for a second draw.
#[rake::component]
fn Tapper<B: Backend>(log: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <button
            id="tap"
            aria-label="Tap"
            class="bg-accent w-20 h-10"
            on:click={
                {
                    let log = log.clone();

                    move |_event: ClickEvent, _cx: &mut Cx| log.push("tap")
                }
            }
        >
            "Tap"
        </button>
    }
}

fn tappers<B: Backend>(log: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col items-start">
            <Tapper log={log.clone()} />
        </div>
    }
}

pub fn first_click_reaches_a_freshly_mounted_component<H: Harness>(h: &mut H) -> Outcome {
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| tappers::<H::Backend>(mounted.clone(), setup));

    for click in 1..=2 {
        h.click_marked(ThemeColor::Accent, 0)?;
        ensure_eq!(log.take(), vec!["tap".to_owned()], "click {click}");
    }

    Ok(())
}
