//! Experimental zgx backend for the Phase 1 portable view spike.
//!
//! Neutral `rake-reactive` signals drive zgx's own reactive runtime through
//! copy-out effects: each bound text and keyed list owns a zgx signal that a
//! neutral effect rewrites when its neutral dependencies change. zgx then
//! repaints through its own tracking. Row retention across reorder comes
//! from zgx's keyed region implementation.
//!
//! Spike limitations: the zgx runtime handle is threaded through a
//! thread-local because the neutral constructors run before zgx's window UI
//! exists, and neutral flushes are triggered from event handlers rather than
//! zgx's scheduler.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use rake_reactive::{BackendHooks, Cx, LocalBoxFuture, Runtime, TaskCancellation};
use rake_view_core::portable::{Backend, ButtonSpec, ContainerSpec, Direction, Setup};

pub use rake_view_core::portable::{Backend as PortableBackend, Setup as PortableSetup};
use zgx::compose::{self, View};
use zgx::reactive::Runtime as ZgxRuntime;

thread_local! {
    static ZGX_RUNTIME: RefCell<Option<ZgxRuntime>> = const { RefCell::new(None) };
}

/// Installs the zgx reactive runtime for portable construction on this thread.
pub fn install_zgx_runtime(runtime: ZgxRuntime) {
    ZGX_RUNTIME.with(|slot| *slot.borrow_mut() = Some(runtime));
}

fn zgx_runtime() -> ZgxRuntime {
    ZGX_RUNTIME.with(|slot| {
        slot.borrow()
            .clone()
            .expect("install_zgx_runtime must run before portable construction")
    })
}

/// zgx task-runner scheduling for the neutral runtime.
pub struct ZgxHooks {
    runtime: Rc<OnceCell<Runtime>>,
    scheduled: Rc<Cell<bool>>,
    spawner: zgx_desktop::TaskSpawner,
}

impl ZgxHooks {
    /// Creates hooks bound to the window's task spawner.
    pub fn new(spawner: zgx_desktop::TaskSpawner) -> Self {
        Self {
            runtime: Rc::new(OnceCell::new()),
            scheduled: Rc::new(Cell::new(false)),
            spawner,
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

struct Token(zgx_desktop::ScopedTask);

impl TaskCancellation for Token {}

impl BackendHooks for ZgxHooks {
    fn schedule_flush(&self) {
        if self.scheduled.replace(true) {
            return;
        }

        let runtime = self.runtime.clone();
        let scheduled = self.scheduled.clone();

        self.spawner.spawn(async move {
            scheduled.set(false);

            if let Some(runtime) = runtime.get() {
                runtime.flush();
            }
        });
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        match self.spawner.spawn_scoped(future) {
            Some(task) => Box::new(Token(task)),
            None => Box::new(()),
        }
    }
}

/// The zgx backend type for portable components.
pub struct ZgxBackend;

impl Backend for ZgxBackend {
    type View = View;

    fn container(_cx: &mut Setup<Self>, spec: ContainerSpec, children: Vec<Self::View>) -> Self::View {
        let mut view = match spec.direction {
            Some(Direction::Row) => compose::row(),
            Some(Direction::Overlay) => compose::overlay(),
            Some(Direction::Column) | None => compose::column(),
        };

        if let Some(classes) = &spec.class {
            for class in classes.split_whitespace() {
                view = match class {
                    "gap-1" => view.gap(4.),
                    "gap-2" => view.gap(8.),
                    "gap-4" => view.gap(16.),
                    "p-2" => view.p(8.),
                    "p-4" => view.p(16.),
                    _ => view,
                };
            }
        }

        view.children(children)
    }

    fn text(_cx: &mut Setup<Self>, text: &str) -> Self::View {
        compose::text(text)
    }

    fn bound_text(cx: &mut Setup<Self>, mut compute: impl FnMut(&mut Cx) -> String + 'static) -> Self::View {
        let zgx = zgx_runtime();
        let initial = compute(cx.cx());
        let out = zgx.signal(initial);
        let writer = out.clone();

        cx.cx().effect(move |cx| {
            writer.set(compute(cx));
        });

        cx.cx().runtime().flush();

        compose::text_signal(move || out.get())
    }

    fn button(cx: &mut Setup<Self>, spec: ButtonSpec, mut on_click: impl FnMut(&mut Cx) + 'static) -> Self::View {
        let runtime = cx.cx().runtime();
        let ncx = cx.cx().clone();
        let mut view = compose::button()
            .child(compose::text(spec.label.clone()))
            .on_click(move || {
                let mut ncx = ncx.clone();

                on_click(&mut ncx);
                runtime.flush();
            });

        if let Some(label) = spec.aria_label.or(spec.id) {
            view = view.accessible_label(label);
        }

        view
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
        let zgx = zgx_runtime();
        let keys_signal = zgx.signal(Vec::<K>::new());
        let values: Rc<RefCell<HashMap<K, T>>> = Rc::new(RefCell::new(HashMap::new()));
        let writer_values = values.clone();
        let writer_keys = keys_signal.clone();
        let key = Rc::new(key);

        {
            let key = key.clone();
            cx.cx().effect(move |cx| {
                let mut keys = Vec::new();
                let mut map = HashMap::new();

                for value in items(cx) {
                    keys.push(key(&value));
                    map.insert(key(&value), value);
                }

                *writer_values.borrow_mut() = map;
                writer_keys.set(keys);
            });
        }

        cx.cx().runtime().flush();

        let row_values = values.clone();
        let row_cx = cx.cx().clone();

        compose::keyed(
            move || keys_signal.get(),
            move |keyed, zgx_cx| {
                let _ = zgx_cx;
                let value = row_values.borrow().get(&keyed).cloned();

                match value {
                    Some(value) => {
                        let mut setup = Setup::<ZgxBackend>::new(row_cx.clone());

                        row(value, &mut setup)
                    }
                    None => compose::text(""),
                }
            },
        )
    }
}
