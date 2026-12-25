//! Roles, names, states, focus movement and state styles.

use rake::portable::{Backend, Key, Modifiers, Setup, Signal, ThemeColor};

use crate::{Accessible, Harness, HarnessExt, Outcome, Painted, ensure, ensure_eq};

#[derive(Clone, Copy)]
struct Form {
    on: Signal<bool>,
    open: Signal<bool>,
    chosen: Signal<u32>,
    off: Signal<bool>,
    search: Signal<String>,
}

fn form<B: Backend>(cx: &mut Setup<B>, form: Form) -> B::View {
    let Form {
        on,
        open,
        chosen,
        off,
        search,
    } = form;

    rake::view! { portable cx =>
        <div class="flex flex-col">
            <h2 id="settings">"Settings"</h2>
            <label id="wifi">"Wi-Fi"</label>
            <div
                role="switch"
                aria-labelledby="wifi"
                aria-checked={on.get(cx)}
                on:click={move || {}}
            >
                "switch"
            </div>
            <div role="link" aria-label="Documentation" on:click={move || {}}>"docs"</div>
            <label id="search">"Search"</label>
            <input aria-labelledby="search" value={search} />
            <ul aria-labelledby="settings">
                <li aria-selected={chosen.get(cx) == 1}>"One"</li>
            </ul>
            <button
                aria-label={format!("Details {}", chosen.get(cx))}
                aria-expanded={open.get(cx)}
                disabled={off.get(cx)}
                on:click={move || {}}
            >
                "Details"
            </button>
        </div>
    }
}

fn mount_form<H: Harness>(harness: &mut H) -> Form {
    let state = Form {
        on: harness.cx().signal(false),
        open: harness.cx().signal(false),
        chosen: harness.cx().signal(1),
        off: harness.cx().signal(false),
        search: harness.cx().signal(String::new()),
    };

    harness.mount(move |cx| form(cx, state));

    state
}

/// The node with `role`, which must be the only one.
fn node<H: Harness>(harness: &mut H, role: &str) -> Result<Accessible, String> {
    let nodes = harness
        .accessibility()
        .ok_or("no accessibility tree is exposed headlessly")?;

    let mut matching = nodes.iter().filter(|node| node.role == role);

    match (matching.next(), matching.next()) {
        (Some(node), None) => Ok(node.clone()),
        _ => Err(format!("expected one `{role}` node: {nodes:?}")),
    }
}

pub fn roles_names_and_states_are_reported<H: Harness>(harness: &mut H) -> Outcome {
    mount_form(harness);

    ensure_eq!(
        node(harness, "switch")?,
        Accessible {
            checked: Some(false),
            ..Accessible::new("switch", "Wi-Fi")
        },
        "a switch labelled by another element"
    );
    ensure_eq!(
        node(harness, "link")?,
        Accessible::new("link", "Documentation"),
        "a link"
    );
    ensure_eq!(
        node(harness, "textbox")?,
        Accessible::new("textbox", "Search"),
        "a text field labelled by another element"
    );
    ensure_eq!(
        node(harness, "list")?.name,
        "Settings",
        "a list labelled by a heading"
    );
    ensure_eq!(node(harness, "list-item")?.selected, Some(true), "selected");
    ensure_eq!(
        node(harness, "button")?,
        Accessible {
            expanded: Some(false),
            ..Accessible::new("button", "Details 1")
        },
        "a button with a computed name"
    );

    Ok(())
}

pub fn states_and_computed_names_follow_signals<H: Harness>(harness: &mut H) -> Outcome {
    let state = mount_form(harness);

    // Reading once first, as an assistive technology that stays attached would.
    node(harness, "button")?;

    state.on.set(&harness.cx(), true);
    state.open.set(&harness.cx(), true);
    state.chosen.set(&harness.cx(), 2);
    state.off.set(&harness.cx(), true);
    harness.settle();

    ensure_eq!(node(harness, "switch")?.checked, Some(true), "checked");
    ensure_eq!(
        node(harness, "list-item")?.selected,
        Some(false),
        "selected"
    );
    ensure_eq!(
        node(harness, "button")?,
        Accessible {
            expanded: Some(true),
            disabled: true,
            ..Accessible::new("button", "Details 2")
        },
        "the button after its state changed"
    );

    Ok(())
}

/// Three controls in a column: a button, a checkbox that can be disabled and
/// another button.
fn controls<B: Backend>(cx: &mut Setup<B>, hits: Signal<Vec<u32>>, off: Signal<bool>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col gap-2">
            <button
                class="bg-accent w-40 h-6 focus-visible:bg-danger"
                on:click={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(1));
                    }
                }
            >
                "first"
            </button>
            <div
                role="checkbox"
                aria-label="Second"
                class="bg-surface-raised w-40 h-6 focus-visible:bg-danger"
                disabled={off.get(cx)}
                on:click={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(2));
                    }
                }
            >
                "second"
            </div>
            <button
                class="bg-line w-40 h-6 focus-visible:bg-danger"
                on:click={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(3));
                    }
                }
            >
                "third"
            </button>
        </div>
    }
}

