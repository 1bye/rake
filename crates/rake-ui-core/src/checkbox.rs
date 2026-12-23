//! Checkboxes.
//!
//! The whole row is one control with the checkbox role: it takes focus, the
//! pointer and Space or Enter, and reports whether it is checked. Only the box
//! inside it is rebuilt, so focus survives a toggle on every backend.

use rake::portable::{
    Backend, Bound, ContainerSpec, ElementKind, EventHandlers, Role, Semantics, Setup, Signal,
    SourceLocation,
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
    pub fn on_change(
        mut self,
        handler: impl FnMut(bool, &mut rake::portable::Cx) + 'static,
    ) -> Self {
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
        let indicator = indicator(cx, &options, location.clone());
        let label = B::text(cx, &options.label);
        let checked = options.checked;

        let spec = ContainerSpec {
            kind: Some(ElementKind::Div),
            id: Some(options.id.clone()),
            aria_label: Some(options.label.clone()),
            style: tokens::style(tokens::CHECK_ROW, &location),
            class: Some(tokens::CHECK_ROW.to_owned()),
            semantics: Semantics {
                role: Some(Role::Checkbox),
                checked: Some(Bound::computed(move |cx| checked.get(cx))),
                disabled: options.disabled.state(),
                ..Semantics::default()
            },
            location,
            ..ContainerSpec::default()
        };

        let events = EventHandlers {
            on_click: Some(Box::new(move |_, cx| options.activate(cx))),
            ..EventHandlers::default()
        };

        B::container(cx, spec, vec![indicator, label], events, Default::default())
    })
}

/// The box, rebuilt whenever the value or the disabled state changes.
fn indicator<B: Backend>(
    cx: &mut Setup<B>,
    options: &CheckboxOptions,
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
                (true, _) => tokens::CHECK_DISABLED,
                (false, true) => tokens::CHECK_ON,
                (false, false) => tokens::CHECK_OFF,
            };

            let classes = format!("{} {paint}", tokens::CHECK_BOX);

            let spec = ContainerSpec {
                kind: Some(ElementKind::Div),
                style: tokens::style(&classes, &location),
                class: Some(classes),
                location: location.clone(),
                ..ContainerSpec::default()
            };

            let mark = checked.then(|| B::text(cx, CHECK_MARK));

            B::container(
                cx,
                spec,
                mark.into_iter().collect(),
                Default::default(),
                Default::default(),
            )
        },
    )
}

/// [`checkbox`] as a tag: `<Checkbox props={options} />`.
#[rake::component]
pub fn Checkbox<B: Backend>(props: CheckboxOptions, cx: &mut Setup<B>) -> B::View {
    checkbox(cx, props)
}
