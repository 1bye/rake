//! zgx window and retained route host state.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use zgx::compose::{View, div, keyed, text};
use zgx::reactive::Signal;
use zgx::style::{Styled, Styles};
use zgx_desktop::{WindowContext, WindowFactory, WindowHandle, WindowOptions};

use rake_core::quit::{QuitOptions, QuitPhase};
use rake_core::router::{
    Activation, EntryId, MountError, MountedRoute, Navigator, PreparedPage, Route, RouteMount,
    RouteMountContext, RoutePresentation, WindowHost, WindowId,
};
use rake_core::tasks::HostVisibility as TaskHostVisibility;

use crate::driver::{Driver, DriverInner};
use crate::mount::{ZgxMountContext, ZgxRouteMount};

trait NativeWindow {
    fn close(&self);
    fn activate(&self);
}

impl NativeWindow for WindowHandle {
    fn close(&self) {
        self.close();
    }

    fn activate(&self) {
        self.request_focus();
    }
}

struct EntryShell {
    view: RefCell<Option<View>>,
    presentation: Signal<RoutePresentation>,
}

struct WindowShell {
    keys: Signal<Vec<EntryId>>,
    entries: RefCell<BTreeMap<EntryId, Rc<EntryShell>>>,
    handle: RefCell<Option<Rc<dyn NativeWindow>>>,
    attached: Cell<bool>,
}

impl WindowShell {
    fn new(runtime: &zgx::reactive::Runtime) -> Self {
        Self {
            keys: runtime.signal(Vec::new()),
            entries: RefCell::new(BTreeMap::new()),
            handle: RefCell::new(None),
            attached: Cell::new(false),
        }
    }

    fn sync_keys(&self) {
        let keys = self.entries.borrow().keys().copied().collect();

        self.keys.set(keys);
    }
}

pub(crate) struct Host<R: Route> {
    inner: Rc<HostInner<R>>,
    mount: Rc<dyn ZgxRouteMount<R>>,
}

struct HostInner<R: Route> {
    windows: RefCell<BTreeMap<WindowId, Rc<WindowShell>>>,
    navigator: RefCell<Option<Navigator<R>>>,
    runtime: OnceCell<zgx::reactive::Runtime>,
    tasks: OnceCell<zgx_desktop::TaskSpawner>,
    factory: RefCell<Option<WindowFactory>>,
    driver: RefCell<Weak<DriverInner>>,
    new_window_options: Rc<dyn Fn(WindowId) -> WindowOptions>,
    supports_new_windows: bool,
    quit_on_last_close: bool,
}

impl<R: Route> Clone for Host<R> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            mount: self.mount.clone(),
        }
    }
}

impl<R: Route> Host<R> {
    pub(crate) fn new(
        mount: Rc<dyn ZgxRouteMount<R>>,
        driver: Weak<DriverInner>,
        new_window_options: Rc<dyn Fn(WindowId) -> WindowOptions>,
        supports_new_windows: bool,
    ) -> Self {
        Self {
            inner: Rc::new(HostInner {
                windows: RefCell::new(BTreeMap::new()),
                navigator: RefCell::new(None),
                runtime: OnceCell::new(),
                tasks: OnceCell::new(),
                factory: RefCell::new(None),
                driver: RefCell::new(driver),
                new_window_options,
                supports_new_windows,
                quit_on_last_close: true,
            }),
            mount,
        }
    }

    pub(crate) fn install_navigator(&self, navigator: Navigator<R>) {
        *self.inner.navigator.borrow_mut() = Some(navigator);
    }

    fn router(&self) -> Option<rake_core::router::Router<R>> {
        self.inner
            .navigator
            .borrow()
            .as_ref()
            .and_then(Navigator::router)
    }

    fn runtime(&self) -> Result<zgx::reactive::Runtime, MountError> {
        self.inner
            .runtime
            .get()
            .cloned()
            .ok_or_else(|| MountError("the initial zgx window is not attached".into()))
    }

