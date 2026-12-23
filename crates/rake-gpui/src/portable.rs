//! Experimental GPUI backend for portable views.
//!
//! The backend keeps a lightweight constructor tree and renders it into GPUI
//! elements in [`PortableRoot`]. Reactive evaluation happens in the neutral
//! `rake-reactive` runtime. Keyed rows and conditional branches retain neutral
//! owners by key/selector; removing either disposes that owner, its cleanups,
//! and its tasks. A flush scheduled without an input event notifies registered
//! portable roots through GPUI's foreground executor.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};

use ::gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, Render, Styled, Window, div, prelude::*,
};

use rake_reactive::WeakRuntime;

pub use rake_view_core::portable::{
    Align, Backend, BackendHooks, ButtonSpec, Capabilities, Capability, Children, ClickEvent,
    Color, ContainerSpec, Cursor, Cx, Direction, Display, Edges, ElementKind, EventHandlers,
    FlexWrap, InputEvent, InspectionMetadata, Justify, Key, KeyEvent, KeyEventKind, Length,
    LocalBoxFuture, Memo, Modifiers, Overflow, Owner, OwnerId, Point, PointerButton, Resource,
    ResourceStatus, Runtime, Setup, Signal, SourceLocation, Style, StyleItem, StyleProperty,
    TaskCancellation, TextAlign, UnsupportedOperation, UtilityUse, Visibility, warn_unsupported,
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

type TextCompute = Rc<RefCell<dyn FnMut(&mut Cx) -> String>>;
type ClickHandler = Rc<RefCell<dyn FnMut(ClickEvent, &mut Cx)>>;
type KeyHandler = Rc<RefCell<dyn FnMut(KeyEvent, &mut Cx)>>;
type SharedEvents = Rc<RefCell<PortableEvents>>;
type KeyedEvaluate = Rc<RefCell<dyn FnMut(&mut Cx) -> Vec<PortableView>>>;
type ConditionalEvaluate = Rc<RefCell<dyn FnMut(&mut Cx) -> PortableView>>;

/// Shared container event callbacks retained by portable view clones.
pub struct PortableEvents {
    click: Option<ClickHandler>,
    key_down: Option<KeyHandler>,
    key_up: Option<KeyHandler>,
}

fn share_events(events: EventHandlers) -> SharedEvents {
    Rc::new(RefCell::new(PortableEvents {
        click: events
            .on_click
            .map(|handler| Rc::new(RefCell::new(handler)) as ClickHandler),
        key_down: events
            .on_key_down
            .map(|handler| Rc::new(RefCell::new(handler)) as KeyHandler),
        key_up: events
            .on_key_up
            .map(|handler| Rc::new(RefCell::new(handler)) as KeyHandler),
    }))
}

/// GPUI foreground scheduling for the neutral runtime.
pub struct GpuiHooks {
    executor: ::gpui::ForegroundExecutor,
    app: ::gpui::AsyncApp,
    /// Weak, because the runtime owns these hooks.
    runtime: Rc<OnceCell<WeakRuntime>>,
    scheduled: Rc<Cell<bool>>,
    roots: Rc<RefCell<Vec<::gpui::WeakEntity<PortableRoot>>>>,
    dirty_sinks: Rc<RefCell<Vec<DirtySink>>>,
}

/// A handle used by leaves to register portable roots for async invalidation.
#[derive(Clone)]
pub struct GpuiRuntimeHandle {
    roots: Rc<RefCell<Vec<::gpui::WeakEntity<PortableRoot>>>>,
}

impl GpuiRuntimeHandle {
    /// Tracks a root entity. Dead entities are removed at the next scheduled flush.
    pub fn track_root(&self, root: &Entity<PortableRoot>) {
        self.roots.borrow_mut().push(root.downgrade());
    }
}

impl GpuiHooks {
    /// Creates hooks bound to the app foreground executor.
    pub fn new(cx: &App) -> Self {
        Self {
            executor: cx.foreground_executor().clone(),
            app: cx.to_async(),
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            roots: Rc::new(RefCell::new(Vec::new())),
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
    /// made from it to a [`PortableRoot`] or a
    /// [`DirectRoot`](crate::portable_direct::DirectRoot), for as long as the
    /// view is shown.
    pub fn runtime(self) -> Runtime {
        self.runtime_with_handle().0
    }

    /// Creates the runtime and the root-registration handle for the leaf.
    pub fn runtime_with_handle(self) -> (Runtime, GpuiRuntimeHandle) {
        let slot = self.runtime.clone();
        let roots = self.roots.clone();
        let runtime = Runtime::with_hooks(self);
        let _ = slot.set(runtime.downgrade());

        (runtime, GpuiRuntimeHandle { roots })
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
        let roots = self.roots.clone();
        let dirty_sinks = self.dirty_sinks.clone();
        let mut app = self.app.clone();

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

                roots
                    .borrow_mut()
                    .retain(|root| root.update(&mut app, |_root, cx| cx.notify()).is_ok());
            })
            .detach();
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(TaskToken(self.executor.spawn(future)))
    }
}

// `typed` above cannot recover the key through the equality closure. Use a
// simpler exact representation: type-erased cloning is unnecessary, so store a
// comparison closure over a boxed value alongside the boxed value itself.
type KeyEquals = Rc<dyn Fn(&dyn std::any::Any, &dyn std::any::Any) -> bool>;

struct RowKey {
    hash: u64,
    value: Rc<dyn std::any::Any>,
    equals: KeyEquals,
}

impl RowKey {
    fn new<K: Eq + Hash + Clone + 'static>(key: K) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();

        key.hash(&mut hasher);

        Self {
            hash: hasher.finish(),
            value: Rc::new(key),
            equals: Rc::new(|left, right| {
                left.downcast_ref::<K>()
                    .zip(right.downcast_ref::<K>())
                    .is_some_and(|(left, right)| left == right)
            }),
        }
    }
}

