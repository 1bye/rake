//! Checkboxes.
//!
//! The label is a button that stays mounted, so keyboard focus survives a
//! toggle on every backend. Only the box beside it is rebuilt. The box takes
//! pointer clicks and is not a second tab stop.

use rake::portable::{
    Backend, ButtonSpec, ContainerSpec, ElementKind, EventHandlers, Setup, Signal, SourceLocation,
};

use crate::behavior::{Change, Flag, toggle};
use crate::tokens;

/// The mark shown in a checked box.
const CHECK_MARK: &str = "✓";

/// Everything that describes one checkbox.
#[derive(Clone)]
pub struct CheckboxOptions {
    id: String,
    label: String,
    checked: Signal<bool>,
    disabled: Flag,
    on_change: Option<Change<bool>>,
}

impl CheckboxOptions {
    /// A checkbox showing and writing `checked`.
    pub fn new(id: impl Into<String>, label: impl Into<String>, checked: Signal<bool>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: Flag::default(),
            on_change: None,
        }
    }

    /// Disables the checkbox, always or while a signal or memo is `true`.
    #[must_use]
    pub fn disabled(mut self, disabled: impl Into<Flag>) -> Self {
        self.disabled = disabled.into();

        self
    }

    /// Reports each change the user makes, after `checked` is written.
    #[must_use]
    pub fn on_change(mut self, handler: impl FnMut(bool, &mut rake::portable::Cx) + 'static) -> Self {
        self.on_change = Some(Change::new(handler));

        self
    }

    fn activate(&self, cx: &mut rake::portable::Cx) {
        toggle(self.checked, self.disabled, self.on_change.as_ref(), cx);
    }
}

/// Builds a checkbox.
#[track_caller]
pub fn checkbox<B: Backend>(cx: &mut Setup<B>, options: CheckboxOptions) -> B::View {
    let location = tokens::caller();

    cx.scope(("rake-ui::checkbox", options.id.clone()), |cx| {
        let indicator = indicator(cx, options.clone(), location.clone());

        // Its own scope: the box's selector is built at the same location.
        let label = cx.scope("label", |cx| {
            let disabled = options.disabled;

            if let Flag::Fixed(disabled) = disabled {
                return label(cx, &options, disabled, location.clone());
            }

            let options = options.clone();
            let location = location.clone();

            B::conditional(
                cx,
                location.clone(),
                move |cx| disabled.get(cx),
                move |disabled, cx| self::label(cx, &options, disabled, location.clone()),
            )
        });

        let classes = "flex flex-row items-center gap-2";

        let spec = ContainerSpec {
            kind: Some(ElementKind::Div),
            style: tokens::style(classes, &location),
            class: Some(classes.to_owned()),
            location,
            ..ContainerSpec::default()
        };

        B::container(
            cx,
            spec,
            vec![indicator, label],
            Default::default(),
            Default::default(),
        )
    })
}

/// The box, rebuilt whenever the value or the disabled state changes.
fn indicator<B: Backend>(
    cx: &mut Setup<B>,
    options: CheckboxOptions,
    location: SourceLocation,
) -> B::View {
    let checked = options.checked;
    let disabled = options.disabled;

    B::conditional(
        cx,
        location.clone(),
        move |cx| (checked.get(cx), disabled.get(cx)),
        move |(checked, disabled), cx| {
            let paint = match (disabled, checked) {
                (true, _) => tokens::DISABLED.to_owned(),
                (false, true) => format!("{} {}", tokens::CHECK_ON, tokens::ACTIVATABLE),
                (false, false) => format!("{} {}", tokens::CHECK_OFF, tokens::ACTIVATABLE),
            };
            let classes = format!("{} {paint}", tokens::CHECK_BOX);
            let state = if checked { "checked" } else { "not checked" };

            let spec = ContainerSpec {
                kind: Some(ElementKind::Div),
                id: Some(format!("{}-box", options.id)),
                aria_label: Some(format!("{}: {state}", options.label)),
                style: tokens::style(&classes, &location),
                class: Some(classes),
                location: location.clone(),
                ..ContainerSpec::default()
            };

            let mark = checked.then(|| B::text(cx, CHECK_MARK));
            let options = options.clone();

            let events = EventHandlers {
                on_click: Some(Box::new(move |_, cx| options.activate(cx))),
                ..EventHandlers::default()
            };

            B::container(
                cx,
                spec,
                mark.into_iter().collect(),
                events,
                Default::default(),
            )
        },
    )
}

/// The focusable half.
fn label<B: Backend>(
    cx: &mut Setup<B>,
    options: &CheckboxOptions,
    disabled: bool,
    location: SourceLocation,
) -> B::View {
    let classes = if disabled {
        format!("{} text-ink-muted", tokens::CHECK_LABEL)
    } else {
        format!(
            "{} text-ink {}",
            tokens::CHECK_LABEL,
            tokens::ACTIVATABLE
        )
    };

    let spec = ButtonSpec {
        id: Some(options.id.clone()),
        aria_label: Some(options.label.clone()),
        label: options.label.clone(),
        style: tokens::style(&classes, &location),
        class: Some(classes),
        location,
    };

    let options = options.clone();

    B::button(
        cx,
        spec,
        move |_, cx| options.activate(cx),
        Default::default(),
    )
}

/// [`checkbox`] as a tag: `<Checkbox props={options} />`.
#[rake::component]
pub fn Checkbox<B: Backend>(props: CheckboxOptions, cx: &mut Setup<B>) -> B::View {
    checkbox(cx, props)
}
