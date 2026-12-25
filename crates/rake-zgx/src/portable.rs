//! Experimental zgx backend for the Phase 1 portable view spike.
//!
//! Neutral `rake-reactive` signals drive zgx's own reactive runtime through
//! copy-out effects: each bound text and keyed list owns a zgx signal that a
//! neutral effect rewrites when its neutral dependencies change. zgx then
//! repaints through its own tracking. Row retention across reorder comes
//! from zgx's keyed region implementation.
//!
//! Spike limitations: neutral flushes are triggered from event handlers
//! rather than zgx's scheduler. The zgx runtime reaches constructors through
//! [`Backend::Ambient`].

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::{Rc, Weak};

use rake_reactive::{
    BackendHooks, Cx, LocalBoxFuture, Owner, Runtime, Signal, TaskCancellation, WeakRuntime,
};
use rake_view_core::portable::{
    Align, Backend, Bound, ButtonSpec, Capabilities, Capability, ClickEvent, ContainerSpec, Cursor,
    Direction, Display, ElementKind, EventHandlers, FlexWrap, FocusEvent, InputEvent, Justify, Key,
    KeyEvent, KeyEventKind, KeyedItem, Length, ListLayout, Modifiers, Overflow, Point,
    PointerButton, PointerEvent, Role, Semantics, Setup, SourceLocation, StateVariant, Style,
    StyleItem, StyleProperty, TextAlign, TextInputSpec, TextState, ThemeColor, ThemeRadius,
    ThemeText, Visibility, warn_unsupported,
};

pub use rake_view_core::portable;
pub use rake_view_core::portable::mount;
pub use rake_view_core::portable::{Backend as PortableBackend, Setup as PortableSetup};
use zgx::compose::{self, View};
use zgx::input::{
    EventPhase, InputEvent as ZgxInputEvent, Key as ZgxKey, Modifiers as ZgxModifiers,
    PointerButton as ZgxPointerButton,
};
use zgx::reactive::Runtime as ZgxRuntime;
use zgx::style::Styled;

trait ZgxSpawn {
    fn spawn(&self, future: LocalBoxFuture);

    fn spawn_scoped(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation>;
}

struct DesktopSpawn {
    spawner: zgx_desktop::TaskSpawner,
}

impl ZgxSpawn for DesktopSpawn {
    fn spawn(&self, future: LocalBoxFuture) {
        self.spawner.spawn(future);
    }

    fn spawn_scoped(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(Token(self.spawner.spawn_scoped(future)))
    }
}

/// Scheduling on an executor the caller ticks, without a window.
struct HeadlessSpawn {
    spawner: zgx::task::LocalSpawner,
    detached: RefCell<Vec<zgx::task::TaskHandle>>,
}

impl ZgxSpawn for HeadlessSpawn {
    fn spawn(&self, future: LocalBoxFuture) {
        let mut detached = self.detached.borrow_mut();

        detached.retain(|task| !task.is_finished());
        detached.extend(self.spawner.spawn_scoped(future));
    }

    fn spawn_scoped(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(HeadlessToken {
            _task: self.spawner.spawn_scoped(future),
        })
    }
}

struct HeadlessToken {
    _task: Option<zgx::task::TaskHandle>,
}

impl TaskCancellation for HeadlessToken {}

/// zgx task-runner scheduling for the neutral runtime.
pub struct ZgxHooks {
    /// Weak, because the runtime owns these hooks.
    runtime: Rc<OnceCell<WeakRuntime>>,
    scheduled: Rc<Cell<bool>>,
    spawner: Rc<dyn ZgxSpawn>,
}

impl ZgxHooks {
    /// Creates hooks bound to the window's task spawner.
    pub fn new(spawner: zgx_desktop::TaskSpawner) -> Self {
        Self {
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            spawner: Rc::new(DesktopSpawn { spawner }),
        }
    }

    /// Creates hooks bound to a caller-ticked executor, so tests can run the
    /// same scheduling as a window without an event loop.
    #[doc(hidden)]
    pub fn headless(executor: &zgx::task::LocalExecutor) -> Self {
        Self {
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            spawner: Rc::new(HeadlessSpawn {
                spawner: executor.spawner(),
                detached: RefCell::new(Vec::new()),
            }),
        }
    }

    /// Creates the neutral runtime driven by these hooks.
    ///
    /// The hooks do not keep it alive. A view returned by [`mount`] does, from
    /// construction until zgx removes its root node; hold the handle for
    /// anything that must outlive that.
    pub fn runtime(self) -> Runtime {
        let slot = self.runtime.clone();
        let runtime = Runtime::with_hooks(self);
        let _ = slot.set(runtime.downgrade());

        runtime
    }
}

#[expect(
    dead_code,
    reason = "the guard is held purely for cancel-on-drop ownership"
)]
struct Token(zgx_desktop::ScopedTask);

impl TaskCancellation for Token {}

/// Disposes a neutral owner when the zgx node retaining it is removed.
///
/// `compose::Context::retain` keeps the guard alive for exactly the mounted
/// lifetime of the node it was retained on; `Ui::remove` drops retained
/// resources for the whole removed subtree, so keyed rows, conditional
/// branches and the portable root all dispose their neutral owners on
/// unmount without the backend tracking zgx node identity itself.
struct OwnerGuard {
    owner: Owner,
    cx: Cx,
}

impl Drop for OwnerGuard {
    fn drop(&mut self) {
        self.owner.dispose(&self.cx);
    }
}

impl OwnerGuard {
    /// A guard for a new child of `parent`. Nodes that replace each other
    /// share it, so the owner lives as long as any of them is mounted.
    fn child_of(parent: &Cx) -> Rc<Self> {
        let cx = parent.clone().child();

        Rc::new(Self {
            owner: cx.owner(),
            cx,
        })
    }
}

impl BackendHooks for ZgxHooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = self.runtime.clone();
        let scheduled = self.scheduled.clone();

        self.spawner.spawn(Box::pin(async move {
            scheduled.set(false);

            if let Some(runtime) = runtime.get().and_then(WeakRuntime::upgrade) {
                runtime.flush();
            }
        }));
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        self.spawner.spawn_scoped(future)
    }
}

fn zgx_color(color: rake_view_core::portable::Color) -> zgx::scene::Color {
    zgx::scene::Color(color.r, color.g, color.b, color.a)
}

fn logical_px(length: Length) -> Option<f32> {
    length.logical_px(16.)
}

fn unsupported(item: &rake_view_core::portable::StyleItem) {
    warn_unsupported("zgx", &item.name(), &item.location);
}

fn with_length<S: Styled>(
    view: S,
    length: Length,
    item: &rake_view_core::portable::StyleItem,
    apply: impl FnOnce(S, f32) -> S,
) -> S {
    match logical_px(length) {
        Some(value) => apply(view, value),
        None => {
            unsupported(item);
            view
        }
    }
}

/// Converts a portable length to zgx's layout length: pixels (with `rem`
/// resolved at the 16px root), fractions as percents, and `auto`.
fn zgx_length(length: Length) -> zgx::layout::Length {
    match length {
        Length::Auto => zgx::layout::Length::Auto,
        Length::Px(value) => zgx::layout::Length::Px(value),
        Length::Rem(value) => zgx::layout::Length::Px(value * 16.),
        Length::Fraction(value) => zgx::layout::Length::Percent(value),
    }
}

/// zgx's `*_percent` setters take 0 to 100; portable fractions are 0 to 1.
/// (`zgx::layout::Length::Percent` itself is a fraction.)
fn zgx_percent(fraction: f32) -> f32 {
    fraction * 100.
}

/// Applies a sized dimension that zgx expresses as separate pixel and
/// percent setters. `Auto` is the layout default and maps to no setter.
fn with_dimension<S: Styled>(
    view: S,
    length: Length,
    px: impl FnOnce(S, f32) -> S,
    percent: impl FnOnce(S, f32) -> S,
) -> S {
    match length {
        Length::Px(value) => px(view, value),
        Length::Rem(value) => px(view, value * 16.),
        Length::Fraction(value) => percent(view, zgx_percent(value)),
        Length::Auto => view,
    }
}

/// Applies one margin edge. Margins accept `auto` (centering), percents of
/// the containing block, and pixel/rem lengths.
fn with_margin_edge<S: Styled>(
    view: S,
    edge: Option<Length>,
    px: fn(S, f32) -> S,
    percent: fn(S, f32) -> S,
    auto: fn(S) -> S,
) -> S {
    match edge {
        Some(Length::Px(value)) => px(view, value),
        Some(Length::Rem(value)) => px(view, value * 16.),
        Some(Length::Fraction(value)) => percent(view, zgx_percent(value)),
        Some(Length::Auto) => auto(view),
        None => view,
    }
}

