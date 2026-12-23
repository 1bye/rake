//! Text runs: body copy, labels, captions and headings.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use rake::portable::{Backend, ContainerSpec, Cx, ElementKind, Setup};

use crate::tokens;

/// What a piece of text is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextRole {
    /// Reading text.
    #[default]
    Body,
    /// The name of a field or group.
    Label,
    /// Secondary or metadata text, muted unless a tone says otherwise.
    Caption,
    /// A heading of this level, 1 to 6.
    Heading(u8),
}

impl TextRole {
    pub(crate) fn classes(self) -> &'static str {
        match self {
            Self::Body => "text-body",
            Self::Label | Self::Caption => "text-caption",
            Self::Heading(_) => "text-heading",
        }
    }

    fn kind(self) -> ElementKind {
        match self {
            Self::Body => ElementKind::Paragraph,
            Self::Label | Self::Caption => ElementKind::Span,
            Self::Heading(level) => ElementKind::Heading(level.clamp(1, 6)),
        }
    }
}

/// The color of a piece of text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// Primary text color.
    #[default]
    Default,
    /// Secondary text color.
    Muted,
    /// Accent color.
    Accent,
    /// Error or destructive color.
    Danger,
}

impl Tone {
    pub(crate) fn classes(self) -> &'static str {
        match self {
            Self::Default => "text-ink",
            Self::Muted => "text-ink-muted",
            Self::Accent => "text-accent",
            Self::Danger => "text-danger",
        }
    }
}

type Compute = Rc<RefCell<dyn FnMut(&mut Cx) -> String>>;

#[derive(Clone)]
enum Content {
    Fixed(String),
    Bound(Compute),
}

impl fmt::Debug for Content {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed(text) => text.fmt(formatter),
            Self::Bound(_) => formatter.write_str("Bound"),
        }
    }
}

/// Everything that describes one piece of text.
#[derive(Clone, Debug)]
pub struct TextOptions {
    content: Content,
    role: TextRole,
    tone: Option<Tone>,
}

impl TextOptions {
    /// Fixed text.
    pub fn new(text: impl Into<String>) -> Self {
        Self::with_content(Content::Fixed(text.into()))
    }

    /// Text recomputed when the signals and memos `compute` reads change.
    pub fn bound(compute: impl FnMut(&mut Cx) -> String + 'static) -> Self {
        Self::with_content(Content::Bound(Rc::new(RefCell::new(compute))))
    }

    fn with_content(content: Content) -> Self {
        Self {
            content,
            role: TextRole::default(),
            tone: None,
        }
    }

    /// Sets what the text is for.
    #[must_use]
    pub fn role(mut self, role: TextRole) -> Self {
        self.role = role;

        self
    }

    /// Sets the color, replacing the role's default.
    #[must_use]
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = Some(tone);

        self
    }

    fn resolved_tone(&self) -> Tone {
        self.tone.unwrap_or(match self.role {
            TextRole::Caption => Tone::Muted,
            _ => Tone::Default,
        })
    }
}

/// Builds a text element.
#[track_caller]
pub fn text<B: Backend>(cx: &mut Setup<B>, options: TextOptions) -> B::View {
    let location = tokens::caller();

    let classes = format!(
        "{} {}",
        options.role.classes(),
        options.resolved_tone().classes()
    );

    let content = match options.content {
        Content::Fixed(ref text) => B::text(cx, text),
        Content::Bound(ref compute) => {
            let compute = Rc::clone(compute);

            B::bound_text(cx, location.clone(), move |cx| (compute.borrow_mut())(cx))
        }
    };

    let spec = ContainerSpec {
        kind: Some(options.role.kind()),
        style: tokens::style(&classes, &location),
        class: Some(classes),
        location,
        ..ContainerSpec::default()
    };

    B::container(
        cx,
        spec,
        vec![content],
        Default::default(),
        Default::default(),
    )
}

/// [`text`] as a tag: `<Text props={options} />`.
#[rake::component]
pub fn Text<B: Backend>(props: TextOptions, cx: &mut Setup<B>) -> B::View {
    text(cx, props)
}
