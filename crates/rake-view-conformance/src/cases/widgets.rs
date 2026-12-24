//! The portable `rake-ui-core` widgets, driven the same way on every backend.
//!
//! These check the widgets rather than the backend contract, so they have
//! their own [`widget_suite!`](crate::widget_suite).

use std::cell::RefCell;
use std::rc::Rc;

use rake::portable::{Backend, Key, Modifiers, Setup, Signal, ThemeColor};

use rake_ui_core::{
    Button, ButtonOptions, ButtonProps, ButtonVariant, Checkbox, CheckboxOptions, CheckboxProps,
    Divider, DividerProps, ListOptions, Orientation, SpacingStep, Stack, StackOptions, StackProps,
    Surface, Text, TextInputOptions, TextOptions, TextProps, TextRole, Tone, button, checkbox,
    divider, list, stack, text, text_input,
};

use crate::{
    Accessible, Harness, HarnessExt, Outcome, Painted, capture_warnings, ensure, ensure_eq,
};

/// The boxes of checkbox size painted with `role`.
fn check_boxes<H: Harness>(harness: &mut H, role: ThemeColor) -> Vec<Painted> {
    harness
        .marked(role)
        .into_iter()
        .filter(|painted| painted.width == 16. && painted.height == 16.)
        .collect()
}

/// The unchecked or checked box of the only checkbox.
fn click_check_box<H: Harness>(harness: &mut H, role: ThemeColor) -> Outcome {
    let boxes = check_boxes(harness, role);

    let [painted] = boxes[..] else {
        return Err(format!(
            "expected one checkbox box marked {}; painted {}",
            role.name(),
            boxes.len()
        ));
    };

    let (x, y) = painted.center();

    harness.click_at(x, y, Modifiers::default());
    harness.rest_pointer();

    Ok(())
}

/// The row of the only checkbox: the surface box that is not its box.
fn click_check_label<H: Harness>(harness: &mut H) -> Outcome {
    let label = harness
        .marked(ThemeColor::Surface)
        .into_iter()
        .find(|painted| painted.width != 16. || painted.height != 16.)
        .ok_or("the checkbox label is not painted")?;

    let (x, y) = label.center();

    harness.click_at(x, y, Modifiers::default());
    harness.rest_pointer();

    Ok(())
}

pub fn button_variants_paint_theme_tokens_and_press<H: Harness>(harness: &mut H) -> Outcome {
    let pressed = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&pressed);

    harness.mount(move |cx| {
        let children = [
            ("primary", ButtonVariant::Primary),
            ("secondary", ButtonVariant::Secondary),
            ("ghost", ButtonVariant::Ghost),
            ("danger", ButtonVariant::Danger),
        ]
        .map(|(name, variant)| {
            let log = Rc::clone(&log);

            cx.scope(name, |cx| {
                button(
                    cx,
                    ButtonOptions::new(name, name, move |_| log.borrow_mut().push(name))
                        .variant(variant),
                )
            })
        });

        stack(
            cx,
            StackOptions::column().gap(SpacingStep::Sm),
            children.into(),
        )
    });

    ensure_eq!(harness.marked(ThemeColor::Accent).len(), 1, "primary paint");
    ensure_eq!(
        harness.marked(ThemeColor::SurfaceRaised).len(),
        1,
        "secondary paint"
    );
    ensure_eq!(harness.marked(ThemeColor::Surface).len(), 1, "ghost paint");
    ensure_eq!(harness.marked(ThemeColor::Danger).len(), 1, "danger paint");

    for role in [
        ThemeColor::Accent,
        ThemeColor::SurfaceRaised,
        ThemeColor::Surface,
        ThemeColor::Danger,
    ] {
        harness.click_marked(role, 0)?;
    }

    ensure_eq!(
        pressed.borrow().clone(),
        ["primary", "secondary", "ghost", "danger"],
        "each variant presses its own handler"
    );

    Ok(())
}

