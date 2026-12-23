//! Area 2: signal, memo and effect ordering, batching, cleanup and disposal.

use rake::portable::{Backend, Setup, Signal, ThemeColor};

use super::Log;
use crate::{Harness, HarnessExt, Outcome, ensure, ensure_eq};

fn label<B: Backend>(count: Signal<u32>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            <p>{format!("count {}", count.get(cx))}</p>
        </div>
    }
}

pub fn bound_text_follows_signals<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let count = cx.clone().signal(0_u32);

    h.mount(move |setup| label::<H::Backend>(count, setup));
    ensure!(h.has_text("count 0"), "initial bound text is missing");

    for value in 1..4 {
        h.mark();
        count.set(&cx, value);
        h.settle();

        let expected = format!("count {value}");

        ensure!(
            h.presented_since_mark(&expected),
            "the mounted window did not repaint to {expected:?}"
        );
        ensure!(h.has_text(&expected), "bound text is not {expected:?}");
    }

    Ok(())
}

#[rake::component]
fn Parity<B: Backend>(source: Signal<u32>, log: Log, cx: &mut Setup<B>) -> B::View {
    let even = cx.memo(move |cx| source.get(cx).is_multiple_of(2));
    let word = cx.memo(move |cx| if even.get(cx) { "even" } else { "odd" }.to_owned());
    let effect_log = log.clone();

    cx.cx().effect(move |cx| effect_log.push(word.get(cx)));

    rake::view! { cx =>
        <p>{format!("parity {}", word.get(cx))}</p>
    }
}

pub fn memo_chain_updates_and_suppresses_equal_values<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let source = cx.clone().signal(0_u32);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| {
        Parity::<H::Backend>::new(ParityProps {
            source,
            log: mounted.clone(),
        })
        .instantiate(setup)
    });
    ensure_eq!(log.take(), vec!["even".to_owned()], "initial effect run");

    source.set(&cx, 2);
    h.settle();
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "an equal memo value must not rerun its observers"
    );

    source.set(&cx, 3);
    h.settle();
    ensure_eq!(log.take(), vec!["odd".to_owned()], "changed memo value");
    ensure!(h.has_text("parity odd"), "memo-bound text did not update");

    Ok(())
}

#[rake::component]
fn Ordered<B: Backend>(source: Signal<u32>, log: Log, cx: &mut Setup<B>) -> B::View {
    let memo_log = log.clone();

    let doubled = cx.memo(move |cx| {
        let value = source.get(cx) * 2;

        memo_log.push(format!("memo {value}"));

        value
    });

    let first_log = log.clone();

    cx.cx().effect(move |cx| {
        let value = source.get(cx);

        first_log.push(format!("first {value} {}", doubled.get(cx)));
    });

    let second_log = log.clone();

    cx.cx().effect(move |cx| {
        let value = source.get(cx);

        second_log.push(format!("second {value} {}", doubled.get(cx)));
    });

    rake::view! { cx =>
        <p>"ordered"</p>
    }
}

pub fn effects_run_after_memos_in_creation_order<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let source = cx.clone().signal(1_u32);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| {
        Ordered::<H::Backend>::new(OrderedProps {
            source,
            log: mounted.clone(),
        })
        .instantiate(setup)
    });
    log.take();

    source.set(&cx, 5);
    h.settle();
    ensure_eq!(
        log.take(),
        vec![
            "memo 10".to_owned(),
            "first 5 10".to_owned(),
            "second 5 10".to_owned()
        ],
        "one flush runs the memo once, then effects in creation order"
    );

    Ok(())
}

#[rake::component]
fn Branching<B: Backend>(
    flag: Signal<bool>,
    left: Signal<u32>,
    right: Signal<u32>,
    log: Log,
    cx: &mut Setup<B>,
) -> B::View {
    let effect_log = log.clone();

    cx.cx().effect(move |cx| {
        if flag.get(cx) {
            effect_log.push(format!("left {}", left.get(cx)));
        } else {
            effect_log.push(format!("right {}", right.get(cx)));
        }
    });

    rake::view! { cx =>
        <p>"branching"</p>
    }
}

pub fn effect_dependencies_follow_branches<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let flag = cx.clone().signal(true);
    let left = cx.clone().signal(1_u32);
    let right = cx.clone().signal(2_u32);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| {
        Branching::<H::Backend>::new(BranchingProps {
            flag,
            left,
            right,
            log: mounted.clone(),
        })
        .instantiate(setup)
    });
    log.take();

    right.set(&cx, 3);
    h.settle();
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "unread branch is not tracked"
    );

    flag.set(&cx, false);
    h.settle();
    ensure_eq!(log.take(), vec!["right 3".to_owned()], "switched branch");

    left.set(&cx, 9);
    h.settle();
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "the dependency on the abandoned branch must be dropped"
    );

    Ok(())
}

