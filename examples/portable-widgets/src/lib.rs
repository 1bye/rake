//! One screen of `rake-ui-core` widgets, shared by the GPUI and zgx examples.

use rake::portable::{Backend, Setup, Signal};

use rake_ui_core::{
    Button, ButtonOptions, ButtonProps, ButtonVariant, Checkbox, CheckboxOptions, CheckboxProps,
    Divider, DividerProps, ListOptions, Orientation, SpacingStep, Stack, StackOptions, StackProps,
    Surface, Text, TextInput, TextInputOptions, TextInputProps, TextOptions, TextProps, TextRole,
    button, list, stack, text,
};

/// The notes, one keyed row each. The generic list is not a tag, so it is
/// wrapped in a component of its own.
#[rake::component]
pub fn Notes<B: Backend>(
    notes: Signal<Vec<u32>>,
    locked: Signal<bool>,
    cx: &mut Setup<B>,
) -> B::View {
    list(
        cx,
        ListOptions::new("notes").named("Notes"),
        move |cx| notes.get(cx),
        |note| *note,
        move |note, cx| {
            let title = text(cx, TextOptions::new(format!("Note {note}")));

            let remove = button(
                cx,
                ButtonOptions::icon(
                    format!("remove-{note}"),
                    "×",
                    format!("Remove note {note}"),
                    move |cx| {
                        notes.update(cx, |notes| notes.retain(|other| *other != note));
                    },
                )
                .variant(ButtonVariant::Ghost)
                .disabled(locked),
            );

            stack(
                cx,
                StackOptions::row().gap(SpacingStep::Sm).centered(),
                vec![remove, title],
            )
        },
    )
}

/// Every first-slice widget on one screen.
#[rake::component]
pub fn Gallery<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let notes = cx.signal(vec![1_u32, 2, 3]);
    let next = cx.signal(4_u32);
    let locked = cx.signal(false);
    let empty = cx.memo(move |cx| notes.get(cx).is_empty());
    let title = cx.signal(String::new());

    rake::view! { cx =>
        <Stack
            props={
                StackOptions::column()
                    .gap(SpacingStep::Md)
                    .padding(SpacingStep::Lg)
                    .surface(Surface::Page)
            }
        >
            <Text
                props={
                    TextOptions::bound(move |cx| {
                        let title = title.get(cx);

                        if title.is_empty() {
                            "Portable widgets".to_owned()
                        } else {
                            title
                        }
                    })
                        .role(TextRole::Heading(1))
                }
            />
            <Text
                props={
                    TextOptions::bound(move |cx| format!("Notes: {}", notes.get(cx).len()))
                        .role(TextRole::Caption)
                }
            />
            <Stack
                props={
                    StackOptions::column()
                        .gap(SpacingStep::Sm)
                        .padding(SpacingStep::Md)
                        .surface(Surface::Card)
                }
            >
                <TextInput
                    props={
                        TextInputOptions::new("title", "Title", title)
                            .placeholder("Name this list")
                            .disabled(locked)
                    }
                />
                <Checkbox props={CheckboxOptions::new("lock", "Lock notes", locked)} />
                <Divider orientation={Orientation::Horizontal} />
                <Notes notes={notes} locked={locked} />
            </Stack>
            <Stack props={StackOptions::row().gap(SpacingStep::Sm).wrap()}>
                <Button
                    props={
                        ButtonOptions::new("add", "Add note", move |cx| {
                            let note = next.get(cx);

                            notes.update(cx, |notes| notes.push(note));
                            next.set(cx, note + 1);
                        })
                        .variant(ButtonVariant::Primary)
                        .disabled(locked)
                    }
                />
                <Button
                    props={
                        ButtonOptions::new("reverse", "Reverse", move |cx| {
                            notes.update(cx, |notes| notes.reverse());
                        })
                    }
                />
                <Button
                    props={
                        ButtonOptions::new("clear", "Remove all", move |cx| {
                            notes.set(cx, Vec::new());
                        })
                        .variant(ButtonVariant::Danger)
                        .disabled(empty)
                    }
                />
            </Stack>
        </Stack>
    }
}
