//! zgx leaf: names the concrete backend and opens one window.

use std::cell::OnceCell;
use std::error::Error;
use std::rc::Rc;

use portable_counter::{Counter, CounterControl, CounterProps};
use rake_core::control::CommandError;
use rake_core::router::{MountError, PreparedPage};
use rake_core::{Command, Route, data};
use rake_reactive::{Cx, Runtime};
use rake_zgx::portable::{ZgxBackend, ZgxHooks};
use rake_zgx::{App, ZgxMountContext, ZgxRouteMount};

const APPLICATION_ID: &str = "example.portable-counter-zgx";

#[derive(Clone, Debug, Eq, PartialEq, Route)]
enum Destination {
    #[route(id = "counter", path = "/counter")]
    Counter,
}

#[data(schema)]
#[derive(Command)]
#[command(id = "counter.increment", output = String, capability = Headless)]
struct Increment;

#[data(schema)]
#[derive(Command)]
#[command(id = "counter.add-row", output = String, capability = Headless)]
struct AddRow;

#[data(schema)]
#[derive(Command)]
#[command(id = "counter.reverse", output = String, capability = Headless)]
struct Reverse;

#[data(schema)]
#[derive(Command)]
#[command(id = "counter.remove", output = String, capability = Headless)]
struct Remove;

#[data(schema)]
#[derive(Command)]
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

struct CounterMount {
    shared: SharedState,
}

impl ZgxRouteMount<Destination> for CounterMount {
    fn mount(
        &self,
        _destination: &Destination,
        _prepared: PreparedPage,
        context: ZgxMountContext<Destination>,
    ) -> Result<rake_zgx::zgx::compose::View, MountError> {
        let tasks = context
            .tasks
            .ok_or_else(|| MountError("the zgx window task spawner is unavailable".into()))?;
        let runtime = ZgxHooks::new(tasks).runtime();
        let control = CounterControl::default();
        let mut ncx = runtime.root_cx();

        ncx.provide(control.clone());
        // The zgx desktop host reports system appearance; the bridge
        // resolves ModePreference::System against it.
        rake_zgx::portable::theme::install(
            &mut ncx,
            &context.runtime,
            rake_zgx::portable::theme::ModePreference::System,
        );

        // portable::mount routes construction through Backend::root, whose
        // retained guard disposes the neutral owner subtree on unmount.
        let view =
            rake_zgx::portable::mount::<ZgxBackend>(&runtime, context.runtime.clone(), |setup| {
                Counter::<ZgxBackend>::new(CounterProps {}).instantiate(setup)
            });

        self.shared
            .set((runtime, control))
            .map_err(|_| MountError("counter control is already installed".into()))?;

        Ok(view)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let shared: SharedState = Rc::new(OnceCell::new());
    let app = App::builder(CounterMount {
        shared: shared.clone(),
    })
    .window_options(rake_zgx::zgx_desktop::WindowOptions {
        title: "Portable counter zgx".into(),
        width: 420.,
        height: 520.,
        ..Default::default()
    })
    .build()?;

    let increment = shared.clone();
    app.client()
        .commands()
        .register::<Increment, _, _>(move |_, _| {
            let shared = increment.clone();

            async move { operate(&shared, |control, cx| control.increment(cx)) }
        })?;
    let add_row = shared.clone();
    app.client()
        .commands()
        .register::<AddRow, _, _>(move |_, _| {
            let shared = add_row.clone();

            async move { operate(&shared, |control, cx| control.add_row(cx)) }
        })?;
    let reverse = shared.clone();
    app.client()
        .commands()
        .register::<Reverse, _, _>(move |_, _| {
            let shared = reverse.clone();

            async move { operate(&shared, |control, cx| control.reverse(cx)) }
        })?;
    let remove = shared.clone();
    app.client()
        .commands()
        .register::<Remove, _, _>(move |_, _| {
            let shared = remove.clone();

            async move { operate(&shared, |control, cx| control.remove_row(cx)) }
        })?;
    let query = shared.clone();
    app.client()
        .commands()
        .register::<State, _, _>(move |_, _| {
            let shared = query.clone();

            async move { operate(&shared, |control, cx| control.state(cx)) }
        })?;

    let control = (std::env::var("RAKE_DEV_CONTROL").as_deref() == Ok("1"))
        .then(|| app.local_control(APPLICATION_ID, &rake_core::control::local::directory()))
        .transpose()?;

    app.run_with_control(Destination::Counter, control)?;

    Ok(())
}
