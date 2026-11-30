use std::cell::RefCell;
use std::collections::HashMap;

use rake_reactive::{DependencyTracker, SubscriptionReconciler};

use crate::gpui::{AnyWeakEntity, App, AppContext, Context, Entity, Global, Subscription};

use super::signal::{Key, Signal};

pub(super) struct Dependency {
    key: Key,
    subscribe: fn(Key, AnyWeakEntity, &mut App) -> Option<Subscription>,
}

#[derive(Default)]
struct Tracking(DependencyTracker<Dependency>);

impl Clone for Tracking {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl Global for Tracking {}

pub(super) fn collect<R>(cx: &mut App, read: impl FnOnce(&mut App) -> R) -> (R, Vec<Dependency>) {
    let mut dependencies = Vec::new();
    let value = collect_into(cx, &mut dependencies, read);

    (value, dependencies)
}

pub(super) fn collect_into<R>(
    cx: &mut App,
    dependencies: &mut Vec<Dependency>,
    read: impl FnOnce(&mut App) -> R,
) -> R {
    let tracking = cx.default_global::<Tracking>().clone();

    tracking.0.collect_into(dependencies, || read(cx))
}

pub(super) fn record<T: 'static>(signal: Signal<T>, cx: &App) {
    let Some(tracking) = cx.try_global::<Tracking>() else {
        return;
    };

    tracking.0.record(Dependency {
        key: signal.key,
        subscribe: |key, target, cx| {
            let signal = Signal::<T>::from_key(key);
            let entity = signal.resolve(cx)?.clone();

            Some(cx.observe(&entity, move |_, cx| {
                if let Some(target) = target.upgrade() {
                    cx.notify(target.entity_id());
                }
            }))
        },
    });
}

#[derive(Default)]
pub(super) struct Subscriptions {
    entries: SubscriptionReconciler<Key, SubscriptionEntry>,
}

struct SubscriptionEntry {
    _subscription: Subscription,
    #[cfg(feature = "view-test-support")]
    _lifetime: super::stats::Lifetime,
}

type Subscribe = fn(Key, AnyWeakEntity, &mut App) -> Option<Subscription>;

impl Subscriptions {
    pub fn replace(&mut self, dependencies: &[Dependency], target: &AnyWeakEntity, cx: &mut App) {
        if self.entries.is_empty() && dependencies.is_empty() {
            return;
        }

        let subscriptions: HashMap<Key, Subscribe> = dependencies
            .iter()
            .map(|dependency| (dependency.key, dependency.subscribe))
            .collect();

        self.entries.replace(
            dependencies.iter().map(|dependency| dependency.key),
            |key| {
                subscriptions.get(key).and_then(|subscribe| {
                    subscribe(*key, target.clone(), cx).map(|subscription| SubscriptionEntry {
                        _subscription: subscription,
                        #[cfg(feature = "view-test-support")]
                        _lifetime: super::stats::Lifetime::new(
                            cx,
                            super::stats::Kind::Subscription,
                        ),
                    })
                })
            },
        );
    }
}

pub(super) struct RenderSubscriptions {
    target: AnyWeakEntity,
    subscriptions: RefCell<Subscriptions>,
    buffer: RefCell<Vec<Dependency>>,
}

impl RenderSubscriptions {
    pub fn new(target: AnyWeakEntity) -> Self {
        Self {
            target,
            subscriptions: RefCell::default(),
            buffer: RefCell::default(),
        }
    }

    pub fn take_buffer(&self) -> Vec<Dependency> {
        std::mem::take(&mut *self.buffer.borrow_mut())
    }

    pub fn finish(&self, mut dependencies: Vec<Dependency>, cx: &mut App) {
        self.subscriptions
            .borrow_mut()
            .replace(&dependencies, &self.target, cx);
        dependencies.clear();
        *self.buffer.borrow_mut() = dependencies;
    }
}

pub(super) struct Observer<F> {
    run: F,
    subscriptions: Subscriptions,
}

impl<F: FnMut(&mut App) + 'static> Observer<F> {
    pub(super) fn new(cx: &mut App, run: F, dependencies: Vec<Dependency>) -> Entity<Self> {
        cx.new(|cx| {
            cx.observe_self(|this: &mut Self, cx| this.refresh(cx))
                .detach();
            let mut subscriptions = Subscriptions::default();

            subscriptions.replace(&dependencies, &cx.weak_entity().into(), cx);

            Self { run, subscriptions }
        })
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (_, dependencies) = collect(cx, |cx| (self.run)(cx));

        self.subscriptions
            .replace(&dependencies, &cx.weak_entity().into(), cx);
    }
}
