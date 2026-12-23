//! The portable text input.

use rake::portable::{
    Backend, ClickEvent, Cx, FocusEvent, InputEvent, Key, Setup, Signal, ThemeColor,
};

use super::Log;
use crate::{Accessible, Harness, HarnessExt, Outcome, ensure, ensure_eq};

fn form<B: Backend>(
    value: Signal<String>,
    disabled: Signal<bool>,
    log: Log,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col gap-4 items-start">
            <input
                id="name"
                aria-label="Name"
                class="bg-accent"
                placeholder="Your name"
                value={value}
                disabled={disabled.get(cx)}
                on:input={
                    {
                        let log = log.clone();

                        move |event: InputEvent, _cx: &mut Cx| {
                            log.push(format!("input {}", event.text));
                        }
                    }
                }
                on:change={
                    {
                        let log = log.clone();

                        move |event: InputEvent, _cx: &mut Cx| {
                            log.push(format!("change {}", event.text));
                        }
                    }
                }
                on:focus={
                    {
                        let log = log.clone();

                        move |_event: FocusEvent, _cx: &mut Cx| log.push("focus")
                    }
                }
                on:blur={
                    {
                        let log = log.clone();

                        move |_event: FocusEvent, _cx: &mut Cx| log.push("blur")
                    }
                }
            />
            <button
                id="elsewhere"
                aria-label="Elsewhere"
                class="bg-danger w-20 h-10"
                on:click={|_event: ClickEvent, _cx: &mut Cx| {}}
            >
                "Elsewhere"
            </button>
        </div>
    }
}

struct Form {
    value: Signal<String>,
    disabled: Signal<bool>,
    log: Log,
}

impl Form {
    fn mount<H: Harness>(h: &mut H) -> Self {
        let mut cx = h.cx();
        let value = cx.signal(String::new());
        let disabled = cx.signal(false);
        let log = Log::default();
        let mounted = log.clone();

        h.mount(move |setup| form::<H::Backend>(value, disabled, mounted.clone(), setup));

        Self {
            value,
            disabled,
            log,
        }
    }

    fn value<H: Harness>(&self, h: &H) -> String {
        self.value.get(&h.cx())
    }

    /// What the input reported since the last call, without focus changes.
    fn edits(&self) -> Vec<String> {
        self.log
            .take()
            .into_iter()
            .filter(|entry| entry != "focus" && entry != "blur")
            .collect()
    }
}

fn entries(entries: &[&str]) -> Vec<String> {
    entries.iter().map(|&entry| entry.to_owned()).collect()
}

pub fn input_shows_its_value_and_placeholder<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    ensure!(h.has_text("Your name"), "no placeholder: {:?}", h.texts());

    form.value.set(&h.cx(), "Ada".to_owned());
    h.settle();

    ensure!(h.has_text("Ada"), "no written value: {:?}", h.texts());
    ensure!(!h.has_text("Your name"), "the placeholder stayed");

    form.value.set(&h.cx(), String::new());
    h.settle();

    ensure!(h.has_text("Your name"), "no placeholder after clearing");
    ensure_eq!(
        form.log.take(),
        Vec::<String>::new(),
        "application writes are not the user's edits"
    );

    Ok(())
}

pub fn typing_updates_the_signal_and_reports_input<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    h.click_marked(ThemeColor::Accent, 0)?;
    h.type_text("hi");

    ensure_eq!(form.value(h), "hi".to_owned(), "the bound signal");
    ensure_eq!(
        form.edits(),
        entries(&["input h", "input hi"]),
        "one input event per edit"
    );
    ensure!(
        h.has_text("hi"),
        "the typed text is not shown: {:?}",
        h.texts()
    );

    h.press(Key::Backspace);
    ensure_eq!(form.value(h), "h".to_owned(), "after Backspace");
    ensure_eq!(form.edits(), entries(&["input h"]), "Backspace is an edit");

    Ok(())
}

pub fn enter_and_blur_report_change_once<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    h.click_marked(ThemeColor::Accent, 0)?;
    h.type_text("a");
    form.log.take();

    h.press(Key::Enter);
    ensure_eq!(form.edits(), entries(&["change a"]), "Enter commits");

    h.press(Key::Enter);
    ensure_eq!(form.edits(), Vec::<String>::new(), "nothing new to commit");

    h.type_text("b");
    form.log.take();
    h.click_marked(ThemeColor::Danger, 0)?;
    ensure_eq!(
        form.log.take(),
        entries(&["change ab", "blur"]),
        "leaving commits before it blurs"
    );

    Ok(())
}

pub fn input_reports_focus_and_blur<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure_eq!(form.log.take(), entries(&["focus"]), "focusing");

    h.click_marked(ThemeColor::Danger, 0)?;
    ensure_eq!(form.log.take(), entries(&["blur"]), "leaving without edits");

    Ok(())
}

pub fn typing_continues_after_the_application_writes<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    h.click_marked(ThemeColor::Accent, 0)?;
    form.value.set(&h.cx(), "ab".to_owned());
    h.settle();
    h.type_text("c");

    ensure_eq!(
        form.value(h),
        "abc".to_owned(),
        "the caret follows a written value"
    );
    ensure_eq!(form.edits(), entries(&["input abc"]), "one edit");

    Ok(())
}

pub fn disabled_input_takes_no_edits<H: Harness>(h: &mut H) -> Outcome {
    let form = Form::mount(h);

    form.disabled.set(&h.cx(), true);
    h.settle();
    h.click_marked(ThemeColor::Accent, 0)?;
    h.type_text("x");

    ensure_eq!(form.value(h), String::new(), "a disabled field changed");
    ensure_eq!(form.log.take(), Vec::<String>::new(), "no events");

    form.disabled.set(&h.cx(), false);
    h.settle();
    h.click_marked(ThemeColor::Accent, 0)?;
    h.type_text("y");

    ensure_eq!(form.value(h), "y".to_owned(), "enabled again");

    Ok(())
}

pub fn input_is_exposed_to_accessibility<H: Harness>(h: &mut H) -> Outcome {
    let _form = Form::mount(h);

    let nodes = h
        .accessibility()
        .ok_or("no accessibility tree is exposed headlessly")?;

    let expected = Accessible {
        role: "text-input".to_owned(),
        name: "Name".to_owned(),
    };

    ensure!(nodes.contains(&expected), "no {expected:?} in {nodes:?}");

    Ok(())
}