/// Applies one padding edge. Padding accepts percents and pixel/rem
/// lengths; `auto` is not a padding value and warns through the caller.
fn with_padding_edge<S: Styled>(
    view: S,
    edge: Option<Length>,
    item: &rake_view_core::portable::StyleItem,
    px: fn(S, f32) -> S,
    percent: fn(S, f32) -> S,
) -> S {
    match edge {
        Some(Length::Px(value)) => px(view, value),
        Some(Length::Rem(value)) => px(view, value * 16.),
        Some(Length::Fraction(value)) => percent(view, zgx_percent(value)),
        Some(Length::Auto) => {
            unsupported(item);
            view
        }
        None => view,
    }
}

fn portable_modifiers(modifiers: zgx::input::Modifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.shift,
        control: modifiers.control,
        alt: modifiers.alt,
        meta: modifiers.meta,
    }
}

fn portable_key(key: &ZgxKey) -> Key {
    match key {
        ZgxKey::Tab => Key::Tab,
        ZgxKey::Enter => Key::Enter,
        ZgxKey::Space => Key::Space,
        ZgxKey::Escape => Key::Escape,
        ZgxKey::Backspace => Key::Backspace,
        ZgxKey::Delete => Key::Delete,
        ZgxKey::ArrowLeft => Key::ArrowLeft,
        ZgxKey::ArrowRight => Key::ArrowRight,
        ZgxKey::ArrowUp => Key::ArrowUp,
        ZgxKey::ArrowDown => Key::ArrowDown,
        ZgxKey::Home => Key::Home,
        ZgxKey::End => Key::End,
        ZgxKey::PageUp => Key::PageUp,
        ZgxKey::PageDown => Key::PageDown,
        ZgxKey::Insert => Key::Insert,
        ZgxKey::Function(number) => Key::Function(*number),
        ZgxKey::Character(value) => Key::Character(value.clone()),
        ZgxKey::ContextMenu => Key::Other("context-menu".into()),
    }
}

fn portable_button(button: ZgxPointerButton) -> PointerButton {
    match button {
        ZgxPointerButton::Primary => PointerButton::Primary,
        ZgxPointerButton::Secondary => PointerButton::Secondary,
        ZgxPointerButton::Middle => PointerButton::Middle,
        ZgxPointerButton::Other(number) => PointerButton::Other(number),
    }
}

fn portable_key_text(key: &ZgxKey) -> Option<String> {
    match key {
        ZgxKey::Character(value) => Some(value.clone()),
        _ => None,
    }
}

/// Records the latest pointer position on `view` so click handlers can
/// report where activation happened; zgx's `Activate` event carries no
/// coordinates of its own.
fn track_pointer_position(view: View, position: Rc<Cell<Option<(f32, f32)>>>) -> View {
    view.on_event(move |cx| {
        if cx.phase == EventPhase::Capture {
            return;
        }

        if let ZgxInputEvent::PointerDown { x, y, .. }
        | ZgxInputEvent::PointerUp { x, y, .. }
        | ZgxInputEvent::PointerMove { x, y } = &cx.event
        {
            position.set(Some((*x, *y)));
        }
    })
}

/// One portable handler, if the element has it.
type Handler<E> = Option<Box<dyn FnMut(E, &mut Cx)>>;

/// Runs a portable handler, then applies what it wrote.
fn deliver<E>(handler: &mut Handler<E>, event: E, owner_cx: &Cx, runtime: &Runtime) {
    if let Some(handler) = handler {
        let mut ncx = owner_cx.clone();

        handler(event, &mut ncx);
        runtime.flush();
    }
}

/// Bridges portable `EventHandlers` onto zgx node listeners.
///
/// Click reports the tracked pointer position and always `Primary`: zgx
/// activates nodes only on primary press or keyboard, and its `Activate`
/// event has no position or button payload. Key events fire on target and
/// bubble phases with the same key/modifier mapping `expand_zgx` documents.
///
/// zgx follows the platform habit of leaving Enter alone on a checkbox or a
/// switch. Portable controls take both Space and Enter on every backend, so
/// `enter` adds Enter for those two roles; it holds their disabled state.
///
/// `on_input` and `on_change` belong to a text field, which takes them before
/// calling this.
fn attach_events(
    mut view: View,
    events: EventHandlers,
    enter: Option<Option<Bound<bool>>>,
    owner_cx: Cx,
    runtime: Runtime,
) -> View {
    let EventHandlers {
        on_click,
        on_secondary_click,
        on_key_down,
        on_key_up,
        on_pointer_down,
        on_pointer_up,
        on_pointer_enter,
        on_pointer_leave,
        on_focus,
        on_blur,
        on_input: _,
        on_change: _,
    } = events;

    if let Some(handler) = on_click {
        let handler = Rc::new(RefCell::new(handler));
        let position = Rc::new(Cell::new(None::<(f32, f32)>));

        view = track_pointer_position(view, position.clone());

        let click_cx = owner_cx.clone();
        let click_runtime = runtime.clone();

        let activate = Rc::new(move |modifiers: ZgxModifiers| {
            let (x, y) = position.get().unwrap_or((0., 0.));
            let mut ncx = click_cx.clone();

            (handler.borrow_mut())(
                ClickEvent {
                    modifiers: portable_modifiers(modifiers),
                    position: Point { x, y },
                    button: PointerButton::Primary,
                },
                &mut ncx,
            );
            click_runtime.flush();
        });

        if let Some(disabled) = enter {
            let activate = activate.clone();
            let mut state_cx = owner_cx.clone();

            view = view.on_event(move |cx| {
                if cx.phase != EventPhase::Target {
                    return;
                }

                let ZgxInputEvent::KeyDown {
                    key: ZgxKey::Enter,
                    modifiers,
                    repeat: false,
                } = &cx.event
                else {
                    return;
                };

                if disabled
                    .as_ref()
                    .is_some_and(|disabled| disabled.get(&mut state_cx))
                {
                    return;
                }

                activate(*modifiers);
            });
        }

        view = view.on_click_with(move |modifiers| activate(modifiers));
    }

    if on_key_down.is_some() || on_key_up.is_some() {
        let mut key_down = on_key_down;
        let mut key_up = on_key_up;
        let keys_cx = owner_cx.clone();
        let keys_runtime = runtime.clone();

        view = view.on_event(move |cx| {
            if cx.phase == EventPhase::Capture {
                return;
            }

            let (kind, key, modifiers, repeat) = match &cx.event {
                ZgxInputEvent::KeyDown {
                    key,
                    modifiers,
                    repeat,
                } => (KeyEventKind::Down, key, modifiers, *repeat),
                ZgxInputEvent::KeyUp { key, modifiers } => {
                    (KeyEventKind::Up, key, modifiers, false)
                }
                _ => return,
            };

            let handler = match kind {
                KeyEventKind::Down => &mut key_down,
                KeyEventKind::Up => &mut key_up,
            };
            let event = KeyEvent {
                kind,
                key: portable_key(key),
                modifiers: portable_modifiers(*modifiers),
                text: portable_key_text(key),
                repeat,
            };

            deliver(handler, event, &keys_cx, &keys_runtime);
        });
    }

    if on_secondary_click.is_some()
        || on_pointer_down.is_some()
        || on_pointer_up.is_some()
        || on_pointer_enter.is_some()
        || on_pointer_leave.is_some()
    {
        let mut secondary = on_secondary_click;
        let mut down = on_pointer_down;
        let mut up = on_pointer_up;
        let mut enter = on_pointer_enter;
        let mut leave = on_pointer_leave;
        // A secondary click is a secondary press and release on the element.
        let mut armed = false;
        // zgx's enter and leave carry no position of their own.
        let mut position = Point { x: 0., y: 0. };
        let pointer_cx = owner_cx.clone();
        let pointer_runtime = runtime.clone();

        view = view.on_event(move |cx| {
            if cx.phase == EventPhase::Capture {
                return;
            }

            let modifiers = portable_modifiers(cx.pointer_modifiers());
            let event = |position, button| PointerEvent {
                modifiers,
                position,
                button,
            };

            match cx.event {
                ZgxInputEvent::PointerMove { x, y } => position = Point { x, y },
                ZgxInputEvent::PointerDown { x, y, button } => {
                    position = Point { x, y };
                    armed = button == ZgxPointerButton::Secondary;

                    let event = event(position, Some(portable_button(button)));

                    deliver(&mut down, event, &pointer_cx, &pointer_runtime);
                }
                ZgxInputEvent::PointerUp { x, y, button } => {
                    position = Point { x, y };

                    let event = event(position, Some(portable_button(button)));

                    deliver(&mut up, event, &pointer_cx, &pointer_runtime);

                    // The innermost element with a handler answers. Marking
                    // the release, not stopping it, leaves `pointer-up` to
                    // the elements around.
                    if button == ZgxPointerButton::Secondary
                        && std::mem::take(&mut armed)
                        && secondary.is_some()
                        && !cx.default_prevented()
                    {
                        cx.prevent_default();
                        deliver(&mut secondary, event, &pointer_cx, &pointer_runtime);
                    }
                }
                ZgxInputEvent::PointerEnter => {
                    let event = event(position, None);

                    deliver(&mut enter, event, &pointer_cx, &pointer_runtime);
                }
                ZgxInputEvent::PointerLeave => {
                    armed = false;

                    let event = event(position, None);

                    deliver(&mut leave, event, &pointer_cx, &pointer_runtime);
                }
                ZgxInputEvent::PointerCancel => armed = false,
                _ => {}
            }
        });
    }

    if on_focus.is_some() || on_blur.is_some() {
        let mut focus = on_focus;
        let mut blur = on_blur;

        view = view.on_event(move |cx| {
            if cx.phase != EventPhase::Target {
                return;
            }

            match cx.event {
                ZgxInputEvent::Focus => {
                    deliver(&mut focus, FocusEvent::default(), &owner_cx, &runtime);
                }
                ZgxInputEvent::Blur => {
                    deliver(&mut blur, FocusEvent::default(), &owner_cx, &runtime);
                }
                _ => {}
            }
        });
    }

    view
}

