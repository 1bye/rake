//! GPUI leaf: names the concrete backend and opens one window.

use std::cell::OnceCell;
use std::error::Error;
use std::rc::Rc;

use portable_counter::{Counter, CounterControl};
use rake::control::CommandError;
use rake::gpui::{Bounds, WindowBounds, WindowOptions, point, px, size};
use rake::portable::portable::{Cx, Runtime, Setup};
use rake::portable::{GpuiBackend, GpuiHooks, PortableRoot};

const APPLICATION_ID: &str = "example.portable-counter-gpui";

#[rake::data(schema)]
#[derive(rake::Command)]
#[command(id = "counter.increment", output = String, capability = Headless)]
struct Increment;

#[rake::data(schema)]
#[derive(rake::Command)]
#[command(id = "counter.add-row", output = String, capability = Headless)]
struct AddRow;

#[rake::data(schema)]
#[derive(rake::Command)]
#[command(id = "counter.reverse", output = String, capability = Headless)]
struct Reverse;

#[rake::data(schema)]
#[derive(rake::Command)]
#[command(id = "counter.remove", output = String, capability = Headless)]
struct Remove;

#[rake::data(schema)]
#[derive(rake::Command)]
#[command(id = "counter.state", output = String, capability = Headless)]
struct State;

type SharedState = Rc<OnceCell<(Runtime, CounterControl)>>;

fn operate(
    shared: &SharedState,
    action: impl FnOnce(&CounterControl, &mut Cx) -> Option<String>,
) -> Result<String, CommandError> {
    let Some((runtime, control)) = shared.get().cloned() else {
        return Err(CommandError::Failed("counter view is not mounted".into()));
    };

    let mut cx = runtime.root_cx();
    let state = action(&control, &mut cx);

    runtime.flush();

    state.ok_or_else(|| CommandError::Failed("counter control is not installed".into()))
}

fn main() -> Result<(), Box<dyn Error>> {
    let shared: SharedState = Rc::new(OnceCell::new());

    let app = rake::App::new(APPLICATION_ID)
        .control(rake::control::ControlConfig::FromEnvironment)
        .window_options(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(80.), px(100.)),
                size: size(px(420.0), px(520.0)),
            })),
            ..Default::default()
        });

    let increment = shared.clone();

    let app = app.command::<Increment, _, _>(move |_, _| {
        let shared = increment.clone();

        async move { operate(&shared, |control, cx| control.increment(cx)) }
    })?;

    let add_row = shared.clone();

    let app = app.command::<AddRow, _, _>(move |_, _| {
        let shared = add_row.clone();

        async move { operate(&shared, |control, cx| control.add_row(cx)) }
    })?;

    let reverse = shared.clone();

    let app = app.command::<Reverse, _, _>(move |_, _| {
        let shared = reverse.clone();

        async move { operate(&shared, |control, cx| control.reverse(cx)) }
    })?;

    let remove = shared.clone();

    let app = app.command::<Remove, _, _>(move |_, _| {
        let shared = remove.clone();

        async move { operate(&shared, |control, cx| control.remove_row(cx)) }
    })?;

    let query = shared.clone();

    let app = app.command::<State, _, _>(move |_, _| {
        let shared = query.clone();

        async move { operate(&shared, |control, cx| control.state(cx)) }
    })?;

    app.root(move |_, window, cx| {
        use rake::gpui::AppContext as _;

        let control = CounterControl::default();
        let (runtime, handle) = GpuiHooks::new(cx).runtime_with_handle();
        let mut ncx = runtime.root_cx();

        ncx.provide(control.clone());
        rake::portable::theme::install(
            cx,
            window,
            runtime.clone(),
            rake::portable::theme::ModePreference::System,
        );

        let mut setup = Setup::<GpuiBackend>::new(ncx, ());
        let view = Counter::<GpuiBackend>::new().instantiate(&mut setup);
        let _ = shared.set((runtime.clone(), control));

        let root = cx.new(|_| PortableRoot::new(runtime, view));

        handle.track_root(&root);

        root.into()
    })
    .run()?;

    Ok(())
}