pub fn disabled_button_ignores_pointer_and_keyboard<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);

    harness.mount(move |cx| {
        button(
            cx,
            ButtonOptions::new("off", "Off", move |cx| {
                count.update(cx, |n| *n += 1);
            })
            .variant(ButtonVariant::Primary)
            .disabled(true),
        )
    });

    ensure!(
        harness.marked(ThemeColor::Accent).is_empty(),
        "a disabled button keeps its variant paint"
    );

    harness.click_marked(ThemeColor::SurfaceRaised, 0)?;
    harness.press(Key::Enter);
    harness.press(Key::Space);

    ensure_eq!(count.get(&harness.cx()), 0, "disabled presses");

    Ok(())
}

pub fn reactive_disabled_button_follows_its_flag<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);
    let disabled = harness.cx().signal(false);

    harness.mount(move |cx| {
        button(
            cx,
            ButtonOptions::new("save", "Save", move |cx| {
                count.update(cx, |n| *n += 1);
            })
            .variant(ButtonVariant::Primary)
            .disabled(disabled),
        )
    });

    harness.click_marked(ThemeColor::Accent, 0)?;
    ensure_eq!(count.get(&harness.cx()), 1, "enabled press");

    disabled.set(&harness.cx(), true);
    harness.settle();

    ensure!(
        harness.marked(ThemeColor::Accent).is_empty(),
        "disabling does not repaint"
    );

    harness.click_marked(ThemeColor::SurfaceRaised, 0)?;
    ensure_eq!(count.get(&harness.cx()), 1, "disabled press");

    disabled.set(&harness.cx(), false);
    harness.settle();
    harness.click_marked(ThemeColor::Accent, 0)?;

    ensure_eq!(count.get(&harness.cx()), 2, "enabled again");

    Ok(())
}

pub fn button_activates_from_the_keyboard<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);

    harness.mount(move |cx| {
        button(
            cx,
            ButtonOptions::new("add", "Add", move |cx| {
                count.update(cx, |n| *n += 1);
            })
            .variant(ButtonVariant::Primary),
        )
    });

    harness.click_marked(ThemeColor::Accent, 0)?;
    harness.press(Key::Enter);
    harness.press(Key::Space);

    ensure_eq!(
        count.get(&harness.cx()),
        3,
        "click, Enter and Space each press once"
    );

    Ok(())
}

pub fn buttons_expose_accessible_names<H: Harness>(harness: &mut H) -> Outcome {
    harness.mount(|cx| {
        let close = button(cx, ButtonOptions::icon("close", "×", "Close", |_| {}));

        let remove = button(
            cx,
            ButtonOptions::new("remove", "Remove", |_| {}).context("Notes"),
        );

        stack(cx, StackOptions::row(), vec![close, remove])
    });

    let nodes = harness
        .accessibility()
        .ok_or("no accessibility tree is exposed headlessly")?;

    for name in ["Close", "Remove, Notes"] {
        let expected = Accessible::new("button", name);

        ensure!(
            nodes.contains(&expected),
            "{expected:?} is missing: {nodes:?}"
        );
    }

    Ok(())
}

pub fn text_presents_fixed_and_bound_content<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);

    harness.mount(move |cx| {
        let title = text(cx, TextOptions::new("Title").role(TextRole::Heading(2)));
        let label = text(cx, TextOptions::new("Name").role(TextRole::Label));

        let body = text(
            cx,
            TextOptions::bound(move |cx| format!("count {}", count.get(cx))),
        );

        let caption = text(
            cx,
            TextOptions::new("Note")
                .role(TextRole::Caption)
                .tone(Tone::Danger),
        );

        stack(
            cx,
            StackOptions::column(),
            vec![title, label, body, caption],
        )
    });

    for expected in ["Title", "Name", "count 0", "Note"] {
        ensure!(harness.has_text(expected), "`{expected}` is not presented");
    }

    harness.mark();
    count.set(&harness.cx(), 1);
    harness.settle();

    ensure!(
        harness.presented_since_mark("count 1"),
        "bound text does not follow its signal"
    );

    Ok(())
}

