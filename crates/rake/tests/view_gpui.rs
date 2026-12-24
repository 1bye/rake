//! Covers: `view!(gpui …)` inside a GPUI render: state and signal updates,
//! row state across reorders and removal, release, and `gpui:` hooks.
//! Real: GPUI entities, layout, hit testing, key dispatch and portable components.
//! Doubles: GPUI TestPlatform (scheduler, text system, window/GPU backend).
//! Requires: view-test-support; no display or GPU.

#![cfg(not(target_family = "wasm"))]

use rake::gpui::{
    self, Context, FocusHandle, Modifiers, VisualTestContext, Window, prelude::*, px,
};
use rake::portable::{Backend, Setup, Signal};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the hosted components did.
#[derive(Clone, Default)]
struct Log {
    setups: Rc<Cell<u32>>,
    cleanups: Rc<Cell<u32>>,
}

#[rake::component]
fn Tracked<B: Backend>(name: u32, log: Log, cx: &mut Setup<B>) -> B::View {
    log.setups.set(log.setups.get() + 1);

    let cleanups = log.cleanups.clone();

    cx.cx().on_cleanup(move || cleanups.set(cleanups.get() + 1));

    rake::view! { cx => <div class="h-4">{name.to_string()}</div>
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Narrow,
    Wide,
}

type SharedSignal = Rc<RefCell<Option<(rake::portable::Cx, Signal<u32>)>>>;

struct Host {
    rows: Vec<u32>,
    selected: Option<u32>,
    mode: Mode,
    log: Log,
    renders: u32,
    keys: Vec<String>,
    focus: FocusHandle,
    signal: SharedSignal,
}

impl Host {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            rows: vec![1, 2, 3],
            selected: None,
            mode: Mode::Narrow,
            log: Log::default(),
            renders: 0,
            keys: Vec::new(),
            focus: cx.focus_handle(),
            signal: Rc::default(),
        }
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, _: &mut Window, _: &mut Context<Self>) {
        self.keys.push(event.keystroke.key.clone());
    }
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);
        let count = setup.signal(0_u32);

        *self.signal.borrow_mut() = Some((setup.cx().clone(), count));
        self.renders += 1;

        rake::view!(gpui setup =>
            <div
                id="host"
                class="w-full h-full flex flex-col"
                gpui:focus={&self.focus}
                gpui:key-context="Host"
                gpui:on-key-down={cx.listener(Self::key)}
            >
                if let Some(selected) = self.selected {
                    <div
                        class="h-4"
                        gpui:style={
                            move |element| {
                                element.debug_selector(move || format!("selected-{selected}"))
                            }
                        }
                    />
                } else {
                    <div
                        class="h-4"
                        gpui:style={|element| { element.debug_selector(|| "nothing-selected".into())}}
                    />
                }
                match self.mode {
                    Mode::Narrow => {
                        <div
                            class="h-4"
                            gpui:style={|element| { element.w(px(10.)).debug_selector(|| "mode".into())}}
                        />
                    }
                    Mode::Wide => {
                        <div
                            class="h-4"
                            gpui:style={|element| { element.w(px(90.)).debug_selector(|| "mode".into())}}
                        />
                    }
                }
                if count.get(setup).is_multiple_of(2) {
                    <div
                        class="h-4"
                        gpui:style={|element| element.debug_selector(|| "even".into())}
                    />
                }
                <div class="h-4" gpui:style={|element| element.debug_selector(|| "count".into())}>
                    {count.get(setup).to_string()}
                </div>
                for row in &self.rows {
                    <div
                        id={format!("row-{row}")}
                        class="h-4"
                        gpui:on-click={
                            let row = *row;

                            cx.listener(move |this, _, _, cx| {
                                this.selected = Some(row);
                                cx.notify();
                            })
                        }
                        gpui:style={
                            |element| {
                                let row = *row;

                                element.debug_selector(move || format!("row-{row}"))
                            }
                        }
                    >
                        <Tracked name={*row} log={self.log.clone()} />
                    </div>
                }
                <button
                    id="bump"
                    class="h-4"
                    on:click={move |cx| count.update(cx, |count| *count += 1).unwrap_or_default()}
                    gpui:style={|element| element.debug_selector(|| "bump".into())}
                >
                    "Bump"
                </button>
            </div>
        )
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect("painted element");

    cx.simulate_click(bounds.center(), Modifiers::default());
    draw(cx);
}

