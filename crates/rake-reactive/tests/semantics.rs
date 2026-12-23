//! Headless coverage of the RFC's required reactive semantics.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::fmt;
use std::rc::Rc;
use std::task::{Context as TaskContext, Waker};

use rake_reactive::{
    BackendHooks, Cx, DependencyTracker, LocalBoxFuture, OwnerResources, ResourceStatus, Runtime,
    ScopedContext, SubscriptionReconciler, TaskCancellation,
};

fn noop_waker() -> Waker {
    Waker::noop().clone()
}

type Slot = Rc<RefCell<Option<LocalBoxFuture>>>;

struct Token {
    slot: Slot,
}

impl TaskCancellation for Token {}

impl Drop for Token {
    fn drop(&mut self) {
        // Cancelling a task removes its future from the executor.
        self.slot.borrow_mut().take();
    }
}

#[derive(Clone, Default)]
struct Harness {
    flush_requests: Rc<Cell<usize>>,
    slots: Rc<RefCell<Vec<Slot>>>,
}

impl Harness {
    fn drive(&self) {
        let waker = noop_waker();
        let mut context = TaskContext::from_waker(&waker);

        for slot in self.slots.borrow().iter() {
            // Polling may drop the task's own cancellation token (completing a
            // resource drops the token stored in its state), so the future is
            // taken out of its slot before polling and put back when pending.
            let mut future = slot.borrow_mut().take();

            let done = match future.as_mut() {
                Some(future) => future.as_mut().poll(&mut context).is_ready(),
                None => true,
            };

            if !done {
                let mut borrow = slot.borrow_mut();

                if borrow.is_none() {
                    *borrow = future;
                }
            }
        }
    }

    fn slot(&self, index: usize) -> Slot {
        self.slots.borrow()[index].clone()
    }
}

impl BackendHooks for Harness {
    fn schedule_flush(&self) {
        self.flush_requests.set(self.flush_requests.get() + 1);
    }

    fn spawn_local(&self, future: LocalBoxFuture) -> Box<dyn TaskCancellation> {
        let slot: Slot = Rc::new(RefCell::new(Some(future)));

        self.slots.borrow_mut().push(slot.clone());

        Box::new(Token { slot })
    }
}

fn runtime() -> (Runtime, Harness, Cx) {
    let harness = Harness::default();
    let runtime = Runtime::with_hooks(harness.clone());
    let cx = runtime.root_cx();

    (runtime, harness, cx)
}

