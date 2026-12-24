//! GPUI services for the portable backend.
//!
//! [`GpuiDirectBackend`](crate::portable_direct::GpuiDirectBackend) builds the
//! views. This module holds what surrounds it: [`GpuiHooks`], which schedules
//! the neutral runtime on GPUI's foreground executor, the mapping from neutral
//! styles and events to GPUI, the [`theme`] adapter and the [`gpui`] host for
//! `view!(gpui …)`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use ::gpui::{
    App, BoxShadow, Div, Global, InteractiveElement, Stateful, StatefulInteractiveElement, Styled,
    Subscription, Window, WindowId, accesskit, point, px,
};

use rake_reactive::WeakRuntime;

pub use rake_view_core::portable::{
    Align, Backend, BackendHooks, Bound, ButtonSpec, Capabilities, Capability, Children,
    ClickEvent, Color, ContainerSpec, Cursor, Cx, Direction, Display, Edges, ElementKind,
    EventHandlers, FlexWrap, FocusEvent, InputEvent, InspectionMetadata, Justify, Key, KeyEvent,
    KeyEventKind, KeyedItem, Length, ListLayout, LocalBoxFuture, Memo, Modifiers, Overflow, Owner,
    OwnerId, Point, PointerButton, PointerEvent, Resource, ResourceStatus, Role, Runtime,
    SemanticValues, Semantics, Setup, Signal, SourceLocation, StateVariant, Style, StyleItem,
    StyleProperty, TaskCancellation, TextAlign, TextInputSpec, ThemeColor, UnsupportedOperation,
    UtilityUse, VariantStyle, Visibility, keyed_items, text_value, warn_unsupported,
};

pub mod gpui;

pub use rake_view_core::portable;
pub use rake_view_core::portable::{Backend as PortableBackend, Setup as PortableSetup};

/// A deferred GPUI notification pushed by direct-backend reactive effects.
///
/// Effects cannot call `AsyncApp::update` while a flush runs inside an event
/// handler that already holds `&mut App`, so they push thunks instead; the
/// flush driver drains them once it has `&mut App` again.
pub(crate) type DirtyThunk = Rc<dyn Fn(&mut App)>;

/// A weak handle to one direct tree's dirty sink, registered with `GpuiHooks`.
pub(crate) type DirtySink = Weak<RefCell<Vec<DirtyThunk>>>;

/// GPUI foreground scheduling for the neutral runtime.
pub struct GpuiHooks {
    executor: ::gpui::ForegroundExecutor,
    app: ::gpui::AsyncApp,
    /// Weak, because the runtime owns these hooks.
    runtime: Rc<OnceCell<WeakRuntime>>,
    scheduled: Rc<Cell<bool>>,
    dirty_sinks: Rc<RefCell<Vec<DirtySink>>>,
}

impl GpuiHooks {
    /// Creates hooks bound to the app foreground executor.
    pub fn new(cx: &App) -> Self {
        Self {
            executor: cx.foreground_executor().clone(),
            app: cx.to_async(),
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            dirty_sinks: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// Creates the ambient services for
    /// [`crate::portable_direct::GpuiDirectBackend`].
    ///
    /// The returned ambient registers its dirty sink so
    /// [`BackendHooks::schedule_flush`] drains pending notifications after
    /// each scheduled runtime flush.
    pub fn ambient(&self) -> crate::portable_direct::GpuiAmbient {
        crate::portable_direct::GpuiAmbient::with_sink(self.app.clone(), &self.dirty_sinks)
    }

    /// Creates the neutral runtime driven by these hooks.
    ///
    /// The hooks do not keep it alive: hold the handle, or give it or a context
    /// made from it to a
    /// [`DirectRoot`](crate::portable_direct::DirectRoot), for as long as the
    /// view is shown.
    pub fn runtime(self) -> Runtime {
        let slot = self.runtime.clone();
        let runtime = Runtime::with_hooks(self);
        let _ = slot.set(runtime.downgrade());

        runtime
    }
}

#[expect(
    dead_code,
    reason = "the token is held purely for cancel-on-drop semantics"
)]
struct TaskToken(::gpui::Task<()>);

impl TaskCancellation for TaskToken {}

