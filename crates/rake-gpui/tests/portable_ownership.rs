//! A portable runtime is freed once nothing that renders it is left.

use portable_counter::{Counter, CounterControl, CounterProps};
use rake_gpui::gpui::{self, TestAppContext};
use rake_gpui::portable::{GpuiBackend, GpuiHooks, PortableRoot};
use rake_gpui::portable_direct::{DirectRoot, GpuiDirectBackend};
use rake_view_core::portable::{Backend, Setup, SourceLocation};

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
fn closing_the_window_frees_a_tree_root_runtime(cx: &mut TestAppContext) {
    let (runtime, handle) = cx.update(|app| GpuiHooks::new(app).runtime_with_handle());
    let weak = runtime.downgrade();
    let mut ncx = runtime.root_cx();
    let value = ncx.signal(0_u32);
    let mut setup = Setup::<GpuiBackend>::new(ncx.clone(), ());

    let view = GpuiBackend::bound_text(&mut setup, SourceLocation::new("test", 0, 0), move |cx| {
        value.get(cx).to_string()
    });

    let window = cx.add_window(move |_, _| PortableRoot::new(runtime, view));
    let root = window.root(cx).expect("the window has a root");

    handle.track_root(&root);
    value.set(&ncx, 1);
    cx.run_until_parked();

    drop(root);
    drop(setup);
    drop(ncx);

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