pub fn stacks_lay_out_rows_and_columns<H: Harness>(harness: &mut H) -> Outcome {
    harness.mount(|cx| {
        let first = button(
            cx,
            ButtonOptions::new("a", "a", |_| {}).variant(ButtonVariant::Primary),
        );

        let second = button(
            cx,
            ButtonOptions::new("b", "b", |_| {}).variant(ButtonVariant::Primary),
        );

        let row = stack(
            cx,
            StackOptions::row().gap(SpacingStep::Sm),
            vec![first, second],
        );

        let third = button(
            cx,
            ButtonOptions::new("c", "c", |_| {}).variant(ButtonVariant::Danger),
        );

        stack(
            cx,
            StackOptions::column()
                .gap(SpacingStep::Lg)
                .padding(SpacingStep::Md),
            vec![row, third],
        )
    });

    let row = harness.marked(ThemeColor::Accent);
    let below = harness.marked(ThemeColor::Danger);

    let ([first, second], [third]) = (&row[..], &below[..]) else {
        return Err(format!("expected three boxes: {row:?} {below:?}"));
    };

    ensure_eq!(first.y, second.y, "a row keeps one line");
    ensure_eq!(second.x - (first.x + first.width), 8., "small gap");
    ensure_eq!(first.x, 12., "medium padding");
    ensure_eq!(third.y - (first.y + first.height), 16., "large gap");

    Ok(())
}

pub fn dividers_paint_hairlines<H: Harness>(harness: &mut H) -> Outcome {
    harness.mount(|cx| {
        let across = divider(cx, Orientation::Horizontal);
        let left = text(cx, TextOptions::new("left"));
        let down = divider(cx, Orientation::Vertical);
        let right = text(cx, TextOptions::new("right"));

        let row = stack(
            cx,
            StackOptions::row().gap(SpacingStep::Sm),
            vec![left, down, right],
        );

        stack(
            cx,
            StackOptions::column().surface(Surface::Page),
            vec![across, row],
        )
    });

    let rules = harness.marked(ThemeColor::Line);

    let [across, down] = &rules[..] else {
        return Err(format!("expected two dividers: {rules:?}"));
    };

    ensure_eq!(across.height, 1., "horizontal thickness");

    let spans_width = across.width > 100.;

    ensure!(spans_width, "horizontal length: {across:?}");
    ensure_eq!(down.width, 1., "vertical thickness");

    let has_length = down.height > 1.;

    ensure!(has_length, "vertical length: {down:?}");

    Ok(())
}

pub fn checkbox_toggles_from_box_label_and_keyboard<H: Harness>(harness: &mut H) -> Outcome {
    let checked = harness.cx().signal(false);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&changes);

    harness.mount(move |cx| {
        let log = Rc::clone(&log);

        let option = checkbox(
            cx,
            CheckboxOptions::new("wrap", "Wrap lines", checked)
                .on_change(move |value, _| log.borrow_mut().push(value)),
        );

        stack(cx, StackOptions::column(), vec![option])
    });

    ensure!(!harness.has_text("✓"), "an unchecked box shows a mark");

    click_check_box(harness, ThemeColor::Surface)?;
    ensure!(checked.get(&harness.cx()), "the box does not toggle");
    ensure!(harness.has_text("✓"), "a checked box shows no mark");

    click_check_box(harness, ThemeColor::Accent)?;
    ensure!(!checked.get(&harness.cx()), "the box does not toggle back");

    click_check_label(harness)?;
    ensure!(checked.get(&harness.cx()), "the label does not toggle");

    harness.press(Key::Space);
    ensure!(!checked.get(&harness.cx()), "Space does not toggle");

    harness.press(Key::Enter);
    ensure!(
        checked.get(&harness.cx()),
        "focus is lost after a toggle, or Enter does not toggle"
    );

    ensure_eq!(
        changes.borrow().clone(),
        [true, false, true, false, true],
        "one change per activation"
    );

    Ok(())
}

