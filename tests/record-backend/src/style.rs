//! Portable style to the recorded layout and paint subset.

use rake_view_core::portable::{
    Align, Color, Direction, Display, Edges, FlexWrap, Justify, Length, Overflow, StateVariant,
    Style, StyleItem, StyleProperty, ThemeColor, ThemeRadius, Visibility,
};

use taffy::prelude::{Dimension, LengthPercentage, LengthPercentageAuto};
use taffy::{AlignContent, AlignItems, FlexDirection};

use crate::host::Window;

/// Logical pixels per root-relative unit.
const ROOT_FONT_PX: f32 = 16.;

/// A background or border colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// A literal colour.
    Color(Color),
    /// A theme role, resolved at paint time.
    Role(ThemeColor),
}

impl Paint {
    pub(crate) fn resolve(self, theme: &rake_theme::Theme) -> Color {
        match self {
            Self::Color(color) => color,
            Self::Role(role) => theme.color(role),
        }
    }
}

/// A corner radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Radius {
    /// Logical pixels.
    Px(f32),
    /// A theme role, resolved at paint time.
    Role(ThemeRadius),
}

/// The resolved style subset of one node.
#[derive(Clone, Debug, Default)]
pub struct Resolved {
    /// Flexbox layout.
    pub layout: taffy::Style,
    /// Background paint.
    pub background: Option<Paint>,
    /// Border paint.
    pub border_color: Option<Paint>,
    /// Corner radius.
    pub radius: Option<Radius>,
    /// Laid out but neither painted nor hit-testable.
    pub invisible: bool,
    /// Ringed in the theme's focus color.
    pub ring: bool,
}

impl Resolved {
    /// Whether painting depends on the theme.
    pub(crate) fn themed(&self) -> bool {
        self.ring
            || matches!(self.background, Some(Paint::Role(_)))
            || matches!(self.border_color, Some(Paint::Role(_)))
            || matches!(self.radius, Some(Radius::Role(_)))
    }
}

fn pixels(length: Length) -> Option<f32> {
    length.logical_px(ROOT_FONT_PX)
}

fn dimension(length: Length) -> Dimension {
    match length {
        Length::Fraction(fraction) => Dimension::percent(fraction),
        length => pixels(length).map_or_else(Dimension::auto, Dimension::length),
    }
}

fn limit(length: Length) -> LengthPercentageAuto {
    match length {
        Length::Fraction(fraction) => LengthPercentageAuto::percent(fraction),
        length => {
            pixels(length).map_or_else(LengthPercentageAuto::auto, LengthPercentageAuto::length)
        }
    }
}

/// A length with no `auto` form: `None` for `auto`.
fn definite(length: Length) -> Option<LengthPercentage> {
    match length {
        Length::Fraction(fraction) => Some(LengthPercentage::percent(fraction)),
        length => pixels(length).map(LengthPercentage::length),
    }
}

fn align(value: Align) -> Option<AlignItems> {
    match value {
        Align::Auto => None,
        Align::Start => Some(AlignItems::START),
        Align::Center => Some(AlignItems::CENTER),
        Align::End => Some(AlignItems::END),
        Align::Stretch => Some(AlignItems::STRETCH),
        Align::Baseline => Some(AlignItems::BASELINE),
    }
}

fn flex_direction(direction: Direction) -> Option<FlexDirection> {
    match direction {
        Direction::Row => Some(FlexDirection::Row),
        Direction::Column => Some(FlexDirection::Column),
        Direction::RowReverse => Some(FlexDirection::RowReverse),
        Direction::ColumnReverse => Some(FlexDirection::ColumnReverse),
        Direction::Overlay => None,
    }
}

/// Applies `style` over a flex container flowing in `direction`, recording
/// what the backend skips on `window`.
pub(crate) fn resolve(direction: Direction, style: &Style, window: &Window) -> Resolved {
    let mut resolved = Resolved::default();

    if let Some(direction) = flex_direction(direction) {
        resolved.layout.flex_direction = direction;
    }

    for item in &style.items {
        apply(&mut resolved, item, window);
    }

    // What a state style skips is reported when the element is built.
    for variant in &style.variants {
        apply(&mut Resolved::default(), &variant.item, window);
    }

    resolved
}