impl BackendHooks for GpuiHooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = self.runtime.clone();
        let scheduled = self.scheduled.clone();
        let dirty_sinks = self.dirty_sinks.clone();
        let app = self.app.clone();

        self.executor
            .spawn(async move {
                scheduled.set(false);

                // Every root holds its runtime, so without one nothing is left
                // to update.
                let Some(runtime) = runtime.get().and_then(WeakRuntime::upgrade) else {
                    return;
                };

                runtime.flush();

                app.update(|app| {
                    for sink in dirty_sinks.borrow().iter().filter_map(Weak::upgrade) {
                        for thunk in std::mem::take(&mut *sink.borrow_mut()) {
                            thunk(app);
                        }
                    }
                });
                dirty_sinks
                    .borrow_mut()
                    .retain(|sink| sink.strong_count() > 0);
            })
            .detach();
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(TaskToken(self.executor.spawn(future)))
    }
}

fn gpui_definite(length: Length) -> ::gpui::DefiniteLength {
    match length {
        Length::Auto => ::gpui::px(0.0).into(),
        Length::Px(value) => ::gpui::px(value).into(),
        Length::Rem(value) => ::gpui::rems(value).into(),
        Length::Fraction(value) => ::gpui::DefiniteLength::Fraction(value),
    }
}

fn gpui_length(length: Length) -> ::gpui::Length {
    match length {
        Length::Auto => ::gpui::Length::Auto,
        Length::Px(value) => ::gpui::px(value).into(),
        Length::Rem(value) => ::gpui::rems(value).into(),
        Length::Fraction(value) => ::gpui::relative(value).into(),
    }
}

pub(crate) fn color(color: rake_view_core::portable::Color) -> ::gpui::Hsla {
    ::gpui::rgba(
        (u32::from(color.r) << 24)
            | (u32::from(color.g) << 16)
            | (u32::from(color.b) << 8)
            | u32::from(color.a),
    )
    .into()
}

fn unsupported(item: &rake_view_core::portable::StyleItem) {
    warn_unsupported("gpui", &item.name(), &item.location);
}

fn apply_edges<E: Styled>(
    mut element: E,
    edges: rake_view_core::portable::Edges,
    margin: bool,
) -> E {
    fn apply<E: Styled>(
        element: E,
        margin: bool,
        length: Length,
        [top, right, bottom, left]: [bool; 4],
    ) -> E {
        let length = gpui_definite(length);

        match (margin, top, right, bottom, left) {
            (false, true, false, false, false) => element.pt(length),
            (false, false, true, false, false) => element.pr(length),
            (false, false, false, true, false) => element.pb(length),
            (false, false, false, false, true) => element.pl(length),
            (true, true, false, false, false) => element.mt(length),
            (true, false, true, false, false) => element.mr(length),
            (true, false, false, true, false) => element.mb(length),
            (true, false, false, false, true) => element.ml(length),
            _ => element,
        }
    }

    if let Some(length) = edges.top {
        element = apply(element, margin, length, [true, false, false, false]);
    }

    if let Some(length) = edges.right {
        element = apply(element, margin, length, [false, true, false, false]);
    }

    if let Some(length) = edges.bottom {
        element = apply(element, margin, length, [false, false, true, false]);
    }

    if let Some(length) = edges.left {
        element = apply(element, margin, length, [false, false, false, true]);
    }

    element
}

fn apply_border<E: Styled>(mut element: E, edges: rake_view_core::portable::Edges) -> E {
    if let Some(length) = edges.top
        && let Some(value) = length.logical_px(16.)
    {
        element = element.border_t(::gpui::px(value));
    }

    if let Some(length) = edges.right
        && let Some(value) = length.logical_px(16.)
    {
        element = element.border_r(::gpui::px(value));
    }

    if let Some(length) = edges.bottom
        && let Some(value) = length.logical_px(16.)
    {
        element = element.border_b(::gpui::px(value));
    }

    if let Some(length) = edges.left
        && let Some(value) = length.logical_px(16.)
    {
        element = element.border_l(::gpui::px(value));
    }

    element
}

pub(crate) fn apply_style<E: Styled>(element: E, style: &Style, theme: &rake_theme::Theme) -> E {
    apply_items(element, &style.items, theme)
}

