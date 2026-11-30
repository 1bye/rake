//! Experimental GPUI backend for the Phase 1 portable view spike.
//!
//! The backend builds a lightweight data tree ([`PortableView`]) and renders
//! it into GPUI elements inside a [`PortableRoot`] entity. Reactive evaluation
//! happens in the neutral `rake-reactive` runtime; event handlers flush the
//! runtime and notify the root entity. Keyed rows are rebuilt per render in
//! item order in this spike — retention-by-key is implemented on the zgx
//! backend, and unifying row retention is Phase 2 scope. Async-driven
//! invalidation without an event is a documented spike limitation.

use std::cell::{Cell, OnceCell, RefCell};
use std::hash::Hash;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Div, Entity, IntoElement, Render, Styled, Window, div, prelude::*,
};

use rake_reactive::{BackendHooks, Cx, LocalBoxFuture, Runtime, TaskCancellation};
use rake_view_core::portable::{Backend, ButtonSpec, ContainerSpec, Direction, Setup};

pub use rake_view_core::portable;
pub use rake_view_core::portable::{Backend as PortableBackend, Setup as PortableSetup};

/// GPUI foreground scheduling for the neutral runtime.
pub struct GpuiHooks {
    executor: gpui::ForegroundExecutor,
    runtime: Rc<OnceCell<Runtime>>,
    scheduled: Rc<Cell<bool>>,
}

impl GpuiHooks {
    /// Creates hooks bound to the app foreground executor.
    pub fn new(cx: &App) -> Self {
        Self {
            executor: cx.foreground_executor().clone(),
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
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
    reason = "the token is held purely for cancel-on-drop semantics"
)]
struct TaskToken(gpui::Task<()>);

impl TaskCancellation for TaskToken {}

impl BackendHooks for GpuiHooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = self.runtime.clone();
        let scheduled = self.scheduled.clone();

        self.executor
            .spawn(async move {
                scheduled.set(false);

                if let Some(runtime) = runtime.get() {
                    runtime.flush();
                }
            })
            .detach();
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        Box::new(TaskToken(self.executor.spawn(future)))
    }
}

type TextCompute = Rc<RefCell<dyn FnMut(&mut Cx) -> String>>;
type ClickHandler = Rc<RefCell<dyn FnMut(&mut Cx)>>;
type KeyedRows = Rc<RefCell<dyn FnMut(&mut Cx) -> Vec<(u64, PortableView)>>>;

/// The GPUI backend's view tree node.
pub enum PortableView {
    /// A layout container with children.
    Container {
        /// Container description.
        spec: ContainerSpec,
        /// Child nodes in document order.
        children: Vec<PortableView>,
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
    /// A keyed list re-evaluated in item order per render.
    Keyed(KeyedRows),
}

/// The GPUI backend type for portable components.
pub struct GpuiBackend;

impl Backend for GpuiBackend {
    type View = PortableView;

    fn container(
        _cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
    ) -> Self::View {
        PortableView::Container { spec, children }
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        PortableView::Text(text.to_string())
    }

    fn bound_text(
        _cx: &mut Setup<Self>,
        compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
        PortableView::BoundText(Rc::new(RefCell::new(compute)))
    }

    fn button(
        _cx: &mut Setup<Self>,
        spec: ButtonSpec,
        on_click: impl FnMut(&mut Cx) + 'static,
    ) -> Self::View {
        PortableView::Button {
            spec,
            on_click: Rc::new(RefCell::new(on_click)),
        }
    }

    fn keyed<T, K>(
        cx: &mut Setup<Self>,
        mut items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        mut row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
    ) -> Self::View
    where
        T: Clone + 'static,
        K: Eq + Hash + Clone + 'static,
    {
        let setup = cx.cx().clone();

        let evaluate = Rc::new(RefCell::new(move |ncx: &mut Cx| {
            use std::collections::hash_map::DefaultHasher;
            use std::hash::Hasher;

            let _ = &setup;
            let mut rows = Vec::new();

            for value in items(ncx) {
                let key = key(&value);
                let mut hasher = DefaultHasher::new();

                key.hash(&mut hasher);
                let hash = hasher.finish();
                let mut row_setup = Setup::<GpuiBackend>::new(ncx.clone());

                rows.push((hash, row(value, &mut row_setup)));
            }

            rows
        }));

        PortableView::Keyed(evaluate)
    }
}

fn apply_container_style(mut element: Div, spec: &ContainerSpec) -> Div {
    element = element.flex();

    match spec.direction {
        Some(Direction::Row) => element = element.flex_row(),
        Some(Direction::Column) | None => element = element.flex_col(),
        Some(Direction::Overlay) => {}
    }

    if let Some(classes) = &spec.class {
        for class in classes.split_whitespace() {
            element = match class {
                "gap-1" => element.gap_1(),
                "gap-2" => element.gap_2(),
                "gap-4" => element.gap_4(),
                "p-2" => element.p_2(),
                "p-4" => element.p_4(),
                _ => element,
            };
        }
    }

    element
}

fn render_node(
    node: &PortableView,
    ncx: &Cx,
    root: &Entity<PortableRoot>,
    _cx: &mut Context<PortableRoot>,
) -> AnyElement {
    match node {
        PortableView::Container { spec, children } => {
            let mut element = apply_container_style(div(), spec);

            for child in children {
                element = element.child(render_node(child, ncx, root, _cx));
            }

            element.into_any_element()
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

            div()
                .id(gpui::ElementId::Name(id.into()))
                .child(spec.label.clone())
                .p_2()
                .border_1()
                .rounded_md()
                .cursor_pointer()
                .on_click(move |_event, _window, app| {
                    let runtime = root.read(&*app).runtime.clone();
                    let mut ncx = runtime.root_cx();

                    (handler.borrow_mut())(&mut ncx);
                    runtime.flush();
                    root.update(&mut *app, |_root, cx| cx.notify());
                })
                .into_any_element()
        }
        PortableView::Keyed(evaluate) => {
            let ncx = &mut ncx.clone();
            let rows = (evaluate.borrow_mut())(ncx);
            let mut element = div().flex().flex_col();

            for (_hash, child) in &rows {
                element = element.child(render_node(child, ncx, root, _cx));
            }

            element.into_any_element()
        }
    }
}

/// A GPUI entity rendering a portable view tree.
pub struct PortableRoot {
    runtime: Runtime,
    ncx: Cx,
    view: PortableView,
}

impl PortableRoot {
    /// Creates a root from a runtime and an already-constructed portable tree.
    pub fn new(runtime: Runtime, view: PortableView) -> Self {
        let ncx = runtime.root_cx();

        Self { runtime, ncx, view }
    }

    /// The neutral runtime driving this tree.
    pub fn runtime(&self) -> Runtime {
        self.runtime.clone()
    }
}

impl Render for PortableRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = cx.entity();
        let ncx = self.ncx.clone();

        render_node(&self.view, &ncx, &root, cx)
    }
}
