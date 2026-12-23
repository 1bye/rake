//! Hairlines between groups.

use rake::portable::{Backend, ContainerSpec, ElementKind, Setup};

use crate::tokens;

/// Which way a divider runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    /// Across a column.
    #[default]
    Horizontal,
    /// Down a row that stretches its children.
    Vertical,
}

/// Builds a one-pixel divider in the theme's line color.
#[track_caller]
pub fn divider<B: Backend>(cx: &mut Setup<B>, orientation: Orientation) -> B::View {
    let location = tokens::caller();

    let classes = match orientation {
        Orientation::Horizontal => tokens::RULE_HORIZONTAL,
        Orientation::Vertical => tokens::RULE_VERTICAL,
    };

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
        Vec::new(),
        Default::default(),
        Default::default(),
    )
}

/// [`divider`] as a tag: `<Divider orientation={Orientation::Vertical} />`.
#[rake::component]
pub fn Divider<B: Backend>(orientation: Orientation, cx: &mut Setup<B>) -> B::View {
    divider(cx, orientation)
}
