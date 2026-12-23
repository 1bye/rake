//! Portable-backend (`GpuiDirectBackend`) variants of the row workloads.
//!
//! Mirrors the entity-component scenarios through `#[rake::component]` on
//! `Backend`-generic components mounted by `DirectRoot`, so the numbers gate
//! the portable lowering against the GPUI-native paths (design risk 6).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use rake::gpui::{self, WindowHandle};
use rake::portable::{Backend, Cx as PortableCx, GpuiHooks, Signal as PortableSignal};
use rake::portable_direct::{DirectRoot, GpuiDirectBackend};
use serde_json::json;

use super::{ALLOCATIONS, LIVE_BYTES, RENDERER, draw, percentiles};

#[derive(Clone, Default)]
struct PortableControl {
    inner: Rc<RefCell<PortableControlInner>>,
}

#[derive(Default)]
struct PortableControlInner {
    rows: Option<PortableSignal<Vec<u32>>>,
    next: Option<PortableSignal<u32>>,
    values: HashMap<u32, Vec<PortableSignal<i32>>>,
    rendered: HashMap<u32, PortableSignal<i32>>,
}

impl PortableControl {
    fn install(&self, rows: PortableSignal<Vec<u32>>, next: PortableSignal<u32>) {
        let mut inner = self.inner.borrow_mut();

        inner.rows = Some(rows);
        inner.next = Some(next);
    }

    fn register(&self, row: u32, values: Vec<PortableSignal<i32>>, rendered: PortableSignal<i32>) {
        let mut inner = self.inner.borrow_mut();

        inner.values.insert(row, values);
        inner.rendered.insert(row, rendered);
    }

    fn unregister(&self, row: u32) {
        let mut inner = self.inner.borrow_mut();

        inner.values.remove(&row);
        inner.rendered.remove(&row);
    }

    fn row_ids(&self, cx: &PortableCx) -> Vec<u32> {
        self.inner
            .borrow()
            .rows
            .map(|rows| rows.get(cx))
            .unwrap_or_default()
    }

    fn change(&self, cx: &PortableCx, scenario: &str, count: usize) -> bool {
        let (rows, next) = {
            let inner = self.inner.borrow();

            match (inner.rows, inner.next) {
                (Some(rows), Some(next)) => (rows, next),
                _ => return false,
            }
        };

        match scenario {
            "mount" | "cycle" => {
                rows.set(cx, Vec::new());

                for _ in 0..count {
                    let value = next.get(cx);

                    rows.update(cx, |rows| rows.push(value));
                    next.update(cx, |next| *next += 1);
                }
            }
            "reorder" => {
                rows.update(cx, |rows| {
                    rows.reverse();
                    rows.pop();
                });

                let value = next.get(cx);

                rows.update(cx, |rows| rows.push(value));
                next.update(cx, |next| *next += 1);
            }
            _ => return false,
        }

        true
    }

    fn bump(&self, cx: &PortableCx, row: u32) -> bool {
        let value = self
            .inner
            .borrow()
            .values
            .get(&row)
            .and_then(|values| values.first().copied());

        value
            .and_then(|value| value.update(cx, |value| *value += 1))
            .is_some()
    }

    fn rendered(&self, cx: &PortableCx, row: u32) -> Option<i32> {
        self.inner
            .borrow()
            .rendered
            .get(&row)
            .map(|rendered| rendered.get(cx))
    }

    fn signals_alive(&self, cx: &PortableCx) -> bool {
        self.inner
            .borrow()
            .rendered
            .values()
            .any(|rendered| rendered.is_alive(cx))
    }
}

/// Row text computations, by both draws and reactive effects.
static COMPUTES: AtomicUsize = AtomicUsize::new(0);

/// Records the rendered value into `rendered` and returns it for display.
fn record_render(cx: &PortableCx, rendered: PortableSignal<i32>, value: i32) -> i32 {
    rendered.set(cx, value);
    COMPUTES.fetch_add(1, Ordering::Relaxed);

    value
}

#[rake::component]
fn PortableRow<B: Backend>(
    row: u32,
    signals: usize,
    control: PortableControl,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    let mut values = Vec::with_capacity(signals);

    for _ in 0..signals {
        values.push(cx.signal(0_i32));
    }

    let rendered = cx.signal(0_i32);

    control.register(row, values.clone(), rendered);

    let total = cx.memo(move |cx| values.iter().map(|value| value.get(cx)).sum::<i32>());
    cx.cx().on_cleanup({
        let control = control.clone();

        move || control.unregister(row)
    });

    rake::view! { cx =>
        <div class="w-12 h-4">{record_render(cx, rendered, total.get(cx))}</div>
    }
}