/// Applies the focus styles of `style`, for a text field whose focus is on the
/// editor inside the styled element. Like a browser's, a field shows where
/// typing goes however it was focused.
pub(crate) fn apply_focused<E: Styled>(
    mut element: E,
    style: &Style,
    theme: &rake_theme::Theme,
) -> E {
    for variant in [StateVariant::Focus, StateVariant::FocusVisible] {
        element = apply_items(element, style.variant(variant), theme);
    }

    element
}

/// Layers the state variants of `style` over `element`.
pub(crate) fn apply_variants(
    mut element: Stateful<Div>,
    style: &Style,
    theme: &rake_theme::Theme,
    disabled: bool,
) -> Stateful<Div> {
    if style.variants.is_empty() {
        return element;
    }

    // GPUI takes each state once per element.
    if !disabled && style.has_variant(StateVariant::Hover) {
        element =
            element.hover(|hover| apply_items(hover, style.variant(StateVariant::Hover), theme));
    }

    if !disabled && style.has_variant(StateVariant::Active) {
        element = element
            .active(|active| apply_items(active, style.variant(StateVariant::Active), theme));
    }

    if style.has_variant(StateVariant::Focus) {
        element =
            element.focus(|focus| apply_items(focus, style.variant(StateVariant::Focus), theme));
    }

    if style.has_variant(StateVariant::FocusVisible) {
        element = element.focus_visible(|focus| {
            apply_items(focus, style.variant(StateVariant::FocusVisible), theme)
        });
    }

    if disabled {
        element = apply_items(element, style.variant(StateVariant::Disabled), theme);
    }

    element
}

