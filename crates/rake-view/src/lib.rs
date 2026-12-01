//! Experimental backend-neutral view contracts.
//!
//! This crate hosts the narrow Phase 1 spike: a minimal [`Backend`] trait
//! covering containers, static and signal-bound text, buttons, and keyed
//! lists. The full primitive vocabulary is Phase 2 scope.

/// Backend-neutral construction contracts for the Phase 1 spike.
pub mod portable {
    pub use rake_reactive::{
        BackendHooks, Cx, LocalBoxFuture, Memo, Owner, Resource, ResourceStatus, Runtime, Signal,
        TaskCancellation,
    };

    use std::hash::Hash;

    /// A reactive construction context scoped to one component instance.
    pub struct Setup<B: Backend> {
        cx: Cx,
        views: Vec<B::View>,
    }

    impl<B: Backend> Setup<B> {
        /// Creates a setup context from a reactive context.
        pub fn new(cx: Cx) -> Self {
            Self {
                cx,
                views: Vec::new(),
            }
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

        /// Pushes a constructed child view in document order.
        pub fn push_child(&mut self, view: B::View) {
            self.views.push(view);
        }

        /// Drains the accumulated children.
        pub fn drain_children(&mut self) -> Vec<B::View> {
            std::mem::take(&mut self.views)
        }
    }

    /// Layout direction for a neutral container.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        /// Horizontal row layout.
        Row,
        /// Vertical column layout.
        Column,
        /// Stacked overlay layout.
        Overlay,
    }

    /// A neutral container description.
    #[derive(Debug, Clone, Default)]
    pub struct ContainerSpec {
        /// Stable identifier when the author supplied one.
        pub id: Option<String>,
        /// Class utilities authored on the container.
        pub class: Option<String>,
        /// Requested layout direction.
        pub direction: Option<Direction>,
    }

    /// A neutral button description.
    #[derive(Debug, Clone, Default)]
    pub struct ButtonSpec {
        /// Stable identifier.
        pub id: Option<String>,
        /// Accessible label.
        pub aria_label: Option<String>,
        /// Visible label when static.
        pub label: String,
    }

    /// A renderer backend for the Phase 1 portable subset.
    pub trait Backend: Sized + 'static {
        /// The backend's native view handle.
        type View: 'static;

        /// Builds a container from already-constructed children.
        fn container(
            cx: &mut Setup<Self>,
            spec: ContainerSpec,
            children: Vec<Self::View>,
        ) -> Self::View;

        /// Builds static text.
        fn text(cx: &mut Setup<Self>, text: &str) -> Self::View;

        /// Builds text recomputed from reactive dependencies.
        fn bound_text(
            cx: &mut Setup<Self>,
            compute: impl FnMut(&mut Cx) -> String + 'static,
        ) -> Self::View;

        /// Builds a button; the handler receives the reactive context.
        fn button(
            cx: &mut Setup<Self>,
            spec: ButtonSpec,
            on_click: impl FnMut(&mut Cx) + 'static,
        ) -> Self::View;

        /// Builds a keyed list whose items and rows recompute reactively.
        fn keyed<T, K>(
            cx: &mut Setup<Self>,
            items: impl FnMut(&mut Cx) -> Vec<T> + 'static,
            key: impl Fn(&T) -> K + 'static,
            row: impl FnMut(T, &mut Setup<Self>) -> Self::View + 'static,
        ) -> Self::View
        where
            T: Clone + 'static,
            K: Eq + Hash + Clone + 'static;
    }

    /// Runs a portable component root inside a fresh reactive runtime,
    /// calling `flush` after construction and returning the root view.
    pub fn mount<B: Backend>(
        runtime: &Runtime,
        build: impl FnOnce(&mut Setup<B>) -> B::View,
    ) -> B::View {
        let cx = runtime.root_cx();
        let mut setup = Setup::<B>::new(cx);
        let view = build(&mut setup);

        runtime.flush();

        view
    }
}

#[cfg(feature = "portable-macros")]
pub use rake_macros::component;

pub use portable::{Backend, ButtonSpec, ContainerSpec, Direction, Setup};
