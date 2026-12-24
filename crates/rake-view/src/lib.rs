//! Experimental backend-neutral view contracts.
//!
//! Phase 2 expands the narrow Phase 1 spike into a typed element, style, and
//! event vocabulary for the initial portable subset in
//! `docs/rfcs/renderer-agnostic-views.md`. The crate remains independent of
//! GPUI, zgx, a windowing system, and a particular executor.

/// Backend-neutral construction contracts for portable views.
pub mod portable {
    pub use rake_reactive::{
        BackendHooks, Cx, LocalBoxFuture, Memo, Owner, OwnerId, Resource, ResourceStatus, Runtime,
        Signal, TaskCancellation, WeakRuntime,
    };

    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::hash::Hash;
    use std::rc::Rc;
    use std::sync::{Mutex, OnceLock};

    use rake_view_values as values;

    /// A reactive construction context scoped to one component instance.
    ///
    /// Creating a setup begins a construction pass under its owner's reactive
    /// context; dropping it ends the pass and disposes scoped children the
    /// pass did not use. Setup values are per-pass and must not be retained
    /// across renders.
    pub struct Setup<B: Backend> {
        cx: Cx,
        ambient: B::Ambient,
        views: Vec<B::View>,
        occurrences: HashMap<SourceLocation, u32>,
        sweep: bool,
    }

    impl<B: Backend> Setup<B> {
        /// Creates a setup context from a reactive context and backend ambient.
        pub fn new(cx: Cx, ambient: B::Ambient) -> Self {
            cx.begin_pass();

            Self {
                cx,
                ambient,
                views: Vec::new(),
                occurrences: HashMap::new(),
                sweep: true,
            }
        }

        /// Creates a setup context that does not open a construction pass.
        ///
        /// [`Setup::scope_instance`] uses this for the scoped child owner: on backends
        /// whose [`Backend::root`] defers the view construction, the scoped
        /// setup only hosts `instantiate` — prop signals, memos, and instance
        /// context — and never evaluates markup, so ending a pass here would
        /// dispose scoped children the deferred markup pass has not re-seen
        /// yet. Eager backends run the markup inside [`Backend::root`] and
        /// open their own sweeping pass there.
        fn without_pass(cx: Cx, ambient: B::Ambient) -> Self {
            Self {
                cx,
                ambient,
                views: Vec::new(),
                occurrences: HashMap::new(),
                sweep: false,
            }
        }

        /// Returns the occurrence index of `location` within this pass.
        ///
        /// Lowerings that need a per-pass-stable identity for a repeated
        /// construction site (component tags) combine the returned index with
        /// the source location. Counters reset when a new [`Setup`] begins a
        /// pass for the same owner, keeping identities stable across rebuilds.
        pub fn occurrence(&mut self, location: &SourceLocation) -> u32 {
            if let Some(occurrence) = self.occurrences.get_mut(location) {
                let index = *occurrence;

                *occurrence += 1;

                return index;
            }

            self.occurrences.insert(location.clone(), 1);

            0
        }

        /// Backend services shared by every setup in this tree.
        pub fn ambient(&self) -> &B::Ambient {
            &self.ambient
        }

        /// Creates a signal owned by this setup scope.
        pub fn signal<T: 'static>(&mut self, value: T) -> Signal<T> {
            self.cx.signal(value)
        }

        /// Creates a memo owned by this setup scope.
        pub fn memo<T, F>(&mut self, compute: F) -> Memo<T>
        where
            T: PartialEq + 'static,
            F: FnMut(&mut Cx) -> T + 'static,
        {
            self.cx.memo(compute)
        }

        /// Access the underlying reactive context.
        pub fn cx(&mut self) -> &mut Cx {
            &mut self.cx
        }

        /// Runs `build` inside a setup for the scoped child owner registered
        /// under `key`.
        ///
        /// The first call creates a child owner; later calls reuse it, which
        /// keeps the scoped subtree's signals, effects, and backend node state
        /// alive across passes. When a pass never calls `scope` with a
        /// previously seen key, that scoped owner is disposed when the pass
        /// ends.
        pub fn scope<K, R>(&mut self, key: K, build: impl FnOnce(&mut Setup<B>) -> R) -> R
        where
            K: Eq + Hash + 'static,
        {
            let scoped = self.cx.scope_child(key);
            let ambient = self.ambient.clone();
            let mut setup = Self::new(scoped, ambient);

            build(&mut setup)
        }

        /// The scope `#[rake::component]` hosts `instantiate` in.
        ///
        /// Unlike [`Setup::scope`] it opens no construction pass, because the
        /// component's markup runs later, inside [`Backend::root`].
        #[doc(hidden)]
        pub fn scope_instance<K, R>(&mut self, key: K, build: impl FnOnce(&mut Setup<B>) -> R) -> R
        where
            K: Eq + Hash + 'static,
        {
            let scoped = self.cx.scope_child(key);
            let ambient = self.ambient.clone();
            let mut setup = Self::without_pass(scoped, ambient);

            build(&mut setup)
        }

        /// The context and state a backend's reactive region keeps while the
        /// markup around it is rebuilt, identified by `(owner, location,
        /// occurrence)`.
        ///
        /// Backends that construct eagerly call their constructors again when
        /// a keyed row or branch is rebuilt. Owners and caches kept here
        /// survive that; the region is disposed with a pass that skips it.
        #[doc(hidden)]
        pub fn region<T>(&mut self, location: &SourceLocation) -> (Cx, Rc<RefCell<T>>)
        where
            T: Default + 'static,
        {
            let occurrence = self.occurrence(location);

            let mut scope = self
                .cx
                .scope_child(("rake-region", location.clone(), occurrence));

            let state = scope.owner_context::<Rc<RefCell<T>>>().unwrap_or_else(|| {
                let state = Rc::<RefCell<T>>::default();

                scope.provide(Rc::clone(&state));

                state
            });

            (scope, state)
        }

        /// Creates a child setup scope whose owner is a child of this owner.
        pub fn child_setup(&mut self) -> Self {
            Self::new(self.cx.child(), self.ambient.clone())
        }

        /// Pushes a constructed child view in document order.
        pub fn push_child(&mut self, view: B::View) {
            self.views.push(view)
        }