fn apply_items<'a, E: Styled>(
    mut element: E,
    items: impl IntoIterator<Item = &'a StyleItem>,
    theme: &rake_theme::Theme,
) -> E {
    for item in items {
        element = match &item.property {
            StyleProperty::Display(Display::Flex) => element.flex(),
            StyleProperty::Display(Display::Block) => element.block(),
            StyleProperty::Display(Display::Grid) => element.grid(),
            StyleProperty::Display(Display::None) => element.hidden(),
            StyleProperty::FlexDirection(Direction::Row) => element.flex_row(),
            StyleProperty::FlexDirection(Direction::Column) => element.flex_col(),
            StyleProperty::FlexDirection(Direction::RowReverse) => element.flex_row_reverse(),
            StyleProperty::FlexDirection(Direction::ColumnReverse) => element.flex_col_reverse(),
            StyleProperty::FlexDirection(Direction::Overlay) => element,
            StyleProperty::FlexWrap(FlexWrap::Wrap) => element.flex_wrap(),
            StyleProperty::FlexWrap(FlexWrap::WrapReverse) => element.flex_wrap_reverse(),
            StyleProperty::FlexWrap(FlexWrap::NoWrap) => element.flex_nowrap(),
            StyleProperty::FlexGrow(value) => element.flex_grow(*value),
            StyleProperty::FlexShrink(value) => element.flex_shrink(*value),
            StyleProperty::FlexBasis(length) => element.flex_basis(gpui_length(*length)),
            StyleProperty::Flex {
                grow,
                shrink,
                basis,
            } => element
                .flex_grow(*grow)
                .flex_shrink(*shrink)
                .flex_basis(gpui_length(*basis)),
            StyleProperty::AlignItems(Align::Start) => element.items_start(),
            StyleProperty::AlignItems(Align::Center) => element.items_center(),
            StyleProperty::AlignItems(Align::End) => element.items_end(),
            StyleProperty::AlignItems(Align::Stretch) => element.items_stretch(),
            StyleProperty::AlignItems(Align::Baseline) => element.items_baseline(),
            StyleProperty::AlignItems(Align::Auto) => element,
            StyleProperty::AlignSelf(Align::Start) => element.self_start(),
            StyleProperty::AlignSelf(Align::Center) => element.self_center(),
            StyleProperty::AlignSelf(Align::End) => element.self_end(),
            StyleProperty::AlignSelf(_) => element,
            StyleProperty::Justify(Justify::Start) => element.justify_start(),
            StyleProperty::Justify(Justify::Center) => element.justify_center(),
            StyleProperty::Justify(Justify::End) => element.justify_end(),
            StyleProperty::Justify(Justify::Between) => element.justify_between(),
            StyleProperty::Justify(Justify::Around) => element.justify_around(),
            StyleProperty::Gap(length) => {
                let length = gpui_definite(*length);

                element.gap_x(length).gap_y(length)
            }
            StyleProperty::GapX(length) => element.gap_x(gpui_definite(*length)),
            StyleProperty::GapY(length) => element.gap_y(gpui_definite(*length)),
            StyleProperty::Size(length) => {
                let length = gpui_length(*length);

                element.w(length).h(length)
            }
            StyleProperty::Width(length) => element.w(gpui_length(*length)),
            StyleProperty::Height(length) => element.h(gpui_length(*length)),
            StyleProperty::MinWidth(length) => element.min_w(gpui_length(*length)),
            StyleProperty::MaxWidth(length) => element.max_w(gpui_length(*length)),
            StyleProperty::MinHeight(length) => element.min_h(gpui_length(*length)),
            StyleProperty::MaxHeight(length) => element.max_h(gpui_length(*length)),
            StyleProperty::Padding(edges) => apply_edges(element, *edges, false),
            StyleProperty::Margin(edges) => apply_edges(element, *edges, true),
            StyleProperty::Overflow(Overflow::Hidden) => element.overflow_hidden(),
            StyleProperty::OverflowX(Overflow::Hidden) => element.overflow_x_hidden(),
            StyleProperty::OverflowY(Overflow::Hidden) => element.overflow_y_hidden(),
            StyleProperty::Overflow(Overflow::Scroll) => {
                element.style().overflow.x = Some(::gpui::Overflow::Scroll);
                element.style().overflow.y = Some(::gpui::Overflow::Scroll);

                element
            }
            StyleProperty::OverflowX(Overflow::Scroll) => {
                element.style().overflow.x = Some(::gpui::Overflow::Scroll);

                element
            }
            StyleProperty::OverflowY(Overflow::Scroll) => {
                element.style().overflow.y = Some(::gpui::Overflow::Scroll);

                element
            }
            StyleProperty::Overflow(_)
            | StyleProperty::OverflowX(_)
            | StyleProperty::OverflowY(_) => element,
            StyleProperty::Visibility(Visibility::Hidden) => element.invisible(),
            StyleProperty::Visibility(Visibility::Visible) => element.visible(),
            StyleProperty::Background(value) => element.bg(color(*value)),
            StyleProperty::Foreground(value) => element.text_color(color(*value)),
            StyleProperty::BorderColor(value) => element.border_color(color(*value)),
            StyleProperty::BorderWidth(edges) => apply_border(element, *edges),
            StyleProperty::Radius(length) => match length.logical_px(16.) {
                Some(value) => element.rounded(::gpui::px(value)),
                None => {
                    unsupported(item);

                    element
                }
            },
            StyleProperty::Opacity(value) => element.opacity(*value),
            StyleProperty::FontFamily(family) => element.font_family(family.clone()),
            StyleProperty::FontWeight(weight) => {
                element.font_weight(::gpui::FontWeight(f32::from(*weight)))
            }
            StyleProperty::FontSize(length) => match length {
                Length::Px(value) => element.text_size(::gpui::px(*value)),
                Length::Rem(value) => element.text_size(::gpui::rems(*value)),
                _ => {
                    unsupported(item);

                    element
                }
            },
            StyleProperty::LineHeight(length) => element.line_height(gpui_definite(*length)),
            StyleProperty::TextAlign(TextAlign::Left) => element.text_left(),
            StyleProperty::TextAlign(TextAlign::Center) => element.text_center(),
            StyleProperty::TextAlign(TextAlign::Right) => element.text_right(),
            StyleProperty::TextWrap(false) => element.whitespace_nowrap(),
            StyleProperty::TextWrap(true) => element.whitespace_normal(),
            StyleProperty::Truncate(true) => element.truncate(),
            StyleProperty::Truncate(false) => element,
            StyleProperty::Cursor(Cursor::Pointer) => element.cursor_pointer(),
            StyleProperty::Cursor(Cursor::Text) => element.cursor_text(),
            StyleProperty::Cursor(Cursor::Default) => element.cursor_default(),
            StyleProperty::ThemedBackground(role) => element.bg(color(theme.color(*role))),
            StyleProperty::ThemedForeground(role) => element.text_color(color(theme.color(*role))),
            StyleProperty::ThemedBorderColor(role) => {
                element.border_color(color(theme.color(*role)))
            }
            StyleProperty::ThemedRadius(role) => element.rounded(::gpui::px(theme.radius(*role))),
            StyleProperty::ThemedText(role) => {
                let style = theme.text_style(*role);

                element
                    .text_size(::gpui::px(style.size))
                    .line_height(::gpui::px(style.line_height))
                    .font_weight(::gpui::FontWeight(f32::from(style.weight)))
            }
            // A spread shadow takes no room in layout, unlike a border.
            StyleProperty::FocusRing => {
                element.style().box_shadow = Some(vec![BoxShadow {
                    color: color(theme.color(ThemeColor::Focus)),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(FOCUS_RING_WIDTH),
                    inset: false,
                }]);

                element
            }
            StyleProperty::SelectedTextColor(_)
            | StyleProperty::Shadow
            | StyleProperty::Unsupported(_) => {
                unsupported(item);

                element
            }
        };
    }

    element
}