#[rake::component]
fn Pair<B: Backend>(log: Log, cx: &mut Setup<B>) -> B::View {
    let first = cx.signal(0_u32);
    let second = cx.signal(0_u32);
    let effect_log = log.clone();

    cx.cx().effect(move |cx| {
        effect_log.push(format!("{} {}", first.get(cx), second.get(cx)));
    });

    rake::view! { cx =>
        <div class="flex flex-col">
            <button
                id="both"
                aria-label="Both"
                class="bg-accent w-20 h-6"
                on:click={
                    move |cx| {
                        first.set(cx, 1);
                        second.set(cx, 1);
                        first.set(cx, 2);
                    }
                }
            >
                "Both"
            </button>
            <p>{format!("pair {} {}", first.get(cx), second.get(cx))}</p>
        </div>
    }
}

pub fn writes_in_one_handler_coalesce<H: Harness>(h: &mut H) -> Outcome {
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| {
        Pair::<H::Backend>::new(PairProps {
            log: mounted.clone(),
        })
        .instantiate(setup)
    });
    log.take();

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure_eq!(
        log.take(),
        vec!["2 1".to_owned()],
        "three writes in one handler run the effect once with final values"
    );
    ensure!(
        h.has_text("pair 2 1"),
        "bound text missed the handler writes"
    );

    Ok(())
}

pub fn explicit_batch_defers_observers<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let first = cx.clone().signal(0_u32);
    let second = cx.clone().signal(0_u32);
    let log = Log::default();
    let effect_log = log.clone();

    cx.clone().effect(move |cx| {
        effect_log.push(format!("{} {}", first.get(cx), second.get(cx)));
    });
    h.mount(move |setup| label::<H::Backend>(first, setup));
    log.take();

    let runtime = cx.runtime();

    runtime.batch(|| {
        first.set(&cx, 1);
        runtime.batch(|| second.set(&cx, 1));
        // A flush requested inside the batch must not observe half of it.
        runtime.flush();
    });
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "no observer ran mid-batch"
    );

    h.settle();
    ensure_eq!(
        log.take(),
        vec!["1 1".to_owned()],
        "one run after the batch"
    );

    Ok(())
}

#[rake::component]
fn Watcher<B: Backend>(
    source: Signal<u32>,
    owned: Signal<Option<Signal<u32>>>,
    log: Log,
    cx: &mut Setup<B>,
) -> B::View {
    let local = cx.signal(7_u32);
    let publish = cx.cx().clone();
    let effect_log = log.clone();

    cx.cx().effect(move |cx| {
        owned.set_if_changed(&publish, Some(local));

        let value = source.get(cx);
        let cleanup_log = effect_log.clone();

        effect_log.push(format!("run {value}"));
        cx.on_cleanup(move || cleanup_log.push(format!("cleanup {value}")));
    });

    let owner_log = log.clone();

    cx.cx().on_cleanup(move || owner_log.push("owner cleanup"));

    rake::view! { cx =>
        <p>"watching"</p>
    }
}

fn watched<B: Backend>(
    shown: Signal<bool>,
    source: Signal<u32>,
    owned: Signal<Option<Signal<u32>>>,
    log: Log,
    cx: &mut Setup<B>,
) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            if shown.get(cx) {
                <Watcher source={source} owned={owned} log={log.clone()} />
            } else {
                <p>"gone"</p>
            }
        </div>
    }
}

pub fn effect_cleanup_runs_before_rerun_and_once_on_disposal<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let shown = cx.clone().signal(true);
    let source = cx.clone().signal(1_u32);
    let owned = cx.clone().signal(None::<Signal<u32>>);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| watched::<H::Backend>(shown, source, owned, mounted.clone(), setup));
    ensure_eq!(log.take(), vec!["run 1".to_owned()], "first run");

    source.set(&cx, 2);
    h.settle();
    ensure_eq!(
        log.take(),
        vec!["cleanup 1".to_owned(), "run 2".to_owned()],
        "cleanup precedes the rerun"
    );

    let local = owned.get(&cx).ok_or("the branch published no signal")?;

    shown.set(&cx, false);
    h.settle();

    let mut disposed = log.take();

    disposed.sort();
    ensure_eq!(
        disposed,
        vec!["cleanup 2".to_owned(), "owner cleanup".to_owned()],
        "disposing the branch runs each cleanup exactly once"
    );
    ensure!(!local.is_alive(&cx), "the branch signal outlived its owner");

    local.set(&cx, 8);
    source.set(&cx, 3);
    h.settle();
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "writes after disposal are inert and rerun nothing"
    );

    Ok(())
}

pub fn unmounting_the_root_disposes_its_owner<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let source = cx.clone().signal(1_u32);
    let owned = cx.clone().signal(None::<Signal<u32>>);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| {
        Watcher::<H::Backend>::new(WatcherProps {
            source,
            owned,
            log: mounted.clone(),
        })
        .instantiate(setup)
    });
    log.take();

    h.unmount();
    h.settle();
    ensure_eq!(
        log.count("owner cleanup"),
        1,
        "unmount cleanup runs exactly once"
    );
    ensure_eq!(
        log.count("cleanup 1"),
        1,
        "unmount effect cleanup runs once"
    );

    log.take();
    source.set(&cx, 2);
    h.settle();
    ensure_eq!(
        log.take(),
        Vec::<String>::new(),
        "an unmounted effect still runs"
    );

    Ok(())
}