    fn tasks(&self) -> Result<zgx_desktop::TaskSpawner, MountError> {
        self.inner
            .tasks
            .get()
            .cloned()
            .ok_or_else(|| MountError("the initial zgx window is not attached".into()))
    }

    fn shell(&self, id: WindowId) -> Result<Rc<WindowShell>, MountError> {
        let runtime = self.runtime()?;

        Ok(self
            .inner
            .windows
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| Rc::new(WindowShell::new(&runtime)))
            .clone())
    }

    pub(crate) fn attach_window(&self, id: WindowId, cx: &mut WindowContext) {
        let runtime = cx.ui.runtime.clone();

        let _ = self.inner.runtime.set(runtime);
        let _ = self.inner.tasks.set(cx.tasks.clone());
        if self.inner.factory.borrow().is_none() {
            *self.inner.factory.borrow_mut() = Some(cx.windows.clone());
        }

        let shell = match self.shell(id) {
            Ok(shell) => shell,
            Err(error) => {
                tracing::error!(error = %error, "zgx window shell could not be created");
                return;
            }
        };

        *shell.handle.borrow_mut() = Some(Rc::new(cx.window.clone()));
        if let Some(driver) = self.inner.driver.borrow().upgrade() {
            Driver::attach_window_weak(&Rc::downgrade(&driver), &cx.tasks, cx.window.clone());
        }

        if !shell.attached.replace(true) {
            render_routes(cx, shell.clone(), self.inner.driver.borrow().clone());
        }

        let inner = Rc::downgrade(&self.inner);
        cx.on_close_requested(move || {
            let Some(inner) = inner.upgrade() else {
                return true;
            };

            close_requested(&inner, id)
        });

        let inner = Rc::downgrade(&self.inner);
        cx.on_closed(move || {
            if let Some(inner) = inner.upgrade() {
                window_closed(&inner, id);
            }
        });

        if let Some(router) = self.router() {
            router.set_host_attached(true);
            let _ = router.set_window_visibility(id, TaskHostVisibility::Visible);
        }
    }

    pub(crate) fn close_all_windows(&self) {
        for shell in self.inner.windows.borrow().values() {
            if let Some(handle) = shell.handle.borrow().as_ref() {
                handle.close();
            }
        }
    }
}

fn close_requested<R: Route>(inner: &Rc<HostInner<R>>, id: WindowId) -> bool {
    let Some(router) = inner
        .navigator
        .borrow()
        .as_ref()
        .and_then(Navigator::router)
    else {
        return true;
    };

    if router.quit_status().phase == QuitPhase::Ready {
        return true;
    }

    let last_window = inner.windows.borrow().len() <= 1;

    if inner.quit_on_last_close && last_window {
        drop(router.quit(QuitOptions::default()));
        false
    } else {
        router.request_host_close(id)
    }
}

fn window_closed<R: Route>(inner: &Rc<HostInner<R>>, id: WindowId) {
    if let Some(shell) = inner.windows.borrow_mut().remove(&id) {
        shell.handle.borrow_mut().take();
    }

    if let Some(router) = inner
        .navigator
        .borrow()
        .as_ref()
        .and_then(Navigator::router)
    {
        let _ = router.set_window_visibility(id, TaskHostVisibility::Hidden);
        router.set_host_attached(!inner.windows.borrow().is_empty());
    }
}

fn missing_view(message: &'static str) -> View {
    div().child(text(message))
}