const FOCUS_RING_WIDTH: f32 = 2.;

/// The AccessKit role of a portable one.
pub(crate) fn accesskit_role(role: Role) -> accesskit::Role {
    match role {
        Role::Button => accesskit::Role::Button,
        Role::Checkbox => accesskit::Role::CheckBox,
        Role::Switch => accesskit::Role::Switch,
        Role::Link => accesskit::Role::Link,
        Role::Heading => accesskit::Role::Heading,
        Role::List => accesskit::Role::List,
        Role::ListItem => accesskit::Role::ListItem,
        Role::Article => accesskit::Role::Article,
        Role::Group => accesskit::Role::Group,
        Role::TextBox => accesskit::Role::TextInput,
        Role::Tab => accesskit::Role::Tab,
        Role::Navigation => accesskit::Role::Navigation,
        Role::Banner => accesskit::Role::Banner,
        Role::ContentInfo => accesskit::Role::ContentInfo,
        Role::Main => accesskit::Role::Main,
        Role::Complementary => accesskit::Role::Complementary,
        Role::Alert => accesskit::Role::Alert,
    }
}

/// Gives `element` its role, name and states, as the GPUI `view!` emitter
/// does. A named or stateful element without a role is a group, because GPUI
/// reports nothing for an element without one.
pub(crate) fn apply_semantics(
    mut element: Stateful<Div>,
    role: Option<accesskit::Role>,
    level: Option<u8>,
    label: Option<String>,
    values: &SemanticValues,
) -> Stateful<Div> {
    let stateful = values.checked.is_some()
        || values.disabled.is_some()
        || values.expanded.is_some()
        || values.selected.is_some();

    let role = role.or_else(|| (label.is_some() || stateful).then_some(accesskit::Role::Group));

    let Some(role) = role else {
        return element;
    };

    element = element.role(role);

    if let Some(level) = level {
        element = element.aria_level(usize::from(level));
    }

    if let Some(label) = label {
        element = element.aria_label(label);
    }

    if let Some(checked) = values.checked {
        element = element.aria_toggled(if checked {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        });
    }

    if let Some(expanded) = values.expanded {
        element = element.aria_expanded(expanded);
    }

    if let Some(selected) = values.selected {
        element = element.aria_selected(selected);
    }

    if values.disabled == Some(true) {
        // GPUI has no `aria_disabled`; the element's own node is still the
        // current one while synthetic children are built.
        element = element.a11y_synthetic_children(|builder| builder.parent_node().set_disabled());
    }

    element
}

struct TabNavigation {
    windows: HashSet<WindowId>,
    _keys: Subscription,
}

impl Global for TabNavigation {}

/// Lets Tab and Shift-Tab move focus between the tab stops of `window`.
///
/// Keystrokes are observed after GPUI has dispatched them, so an application
/// keeps Tab for itself by binding it to an action, or by stopping propagation
/// or preventing the default in a key handler.
pub(crate) fn enable_tab_navigation(window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();

    if !cx.has_global::<TabNavigation>() {
        let keys = cx.observe_keystrokes(|event, window, cx| {
            let keystroke = &event.keystroke;
            let modifiers = keystroke.modifiers;

            if keystroke.key != "tab"
                || modifiers.control
                || modifiers.alt
                || modifiers.platform
                || modifiers.function
                || event.action.is_some()
                || window.default_prevented()
                || !cx.has_global::<TabNavigation>()
                || !cx
                    .global::<TabNavigation>()
                    .windows
                    .contains(&window.window_handle().window_id())
            {
                return;
            }

            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        });

        cx.set_global(TabNavigation {
            windows: HashSet::new(),
            _keys: keys,
        });
    }

    if !cx.global::<TabNavigation>().windows.contains(&id) {
        cx.global_mut::<TabNavigation>().windows.insert(id);
    }
}

