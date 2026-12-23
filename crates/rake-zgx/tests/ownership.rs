//! A portable runtime is freed once nothing that renders it is left.

use portable_counter::{Counter, CounterControl, CounterProps};
use rake_reactive::{Runtime, WeakRuntime};
use rake_view_core::portable::{Backend, Setup, SourceLocation};
use rake_zgx::portable::theme::{self, ModePreference};
use rake_zgx::portable::{ZgxBackend, ZgxHooks, mount};
use rake_zgx::zgx::compose::View;
use rake_zgx::zgx::reactive::Runtime as ZgxRuntime;
use rake_zgx::zgx::task::LocalExecutor;
use rake_zgx::zgx::widgets::Ui;

struct Window {
    zgx: ZgxRuntime,
    ui: Ui,
    executor: LocalExecutor,
}

impl Window {
    fn new() -> Self {
        let zgx = ZgxRuntime::new();
        let ui = Ui::with_runtime(zgx.clone(), 400., 300.);

        Self {
            zgx,
            ui,
            executor: LocalExecutor::new(),
        }
    }

    fn settle(&mut self) {
        for _ in 0..64 {
            self.executor.tick();
            self.zgx.flush();
            self.ui.prepare_frame();

            if !self.executor.has_ready() {
                return;
            }
        }

        panic!("the zgx window did not become idle");
    }

    /// Builds the counter, whose only handle afterwards is the returned view.
    fn counter(&mut self, themed: bool) -> (View, WeakRuntime, CounterControl, Runtime) {
        let runtime = ZgxHooks::headless(&self.executor).runtime();
        let weak = runtime.downgrade();
        let control = CounterControl::default();
        let mut ncx = runtime.root_cx();

        ncx.provide(control.clone());

        if themed {
            theme::install(&mut ncx, &self.zgx, ModePreference::Light);
        }

        let view = mount::<ZgxBackend>(&runtime, self.zgx.clone(), |setup| {
            Counter::<ZgxBackend>::new(CounterProps {}).instantiate(setup)
        });

        (view, weak, control, runtime)
    }

    /// Writes through every reactive node kind while `runtime` is held, then
    /// releases it.
    fn exercise(&mut self, control: &CounterControl, runtime: Runtime) {
        let mut ncx = runtime.root_cx();

        for _ in 0..2 {
            assert!(control.increment(&mut ncx).is_some());
            assert!(control.reverse(&mut ncx).is_some());
            assert!(control.remove_row(&mut ncx).is_some());
            self.settle();
        }
    }
}

#[test]
fn unmounting_frees_the_runtime() {
    for themed in [false, true] {
        let mut window = Window::new();
        let (view, weak, control, runtime) = window.counter(themed);
        let handle = window.ui.mount(view);

        window.settle();
        window.exercise(&control, runtime);

        assert!(
            weak.upgrade().is_some(),
            "the mounted root must keep its runtime alive (themed: {themed})"
        );

        handle.unmount();
        window.settle();

        assert!(
            weak.upgrade().is_none(),
            "the runtime outlived its mounted root (themed: {themed})"
        );
    }
}

#[test]
fn closing_the_window_frees_the_runtime() {
    let mut window = Window::new();
    let (view, weak, control, runtime) = window.counter(false);
    let _handle = window.ui.mount(view);

    window.settle();
    window.exercise(&control, runtime);

    let Window {
        ui, mut executor, ..
    } = window;

    drop(ui);
    executor.tick();

    assert!(weak.upgrade().is_none(), "the runtime outlived its window");
}

#[test]
fn a_view_without_a_root_keeps_the_runtime_while_mounted() {
    let mut window = Window::new();
    let runtime = ZgxHooks::headless(&window.executor).runtime();
    let weak = runtime.downgrade();
    let mut setup = Setup::<ZgxBackend>::new(runtime.root_cx(), window.zgx.clone());
    let value = setup.signal(1_u32);

    let view = ZgxBackend::bound_text(&mut setup, SourceLocation::new("test", 0, 0), move |cx| {
        value.get(cx).to_string()
    });

    drop(setup);
    drop(runtime);

    let handle = window.ui.mount(view);

    window.settle();

    assert!(
        weak.upgrade().is_some(),
        "a mounted bound text must keep its runtime alive"
    );

    handle.unmount();
    window.settle();

    assert!(
        weak.upgrade().is_none(),
        "the runtime outlived its only node"
    );
}

#[test]
fn a_scheduled_flush_after_the_last_handle_is_a_no_op() {
    let mut executor = LocalExecutor::new();
    let runtime = ZgxHooks::headless(&executor).runtime();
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

    executor.tick();
}
