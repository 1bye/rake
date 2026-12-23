//! Area 3: resource cancellation, retry, stale-generation rejection and
//! latest-value behaviour.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::rc::Rc;

use futures::channel::oneshot;
use rake::portable::{Backend, Cx, Resource, ResourceStatus, Setup, Signal};

use crate::{Harness, HarnessExt, Outcome, ensure, ensure_eq};

#[derive(Debug)]
struct Failure(&'static str);

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl Error for Failure {}

type Response = Result<String, Failure>;

struct Request {
    query: u32,
    sender: Option<oneshot::Sender<Response>>,
    dropped: Rc<Cell<bool>>,
}

/// Futures the case completes by hand, and whether each one was dropped.
#[derive(Clone, Default)]
struct Gate(Rc<RefCell<Vec<Request>>>);

struct DropFlag(Rc<Cell<bool>>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

impl Gate {
    fn request(&self, query: u32) -> impl Future<Output = Response> + use<> {
        let (sender, receiver) = oneshot::channel();
        let dropped = Rc::new(Cell::new(false));
        let guard = DropFlag(Rc::clone(&dropped));

        self.0.borrow_mut().push(Request {
            query,
            sender: Some(sender),
            dropped,
        });

        async move {
            let _guard = guard;

            receiver.await.unwrap_or(Err(Failure("closed")))
        }
    }

    fn queries(&self) -> Vec<u32> {
        self.0
            .borrow()
            .iter()
            .map(|request| request.query)
            .collect()
    }

    fn dropped(&self, index: usize) -> bool {
        self.0.borrow()[index].dropped.get()
    }

    /// Completes a request. Returns false when its future is already gone.
    fn complete(&self, index: usize, response: Response) -> bool {
        self.0.borrow_mut()[index]
            .sender
            .take()
            .is_some_and(|sender| sender.send(response).is_ok())
    }
}

type Handle = Rc<Cell<Option<Resource<String, Failure>>>>;

fn status(results: Resource<String, Failure>, cx: &Cx) -> String {
    results.with_status(cx, |status| match status {
        None => "idle".to_owned(),
        Some(ResourceStatus::Loading(_)) => "loading".to_owned(),
        Some(ResourceStatus::Ready(value)) => format!("ready {value}"),
        Some(ResourceStatus::Failed(error)) => format!("failed {error}"),
    })
}

fn latest(results: Resource<String, Failure>, cx: &Cx) -> String {
    results.with_latest(cx, |value| {
        format!("latest {}", value.map_or("none", String::as_str))
    })
}

#[rake::component]
fn Search<B: Backend>(
    query: Signal<u32>,
    gate: Gate,
    handle: Handle,
    cx: &mut Setup<B>,
) -> B::View {
    let results = cx.cx().resource(move |cx| gate.request(query.get(cx)));

    handle.set(Some(results));

    rake::view! { cx =>
        <div class="flex flex-col">
            <p>{status(results, cx)}</p>
            <p>{latest(results, cx)}</p>
        </div>
    }
}

struct Mounted {
    cx: Cx,
    query: Signal<u32>,
    gate: Gate,
    handle: Handle,
}

fn mount_search<H: Harness>(h: &mut H) -> Mounted {
    let cx = h.cx();
    let query = cx.clone().signal(1_u32);
    let gate = Gate::default();
    let handle = Handle::default();
    let (mounted_gate, mounted_handle) = (gate.clone(), handle.clone());

    h.mount(move |setup| {
        Search::<H::Backend>::new(SearchProps {
            query,
            gate: mounted_gate.clone(),
            handle: mounted_handle.clone(),
        })
        .instantiate(setup)
    });

    Mounted {
        cx,
        query,
        gate,
        handle,
    }
}

pub fn resource_resolves<H: Harness>(h: &mut H) -> Outcome {
    let search = mount_search(h);

    ensure_eq!(search.gate.queries(), vec![1], "one request on mount");
    ensure!(h.has_text("loading"), "resource is not loading");

    h.mark();
    ensure!(
        search.gate.complete(0, Ok("one".into())),
        "the future is gone"
    );
    h.settle();
    ensure!(
        h.presented_since_mark("ready one"),
        "completion did not repaint the mounted window"
    );
    ensure!(h.has_text("latest one"), "latest value is missing");

    Ok(())
}

pub fn changed_inputs_cancel_and_reject_stale_results<H: Harness>(h: &mut H) -> Outcome {
    let search = mount_search(h);

    search.query.set(&search.cx, 2);
    h.settle();
    ensure_eq!(search.gate.queries(), vec![1, 2], "refetch on input change");
    ensure!(search.gate.dropped(0), "the stale future was not cancelled");
    ensure!(
        !search.gate.complete(0, Ok("stale".into())),
        "the cancelled future still listens"
    );
    ensure!(
        search.gate.complete(1, Ok("two".into())),
        "the current future is gone"
    );
    h.settle();
    ensure!(h.has_text("ready two"), "current result is missing");
    ensure!(!h.has_text("ready stale"), "a stale result was shown");

    Ok(())
}

pub fn failed_resource_can_retry<H: Harness>(h: &mut H) -> Outcome {
    let search = mount_search(h);

    search.gate.complete(0, Err(Failure("offline")));
    h.settle();
    ensure!(h.has_text("failed offline"), "failure is not shown");

    let results = search.handle.get().ok_or("no resource handle")?;

    results.retry(&search.cx);
    h.settle();
    ensure_eq!(search.gate.queries(), vec![1, 1], "retry refetches");
    ensure!(h.has_text("loading"), "retry is not loading");

    search.gate.complete(1, Ok("back".into()));
    h.settle();
    ensure!(h.has_text("ready back"), "retried result is missing");

    Ok(())
}

pub fn latest_value_is_kept_while_reloading<H: Harness>(h: &mut H) -> Outcome {
    let search = mount_search(h);

    search.gate.complete(0, Ok("one".into()));
    h.settle();

    search.query.set(&search.cx, 2);
    h.settle();
    ensure!(h.has_text("loading"), "reload is not loading");
    ensure!(h.has_text("latest one"), "previous value was discarded");

    search.gate.complete(1, Err(Failure("offline")));
    h.settle();
    ensure!(h.has_text("failed offline"), "failure is not shown");
    ensure!(
        h.has_text("latest one"),
        "previous value was discarded on failure"
    );

    Ok(())
}

#[rake::component]
fn Worker<B: Backend>(gate: Gate, cx: &mut Setup<B>) -> B::View {
    let resource_gate = gate.clone();
    let results = cx.cx().resource(move |_cx| resource_gate.request(1));
    let task = gate.request(2);

    cx.cx().spawn(async move {
        let _ = task.await;
    });

    rake::view! { cx =>
        <p>{status(results, cx)}</p>
    }
}

fn working<B: Backend>(shown: Signal<bool>, gate: Gate, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            if shown.get(cx) {
                <Worker gate={gate.clone()} />
            } else {
                <p>"stopped"</p>
            }
        </div>
    }
}

pub fn disposing_the_owner_cancels_resource_and_task<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let shown = cx.clone().signal(true);
    let gate = Gate::default();
    let mounted = gate.clone();

    h.mount(move |setup| working::<H::Backend>(shown, mounted.clone(), setup));
    ensure_eq!(gate.queries(), vec![1, 2], "resource and task started");
    ensure!(!gate.dropped(0) && !gate.dropped(1), "work ended early");

    shown.set(&cx, false);
    h.settle();
    ensure!(gate.dropped(0), "the resource future outlived its owner");
    ensure!(gate.dropped(1), "the spawned task outlived its owner");
    ensure!(h.has_text("stopped"), "replacement branch is missing");

    Ok(())
}