fn portable_modifiers(modifiers: ::gpui::Modifiers) -> rake_view_core::portable::Modifiers {
    rake_view_core::portable::Modifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
        meta: modifiers.platform,
    }
}

fn portable_point(position: ::gpui::Point<::gpui::Pixels>) -> rake_view_core::portable::Point {
    rake_view_core::portable::Point {
        x: position.x.as_f32(),
        y: position.y.as_f32(),
    }
}

pub(crate) fn portable_pointer(
    modifiers: ::gpui::Modifiers,
    position: ::gpui::Point<::gpui::Pixels>,
    button: Option<::gpui::MouseButton>,
) -> rake_view_core::portable::PointerEvent {
    use ::gpui::{MouseButton, NavigationDirection};
    use rake_view_core::portable::PointerButton;

    rake_view_core::portable::PointerEvent {
        modifiers: portable_modifiers(modifiers),
        position: portable_point(position),
        button: button.map(|button| match button {
            MouseButton::Left => PointerButton::Primary,
            MouseButton::Right => PointerButton::Secondary,
            MouseButton::Middle => PointerButton::Middle,
            MouseButton::Navigate(NavigationDirection::Back) => PointerButton::Other(3),
            MouseButton::Navigate(NavigationDirection::Forward) => PointerButton::Other(4),
        }),
    }
}

pub(crate) fn portable_click(event: &::gpui::ClickEvent) -> ClickEvent {
    ClickEvent {
        modifiers: portable_modifiers(event.modifiers()),
        position: portable_point(event.position()),
        button: if event.is_right_click() {
            rake_view_core::portable::PointerButton::Secondary
        } else {
            rake_view_core::portable::PointerButton::Primary
        },
    }
}

pub(crate) fn portable_key(
    kind: KeyEventKind,
    keystroke: &::gpui::Keystroke,
    repeat: bool,
) -> KeyEvent {
    let key = match keystroke.key.as_str() {
        "tab" => rake_view_core::portable::Key::Tab,
        "enter" => rake_view_core::portable::Key::Enter,
        "space" => rake_view_core::portable::Key::Space,
        "escape" => rake_view_core::portable::Key::Escape,
        "backspace" => rake_view_core::portable::Key::Backspace,
        "delete" => rake_view_core::portable::Key::Delete,
        "left" => rake_view_core::portable::Key::ArrowLeft,
        "right" => rake_view_core::portable::Key::ArrowRight,
        "up" => rake_view_core::portable::Key::ArrowUp,
        "down" => rake_view_core::portable::Key::ArrowDown,
        "home" => rake_view_core::portable::Key::Home,
        "end" => rake_view_core::portable::Key::End,
        "pageup" => rake_view_core::portable::Key::PageUp,
        "pagedown" => rake_view_core::portable::Key::PageDown,
        "insert" => rake_view_core::portable::Key::Insert,
        value if value.chars().count() == 1 => {
            rake_view_core::portable::Key::Character(value.to_owned())
        }
        value => rake_view_core::portable::Key::Other(value.to_owned()),
    };

    KeyEvent {
        kind,
        key,
        modifiers: portable_modifiers(keystroke.modifiers),
        text: keystroke.key_char.clone(),
        repeat,
    }
}

/// GPUI adapter for the renderer-neutral `rake-theme` tokens.
///
/// `install` stores the resolved [`rake_theme::Theme`] as a neutral signal on
/// the runtime root and tracks the window appearance so
/// [`rake_theme::ModePreference::System`] follows light/dark switches. The
/// portable renderer resolves theme-token styles from that signal on every
/// render; replacing the signal schedules a flush that re-renders roots.
///
/// For an application's own colors, `install_palette` takes a light and a dark
/// theme and resolves the preference against them.
pub mod theme {
    use ::gpui::{App, Global, Window, WindowAppearance};

    use super::{Runtime, Signal};