/// What a single-line editor makes of `value`. Writing the same to its signal
/// keeps zgx from reporting the difference back as an edit.
fn single_line(value: String) -> String {
    if value.contains(['\r', '\n']) {
        value.replace(['\r', '\n'], "")
    } else {
        value
    }
}

#[derive(Clone, Copy)]
enum ThemedProp {
    Background(ThemeColor),
    Foreground(ThemeColor),
    BorderColor(ThemeColor),
    Radius(ThemeRadius),
    Text(ThemeText),
    FocusRing,
}

/// The bridged zgx-side copy of the installed neutral theme signal.
#[derive(Clone)]
struct ZgxThemeSignal(zgx::reactive::Signal<rake_theme::Theme>);

/// Returns a zgx signal mirroring the installed neutral theme, creating the
/// copy-out bridge on first use within this owner subtree.
fn theme_signal(cx: &mut Cx, zgx: &ZgxRuntime) -> Option<ZgxThemeSignal> {
    let neutral = rake_theme::current(cx)?;

    if let Some(bridge) = cx.context::<ZgxThemeSignal>() {
        return Some(bridge);
    }

    let signal = zgx.signal(neutral.get(cx));
    let writer = signal.clone();

    cx.provide(ZgxThemeSignal(signal.clone()));

    cx.effect(move |cx| {
        writer.set(neutral.get(cx));
    });
    cx.runtime().flush();

    Some(ZgxThemeSignal(signal))
}

const FOCUS_RING_WIDTH: f32 = 2.;

fn themed<S: Styled>(styles: S, theme: &rake_theme::Theme, prop: ThemedProp) -> S {
    match prop {
        ThemedProp::Background(role) => styles.bg(zgx_color(theme.color(role))),
        ThemedProp::Foreground(role) => styles.text_color(zgx_color(theme.color(role))),
        ThemedProp::BorderColor(role) => styles.border_color(zgx_color(theme.color(role))),
        ThemedProp::Radius(role) => styles.rounded(theme.radius(role)),
        ThemedProp::Text(role) => {
            let text = theme.text_style(role);

            styles
                .text_size(text.size)
                .line_height(text.line_height)
                .font_weight(text.weight)
        }
        // An outline takes no room in layout.
        ThemedProp::FocusRing => {
            styles.outline(FOCUS_RING_WIDTH, zgx_color(theme.color(ThemeColor::Focus)))
        }
    }
}

fn apply_zgx_style(cx: &mut Cx, zgx: &ZgxRuntime, view: View, style: &Style) -> View {
    let mut props = Vec::new();
    let mut view = apply_zgx_items(view, &style.items, &mut props);

    if !props.is_empty() {
        view = match theme_signal(cx, zgx) {
            Some(ZgxThemeSignal(signal)) => {
                // As for bound text, the node keeps its runtime.
                let holder = cx.clone();

                view.reactive_style(move || {
                    let _ = &holder;
                    let theme = signal.get();

                    props
                        .iter()
                        .fold(zgx::style::Styles::new(), |styles, prop| {
                            themed(styles, &theme, *prop)
                        })
                })
            }
            None => props.iter().fold(view, |view, prop| {
                themed(view, &rake_theme::resolve(cx), *prop)
            }),
        };
    }

    view
}

/// The styles of one interaction state, without its theme tokens.
struct Interaction {
    styles: zgx::style::Styles,
    props: Vec<ThemedProp>,
}

/// Layers the state variants of `style` over `view`.
///
/// zgx applies its focus styles to keyboard focus only, so `focus:` behaves as
/// `focus-visible:` here. `quiet` drops zgx's own hover and press styles, which
/// would repaint an authored background.
fn apply_zgx_variants(
    cx: &mut Cx,
    zgx: &ZgxRuntime,
    view: View,
    style: &Style,
    quiet: bool,
) -> View {
    if style.variants.is_empty() {
        return if quiet {
            view.hover(|styles| styles).active(|styles| styles)
        } else {
            view
        };
    }

    let state = |states: &[StateVariant], quiet: bool| {
        let items: Vec<&StyleItem> = states
            .iter()
            .flat_map(|state| style.variant(*state))
            .collect();

        (quiet || !items.is_empty()).then(|| {
            let mut props = Vec::new();
            let styles = apply_zgx_items(zgx::style::Styles::new(), items, &mut props);

            Interaction { styles, props }
        })
    };

    // zgx's order: hover, active, focus, disabled.
    let states = [
        state(&[StateVariant::Hover], quiet),
        state(&[StateVariant::Active], quiet),
        state(&[StateVariant::Focus, StateVariant::FocusVisible], false),
        state(&[StateVariant::Disabled], false),
    ];

    let signal = theme_signal(cx, zgx);
    let fallback = rake_theme::resolve(cx);
    let holder = cx.clone();
    let mut drawn = None;

    view.reactive_interaction(move || {
        let _ = &holder;

        let theme = signal
            .as_ref()
            .map_or_else(|| fallback.clone(), |signal| signal.0.get());

        if drawn.as_ref() == Some(&theme) {
            return None;
        }

        let styles = states.each_ref().map(|state| {
            state.as_ref().map(|state| {
                state
                    .props
                    .iter()
                    .fold(state.styles.clone(), |styles, prop| {
                        themed(styles, &theme, *prop)
                    })
            })
        });

        drawn = Some(theme);

        Some(styles)
    })
}

