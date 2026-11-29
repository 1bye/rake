//! Application-owned local executor pumped by whichever zgx windows remain open.

use std::cell::RefCell;
use std::future::Future;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use event_listener::Event;
use zgx::task::LocalExecutor;
use zgx_desktop::{TaskSpawner, WindowHandle};

#[derive(Clone)]
pub(crate) struct Driver {
    inner: Rc<DriverInner>,
}

pub(crate) struct DriverInner {
    executor: Rc<RefCell<LocalExecutor>>,
    wake: Arc<Event>,
    windows: Arc<Mutex<Vec<WindowHandle>>>,
}

impl Driver {
    pub(crate) fn from_inner(inner: Rc<DriverInner>) -> Self {
        Self { inner }
    }

    pub(crate) fn new() -> Self {
        let wake = Arc::new(Event::new());
        let windows = Arc::new(Mutex::new(Vec::<WindowHandle>::new()));
        let executor = {
            let wake = wake.clone();
            let windows = windows.clone();

            LocalExecutor::with_wake(move || {
                wake.notify(usize::MAX);

                if let Ok(handles) = windows.lock() {
                    for handle in handles.iter() {
                        handle.wake();
                    }
                }
            })
        };

        Self {
            inner: Rc::new(DriverInner {
                executor: Rc::new(RefCell::new(executor)),
                wake,
                windows,
            }),
        }
    }

    pub(crate) fn downgrade(&self) -> Weak<DriverInner> {
        Rc::downgrade(&self.inner)
    }

    pub(crate) fn spawn(&self, future: impl Future<Output = ()> + 'static) {
        self.inner.executor.borrow_mut().spawn(future);
    }

    pub(crate) fn attach_window(&self, tasks: &TaskSpawner, handle: WindowHandle) {
        if let Ok(mut windows) = self.inner.windows.lock() {
            windows.retain(|window| !window.is_closed());
            windows.push(handle);
        }

        let executor = self.inner.executor.clone();
        let wake = self.inner.wake.clone();

        tasks.spawn(async move {
            loop {
                let listener = wake.listen();

                executor.borrow_mut().tick();
                listener.await;
            }
        });
    }

    pub(crate) fn attach_window_weak(
        weak: &Weak<DriverInner>,
        tasks: &TaskSpawner,
        handle: WindowHandle,
    ) -> bool {
        let Some(inner) = weak.upgrade() else {
            return false;
        };

        Driver { inner }.attach_window(tasks, handle);
        true
    }
}