pub fn disabled_checkbox_ignores_input<H: Harness>(harness: &mut H) -> Outcome {
    let checked = harness.cx().signal(false);
    let disabled = harness.cx().signal(true);

    harness.mount(move |cx| {
        checkbox(
            cx,
            CheckboxOptions::new("lock", "Locked", checked).disabled(disabled),
        )
    });

    click_check_box(harness, ThemeColor::SurfaceRaised)?;
    click_check_label(harness)?;
    harness.press(Key::Space);

    ensure!(!checked.get(&harness.cx()), "a disabled checkbox toggled");

    disabled.set(&harness.cx(), false);
    harness.settle();
    click_check_label(harness)?;

    ensure!(checked.get(&harness.cx()), "enabling has no effect");

    Ok(())
}

pub fn checkbox_reports_its_role_and_state<H: Harness>(harness: &mut H) -> Outcome {
    let checked = harness.cx().signal(false);
    let disabled = harness.cx().signal(false);

    harness.mount(move |cx| {
        checkbox(
            cx,
            CheckboxOptions::new("wrap", "Wrap", checked).disabled(disabled),
        )
    });

    for (value, off) in [(false, false), (true, false), (true, true)] {
        checked.set(&harness.cx(), value);
        disabled.set(&harness.cx(), off);
        harness.settle();

        let nodes = harness
            .accessibility()
            .ok_or("no accessibility tree is exposed headlessly")?;

        let expected = Accessible {
            checked: Some(value),
            disabled: off,
            ..Accessible::new("checkbox", "Wrap")
        };

        // One control, so one node besides whatever holds the text.
        let controls = nodes
            .iter()
            .filter(|node| node.role == "checkbox" || node.role == "button")
            .collect::<Vec<_>>();

        ensure_eq!(controls, [&expected], "checkbox nodes in {nodes:?}");
    }

    Ok(())
}

pub fn checkbox_is_one_tab_stop<H: Harness>(harness: &mut H) -> Outcome {
    let first = harness.cx().signal(false);
    let second = harness.cx().signal(false);

    harness.mount(move |cx| {
        let one = checkbox(cx, CheckboxOptions::new("one", "One", first));
        let two = checkbox(cx, CheckboxOptions::new("two", "Two", second));

        stack(cx, StackOptions::column(), vec![one, two])
    });

    harness.press(Key::Tab);
    harness.press(Key::Space);
    ensure!(first.get(&harness.cx()), "Tab does not reach the checkbox");

    harness.press(Key::Tab);
    harness.press(Key::Space);
    ensure!(
        second.get(&harness.cx()),
        "the second checkbox is not the next stop"
    );

    Ok(())
}

pub fn text_input_is_labelled_and_edits_its_signal<H: Harness>(harness: &mut H) -> Outcome {
    let name = harness.cx().signal(String::new());
    let commits = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&commits);

    harness.mount(move |cx| {
        let log = Rc::clone(&log);

        text_input(
            cx,
            TextInputOptions::new("name", "Name", name)
                .placeholder("Ada")
                .on_change(move |value, _| log.borrow_mut().push(value)),
        )
    });

    ensure!(harness.has_text("Name"), "the label is not visible");
    ensure!(harness.has_text("Ada"), "no placeholder");

    harness.click_marked(ThemeColor::Surface, 0)?;
    harness.type_text("Bo");

    ensure_eq!(name.get(&harness.cx()), "Bo".to_owned(), "the bound signal");

    harness.press(Key::Enter);

    ensure_eq!(commits.borrow().clone(), ["Bo"], "one committed value");

    Ok(())
}