fn apply_zgx_items<'a, S: Styled>(
    mut view: S,
    items: impl IntoIterator<Item = &'a StyleItem>,
    themed: &mut Vec<ThemedProp>,
) -> S {
    for item in items {
        view = match &item.property {
            StyleProperty::Display(Display::Flex) => view.flex(),
            StyleProperty::Display(Display::Grid) => view.grid(),
            StyleProperty::Display(Display::None) => view.hidden(),
            StyleProperty::Display(Display::Block) => view,
            StyleProperty::FlexDirection(Direction::Row) => view.flex_row(),
            StyleProperty::FlexDirection(Direction::Column) => view.flex_col(),
            StyleProperty::FlexDirection(Direction::Overlay) => view.overlay(),
            StyleProperty::FlexDirection(Direction::RowReverse) => view.flex_row_reverse(),
            StyleProperty::FlexDirection(Direction::ColumnReverse) => view.flex_col_reverse(),
            StyleProperty::FlexWrap(FlexWrap::Wrap) => view.flex_wrap(),
            StyleProperty::FlexWrap(FlexWrap::WrapReverse) => view.flex_wrap_reverse(),
            StyleProperty::FlexWrap(FlexWrap::NoWrap) => view.flex_nowrap(),
            StyleProperty::FlexGrow(value) => view.flex_grow(*value),
            StyleProperty::FlexShrink(value) => view.flex_shrink(*value),
            StyleProperty::FlexBasis(length) => view.flex_basis(zgx_length(*length)),
            StyleProperty::Flex {
                grow,
                shrink,
                basis,
            } => view
                .flex_grow(*grow)
                .flex_shrink(*shrink)
                .flex_basis(zgx_length(*basis)),
            StyleProperty::AlignItems(align) => match align {
                Align::Start => view.items_start(),
                Align::Center => view.items_center(),
                Align::End => view.items_end(),
                Align::Stretch => view.items_stretch(),
                Align::Baseline => view.items_baseline(),
                Align::Auto => view,
            },
            StyleProperty::AlignSelf(Align::Start) => view.align_self(zgx::scene::Align::Start),
            StyleProperty::AlignSelf(Align::Center) => view.align_self(zgx::scene::Align::Center),
            StyleProperty::AlignSelf(Align::End) => view.align_self(zgx::scene::Align::End),
            StyleProperty::AlignSelf(Align::Stretch) => view.align_self(zgx::scene::Align::Stretch),
            StyleProperty::AlignSelf(Align::Baseline) => {
                view.align_self(zgx::scene::Align::Baseline)
            }
            StyleProperty::AlignSelf(Align::Auto) => view,
            StyleProperty::Justify(justify) => match justify {
                Justify::Start => view.justify_start(),
                Justify::Center => view.justify_center(),
                Justify::End => view.justify_end(),
                Justify::Between => view.justify_between(),
                Justify::Around => view.justify_around(),
            },
            StyleProperty::Gap(length) => {
                with_length(view, *length, item, |view, value| view.gap(value))
            }
            StyleProperty::GapX(length) => {
                with_length(view, *length, item, |view, value| view.gap_x(value))
            }
            StyleProperty::GapY(length) => {
                with_length(view, *length, item, |view, value| view.gap_y(value))
            }
            StyleProperty::Size(length) => match length {
                Length::Fraction(value) => view
                    .w_percent(zgx_percent(*value))
                    .h_percent(zgx_percent(*value)),
                Length::Auto => view,
                _ => with_length(view, *length, item, |view, value| view.w(value).h(value)),
            },
            StyleProperty::Width(length) => with_dimension(
                view,
                *length,
                |view, value| view.w(value),
                |view, value| view.w_percent(value),
            ),
            StyleProperty::Height(length) => with_dimension(
                view,
                *length,
                |view, value| view.h(value),
                |view, value| view.h_percent(value),
            ),
            StyleProperty::MinWidth(length) => with_dimension(
                view,
                *length,
                |view, value| view.min_w(value),
                |view, value| view.min_w_percent(value),
            ),
            StyleProperty::MaxWidth(length) => with_dimension(
                view,
                *length,
                |view, value| view.max_w(value),
                |view, value| view.max_w_percent(value),
            ),
            StyleProperty::MinHeight(length) => with_dimension(
                view,
                *length,
                |view, value| view.min_h(value),
                |view, value| view.min_h_percent(value),
            ),
            StyleProperty::MaxHeight(length) => with_dimension(
                view,
                *length,
                |view, value| view.max_h(value),
                |view, value| view.max_h_percent(value),
            ),
            StyleProperty::Padding(edges) => {
                for (edge, px, percent) in [
                    (
                        edges.top,
                        S::pt as fn(S, f32) -> S,
                        S::pt_percent as fn(S, f32) -> S,
                    ),
                    (edges.right, S::pr, S::pr_percent),
                    (edges.bottom, S::pb, S::pb_percent),
                    (edges.left, S::pl, S::pl_percent),
                ] {
                    view = with_padding_edge(view, edge, item, px, percent);
                }
                view
            }
            StyleProperty::Margin(edges) => {
                for (edge, px, percent, auto) in [
                    (
                        edges.top,
                        S::mt as fn(S, f32) -> S,
                        S::mt_percent as fn(S, f32) -> S,
                        S::mt_auto as fn(S) -> S,
                    ),
                    (edges.right, S::mr, S::mr_percent, S::mr_auto),
                    (edges.bottom, S::mb, S::mb_percent, S::mb_auto),
                    (edges.left, S::ml, S::ml_percent, S::ml_auto),
                ] {
                    view = with_margin_edge(view, edge, px, percent, auto);
                }
                view
            }
            StyleProperty::Overflow(Overflow::Hidden) => view.overflow_hidden(),
            StyleProperty::Overflow(Overflow::Visible) => view.overflow_visible(),
            StyleProperty::OverflowX(Overflow::Hidden) => view.overflow_x_hidden(),
            StyleProperty::OverflowY(Overflow::Hidden) => view.overflow_y_hidden(),
            StyleProperty::OverflowX(Overflow::Visible) => view.overflow_x_visible(),
            StyleProperty::OverflowY(Overflow::Visible) => view.overflow_y_visible(),
            StyleProperty::Overflow(Overflow::Scroll)
            | StyleProperty::OverflowX(Overflow::Scroll)
            | StyleProperty::OverflowY(Overflow::Scroll) => {
                unsupported(item);
                view
            }
            StyleProperty::Visibility(Visibility::Hidden) => view.invisible(),
            StyleProperty::Visibility(Visibility::Visible) => view.visible(),
            StyleProperty::Background(value) => view.bg(zgx_color(*value)),
            StyleProperty::Foreground(value) => view.text_color(zgx_color(*value)),
            StyleProperty::BorderColor(value) => view.border_color(zgx_color(*value)),
            StyleProperty::BorderWidth(edges) => {
                let mut widths = [0_f32; 4];
                let mut resolved = true;

                for (slot, edge) in
                    widths
                        .iter_mut()
                        .zip([edges.top, edges.right, edges.bottom, edges.left])
                {
                    match edge {
                        None => {}
                        Some(Length::Px(value)) => *slot = value,
                        Some(Length::Rem(value)) => *slot = value * 16.,
                        Some(_) => {
                            resolved = false;
                            break;
                        }
                    }
                }

                if resolved {
                    view.border_edges(zgx::scene::Insets {
                        top: widths[0],
                        right: widths[1],
                        bottom: widths[2],
                        left: widths[3],
                    })
                } else {
                    unsupported(item);
                    view
                }
            }
            StyleProperty::Radius(length) => {
                with_length(view, *length, item, |view, value| view.rounded(value))
            }
            StyleProperty::Opacity(value) => view.opacity(*value),
            StyleProperty::FontFamily(family) => view.font_family(family.clone()),
            StyleProperty::FontWeight(weight) => view.font_weight(*weight),
            StyleProperty::FontSize(length) => {
                with_length(view, *length, item, |view, value| view.text_size(value))
            }
            StyleProperty::LineHeight(length) => {
                with_length(view, *length, item, |view, value| view.line_height(value))
            }
            StyleProperty::TextAlign(TextAlign::Left) => {
                view.text_align(zgx::text_layout::TextAlign::Left)
            }
            StyleProperty::TextAlign(TextAlign::Center) => {
                view.text_align(zgx::text_layout::TextAlign::Center)
            }
            StyleProperty::TextAlign(TextAlign::Right) => {
                view.text_align(zgx::text_layout::TextAlign::Right)
            }
            StyleProperty::TextWrap(value) => view.text_wrap(*value),
            StyleProperty::Truncate(true) => view.truncate(),
            StyleProperty::Truncate(false) => view,
            StyleProperty::Cursor(Cursor::Pointer) => view.cursor(zgx::cursor::Cursor::Pointer),
            StyleProperty::Cursor(Cursor::Text) => view.cursor(zgx::cursor::Cursor::Text),
            StyleProperty::Cursor(Cursor::Default) => view.cursor(zgx::cursor::Cursor::Default),
            StyleProperty::ThemedBackground(role) => {
                themed.push(ThemedProp::Background(*role));
                view
            }
            StyleProperty::ThemedForeground(role) => {
                themed.push(ThemedProp::Foreground(*role));
                view
            }
            StyleProperty::ThemedBorderColor(role) => {
                themed.push(ThemedProp::BorderColor(*role));
                view
            }
            StyleProperty::ThemedRadius(role) => {
                themed.push(ThemedProp::Radius(*role));
                view
            }
            StyleProperty::ThemedText(role) => {
                themed.push(ThemedProp::Text(*role));
                view
            }
            StyleProperty::FocusRing => {
                themed.push(ThemedProp::FocusRing);
                view
            }
            StyleProperty::SelectedTextColor(_)
            | StyleProperty::Shadow
            | StyleProperty::Unsupported(_) => {
                unsupported(item);
                view
            }
        };
    }

    view
}

/// zgx has no landmark roles: a named landmark is reported as a group, and an
/// unnamed one is not reported.
fn zgx_role(role: Role) -> Option<zgx::semantics::Role> {
    use zgx::semantics::Role as ZgxRole;

    let role = match role {
        Role::Button => ZgxRole::Button,
        Role::Checkbox => ZgxRole::CheckBox,
        Role::Switch => ZgxRole::Switch,
        Role::Link => ZgxRole::Link,
        Role::Heading => ZgxRole::Heading,
        Role::List => ZgxRole::List,
        Role::ListItem => ZgxRole::ListItem,
        Role::Article => ZgxRole::Article,
        Role::Group => ZgxRole::Group,
        Role::TextBox => ZgxRole::TextInput,
        Role::Tab => ZgxRole::Tab,
        Role::Alert => ZgxRole::Alert,
        Role::Navigation
        | Role::Banner
        | Role::ContentInfo
        | Role::Main
        | Role::Complementary => return None,
    };

    Some(role)
}