fn render_routes(cx: &mut WindowContext, shell: Rc<WindowShell>, driver: Weak<DriverInner>) {
    let keys = shell.keys.clone();
    let entries = shell.entries.clone();
    let view = zgx::compose::component(move |component| {
        if let Some(driver) = driver.upgrade() {
            component.retain(Driver::from_inner(driver));
        }

        keyed(
            move || keys.get(),
            move |entry_id, _| {
                let Some(entry) = entries.borrow().get(&entry_id).cloned() else {
                    return missing_view("Rake route is no longer available");
                };
                let view = entry
                    .view
                    .borrow_mut()
                    .take()
                    .unwrap_or_else(|| missing_view("Rake route view was already consumed"));
                let presentation = entry.presentation.clone();

                div()
                    .w_full()
                    .h_full()
                    .reactive_style(move || {
                        if matches!(presentation.get(), RoutePresentation::Presented(_)) {
                            Styles::new()
                        } else {
                            Styles::new().hidden()
                        }
                    })
                    .child(view)
            },
        )
        .w_full()
        .h_full()
    });

    cx.render(view);
}

impl<R: Route> RouteMount<R> for Host<R> {
    fn prepare(
        &self,
        destination: &R,
        services: rake_core::services::ServiceRegistry,
        cancellation: rake_core::http::CancellationToken,
    ) -> LocalBoxFuture<'static, Result<PreparedPage, MountError>> {
        self.mount.prepare(destination, services, cancellation)
    }

    fn mount(
        &self,
        destination: &R,
        prepared: PreparedPage,
        context: RouteMountContext<R>,
    ) -> LocalBoxFuture<'static, Result<Box<dyn MountedRoute>, MountError>> {
        let runtime = match self.runtime() {
            Ok(runtime) => runtime,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        let shell = match self.shell(context.window_id) {
            Ok(shell) => shell,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        let tasks = match self.tasks() {
            Ok(tasks) => tasks,
            Err(error) => return Box::pin(async { Err(error) }),
        };
        let window_id = context.window_id;
        let entry_id = context.entry_id;
        let mount = self.mount.clone();
        let zgx_context = ZgxMountContext {
            window_id,
            entry_id,
            entry: context.entry,
            navigator: context.navigator,
            runtime: runtime.clone(),
            tasks,
        };
        let destination = destination.clone();
        let host = Rc::downgrade(&self.inner);

        Box::pin(async move {
            let view = mount.mount(&destination, prepared, zgx_context)?;
            let presentation = runtime.signal(RoutePresentation::Retained);

            shell.entries.borrow_mut().insert(
                entry_id,
                Rc::new(EntryShell {
                    view: RefCell::new(Some(view)),
                    presentation,
                }),
            );
            shell.sync_keys();

            Ok(Box::new(ZgxMounted {
                host,
                window_id,
                entry_id,
            }) as Box<dyn MountedRoute>)
        })
    }
}

struct ZgxMounted<R: Route> {
    host: Weak<HostInner<R>>,
    window_id: WindowId,
    entry_id: EntryId,
}

impl<R: Route> ZgxMounted<R> {
    fn entry(&self) -> Option<(Rc<WindowShell>, Rc<EntryShell>)> {
        let host = self.host.upgrade()?;
        let shell = host.windows.borrow().get(&self.window_id).cloned()?;
        let entry = shell.entries.borrow().get(&self.entry_id).cloned()?;

        Some((shell, entry))
    }
}

impl<R: Route> MountedRoute for ZgxMounted<R> {
    fn presentation_changed(&self, presentation: RoutePresentation) {
        if let Some((_, entry)) = self.entry() {
            entry.presentation.set(presentation);
        }
    }

    fn dispose(&self) {
        let Some(host) = self.host.upgrade() else {
            return;
        };
        let Some(shell) = host.windows.borrow().get(&self.window_id).cloned() else {
            return;
        };

        shell.entries.borrow_mut().remove(&self.entry_id);
        shell.sync_keys();
    }
}

impl<R: Route> WindowHost for Host<R> {
    fn supports_new_windows(&self) -> bool {
        self.inner.supports_new_windows
    }

    fn open(
        &self,
        id: WindowId,
        activation: Activation,
    ) -> LocalBoxFuture<'static, Result<(), MountError>> {
        let inner = self.inner.clone();

