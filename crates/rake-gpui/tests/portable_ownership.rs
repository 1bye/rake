//! A portable runtime is freed once nothing that renders it is left.

use portable_counter::{Counter, CounterControl, CounterProps};
use rake_gpui::gpui::{self, TestAppContext};
use rake_gpui::portable::GpuiHooks;
use rake_gpui::portable_direct::{DirectRoot, GpuiDirectBackend};

#[gpui::test]
fn closing_the_window_frees_a_direct_root_runtime(cx: &mut TestAppContext) {
    let (runtime, ambient) = cx.update(|app| {
        let hooks = GpuiHooks::new(app);
        let ambient = hooks.ambient();

        (hooks.runtime(), ambient)
    });

    let weak = runtime.downgrade();
    let mut ncx = runtime.root_cx();
    let control = CounterControl::default();

    ncx.provide(control.clone());

    let root_ncx = ncx.clone();

    // Bound text, buttons, keyed rows, conditionals and nested component roots.
    let window = cx.add_window(move |_, _| {
        DirectRoot::new(root_ncx, ambient, |setup| {
            Counter::<GpuiDirectBackend>::new(CounterProps {}).instantiate(setup)
        })
    });

    cx.run_until_parked();

    for _ in 0..2 {
        assert!(control.increment(&mut ncx).is_some());
        assert!(control.reverse(&mut ncx).is_some());
        assert!(control.remove_row(&mut ncx).is_some());
        cx.run_until_parked();
    }

    drop(runtime);
    drop(ncx);
    cx.run_until_parked();

    assert!(
        weak.upgrade().is_some(),
        "the mounted root must keep its runtime alive"
    );

    window
        .update(cx, |_, window, _| window.remove_window())
        .expect("the window is open");
    cx.run_until_parked();

    assert!(
        weak.upgrade().is_none(),
        "the runtime outlived every handle and window"
    );
}

#[gpui::test]
fn a_scheduled_flush_after_the_last_handle_is_a_no_op(cx: &mut TestAppContext) {
    let runtime = cx.update(|app| GpuiHooks::new(app).runtime());
    let weak = runtime.downgrade();
    let mut ncx = runtime.root_cx();
    let value = ncx.signal(0_u32);

    ncx.effect(move |cx| {
        let _ = value.get(cx);
    });

    // The effect's first run is still queued on the executor.
    drop(ncx);
    drop(runtime);

    assert!(
        weak.upgrade().is_none(),
        "a queued flush kept the runtime alive"
    );

    cx.run_until_parked();
}
