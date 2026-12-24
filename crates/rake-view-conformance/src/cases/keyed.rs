//! Area 4: keyed add, remove and reorder with state retention.

use rake::portable::{Backend, ClickEvent, Cx, Key, Setup, Signal, ThemeColor};

use super::Log;
use crate::{Harness, HarnessExt, Outcome, ensure, ensure_eq};

#[rake::component]
fn Row<B: Backend>(number: u32, log: Log, cx: &mut Setup<B>) -> B::View {
    let clicks = cx.signal(0_u32);
    let click_log = log.clone();
    let cleanup_log = log.clone();

    log.push(format!("setup {number}"));
    cx.cx()
        .on_cleanup(move || cleanup_log.push(format!("cleanup {number}")));

    rake::view! { cx =>
        <li class="flex flex-row">
            <button
                id="bump"
                aria-label="Bump"
                class="bg-accent w-20 h-6"
                on:click={
                    {
                        let click_log = click_log.clone();

                        move |_event: ClickEvent, cx: &mut Cx| {
                            click_log.push(format!("click {number}"));
                            clicks.update(cx, |clicks| *clicks += 1);
                        }
                    }
                }
            >
                "Bump"
            </button>
            <p>{format!("row {number}: {}", clicks.get(cx))}</p>
        </li>
    }
}

fn list<B: Backend>(rows: Signal<Vec<u32>>, log: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-col">
            for row in rows.get(cx) {
                <Row id={row} number={row} log={log.clone()} />
            }
        </ul>
    }
}

fn mount_list<H: Harness>(h: &mut H, initial: Vec<u32>) -> (Signal<Vec<u32>>, Log) {
    let cx = h.cx();
    let rows = cx.clone().signal(initial);
    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| list::<H::Backend>(rows, mounted.clone(), setup));

    (rows, log)
}

/// Clicks every row from top to bottom and returns the keys in painted order.
fn painted_order<H: Harness>(h: &mut H, log: &Log) -> Result<Vec<String>, String> {
    let rows = h.marked(ThemeColor::Accent).len();

    log.take();

    for index in 0..rows {
        h.click_marked(ThemeColor::Accent, index)?;
    }

    Ok(log
        .take()
        .into_iter()
        .filter_map(|entry| entry.strip_prefix("click ").map(str::to_owned))
        .collect())
}

pub fn keyed_add_remove_reorder_follows_keys<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let (rows, log) = mount_list(h, vec![1, 2, 3]);

    ensure_eq!(
        painted_order(h, &log)?,
        vec!["1", "2", "3"],
        "initial order"
    );

    for next in [vec![3, 1, 2], vec![3, 4, 1, 2], vec![4, 2], vec![], vec![5]] {
        rows.set(&cx, next.clone());
        h.settle();

        let expected = next.iter().map(u32::to_string).collect::<Vec<_>>();

        ensure_eq!(painted_order(h, &log)?, expected, "painted row order");
    }

    Ok(())
}

pub fn keyed_rows_keep_state_across_reorder<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let (rows, log) = mount_list(h, vec![1, 2, 3]);

    h.click_marked(ThemeColor::Accent, 1)?;
    h.click_marked(ThemeColor::Accent, 1)?;
    ensure!(h.has_text("row 2: 2"), "row state did not change");
    log.take();

    rows.set(&cx, vec![2, 3, 1, 4]);
    h.settle();

    for expected in ["row 1: 0", "row 2: 2", "row 3: 0", "row 4: 0"] {
        ensure!(h.has_text(expected), "missing {expected:?} after reorder");
    }

    ensure_eq!(
        log.take(),
        vec!["setup 4".to_owned()],
        "only the new key runs setup; retained keys are not rebuilt"
    );

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure!(
        h.has_text("row 2: 3"),
        "moved row lost its handler or state"
    );

    Ok(())
}

pub fn removed_keys_dispose_once_and_reinsert_fresh<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let (rows, log) = mount_list(h, vec![1, 2, 3]);

    h.click_marked(ThemeColor::Accent, 1)?;
    log.take();

    rows.set(&cx, vec![1, 3]);
    h.settle();
    ensure_eq!(
        log.take(),
        vec!["cleanup 2".to_owned()],
        "removing a key disposes only its owner, once"
    );
    ensure!(!h.has_text("row 2: 1"), "removed row is still presented");

    rows.set(&cx, vec![1, 2, 3]);
    h.settle();
    ensure_eq!(
        log.take(),
        vec!["setup 2".to_owned()],
        "a reinserted key gets a fresh owner"
    );
    ensure!(h.has_text("row 2: 0"), "reinserted row kept old state");

    Ok(())
}