#[rake::component]
fn PortableBench<B: Backend>(
    signals: usize,
    control: PortableControl,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    let rows = cx.signal(Vec::<u32>::new());
    let next = cx.signal(0_u32);

    control.install(rows, next);

    rake::view! { cx =>
        <div class="flex flex-wrap w-[960px]">
            for row in rows.get(cx) {
                <PortableRow
                    id={row}
                    row={row}
                    signals={signals}
                    control={control.clone()}
                />
            }
        </div>
    }
}

fn bump_values(scenario: &str, control: &PortableControl, cx: &PortableCx) -> Option<Vec<u32>> {
    let rows = control.row_ids(cx);
    let count = match scenario {
        "leaf" => rows.len().min(1),
        "all" => rows.len(),
        _ => return None,
    };

    for row in &rows[..count] {
        assert!(control.bump(cx, *row), "row signal must stay alive");
    }

    Some(rows[..count].to_vec())
}

pub fn measure(scenario: &str, count: usize, signals: usize, samples: usize) {
    assert!(matches!(
        scenario,
        "mount" | "parent" | "leaf" | "all" | "reorder" | "cycle" | "signals"
    ));

    let mut cx = gpui::TestAppContext::single();

    let (runtime, ambient, ncx, control, _handle) = cx.update(|app| {
        let hooks = GpuiHooks::new(app);
        let ambient = hooks.ambient();
        let (runtime, handle) = hooks.runtime_with_handle();
        let ncx = runtime.root_cx();
        let control = PortableControl::default();

        (runtime, ambient, ncx, control, handle)
    });

    let root_ncx = ncx.clone();
    let root_control = control.clone();

    let window: WindowHandle<DirectRoot> = cx.add_window(move |_, _| {
        DirectRoot::new(root_ncx, ambient, move |setup| {
            PortableBench::<GpuiDirectBackend>::new(PortableBenchProps {
                signals,
                control: root_control.clone(),
            })
            .instantiate(setup)
        })
    });

    cx.run_until_parked();
    draw(&mut cx, window);
    let baseline = LIVE_BYTES.load(Ordering::Relaxed);

    assert!(control.change(&ncx, "mount", count));
    cx.run_until_parked();
    draw(&mut cx, window);
    let after_mount = LIVE_BYTES.load(Ordering::Relaxed) - baseline;

    let mut times = Vec::with_capacity(samples);
    let mut allocations = 0;

    for iteration in 0..samples + 5 {
        let computed = COMPUTES.load(Ordering::Relaxed);
        let before = ALLOCATIONS.load(Ordering::Relaxed);
        let start = Instant::now();
        let updated_rows = match scenario {
            "leaf" | "all" => bump_values(scenario, &control, &ncx).unwrap(),
            "parent" | "signals" => {
                window.update(&mut cx, |_, _, cx| cx.notify()).unwrap();

                Vec::new()
            }
            _ => {
                assert!(control.change(&ncx, scenario, count));

                Vec::new()
            }
        };

        // TestAppContext draws invalidated windows when the update flushes, so
        // an explicit draw here would measure every frame twice.
        cx.run_until_parked();

        let elapsed = start.elapsed().as_secs_f64() * 1e6;
        let allocated = ALLOCATIONS.load(Ordering::Relaxed) - before;

        if matches!(scenario, "parent" | "signals" | "leaf" | "all") {
            assert_eq!(
                COMPUTES.load(Ordering::Relaxed) - computed,
                count + updated_rows.len(),
                "expected one effect per write and one draw per update"
            );
        }

        for row in &updated_rows {
            assert_eq!(
                control.rendered(&ncx, *row),
                Some((iteration + 1) as i32),
                "updated row must render its current value"
            );
        }

        cx.run_until_parked();

        if iteration >= 5 {
            times.push(elapsed);
            allocations += allocated;
        }
    }

    assert!(control.change(&ncx, "cycle", 0));
    cx.run_until_parked();
    draw(&mut cx, window);
    draw(&mut cx, window);
    cx.run_until_parked();

    let signals_alive = control.signals_alive(&ncx);

    drop(control);
    runtime.flush();
    cx.run_until_parked();

    let retained = LIVE_BYTES.load(Ordering::Relaxed) - baseline;
    let (p50, p95) = percentiles(&mut times);

    println!(
        "{}",
        json!({
            "renderer": RENDERER, "backend": "TestAppContext", "variant": "Portable", "scenario": scenario,
            "instances": count, "signals": signals, "samples": samples,
            "p50_us": p50, "p95_us": p95,
            "allocations_per_sample": allocations as f64 / samples as f64,
            "live_after_mount_bytes": after_mount, "retained_after_unmount_bytes": retained,
            "initial_handles_disposed": !signals_alive
        })
    );
    assert!(
        !signals_alive,
        "component retained row signals after unmount"
    );
}