fn mount_controls<H: Harness>(harness: &mut H) -> (Signal<Vec<u32>>, Signal<bool>) {
    let hits = harness.cx().signal(Vec::new());
    let off = harness.cx().signal(false);

    harness.mount(move |cx| controls(cx, hits, off));

    (hits, off)
}

pub fn disabled_controls_refuse_activation<H: Harness>(harness: &mut H) -> Outcome {
    let (hits, off) = mount_controls(harness);

    harness.click_marked(ThemeColor::SurfaceRaised, 0)?;
    harness.rest_pointer();
    ensure_eq!(hits.get(&harness.cx()), [2], "an enabled checkbox");

    off.set(&harness.cx(), true);
    harness.settle();

    // The click left the focus on the checkbox, so its key style may follow.
    let boxes = [ThemeColor::SurfaceRaised, ThemeColor::Danger]
        .into_iter()
        .flat_map(|color| harness.marked(color))
        .collect::<Vec<_>>();

    let [painted] = boxes[..] else {
        return Err(format!("expected the checkbox box: {boxes:?}"));
    };

    let (x, y) = painted.center();

    harness.click_at(x, y, Modifiers::default());
    harness.press(Key::Space);
    ensure_eq!(hits.get(&harness.cx()), [2], "a disabled checkbox");

    Ok(())
}

/// A control that listens for every way of pressing it.
fn pressable<B: Backend>(cx: &mut Setup<B>, hits: Signal<Vec<u32>>, off: Signal<bool>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <div
                role="checkbox"
                aria-label="Pressed"
                class="bg-surface-raised w-40 h-6"
                disabled={off.get(cx)}
                on:click={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(1));
                    }
                }
                on:pointer-down={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(2));
                    }
                }
                on:pointer-up={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(3));
                    }
                }
                on:secondary-click={
                    move |_, cx| {
                        hits.update(cx, |hits| hits.push(4));
                    }
                }
            >
                "pressable"
            </div>
        </div>
    }
}

pub fn disabled_controls_refuse_presses<H: Harness>(harness: &mut H) -> Outcome {
    let hits = harness.cx().signal(Vec::new());
    let off = harness.cx().signal(true);

    harness.mount(move |cx| pressable(cx, hits, off));

    let boxes = harness.marked(ThemeColor::SurfaceRaised);

    let [painted] = boxes[..] else {
        return Err(format!("expected the control: {boxes:?}"));
    };

    let (x, y) = painted.center();

    harness.click_at(x, y, Modifiers::default());
    harness.secondary_click_at(x, y);
    ensure_eq!(hits.get(&harness.cx()), Vec::<u32>::new(), "while disabled");

    off.set(&harness.cx(), false);
    harness.settle();
    harness.rest_pointer();
    harness.click_at(x, y, Modifiers::default());

    // GPUI reports the click before the release, the others after it.
    let mut taken = hits.get(&harness.cx());

    taken.sort_unstable();
    ensure_eq!(taken, [1, 2, 3], "once enabled");

    Ok(())
}

/// Which of the three controls wears the focus-visible colour.
fn focused<H: Harness>(harness: &mut H) -> Option<usize> {
    let ring = harness.marked(ThemeColor::Danger);

    let [painted] = ring[..] else {
        return None;
    };

    // Each is 24 high with a gap of 8.
    Some((painted.y / 32.).round() as usize + 1)
}

pub fn tab_and_shift_tab_move_focus<H: Harness>(harness: &mut H) -> Outcome {
    let (hits, off) = mount_controls(harness);

    let back = Modifiers {
        shift: true,
        ..Modifiers::default()
    };

    for expected in [1, 2, 3, 1] {
        harness.press(Key::Tab);
        ensure_eq!(focused(harness), Some(expected), "Tab moves forwards");
    }

    harness.key_down(Key::Tab, back, false);
    harness.key_up(Key::Tab, back);
    ensure_eq!(focused(harness), Some(3), "Shift-Tab moves backwards");

    harness.press(Key::Enter);
    ensure_eq!(
        hits.get(&harness.cx()),
        [3],
        "Enter acts on the focused one"
    );

    off.set(&harness.cx(), true);
    harness.settle();

    for expected in [1, 3] {
        harness.press(Key::Tab);
        ensure_eq!(focused(harness), Some(expected), "Tab skips a disabled one");
    }

    Ok(())
}

