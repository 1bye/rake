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
use std::rc::Rc;

use rake_reactive::{BackendHooks, Cx, LocalBoxFuture, Owner, Runtime, TaskCancellation};
use rake_view_core::portable::{
    Align, Backend, ButtonSpec, Capabilities, ClickEvent, ContainerSpec, Cursor, Direction,
    Display, ElementKind, EventHandlers, FlexWrap, Length, Overflow, Setup, SourceLocation, Style,
    StyleProperty, TextAlign, ThemeColor, ThemeRadius, ThemeText, Visibility, warn_unsupported,
};

pub use rake_view_core::portable;
pub use rake_view_core::portable::{Backend as PortableBackend, Setup as PortableSetup};
use zgx::compose::{self, View};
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

/// zgx task-runner scheduling for the neutral runtime.
pub struct ZgxHooks {
    runtime: Rc<OnceCell<Runtime>>,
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

    /// Creates the neutral runtime driven by these hooks.
    pub fn runtime(self) -> Runtime {
        let slot = self.runtime.clone();
        let runtime = Runtime::with_hooks(self);
        let _ = slot.set(runtime.clone());

        runtime
    }
}

#[expect(
    dead_code,
    reason = "the guard is held purely for cancel-on-drop ownership"
)]
struct Token(zgx_desktop::ScopedTask);

impl TaskCancellation for Token {}

