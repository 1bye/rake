//! Rows and columns, optionally painted as a page or a card.

use rake::portable::{Backend, ContainerSpec, Direction, ElementKind, Setup};
use rake_theme::SpacingStep;

use crate::tokens;

/// The direction a stack lays its children out in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    /// Top to bottom.
    #[default]
    Column,
    /// Left to right.
    Row,
}

/// The background a stack paints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// The page background and primary text color, filling the parent.
    Page,
    /// A raised, bordered panel.
    Card,
}

impl Surface {
    pub(crate) fn classes(self) -> &'static str {
        match self {
            Self::Page => "w-full h-full bg-surface text-ink",
            Self::Card => "rounded-card border border-line bg-surface-raised text-ink",
        }
    }
}

/// Everything that describes one stack.
#[derive(Clone, Debug, Default)]
pub struct StackOptions {
    axis: Axis,
    gap: Option<SpacingStep>,
    padding: Option<SpacingStep>,
    centered: bool,
    wrap: bool,
    surface: Option<Surface>,
    name: Option<String>,
}

impl StackOptions {
    /// A column.
    pub fn column() -> Self {
        Self::default()
    }

    /// A row.
    pub fn row() -> Self {
        Self {
            axis: Axis::Row,
            ..Self::default()
        }
    }

    /// Spaces the children apart.
    #[must_use]
    pub fn gap(mut self, gap: SpacingStep) -> Self {
        self.gap = Some(gap);

        self
    }

    /// Pads the inside of the stack.
    #[must_use]
    pub fn padding(mut self, padding: SpacingStep) -> Self {
        self.padding = Some(padding);

        self
    }

    /// Centers the children across the axis instead of stretching them.
    #[must_use]
    pub fn centered(mut self) -> Self {
        self.centered = true;

        self
    }

    /// Lets children continue on further lines.
    #[must_use]
    pub fn wrap(mut self) -> Self {
        self.wrap = true;

        self
    }

    /// Paints a background.
    #[must_use]
    pub fn surface(mut self, surface: Surface) -> Self {
        self.surface = Some(surface);

        self
    }

    /// Names the group for assistive technology.
    #[must_use]
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());

        self
    }

    fn classes(&self) -> String {
        let mut classes = vec![match self.axis {
            Axis::Column => "flex flex-col",
            Axis::Row => "flex flex-row",
        }];

        classes.extend(self.gap.map(tokens::gap));
        classes.extend(self.padding.map(tokens::padding));
        classes.extend(self.centered.then_some("items-center"));
        classes.extend(self.wrap.then_some("flex-wrap"));
        classes.extend(self.surface.map(Surface::classes));

        classes.join(" ")
    }
}

/// Builds a stack around already built children.
///
/// Rows of a [`list`](crate::list()) sit in a column of their own, so a stack's
/// axis and gap do not reach them.
#[track_caller]
pub fn stack<B: Backend>(
    cx: &mut Setup<B>,
    options: StackOptions,
    children: Vec<B::View>,
) -> B::View {
    let location = tokens::caller();
    let classes = options.classes();

    let direction = match options.axis {
        Axis::Column => Direction::Column,
        Axis::Row => Direction::Row,
    };

    let spec = ContainerSpec {
        kind: Some(ElementKind::Div),
        style: tokens::style(&classes, &location),
        class: Some(classes),
        direction: Some(direction),
        aria_label: options.name,
        location,
        ..ContainerSpec::default()
    };

    B::container(cx, spec, children, Default::default(), Default::default())
}

/// [`stack`] as a tag: `<Stack props={options}>…</Stack>`.
#[rake::component]
pub fn Stack<B: Backend>(
    props: StackOptions,
    children: rake::portable::Children<B>,
    cx: &mut Setup<B>,
) -> B::View {
    stack(cx, props, children.into_vec())
}