#[derive(Debug)]
struct TestError(&'static str);

impl fmt::Display for TestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl Error for TestError {}

#[test]
fn signal_set_update_and_set_if_changed() {
    let (runtime, _harness, mut cx) = runtime();
    let signal = cx.signal(1);
    let runs = Rc::new(Cell::new(0));

    let observed = {
        let runs = runs.clone();

        move |cx: &mut Cx| {
            runs.set(runs.get() + 1);
            signal.get(cx);
        }
    };

    cx.effect(observed);
    runtime.flush();
    assert_eq!(runs.get(), 1);

    signal.set(&cx, 2);
    runtime.flush();
    assert_eq!(runs.get(), 2);
    assert_eq!(signal.get(&cx), 2);

    signal.update(&cx, |value| *value += 10);
    runtime.flush();
    assert_eq!(signal.get(&cx), 12);
    assert_eq!(runs.get(), 3);

    // set_if_changed suppresses notification for equal values only.
    signal.set_if_changed(&cx, 12);
    runtime.flush();
    assert_eq!(runs.get(), 3);

    signal.set_if_changed(&cx, 13);
    runtime.flush();
    assert_eq!(runs.get(), 4);
}

#[test]
fn effect_first_run_is_queued_not_synchronous() {
    let (runtime, harness, mut cx) = runtime();
    let ran = Rc::new(Cell::new(false));
    let effect_ran = ran.clone();

    cx.effect(move |_cx| effect_ran.set(true));
    assert!(!ran.get(), "effects must not run synchronously");
    assert!(
        harness.flush_requests.get() > 0,
        "the backend is asked to flush"
    );

    runtime.flush();
    assert!(ran.get());
}

#[test]
fn memo_recomputes_only_when_dependencies_change() {
    let (runtime, _harness, mut cx) = runtime();
    let input = cx.signal(1);
    let computes = Rc::new(Cell::new(0));

    let memo = {
        let computes = computes.clone();

        cx.memo(move |cx| {
            computes.set(computes.get() + 1);

            input.get(cx) * 2
        })
    };

    assert_eq!(memo.get(&cx), 2);
    assert_eq!(computes.get(), 1);

    input.set(&cx, 5);
    runtime.flush();
    assert_eq!(memo.get(&cx), 10);
    assert_eq!(computes.get(), 2);

    runtime.flush();
    assert_eq!(
        computes.get(),
        2,
        "memos are lazy and do not recompute spuriously"
    );
}

#[test]
fn memo_suppresses_equal_outputs_but_memo_unchecked_does_not() {
    let (runtime, _harness, mut cx) = runtime();
    let input = cx.signal(2);
    let checked = cx.memo(move |cx| input.get(cx) % 2);
    let input2 = cx.signal(2);
    let unchecked = cx.memo_unchecked(move |cx| input2.get(cx) % 2);
    let checked_runs = Rc::new(Cell::new(0));
    let unchecked_runs = Rc::new(Cell::new(0));

    {
        let checked_runs = checked_runs.clone();

        cx.effect(move |cx| {
            checked.get(cx);
            checked_runs.set(checked_runs.get() + 1);
        });
    }
    {
        let unchecked_runs = unchecked_runs.clone();

        cx.effect(move |cx| {
            unchecked.get(cx);
            unchecked_runs.set(unchecked_runs.get() + 1);
        });
    }

    runtime.flush();
    assert_eq!((checked_runs.get(), unchecked_runs.get()), (1, 1));

    // 4 % 2 == 2 % 2: the checked memo suppresses, the unchecked one notifies.
    input.set(&cx, 4);
    input2.set(&cx, 4);
    runtime.flush();
    assert_eq!((checked_runs.get(), unchecked_runs.get()), (1, 2));
}

#[test]
fn dependencies_are_replaced_when_branches_change() {
    let (runtime, _harness, mut cx) = runtime();
    let branch = cx.signal(true);
    let left = cx.signal(0);
    let right = cx.signal(0);
    let runs = Rc::new(Cell::new(0));

    {
        let runs = runs.clone();

        cx.effect(move |cx| {
            runs.set(runs.get() + 1);

            if branch.get(cx) {
                left.get(cx);
            } else {
                right.get(cx);
            }
        });
    }
    runtime.flush();
    assert_eq!(runs.get(), 1);

    branch.set(&cx, false);
    runtime.flush();
    assert_eq!(runs.get(), 2);
    let baseline = runs.get();

    // `left` is no longer a dependency: writes to it must not retrigger.
    left.set(&cx, 99);
    runtime.flush();
    assert_eq!(runs.get(), baseline, "stale dependencies must be dropped");

    right.set(&cx, 1);
    runtime.flush();
    assert_eq!(
        runs.get(),
        baseline + 1,
        "new branch dependencies must be tracked"
    );
}

#[test]
fn on_cleanup_runs_before_rerun_and_on_dispose() {
    let (runtime, _harness, mut cx) = runtime();
    let input = cx.signal(0);
    let log = Rc::new(RefCell::new(Vec::new()));

    {
        let log = log.clone();

        cx.effect(move |cx| {
            let generation = input.get(cx);

            log.borrow_mut().push(format!("run {generation}"));
            let log = log.clone();

            cx.on_cleanup(move || log.borrow_mut().push(format!("cleanup {generation}")));
        });
    }

    runtime.flush();
    input.set(&cx, 1);
    runtime.flush();

    assert_eq!(
        log.borrow().as_slice(),
        ["run 0", "cleanup 0", "run 1"],
        "cleanup runs before the effect body on re-execution"
    );

    // Disposing the root owner runs the final cleanup exactly once.
    cx.owner().dispose(&cx);
    assert_eq!(
        log.borrow().as_slice(),
        ["run 0", "cleanup 0", "run 1", "cleanup 1"]
    );

    input.set(&cx, 2);
    runtime.flush();
    assert_eq!(log.borrow().len(), 4, "disposed effects never run again");
}

#[test]
fn owner_tree_disposal_is_scoped() {
    let (runtime, _harness, mut cx) = runtime();
    let parent_value = cx.signal(1);
    let mut child = cx.child();
    let child_value = child.signal(2);
    let mut grandchild = child.child();
    let grandchild_value = grandchild.signal(3);

    child.owner().dispose(&child);

    assert!(!child_value.is_alive(&cx));
    assert!(
        !grandchild_value.is_alive(&cx),
        "descendants dispose with their owner"
    );
    assert!(parent_value.is_alive(&cx), "parents survive child disposal");

    // Writes through disposed handles are inert.
    child_value.set(&cx, 99);
    grandchild_value.set(&cx, 99);
    drop(grandchild);
    assert!(parent_value.is_alive(&cx));
    drop(runtime);
}

#[test]
#[should_panic(expected = "disposed")]
fn reads_through_disposed_handles_are_diagnosed() {
    let (runtime, _harness, mut cx) = runtime();
    let value = cx.signal(1);
    let mut child = cx.child();
    let child_value = child.signal(2);

    child.owner().dispose(&child);
    child_value.set(&cx, 3);
    child_value.get(&cx);
    drop(runtime);
    let _ = value;
}

#[test]
fn typed_scoped_context_resolves_nearest_ancestor() {
    let (_runtime, _harness, mut cx) = runtime();

    cx.provide(String::from("root"));
    cx.provide(42_u32);

    let mut child = cx.child();

    assert_eq!(child.context::<String>().as_deref(), Some("root"));
    assert_eq!(child.context::<u32>(), Some(42));
    assert_eq!(child.context::<u8>(), None);

    child.provide(String::from("child"));
    let grandchild = child.child();

    assert_eq!(
        grandchild.context::<String>().as_deref(),
        Some("child"),
        "nearest ancestor wins"
    );
    assert_eq!(
        cx.context::<String>().as_deref(),
        Some("root"),
        "children never leak upward"
    );

    // Context values are scoped by ownership: disposing the child makes its
    // overrides unreachable to fresh lookups through it.
    child.owner().dispose(&child);
}

#[test]
fn batch_defers_flush_scheduling() {
    let (runtime, harness, mut cx) = runtime();
    let signal = cx.signal(0);
    let requests_before = harness.flush_requests.get();

    runtime.batch(|| {
        signal.set(&cx, 1);
        signal.set(&cx, 2);
    });

    assert_eq!(
        harness.flush_requests.get() - requests_before,
        1,
        "one scheduling request per outermost batch"
    );

    runtime.flush();
}

#[test]
fn resource_captures_sync_inputs_and_completes() {
    let (runtime, harness, mut cx) = runtime();
    let input = cx.signal(1_u32);

    let resource = cx.resource(move |cx| {
        let value = input.get(cx);

        async move { Ok::<_, TestError>(value) }
    });

    harness.drive();
    runtime.flush();

    assert!(resource.with_status(&cx, |status| matches!(
        status,
        Some(ResourceStatus::Ready(1))
    )));
}

#[test]
fn resource_refetches_and_cancels_previous_generation_on_input_change() {
    let (runtime, harness, mut cx) = runtime();
    let input = cx.signal(1_u32);

    let resource = cx.resource(move |cx| {
        let value = input.get(cx);

        async move {
            std::future::pending::<()>().await;

            Ok::<_, TestError>(value)
        }
    });

    harness.drive();
    assert_eq!(harness.slots.borrow().len(), 1);
    assert!(
        harness.slot(0).borrow().is_some(),
        "first generation is pending"
    );

    input.set(&cx, 2);
    runtime.flush();
    harness.drive();

    assert!(
        harness.slot(0).borrow().is_none(),
        "the superseded generation is cancelled"
    );
    assert_eq!(
        harness.slots.borrow().len(),
        2,
        "a replacement generation starts"
    );
    assert!(harness.slot(1).borrow().is_some());
    assert!(resource.is_loading(&cx));
}

#[test]
fn resource_ignores_stale_generation_completion() {
    let (runtime, harness, mut cx) = runtime();
    let input = cx.signal(1_u32);
    let completes = Rc::new(RefCell::new(Vec::new()));

    let resource = cx.resource(move |cx| {
        let value = input.get(cx);
        let completes = completes.clone();

        async move {
            completes.borrow_mut().push(value);

            Ok::<_, TestError>(value)
        }
    });

    input.set(&cx, 2);
    runtime.flush();
    harness.drive();
    runtime.flush();

    // Both generations completed synchronously when driven, but only the
    // latest generation may write its result.
    assert_eq!(
        resource.with_status(&cx, |status| match status {
            Some(ResourceStatus::Ready(value)) => Some(*value),
            _ => None,
        }),
        Some(2)
    );
}

#[test]
fn resource_completion_after_owner_disposal_is_ignored() {
    let (runtime, harness, cx) = runtime();
    let mut child = cx.child();
    let resource = child.resource(move |_cx| async move { Ok::<_, TestError>(7_u32) });

    child.owner().dispose(&cx);
    harness.drive();
    runtime.flush();

    assert!(
        harness
            .slots
            .borrow()
            .iter()
            .all(|slot| slot.borrow().is_none()),
        "disposal cancels the pending generation and completion never writes"
    );
    let _ = resource;

    drop(runtime);
}

#[test]
fn resource_retry_restarts_loading_and_retains_latest() {
    let (runtime, harness, cx) = runtime();
    let mut cx = cx;
    let resource = cx.resource(move |_cx| async move { Ok::<_, TestError>(5_u32) });

    harness.drive();
    runtime.flush();
    assert_eq!(resource.with_latest(&cx, |latest| latest.copied()), Some(5));

    resource.retry(&cx);
    runtime.flush();

    assert!(resource.is_loading(&cx));
    assert_eq!(
        resource.with_latest(&cx, |latest| latest.copied()),
        Some(5),
        "the previous value remains available while reloading"
    );
}

#[test]
fn owner_scoped_spawn_is_cancelled_on_dispose() {
    let (_runtime, harness, cx) = runtime();
    let mut child = cx.child();
    let completed = Rc::new(Cell::new(false));

    {
        let completed = completed.clone();

        child.spawn(async move {
            std::future::pending::<()>().await;
            completed.set(true);
        });
    }

    assert!(harness.slot(0).borrow().is_some());
    child.owner().dispose(&cx);
    assert!(
        harness.slot(0).borrow().is_none(),
        "disposal cancels owned tasks"
    );
    harness.drive();
    assert!(!completed.get());
}

#[test]
fn owner_scoped_spawn_runs_to_completion_when_alive() {
    let (_runtime, harness, cx) = runtime();
    let mut cx = cx;
    let completed = Rc::new(Cell::new(false));

    {
        let completed = completed.clone();

        cx.spawn(async move {
            completed.set(true);
        });
    }

    harness.drive();
    assert!(completed.get());
}

#[test]
fn dependency_tracker_nests_scopes_and_reuses_buffers() {
    let tracker = DependencyTracker::default();
    let mut reused = Vec::new();

    let outer = tracker.collect_into(&mut reused, || {
        tracker.record(1);
        let (_, inner) = tracker.collect(|| {
            tracker.record(2);
        });

        assert_eq!(inner, [2]);
        tracker.record(3);

        "value"
    });

    assert_eq!(outer, "value");
    assert_eq!(reused, [1, 3]);
}

#[test]
fn subscription_reconciler_installs_additions_and_drops_removals() {
    let mut reconciler = SubscriptionReconciler::default();

    reconciler.replace([(1, ()), (2, ()), (2, ())], |key, _| {
        Some(format!("s{key}"))
    });

    assert_eq!(reconciler.len(), 2);

    reconciler.replace([(2, ()), (3, ())], |key, _| Some(format!("s{key}")));

    assert_eq!(reconciler.len(), 2);

    reconciler.replace([(4, ())], |_, _| None::<String>);

    assert!(reconciler.is_empty());

    reconciler.replace([(4, ())], |key, _| Some(format!("s{key}")));

    assert_eq!(reconciler.len(), 1);
}

#[test]
fn scoped_context_shadows_parents_and_removes_scopes() {
    let mut context = ScopedContext::default();

    context.install(0, 0);
    context.install(1, 0);
    context.provide(0, String::from("root"));
    context.provide(1, String::from("child"));

    assert_eq!(context.context::<String>(1).as_deref(), Some("child"));
    assert_eq!(context.context::<String>(0).as_deref(), Some("root"));

    context.remove(1);

    assert_eq!(context.context::<String>(1), None);
    assert_eq!(context.context::<u32>(0), None);
}

#[test]
fn owner_resources_dispose_in_shared_order() {
    struct Token(&'static str, Rc<RefCell<Vec<&'static str>>>);

    impl Drop for Token {
        fn drop(&mut self) {
            self.1.borrow_mut().push(self.0);
        }
    }

    let drops = Rc::new(RefCell::new(Vec::new()));

    type Cleanup = Box<dyn FnOnce(&mut Vec<&'static str>)>;
    type Resources = OwnerResources<Cleanup, Token, Token, &'static str>;

    let mut resources = Resources::default();

    resources.push_task(Token("task", drops.clone()));
    resources.push_cleanup(Box::new(|events| events.push("cleanup-outer")));
    resources.push_cleanup(Box::new(|events| events.push("cleanup-inner")));
    resources.push_retained(Token("retained", drops.clone()));
    resources.push_signal("signal");

    let mut events = Vec::new();

    resources.dispose_with(&mut events, |signal, events| {
        events.push(signal);
    });

    assert_eq!(events, ["cleanup-inner", "cleanup-outer", "signal"]);
    assert_eq!(drops.borrow().as_slice(), ["task", "retained"]);
}

#[test]
fn tracked_reads_notify_once_until_the_subscription_drops() {
    let (runtime, _harness, mut cx) = runtime();
    let signal = cx.signal(1);
    let unread = cx.signal(1);
    let changes = Rc::new(Cell::new(0));
    let notify = || {
        let changes = changes.clone();

        move || changes.set(changes.get() + 1)
    };

    let tracking = cx.track();

    signal.get(&cx);

    let subscription = tracking.subscribe(notify()).expect("a signal was read");

    unread.set(&mut cx, 2);
    runtime.flush();

    assert_eq!(changes.get(), 0, "unread signals do not notify");

    signal.set(&mut cx, 2);
    runtime.flush();
    signal.set(&mut cx, 3);
    runtime.flush();

    assert_eq!(changes.get(), 1, "a subscription is one-shot");

    drop(subscription);

    let tracking = cx.track();

    signal.get(&cx);
    drop(tracking.subscribe(notify()));
    signal.set(&mut cx, 4);
    runtime.flush();

    assert_eq!(changes.get(), 1, "dropping removes the subscriber");
}

#[test]
fn tracking_without_reads_subscribes_nothing() {
    let (_runtime, _harness, mut cx) = runtime();
    let signal = cx.signal(1);

    let tracking = cx.track();

    assert!(tracking.subscribe(|| {}).is_none());

    // A dropped tracking pops its frame, so later reads are not collected.
    drop(cx.track());
    signal.get(&cx);

    assert!(!cx.is_tracking());
}