pub fn buttons_in_keyed_rows_act_on_their_own_row<H: Harness>(h: &mut H) -> Outcome {
    let (_rows, log) = mount_list(h, vec![1, 2, 3]);

    for (index, key) in [(2, 3), (0, 1), (1, 2), (2, 3)] {
        log.take();
        h.click_marked(ThemeColor::Accent, index)?;
        ensure_eq!(
            log.take(),
            vec![format!("click {key}")],
            "one click reaches exactly the clicked row's handler"
        );
    }

    ensure!(h.has_text("row 3: 2"), "row 3 was not updated twice");
    ensure!(h.has_text("row 1: 1"), "row 1 was not updated once");

    // The clicked button holds focus; keyboard activation must stay on it
    // even though every row's button has the same id.
    h.click_marked(ThemeColor::Accent, 1)?;
    log.take();
    h.press(Key::Enter);
    ensure_eq!(
        log.take(),
        vec!["click 2".to_owned()],
        "keyboard activation reaches exactly the focused row"
    );

    Ok(())
}

#[derive(Clone, PartialEq)]
struct Item {
    key: u32,
    title: &'static str,
}

fn titles<B: Backend>(items: Signal<Vec<Item>>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-col">
            for item in items.get(cx) {
                <li id={item.key}>
                    <span>{item.title}</span>
                </li>
            }
        </ul>
    }
}

pub fn retained_rows_receive_new_item_data<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();

    let items = cx.clone().signal(vec![Item {
        key: 1,
        title: "draft",
    }]);

    h.mount(move |setup| titles::<H::Backend>(items, setup));
    ensure!(h.has_text("draft"), "initial item is missing");

    items.set(
        &cx,
        vec![Item {
            key: 1,
            title: "published",
        }],
    );
    h.settle();
    ensure!(
        h.has_text("published"),
        "a retained row still shows its first item value"
    );

    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
struct Task {
    key: u32,
    title: &'static str,
    done: bool,
    tags: u32,
}

impl Task {
    fn new(key: u32, title: &'static str) -> Self {
        Self {
            key,
            title,
            done: false,
            tags: 1,
        }
    }
}

/// State of its own, beside a tracked and an untracked prop taken from the row.
#[rake::component]
fn Counter<B: Backend>(
    number: u32,
    #[prop(track)] title: &'static str,
    log: Log,
    cx: &mut Setup<B>,
) -> B::View {
    let clicks = cx.signal(0_u32);

    log.push(format!("setup {number}"));

    rake::view! { cx =>
        <div class="flex flex-row">
            <button
                id="bump"
                aria-label="Bump"
                class="bg-accent w-20 h-6"
                on:click={
                    move |_event: ClickEvent, cx: &mut Cx| {
                        clicks.update(cx, |clicks| *clicks += 1);
                    }
                }
            >
                "Bump"
            </button>
            <p>{format!("{}: {}", title.get(cx), clicks.get(cx))}</p>
        </div>
    }
}

fn tasks<B: Backend>(items: Signal<Vec<Task>>, log: Log, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-col">
            for task in items.get(cx) {
                <li id={task.key} class="flex flex-col">
                    <Counter number={task.key} title={task.title} log={log.clone()} />
                    if task.done {
                        <p>{format!("done {}", task.key)}</p>
                    } else {
                        <p>{format!("open {}", task.key)}</p>
                    }
                    <ul class="flex flex-col">
                        for tag in (0..task.tags)
                            .map(|tag| task.key * 10 + tag)
                            .collect::<Vec<_>>() {
                            <li id={tag}>
                                <span>{format!("tag {tag} of {}", task.title)}</span>
                            </li>
                        }
                    </ul>
                </li>
            }
        </ul>
    }
}