/// A zgx reader of a portable value. A computed value gets a zgx signal that a
/// neutral effect rewrites, as bound text does.
fn bridge<T: Clone + PartialEq + 'static>(
    cx: &mut Setup<ZgxBackend>,
    value: &Bound<T>,
) -> Box<dyn FnMut() -> T> {
    let compute = match value {
        Bound::Fixed(value) => {
            let value = value.clone();

            return Box::new(move || value.clone());
        }
        Bound::Computed(_) => value.clone(),
    };

    let zgx = cx.ambient().clone();
    let initial = compute.get(cx.cx());
    let out = zgx.signal(initial);
    let writer = out.clone();
    let watcher = OwnerGuard::child_of(cx.cx());

    watcher.cx.clone().effect(move |cx| {
        writer.set(compute.get(cx));
    });

    cx.cx().runtime().flush();

    Box::new(move || {
        let _ = &watcher;

        out.get()
    })
}

/// Reports the role, name and states of one element.
fn apply_zgx_semantics(
    cx: &mut Setup<ZgxBackend>,
    mut view: View,
    role: Option<Role>,
    label: Option<String>,
    semantics: &Semantics,
) -> View {
    let named = label.is_some() || semantics.has_values();

    if let Some(role) = role
        .and_then(zgx_role)
        .or(named.then_some(zgx::semantics::Role::Group))
    {
        view = view.role(role);
    }

    match &semantics.name {
        Some(name) => {
            let mut name = bridge(cx, name);
            let fallback = label.unwrap_or_default();

            view = view.accessible_label_when(move || {
                let name = name();

                if name.is_empty() {
                    fallback.clone()
                } else {
                    name
                }
            });
        }
        None => {
            if let Some(label) = label {
                view = view.accessible_label(label);
            }
        }
    }

    if let Some(checked) = &semantics.checked {
        view = view.checked_when(bridge(cx, checked));
    }

    if let Some(expanded) = &semantics.expanded {
        view = view.expanded_when(bridge(cx, expanded));
    }

    if let Some(selected) = &semantics.selected {
        view = view.selected_when(bridge(cx, selected));
    }

    // zgx gives a disabled view no clicks and no focus.
    if let Some(disabled) = &semantics.disabled {
        view = view.disabled_when(bridge(cx, disabled));
    }

    view
}

/// The zgx backend type for portable components.
pub struct ZgxBackend;

/// Styles, names and wires the zgx button around its content.
fn build_button(
    cx: &mut Setup<ZgxBackend>,
    spec: ButtonSpec,
    events: EventHandlers,
    mut view: View,
) -> View {
    let runtime = cx.cx().runtime();
    let ncx = cx.cx().clone();
    let zgx = cx.ambient().clone();

    view = apply_zgx_style(cx.cx(), &zgx, view, &spec.style);

    let authored_background = spec.style.items.iter().any(|item| {
        matches!(
            item.property,
            StyleProperty::Background(_) | StyleProperty::ThemedBackground(_)
        )
    });

    // zgx's default button styles repaint the background on hover and
    // press. As on the web, an authored background wins over them.
    view = apply_zgx_variants(cx.cx(), &zgx, view, &spec.style, authored_background);

    if let Some(id) = spec.id.clone() {
        view = view.id(id);
    }

    let role = spec.semantics.role;

    // The id is an identity, never the accessible name.
    let label = spec.aria_label.unwrap_or(spec.label);

    let view = apply_zgx_semantics(cx, view, role, Some(label), &spec.semantics);

    // The button keeps its own role unless one was authored.
    let view = if role.is_none() {
        view.role(zgx::semantics::Role::Button)
    } else {
        view
    };

    attach_events(view, events, None, ncx, runtime)
}

impl Backend for ZgxBackend {
    type View = View;
    type NativeView = View;
    type Ambient = ZgxRuntime;
    type Ext = ();

    const NAME: &'static str = "zgx";

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View {
        compose::component(move |_cx| native())
    }

    fn capabilities() -> Capabilities {
        Capabilities::of(&[Capability::TextInput])
    }

    fn root(
        cx: &mut Setup<Self>,
        mut build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        // Construction runs eagerly on a dedicated child owner; the returned
        // component retains an OwnerGuard for it, so unmounting the root
        // view disposes the whole neutral subtree (effects, signals, tasks,
        // cleanups) through `Ui::remove`'s retained-resource drop. A
        // component built again, in a rebuilt row or branch, finds the owner
        // its mounted view still holds and keeps the state nested under it.
        let (scope, current) = cx.region::<Weak<OwnerGuard>>(&SourceLocation::default());
        let kept = current.borrow().upgrade();
        let guard = kept.unwrap_or_else(|| {
            let guard = OwnerGuard::child_of(&scope);

            *current.borrow_mut() = Rc::downgrade(&guard);

            guard
        });
        let ambient = cx.ambient().clone();
        let view = {
            let mut setup = Setup::<ZgxBackend>::new(guard.cx.clone(), ambient);

            build(&mut setup)
        };

        compose::component(move |zgx_cx| {
            zgx_cx.retain(guard);
            view
        })
    }

    fn container(
        cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        if spec.kind == Some(ElementKind::LineBreak) {
            return compose::text("\n");
        }

        let mut view = match spec.base_direction() {
            Direction::Row => compose::row(),
            Direction::Overlay => compose::overlay(),
            Direction::RowReverse => compose::row().flex_row_reverse(),
            Direction::ColumnReverse => compose::column().flex_col_reverse(),
            Direction::Column => compose::column(),
        };

        let role = spec.role();
        let focusable = spec.is_focusable(&events);

        if spec.kind == Some(ElementKind::Strong) {
            view = view.font_bold();
        }
        if spec.kind == Some(ElementKind::Emphasis) {
            view = view.italic(true);
        }
        if let Some(id) = spec.id {
            view = view.id(id);
        }

        view = apply_zgx_semantics(cx, view, role, spec.aria_label, &spec.semantics);

        if let Some(ElementKind::Heading(level)) = spec.kind
            && role == Some(Role::Heading)
        {
            view = view.heading(usize::from(level));
        }

        if focusable {
            view = view.focusable(true);
        }

        let zgx = cx.ambient().clone();
        let owner_cx = cx.cx().clone();
        let runtime = cx.cx().runtime();

        view = apply_zgx_style(cx.cx(), &zgx, view, &spec.style);
        view = apply_zgx_variants(cx.cx(), &zgx, view, &spec.style, false).children(children);

        let enter = matches!(role, Some(Role::Checkbox | Role::Switch))
            .then(|| spec.semantics.disabled.clone());

        attach_events(view, events, enter, owner_cx, runtime)
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        compose::text(text)
    }

    fn bound_text(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        mut compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        let zgx = cx.ambient().clone();
        let initial = compute(cx.cx());
        let out = zgx.signal(initial);
        let writer = out.clone();
        // The effect has an owner of its own, so replacing the node in a
        // rebuilt row stops it. The guard also keeps the runtime that updates
        // the node; a view built without [`Backend::root`] has nothing else
        // that does.
        let watcher = OwnerGuard::child_of(cx.cx());

        watcher.cx.clone().effect(move |cx| {
            writer.set(compute(cx));
        });

        cx.cx().runtime().flush();

        compose::text_signal(move || {
            let _ = &watcher;

            out.get()
        })
    }

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let text = match spec.computed_label.clone() {
            Some(label) => Self::bound_text(cx, spec.location.clone(), move |cx| label.get(cx)),
            None => compose::text(spec.label.clone()),
        };