impl BackendHooks for ZgxHooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = self.runtime.clone();
        let scheduled = self.scheduled.clone();

        self.spawner.spawn(Box::pin(async move {
            scheduled.set(false);

            if let Some(runtime) = runtime.get() {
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

fn unsupported(item: &StyleProperty, style_item: &rake_view_core::portable::StyleItem) {
    let name = style_item.utility.clone().unwrap_or_else(|| item.name());

    warn_unsupported("zgx", &name, &style_item.location);
}

fn with_length(
    view: View,
    length: Length,
    item: &rake_view_core::portable::StyleItem,
    apply: impl FnOnce(View, f32) -> View,
) -> View {
    match logical_px(length) {
        Some(value) => apply(view, value),
        None => {
            unsupported(&item.property, item);
            view
        }
    }
}

#[derive(Clone, Copy)]
enum ThemedProp {
    Background(ThemeColor),
    Foreground(ThemeColor),
    BorderColor(ThemeColor),
    Radius(ThemeRadius),
    Text(ThemeText),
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

fn themed_view(view: View, theme: &rake_theme::Theme, prop: ThemedProp) -> View {
    match prop {
        ThemedProp::Background(role) => view.bg(zgx_color(theme.color(role))),
        ThemedProp::Foreground(role) => view.text_color(zgx_color(theme.color(role))),
        ThemedProp::BorderColor(role) => view.border_color(zgx_color(theme.color(role))),
        ThemedProp::Radius(role) => view.rounded(theme.radius(role)),
        ThemedProp::Text(role) => {
            let text = theme.text_style(role);

            view.text_size(text.size)
                .line_height(text.line_height)
                .font_weight(text.weight)
        }
    }
}

fn themed_styles(theme: &rake_theme::Theme, props: &[ThemedProp]) -> zgx::style::Styles {
    let mut styles = zgx::style::Styles::new();

    for prop in props {
        styles = match *prop {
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
        };
    }

    styles
}

fn apply_zgx_style(cx: &mut Cx, zgx: &ZgxRuntime, mut view: View, style: &Style) -> View {
    let mut themed = Vec::new();

    for item in &style.items {
        view = match &item.property {
            StyleProperty::Display(Display::Flex) => view.flex(),
            StyleProperty::Display(Display::Grid) => view.grid(),
            StyleProperty::Display(Display::None) => view.hidden(),
            StyleProperty::Display(Display::Block) => view,
            StyleProperty::FlexDirection(Direction::RowReverse) => view.flex_row_reverse(),
            StyleProperty::FlexDirection(Direction::ColumnReverse) => view.flex_col_reverse(),
            StyleProperty::FlexDirection(_) => view,
            StyleProperty::FlexWrap(FlexWrap::Wrap) => view.flex_wrap(),
            StyleProperty::FlexWrap(FlexWrap::WrapReverse) => view.flex_wrap_reverse(),
            StyleProperty::FlexWrap(FlexWrap::NoWrap) => view.flex_nowrap(),
            StyleProperty::FlexGrow(value) => view.flex_grow(*value),
            StyleProperty::FlexShrink(value) => view.flex_shrink(*value),
            StyleProperty::FlexBasis(length) => {
                with_length(view, *length, item, |view, value| view.flex_basis(value))
            }
            StyleProperty::AlignSelf(Align::Start) => view.align_self(zgx::scene::Align::Start),
            StyleProperty::AlignSelf(Align::Center) => view.align_self(zgx::scene::Align::Center),
            StyleProperty::AlignSelf(Align::End) => view.align_self(zgx::scene::Align::End),
            StyleProperty::AlignSelf(Align::Stretch) => view.align_self(zgx::scene::Align::Stretch),
            StyleProperty::AlignSelf(_) => view,
            StyleProperty::AlignItems(_)
            | StyleProperty::Justify(_)
            | StyleProperty::Flex { .. } => {
                unsupported(&item.property, item);
                view
            }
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
                Length::Fraction(value) => view.w_percent(*value).h_percent(*value),
                _ => with_length(view, *length, item, |view, value| view.w(value).h(value)),
            },
            StyleProperty::Width(length) => match length {
                Length::Fraction(value) => view.w_percent(*value),
                _ => with_length(view, *length, item, |view, value| view.w(value)),
            },
            StyleProperty::Height(length) => match length {
                Length::Fraction(value) => view.h_percent(*value),
                _ => with_length(view, *length, item, |view, value| view.h(value)),
            },
            StyleProperty::MinWidth(length) => {
                with_length(view, *length, item, |view, value| view.min_w(value))
            }
            StyleProperty::MaxWidth(length) => {
                with_length(view, *length, item, |view, value| view.max_w(value))
            }
            StyleProperty::MinHeight(length) => {
                with_length(view, *length, item, |view, value| view.min_h(value))
            }
            StyleProperty::MaxHeight(length) => {
                with_length(view, *length, item, |view, value| view.max_h(value))
            }
            StyleProperty::Padding(edges) => {
                for (edge, apply) in [
                    (edges.top, View::pt as fn(View, f32) -> View),
                    (edges.right, View::pr as fn(View, f32) -> View),
                    (edges.bottom, View::pb as fn(View, f32) -> View),
                    (edges.left, View::pl as fn(View, f32) -> View),
                ] {
                    if let Some(edge) = edge {
                        view = with_length(view, edge, item, apply);
                    }
                }
                view
            }
            StyleProperty::Margin(edges) => {
                for (edge, apply) in [
                    (edges.top, View::mt as fn(View, f32) -> View),
                    (edges.right, View::mr as fn(View, f32) -> View),
                    (edges.bottom, View::mb as fn(View, f32) -> View),
                    (edges.left, View::ml as fn(View, f32) -> View),
                ] {
                    if let Some(edge) = edge {
                        view = with_length(view, edge, item, apply);
                    }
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
                unsupported(&item.property, item);
                view
            }
            StyleProperty::Visibility(Visibility::Hidden) => view.invisible(),
            StyleProperty::Visibility(Visibility::Visible) => view.visible(),
            StyleProperty::Background(value) => view.bg(zgx_color(*value)),
            StyleProperty::Foreground(value) => view.text_color(zgx_color(*value)),
            StyleProperty::BorderColor(value) => view.border_color(zgx_color(*value)),
            StyleProperty::BorderWidth(edges) => {
                let uniform = [edges.top, edges.right, edges.bottom, edges.left]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();

                if uniform.len() == 4 && uniform.iter().all(|value| *value == uniform[0]) {
                    with_length(view, uniform[0], item, |view, value| view.border(value))
                } else {
                    unsupported(&item.property, item);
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
            StyleProperty::SelectedTextColor(_)
            | StyleProperty::Shadow
            | StyleProperty::Unsupported(_) => {
                unsupported(&item.property, item);
                view
            }
        };
    }

    if !themed.is_empty() {
        view = match theme_signal(cx, zgx) {
            Some(ZgxThemeSignal(signal)) => {
                let props = themed;

                view.reactive_style(move || themed_styles(&signal.get(), &props))
            }
            None => themed.iter().fold(view, |view, prop| {
                themed_view(view, &rake_theme::resolve(cx), *prop)
            }),
        };
    }

    view
}

/// The zgx backend type for portable components.
pub struct ZgxBackend;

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
        Capabilities::EMPTY
    }

    fn root(
        cx: &mut Setup<Self>,
        mut build: impl FnMut(&mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View {
        // Eager backends run the deferred view construction synchronously
        // inside `root`. `Setup::scope` hosts `instantiate` without a
        // construction pass, so the markup pass opens its own sweeping setup
        // here to keep scoped-child disposal working.
        let mut setup = Setup::new(cx.cx().clone(), cx.ambient().clone());

        build(&mut setup)
    }

    fn container(
        cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
        events: EventHandlers,
        _ext: Self::Ext,
    ) -> Self::View {
        let mut view = match spec.direction {
            Some(Direction::Row) => compose::row(),
            Some(Direction::Overlay) => compose::overlay(),
            Some(Direction::RowReverse) => compose::row().flex_row_reverse(),
            Some(Direction::ColumnReverse) => compose::column().flex_col_reverse(),
            Some(Direction::Column) | None => compose::column(),
        };

        if !events.is_empty() {
            warn_unsupported("zgx", "container-events", &spec.location);
        }
        if spec.kind == Some(ElementKind::Strong) {
            view = view.font_bold();
        }
        if spec.kind == Some(ElementKind::Emphasis) {
            view = view.italic(true);
        }
        if spec.kind == Some(ElementKind::LineBreak) {
            return compose::text("\n");
        }

        let zgx = cx.ambient().clone();

        apply_zgx_style(cx.cx(), &zgx, view, &spec.style).children(children)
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

        cx.cx().effect(move |cx| {
            writer.set(compute(cx));
        });

        cx.cx().runtime().flush();

        compose::text_signal(move || out.get())
    }

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        mut on_click: impl FnMut(ClickEvent, &mut Cx) + 'static,
        _ext: Self::Ext,
    ) -> Self::View {
        let runtime = cx.cx().runtime();
        let ncx = cx.cx().clone();
        let mut view = compose::button()
            .child(compose::text(spec.label.clone()))
            .on_click(move || {
                let mut ncx = ncx.clone();

                on_click(
                    ClickEvent {
                        modifiers: Default::default(),
                        position: Default::default(),
                        button: rake_view_core::portable::PointerButton::Primary,
                    },
                    &mut ncx,
                );
                runtime.flush();
            });

        let zgx = cx.ambient().clone();

        view = apply_zgx_style(cx.cx(), &zgx, view, &spec.style);

        if let Some(label) = spec.aria_label.or(spec.id) {
            view = view.accessible_label(label);
        }

        view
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
        let zgx = cx.ambient().clone();
        let keys_signal = zgx.signal(Vec::<K>::new());
        let values: Rc<RefCell<HashMap<K, T>>> = Rc::new(RefCell::new(HashMap::new()));
        let writer_values = values.clone();
        let writer_keys = keys_signal.clone();
        let key = Rc::new(key);
        let owners: Rc<RefCell<HashMap<K, (Owner, Cx)>>> = Rc::new(RefCell::new(HashMap::new()));
        let writer_owners = owners.clone();

        {
            let key = key.clone();
            cx.cx().effect(move |cx| {
                let mut keys = Vec::new();
                let mut map = HashMap::new();

                for value in items(cx) {
                    keys.push(key(&value));
                    map.insert(key(&value), value);
                }

                let removed = writer_owners
                    .borrow()
                    .keys()
                    .filter(|owner_key| !keys.contains(owner_key))
                    .cloned()
                    .collect::<Vec<_>>();

                for owner_key in removed {
                    if let Some((owner, owner_cx)) = writer_owners.borrow_mut().remove(&owner_key) {
                        owner.dispose(&owner_cx);
                    }
                }

                *writer_values.borrow_mut() = map;
                writer_keys.set(keys);
            });
        }

        cx.cx().runtime().flush();

        let row_values = values.clone();
        let row_owners = owners.clone();
        let row_cx = cx.cx().clone();
        let row_ambient = cx.ambient().clone();

        compose::keyed(
            move || keys_signal.get(),
            move |keyed, zgx_cx| {
                let _ = zgx_cx;
                let value = row_values.borrow().get(&keyed).cloned();

                match value {
                    Some(value) => {
                        if !row_owners.borrow().contains_key(&keyed) {
                            let child_cx = row_cx.child();
                            let owner = child_cx.owner();

                            row_owners
                                .borrow_mut()
                                .insert(keyed.clone(), (owner, child_cx));
                        }

                        let child_cx = row_owners
                            .borrow()
                            .get(&keyed)
                            .map(|(_, child_cx)| child_cx.clone())
                            .expect("inserted keyed row owner");
                        let mut setup = Setup::<ZgxBackend>::new(child_cx, row_ambient.clone());

                        row(value, &mut setup)
                    }
                    None => compose::text(""),
                }
            },
        )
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
        let zgx = cx.ambient().clone();
        let selected_signal = zgx.signal(Vec::<u64>::new());
        let selected_value: Rc<RefCell<Option<K>>> = Rc::new(RefCell::new(None));
        let generation = Rc::new(Cell::new(0_u64));
        let writer_selected = selected_signal.clone();
        let writer_value = selected_value.clone();
        let writer_generation = generation.clone();

        cx.cx().effect(move |cx| {
            let selected = select(cx);
            let changed = writer_value.borrow().as_ref() != Some(&selected);
            *writer_value.borrow_mut() = Some(selected);

            if changed {
                writer_generation.set(writer_generation.get() + 1);
                writer_selected.set(vec![writer_generation.get()]);
            }
        });

        cx.cx().runtime().flush();

        let row_value = selected_value.clone();
        let row_owner: Rc<RefCell<Option<(Owner, Cx)>>> = Rc::new(RefCell::new(None));
        let row_cx = cx.cx().clone();
        let row_ambient = cx.ambient().clone();

        compose::keyed(
            move || selected_signal.get(),
            move |_generation, _zgx_cx| {
                let Some(selected) = row_value.borrow().clone() else {
                    return compose::text("");
                };
                if let Some((owner, owner_cx)) = row_owner.borrow_mut().take() {
                    owner.dispose(&owner_cx);
                }

                let child_cx = row_cx.child();
                let owner = child_cx.owner();
                let mut setup = Setup::<ZgxBackend>::new(child_cx.clone(), row_ambient.clone());
                *row_owner.borrow_mut() = Some((owner, child_cx));

                branch(selected, &mut setup)
            },
        )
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
}