/// A changed item reaches everything its row shows: component props,
/// conditionals and nested lists. State held in the row survives.
pub fn changed_rows_update_and_keep_their_state<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();

    let items = cx
        .clone()
        .signal(vec![Task::new(1, "draft"), Task::new(2, "other")]);

    let log = Log::default();
    let mounted = log.clone();

    h.mount(move |setup| tasks::<H::Backend>(items, mounted.clone(), setup));
    h.click_marked(ThemeColor::Accent, 0)?;

    for expected in ["draft: 1", "open 1", "tag 10 of draft", "other: 0"] {
        ensure!(
            h.has_text(expected),
            "missing {expected:?} before the change"
        );
    }

    log.take();

    // Twice, so what the first change rebuilt is what the second one updates.
    for (title, done, tags) in [("review", true, 2), ("published", false, 1)] {
        items.set(
            &cx,
            vec![
                Task {
                    key: 1,
                    title,
                    done,
                    tags,
                },
                Task::new(2, "other"),
            ],
        );
        h.settle();

        let status = if done { "done 1" } else { "open 1" };

        for expected in [
            format!("{title}: 1"),
            status.to_owned(),
            format!("tag 10 of {title}"),
            "other: 0".to_owned(),
        ] {
            ensure!(h.has_text(&expected), "missing {expected:?} after a change");
        }

        ensure_eq!(
            h.has_text(&format!("tag 11 of {title}")),
            tags > 1,
            "the nested list follows the item"
        );
        ensure!(!h.has_text("draft: 1"), "stale row content is still shown");
    }

    ensure!(
        log.take().is_empty(),
        "changing an item must not set its row up again"
    );

    h.click_marked(ThemeColor::Accent, 0)?;
    ensure!(
        h.has_text("published: 2"),
        "the changed row lost its handler or state"
    );

    Ok(())
}

fn strip<B: Backend>(rows: Signal<Vec<u32>>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-row gap-4">
            for row in rows.get(cx) {
                <li id={row} class="bg-accent w-10 h-10">
                    <span>{row}</span>
                </li>
            }
        </ul>
    }
}

pub fn keyed_rows_follow_the_parent_layout<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let rows = cx.clone().signal(vec![1_u32, 2]);

    h.mount(move |setup| strip::<H::Backend>(rows, setup));

    let boxes = h.marked(ThemeColor::Accent);

    ensure_eq!(boxes.len(), 2, "two rows paint");
    ensure!(
        (boxes[1].x - boxes[0].x - 56.).abs() <= 1. && (boxes[1].y - boxes[0].y).abs() <= 1.,
        "rows ignore the parent's row direction and gap: {boxes:?}"
    );

    Ok(())
}

fn stack<B: Backend>(rows: Signal<Vec<u32>>, grouped: Signal<bool>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col gap-4">
            <div class="bg-danger w-10 h-10" />
            if grouped.get(cx) {
                for row in rows.get(cx).into_iter().take(2) {
                    <div id={row} class="bg-accent w-10 h-10" />
                }
            }
            <div class="bg-focus w-10 h-10" />
        </div>
    }
}

/// A list inside a branch of a column takes the column's gap between its rows
/// as well as around itself, and none while it is empty. A loop takes any
/// iterator.
pub fn keyed_rows_take_the_parent_gap<H: Harness>(h: &mut H) -> Outcome {
    let cx = h.cx();
    let rows = cx.clone().signal(vec![1_u32, 2, 3]);
    let grouped = cx.clone().signal(true);

    h.mount(move |setup| stack::<H::Backend>(rows, grouped, setup));

    let offsets = |h: &mut H| {
        let top = h.marked(ThemeColor::Danger)[0].y;
        let below = h.marked(ThemeColor::Focus)[0].y - top;

        let rows = h
            .marked(ThemeColor::Accent)
            .into_iter()
            .map(|row| (row.y - top).round())
            .collect::<Vec<_>>();

        (rows, below.round())
    };

    ensure_eq!(
        offsets(h),
        (vec![56., 112.], 168.),
        "rows ignore the parent's gap"
    );

    for (next, expected) in [(vec![], (vec![], 56.)), (vec![4], (vec![56.], 112.))] {
        rows.set(&cx, next);
        h.settle();
        ensure_eq!(offsets(h), expected, "the list after a change");
    }

    grouped.set(&cx, false);
    h.settle();
    ensure_eq!(offsets(h), (vec![], 56.), "an empty branch takes a gap");

    grouped.set(&cx, true);
    h.settle();
    ensure_eq!(offsets(h), (vec![56.], 112.), "the branch came back");

    Ok(())
}

fn ranged<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-row gap-4">
            for row in 1..4_u32 {
                <li id={row}>{row}</li>
            }
        </ul>
    }
}

pub fn keyed_loops_take_any_iterator<H: Harness>(h: &mut H) -> Outcome {
    h.mount(ranged::<H::Backend>);

    for expected in ["1", "2", "3"] {
        ensure!(h.has_text(expected), "missing row {expected:?}");
    }

    Ok(())
}

fn duplicates<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul class="flex flex-col">
            for row in vec![1_u32, 1] {
                <li id={row}>"row"</li>
            }
        </ul>
    }
}

/// Mounts a list with a repeated key; every backend must diagnose it.
pub fn mount_duplicate_keys<H: Harness>(h: &mut H) {
    h.mount(duplicates::<H::Backend>);
}
