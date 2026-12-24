//! Buttons.

use rake::portable::{Backend, ButtonSpec, Cx, EventHandlers, Semantics, Setup};

use crate::behavior::{Action, Flag, press};
use crate::tokens;

/// The emphasis of a button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonVariant {
    /// The one main action of a view.
    Primary,
    /// An ordinary action.
    #[default]
    Secondary,
    /// A low-emphasis action without a visible outline.
    Ghost,
    /// A destructive action.
    Danger,
}

impl ButtonVariant {
    pub(crate) fn colors(self) -> &'static str {
        match self {
            Self::Primary => {
                "border-accent bg-accent text-accent-ink hover:border-ink active:border-ink \
                 active:opacity-80"
            }
            Self::Secondary => {
                "border-line bg-surface-raised text-ink hover:border-ink-muted active:bg-line"
            }
            // Painted with the page color: a button without an authored
            // background takes a backend's own.
            Self::Ghost => {
                "border-surface bg-surface text-accent hover:bg-surface-raised \
                 hover:border-surface-raised active:bg-line"
            }
            Self::Danger => {
                "border-danger bg-danger text-accent-ink hover:border-ink active:border-ink \
                 active:opacity-80"
            }
        }
    }
}

/// What a button shows. An icon carries its name, so it cannot be unnamed.
#[derive(Clone, Debug)]
enum Face {
    Text(String),
    Icon { glyph: String, name: String },
}

/// Everything that describes one button.
#[derive(Clone, Debug)]
pub struct ButtonOptions {
    id: String,
    face: Face,
    context: Option<String>,
    variant: ButtonVariant,
    disabled: Flag,
    on_press: Action,
}

impl ButtonOptions {
    /// A button showing `label`.
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        on_press: impl FnMut(&mut Cx) + 'static,
    ) -> Self {
        Self::with_face(id.into(), Face::Text(label.into()), Action::new(on_press))
    }

    /// A button showing only `glyph`, announced as `name`.
    pub fn icon(
        id: impl Into<String>,
        glyph: impl Into<String>,
        name: impl Into<String>,
        on_press: impl FnMut(&mut Cx) + 'static,
    ) -> Self {
        let face = Face::Icon {
            glyph: glyph.into(),
            name: name.into(),
        };

        Self::with_face(id.into(), face, Action::new(on_press))
    }

    fn with_face(id: String, face: Face, on_press: Action) -> Self {
        Self {
            id,
            face,
            context: None,
            variant: ButtonVariant::default(),
            disabled: Flag::default(),
            on_press,
        }
    }

    /// Sets the emphasis.
    #[must_use]
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;

        self
    }

    /// Disables the button, always or while a signal or memo is `true`.
    #[must_use]
    pub fn disabled(mut self, disabled: impl Into<Flag>) -> Self {
        self.disabled = disabled.into();

        self
    }

    /// Tells repeated buttons apart for assistive technology, as in
    /// "Remove, Notes". The visible words stay at the start of the name.
    #[must_use]
    pub fn context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());

        self
    }

    /// The name assistive technology announces.
    pub fn accessible_name(&self) -> String {
        let name = match &self.face {
            Face::Text(label) => label,
            Face::Icon { name, .. } => name,
        };

        match &self.context {
            Some(context) => format!("{name}, {context}"),
            None => name.clone(),
        }
    }

    fn visible(&self) -> &str {
        match &self.face {
            Face::Text(label) => label,
            Face::Icon { glyph, .. } => glyph,
        }
    }
}

/// Builds a button.
#[track_caller]
pub fn button<B: Backend>(cx: &mut Setup<B>, options: ButtonOptions) -> B::View {
    let location = tokens::caller();

    let classes = format!(
        "{} {} {} {}",
        tokens::BUTTON,
        options.variant.colors(),
        tokens::ACTIVATABLE,
        tokens::DISABLED
    );

    let spec = ButtonSpec {
        id: Some(options.id.clone()),
        aria_label: Some(options.accessible_name()),
        label: options.visible().to_owned(),
        computed_label: None,
        style: tokens::style(&classes, &location),
        class: Some(classes),
        semantics: Semantics {
            disabled: options.disabled.state(),
            ..Semantics::default()
        },
        location,
    };

    let disabled = options.disabled;
    let on_press = options.on_press.clone();

    B::button(
        cx,
        spec,
        EventHandlers::click(move |_, cx| {
            press(disabled, &on_press, cx);
        }),
        Default::default(),
    )
}

/// [`button`] as a tag: `<Button props={options} />`.
#[rake::component]
pub fn Button<B: Backend>(props: ButtonOptions, cx: &mut Setup<B>) -> B::View {
    button(cx, props)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_the_visible_words_and_icons_are_named() {
        let remove = ButtonOptions::new("remove", "Remove", |_| {}).context("Notes");
        let close = ButtonOptions::icon("close", "×", "Close", |_| {});

        assert_eq!(remove.accessible_name(), "Remove, Notes");
        assert_eq!(remove.visible(), "Remove");
        assert_eq!(close.accessible_name(), "Close");
        assert_eq!(close.visible(), "×");
    }
}