/// The interaction state of one node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The pointer is over it.
    pub hover: bool,
    /// It is being pressed.
    pub active: bool,
    /// It has focus.
    pub focus: bool,
    /// It has focus that the keyboard moved.
    pub focus_visible: bool,
    /// Its `disabled` state is true.
    pub disabled: bool,
}

/// `resolved` with the variants of `style` that apply in `state` layered over it.
pub(crate) fn in_state(
    mut resolved: Resolved,
    style: &Style,
    state: State,
    window: &Window,
) -> Resolved {
    let enabled = !state.disabled;

    for (variant, applies) in [
        (StateVariant::Hover, enabled && state.hover),
        (StateVariant::Focus, state.focus),
        (StateVariant::FocusVisible, state.focus_visible),
        (StateVariant::Active, enabled && state.active),
        (StateVariant::Disabled, state.disabled),
    ] {
        if applies {
            for item in style.variant(variant) {
                apply(&mut resolved, item, window);
            }
        }
    }

    resolved
}

fn apply(resolved: &mut Resolved, item: &StyleItem, window: &Window) {
    let layout = &mut resolved.layout;

    match &item.property {
        StyleProperty::Display(Display::Flex | Display::Block) => {
            layout.display = taffy::Display::Flex;
        }
        StyleProperty::Display(Display::None) => layout.display = taffy::Display::None,
        StyleProperty::FlexDirection(direction) => match flex_direction(*direction) {
            Some(direction) => layout.flex_direction = direction,
            None => window.skip(item),
        },
        StyleProperty::FlexWrap(wrap) => {
            layout.flex_wrap = match wrap {
                FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
                FlexWrap::Wrap => taffy::FlexWrap::Wrap,
                FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
            };
        }
        StyleProperty::FlexGrow(value) => layout.flex_grow = *value,
        StyleProperty::FlexShrink(value) => layout.flex_shrink = *value,
        StyleProperty::FlexBasis(length) => layout.flex_basis = dimension(*length),
        StyleProperty::Flex {
            grow,
            shrink,
            basis,
        } => {
            layout.flex_grow = *grow;
            layout.flex_shrink = *shrink;
            layout.flex_basis = dimension(*basis);
        }
        StyleProperty::AlignItems(value) => layout.align_items = align(*value).unwrap_or_default(),
        StyleProperty::AlignSelf(value) => layout.align_self = align(*value),
        StyleProperty::Justify(justify) => {
            layout.justify_content = match justify {
                Justify::Start => AlignContent::START,
                Justify::Center => AlignContent::CENTER,
                Justify::End => AlignContent::END,
                Justify::Between => AlignContent::SPACE_BETWEEN,
                Justify::Around => AlignContent::SPACE_AROUND,
            };
        }
        StyleProperty::Gap(length) => match definite(*length) {
            Some(gap) => {
                layout.gap = taffy::Size {
                    width: gap,
                    height: gap,
                }
            }
            None => window.skip(item),
        },
        StyleProperty::GapX(length) => match definite(*length) {
            Some(gap) => layout.gap.width = gap,
            None => window.skip(item),
        },
        StyleProperty::GapY(length) => match definite(*length) {
            Some(gap) => layout.gap.height = gap,
            None => window.skip(item),
        },
        StyleProperty::Size(length) => {
            layout.size.width = dimension(*length);
            layout.size.height = dimension(*length);
        }
        StyleProperty::Width(length) => layout.size.width = dimension(*length),
        StyleProperty::Height(length) => layout.size.height = dimension(*length),
        StyleProperty::MinWidth(length) => layout.min_size.width = limit(*length),
        StyleProperty::MaxWidth(length) => layout.max_size.width = limit(*length),
        StyleProperty::MinHeight(length) => layout.min_size.height = limit(*length),
        StyleProperty::MaxHeight(length) => layout.max_size.height = limit(*length),
        StyleProperty::Padding(edges) => padding(layout, *edges, item, window),
        StyleProperty::Margin(edges) => margin(layout, *edges),
        StyleProperty::Overflow(Overflow::Hidden) => {
            layout.overflow.x = taffy::Overflow::Hidden;
            layout.overflow.y = taffy::Overflow::Hidden;
        }
        StyleProperty::OverflowX(Overflow::Hidden) => layout.overflow.x = taffy::Overflow::Hidden,
        StyleProperty::OverflowY(Overflow::Hidden) => layout.overflow.y = taffy::Overflow::Hidden,
        StyleProperty::Overflow(Overflow::Visible)
        | StyleProperty::OverflowX(Overflow::Visible)
        | StyleProperty::OverflowY(Overflow::Visible) => {}
        StyleProperty::Visibility(visibility) => {
            resolved.invisible = *visibility == Visibility::Hidden;
        }
        StyleProperty::Background(color) => resolved.background = Some(Paint::Color(*color)),
        StyleProperty::ThemedBackground(role) => resolved.background = Some(Paint::Role(*role)),
        StyleProperty::BorderColor(color) => resolved.border_color = Some(Paint::Color(*color)),
        StyleProperty::ThemedBorderColor(role) => resolved.border_color = Some(Paint::Role(*role)),
        StyleProperty::BorderWidth(edges) => border(layout, *edges, item, window),
        StyleProperty::Radius(length) => match pixels(*length) {
            Some(value) => resolved.radius = Some(Radius::Px(value)),
            None => window.skip(item),
        },
        StyleProperty::ThemedRadius(role) => resolved.radius = Some(Radius::Role(*role)),
        StyleProperty::FocusRing => resolved.ring = true,
        // Kept on the node with the authored style; nothing is measured or
        // drawn from them.
        StyleProperty::Foreground(_)
        | StyleProperty::ThemedForeground(_)
        | StyleProperty::ThemedText(_)
        | StyleProperty::Opacity(_)
        | StyleProperty::FontFamily(_)
        | StyleProperty::FontWeight(_)
        | StyleProperty::FontSize(_)
        | StyleProperty::LineHeight(_)
        | StyleProperty::TextAlign(_)
        | StyleProperty::TextWrap(_)
        | StyleProperty::Truncate(_)
        | StyleProperty::Cursor(_)
        | StyleProperty::SelectedTextColor(_) => {}
        StyleProperty::Display(Display::Grid)
        | StyleProperty::Overflow(Overflow::Scroll)
        | StyleProperty::OverflowX(Overflow::Scroll)
        | StyleProperty::OverflowY(Overflow::Scroll)
        | StyleProperty::Shadow
        | StyleProperty::Unsupported(_) => window.skip(item),
    }
}