fn painted(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
fn hosted_render_follows_entity_state_and_row_listeners(cx: &mut gpui::TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| Host::new(cx));

    draw(cx);

    assert!(painted(cx, "nothing-selected"));
    assert_eq!(cx.debug_bounds("mode").unwrap().size.width, px(10.));

    // A listener built inside a `for` row, borrowing the view's context.
    click(cx, "row-2");

    assert_eq!(cx.read(|cx| host.read(cx).selected), Some(2));
    assert!(painted(cx, "selected-2"));
    assert!(!painted(cx, "nothing-selected"));

    // Plain fields, not signals: the next render must pick them up.
    host.update(cx, |host, cx| {
        host.mode = Mode::Wide;
        host.rows.push(4);
        cx.notify();
    });
    draw(cx);

    assert_eq!(cx.debug_bounds("mode").unwrap().size.width, px(90.));
    assert!(painted(cx, "row-4"));
}

#[gpui::test]
fn row_components_keep_state_across_reorders_and_drop_it_on_removal(cx: &mut gpui::TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| Host::new(cx));

    draw(cx);

    let log = cx.read(|cx| host.read(cx).log.clone());

    assert_eq!((log.setups.get(), log.cleanups.get()), (3, 0));

    host.update(cx, |host, cx| {
        host.rows.reverse();
        cx.notify();
    });
    draw(cx);

    assert_eq!((log.setups.get(), log.cleanups.get()), (3, 0));

    host.update(cx, |host, cx| {
        host.rows.retain(|row| *row != 2);
        cx.notify();
    });
    draw(cx);

    assert_eq!((log.setups.get(), log.cleanups.get()), (3, 1));

    // A removed key starts over.
    host.update(cx, |host, cx| {
        host.rows.push(2);
        cx.notify();
    });
    draw(cx);

    assert_eq!((log.setups.get(), log.cleanups.get()), (4, 1));
}

#[gpui::test]
fn signals_read_while_rendering_re_render_the_host(cx: &mut gpui::TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| Host::new(cx));

    draw(cx);

    assert!(painted(cx, "even"));

    let renders = cx.read(|cx| host.read(cx).renders);
    let (ncx, count) = cx.read(|cx| host.read(cx).signal.borrow().clone().unwrap());

    // Written outside any view event handler.
    count.set(&ncx, 1);
    cx.run_until_parked();

    assert!(cx.read(|cx| host.read(cx).renders) > renders);
    draw(cx);
    assert!(!painted(cx, "even"));

    // Written by a portable handler on a hosted button.
    click(cx, "bump");

    assert_eq!(count.get(&ncx), 2);
    assert!(painted(cx, "even"));

    // Each render subscribes afresh and leaves no observer behind.
    let renders = cx.read(|cx| host.read(cx).renders);

    cx.run_until_parked();
    assert_eq!(cx.read(|cx| host.read(cx).renders), renders);
}

#[gpui::test]
fn releasing_the_entity_disposes_its_hosted_state(cx: &mut gpui::TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| Host::new(cx));

    draw(cx);

    let log = cx.read(|cx| host.read(cx).log.clone());
    let (ncx, count) = cx.read(|cx| host.read(cx).signal.borrow().clone().unwrap());

    drop(host);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();

    assert_eq!(log.cleanups.get(), 3);
    assert!(!count.is_alive(&ncx));
}

#[gpui::test]
fn gpui_focus_key_context_and_key_hooks_reach_the_element(cx: &mut gpui::TestAppContext) {
    let (host, cx) = cx.add_window_view(|_, cx| Host::new(cx));

    draw(cx);

    cx.update(|window, cx| {
        let focus = host.read(cx).focus.clone();

        window.focus(&focus, cx);
    });
    draw(cx);
    cx.simulate_keystrokes("x");

    assert_eq!(cx.read(|cx| host.read(cx).keys.clone()), ["x"]);
}

/// Portable markup reached through the application facade, which re-exports
/// everything the lowering names.
#[rake::component]
fn Stacked<B: Backend>(count: Signal<u32>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class="flex flex-col gap-4">
            for row in 0..count.get(cx) {
                <div id={row} class="h-4" />
            }
            if count.get(cx) > 9 {
                <span>"Many"</span>
            }
            // rake-lint: allow(view-button-label) A portable button takes its name from its computed label.
            <button class="h-4" on:click={|_| {}}>"Rows " {count.get(cx)}</button>
        </div>
    }
}

struct Stack;

impl gpui::Render for Stack {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);
        let rows = setup.signal(3_u32);

        rake::view!(gpui setup =>
            <div class="flex flex-col">
                <div
                    class="flex flex-col"
                    gpui:style={|element| element.debug_selector(|| "stack".into())}
                >
                    <Stacked count={rows} />
                </div>
            </div>
        )
    }
}

#[gpui::test]
fn keyed_rows_and_an_empty_branch_follow_the_parent_gap(cx: &mut gpui::TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Stack);

    draw(cx);

    // Three rows and the button, 16px each, with three gaps of 16px.
    assert_eq!(cx.debug_bounds("stack").unwrap().size.height, px(112.));
}
