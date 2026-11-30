//! Statically dispatched primitive view contract used by the prototype.

use std::hash::Hash;

use crate::{Runtime, Theme};

/// Layout direction for a neutral container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Children are placed horizontally.
    Row,
    /// Children are placed vertically.
    Column,
}

/// The prototype's backend-neutral style subset.
#[derive(Clone, Copy, Debug, Default)]
pub struct Style {
    /// Background color as `0xRRGGBB`.
    pub background: Option<u32>,
    /// Foreground/text color as `0xRRGGBB`.
    pub foreground: Option<u32>,
    /// Uniform logical-pixel padding.
    pub padding: Option<f32>,
    /// Logical-pixel child gap.
    pub gap: Option<f32>,
    /// Logical-pixel corner radius.
    pub radius: Option<f32>,
    /// Logical-pixel width.
    pub width: Option<f32>,
}

impl Style {
    /// Themed application surface.
    pub fn surface(theme: &Theme) -> Self {
        Self {
            background: Some(theme.surface),
            foreground: Some(theme.ink),
            padding: Some(24.),
            gap: Some(12.),
            ..Self::default()
        }
    }

    /// Themed push button.
    pub fn button(theme: &Theme) -> Self {
        Self {
            background: Some(theme.accent),
            foreground: Some(theme.accent_ink),
            padding: Some(8.),
            gap: Some(8.),
            radius: Some(6.),
            ..Self::default()
        }
    }

    /// Themed keyed-list row.
    pub fn row(theme: &Theme) -> Self {
        Self {
            background: Some(theme.accent),
            foreground: Some(theme.accent_ink),
            padding: Some(6.),
            radius: Some(6.),
            width: Some(240.),
            ..Self::default()
        }
    }

    /// Themed plain text.
    pub fn text(theme: &Theme) -> Self {
        Self {
            foreground: Some(theme.ink),
            ..Self::default()
        }
    }
}

/// A renderer backend for the prototype's neutral primitives.
///
/// All dispatch is static. Production versions of this contract are expected to
/// be much wider and to use associated node/builder types rather than forcing
/// every child through one view type.
pub trait PortableBackend: Clone + 'static {
    /// The backend's view or element type.
    type View;

    /// Builds a flex-like container.
    fn container(
        &self,
        direction: Direction,
        style: Style,
        children: Vec<Self::View>,
    ) -> Self::View;

    /// Builds static text.
    fn text(&self, text: impl Into<String>, style: Style) -> Self::View;

    /// Builds text recomputed after prototype runtime invalidation.
    fn bound_text(
        &self,
        runtime: Runtime,
        compute: impl Fn() -> String + 'static,
        style: Style,
    ) -> Self::View;

    /// Builds a labelled push button.
    fn button(
        &self,
        id: &str,
        label: &str,
        style: Style,
        on_click: impl FnMut() + 'static,
    ) -> Self::View;

    /// Builds keyed children whose item values are recomputed after invalidation.
    fn keyed<T, K>(
        &self,
        runtime: Runtime,
        items: impl Fn() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl Fn(T) -> Self::View + 'static,
    ) -> Self::View
    where
        T: 'static,
        K: Clone + Eq + Hash + 'static;
}
