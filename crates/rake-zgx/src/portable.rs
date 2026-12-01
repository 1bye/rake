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
use zgx::style::Styled;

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

/// The zgx backend type for portable components.
pub struct ZgxBackend;

impl Backend for ZgxBackend {
    type View = View;

    fn container(
        _cx: &mut Setup<Self>,
        spec: ContainerSpec,
        children: Vec<Self::View>,
    ) -> Self::View {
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

    fn bound_text(
        cx: &mut Setup<Self>,
        mut compute: impl FnMut(&mut Cx) -> String + 'static,
    ) -> Self::View {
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

    fn button(
        cx: &mut Setup<Self>,
        spec: ButtonSpec,
        mut on_click: impl FnMut(&mut Cx) + 'static,
    ) -> Self::View {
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

        install_zgx_runtime(zgx_runtime.clone());
        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root);
        let value = setup.signal(1_u32);
        let view = ZgxBackend::bound_text(&mut setup, move |cx| value.get(cx).to_string());
        let baseline = zgx_runtime.effect_count();
        let handle = ui.mount(view);

        zgx_runtime.flush();
        assert!(zgx_runtime.effect_count() > baseline);

        handle.unmount();

        assert_eq!(zgx_runtime.effect_count(), baseline);
    }

    #[test]
    fn unmounting_keyed_rows_drops_the_region_subscription() {
        let zgx_runtime = ZgxRuntime::new();

        install_zgx_runtime(zgx_runtime.clone());
        let mut ui = zgx::widgets::Ui::with_runtime(zgx_runtime.clone(), 200., 100.);
        let neutral = Runtime::new();
        let root = neutral.root_cx();
        let mut setup = Setup::<ZgxBackend>::new(root);
        let rows = setup.signal(vec![1_u32, 2, 3]);
        let view = ZgxBackend::keyed(
            &mut setup,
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