pub fn focus_visible_style_follows_the_keyboard<H: Harness>(harness: &mut H) -> Outcome {
    mount_controls(harness);

    harness.click_marked(ThemeColor::Accent, 0)?;
    harness.rest_pointer();
    ensure!(
        harness.marked(ThemeColor::Danger).is_empty(),
        "a click shows the keyboard focus style"
    );

    harness.press(Key::Tab);
    ensure_eq!(focused(harness), Some(2), "Tab continues from the click");

    Ok(())
}

/// A text field between two buttons.
fn field<B: Backend>(cx: &mut Setup<B>, value: Signal<String>, off: Signal<bool>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col gap-2">
            <button class="bg-accent w-40 h-6 focus-visible:bg-danger" on:click={move || {}}>
                "before"
            </button>
            <input
                class="bg-surface-raised w-40 h-6 focus-visible:bg-danger disabled:bg-line"
                aria-label="Name"
                value={value}
                disabled={off.get(cx)}
            />
            <button class="bg-accent w-40 h-6 focus-visible:bg-danger" on:click={move || {}}>
                "after"
            </button>
        </div>
    }
}

pub fn tab_moves_through_a_text_field<H: Harness>(harness: &mut H) -> Outcome {
    let value = harness.cx().signal(String::new());
    let off = harness.cx().signal(false);

    let back = Modifiers {
        shift: true,
        ..Modifiers::default()
    };

    harness.mount(move |cx| field(cx, value, off));

    for expected in [1, 2] {
        harness.press(Key::Tab);
        ensure_eq!(focused(harness), Some(expected), "Tab moves forwards");
    }

    harness.type_text("x");
    ensure_eq!(
        value.get(&harness.cx()),
        "x".to_owned(),
        "the focused field"
    );

    harness.press(Key::Tab);
    ensure_eq!(focused(harness), Some(3), "Tab leaves the field");

    for expected in [2, 1] {
        harness.key_down(Key::Tab, back, false);
        harness.key_up(Key::Tab, back);
        ensure_eq!(
            focused(harness),
            Some(expected),
            "Shift-Tab moves backwards"
        );
    }

    off.set(&harness.cx(), true);
    harness.settle();
    ensure_eq!(
        harness.marked(ThemeColor::Line).len(),
        1,
        "the disabled style of a field"
    );

    harness.press(Key::Tab);
    ensure_eq!(focused(harness), Some(3), "Tab skips a disabled field");

    Ok(())
}

fn styled<B: Backend>(cx: &mut Setup<B>, off: Signal<bool>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <button
                class="bg-accent w-40 h-6 hover:bg-danger active:bg-line disabled:bg-surface-raised"
                disabled={off.get(cx)}
                on:click={move || {}}
            >
                "press"
            </button>
        </div>
    }
}

/// The one box of the styled button, whatever colour it wears.
fn only<H: Harness>(harness: &mut H, color: ThemeColor) -> Result<Painted, String> {
    let boxes = harness.marked(color);

    match boxes[..] {
        [painted] => Ok(painted),
        _ => Err(format!(
            "expected one box marked {}; painted {}",
            color.name(),
            boxes.len()
        )),
    }
}

pub fn hover_and_active_styles_follow_the_pointer<H: Harness>(harness: &mut H) -> Outcome {
    let off = harness.cx().signal(false);

    harness.mount(move |cx| styled(cx, off));

    let (x, y) = only(harness, ThemeColor::Accent)?.center();

    harness.move_pointer(x, y);
    only(harness, ThemeColor::Danger)?;

    harness.pointer_down(x, y);
    only(harness, ThemeColor::Line)?;

    harness.pointer_up(x, y);
    only(harness, ThemeColor::Danger)?;

    harness.rest_pointer();
    only(harness, ThemeColor::Accent)?;

    Ok(())
}

pub fn disabled_style_replaces_hover<H: Harness>(harness: &mut H) -> Outcome {
    let off = harness.cx().signal(true);

    harness.mount(move |cx| styled(cx, off));

    let (x, y) = only(harness, ThemeColor::SurfaceRaised)?.center();

    harness.move_pointer(x, y);
    only(harness, ThemeColor::SurfaceRaised)?;
    ensure!(
        harness.marked(ThemeColor::Danger).is_empty(),
        "a disabled button takes a hover style"
    );

    // Enabled again with the pointer elsewhere. GPUI would not notice it
    // leaving a style that appeared under it while it stood still.
    harness.rest_pointer();
    off.set(&harness.cx(), false);
    harness.settle();
    only(harness, ThemeColor::Accent)?;

    harness.move_pointer(x, y);
    only(harness, ThemeColor::Danger)?;

    Ok(())
}

fn cart<B: Backend>(cx: &mut Setup<B>, count: Signal<u32>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            // rake-lint: allow(view-button-label) The case checks that the computed label names the button.
            <button on:click={move || {}}>"Remove " {count.get(cx)} " items"</button>
        </div>
    }
}