pub fn disabled_text_input_ignores_input<H: Harness>(harness: &mut H) -> Outcome {
    let name = harness.cx().signal(String::new());
    let disabled = harness.cx().signal(true);

    harness.mount(move |cx| {
        text_input(
            cx,
            TextInputOptions::new("name", "Name", name).disabled(disabled),
        )
    });

    harness.click_marked(ThemeColor::SurfaceRaised, 0)?;
    harness.type_text("x");

    ensure_eq!(name.get(&harness.cx()), String::new(), "a disabled field");

    disabled.set(&harness.cx(), false);
    harness.settle();
    harness.click_marked(ThemeColor::Surface, 0)?;
    harness.type_text("y");

    ensure_eq!(name.get(&harness.cx()), "y".to_owned(), "enabled again");

    Ok(())
}

fn item_list<B: Backend>(cx: &mut Setup<B>, items: Signal<Vec<u32>>) -> B::View {
    list(
        cx,
        ListOptions::new("items").named("Items"),
        move |cx| items.get(cx),
        |item| *item,
        move |item, cx| {
            let name = text(cx, TextOptions::new(format!("item {item}")));

            let remove = button(
                cx,
                ButtonOptions::new(format!("remove-{item}"), "Remove", move |cx| {
                    items.update(cx, |items| items.retain(|other| *other != item));
                })
                .variant(ButtonVariant::Danger)
                .context(format!("item {item}")),
            );

            stack(
                cx,
                StackOptions::row().gap(SpacingStep::Sm).centered(),
                vec![name, remove],
            )
        },
    )
}

/// The row texts, top to bottom as the renderer lists them.
fn rows<H: Harness>(harness: &mut H) -> Vec<String> {
    harness
        .texts()
        .into_iter()
        .filter(|text| text.starts_with("item "))
        .collect()
}

pub fn list_follows_keys_and_rows_act_on_their_item<H: Harness>(harness: &mut H) -> Outcome {
    let items = harness.cx().signal(vec![1_u32, 2, 3]);

    harness.mount(move |cx| item_list(cx, items));

    ensure_eq!(rows(harness), ["item 1", "item 2", "item 3"], "first rows");

    harness.click_marked(ThemeColor::Danger, 1)?;
    ensure_eq!(rows(harness), ["item 1", "item 3"], "second row removed");

    items.update(&harness.cx(), |items| items.push(4));
    harness.settle();
    items.update(&harness.cx(), |items| items.reverse());
    harness.settle();

    harness.click_marked(ThemeColor::Danger, 0)?;
    ensure_eq!(
        items.get(&harness.cx()),
        [3, 1],
        "the top row removes its own item after a reorder"
    );

    Ok(())
}

fn tagged<B: Backend>(cx: &mut Setup<B>, count: Signal<u32>, checked: Signal<bool>) -> B::View {
    rake::view! { portable cx =>
        <Stack
            props={
                StackOptions::column()
                    .gap(SpacingStep::Sm)
                    .surface(Surface::Card)
            }
        >
            <Text props={TextOptions::new("Tagged")} />
            <Divider orientation={Orientation::Horizontal} />
            <Button
                props={
                    ButtonOptions::new("tag", "Tag", move |cx| {
                        count.update(cx, |n| *n += 1);
                    })
                    .variant(ButtonVariant::Primary)
                }
            />
            <Checkbox props={CheckboxOptions::new("tag-check", "Tagged box", checked)} />
        </Stack>
    }
}

pub fn widgets_compose_as_component_tags<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);
    let checked = harness.cx().signal(false);

    harness.mount(move |cx| tagged(cx, count, checked));

    ensure!(harness.has_text("Tagged"), "the text tag is not presented");

    harness.click_marked(ThemeColor::Accent, 0)?;
    harness.click_marked(ThemeColor::Accent, 0)?;
    click_check_box(harness, ThemeColor::Surface)?;

    ensure_eq!(count.get(&harness.cx()), 2, "the button tag presses");
    ensure!(checked.get(&harness.cx()), "the checkbox tag toggles");

    Ok(())
}