        build_button(cx, spec, events, compose::button().child(text))
    }

    fn button_with_children(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        direction: Direction,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        // A zgx button is a centred row. Markup is laid out as in a container.
        let view = compose::button().items_stretch().justify_start();

        let view = match direction {
            Direction::Column => view.flex_col(),
            _ => view,
        };

        build_button(cx, spec, events, view.children(children))
    }

    fn text_input(
        cx: &mut Setup<Self>,
        spec: TextInputSpec,
        value: Signal<String>,
        mut disabled: impl FnMut(&mut Cx) -> bool + 'static,
        mut events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let zgx = cx.ambient().clone();
        let runtime = cx.cx().runtime();
        let ncx = cx.cx().clone();
        let watcher = OwnerGuard::child_of(cx.cx());
        let initial = single_line(watcher.cx.untracked(|| value.get(&watcher.cx)));
        let shown = zgx.signal(initial.clone());
        let locked = zgx.signal(false);
        let state = Rc::new(RefCell::new(TextState::new(initial)));

        // The application's writes, copied out to zgx.
        watcher.cx.clone().effect({
            let state = state.clone();
            let shown = shown.clone();
            let locked = locked.clone();

            move |cx| {
                let next = single_line(value.get(cx));

                state.borrow_mut().write(&next);
                shown.set(next);
                locked.set(disabled(cx));
            }
        });

        runtime.flush();

        // The user's edits, which the editor writes to its signal.
        let edits = zgx.effect({
            let state = state.clone();
            let shown = shown.clone();
            let zgx = zgx.clone();
            let ncx = ncx.clone();
            let runtime = runtime.clone();
            let mut on_input = events.on_input.take();

            move || {
                let edit = state.borrow_mut().edit(&shown.get());
                let Some(input) = edit else {
                    return;
                };

                // What the handler reads must not subscribe this effect.
                zgx.untracked(|| {
                    value.set_if_changed(&ncx, input.text.clone());

                    deliver::<InputEvent>(&mut on_input, input, &ncx, &runtime);
                    runtime.flush();
                });
            }
        });

        let mut view = compose::text_input(spec.aria_label.unwrap_or_default(), shown)
            .disabled_when(move || {
                // The editor owns what keeps it in step with the signals.
                let _ = (&watcher, &edits);

                locked.get()
            });

        if !spec.placeholder.is_empty() {
            view = view.placeholder(spec.placeholder);
        }

        view = apply_zgx_style(cx.cx(), &zgx, view, &spec.style);
        view = apply_zgx_variants(cx.cx(), &zgx, view, &spec.style, false);

        if let Some(id) = spec.id {
            view = view.id(id);
        }

        // Before the application's own listeners, so that `change` is
        // reported before `blur`.
        let mut on_change = events.on_change.take();
        let commit_cx = ncx.clone();
        let commit_runtime = runtime.clone();

        view = view.on_event(move |cx| {
            if cx.phase != EventPhase::Target {
                return;
            }

            if matches!(
                cx.event,
                ZgxInputEvent::Blur
                    | ZgxInputEvent::KeyDown {
                        key: ZgxKey::Enter,
                        ..
                    }
            ) {
                let change = state.borrow_mut().commit();

                if let Some(change) = change {
                    deliver(&mut on_change, change, &commit_cx, &commit_runtime);
                }
            }
        });

        attach_events(view, events, None, ncx, runtime)
    }

    fn keyed_in<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        layout: ListLayout,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: KeyedItem,
        K: Eq + Hash + Clone + 'static,
    {
        let zgx = cx.ambient().clone();
        // A box with no rows would still take one of the parent's gaps.
        let empty = zgx.signal(true);
        let written = empty.clone();

        let mut view = Self::keyed(
            cx,
            location,
            move |cx| {
                let items = items(cx);

                written.set(items.is_empty());

                items
            },
            key,
            row,
        )
        .items_stretch();

        if layout.direction == Direction::Row {
            view = view.flex_row();
        }

        apply_zgx_style(cx.cx(), &zgx, view, &layout.style).reactive_style(move || {
            let styles = zgx::style::Styles::new();

            if empty.get() { styles.hidden() } else { styles }
        })
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: KeyedItem,
        K: Eq + Hash + Clone + 'static,
    {
        let zgx = cx.ambient().clone();
        // `compose::keyed` keeps a node while its key is unchanged, so the key
        // carries a generation that advances when the item does.
        let keys_signal = zgx.signal(Vec::<(K, u64)>::new());
        let values: Rc<RefCell<HashMap<K, (T, u64)>>> = Rc::default();
        let writer_values = values.clone();
        let writer_keys = keys_signal.clone();
        // The row owners outlive this call: a list rebuilt inside a changed
        // row finds them again. Weak, because the effect below is stored in
        // the runtime, and a context held there would keep the runtime alive.
        let (scope, owners) = cx.region::<HashMap<K, Weak<OwnerGuard>>>(&location);
        let writer_owners = owners.clone();
        let watcher = OwnerGuard::child_of(cx.cx());
        let mut generation = 0_u64;

        watcher.cx.clone().effect(move |cx| {
            let fresh = items(cx);
            let (keys, removed) = cx.untracked(|| {
                let previous = writer_values.borrow();
                let mut keys = Vec::with_capacity(fresh.len());
                let mut map = HashMap::with_capacity(fresh.len());

                for value in fresh {
                    let key = key(&value);
                    let generation = match previous.get(&key) {
                        Some((item, generation)) if *item == value => *generation,
                        _ => {
                            generation += 1;
                            generation
                        }
                    };

                    keys.push((key.clone(), generation));
                    assert!(
                        map.insert(key, (value, generation)).is_none(),
                        "duplicate key in a zgx keyed list at {}",
                        location.display()
                    );
                }

                let removed = writer_owners
                    .borrow_mut()
                    .extract_if(|key, _| !map.contains_key(key))
                    .filter_map(|(_, guard)| guard.upgrade())
                    .collect::<Vec<_>>();

                drop(previous);
                *writer_values.borrow_mut() = map;

                (keys, removed)
            });

            for guard in removed {
                guard.owner.dispose(cx);
            }

            writer_keys.set(keys);
        });

        cx.cx().runtime().flush();

        let row_ambient = cx.ambient().clone();

        compose::keyed(
            move || {
                let _ = &watcher;

                keys_signal.get()
            },
            move |(keyed, _), zgx_cx| {
                let value = values.borrow().get(&keyed).map(|(value, _)| value.clone());

                let Some(value) = value else {
                    return compose::text("");
                };

                // The mounted node of a changed row still holds the guard
                // here. A removed row's was disposed, so it is not reused.
                let existing = owners
                    .borrow()
                    .get(&keyed)
                    .and_then(Weak::upgrade)
                    .filter(|guard| guard.owner.is_alive(&scope));

                let guard = existing.unwrap_or_else(|| {
                    let guard = OwnerGuard::child_of(&scope);

                    owners.borrow_mut().insert(keyed, Rc::downgrade(&guard));

                    guard
                });
                let row_cx = guard.cx.clone();

                zgx_cx.retain(guard);

                let mut setup = Setup::<ZgxBackend>::new(row_cx.clone(), row_ambient.clone());

                row_cx.untracked(|| row(value, &mut setup))
            },
        )
    }

    fn conditional<K>(
        cx: &mut Setup<Self>,
        location: SourceLocation,
        mut select: impl FnMut(&mut Cx) -> K + 'static,
        mut branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        K: PartialEq + Clone + 'static,
    {
        let zgx = cx.ambient().clone();
        // `Option<K>` is the switch key: `None` before the bridging effect's
        // first run, then the selection itself. `Signal::set` dedupes equal
        // selections, so an unchanged key retains the mounted branch and its
        // state exactly like `compose::switch` documents.
        let selected_signal = zgx.signal(None::<K>);
        let writer_selected = selected_signal.clone();
        // The mounted branch's owner: a selection change disposes it before
        // the replacement is constructed (the `Backend::conditional`
        // contract), and a conditional rebuilt inside a changed row finds it
        // again. The guard the node retains remains the unmount path.
        let (scope, mounted) = cx.region::<Option<(K, Weak<OwnerGuard>)>>(&location);
        let watcher = OwnerGuard::child_of(cx.cx());

        watcher.cx.clone().effect(move |cx| {
            writer_selected.set(Some(select(cx)));
        });

        cx.cx().runtime().flush();

        let row_ambient = cx.ambient().clone();

        compose::switch(
            move || {
                let _ = &watcher;

                selected_signal.get()
            },
            move |selected, zgx_cx| {
                let Some(selected) = selected else {
                    return compose::text("");
                };

                let existing = mounted
                    .borrow()
                    .as_ref()
                    .filter(|(key, _)| *key == selected)
                    .and_then(|(_, guard)| guard.upgrade())
                    .filter(|guard| guard.owner.is_alive(&scope));

                let guard = existing.unwrap_or_else(|| {
                    let previous = mounted.borrow_mut().take();

                    if let Some(previous) = previous.and_then(|(_, guard)| guard.upgrade()) {
                        previous.owner.dispose(&previous.cx);
                    }

                    let guard = OwnerGuard::child_of(&scope);

                    *mounted.borrow_mut() = Some((selected.clone(), Rc::downgrade(&guard)));

                    guard
                });
                let branch_cx = guard.cx.clone();

                zgx_cx.retain(guard);

                let mut setup = Setup::<ZgxBackend>::new(branch_cx.clone(), row_ambient.clone());

                branch_cx.untracked(|| branch(selected, &mut setup))
            },
        )
        // The branch takes this node's place: a hidden or empty one takes
        // none of the parent's gaps.
        .contents()
    }
}

/// zgx adapter for the renderer-neutral `rake-theme` tokens.
///
/// [`install`] stores the resolved [`rake_theme::Theme`] as a neutral signal
/// on the reactive root — the same contract as
/// `rake_gpui::portable::theme::install` — and bridges the zgx runtime's
/// system appearance so [`ModePreference::System`] follows light/dark
/// switches reported by the desktop host. The portable renderer resolves
/// theme-token styles from that signal; replacing it schedules a neutral
/// flush whose [`ZgxThemeSignal`] copy restyles every themed zgx node.
///
/// The bridge follows the zgx theme pair `zgx-dark`/`zgx-light`: if the app
/// takes over the zgx theme with `Themes::set`, system following stops and
/// the neutral palette keeps its last resolution until [`Selection::set_mode`]
/// or another [`install`] runs.
pub mod theme {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use rake_reactive::{Cx, Signal, WeakRuntime};
    use zgx::reactive::Runtime as ZgxRuntime;
    use zgx::theme::{Appearance, DARK, LIGHT, Themes};

    pub use rake_theme::{ModePreference, Palette, Theme};

    /// The resolved neutral theme plus the preference it was resolved from.
    pub struct Selection {
        preference: Rc<Cell<ModePreference>>,
        palette: Rc<RefCell<Palette>>,
        themes: Rc<Themes>,
        signal: Signal<Theme>,
        cx: Cx,
    }

    impl Selection {
        /// The installed theme signal; `set_if_changed` overrides the resolved theme.
        pub fn signal(&self) -> Signal<Theme> {
            self.signal
        }

        /// The current appearance preference.
        pub fn preference(&self) -> ModePreference {
            self.preference.get()
        }

        /// Changes the preference and re-resolves the theme immediately.
        pub fn set_mode(&self, preference: ModePreference) {
            self.preference.set(preference);
            self.resolve();
        }

        /// Replaces the light and dark themes, keeping the preference.
        pub fn set_palette(&self, palette: Palette) {
            *self.palette.borrow_mut() = palette;
            self.resolve();
        }

        fn resolve(&self) {
            let dark = matches!(self.themes.system_appearance(), Appearance::Dark);
            let theme = self.palette.borrow().resolve(self.preference.get(), dark);

            self.signal.set_if_changed(&self.cx, theme);
        }
    }

    /// [`install_palette`] with the built-in light and dark themes.
    pub fn install(cx: &mut Cx, zgx: &ZgxRuntime, preference: ModePreference) -> Selection {
        install_palette(cx, zgx, preference, Palette::default())
    }

    /// Installs the neutral theme for the runtime behind `cx`, resolving
    /// `preference` against the zgx runtime's last reported system appearance
    /// and following later appearance changes for [`ModePreference::System`].
    ///
    /// The returned [`Selection`] also follows the zgx theme pair so the
    /// desktop host's appearance reports reach this bridge; call
    /// [`Themes::set`] afterwards to pin a zgx theme instead.
    pub fn install_palette(
        cx: &mut Cx,
        zgx: &ZgxRuntime,
        preference: ModePreference,
        palette: Palette,
    ) -> Selection {
        let themes = Themes::of(zgx);
        // `follow_system` makes `Themes::current` notify when an appearance
        // report flips the applied zgx theme, which is the bridge's trigger.
        themes.follow_system(Some((DARK, LIGHT)));

        let dark = matches!(themes.system_appearance(), Appearance::Dark);
        let theme = palette.resolve(preference, dark);
        let signal = rake_theme::install(cx, theme);

        let selection = Selection {
            preference: Rc::new(Cell::new(preference)),
            palette: Rc::new(RefCell::new(palette)),
            themes,
            signal,
            cx: cx.clone(),
        };

        let bridge = Rc::new(Bridge {
            preference: selection.preference.clone(),
            palette: selection.palette.clone(),
            themes: selection.themes.clone(),
            signal: selection.signal,
            runtime: cx.runtime().downgrade(),
        });

        // The effect must outlive this call: dropping a zgx `Effect` handle
        // unsubscribes and removes it, so it is intentionally forgotten. The
        // zgx runtime drops every effect when the app exits.
        let effect = zgx.effect({
            let bridge = bridge.clone();

            move || {
                let _ = bridge.themes.current();
                bridge.resolve();
            }
        });
        std::mem::forget(effect);

        selection
    }

    /// Shared state between the returned [`Selection`] and the zgx-side
    /// appearance effect.
    struct Bridge {
        preference: Rc<Cell<ModePreference>>,
        palette: Rc<RefCell<Palette>>,
        themes: Rc<Themes>,
        signal: Signal<Theme>,
        /// Weak: the zgx runtime holds this for as long as the window exists,
        /// which can be longer than any root of the neutral runtime.
        runtime: WeakRuntime,
    }

    impl Bridge {
        fn resolve(&self) {
            let Some(runtime) = self.runtime.upgrade() else {
                return;
            };

            let dark = matches!(self.themes.system_appearance(), Appearance::Dark);
            let theme = self.palette.borrow().resolve(self.preference.get(), dark);

            self.signal.set_if_changed(&runtime.root_cx(), theme);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;

    struct TestSpawn {
        executor: Rc<RefCell<zgx::task::LocalExecutor>>,
    }

    struct TestToken {
        _task: zgx::task::TaskHandle,
    }

    impl TaskCancellation for TestToken {}

    impl ZgxSpawn for TestSpawn {
        fn spawn(&self, future: LocalBoxFuture) {
            self.executor.borrow_mut().spawn(future);
        }

        fn spawn_scoped(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
            Box::new(TestToken {
                _task: self.executor.borrow_mut().spawn_scoped(future),
            })
        }
    }

    fn test_hooks() -> (ZgxHooks, Rc<RefCell<zgx::task::LocalExecutor>>) {
        let executor = Rc::new(RefCell::new(zgx::task::LocalExecutor::new()));
        let hooks = ZgxHooks {
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            spawner: Rc::new(TestSpawn {
                executor: executor.clone(),
            }),
        };

        (hooks, executor)
    }

    #[test]
    fn owner_disposal_cancels_async_work_on_the_zgx_runner() {
        struct Capture(Rc<Cell<bool>>);

        impl Drop for Capture {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }

        let (hooks, executor) = test_hooks();
        let runtime = hooks.runtime();
        let root = runtime.root_cx();
        let mut child = root.child();
        let dropped = Rc::new(Cell::new(false));
        let capture = Capture(dropped.clone());

        child.spawn(async move {
            let _capture = capture;

            pending::<()>().await;
        });
        assert_eq!(executor.borrow_mut().tick(), 1);
        assert!(!dropped.get());

        child.owner().dispose(&root);
        executor.borrow_mut().tick();

        assert!(dropped.get());
    }

    #[test]
    fn unmounting_bound_text_drops_its_zgx_subscription() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root, zgx_runtime.clone());
        let value = setup.signal(1_u32);
        let view =
            ZgxBackend::bound_text(&mut setup, SourceLocation::new("test", 0, 0), move |cx| {
                value.get(cx).to_string()
            });
        let baseline = zgx_runtime.effect_count();
        let handle = ui.mount(view);

        zgx_runtime.flush();
        assert!(zgx_runtime.effect_count() > baseline);

        handle.unmount();

        assert_eq!(zgx_runtime.effect_count(), baseline);
    }

    #[test]
    fn themed_classes_bridge_theme_replacement() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let mut root = neutral.root_cx();
        let theme = rake_theme::install(&mut root, rake_theme::Theme::light());
        let mut setup = Setup::<ZgxBackend>::new(root.clone(), zgx_runtime.clone());
        let location = rake_view_core::portable::SourceLocation::default();

        let style = Style::from_utilities(&[
            rake_view_core::portable::UtilityUse::new("bg-surface", location.clone()),
            rake_view_core::portable::UtilityUse::new("text-ink", location.clone()),
            rake_view_core::portable::UtilityUse::new("rounded-control", location.clone()),
            rake_view_core::portable::UtilityUse::new("text-body", location),
        ]);

        let view = ZgxBackend::container(
            &mut setup,
            ContainerSpec {
                style,
                ..ContainerSpec::default()
            },
            vec![],
            EventHandlers::default(),
            (),
        );

        let _handle = ui.mount(view);

        neutral.flush();
        zgx_runtime.flush();

        let bridge = root
            .context::<ZgxThemeSignal>()
            .expect("themed styles install a zgx theme bridge");

        assert_eq!(bridge.0.get().mode, rake_theme::Mode::Light);

        theme.set_if_changed(&root, rake_theme::Theme::dark());
        neutral.flush();
        zgx_runtime.flush();

        assert_eq!(
            bridge.0.get().mode,
            rake_theme::Mode::Dark,
            "zgx theme bridge did not follow the neutral theme replacement"
        );
    }

    #[test]
    fn keyed_rows_retain_neutral_owners_and_dispose_removed_rows() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root.clone(), zgx_runtime.clone());
        let rows = setup.signal(vec![1_u32, 2, 3]);
        let constructed = Rc::new(Cell::new(0_u32));
        let disposed = Rc::new(Cell::new(0_u32));
        let row_constructed = constructed.clone();
        let row_disposed = disposed.clone();
        let view = ZgxBackend::keyed(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| rows.get(cx),
            |row| *row,
            move |row, setup| {
                row_constructed.set(row_constructed.get() + 1);
                let disposed = row_disposed.clone();

                setup
                    .cx()
                    .on_cleanup(move || disposed.set(disposed.get() + 1));

                ZgxBackend::text(setup, &row.to_string())
            },
        );
        let _handle = ui.mount(view);

        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 3);

        rows.set(&root.clone(), vec![3, 2, 1]);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 3);
        assert_eq!(disposed.get(), 0);

        rows.set(&root.clone(), vec![3]);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(disposed.get(), 2);

        rows.set(&root.clone(), vec![3, 4]);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 4);
    }

    #[test]
    fn conditional_branches_retain_neutral_owners_and_dispose_replaced_rows() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root.clone(), zgx_runtime.clone());
        let shown = setup.signal(true);
        let constructed = Rc::new(Cell::new(0_u32));
        let disposed = Rc::new(Cell::new(0_u32));
        let branch_constructed = constructed.clone();
        let branch_disposed = disposed.clone();
        let view = ZgxBackend::conditional(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| shown.get(cx),
            move |selected, setup| {
                branch_constructed.set(branch_constructed.get() + 1);
                let disposed = branch_disposed.clone();

                setup
                    .cx()
                    .on_cleanup(move || disposed.set(disposed.get() + 1));

                ZgxBackend::text(setup, if selected { "shown" } else { "hidden" })
            },
        );
        let _handle = ui.mount(view);

        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 1);

        shown.set(&root.clone(), false);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 2);
        assert_eq!(disposed.get(), 1);

        shown.set(&root.clone(), true);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(constructed.get(), 3);
        assert_eq!(disposed.get(), 2);
    }

    #[test]
    fn keyed_rows_rebuild_changed_items_and_drop_replaced_effects() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root.clone(), zgx_runtime.clone());
        let rows = setup.signal(vec![(1_u32, 0_u32), (2, 0)]);
        let ticks = setup.signal(0_u32);
        let constructed = Rc::new(Cell::new(0_u32));
        let computed = Rc::new(Cell::new(0_u32));
        let row_constructed = constructed.clone();
        let row_computed = computed.clone();
        let view = ZgxBackend::keyed(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| rows.get(cx),
            |row| row.0,
            move |row, setup| {
                row_constructed.set(row_constructed.get() + 1);
                let computed = row_computed.clone();

                ZgxBackend::bound_text(setup, SourceLocation::new("test", 1, 0), move |cx| {
                    computed.set(computed.get() + 1);
                    format!("{} {} {}", row.0, row.1, ticks.get(cx))
                })
            },
        );
        let _handle = ui.mount(view);
        let settle = || {
            neutral.flush();
            zgx_runtime.flush();
        };

        settle();
        assert_eq!(constructed.get(), 2);

        rows.set(&root.clone(), vec![(1, 0), (2, 0)]);
        settle();
        assert_eq!(constructed.get(), 2, "equal items keep their rows");

        for revision in 1..=3 {
            rows.set(&root.clone(), vec![(1, 0), (2, revision)]);
            settle();
        }

        assert_eq!(constructed.get(), 5, "only the changed row is rebuilt");

        computed.set(0);
        ticks.set(&root.clone(), 1);
        settle();
        assert_eq!(computed.get(), 2, "one effect per mounted row");
    }

    #[test]
    fn unmounting_keyed_rows_drops_the_region_subscription() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root, zgx_runtime.clone());
        let rows = setup.signal(vec![1_u32, 2, 3]);
        let view = ZgxBackend::keyed(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| rows.get(cx),
            |row| *row,
            |row, setup| ZgxBackend::text(setup, &format!("row {row}")),
        );
        let baseline = zgx_runtime.effect_count();
        let handle = ui.mount(view);

        zgx_runtime.flush();
        assert!(zgx_runtime.effect_count() > baseline);

        handle.unmount();

        assert_eq!(zgx_runtime.effect_count(), baseline);
    }

    #[test]
    fn keyed_reorder_retains_row_reactive_state() {
        let zgx_runtime = ZgxRuntime::new();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root.clone(), zgx_runtime.clone());
        let rows = setup.signal(vec![1_u32, 2, 3]);
        let seen: Rc<RefCell<Vec<(u32, u32)>>> = Rc::new(RefCell::new(Vec::new()));
        let signals: Rc<RefCell<HashMap<u32, rake_reactive::Signal<u32>>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let row_seen = seen.clone();
        let row_signals = signals.clone();
        let view = ZgxBackend::keyed(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| rows.get(cx),
            |row| *row,
            move |row, setup| {
                let value = setup.signal(row * 10);

                row_signals.borrow_mut().insert(row, value);

                let seen = row_seen.clone();

                setup.cx().effect(move |cx| {
                    seen.borrow_mut().push((row, value.get(cx)));
                });

                ZgxBackend::text(setup, "")
            },
        );
        let _handle = ui.mount(view);

        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(seen.borrow().len(), 3);

        rows.set(&root.clone(), vec![3, 2, 1]);
        neutral.flush();
        zgx_runtime.flush();
        assert_eq!(seen.borrow().len(), 3, "reordering rebuilt retained rows");

        let row_two = signals
            .borrow()
            .get(&2)
            .copied()
            .expect("row 2 signal retained");

        row_two.set(&root.clone(), 222);
        neutral.flush();
        zgx_runtime.flush();

        assert!(
            seen.borrow().contains(&(2, 222)),
            "the retained row's effect did not observe its signal update"
        );
    }

    #[test]
    fn unmounting_cancels_spawned_tasks() {
        struct Capture(Rc<Cell<bool>>);

        impl Drop for Capture {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }

        let zgx_runtime = ZgxRuntime::new();
        let (hooks, executor) = test_hooks();
        let neutral = hooks.runtime();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let dropped = Rc::new(Cell::new(false));
        let task_dropped = dropped.clone();
        let view = portable::mount::<ZgxBackend>(&neutral, zgx_runtime.clone(), move |setup| {
            let capture = Capture(task_dropped.clone());

            setup.cx().spawn(async move {
                let _capture = capture;

                pending::<()>().await;
            });

            ZgxBackend::text(setup, "task")
        });
        let handle = ui.mount(view);

        assert_eq!(executor.borrow_mut().tick(), 1);
        assert!(!dropped.get());

        handle.unmount();
        executor.borrow_mut().tick();

        assert!(dropped.get(), "unmount did not cancel the spawned task");
    }

    #[test]
    fn repeated_mount_unmount_returns_effects_and_signals_to_baseline() {
        struct Probe(Rc<Cell<u32>>);

        impl Drop for Probe {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }

        let zgx_runtime = ZgxRuntime::new();
        let (hooks, _executor) = test_hooks();
        let neutral = hooks.runtime();

        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 200.);
        let baseline = zgx_runtime.effect_count();
        let dropped = Rc::new(Cell::new(0_u32));

        for _ in 0..2 {
            let probe = dropped.clone();
            let view = portable::mount::<ZgxBackend>(&neutral, zgx_runtime.clone(), move |setup| {
                // A neutral signal owned by the root subtree: its drop
                // proves owner disposal reached signal state.
                let _probe = setup.signal(Probe(probe.clone()));
                let rows = setup.signal(vec![1_u32, 2]);
                let selected = setup.signal(true);

                let keyed = ZgxBackend::keyed(
                    setup,
                    SourceLocation::new("test", 0, 0),
                    move |cx| rows.get(cx),
                    |row| *row,
                    |row, setup| ZgxBackend::text(setup, &row.to_string()),
                );

                let conditional = ZgxBackend::conditional(
                    setup,
                    SourceLocation::new("test", 0, 0),
                    move |cx| selected.get(cx),
                    move |shown, setup| ZgxBackend::text(setup, if shown { "on" } else { "off" }),
                );

                let name = setup.signal(String::from("Ada"));
                let input = ZgxBackend::text_input(
                    setup,
                    TextInputSpec {
                        id: None,
                        aria_label: Some("Name".to_owned()),
                        placeholder: "Your name".to_owned(),
                        class: None,
                        style: Style::default(),
                        location: SourceLocation::new("test", 0, 0),
                    },
                    name,
                    |_| false,
                    EventHandlers::default(),
                    (),
                );

                compose::column().children(vec![keyed, conditional, input])
            });
            let handle = ui.mount(view);

            neutral.flush();
            zgx_runtime.flush();
            assert!(zgx_runtime.effect_count() > baseline);

            handle.unmount();
            neutral.flush();
            zgx_runtime.flush();

            assert_eq!(
                zgx_runtime.effect_count(),
                baseline,
                "zgx effects leaked across unmount"
            );
        }

        assert_eq!(
            dropped.get(),
            2,
            "neutral signals inside the mounted root were not disposed"
        );
    }
}