        /// Drains the accumulated children.
        pub fn drain_children(&mut self) -> Vec<B::View> {
            std::mem::take(&mut self.views)
        }
    }

    impl<B: Backend> Drop for Setup<B> {
        fn drop(&mut self) {
            if !self.sweep {
                return;
            }

            let disposed = self.cx.end_pass();

            if !disposed.is_empty() {
                B::owners_disposed(&self.ambient, &disposed);
            }
        }
    }

    /// A source location preserved by the portable lowering.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct SourceLocation {
        /// The authored source file.
        pub file: String,
        /// One-based line.
        pub line: u32,
        /// One-based column.
        pub column: u32,
    }

    impl SourceLocation {
        /// Creates a source location.
        pub fn new(file: impl Into<String>, line: u32, column: u32) -> Self {
            Self {
                file: file.into(),
                line,
                column,
            }
        }

        /// Formats the location as `file:line:column`.
        pub fn display(&self) -> String {
            format!("{}:{}:{}", self.file, self.line, self.column)
        }
    }

    impl Default for SourceLocation {
        fn default() -> Self {
            Self::new("<unknown>", 0, 0)
        }
    }

    /// One validated utility class and the source location at which it was authored.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub struct UtilityUse {
        /// The utility without whitespace.
        pub name: String,
        /// Its authored source location.
        pub location: SourceLocation,
    }

    impl UtilityUse {
        /// Creates a utility use.
        pub fn new(name: impl Into<String>, location: SourceLocation) -> Self {
            Self {
                name: name.into(),
                location,
            }
        }
    }

    /// Layout direction for a neutral flex container.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Direction {
        /// Horizontal row layout.
        Row,
        /// Vertical column layout.
        Column,
        /// Horizontal row layout in reverse order.
        RowReverse,
        /// Vertical column layout in reverse order.
        ColumnReverse,
        /// Stacked overlay layout.
        Overlay,
    }

    /// Flex wrapping behavior.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum FlexWrap {
        /// Keep children on one line.
        NoWrap,
        /// Wrap children onto following lines.
        Wrap,
        /// Wrap children onto preceding lines.
        WrapReverse,
    }

    /// Cross-axis alignment.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Align {
        /// Automatic or parent-controlled alignment.
        Auto,
        /// Start edge.
        Start,
        /// Center.
        Center,
        /// End edge.
        End,
        /// Stretch to fill the cross axis.
        Stretch,
        /// Text baseline alignment.
        Baseline,
    }

    /// Main-axis distribution.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Justify {
        /// Pack children at the start.
        Start,
        /// Center children.
        Center,
        /// Pack children at the end.
        End,
        /// Distribute free space between children.
        Between,
        /// Distribute free space around children.
        Around,
    }

    /// A portable length.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Length {
        /// Sized by layout.
        Auto,
        /// Logical pixels.
        Px(f32),
        /// Root-relative units.
        Rem(f32),
        /// A fraction of the containing block; `1.0` is 100%.
        Fraction(f32),
    }

    impl Length {
        fn parsed(length: values::Length) -> Self {
            match length {
                values::Length::Pixels(value) => Self::Px(value),
                values::Length::Rems(value) => Self::Rem(value),
                values::Length::Relative(value) => Self::Fraction(value),
            }
        }

        /// Converts root-relative units to logical pixels using the portable 16px root.
        pub fn logical_px(self, root_font_px: f32) -> Option<f32> {
            match self {
                Self::Auto => None,
                Self::Px(value) => Some(value),
                Self::Rem(value) => Some(value * root_font_px),
                Self::Fraction(_) => None,
            }
        }
    }

    /// Sparse logical-edge lengths.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Edges {
        /// Top edge.
        pub top: Option<Length>,
        /// Right edge.
        pub right: Option<Length>,
        /// Bottom edge.
        pub bottom: Option<Length>,
        /// Left edge.
        pub left: Option<Length>,
    }

    impl Edges {
        /// Edges with every side set.
        pub fn all(value: Length) -> Self {
            Self {
                top: Some(value),
                right: Some(value),
                bottom: Some(value),
                left: Some(value),
            }
        }

        /// Edges with horizontal sides set.
        pub fn horizontal(value: Length) -> Self {
            Self {
                right: Some(value),
                left: Some(value),
                ..Default::default()
            }
        }

        /// Edges with vertical sides set.
        pub fn vertical(value: Length) -> Self {
            Self {
                top: Some(value),
                bottom: Some(value),
                ..Default::default()
            }
        }
    }

    /// Overflow behavior on one axis.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Overflow {
        /// Overflow remains visible.
        Visible,
        /// Overflow is clipped.
        Hidden,
        /// Overflow scrolls.
        Scroll,
    }

    /// Visibility behavior.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Visibility {
        /// Painted and hit-testable.
        Visible,
        /// Layout is retained while paint and hit testing are suppressed.
        Hidden,
    }

    /// Display behavior.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Display {
        /// Flex layout.
        Flex,
        /// Block-like layout where the backend has one.
        Block,
        /// Grid layout.
        Grid,
        /// Removed from layout and interaction.
        None,
    }

    /// An RGBA color with eight-bit channels.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Color {
        /// Red channel.
        pub r: u8,
        /// Green channel.
        pub g: u8,
        /// Blue channel.
        pub b: u8,
        /// Alpha channel.
        pub a: u8,
    }

    impl Color {
        /// Creates an opaque color.
        pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
            Self { r, g, b, a: 255 }
        }

        /// Creates a color with alpha.
        pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
            Self { r, g, b, a }
        }

        fn packed(value: u32, alpha: bool) -> Self {
            if alpha {
                Self::rgba(
                    ((value >> 24) & 0xff) as u8,
                    ((value >> 16) & 0xff) as u8,
                    ((value >> 8) & 0xff) as u8,
                    (value & 0xff) as u8,
                )
            } else {
                Self::rgb(
                    ((value >> 16) & 0xff) as u8,
                    ((value >> 8) & 0xff) as u8,
                    (value & 0xff) as u8,
                )
            }
        }
    }

    /// Text alignment.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum TextAlign {
        /// Start/left alignment.
        Left,
        /// Centered text.
        Center,
        /// End/right alignment.
        Right,
    }

    /// Cursor appearance.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Cursor {
        /// Platform default cursor.
        Default,
        /// Pointer/hand cursor for activation.
        Pointer,
        /// Text editing cursor.
        Text,
    }

    /// Theme color roles resolved through the installed neutral theme.
    ///
    /// Theme-token utilities such as `bg-surface` or `text-ink` produce these
    /// roles; each backend resolves them against its current theme at apply
    /// time.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ThemeColor {
        /// Page background surface.
        Surface,
        /// Raised overlay surface.
        SurfaceRaised,
        /// Primary text and icon color.
        Ink,
        /// Secondary text and icon color.
        InkMuted,
        /// Accent or brand color.
        Accent,
        /// Text and icons drawn on `Accent`.
        AccentInk,
        /// Focus ring and highlight color.
        Focus,
        /// Destructive or error color.
        Danger,
        /// Hairline border color.
        Line,
    }

    impl ThemeColor {
        /// Parses the hyphenated utility suffix (`surface-raised`, `ink-muted`).
        pub fn parse(raw: &str) -> Option<Self> {
            Some(match raw {
                "surface" => Self::Surface,
                "surface-raised" => Self::SurfaceRaised,
                "ink" => Self::Ink,
                "ink-muted" => Self::InkMuted,
                "accent" => Self::Accent,
                "accent-ink" => Self::AccentInk,
                "focus" => Self::Focus,
                "danger" => Self::Danger,
                "line" => Self::Line,
                _ => return None,
            })
        }

        /// Stable token name used in diagnostics.
        pub fn name(self) -> &'static str {
            match self {
                Self::Surface => "surface",
                Self::SurfaceRaised => "surface-raised",
                Self::Ink => "ink",
                Self::InkMuted => "ink-muted",
                Self::Accent => "accent",
                Self::AccentInk => "accent-ink",
                Self::Focus => "focus",
                Self::Danger => "danger",
                Self::Line => "line",
            }
        }
    }

    /// Theme corner-radius roles resolved through the installed neutral theme.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ThemeRadius {
        /// Interactive controls such as buttons and inputs.
        Control,
        /// Cards, panels, and other raised surfaces.
        Card,
    }

    impl ThemeRadius {
        /// Parses the utility suffix (`control`, `card`).
        pub fn parse(raw: &str) -> Option<Self> {
            Some(match raw {
                "control" => Self::Control,
                "card" => Self::Card,
                _ => return None,
            })
        }

        /// Stable token name used in diagnostics.
        pub fn name(self) -> &'static str {
            match self {
                Self::Control => "control",
                Self::Card => "card",
            }
        }
    }

    /// Theme text-style roles resolved through the installed neutral theme.
    ///
    /// A text token carries logical size, line height, and weight together;
    /// backends apply all three when the utility is used.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ThemeText {
        /// Default reading text.
        Body,
        /// Secondary or metadata text.
        Caption,
        /// Emphasized heading text.
        Heading,
    }

    impl ThemeText {
        /// Parses the utility suffix (`body`, `caption`, `heading`).
        pub fn parse(raw: &str) -> Option<Self> {
            Some(match raw {
                "body" => Self::Body,
                "caption" => Self::Caption,
                "heading" => Self::Heading,
                _ => return None,
            })
        }

        /// Stable token name used in diagnostics.
        pub fn name(self) -> &'static str {
            match self {
                Self::Body => "body",
                Self::Caption => "caption",
                Self::Heading => "heading",
            }
        }
    }

    /// A typed portable style property.
    #[derive(Clone, Debug, PartialEq)]
    pub enum StyleProperty {
        /// Display behavior.
        Display(Display),
        /// Flex direction.
        FlexDirection(Direction),
        /// Flex wrapping.
        FlexWrap(FlexWrap),
        /// Flex grow factor.
        FlexGrow(f32),
        /// Flex shrink factor.
        FlexShrink(f32),
        /// Flex basis.
        FlexBasis(Length),
        /// Compound flex grow/shrink/basis shorthand.
        Flex {
            /// Grow factor.
            grow: f32,
            /// Shrink factor.
            shrink: f32,
            /// Basis.
            basis: Length,
        },
        /// Child cross-axis alignment.
        AlignItems(Align),
        /// This child's cross-axis alignment.
        AlignSelf(Align),
        /// Main-axis distribution.
        Justify(Justify),
        /// Row and column gap.
        Gap(Length),
        /// Horizontal gap.
        GapX(Length),
        /// Vertical gap.
        GapY(Length),
        /// Width and height.
        Size(Length),
        /// Width.
        Width(Length),
        /// Height.
        Height(Length),
        /// Minimum width.
        MinWidth(Length),
        /// Maximum width.
        MaxWidth(Length),
        /// Minimum height.
        MinHeight(Length),
        /// Maximum height.
        MaxHeight(Length),
        /// Padding edges.
        Padding(Edges),
        /// Margin edges.
        Margin(Edges),
        /// Overflow on both axes.
        Overflow(Overflow),
        /// Horizontal overflow.
        OverflowX(Overflow),
        /// Vertical overflow.
        OverflowY(Overflow),
        /// Visibility independent of layout participation.
        Visibility(Visibility),
        /// Background color.
        Background(Color),
        /// Foreground/text color.
        Foreground(Color),
        /// Border color.
        BorderColor(Color),
        /// Border widths.
        BorderWidth(Edges),
        /// Corner radius.
        Radius(Length),
        /// Paint opacity.
        Opacity(f32),
        /// Font family name.
        FontFamily(String),
        /// Numeric font weight.
        FontWeight(u16),
        /// Logical font size.
        FontSize(Length),
        /// Logical line height.
        LineHeight(Length),
        /// Text alignment.
        TextAlign(TextAlign),
        /// Whether text wraps.
        TextWrap(bool),
        /// Whether overflowing text truncates with an ellipsis.
        Truncate(bool),
        /// Cursor appearance.
        Cursor(Cursor),
        /// Selected text foreground color.
        SelectedTextColor(Color),
        /// Box shadow. This is governed by [`Capability::Shadow`].
        Shadow,
        /// Theme-token background color.
        ThemedBackground(ThemeColor),
        /// Theme-token text color.
        ThemedForeground(ThemeColor),
        /// Theme-token border color.
        ThemedBorderColor(ThemeColor),
        /// Theme-token corner radius.
        ThemedRadius(ThemeRadius),
        /// Theme-token text style (size, line height, weight).
        ThemedText(ThemeText),
        /// A valid utility or portable property outside the implementing subset.
        Unsupported(String),
    }

    impl StyleProperty {
        /// Stable human-readable property name used in warnings and inspection.
        pub fn name(&self) -> String {
            match self {
                Self::Display(_) => "display".into(),
                Self::FlexDirection(_) => "flex-direction".into(),
                Self::FlexWrap(_) => "flex-wrap".into(),
                Self::FlexGrow(_) => "flex-grow".into(),
                Self::FlexShrink(_) => "flex-shrink".into(),
                Self::FlexBasis(_) => "flex-basis".into(),
                Self::Flex { .. } => "flex".into(),
                Self::AlignItems(_) => "align-items".into(),
                Self::AlignSelf(_) => "align-self".into(),
                Self::Justify(_) => "justify-content".into(),
                Self::Gap(_) => "gap".into(),
                Self::GapX(_) => "column-gap".into(),
                Self::GapY(_) => "row-gap".into(),
                Self::Size(_) => "size".into(),
                Self::Width(_) => "width".into(),
                Self::Height(_) => "height".into(),
                Self::MinWidth(_) => "min-width".into(),
                Self::MaxWidth(_) => "max-width".into(),
                Self::MinHeight(_) => "min-height".into(),
                Self::MaxHeight(_) => "max-height".into(),
                Self::Padding(_) => "padding".into(),
                Self::Margin(_) => "margin".into(),
                Self::Overflow(_) => "overflow".into(),
                Self::OverflowX(_) => "overflow-x".into(),
                Self::OverflowY(_) => "overflow-y".into(),
                Self::Visibility(_) => "visibility".into(),
                Self::Background(_) => "background-color".into(),
                Self::Foreground(_) => "color".into(),
                Self::BorderColor(_) => "border-color".into(),
                Self::BorderWidth(_) => "border-width".into(),
                Self::Radius(_) => "border-radius".into(),
                Self::Opacity(_) => "opacity".into(),
                Self::FontFamily(_) => "font-family".into(),
                Self::FontWeight(_) => "font-weight".into(),
                Self::FontSize(_) => "font-size".into(),
                Self::LineHeight(_) => "line-height".into(),
                Self::TextAlign(_) => "text-align".into(),
                Self::TextWrap(_) => "text-wrap".into(),
                Self::Truncate(_) => "text-overflow".into(),
                Self::Cursor(_) => "cursor".into(),
                Self::SelectedTextColor(_) => "selected-text-color".into(),
                Self::Shadow => "box-shadow".into(),
                Self::ThemedBackground(_) => "themed-background".into(),
                Self::ThemedForeground(_) => "themed-foreground".into(),
                Self::ThemedBorderColor(_) => "themed-border-color".into(),
                Self::ThemedRadius(_) => "themed-radius".into(),
                Self::ThemedText(_) => "themed-text".into(),
                Self::Unsupported(name) => format!("unsupported `{name}`"),
            }
        }
    }

    /// One style property and its authored location.
    #[derive(Clone, Debug, PartialEq)]
    pub struct StyleItem {
        /// The property.
        pub property: StyleProperty,
        /// The utility or explicit property's authored source location.
        pub location: SourceLocation,
        /// The utility spelling when class-authored.
        pub utility: Option<String>,
    }

    impl StyleItem {
        /// The name diagnostics and inspection report: the authored utility,
        /// or the property name for directly constructed styles.
        pub fn name(&self) -> String {
            self.utility.clone().unwrap_or_else(|| self.property.name())
        }
    }

    /// A sparse, ordered portable style.
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Style {
        /// Properties in authored order. Later properties win when backends compose them.
        pub items: Vec<StyleItem>,
    }

    impl Style {
        /// Creates a typed style from already validated utility uses.
        ///
        /// Procedural markup validates the literal with the shared utility
        /// grammar before constructing these values. Unknown strings supplied
        /// by direct construction are represented as unsupported items rather
        /// than being silently accepted.
        pub fn from_utilities(utilities: &[UtilityUse]) -> Self {
            Self {
                items: utilities
                    .iter()
                    .map(|utility| StyleItem {
                        property: utility_property(&utility.name),
                        location: utility.location.clone(),
                        utility: Some(utility.name.clone()),
                    })
                    .collect(),
            }
        }

        /// Creates a style from typed properties at one source location.
        pub fn typed(
            properties: impl IntoIterator<Item = StyleProperty>,
            location: SourceLocation,
        ) -> Self {
            Self {
                items: properties
                    .into_iter()
                    .map(|property| StyleItem {
                        property,
                        location: location.clone(),
                        utility: None,
                    })
                    .collect(),
            }
        }

        /// Whether the style has no properties.
        pub fn is_empty(&self) -> bool {
            self.items.is_empty()
        }
    }

    fn unsupported(class: &str) -> StyleProperty {
        StyleProperty::Unsupported(class.to_owned())
    }

    fn parse_color(raw: &str) -> Option<Color> {
        values::color(raw)
            .ok()
            .map(|(packed, alpha)| Color::packed(packed, alpha))
    }

    fn arbitrary(raw: &str) -> Option<&str> {
        raw.strip_prefix('[').and_then(|raw| raw.strip_suffix(']'))
    }

    fn parse_scaled(raw: &str, fraction_allowed: bool, pixels: bool) -> Option<Length> {
        let parsed = if let Some(raw) = arbitrary(raw) {
            values::length(raw).ok()
        } else if fraction_allowed && raw.contains('/') {
            values::fraction(raw).ok()
        } else if pixels {
            values::number(raw).ok().map(values::Length::Pixels)
        } else {
            values::scale(raw).ok()
        }?;

        Some(Length::parsed(parsed))
    }

    /// Returns the value of a `{prefix}-{value}` utility without allocating.
    ///
    /// Class styles are interpreted on every construction pass, so matching a
    /// prefix must not build a temporary `"{prefix}-"` string.
    fn utility_value<'a>(class: &'a str, prefix: &str) -> Option<&'a str> {
        class.strip_prefix(prefix)?.strip_prefix('-')
    }

    fn length_utility<'p>(
        class: &str,
        prefixes: &[&'p str],
        fraction_allowed: bool,
        pixels: bool,
    ) -> Option<(&'p str, Length)> {
        let negative = class.starts_with('-');
        let unsigned = class.strip_prefix('-').unwrap_or(class);

        for prefix in prefixes {
            if let Some(raw) = utility_value(unsigned, prefix) {
                let mut length = parse_scaled(raw, fraction_allowed, pixels)?;

                if negative {
                    length = match length {
                        Length::Px(value) => Length::Px(-value),
                        Length::Rem(value) => Length::Rem(-value),
                        Length::Fraction(value) => Length::Fraction(-value),
                        Length::Auto => Length::Auto,
                    };
                }

                return Some((prefix, length));
            }
        }

        None
    }

    fn spacing_edges(prefix: &str, length: Length, margin: bool) -> StyleProperty {
        let edges = match prefix {
            "p" | "m" => Edges::all(length),
            "px" | "mx" => Edges::horizontal(length),
            "py" | "my" => Edges::vertical(length),
            "pt" | "mt" => Edges {
                top: Some(length),
                ..Default::default()
            },
            "pr" | "mr" => Edges {
                right: Some(length),
                ..Default::default()
            },
            "pb" | "mb" => Edges {
                bottom: Some(length),
                ..Default::default()
            },
            "pl" | "ml" => Edges {
                left: Some(length),
                ..Default::default()
            },
            _ => Edges::all(length),
        };

        if margin {
            StyleProperty::Margin(edges)
        } else {
            StyleProperty::Padding(edges)
        }
    }

    fn border_edges(prefix: &str, length: Length) -> Edges {
        match prefix {
            "border" => Edges::all(length),
            "border-t" => Edges {
                top: Some(length),
                ..Default::default()
            },
            "border-r" => Edges {
                right: Some(length),
                ..Default::default()
            },
            "border-b" => Edges {
                bottom: Some(length),
                ..Default::default()
            },
            "border-l" => Edges {
                left: Some(length),
                ..Default::default()
            },
            _ => Edges::all(length),
        }
    }

    fn font_size(raw: &str) -> Option<Length> {
        Some(match raw {
            "xs" => Length::Rem(0.75),
            "sm" => Length::Rem(0.875),
            "base" => Length::Rem(1.0),
            "lg" => Length::Rem(1.125),
            "xl" => Length::Rem(1.25),
            "2xl" => Length::Rem(1.5),
            "3xl" => Length::Rem(1.875),
            _ => return None,
        })
    }

    fn radius(raw: &str) -> Option<Length> {
        Some(match raw {
            "none" => Length::Px(0.),
            "sm" => Length::Rem(0.125),
            "md" => Length::Rem(0.375),
            "lg" => Length::Rem(0.5),
            "xl" => Length::Rem(0.75),
            "full" => Length::Px(9999.),
            _ => return None,
        })
    }

    fn utility_property(class: &str) -> StyleProperty {
        if class.contains(':') {
            return unsupported(class);
        }

        match class {
            "flex" => return StyleProperty::Display(Display::Flex),
            "block" => return StyleProperty::Display(Display::Block),
            "grid" => return StyleProperty::Display(Display::Grid),
            "hidden" => return StyleProperty::Display(Display::None),
            "flex-row" => return StyleProperty::FlexDirection(Direction::Row),
            "flex-col" => return StyleProperty::FlexDirection(Direction::Column),
            "flex-wrap" => return StyleProperty::FlexWrap(FlexWrap::Wrap),
            "flex-nowrap" => return StyleProperty::FlexWrap(FlexWrap::NoWrap),
            "flex-wrap-reverse" => return StyleProperty::FlexWrap(FlexWrap::WrapReverse),
            "flex-1" => {
                return StyleProperty::Flex {
                    grow: 1.,
                    shrink: 1.,
                    basis: Length::Fraction(0.),
                };
            }
            "flex-none" => {
                return StyleProperty::Flex {
                    grow: 0.,
                    shrink: 0.,
                    basis: Length::Auto,
                };
            }
            "grow" => return StyleProperty::FlexGrow(1.),
            "grow-0" => return StyleProperty::FlexGrow(0.),
            "shrink-0" => return StyleProperty::FlexShrink(0.),
            "items-start" => return StyleProperty::AlignItems(Align::Start),
            "items-center" => return StyleProperty::AlignItems(Align::Center),
            "items-end" => return StyleProperty::AlignItems(Align::End),
            "items-stretch" => return StyleProperty::AlignItems(Align::Stretch),
            "self-start" => return StyleProperty::AlignSelf(Align::Start),
            "self-center" => return StyleProperty::AlignSelf(Align::Center),
            "self-end" => return StyleProperty::AlignSelf(Align::End),
            "justify-start" => return StyleProperty::Justify(Justify::Start),
            "justify-center" => return StyleProperty::Justify(Justify::Center),
            "justify-end" => return StyleProperty::Justify(Justify::End),
            "justify-between" => return StyleProperty::Justify(Justify::Between),
            "justify-around" => return StyleProperty::Justify(Justify::Around),
            "w-full" => return StyleProperty::Width(Length::Fraction(1.)),
            "h-full" => return StyleProperty::Height(Length::Fraction(1.)),
            "size-full" => return StyleProperty::Size(Length::Fraction(1.)),
            "min-w-0" => return StyleProperty::MinWidth(Length::Px(0.)),
            "min-h-0" => return StyleProperty::MinHeight(Length::Px(0.)),
            "overflow-hidden" => return StyleProperty::Overflow(Overflow::Hidden),
            "overflow-x-hidden" => return StyleProperty::OverflowX(Overflow::Hidden),
            "overflow-y-hidden" => return StyleProperty::OverflowY(Overflow::Hidden),
            "overflow-scroll" => return StyleProperty::Overflow(Overflow::Scroll),
            "overflow-x-scroll" => return StyleProperty::OverflowX(Overflow::Scroll),
            "overflow-y-scroll" => return StyleProperty::OverflowY(Overflow::Scroll),
            "truncate" => return StyleProperty::Truncate(true),
            "whitespace-nowrap" => return StyleProperty::TextWrap(false),
            "text-left" => return StyleProperty::TextAlign(TextAlign::Left),
            "text-center" => return StyleProperty::TextAlign(TextAlign::Center),
            "text-right" => return StyleProperty::TextAlign(TextAlign::Right),
            "cursor-pointer" => return StyleProperty::Cursor(Cursor::Pointer),
            "rounded" => return StyleProperty::Radius(Length::Rem(0.375)),
            "border" => return StyleProperty::BorderWidth(Edges::all(Length::Px(1.))),
            "shadow-sm" | "shadow-md" | "shadow-lg" => return StyleProperty::Shadow,
            "font-normal" => return StyleProperty::FontWeight(400),
            "font-medium" => return StyleProperty::FontWeight(500),
            "font-semibold" => return StyleProperty::FontWeight(600),
            "font-bold" => return StyleProperty::FontWeight(700),
            "leading-none" => return StyleProperty::LineHeight(Length::Fraction(1.)),
            _ => {}
        }

        if let Some(raw) = class.strip_prefix("opacity-")
            && let Some(opacity) = arbitrary(raw).map_or_else(
                || values::opacity(raw).ok(),
                |raw| values::opacity(&format!("[{raw}]")).ok(),
            )
        {
            return StyleProperty::Opacity(opacity);
        }

        for (prefix, property) in [("text", 0), ("bg", 1), ("border", 2)] {
            if let Some(raw) = utility_value(class, prefix).and_then(arbitrary)
                && raw.starts_with('#')
                && let Some(color) = parse_color(raw)
            {
                return match property {
                    0 => StyleProperty::Foreground(color),
                    1 => StyleProperty::Background(color),
                    _ => StyleProperty::BorderColor(color),
                };
            }
        }

        if let Some(font) = class
            .strip_prefix("font-[")
            .and_then(|raw| raw.strip_suffix(']'))
            && !font.is_empty()
        {
            return StyleProperty::FontFamily(font.replace('_', " "));
        }

        if let Some(raw) = class.strip_prefix("text-") {
            if let Some(size) = font_size(raw) {
                return StyleProperty::FontSize(size);
            }

            if let Some(raw) = arbitrary(raw)
                && let Ok(length) = values::length(raw)
            {
                return StyleProperty::FontSize(Length::parsed(length));
            }
        }

        if let Some(raw) = class.strip_prefix("leading-")
            && let Some(raw) = arbitrary(raw)
            && let Ok(length) = values::length(raw)
        {
            return StyleProperty::LineHeight(Length::parsed(length));
        }

        if class == "rounded" {
            return StyleProperty::Radius(Length::Rem(0.375));
        }

        if let Some(raw) = class.strip_prefix("rounded-") {
            if let Some(radius) = radius(raw) {
                return StyleProperty::Radius(radius);
            }

            if let Some(raw) = arbitrary(raw)
                && let Ok(length) = values::length(raw)
            {
                return StyleProperty::Radius(Length::parsed(length));
            }
        }

        const SPACING: &[&str] = &[
            "px", "py", "pt", "pr", "pb", "pl", "p", "mx", "my", "mt", "mr", "mb", "ml", "m",
            "gap-x", "gap-y", "gap",
        ];

        if let Some((prefix, length)) = length_utility(class, SPACING, false, false) {
            return match prefix {
                "gap" => StyleProperty::Gap(length),
                "gap-x" => StyleProperty::GapX(length),
                "gap-y" => StyleProperty::GapY(length),
                prefix if prefix.starts_with('m') => spacing_edges(prefix, length, true),
                prefix => spacing_edges(prefix, length, false),
            };
        }

        const SIZING: &[&str] = &[
            "min-w", "max-w", "min-h", "max-h", "basis", "size", "w", "h",
        ];

        if let Some((prefix, length)) = length_utility(class, SIZING, true, false) {
            return match prefix {
                "w" => StyleProperty::Width(length),
                "h" => StyleProperty::Height(length),
                "size" => StyleProperty::Size(length),
                "min-w" => StyleProperty::MinWidth(length),
                "max-w" => StyleProperty::MaxWidth(length),
                "min-h" => StyleProperty::MinHeight(length),
                "max-h" => StyleProperty::MaxHeight(length),
                "basis" => StyleProperty::FlexBasis(length),
                _ => unreachable!(),
            };
        }

        const BORDER: &[&str] = &["border-t", "border-r", "border-b", "border-l", "border"];

        if let Some((prefix, length)) = length_utility(class, BORDER, false, true) {
            return StyleProperty::BorderWidth(border_edges(prefix, length));
        }

        if let Some(raw) = class.strip_prefix("bg-")
            && let Some(color) = ThemeColor::parse(raw)
        {
            return StyleProperty::ThemedBackground(color);
        }

        if let Some(raw) = class.strip_prefix("text-") {
            if let Some(text) = ThemeText::parse(raw) {
                return StyleProperty::ThemedText(text);
            }

            if let Some(color) = ThemeColor::parse(raw) {
                return StyleProperty::ThemedForeground(color);
            }
        }

        if let Some(raw) = class.strip_prefix("border-")
            && let Some(color) = ThemeColor::parse(raw)
        {
            return StyleProperty::ThemedBorderColor(color);
        }

        if let Some(raw) = class.strip_prefix("rounded-")
            && let Some(radius) = ThemeRadius::parse(raw)
        {
            return StyleProperty::ThemedRadius(radius);
        }

        unsupported(class)
    }

    /// Portable element kinds in the initial vocabulary.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum ElementKind {
        /// Generic grouping element.
        Div,
        /// Thematic section.
        Section,
        /// Self-contained article.
        Article,
        /// Ordered or unordered list container.
        List,
        /// List item.
        ListItem,
        /// Paragraph.
        Paragraph,
        /// Heading level 1–6.
        Heading(u8),
        /// Inline run.
        Span,
        /// Strong inline emphasis.
        Strong,
        /// Inline emphasis.
        Emphasis,
        /// Line break.
        LineBreak,
        /// Activation control.
        Button,
        /// Single-line text input. Governed by [`Capability::TextInput`].
        TextInput,
        /// Multi-line text input. Governed by [`Capability::TextArea`].
        TextArea,
    }

    /// A neutral container/semantic-element description.
    #[derive(Clone, Debug, Default)]
    pub struct ContainerSpec {
        /// Element kind.
        pub kind: Option<ElementKind>,
        /// Stable identifier when the author supplied one.
        pub id: Option<String>,
        /// Class utilities authored on the element.
        pub class: Option<String>,
        /// Typed style interpreted from validated utilities or supplied directly.
        pub style: Style,
        /// Requested layout direction. Style flex-direction wins when present.
        pub direction: Option<Direction>,
        /// Accessible label.
        pub aria_label: Option<String>,
        /// Authored element location.
        pub location: SourceLocation,
    }

    impl ContainerSpec {
        /// The layout direction before style utilities apply: the requested
        /// one, else a row for paragraphs and inline kinds and a column for
        /// everything else.
        pub fn base_direction(&self) -> Direction {
            self.direction.unwrap_or(match self.kind {
                Some(
                    ElementKind::Paragraph
                    | ElementKind::Span
                    | ElementKind::Strong
                    | ElementKind::Emphasis,
                ) => Direction::Row,
                _ => Direction::Column,
            })
        }
    }

    /// A neutral button description.
    #[derive(Clone, Debug, Default)]
    pub struct ButtonSpec {
        /// Stable identifier.
        pub id: Option<String>,
        /// Accessible label.
        pub aria_label: Option<String>,
        /// Visible label when static.
        pub label: String,
        /// Class utilities authored on the button.
        pub class: Option<String>,
        /// Typed style interpreted from validated utilities or supplied directly.
        pub style: Style,
        /// Authored element location.
        pub location: SourceLocation,
    }

    /// A point in logical pixels.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Point {
        /// Horizontal coordinate.
        pub x: f32,
        /// Vertical coordinate.
        pub y: f32,
    }

    /// Keyboard or pointer modifiers.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Modifiers {
        /// Shift.
        pub shift: bool,
        /// Control.
        pub control: bool,
        /// Alt/Option.
        pub alt: bool,
        /// Command/Windows/Super.
        pub meta: bool,
    }

    /// Pointer button.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PointerButton {
        /// Primary activation button.
        Primary,
        /// Secondary/context button.
        Secondary,
        /// Middle button.
        Middle,
        /// Platform-specific numbered button.
        Other(u16),
    }

    /// Owned neutral click data.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ClickEvent {
        /// Active modifiers.
        pub modifiers: Modifiers,
        /// Activation position.
        pub position: Point,
        /// Pointer button, or primary for keyboard activation.
        pub button: PointerButton,
    }

    /// A semantic key.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Key {
        /// Tab.
        Tab,
        /// Enter/Return.
        Enter,
        /// Space.
        Space,
        /// Escape.
        Escape,
        /// Backspace.
        Backspace,
        /// Delete.
        Delete,
        /// Left arrow.
        ArrowLeft,
        /// Right arrow.
        ArrowRight,
        /// Up arrow.
        ArrowUp,
        /// Down arrow.
        ArrowDown,
        /// Home.
        Home,
        /// End.
        End,
        /// Page Up.
        PageUp,
        /// Page Down.
        PageDown,
        /// Insert.
        Insert,
        /// Function key number.
        Function(u8),
        /// A layout-produced character.
        Character(String),
        /// A backend key outside the portable baseline.
        Other(String),
    }

    /// Key event direction.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum KeyEventKind {
        /// Key down.
        Down,
        /// Key up.
        Up,
    }

    /// Owned neutral key data.
    #[derive(Clone, Debug, PartialEq)]
    pub struct KeyEvent {
        /// Down/up direction.
        pub kind: KeyEventKind,
        /// Semantic key.
        pub key: Key,
        /// Active modifiers.
        pub modifiers: Modifiers,
        /// Text produced by the key when the platform reports it.
        pub text: Option<String>,
        /// Whether this is an auto-repeated key-down.
        pub repeat: bool,
    }

    /// Owned neutral text-input data: the field's whole value.
    ///
    /// `on:input` reports it after every edit the user makes. `on:change`
    /// reports it once the edit is committed, by Enter or by the field losing
    /// focus. Writes the application makes to the bound signal report neither.
    /// Selection and composition are not part of it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct InputEvent {
        /// The field's value.
        pub text: String,
    }

    /// Owned neutral pointer data.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct PointerEvent {
        /// Active modifiers.
        pub modifiers: Modifiers,
        /// Pointer position in window coordinates.
        pub position: Point,
        /// The button pressed or released; `None` for enter and leave.
        pub button: Option<PointerButton>,
    }

    /// Owned neutral focus change data. It carries nothing yet: which of
    /// `on:focus` and `on:blur` ran says what happened.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    #[non_exhaustive]
    pub struct FocusEvent {}

    /// When a text field's `on:input` and `on:change` fire.
    ///
    /// Backends keep one per field, so the rule is written once.
    #[doc(hidden)]
    #[derive(Debug, Default)]
    pub struct TextState {
        shown: String,
        committed: String,
        edited: bool,
    }

    impl TextState {
        /// A field first showing `value`.
        pub fn new(value: impl Into<String>) -> Self {
            let value = value.into();

            Self {
                shown: value.clone(),
                committed: value,
                edited: false,
            }
        }

        /// The value the field shows.
        pub fn shown(&self) -> &str {
            &self.shown
        }

        /// The application wrote `value`. Returns whether the field must be
        /// updated to show it.
        pub fn write(&mut self, value: &str) -> bool {
            if self.shown == value {
                return false;
            }

            value.clone_into(&mut self.shown);

            // A write on top of an uncommitted edit, such as a filter applied
            // in `on:input`, leaves the edit to be committed.
            if !self.edited {
                value.clone_into(&mut self.committed);
            }

            true
        }

        /// The user changed the field to `value`. Returns the event to report,
        /// or `None` when the field already showed it.
        pub fn edit(&mut self, value: &str) -> Option<InputEvent> {
            if self.shown == value {
                return None;
            }

            value.clone_into(&mut self.shown);
            self.edited = true;

            Some(InputEvent {
                text: self.shown.clone(),
            })
        }

        /// Enter or blur. Returns the change to report, if the user's edits
        /// left a value other than the last committed one.
        pub fn commit(&mut self) -> Option<InputEvent> {
            if !std::mem::take(&mut self.edited) || self.shown == self.committed {
                return None;
            }

            self.committed.clone_from(&self.shown);

            Some(InputEvent {
                text: self.shown.clone(),
            })
        }
    }

    type ClickCallback = Box<dyn FnMut(ClickEvent, &mut Cx)>;
    type KeyCallback = Box<dyn FnMut(KeyEvent, &mut Cx)>;
    type PointerCallback = Box<dyn FnMut(PointerEvent, &mut Cx)>;
    type FocusCallback = Box<dyn FnMut(FocusEvent, &mut Cx)>;
    type InputCallback = Box<dyn FnMut(InputEvent, &mut Cx)>;

    /// Owned portable event handlers attachable to semantic elements.
    ///
    /// | Handler | Fires | Bubbles |
    /// | --- | --- | --- |
    /// | `on_click` | primary click, or Enter and Space on a focused button | yes |
    /// | `on_secondary_click` | the secondary button pressed and released on the element; never `on_click` | yes |
    /// | `on_key_down`, `on_key_up` | a key on the focused element | yes |
    /// | `on_pointer_down`, `on_pointer_up` | any button on the element | yes |
    /// | `on_pointer_enter`, `on_pointer_leave` | the pointer crosses the element's box; moving between its children reports nothing | no |
    /// | `on_focus`, `on_blur` | a button or text field takes or loses focus | no |
    /// | `on_input`, `on_change` | a text field, see [`InputEvent`] | no |
    #[derive(Default)]
    pub struct EventHandlers {
        /// Click/activation handler.
        pub on_click: Option<ClickCallback>,
        /// Secondary-button (context) click handler.
        pub on_secondary_click: Option<PointerCallback>,
        /// Key-down handler.
        pub on_key_down: Option<KeyCallback>,
        /// Key-up handler.
        pub on_key_up: Option<KeyCallback>,
        /// Pointer button press handler.
        pub on_pointer_down: Option<PointerCallback>,
        /// Pointer button release handler.
        pub on_pointer_up: Option<PointerCallback>,
        /// Pointer entering the element.
        pub on_pointer_enter: Option<PointerCallback>,
        /// Pointer leaving the element.
        pub on_pointer_leave: Option<PointerCallback>,
        /// The element took focus.
        pub on_focus: Option<FocusCallback>,
        /// The element lost focus.
        pub on_blur: Option<FocusCallback>,
        /// The user edited a text field.
        pub on_input: Option<InputCallback>,
        /// The user committed a text field's edit.
        pub on_change: Option<InputCallback>,
    }

    impl EventHandlers {
        /// Only an activation handler.
        pub fn click(on_click: impl FnMut(ClickEvent, &mut Cx) + 'static) -> Self {
            Self {
                on_click: Some(Box::new(on_click)),
                ..Self::default()
            }
        }

        /// Whether no handler is installed.
        pub fn is_empty(&self) -> bool {
            self.names().next().is_none()
        }

        /// The markup spelling of every installed handler, for a backend that
        /// has to report the ones it skips.
        pub fn names(&self) -> impl Iterator<Item = &'static str> {
            [
                (self.on_click.is_some(), "on:click"),
                (self.on_secondary_click.is_some(), "on:secondary-click"),
                (self.on_key_down.is_some(), "on:key-down"),
                (self.on_key_up.is_some(), "on:key-up"),
                (self.on_pointer_down.is_some(), "on:pointer-down"),
                (self.on_pointer_up.is_some(), "on:pointer-up"),
                (self.on_pointer_enter.is_some(), "on:pointer-enter"),
                (self.on_pointer_leave.is_some(), "on:pointer-leave"),
                (self.on_focus.is_some(), "on:focus"),
                (self.on_blur.is_some(), "on:blur"),
                (self.on_input.is_some(), "on:input"),
                (self.on_change.is_some(), "on:change"),
            ]
            .into_iter()
            .filter_map(|(installed, name)| installed.then_some(name))
        }
    }

    /// A neutral single-line text input description.
    #[derive(Clone, Debug, Default)]
    pub struct TextInputSpec {
        /// Stable identifier.
        pub id: Option<String>,
        /// Accessible name. Portable markup requires one, as the vocabulary
        /// has no label association.
        pub aria_label: Option<String>,
        /// Text shown while the value is empty. It is not part of the value.
        pub placeholder: String,
        /// Class utilities authored on the input.
        pub class: Option<String>,
        /// Typed style interpreted from validated utilities or supplied directly.
        pub style: Style,
        /// Authored element location.
        pub location: SourceLocation,
    }

    /// A named optional backend capability.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Capability {
        /// Scrolling regions.
        Scroll,
        /// Box shadows.
        Shadow,
        /// Rich multi-style text.
        RichText,
        /// Raster images.
        Image,
        /// SVG images.
        Svg,
        /// Virtualized collections.
        VirtualList,
        /// Menus.
        Menu,
        /// Tooltips.
        Tooltip,
        /// Drag and drop.
        DragDrop,
        /// Detailed accessibility metadata beyond names and roles.
        AccessibilityDetail,
        /// Backend inspection metadata.
        Inspection,
        /// Single-line text input.
        TextInput,
        /// Multi-line text input.
        TextArea,
    }

    impl Capability {
        const fn bit(self) -> u32 {
            match self {
                Self::Scroll => 1 << 0,
                Self::Shadow => 1 << 1,
                Self::RichText => 1 << 2,
                Self::Image => 1 << 3,
                Self::Svg => 1 << 4,
                Self::VirtualList => 1 << 5,
                Self::Menu => 1 << 6,
                Self::Tooltip => 1 << 7,
                Self::DragDrop => 1 << 8,
                Self::AccessibilityDetail => 1 << 9,
                Self::Inspection => 1 << 10,
                Self::TextInput => 1 << 11,
                Self::TextArea => 1 << 12,
            }
        }

        /// Stable capability name.
        pub fn name(self) -> &'static str {
            match self {
                Self::Scroll => "scroll",
                Self::Shadow => "shadow",
                Self::RichText => "rich-text",
                Self::Image => "image",
                Self::Svg => "svg",
                Self::VirtualList => "virtual-list",
                Self::Menu => "menu",
                Self::Tooltip => "tooltip",
                Self::DragDrop => "drag-drop",
                Self::AccessibilityDetail => "accessibility-detail",
                Self::Inspection => "inspection",
                Self::TextInput => "text-input",
                Self::TextArea => "textarea",
            }
        }
    }

    /// A set of optional backend capabilities.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Capabilities(u32);

    impl Capabilities {
        /// No optional capabilities.
        pub const EMPTY: Self = Self(0);

        /// Creates a set containing `capabilities`.
        pub const fn of(capabilities: &[Capability]) -> Self {
            let mut bits = 0;
            let mut index = 0;

            while index < capabilities.len() {
                bits |= capabilities[index].bit();
                index += 1;
            }

            Self(bits)
        }

        /// Whether the set contains `capability`.
        pub const fn has(self, capability: Capability) -> bool {
            self.0 & capability.bit() != 0
        }

        /// Adds `capability` to the set.
        pub const fn with(self, capability: Capability) -> Self {
            Self(self.0 | capability.bit())
        }
    }

    /// One unsupported item recorded by a backend.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct UnsupportedOperation {
        /// Backend name.
        pub backend: String,
        /// Item spelling or property name.
        pub item: String,
        /// Authored source location.
        pub location: SourceLocation,
    }

    /// Portable inspection metadata exposed by backends with an inspection path.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct InspectionMetadata {
        /// Backend name.
        pub backend: String,
        /// Advertised capabilities by stable name.
        pub capabilities: Vec<String>,
        /// Items skipped through the degradation rule.
        pub unsupported_operations: Vec<UnsupportedOperation>,
    }

    #[derive(Hash, PartialEq, Eq)]
    struct WarningKey {
        backend: String,
        item: String,
        file: String,
        line: u32,
        column: u32,
    }

    fn warning_log() -> &'static Mutex<HashSet<WarningKey>> {
        static LOG: OnceLock<Mutex<HashSet<WarningKey>>> = OnceLock::new();

        LOG.get_or_init(|| Mutex::new(HashSet::new()))
    }

    /// Emits one deduplicated skip warning for an unsupported portable item.
    ///
    /// The process-wide deduplication key is `(backend, item, file, line,
    /// column)`. Returns whether this call emitted the warning; repeat calls
    /// for the same authored location return `false`. Rendering or reconciling
    /// a skipped item repeatedly therefore cannot flood the log.
    pub fn warn_unsupported(backend: &str, item: &str, location: &SourceLocation) -> bool {
        let key = WarningKey {
            backend: backend.to_owned(),
            item: item.to_owned(),
            file: location.file.clone(),
            line: location.line,
            column: location.column,
        };

        let mut warnings = warning_log().lock().expect("portable warning log poisoned");

        if !warnings.insert(key) {
            return false;
        }

        tracing::warn!(
            backend,
            item,
            location = %location.display(),
            "portable item unsupported by backend; item skipped"
        );

        true
    }

    /// An ordered collection of constructed child views.
    ///
    /// Component tags pass children to components as this typed newtype rather
    /// than a bare `Vec<B::View>`, so backends and components share one
    /// vocabulary for nested markup.
    pub struct Children<B: Backend>(Vec<B::View>);

    impl<B: Backend> Children<B> {
        /// Creates a children collection from already-constructed views.
        pub fn new(views: Vec<B::View>) -> Self {
            Self(views)
        }

        /// Iterates over the children in document order.
        pub fn iter(&self) -> std::slice::Iter<'_, B::View> {
            self.0.iter()
        }

        /// Consumes the collection into its views.
        pub fn into_vec(self) -> Vec<B::View> {
            self.0
        }

        /// Whether the collection contains no children.
        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }

        /// The number of children.
        pub fn len(&self) -> usize {
            self.0.len()
        }
    }

    impl<B: Backend> Default for Children<B> {
        fn default() -> Self {
            Self(Vec::new())
        }
    }

    impl<B: Backend> From<Vec<B::View>> for Children<B> {
        fn from(views: Vec<B::View>) -> Self {
            Self(views)
        }
    }

    impl<B: Backend> IntoIterator for Children<B> {
        type Item = B::View;
        type IntoIter = std::vec::IntoIter<B::View>;

        fn into_iter(self) -> Self::IntoIter {
            self.0.into_iter()
        }
    }

    /// What [`Backend::keyed`] needs from an item: `Clone + PartialEq + 'static`.
    ///
    /// Every such type implements it. A backend compares items to tell whether
    /// a retained key's row is out of date.
    #[diagnostic::on_unimplemented(
        message = "keyed list items must implement `Clone` and `PartialEq`, but `{Self}` does not",
        label = "not a keyed list item",
        note = "a row with an unchanged key and an equal item is retained untouched; add `#[derive(Clone, PartialEq)]` to the item type"
    )]
    pub trait KeyedItem: Clone + PartialEq + 'static {}

    #[diagnostic::do_not_recommend]
    impl<T: Clone + PartialEq + 'static> KeyedItem for T {}

    /// Returns `items`. `view!` passes each keyed loop's iterator through it
    /// so the [`KeyedItem`] bound is checked where the loop was written.
    #[doc(hidden)]
    pub fn keyed_items<T: KeyedItem>(items: Vec<T>) -> Vec<T> {
        items
    }

    /// A renderer backend for the portable vocabulary.
    ///
    /// Backend dispatch is deliberately static: portable components instantiate
    /// these methods through a concrete type parameter and no retained shadow
    /// tree or object dispatch is required by the contract.
    ///
    /// A backend that builds `keyed` rows or `conditional` branches inside a
    /// reactive effect must do it under a child owner and inside
    /// [`Cx::untracked`]. `rake-view-conformance` checks the behaviour these
    /// signatures cannot express.
    pub trait Backend: Sized + 'static {
        /// The backend's portable view handle.
        type View: 'static;

        /// The backend-native view type accepted by the explicit native escape hatch.
        type NativeView: 'static;

        /// Backend services reachable during construction: app/executor
        /// handles, the per-tree node registry, and the dirty-notification
        /// sink. `Clone` shares the registry; `()` for backends that need
        /// nothing.
        type Ambient: Clone + 'static;

        /// Per-node extension payload built from backend-namespaced attributes.
        /// `()` for backends without hooks. Always `Default`.
        type Ext: Default + 'static;

        /// Stable backend name for skip-and-warn diagnostics.
        const NAME: &'static str;

        /// Embeds one explicitly backend-native view as a leaf in the portable tree.
        ///
        /// Identity, focus, cleanup, and accessibility ownership transfer to the
        /// backend-native value. Portable inspection and reconciliation do not
        /// inspect below this boundary.
        fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View;

        /// Advertised optional capabilities.
        fn capabilities() -> Capabilities {
            Capabilities::EMPTY
        }

        /// Whether this backend supports `capability`.
        fn supports(capability: Capability) -> bool {
            Self::capabilities().has(capability)
        }

        /// Wraps a complete mountable construction into the backend's root view.
        ///
        /// Backends that render incrementally defer `build` into a retained
        /// root that re-invokes it per draw with idempotent constructors;
        /// backends that construct eagerly run it once and return the result.
        fn root(
            cx: &mut Setup<Self>,
            build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
        ) -> Self::View;

        /// Called when a construction pass disposes owners — scoped children a
        /// pass skipped via [`Setup::scope`], or subtree owners the backend
        /// itself disposed while evaluating keyed/conditional nodes.
        ///
        /// Backends that retain per-owner state (node registries, retained
        /// entities) purge entries for these owners here. The default retains
        /// nothing and does nothing.
        fn owners_disposed(_ambient: &Self::Ambient, _owners: &[Owner]) {}

        /// Builds a semantic container or inline element from already-constructed children.
        fn container(
            cx: &mut Setup<Self>,
            spec: ContainerSpec,
            children: Vec<Self::View>,
            events: EventHandlers,
            ext: Self::Ext,
        ) -> Self::View;

        /// Builds static text.
        fn text(cx: &mut Setup<Self>, text: &str) -> Self::View;

        /// Builds text recomputed from reactive dependencies.
        ///
        /// `location` identifies the markup node; backends that retain reactive
        /// nodes key their state by `(owner, location, occurrence)`.
        fn bound_text(
            cx: &mut Setup<Self>,
            location: SourceLocation,
            compute: impl FnMut(&mut Cx) -> String + 'static,
        ) -> Self::View;

        /// Builds a button; handlers receive normalized data and the reactive context.
        ///
        /// A button takes focus when activated by pointer, and Enter or Space
        /// on a focused button activate it through `events.on_click`. Key
        /// events bubble from it through the enclosing containers' handlers.
        ///
        /// A backend that cannot deliver one of the other handlers skips it
        /// with [`warn_unsupported`], naming it as [`EventHandlers::names`]
        /// does.
        fn button(
            cx: &mut Setup<Self>,
            spec: ButtonSpec,
            events: EventHandlers,
            ext: Self::Ext,
        ) -> Self::View;

        /// Builds a single-line text field bound both ways to `value`.
        ///
        /// The field shows `value`, follows the application's writes to it,
        /// and writes the user's edits back before `events.on_input` runs.
        /// While `disabled` returns `true` it takes no input.
        ///
        /// Backends that have a text field advertise
        /// [`Capability::TextInput`]. The default skips the element with one
        /// warning per source site.
        fn text_input(
            cx: &mut Setup<Self>,
            spec: TextInputSpec,
            value: Signal<String>,
            disabled: impl FnMut(&mut Cx) -> bool + 'static,
            events: EventHandlers,
            ext: Self::Ext,
        ) -> Self::View {
            let _ = (value, disabled, events, ext);

            warn_unsupported(Self::NAME, "input", &spec.location);

            Self::text(cx, "")
        }

        /// Builds a keyed list whose membership recomputes reactively.
        ///
        /// Identity is `(parent path, key, row component type)`, never loop
        /// position. A retained key keeps its row owner, cleanups, tasks, and
        /// local subscriptions.
        ///
        /// A retained key whose item compares equal to the one it was built
        /// from is left untouched. A retained key with a different item is
        /// rebuilt or updated under the same row owner, so no row shows stale
        /// item data and state held by the row's components survives.
        ///
        /// Removing a key disposes that owner exactly once;
        /// reinserting the key constructs a fresh owner. Duplicate keys are
        /// authoring errors and may be diagnosed by either the lowering or backend.
        ///
        /// `location` identifies the loop site for backends that retain
        /// per-node state across passes.
        fn keyed<T, K>(
            cx: &mut Setup<Self>,
            location: SourceLocation,
            items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
            key: impl Fn(&T) -> K + 'static,
            row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
        ) -> Self::View
        where
            T: KeyedItem,
            K: Eq + Hash + Clone + 'static;

        /// Builds a conditional or match region selected by a reactive key.
        ///
        /// Equal selector values retain their branch owner and local state. A
        /// changed selector disposes the old branch owner before constructing
        /// the replacement. Reinserting a previously removed selector constructs
        /// a fresh owner. Branch identity is `(parent path, selector, branch
        /// component type)`; textual position never participates in identity.
        ///
        /// `location` identifies the branch site for backends that retain
        /// per-node state across passes.
        fn conditional<K>(
            cx: &mut Setup<Self>,
            location: SourceLocation,
            select: impl FnMut(&mut Cx) -> K + 'static,
            branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
        ) -> Self::View
        where
            K: PartialEq + Clone + 'static;
    }

    /// Runs a portable component root inside a fresh reactive runtime,
    /// calling `flush` after construction and returning the root view.
    ///
    /// Construction routes through [`Backend::root`], so backends that retain
    /// reactive nodes receive a root view that re-runs `build` per draw.
    ///
    /// A runtime's hooks do not keep it alive; see the backend for what does.
    /// The zgx view holds its runtime until its root node is removed. A GPUI
    /// caller must keep `ambient` for as long as the view is drawn.
    pub fn mount<B: Backend>(
        runtime: &Runtime,
        ambient: B::Ambient,
        build: impl FnMut(&mut Setup<B>) -> B::View + 'static,
    ) -> B::View {
        let cx = runtime.root_cx();
        let mut setup = Setup::<B>::new(cx, ambient);
        let view = B::root(&mut setup, build);

        runtime.flush();

        view
    }

    /// Like [`mount`], under a child owner of the runtime root.
    ///
    /// Dispose the returned owner to unmount: its effects, tasks, scoped
    /// component instances and cleanups go with it, and the runtime stays
    /// usable. After [`mount`], only dropping the runtime releases them.
    pub fn mount_owned<B: Backend>(
        runtime: &Runtime,
        ambient: B::Ambient,
        build: impl FnMut(&mut Setup<B>) -> B::View + 'static,
    ) -> (B::View, Owner) {
        let cx = runtime.root_cx().child();
        let owner = cx.owner();
        let mut setup = Setup::<B>::new(cx, ambient);
        let view = B::root(&mut setup, build);

        runtime.flush();

        (view, owner)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn location(line: u32) -> SourceLocation {
            SourceLocation::new("test.rs", line, 3)
        }

        #[test]
        fn warning_deduplicates_backend_item_and_source_location() {
            let item = format!("dedup-test-{}", line!());

            assert!(warn_unsupported("test-backend", &item, &location(10)));
            assert!(!warn_unsupported("test-backend", &item, &location(10)));
            assert!(!warn_unsupported("test-backend", &item, &location(10)));
            assert!(warn_unsupported("other-backend", &item, &location(10)));
            assert!(warn_unsupported("test-backend", &item, &location(11)));
        }

        #[test]
        fn utility_interpretation_covers_portable_style_subset() {
            let uses = |classes: &str| {
                classes
                    .split_whitespace()
                    .map(|class| UtilityUse::new(class, location(1)))
                    .collect::<Vec<_>>()
            };

            let style = Style::from_utilities(&uses(
                "flex-row flex-wrap grow shrink-0 basis-1/2 items-center self-end justify-between \
                 gap-x-2 gap-y-4 w-1/2 h-[20px] min-w-0 max-w-[40rem] p-2 mx-1 overflow-x-hidden \
                 bg-[#112233] text-[#ffffff] border-[#000000] border-2 rounded-md opacity-50 \
                 font-[Fira_Sans] font-semibold text-lg leading-[1.25rem] text-center \
                 whitespace-nowrap truncate cursor-pointer",
            ));

            let names = style
                .items
                .iter()
                .map(|item| item.property.name())
                .collect::<Vec<_>>();

            for expected in [
                "flex-direction",
                "flex-wrap",
                "flex-grow",
                "flex-shrink",
                "flex-basis",
                "align-items",
                "align-self",
                "justify-content",
                "column-gap",
                "row-gap",
                "width",
                "height",
                "min-width",
                "max-width",
                "padding",
                "margin",
                "overflow-x",
                "background-color",
                "color",
                "border-color",
                "border-width",
                "border-radius",
                "opacity",
                "font-family",
                "font-weight",
                "font-size",
                "line-height",
                "text-align",
                "text-wrap",
                "text-overflow",
                "cursor",
            ] {
                assert!(
                    names.iter().any(|name| name == expected),
                    "{expected}: {names:?}"
                );
            }
        }

        #[test]
        fn theme_token_utilities_resolve_to_token_roles() {
            let uses = |classes: &str| {
                classes
                    .split_whitespace()
                    .map(|class| UtilityUse::new(class, location(1)))
                    .collect::<Vec<_>>()
            };

            let style = Style::from_utilities(&uses(
                "bg-surface bg-surface-raised text-ink text-ink-muted text-body text-caption \
                 text-heading text-accent border-line border-accent-ink rounded-control \
                 rounded-card",
            ));

            let themed = style
                .items
                .iter()
                .map(|item| &item.property)
                .collect::<Vec<_>>();

            for expected in [
                StyleProperty::ThemedBackground(ThemeColor::Surface),
                StyleProperty::ThemedBackground(ThemeColor::SurfaceRaised),
                StyleProperty::ThemedForeground(ThemeColor::Ink),
                StyleProperty::ThemedForeground(ThemeColor::InkMuted),
                StyleProperty::ThemedForeground(ThemeColor::Accent),
                StyleProperty::ThemedText(ThemeText::Body),
                StyleProperty::ThemedText(ThemeText::Caption),
                StyleProperty::ThemedText(ThemeText::Heading),
                StyleProperty::ThemedBorderColor(ThemeColor::Line),
                StyleProperty::ThemedBorderColor(ThemeColor::AccentInk),
                StyleProperty::ThemedRadius(ThemeRadius::Control),
                StyleProperty::ThemedRadius(ThemeRadius::Card),
            ] {
                assert!(themed.contains(&&expected), "{expected:?}: {themed:?}");
            }

            let style = Style::from_utilities(&uses("bg-not-a-token text-2xl rounded-md"));

            assert!(matches!(
                style.items[0].property,
                StyleProperty::Unsupported(_)
            ));
            assert!(matches!(
                style.items[1].property,
                StyleProperty::FontSize(_)
            ));
            assert!(matches!(style.items[2].property, StyleProperty::Radius(_)));
        }

        #[test]
        fn text_state_reports_edits_and_commits_once() {
            let mut state = TextState::new("a");

            assert!(state.commit().is_none(), "nothing was edited");
            assert_eq!(state.edit("ab").expect("an edit").text, "ab");
            assert!(state.edit("ab").is_none(), "the same value is not an edit");
            assert_eq!(state.commit().expect("a change").text, "ab");
            assert!(state.commit().is_none(), "committed already");

            state.edit("abc");
            state.edit("ab");
            assert!(state.commit().is_none(), "the edit was undone");
        }

        #[test]
        fn text_state_follows_application_writes() {
            let mut state = TextState::new("");

            assert!(state.write("set"));
            assert!(!state.write("set"));
            assert!(state.commit().is_none(), "a write is not a user change");

            state.edit("seta");
            assert!(state.write("SETA"), "a filtered edit");
            assert_eq!(
                state.commit().expect("still the user's change").text,
                "SETA"
            );
        }

        #[test]
        fn capabilities_are_named_and_queryable() {
            let capabilities = Capabilities::of(&[Capability::Shadow, Capability::Inspection])
                .with(Capability::VirtualList);

            assert!(capabilities.has(Capability::Shadow));
            assert!(capabilities.has(Capability::Inspection));
            assert!(capabilities.has(Capability::VirtualList));
            assert!(!capabilities.has(Capability::DragDrop));
            assert_eq!(Capability::TextInput.name(), "text-input");
        }
    }
}

#[cfg(feature = "portable-macros")]
pub use rake_macros::{component, view};

pub use portable::{
    Align, Backend, ButtonSpec, Capabilities, Capability, Children, ClickEvent, Color,
    ContainerSpec, Cursor, Direction, Display, Edges, ElementKind, EventHandlers, FlexWrap,
    FocusEvent, InputEvent, InspectionMetadata, Justify, Key, KeyEvent, KeyEventKind, KeyedItem,
    Length, Modifiers, Overflow, Point, PointerButton, PointerEvent, Setup, Signal, SourceLocation,
    Style, StyleItem, StyleProperty, TextAlign, TextInputSpec, ThemeColor, ThemeRadius, ThemeText,
    UnsupportedOperation, UtilityUse, Visibility, warn_unsupported,
};