impl Clone for RowKey {
    fn clone(&self) -> Self {
        Self {
            hash: self.hash,
            value: self.value.clone(),
            equals: self.equals.clone(),
        }
    }
}

impl PartialEq for RowKey {
    fn eq(&self, other: &Self) -> bool {
        (self.equals)(&*self.value, &*other.value)
    }
}

impl Eq for RowKey {}

impl Hash for RowKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

struct RowEntry {
    owner: Owner,
    cx: Cx,
    view: PortableView,
}

/// The GPUI backend's view tree node.
#[derive(Clone)]
pub enum PortableView {
    /// A semantic/layout element with children.
    Container {
        /// Element description.
        spec: ContainerSpec,
        /// Child nodes in document order.
        children: Vec<PortableView>,
        /// Event handlers.
        events: SharedEvents,
    },
    /// Static text.
    Text(String),
    /// Reactively computed text.
    BoundText(TextCompute),
    /// A clickable button.
    Button {
        /// Button description.
        spec: ButtonSpec,
        /// Click handler.
        on_click: ClickHandler,
    },
    /// A keyed list retaining row owners by exact key.
    Keyed(KeyedEvaluate),
    /// A conditional/match region retaining branch owners by selector.
    Conditional(ConditionalEvaluate),
    /// An explicitly embedded GPUI-native element.
    Native(Rc<dyn Fn() -> AnyElement>),
}

/// The GPUI backend type for portable components.
pub struct GpuiBackend;

impl Backend for GpuiBackend {
    type View = PortableView;
    type NativeView = AnyElement;
    type Ambient = ();
    type Ext = ();

    const NAME: &'static str = "gpui";

    fn embed_native(native: impl Fn() -> Self::NativeView + 'static) -> Self::View {
        PortableView::Native(Rc::new(native))
    }

    fn capabilities() -> Capabilities {
        Capabilities::of(&[Capability::Inspection])
    }

