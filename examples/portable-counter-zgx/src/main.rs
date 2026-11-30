//! zgx entry point for the portable counter prototype.

use std::error::Error;

use rake_core::control::CommandError;
use rake_core::router::{MountError, PreparedPage};
use rake_core::{Command, Route, data};
use rake_portable_counter::{CounterModel, Row, counter_view};
use rake_view_portable::{Runtime, Theme};
use rake_zgx::portable::ZgxPortableBackend;
use rake_zgx::{App, ZgxMountContext, ZgxRouteMount};

const APPLICATION_ID: &str = "dev.rake.portable-counter-zgx";

#[data(schema)]
#[derive(Command)]
#[command(id = "portable-counter.drive", output = CounterState, capability = Headless)]
struct DriveCounter {
    action: String,
}

#[data(schema)]
struct CounterState {
    count: i32,
    rows: Vec<u32>,
}

fn counter_state(
    count: &rake_view_portable::Signal<i32>,
    rows: &rake_view_portable::Signal<Vec<Row>>,
) -> CounterState {
    CounterState {
        count: count.get(),
        rows: rows.get().iter().map(|row| row.id).collect(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Route)]
enum Destination {
    #[route(id = "counter", path = "/counter")]
    Counter,
}

struct CounterRoute {
    model: CounterModel,
    theme: Theme,
}

impl ZgxRouteMount<Destination> for CounterRoute {
    fn mount(
        &self,
        _destination: &Destination,
        _prepared: PreparedPage,
        context: ZgxMountContext<Destination>,
    ) -> Result<rake_zgx::zgx::compose::View, MountError> {
        let backend = ZgxPortableBackend::new(context.runtime);

        Ok(counter_view(&backend, &self.model, self.theme))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let runtime = Runtime::new();
    let mount = CounterRoute {
        model: CounterModel::new(runtime),
        theme: Theme::dark(),
    };

    let count = mount.model.count.clone();
    let rows = mount.model.rows.clone();
    let next_id = mount.model.next_id.clone();

    let app = App::builder(mount)
        .window_options(rake_zgx::zgx_desktop::WindowOptions {
            title: "Rake portable counter · zgx".into(),
            width: 620.,
            height: 360.,
            ..Default::default()
        })
        .build()?;

    app.client().commands().register::<DriveCounter, _, _>({
        let count = count.clone();
        let rows = rows.clone();
        let next_id = next_id.clone();

        move |arguments, _| {
            let count = count.clone();
            let rows = rows.clone();
            let next_id = next_id.clone();

            async move {
                match arguments.action.as_str() {
                    "increment" => count.update(|value| *value += 1),
                    "add-row" => {
                        let id = next_id.get();

                        next_id.update(|value| *value += 1);
                        rows.update(|rows| rows.push(Row { id }));
                    }
                    "remove-row" => rows.update(|rows| {
                        if rows.len() > 1 {
                            rows.pop();
                        }
                    }),
                    "reverse-rows" => rows.update(|rows| rows.reverse()),
                    "state" => {}
                    action => {
                        return Err(CommandError::Failed(format!(
                            "unknown portable counter action: {action}"
                        )));
                    }
                }

                Ok(counter_state(&count, &rows))
            }
        }
    })?;

    let control = (std::env::var("RAKE_DEV_CONTROL").as_deref() == Ok("1"))
        .then(|| app.local_control(APPLICATION_ID, &rake_core::control::local::directory()))
        .transpose()?;

    app.run_with_control(Destination::Counter, control)?;

    Ok(())
}