    pub use rake_theme::{ModePreference, Palette, Theme};

    struct Selection {
        preference: ModePreference,
        palette: Palette,
        appearance: WindowAppearance,
        signal: Signal<Theme>,
        runtime: Runtime,
    }

    impl Global for Selection {}

    fn system_dark(appearance: WindowAppearance) -> bool {
        matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        )
    }

    fn apply(cx: &mut App) {
        let (signal, runtime, theme) = {
            let selection = cx.global::<Selection>();

            let theme = selection
                .palette
                .resolve(selection.preference, system_dark(selection.appearance));

            (selection.signal, selection.runtime.clone(), theme)
        };

        let ncx = runtime.root_cx();

        signal.set_if_changed(&ncx, theme);
    }

    /// Installs the built-in theme for `runtime` and tracks `window`'s
    /// appearance. Returns the theme signal for manual overrides via
    /// [`Signal::set_if_changed`]; an override lasts until the preference or
    /// the appearance changes. Use [`install_palette`] for your own colors.
    ///
    /// The application theme keeps `runtime` alive until another install
    /// replaces it.
    pub fn install(
        cx: &mut App,
        window: &mut Window,
        runtime: Runtime,
        preference: ModePreference,
    ) -> Signal<Theme> {
        install_palette(cx, window, runtime, preference, Palette::default())
    }

    /// [`install`] with the application's own light and dark themes.
    pub fn install_palette(
        cx: &mut App,
        window: &mut Window,
        runtime: Runtime,
        preference: ModePreference,
        palette: Palette,
    ) -> Signal<Theme> {
        let appearance = window.appearance();
        let theme = palette.resolve(preference, system_dark(appearance));
        let mut ncx = runtime.root_cx();
        let signal = rake_theme::install(&mut ncx, theme);
        let app = cx.to_async();
        let executor = cx.foreground_executor().clone();

        // Direct roots read the theme while drawing and are not tracked, so a
        // change redraws every window. Deferred, because a flush may run
        // inside an app update.
        ncx.effect(move |ncx| {
            signal.with(ncx, |_| {});

            let app = app.clone();

            executor
                .spawn(async move { app.update(App::refresh_windows) })
                .detach();
        });

        cx.set_global(Selection {
            preference,
            palette,
            appearance,
            signal,
            runtime: runtime.clone(),
        });

        window
            .observe_window_appearance(|window, cx| {
                if !cx.has_global::<Selection>() {
                    return;
                }

                let appearance = window.appearance();

                let preference = {
                    let selection = cx.global_mut::<Selection>();

                    selection.appearance = appearance;

                    selection.preference
                };

                if preference == ModePreference::System {
                    apply(cx);
                }
            })
            .detach();

        signal
    }

    /// Gives a hosted view's `runtime` the application's neutral theme,
    /// installing one that follows the system when there is none.
    pub(super) fn sync(cx: &mut App, window: &mut Window, runtime: Runtime) {
        if !cx.has_global::<Selection>() {
            install(cx, window, runtime, ModePreference::System);

            return;
        }

        let selection = cx.global::<Selection>();
        let selected = selection.runtime.root_cx();

        let theme = rake_theme::resolve(&selected);
        let mut ncx = runtime.root_cx();

        match rake_theme::current(&ncx) {
            Some(signal) => signal.set_if_changed(&ncx, theme),
            None => {
                rake_theme::install(&mut ncx, theme);
            }
        }
    }

    /// Drops the application theme and its hold on the runtime.
    #[cfg(test)]
    pub(super) fn forget(cx: &mut App) {
        cx.remove_global::<Selection>();
    }

    /// Changes the appearance preference and re-resolves the theme.
    /// Returns false before [`install`].
    pub fn set_mode(cx: &mut App, preference: ModePreference) -> bool {
        if !cx.has_global::<Selection>() {
            return false;
        }

        cx.global_mut::<Selection>().preference = preference;
        apply(cx);

        true
    }

    /// Replaces the installed light and dark themes, keeping the preference.
    /// Returns false before [`install`].
    pub fn set_palette(cx: &mut App, palette: Palette) -> bool {
        if !cx.has_global::<Selection>() {
            return false;
        }

        cx.global_mut::<Selection>().palette = palette;
        apply(cx);

        true
    }
}
