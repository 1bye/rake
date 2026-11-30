//! Coarse single-threaded reactive state used by the prototype.
//!
//! The production design needs fine-grained dependency tracking. This small
//! runtime deliberately uses explicit subscriptions so neither backend owns the
//! state model.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

type Callback = Rc<RefCell<dyn FnMut()>>;

#[derive(Default)]
struct RuntimeInner {
    next: Cell<u64>,
    subscribers: RefCell<HashMap<u64, Callback>>,
}

/// A single-threaded owner for prototype signals and invalidation subscribers.
#[derive(Clone, Default)]
pub struct Runtime {
    inner: Rc<RuntimeInner>,
}

impl Runtime {
    /// Creates an empty runtime.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a signal owned by this runtime.
    pub fn signal<T: 'static>(&self, value: T) -> Signal<T> {
        Signal {
            inner: Rc::new(SignalInner {
                value: RefCell::new(value),
                runtime: Rc::downgrade(&self.inner),
            }),
        }
    }

    /// Runs `callback` after any signal in this runtime changes.
    ///
    /// Dropping the returned subscription unregisters the callback.
    pub fn subscribe(&self, callback: impl FnMut() + 'static) -> Subscription {
        let id = self.inner.next.get();

        self.inner.next.set(id.wrapping_add(1));
        self.inner
            .subscribers
            .borrow_mut()
            .insert(id, Rc::new(RefCell::new(callback)));

        Subscription {
            id,
            runtime: Rc::downgrade(&self.inner),
        }
    }

    fn notify(&self) {
        let subscribers = self
            .inner
            .subscribers
            .borrow()
            .values()
            .cloned()
            .collect::<Vec<_>>();

        for subscriber in subscribers {
            (subscriber.borrow_mut())();
        }
    }
}

struct SignalInner<T> {
    value: RefCell<T>,
    runtime: Weak<RuntimeInner>,
}

/// A cloneable single-threaded reactive value.
pub struct Signal<T> {
    inner: Rc<SignalInner<T>>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: 'static> Signal<T> {
    /// Borrows the current value for the scope of `read`.
    pub fn with<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        read(&self.inner.value.borrow())
    }

    /// Clones the current value.
    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.with(Clone::clone)
    }

    /// Mutates the value and notifies runtime subscribers.
    pub fn update(&self, update: impl FnOnce(&mut T)) {
        update(&mut self.inner.value.borrow_mut());

        if let Some(runtime) = self.inner.runtime.upgrade() {
            Runtime { inner: runtime }.notify();
        }
    }

    /// Replaces the value and notifies runtime subscribers.
    pub fn set(&self, value: T) {
        self.update(|current| *current = value);
    }
}

/// Ownership of one runtime subscription.
pub struct Subscription {
    id: u64,
    runtime: Weak<RuntimeInner>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.upgrade() {
            runtime.subscribers.borrow_mut().remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_writes_notify_until_subscription_drops() {
        let runtime = Runtime::new();
        let signal = runtime.signal(0);
        let notifications = Rc::new(Cell::new(0));

        let subscription = runtime.subscribe({
            let notifications = notifications.clone();

            move || notifications.set(notifications.get() + 1)
        });

        signal.set(1);
        assert_eq!(notifications.get(), 1);
        assert_eq!(signal.get(), 1);

        drop(subscription);
        signal.set(2);
        assert_eq!(notifications.get(), 1);
    }
}