/// A button label that reads a signal is shown and announced as it changes.
pub fn computed_button_labels_follow_signals<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(1_u32);

    harness.mount(move |cx| cart(cx, count));

    for items in [1, 2] {
        count.set(&harness.cx(), items);
        harness.settle();

        let label = format!("Remove {items} items");

        ensure!(
            harness.texts().contains(&label),
            "the label shows {:?}",
            harness.texts()
        );

        if harness.accessibility().is_some() {
            ensure_eq!(
                node(harness, "button")?,
                Accessible::new("button", &label),
                "the button's name"
            );
        }
    }

    Ok(())
}

#[derive(Clone, Copy)]
struct Card {
    pressed: Signal<u32>,
    unread: Signal<u32>,
    off: Signal<bool>,
}

fn cards<B: Backend>(cx: &mut Setup<B>, card: Card) -> B::View {
    let Card {
        pressed,
        unread,
        off,
    } = card;

    rake::view! { portable cx =>
        <div class="flex flex-col">
            <button
                aria-label="Open card"
                disabled={off.get(cx)}
                on:click={
                    move |cx| {
                        pressed.update(cx, |pressed| *pressed += 1);
                    }
                }
            >
                <div class="bg-accent w-20 h-6"></div>
                <span>"Title"</span>
                if unread.get(cx) > 0 {
                    <div class="bg-danger w-20 h-6"></div>
                }
                <span>{format!("{} unread", unread.get(cx))}</span>
            </button>
            <button
                aria-label={format!("Star {}", unread.get(cx))}
                class="flex flex-row"
                on:click={move || {}}
            >
                <div class="bg-line w-6 h-6"></div>
                <div class="bg-ink-muted w-6 h-6"></div>
            </button>
        </div>
    }
}

fn mount_cards<H: Harness>(harness: &mut H) -> Card {
    let card = Card {
        pressed: harness.cx().signal(0),
        unread: harness.cx().signal(2),
        off: harness.cx().signal(false),
    };

    harness.mount(move |cx| cards(cx, card));

    card
}

/// The names of the buttons, sorted.
fn button_names<H: Harness>(harness: &mut H) -> Result<Vec<String>, String> {
    let mut names = harness
        .accessibility()
        .ok_or("no accessibility tree is exposed headlessly")?
        .into_iter()
        .filter(|node| node.role == "button")
        .map(|node| node.name)
        .collect::<Vec<_>>();

    names.sort_unstable();

    Ok(names)
}

pub fn buttons_with_markup_press_from_their_content<H: Harness>(harness: &mut H) -> Outcome {
    let card = mount_cards(harness);

    harness.click_marked(ThemeColor::Accent, 0)?;
    ensure_eq!(
        card.pressed.get(&harness.cx()),
        1,
        "a click on the content presses the button"
    );

    harness.press(Key::Enter);
    harness.press(Key::Space);
    ensure_eq!(
        card.pressed.get(&harness.cx()),
        3,
        "Enter and Space press the focused button"
    );

    card.off.set(&harness.cx(), true);
    harness.settle();
    harness.click_marked(ThemeColor::Accent, 0)?;
    harness.press(Key::Enter);
    ensure_eq!(card.pressed.get(&harness.cx()), 3, "disabled presses");

    Ok(())
}

pub fn button_markup_is_laid_out_and_named<H: Harness>(harness: &mut H) -> Outcome {
    let card = mount_cards(harness);

    ensure!(harness.has_text("Title"), "the content is not presented");
    ensure!(
        harness.has_text("2 unread"),
        "bound content is not presented"
    );
    ensure_eq!(
        button_names(harness)?,
        ["Open card", "Star 2"],
        "each button is one named button"
    );

    let above = harness.marked(ThemeColor::Accent);
    let below = harness.marked(ThemeColor::Danger);
    let left = harness.marked(ThemeColor::Line);
    let right = harness.marked(ThemeColor::InkMuted);

    ensure!(
        above.len() == 1 && below.len() == 1 && left.len() == 1 && right.len() == 1,
        "the content is not painted: {above:?} {below:?} {left:?} {right:?}"
    );
    let stacked = below[0].y >= above[0].y + above[0].height;
    let beside = right[0].x >= left[0].x + left[0].width && right[0].y == left[0].y;

    ensure!(stacked, "markup is a column: {above:?} {below:?}");
    ensure!(beside, "`flex-row` makes it a row: {left:?} {right:?}");

    card.unread.set(&harness.cx(), 0);
    harness.settle();

    ensure!(harness.has_text("0 unread"), "bound content is stale");
    ensure!(
        harness.marked(ThemeColor::Danger).is_empty(),
        "a branch inside a button did not follow its condition"
    );
    ensure_eq!(
        button_names(harness)?,
        ["Open card", "Star 0"],
        "a computed name follows its signal"
    );

    Ok(())
}