        Box::pin(async move {
            let factory = inner
                .factory
                .borrow()
                .clone()
                .ok_or_else(|| MountError("the zgx application is not running".into()))?;
            let runtime = inner
                .runtime
                .get()
                .cloned()
                .ok_or_else(|| MountError("the initial zgx window is not attached".into()))?;
            let shell = inner
                .windows
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| Rc::new(WindowShell::new(&runtime)))
                .clone();
            let (attached, wait_attached) = oneshot::channel();
            let options = (inner.new_window_options)(id);
            let build_inner = inner.clone();
            let build_driver = inner.driver.borrow().clone();
            let build_shell = shell.clone();
            let handle = factory.open(options, move |cx| {
                let runtime = cx.ui.runtime.clone();

                let _ = build_inner.runtime.set(runtime);
                *build_shell.handle.borrow_mut() = Some(Rc::new(cx.window.clone()));
                Driver::attach_window_weak(&build_driver, &cx.tasks, cx.window.clone());

                if !build_shell.attached.replace(true) {
                    render_routes(cx, build_shell.clone(), build_driver.clone());
                }

                if activation == Activation::Activate {
                    cx.window.request_focus();
                }

                let close_inner = Rc::downgrade(&build_inner);
                cx.on_close_requested(move || {
                    let Some(inner) = close_inner.upgrade() else {
                        return true;
                    };

                    close_requested(&inner, id)
                });

                let closed_inner = Rc::downgrade(&build_inner);
                cx.on_closed(move || {
                    if let Some(inner) = closed_inner.upgrade() {
                        window_closed(&inner, id);
                    }
                });

                let _ = attached.send(());
            });

            *shell.handle.borrow_mut() = Some(Rc::new(handle));

            wait_attached
                .await
                .map_err(|_| MountError("the zgx window closed before attachment".into()))
        })
    }

    fn close(&self, id: WindowId) {
        if let Some(shell) = self.inner.windows.borrow().get(&id).cloned()
            && let Some(handle) = shell.handle.borrow().as_ref()
        {
            handle.close();
        }
    }

    fn activate(&self, id: WindowId) {
        if let Some(shell) = self.inner.windows.borrow().get(&id).cloned()
            && let Some(handle) = shell.handle.borrow().as_ref()
        {
            handle.activate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::LocalPool;
    use futures::task::LocalSpawnExt;
    use rake_core::router::{OpenTarget, Operation, Outcome};
    use rake_core::services::ServiceRegistry;
    use std::cell::Cell;

    #[derive(Clone, Debug, PartialEq, Eq, rake_core::Route)]
    enum Destination {
        #[route(id = "page", path = "/page/{id}")]
        Page(u64),
    }

    struct TestMount;

    impl ZgxRouteMount<Destination> for TestMount {
        fn mount(
            &self,
            destination: &Destination,
            _prepared: PreparedPage,
            _context: ZgxMountContext<Destination>,
        ) -> Result<View, MountError> {
            let Destination::Page(id) = destination;

            Ok(div().child(text(format!("page {id}"))))
        }
    }

    struct Harness {
        router: rake_core::router::Router<Destination>,
        host: Host<Destination>,
        pool: LocalPool,
    }

    fn harness() -> Harness {
        let driver = Driver::new();
        let host = Host::new(
            Rc::new(TestMount),
            driver.downgrade(),
            Rc::new(|_| WindowOptions::default()),
            true,
        );

        assert!(
            host.inner
                .runtime
                .set(zgx::reactive::Runtime::new())
                .is_ok()
        );
        host.shell(WindowId(1)).expect("initial shell");

        let router = rake_core::router::Router::with_route_mount(
            rake_core::router::RouterConfig::default(),
            ServiceRegistry::new(),
            host.clone(),
        );

        router.window_host(host.clone()).expect("window host");
        host.install_navigator(router.navigator());

        let pool = LocalPool::new();
        let driven = router.clone();

        pool.spawner()
            .spawn_local(async move {
                driven.run().await.expect("router driver");
            })
            .expect("spawn router");

        Harness { router, host, pool }
    }

    fn commit<T: Clone + std::fmt::Debug>(pool: &mut LocalPool, operation: Operation<T>) -> T {
        match pool.run_until(operation.wait()).expect("operation") {
            Outcome::Committed(value) => value,
            outcome => panic!("expected commit, got {outcome:?}"),
        }
    }

    fn open(harness: &mut Harness, id: u64) -> rake_core::router::Opened {
        commit(
            &mut harness.pool,
            harness
                .router
                .navigator()
                .open(Destination::Page(id), OpenTarget::NewTab),
        )
    }

    #[test]
    fn routes_mount_present_retain_and_dispose_without_a_native_window() {
        let mut harness = harness();
        let first = open(&mut harness, 1);
        let shell = harness.host.shell(WindowId(1)).expect("shell");

        assert_eq!(shell.keys.get(), vec![first.entry_id]);
        let first_shell = shell.entries.borrow()[&first.entry_id].clone();
        assert!(matches!(
            first_shell.presentation.get(),
            RoutePresentation::Presented(_)
        ));

        let tab = harness.router.navigator().tab(first.tab_id);
        let second = commit(&mut harness.pool, tab.navigate(Destination::Page(2)));

        assert_eq!(shell.keys.get(), vec![first.entry_id, second.entry_id]);
        assert!(matches!(
            first_shell.presentation.get(),
            RoutePresentation::Retained
        ));
        assert!(matches!(
            shell.entries.borrow()[&second.entry_id].presentation.get(),
            RoutePresentation::Presented(_)
        ));

        commit(&mut harness.pool, harness.router.close_window(WindowId(1)));
        assert!(shell.keys.get().is_empty());
        assert!(!shell.entries.borrow().contains_key(&first.entry_id));
        assert!(!shell.entries.borrow().contains_key(&second.entry_id));
        assert!(
            harness
                .host
                .inner
                .windows
                .borrow()
                .contains_key(&WindowId(1))
        );

        window_closed(&harness.host.inner, WindowId(1));
        assert!(
            !harness
                .host
                .inner
                .windows
                .borrow()
                .contains_key(&WindowId(1))
        );
    }

    #[derive(Default)]
    struct FakeWindow {
        closes: Cell<usize>,
        activations: Cell<usize>,
    }

    impl NativeWindow for FakeWindow {
        fn close(&self) {
            self.closes.set(self.closes.get() + 1);
        }

        fn activate(&self) {
            self.activations.set(self.activations.get() + 1);
        }
    }

    #[test]
    fn window_host_close_and_activate_use_the_installed_native_handle() {
        let harness = harness();
        let shell = harness.host.shell(WindowId(1)).expect("shell");
        let fake = Rc::new(FakeWindow::default());

        *shell.handle.borrow_mut() = Some(fake.clone());

        WindowHost::close(&harness.host, WindowId(1));
        WindowHost::activate(&harness.host, WindowId(1));

        assert_eq!(fake.closes.get(), 1);
        assert_eq!(fake.activations.get(), 1);
    }

    #[test]
    fn final_user_close_uses_guarded_quit_and_ready_permits_physical_close() {
        let mut harness = harness();
        let opened = open(&mut harness, 1);
        let entry = harness.router.entry(opened.entry_id).expect("entry");

        entry.set_dirty(true).expect("dirty");

        assert!(!close_requested(&harness.host.inner, WindowId(1)));
        harness.pool.run_until_stalled();
        assert_eq!(harness.router.quit_status().phase, QuitPhase::Guarding);
        assert_eq!(harness.router.snapshot().decisions.len(), 1);

        let decision = harness.router.snapshot().decisions[0].id;
        harness
            .router
            .navigator()
            .respond(decision, "discard")
            .expect("discard response");
        harness.pool.run_until_stalled();

        assert_eq!(harness.router.quit_status().phase, QuitPhase::Ready);
        assert!(close_requested(&harness.host.inner, WindowId(1)));
    }
}
