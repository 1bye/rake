//! Area 5: conditional and match branch ownership.

use rake::portable::{Backend, Setup, Signal, ThemeColor};

use super::Log;
use crate::{Harness, HarnessExt, Outcome, ensure, ensure_eq};

#[rake::component]
fn Panel<B: Backend>(name: &'static str, log: Log, cx: &mut Setup<B>) -> B::View {
    let clicks = cx.signal(0_u32);
    let cleanup_log = log.clone();

    log.push(format!("setup {name}"));
    cx.cx()
        .on_cleanup(move || cleanup_log.push(format!("cleanup {name}")));

    rake::view! { cx =>
        <div class="flex flex-row">
            <button
                id="bump"
                aria-label="Bump"
                class="bg-accent w-20 h-6"
                on:click={
                    move |cx| {
                        clicks.update(cx, |clicks| *clicks += 1);
                    }
                }
            >
                "Bump"
            </button>
            <p>{format!("{name}: {}", clicks.get(cx))}</p>
        </div>
    }
}

fn toggle<B: Backend>(value: Signal<u32>, log: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            if value.get(cx) < 10 {
                <Panel name={"small"} log={log.clone()} />
            } else {
                <Panel name={"large"} log={log.clone()} />
            }
        </div>
    }
}

pub fn conditional_branches_own_their_state<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let value = cx.clone().signal(1_u32);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| toggle::<H::Backend>(value, mounted.clone(), setup));
    ensure_eq!(
        log.take(),
        vec!["setup small".to_owned()],
        "one branch built"
    );

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure!(h.has_text("small: 1"), "branch state did not change");

    value.set(&cx, 2);
    h.settle();
    ensure!(h.has_text("small: 1"), "equal selector lost branch state");
    ensure_eq!(log.take(), Vec::<String>::new(), "equal selector rebuilt");

    value.set(&cx, 11);
    h.settle();

    let mut switched = log.take();

    switched.sort();
    ensure_eq!(
        switched,
        vec!["cleanup small".to_owned(), "setup large".to_owned()],
        "switching disposes the old owner once and builds the new one"
    );
    ensure!(h.has_text("large: 0"), "new branch is missing");
    ensure!(!h.has_text("small: 1"), "old branch is still presented");

    value.set(&cx, 1);
    h.settle();
    ensure!(h.has_text("small: 0"), "reinserted branch kept old state");

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure!(h.has_text("small: 1"), "rebuilt branch ignores clicks");

    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Home,
    Item(u32),
}

fn screens<B: Backend>(screen: Signal<Screen>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col">
            match screen.get(cx) {
                Screen::Home => {
                    <p>"home"</p>
                }
                Screen::Item(id) if id > 100 => {
                    <p>{format!("archived {id}")}</p>
                }
                Screen::Item(id) => {
                    <p>{format!("item {id}")}</p>
                }
            }
        </div>
    }
}

pub fn match_arms_and_guards_switch<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let screen = cx.clone().signal(Screen::Home);

    h.mount(move |setup| screens::<H::Backend>(screen, setup));
    ensure!(h.has_text("home"), "first arm is missing");

    for (next, expected) in [
        (Screen::Item(1), "item 1"),
        (Screen::Item(2), "item 2"),
        (Screen::Item(200), "archived 200"),
        (Screen::Home, "home"),
    ] {
        h.mark();
        screen.set(&cx, next);
        h.settle();
        ensure!(
            h.presented_since_mark(expected),
            "the mounted window did not switch to {expected:?}"
        );

        let texts = h.texts();

        ensure_eq!(texts, vec![expected.to_owned()], "exactly one arm");
    }

    Ok(())
}

fn inline<B: Backend>(wide: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-row gap-4 items-start">
            <div class="bg-danger w-10 h-10"></div>
            if wide.get(cx) {
                <div class="bg-accent w-20 h-10"></div>
            } else {
                <div class="bg-accent w-10 h-10"></div>
            }
            <div class="bg-focus w-10 h-10"></div>
        </div>
    }
}

pub fn conditional_branch_is_a_direct_layout_child<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let wide = cx.clone().signal(false);

    h.mount(move |setup| inline::<H::Backend>(wide, setup));

    for (value, width) in [(false, 40.), (true, 80.), (false, 40.)] {
        wide.set(&cx, value);
        h.settle();

        let first = h.marked(ThemeColor::Danger);
        let branch = h.marked(ThemeColor::Accent);
        let last = h.marked(ThemeColor::Focus);

        ensure!(
            first.len() == 1 && branch.len() == 1 && last.len() == 1,
            "expected three boxes"
        );
        ensure!(
            (branch[0].width - width).abs() <= 1.
                && (branch[0].x - first[0].x - 56.).abs() <= 1.
                && (last[0].x - branch[0].x - width - 16.).abs() <= 1.
                && (last[0].y - first[0].y).abs() <= 1.,
            "the branch does not take part in its parent's row and gap: {first:?} {branch:?} {last:?}"
        );
    }

    Ok(())
}
