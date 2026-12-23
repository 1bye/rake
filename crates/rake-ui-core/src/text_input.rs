//! Single-line text fields.
//!
//! The portable vocabulary has no label association, so the visible label is
//! a text run above the field and the same words are the field's accessible
//! name.

use rake::portable::{
    Backend, ContainerSpec, ElementKind, EventHandlers, InputEvent, Setup, Signal, SourceLocation,
    TextInputSpec,
};

use crate::behavior::{Change, Flag};
use crate::tokens;

/// Everything that describes one text field.
#[derive(Clone)]
pub struct TextInputOptions {
    id: String,
    label: String,
    value: Signal<String>,
    placeholder: String,
    disabled: Flag,
    on_input: Option<Change<String>>,
    on_change: Option<Change<String>>,
}

impl TextInputOptions {
    /// A field labelled `label`, showing and writing `value`.
    pub fn new(id: impl Into<String>, label: impl Into<String>, value: Signal<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            value,
            placeholder: String::new(),
            disabled: Flag::default(),
            on_input: None,
            on_change: None,
        }
    }

    /// Sets the text shown while the value is empty. It does not replace the
    /// label.
    #[must_use]
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();

        self
    }

    /// Disables the field, always or while a signal or memo is `true`.
    #[must_use]
    pub fn disabled(mut self, disabled: impl Into<Flag>) -> Self {
        self.disabled = disabled.into();

        self
    }

    /// Reports the value after each edit the user makes, once `value` is
    /// written.
    #[must_use]
    pub fn on_input(
        mut self,
        handler: impl FnMut(String, &mut rake::portable::Cx) + 'static,
    ) -> Self {
        self.on_input = Some(Change::new(handler));

        self
    }

    /// Reports the value when the user commits an edit, with Enter or by
    /// leaving the field.
    #[must_use]
    pub fn on_change(
        mut self,
        handler: impl FnMut(String, &mut rake::portable::Cx) + 'static,
    ) -> Self {
        self.on_change = Some(Change::new(handler));

        self
    }

    fn events(&self) -> EventHandlers {
        let report = |change: Change<String>| {
            Box::new(move |event: InputEvent, cx: &mut rake::portable::Cx| {
                change.report(event.text, cx);
            }) as Box<dyn FnMut(InputEvent, &mut rake::portable::Cx)>
        };

        EventHandlers {
            on_input: self.on_input.clone().map(report),
            on_change: self.on_change.clone().map(report),
            ..EventHandlers::default()
        }
    }
}

/// Builds a labelled text field.
#[track_caller]
pub fn text_input<B: Backend>(cx: &mut Setup<B>, options: TextInputOptions) -> B::View {
    let location = tokens::caller();

    cx.scope(("rake-ui::text-input", options.id.clone()), |cx| {
        let disabled = options.disabled;

        if let Flag::Fixed(disabled) = disabled {
            return paint(cx, &options, disabled, location);
        }

        B::conditional(
            cx,
            location.clone(),
            move |cx| disabled.get(cx),
            move |disabled, cx| paint(cx, &options, disabled, location.clone()),
        )
    })
}

fn paint<B: Backend>(
    cx: &mut Setup<B>,
    options: &TextInputOptions,
    disabled: bool,
    location: SourceLocation,
) -> B::View {
    let classes = if disabled {
        format!("{} {}", tokens::FIELD, tokens::DISABLED)
    } else {
        format!("{} {}", tokens::FIELD, tokens::FIELD_ENABLED)
    };

    let spec = TextInputSpec {
        id: Some(options.id.clone()),
        aria_label: Some(options.label.clone()),
        placeholder: options.placeholder.clone(),
        style: tokens::style(&classes, &location),
        class: Some(classes),
        location: location.clone(),
    };

    let flag = options.disabled;

    let field = B::text_input(
        cx,
        spec,
        options.value,
        move |cx| flag.get(cx),
        options.events(),
        Default::default(),
    );

    let caption_classes = if disabled {
        "text-caption text-ink-muted"
    } else {
        "text-caption text-ink"
    };

    let caption = ContainerSpec {
        kind: Some(ElementKind::Span),
        style: tokens::style(caption_classes, &location),
        class: Some(caption_classes.to_owned()),
        location: location.clone(),
        ..ContainerSpec::default()
    };

    let words = B::text(cx, &options.label);

    let caption = B::container(
        cx,
        caption,
        vec![words],
        Default::default(),
        Default::default(),
    );

    let classes = tokens::FIELD_GROUP;

    let group = ContainerSpec {
        kind: Some(ElementKind::Div),
        style: tokens::style(classes, &location),
        class: Some(classes.to_owned()),
        location,
        ..ContainerSpec::default()
    };

    B::container(
        cx,
        group,
        vec![caption, field],
        Default::default(),
        Default::default(),
    )
}

/// [`text_input`] as a tag: `<TextInput props={options} />`.
#[rake::component]
pub fn TextInput<B: Backend>(props: TextInputOptions, cx: &mut Setup<B>) -> B::View {
    text_input(cx, props)
}