    fn root(
        cx: &mut Setup<Self>,
        mut build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        build(cx)
    }

    fn container(
        _cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        PortableView::Container {
            spec,
            children,
            events: share_events(events),
        }
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        PortableView::Text(text.to_string())
    }

    fn bound_text(
        _cx: &mut Setup<Self>,
        _location: SourceLocation,
        compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        PortableView::BoundText(Rc::new(RefCell::new(compute)))
    }

    fn button(
        _cx: &mut Setup<Self>,
        spec: ButtonSpec,
        on_click: impl FnMut(ClickEvent, &mut Cx) + 'static,
        _ext: Self::Ext,
    ) -> Self::View {
        PortableView::Button {
            spec,
            on_click: Rc::new(RefCell::new(on_click)),
        }
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: Clone + 'static,
        K: Eq + Hash + Clone + 'static,
    {
        let parent = cx.cx().clone();
        let mut entries: HashMap<RowKey, RowEntry> = HashMap::new();

        let evaluate = move |ncx: &mut Cx| {
            let values = items(ncx);
            let mut keys = Vec::with_capacity(values.len());
            let mut rows = Vec::with_capacity(values.len());

            for value in values {
                let key = RowKey::new(key(&value));

                if keys.contains(&key) {
                    panic!("duplicate portable key");
                }

                if !entries.contains_key(&key) {
                    let child_cx = parent.child();
                    let owner = child_cx.owner();
                    let mut setup = Setup::<GpuiBackend>::new(child_cx.clone(), ());
                    let view = row(value, &mut setup);

                    entries.insert(
                        key.clone(),
                        RowEntry {
                            owner,
                            cx: child_cx,
                            view,
                        },
                    );
                }

                rows.push(entries.get(&key).expect("inserted row").view.clone());
                keys.push(key);
            }

            let removed = entries
                .keys()
                .filter(|key| !keys.contains(key))
                .cloned()
                .collect::<Vec<_>>();

            for key in removed {
                if let Some((_, entry)) = entries.remove_entry(&key) {
                    entry.owner.dispose(&entry.cx);
                }
            }

            rows
        };

        PortableView::Keyed(Rc::new(RefCell::new(evaluate)))
    }

    fn conditional<K>(
        cx: &mut Setup<Self>,
        _location: SourceLocation,
        mut select: impl FnMut(&mut Cx) -> K + 'static,
        mut branch: impl FnMut(K, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        K: PartialEq + Clone + 'static,
    {
        let parent = cx.cx().clone();
        let mut current: Option<(K, Owner, Cx, PortableView)> = None;

        let evaluate = move |ncx: &mut Cx| {
            let selected = select(ncx);

            if current
                .as_ref()
                .is_some_and(|(key, _, _, _)| *key == selected)
            {
                return current.as_ref().expect("checked").3.clone();
            }

            if let Some((_, owner, cx, _)) = current.take() {
                owner.dispose(&cx);
            }

            let child_cx = parent.child();
            let owner = child_cx.owner();
            let mut setup = Setup::<GpuiBackend>::new(child_cx.clone(), ());
            let view = branch(selected.clone(), &mut setup);

            current = Some((selected, owner, child_cx, view.clone()));

            view
        };

        PortableView::Conditional(Rc::new(RefCell::new(evaluate)))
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

fn color(color: rake_view_core::portable::Color) -> ::gpui::Hsla {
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

fn apply_edges(mut element: Div, edges: rake_view_core::portable::Edges, margin: bool) -> Div {
    let apply = |element: Div, length: Length, top: bool, right: bool, bottom: bool, left: bool| {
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
    };

    if let Some(length) = edges.top {
        element = apply(element, length, true, false, false, false);
    }

    if let Some(length) = edges.right {
        element = apply(element, length, false, true, false, false);
    }

    if let Some(length) = edges.bottom {
        element = apply(element, length, false, false, true, false);
    }

    if let Some(length) = edges.left {
        element = apply(element, length, false, false, false, true);
    }

    element
}

fn apply_border(mut element: Div, edges: rake_view_core::portable::Edges) -> Div {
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

pub(crate) fn apply_style(mut element: Div, style: &Style, theme: &rake_theme::Theme) -> Div {
    for item in &style.items {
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
            StyleProperty::Cursor(Cursor::Default) => element,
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

pub(crate) fn portable_click(event: &::gpui::ClickEvent) -> ClickEvent {
    let modifiers = event.modifiers();
    let position = event.position();

    ClickEvent {
        modifiers: rake_view_core::portable::Modifiers {
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
            meta: modifiers.platform,
        },
        position: rake_view_core::portable::Point {
            x: position.x.as_f32(),
            y: position.y.as_f32(),
        },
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

    let modifiers = keystroke.modifiers;

    KeyEvent {
        kind,
        key,
        modifiers: rake_view_core::portable::Modifiers {
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
            meta: modifiers.platform,
        },
        text: keystroke.key_char.clone(),
        repeat,
    }
}

fn run_key(handler: &KeyHandler, event: KeyEvent, root: &Entity<PortableRoot>, app: &mut App) {
    let runtime = root.read(&*app).runtime.clone();
    let mut ncx = runtime.root_cx();

    (handler.borrow_mut())(event, &mut ncx);
    runtime.flush();
    root.update(&mut *app, |_root, cx| cx.notify());
}

fn attach_events(
    element: Div,
    events: &SharedEvents,
    root: &Entity<PortableRoot>,
    fallback_id: &str,
) -> AnyElement {
    let has_events = {
        let events = events.borrow();

        events.click.is_some() || events.key_down.is_some() || events.key_up.is_some()
    };

    if !has_events {
        return element.into_any_element();
    }

    let mut element = element.id(::gpui::ElementId::Name(fallback_id.to_owned().into()));

    let (click, down, up) = {
        let events = events.borrow();

        (
            events.click.clone(),
            events.key_down.clone(),
            events.key_up.clone(),
        )
    };

    if let Some(handler) = click {
        let root = root.clone();

        element = element.on_click(move |event, _window, app| {
            let runtime = root.read(&*app).runtime.clone();
            let mut ncx = runtime.root_cx();

            (handler.borrow_mut())(portable_click(event), &mut ncx);
            runtime.flush();
            root.update(&mut *app, |_root, cx| cx.notify());
        });
    }

    if let Some(handler) = down {
        let root = root.clone();

        element = element.on_key_down(move |event, _window, app| {
            run_key(
                &handler,
                portable_key(KeyEventKind::Down, &event.keystroke, event.is_held),
                &root,
                app,
            );
        });
    }

    if let Some(handler) = up {
        let root = root.clone();

        element = element.on_key_up(move |event, _window, app| {
            run_key(
                &handler,
                portable_key(KeyEventKind::Up, &event.keystroke, false),
                &root,
                app,
            );
        });
    }

    element.into_any_element()
}

fn render_node(
    node: &PortableView,
    ncx: &Cx,
    root: &Entity<PortableRoot>,
    _cx: &mut Context<PortableRoot>,
    theme: &rake_theme::Theme,
) -> AnyElement {
    match node {
        PortableView::Container {
            spec,
            children,
            events,
        } => {
            if spec.kind == Some(ElementKind::LineBreak) {
                return div().child("\n").into_any_element();
            }

            let mut element = div().flex();

            match spec.base_direction() {
                Direction::Row => element = element.flex_row(),
                Direction::Column => element = element.flex_col(),
                _ => {}
            }

            if spec.kind == Some(ElementKind::Strong) {
                element = element.font_weight(::gpui::FontWeight::BOLD);
            }

            if spec.kind == Some(ElementKind::Emphasis) {
                element = element.italic();
            }

            element = apply_style(element, &spec.style, theme);

            for child in children {
                element = element.child(render_node(child, ncx, root, _cx, theme));
            }

            let fallback = spec.id.clone().unwrap_or_else(|| spec.location.display());

            attach_events(element, events, root, &fallback)
        }
        PortableView::Text(text) => div().child(text.clone()).into_any_element(),
        PortableView::BoundText(compute) => {
            let ncx = &mut ncx.clone();
            let text = (compute.borrow_mut())(ncx);

            div().child(text).into_any_element()
        }
        PortableView::Button { spec, on_click } => {
            let handler = on_click.clone();
            let root = root.clone();
            let id = spec.id.clone().unwrap_or_else(|| spec.label.clone());
            let mut element = div().child(spec.label.clone()).cursor_pointer();

            element = apply_style(element, &spec.style, theme);

            element
                .id(::gpui::ElementId::Name(id.into()))
                .on_click(move |event, _window, app| {
                    let runtime = root.read(&*app).runtime.clone();
                    let mut ncx = runtime.root_cx();

                    (handler.borrow_mut())(portable_click(event), &mut ncx);
                    runtime.flush();
                    root.update(&mut *app, |_root, cx| cx.notify());
                })
                .into_any_element()
        }
        PortableView::Keyed(evaluate) => {
            let ncx = &mut ncx.clone();
            let rows = (evaluate.borrow_mut())(ncx);
            let mut element = div().flex().flex_col();

            for child in &rows {
                element = element.child(render_node(child, ncx, root, _cx, theme));
            }

            element.into_any_element()
        }
        PortableView::Conditional(evaluate) => {
            let ncx = &mut ncx.clone();
            let child = (evaluate.borrow_mut())(ncx);

            render_node(&child, ncx, root, _cx, theme)
        }
        PortableView::Native(native) => native(),
    }
}

/// A GPUI entity rendering a portable view tree.
pub struct PortableRoot {
    runtime: Runtime,
    ncx: Cx,
    view: PortableView,
    #[cfg(test)]
    render_count: usize,
}

impl PortableRoot {
    /// Creates a root from a runtime and an already-constructed portable tree.
    pub fn new(runtime: Runtime, view: PortableView) -> Self {
        let ncx = runtime.root_cx();

        Self {
            runtime,
            ncx,
            view,
            #[cfg(test)]
            render_count: 0,
        }
    }

    /// The neutral runtime driving this tree.
    pub fn runtime(&self) -> Runtime {
        self.runtime.clone()
    }

    /// Returns portable inspection metadata for this constructor tree.
    pub fn inspection_metadata(&self) -> InspectionMetadata {
        let mut unsupported = Vec::new();

        collect_unsupported(&self.view, &mut unsupported);

        InspectionMetadata {
            backend: "gpui".into(),
            capabilities: vec![Capability::Inspection.name().into()],
            unsupported_operations: unsupported,
        }
    }
}

fn collect_unsupported(view: &PortableView, output: &mut Vec<UnsupportedOperation>) {
    match view {
        PortableView::Container { spec, children, .. } => {
            for item in &spec.style.items {
                if matches!(
                    item.property,
                    StyleProperty::SelectedTextColor(_)
                        | StyleProperty::Shadow
                        | StyleProperty::Unsupported(_)
                ) {
                    output.push(UnsupportedOperation {
                        backend: "gpui".into(),
                        item: item.name(),
                        location: item.location.clone(),
                    });
                }
            }

            for child in children {
                collect_unsupported(child, output);
            }
        }
        PortableView::Button { spec, .. } => {
            for item in &spec.style.items {
                if matches!(
                    item.property,
                    StyleProperty::SelectedTextColor(_)
                        | StyleProperty::Shadow
                        | StyleProperty::Unsupported(_)
                ) {
                    output.push(UnsupportedOperation {
                        backend: "gpui".into(),
                        item: item.name(),
                        location: item.location.clone(),
                    });
                }
            }
        }
        _ => {}
    }
}

impl Render for PortableRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.render_count += 1;
        }

        let root = cx.entity();
        let ncx = self.ncx.clone();
        let theme = rake_theme::resolve(&ncx);

        render_node(&self.view, &ncx, &root, cx, &theme)
    }
}

/// GPUI adapter for the renderer-neutral `rake-theme` tokens.
///
/// `install` stores the resolved [`rake_theme::Theme`] as a neutral signal on
/// the runtime root and tracks the window appearance so
/// [`rake_theme::ModePreference::System`] follows light/dark switches. The
/// portable renderer resolves theme-token styles from that signal on every
/// render; replacing the signal schedules a flush that re-renders roots.
pub mod theme {
    use ::gpui::{App, Global, Window, WindowAppearance};

    use super::{Runtime, Signal};

    pub use rake_theme::{ModePreference, Theme};

    struct Selection {
        preference: ModePreference,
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

            let theme =
                Theme::for_preference(selection.preference, system_dark(selection.appearance));

            (selection.signal, selection.runtime.clone(), theme)
        };

        let ncx = runtime.root_cx();

        signal.set_if_changed(&ncx, theme);
    }

    /// Installs the neutral theme for `runtime` and tracks `window`'s
    /// appearance. Returns the theme signal for manual overrides via
    /// [`Signal::set_if_changed`].
    ///
    /// The application theme keeps `runtime` alive until another install
    /// replaces it.
    pub fn install(
        cx: &mut App,
        window: &mut Window,
        runtime: Runtime,
        preference: ModePreference,
    ) -> Signal<Theme> {
        let appearance = window.appearance();
        let theme = Theme::for_preference(preference, system_dark(appearance));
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
}

#[cfg(test)]
mod tests {
    use super::*;
    // The sibling `portable::gpui` module would otherwise shadow the crate.
    use ::gpui;
    use std::cell::Cell;

    #[gpui::test]
    fn theme_replacement_renders_registered_root(cx: &mut ::gpui::TestAppContext) {
        let (runtime, handle) = cx.update(|app| GpuiHooks::new(app).runtime_with_handle());
        let mut ncx = runtime.root_cx();
        let theme = rake_theme::install(&mut ncx, rake_theme::Theme::light());
        let location = SourceLocation::default();

        let style = Style::from_utilities(&[
            UtilityUse::new("bg-surface", location.clone()),
            UtilityUse::new("text-ink", location.clone()),
            UtilityUse::new("border-line", location.clone()),
            UtilityUse::new("rounded-control", location.clone()),
            UtilityUse::new("text-body", location),
        ]);

        let mut setup = Setup::<GpuiBackend>::new(ncx, ());

        let view = GpuiBackend::container(
            &mut setup,
            ContainerSpec {
                style,
                ..ContainerSpec::default()
            },
            vec![],
            EventHandlers::default(),
            (),
        );

        let root_runtime = runtime.clone();
        let (root, cx) = cx.add_window_view(move |_, _| PortableRoot::new(root_runtime, view));

        handle.track_root(&root);
        cx.run_until_parked();

        let before = cx.read(|cx| root.read(cx).render_count);
        let ncx = runtime.root_cx();

        theme.set_if_changed(&ncx, rake_theme::Theme::dark());
        cx.run_until_parked();

        assert!(
            cx.read(|cx| root.read(cx).render_count) > before,
            "theme replacement did not re-render the registered portable root"
        );
    }

    #[gpui::test]
    fn spawned_signal_write_renders_registered_root(cx: &mut ::gpui::TestAppContext) {
        let (runtime, handle) = cx.update(|app| GpuiHooks::new(app).runtime_with_handle());
        let mut ncx = runtime.root_cx();
        let value = ncx.signal(0_u32);

        ncx.effect(move |cx| {
            let _ = value.get(cx);
        });

        let mut setup = Setup::<GpuiBackend>::new(ncx.clone(), ());
        let text = value;

        let view =
            GpuiBackend::bound_text(&mut setup, SourceLocation::new("test", 0, 0), move |cx| {
                text.get(cx).to_string()
            });

        let root_runtime = runtime.clone();
        let (root, cx) = cx.add_window_view(move |_, _| PortableRoot::new(root_runtime, view));

        handle.track_root(&root);
        cx.run_until_parked();

        let before = cx.read(|cx| root.read(cx).render_count);
        let task_cx = ncx.clone();

        ncx.spawn(async move {
            value.set(&task_cx, 1);
        });
        cx.run_until_parked();

        assert!(
            cx.read(|cx| root.read(cx).render_count) > before,
            "registered portable root did not re-render after a spawned signal write"
        );
    }

    #[test]
    fn keyed_rows_retain_owners_by_key_and_dispose_removed_rows() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let mut setup = Setup::<GpuiBackend>::new(root.clone(), ());
        let rows = setup.signal(vec![1_u32, 2, 3]);
        let constructed = Rc::new(Cell::new(0_u32));
        let disposed = Rc::new(Cell::new(0_u32));
        let row_constructed = constructed.clone();
        let row_disposed = disposed.clone();

        let view = GpuiBackend::keyed(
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

                GpuiBackend::text(setup, &row.to_string())
            },
        );

        let PortableView::Keyed(evaluate) = view else {
            panic!("expected keyed view");
        };

        let mut cx = root.clone();

        assert_eq!((evaluate.borrow_mut())(&mut cx).len(), 3);
        assert_eq!(constructed.get(), 3);

        rows.set(&cx, vec![3, 2, 1]);
        assert_eq!((evaluate.borrow_mut())(&mut cx).len(), 3);
        assert_eq!(constructed.get(), 3);
        assert_eq!(disposed.get(), 0);

        rows.set(&cx, vec![3]);
        assert_eq!((evaluate.borrow_mut())(&mut cx).len(), 1);
        assert_eq!(constructed.get(), 3);
        assert_eq!(disposed.get(), 2);

        rows.set(&cx, vec![3, 4]);
        assert_eq!((evaluate.borrow_mut())(&mut cx).len(), 2);
        assert_eq!(constructed.get(), 4);
    }

    #[test]
    fn conditional_branches_retain_and_dispose_owners_by_selector() {
        let runtime = Runtime::new();
        let root = runtime.root_cx();
        let mut setup = Setup::<GpuiBackend>::new(root.clone(), ());
        let shown = setup.signal(true);
        let constructed = Rc::new(Cell::new(0_u32));
        let disposed = Rc::new(Cell::new(0_u32));
        let branch_constructed = constructed.clone();
        let branch_disposed = disposed.clone();

        let view = GpuiBackend::conditional(
            &mut setup,
            SourceLocation::new("test", 0, 0),
            move |cx| shown.get(cx),
            move |selected, setup| {
                branch_constructed.set(branch_constructed.get() + 1);
                let disposed = branch_disposed.clone();

                setup
                    .cx()
                    .on_cleanup(move || disposed.set(disposed.get() + 1));

                GpuiBackend::text(setup, if selected { "shown" } else { "hidden" })
            },
        );

        let PortableView::Conditional(evaluate) = view else {
            panic!("expected conditional view");
        };

        let mut cx = root.clone();

        let _ = (evaluate.borrow_mut())(&mut cx);
        let _ = (evaluate.borrow_mut())(&mut cx);

        assert_eq!(constructed.get(), 1);

        shown.set(&cx, false);
        let _ = (evaluate.borrow_mut())(&mut cx);

        assert_eq!(constructed.get(), 2);
        assert_eq!(disposed.get(), 1);

        shown.set(&cx, true);
        let _ = (evaluate.borrow_mut())(&mut cx);

        assert_eq!(constructed.get(), 3);
        assert_eq!(disposed.get(), 2);
    }
}