fn padding(layout: &mut taffy::Style, edges: Edges, item: &StyleItem, window: &Window) {
    for (edge, slot) in [
        (edges.top, &mut layout.padding.top),
        (edges.right, &mut layout.padding.right),
        (edges.bottom, &mut layout.padding.bottom),
        (edges.left, &mut layout.padding.left),
    ] {
        match edge.map(definite) {
            Some(Some(value)) => *slot = value,
            Some(None) => window.skip(item),
            None => {}
        }
    }
}

fn margin(layout: &mut taffy::Style, edges: Edges) {
    for (edge, slot) in [
        (edges.top, &mut layout.margin.top),
        (edges.right, &mut layout.margin.right),
        (edges.bottom, &mut layout.margin.bottom),
        (edges.left, &mut layout.margin.left),
    ] {
        if let Some(length) = edge {
            *slot = limit(length);
        }
    }
}

fn border(layout: &mut taffy::Style, edges: Edges, item: &StyleItem, window: &Window) {
    for (edge, slot) in [
        (edges.top, &mut layout.border.top),
        (edges.right, &mut layout.border.right),
        (edges.bottom, &mut layout.border.bottom),
        (edges.left, &mut layout.border.left),
    ] {
        match edge.map(pixels) {
            Some(Some(value)) => *slot = LengthPercentage::length(value),
            Some(None) => window.skip(item),
            None => {}
        }
    }
}