pub fn widgets_follow_theme_replacement<H: Harness>(harness: &mut H) -> Outcome {
    harness.install_theme(false);
    harness.mount(|cx| {
        let primary = button(
            cx,
            ButtonOptions::new("go", "Go", |_| {}).variant(ButtonVariant::Primary),
        );

        let rule = divider(cx, Orientation::Horizontal);

        stack(cx, StackOptions::column(), vec![primary, rule])
    });

    ensure_eq!(harness.marked(ThemeColor::Accent).len(), 1, "light accent");

    harness.set_theme(true);

    let dark = rake_theme::Theme::dark();

    ensure_eq!(
        harness.boxes(dark.color(ThemeColor::Accent)).len(),
        1,
        "dark accent"
    );
    ensure_eq!(
        harness.boxes(dark.color(ThemeColor::Line)).len(),
        1,
        "dark divider"
    );

    Ok(())
}

pub fn widgets_use_only_supported_utilities<H: Harness>(harness: &mut H) -> Outcome {
    let count = harness.cx().signal(0_u32);
    let checked = harness.cx().signal(true);
    let disabled = harness.cx().signal(false);
    let items = harness.cx().signal(vec![1_u32, 2]);
    let name = harness.cx().signal(String::new());

    let ((), warnings) = capture_warnings(|| {
        harness.mount(move |cx| {
            let tags = tagged(cx, count, checked);

            let ghost = button(
                cx,
                ButtonOptions::new("ghost", "Ghost", |_| {})
                    .variant(ButtonVariant::Ghost)
                    .disabled(disabled),
            );

            let locked = checkbox(
                cx,
                CheckboxOptions::new("locked", "Locked", checked).disabled(true),
            );

            let upright = divider(cx, Orientation::Vertical);
            let rows = item_list(cx, items);

            let field = text_input(
                cx,
                TextInputOptions::new("name", "Name", name).disabled(disabled),
            );

            stack(
                cx,
                StackOptions::column()
                    .gap(SpacingStep::Xxs)
                    .padding(SpacingStep::Xxl)
                    .centered()
                    .wrap()
                    .surface(Surface::Page)
                    .named("Gallery"),
                vec![tags, ghost, locked, upright, rows, field],
            )
        });

        disabled.set(&harness.cx(), true);
        checked.set(&harness.cx(), false);
        harness.settle();
    });

    ensure!(warnings.is_empty(), "skipped items: {warnings:?}");

    Ok(())
}

/// Declares one `#[test]` per widget case for a harness, with the same known
/// gap rules as [`conformance_suite!`](crate::conformance_suite).
#[macro_export]
macro_rules! widget_suite {
    ($harness:ty, $gaps:expr) => {
        $crate::widget_suite!(@cases $harness, $gaps;
            button_variants_paint_theme_tokens_and_press
            disabled_button_ignores_pointer_and_keyboard
            reactive_disabled_button_follows_its_flag
            button_activates_from_the_keyboard
            buttons_expose_accessible_names
            text_presents_fixed_and_bound_content
            stacks_lay_out_rows_and_columns
            dividers_paint_hairlines
            checkbox_toggles_from_box_label_and_keyboard
            disabled_checkbox_ignores_input
            checkbox_reports_its_role_and_state
            checkbox_is_one_tab_stop
            list_follows_keys_and_rows_act_on_their_item
            text_input_is_labelled_and_edits_its_signal
            disabled_text_input_ignores_input
            widgets_compose_as_component_tags
            widgets_follow_theme_replacement
            widgets_use_only_supported_utilities
        );
    };
    (@cases $harness:ty, $gaps:expr; $($case:ident)+) => {
        /// The portable widgets on this backend.
        mod widgets {
            use super::*;

            $(
                #[test]
                fn $case() {
                    $crate::run_case::<$harness>(
                        ::core::stringify!($case),
                        $crate::cases::widgets::$case::<$harness>,
                        $gaps,
                    );
                }
            )+

            #[test]
            fn every_known_gap_names_a_case() {
                let cases = [$(::core::stringify!($case)),+];

                let gaps: &[$crate::KnownGap] = $gaps;

                for gap in gaps {
                    ::core::assert!(cases.contains(&gap.case), "unknown case `{}`", gap.case);
                }
            }
        }
    };
}
