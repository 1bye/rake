//! One zgx window driven by Rake's headless router, managed work and services.

use std::error::Error;
use std::time::Duration;

use rake_core::control::CommandError;
use rake_core::diagnostics::Collector;
use rake_core::http::{HttpClient, HttpConfig};
use rake_core::router::{MountError, PreparedPage};
use rake_core::services::{ServiceRegistry, Services};
use rake_core::storage::{MemoryBackend, Store};
use rake_core::tasks::{TaskError, TaskState};
use rake_core::{Command, Route, data};
use rake_zgx::zgx::compose::component;
use rake_zgx::{App, ZgxMountContext, ZgxRouteMount};

const APPLICATION_ID: &str = "example.zgx-hello";
const ENDPOINT: &str = "https://example.com/";
const LAST_STATUS_KEY: &str = "last-status";

#[derive(Clone, Debug, Eq, PartialEq, Route)]
enum Destination {
    #[route(id = "status", path = "/status")]
    Status,
}

#[data(schema)]
#[derive(Command)]
#[command(id = "spike.last-status", output = Option<u16>, capability = Headless)]
struct LastStatus;

#[data(schema)]
#[derive(Command)]
#[command(id = "spike.fetch", output = (), capability = Headless)]
struct FetchStatus;

fn main() -> Result<(), Box<dyn Error>> {
    let store = Store::<u16>::new(MemoryBackend::new());
    let collector = Collector::new(64);
    let services = Services::from_config(
        HttpConfig::new().timeout(Duration::from_secs(5)),
        collector,
        ServiceRegistry::new().with(store.clone())?,
    )?;
    let mount = StatusMount {
        services: services.clone(),
        store,
    };
    let app = App::builder(mount)
        .services(services.registry())
        .window_options(rake_zgx::zgx_desktop::WindowOptions {
            title: "Rake zgx hello".into(),
            width: 480.,
            height: 240.,
            ..Default::default()
        })
        .build()?;

    app.client()
        .commands()
        .register::<LastStatus, _, _>(|_, context| async move {
            let store = context
                .services
                .get::<Store<u16>>()
                .map_err(|error| CommandError::Failed(error.to_string()))?;

            store
                .get(LAST_STATUS_KEY)
                .await
                .map_err(|error| CommandError::Failed(error.to_string()))
        })?;

    app.client()
        .commands()
        .register::<FetchStatus, _, _>(|_, context| async move {
            let store = context
                .services
                .get::<Store<u16>>()
                .map_err(|error| CommandError::Failed(error.to_string()))?;
            let http = context
                .http()
                .map_err(|error| CommandError::Failed(error.to_string()))?;
            let task = context
                .app
                .tasks()
                .spawn("Fetch HTTP status", fetch(http, (*store).clone()))
                .map_err(|error| CommandError::Failed(error.to_string()))?;

            match task.wait().await {
                Ok(TaskState::Completed) => Ok(()),
                Ok(TaskState::Failed(error)) | Err(error) => {
                    Err(CommandError::Failed(error.to_string()))
                }
                Ok(state) => Err(CommandError::Failed(format!(
                    "request ended without completing ({state:?})"
                ))),
            }
        })?;

    let control = (std::env::var("RAKE_DEV_CONTROL").as_deref() == Ok("1"))
        .then(|| app.local_control(APPLICATION_ID, &rake_core::control::local::directory()))
        .transpose()?;

    app.run_with_control(Destination::Status, control)?;

    Ok(())
}

struct StatusMount {
    services: Services,
    store: Store<u16>,
}

impl ZgxRouteMount<Destination> for StatusMount {
    fn mount(
        &self,
        _destination: &Destination,
        _prepared: PreparedPage,
        context: ZgxMountContext<Destination>,
    ) -> Result<rake_zgx::zgx::compose::View, MountError> {
        let runtime = context.runtime;
        let route = runtime.signal(format!(
            "Route status · {} · {}",
            context.window_id, context.entry_id
        ));
        let status = runtime.signal(String::from("No request yet."));
        let busy = runtime.signal(false);
        let scope = context
            .navigator
            .router()
            .ok_or_else(|| MountError("router is not available".into()))?
            .app()
            .tasks();
        let services = self.services.clone();
        let store = self.store.clone();

        Ok(component(move |cx| {
            let tasks = cx.tasks();
            let shown = status.clone();
            let fetching = busy.clone();

            rake::view!(zgx =>
                <div class="p-6 gap-3">
                    {route.get()}
                    "https://example.com/"
                    <button
                        aria-label="Fetch HTTP status"
                        disabled={fetching.get()}
                        on:click={
                            move || {
                                let work = scope.spawn(
                                    "Fetch HTTP status",
                                    fetch(services.http(), store.clone())
                                );
                                let task = match work {
                                    Ok(task) => task,
                                    Err(error) => {
                                        status.set(error.to_string());
                                        return;
                                    }
                                };

                                busy.set(true);
                                status.set("Fetching…".into());
                                let (status, busy, store, collector) = (
                                    status.clone(),
                                    busy.clone(),
                                    store.clone(),
                                    services.diagnostics(),
                                );
                                let tasks = tasks.clone();

                                tasks.spawn(async move {
                                    let message = match task.wait().await {
                                        Ok(TaskState::Completed) => {
                                            match store.get(LAST_STATUS_KEY).await {
                                                Ok(Some(code)) => format!(
                                                    "HTTP {code} · {} HTTP diagnostic records",
                                                    collector.snapshot().records.len()
                                                ),
                                                Ok(None) => {
                                                    "The completed request has no stored status."
                                                        .into()
                                                }
                                                Err(error) => error.to_string(),
                                            }
                                        }
                                        Ok(TaskState::Failed(error)) | Err(error) =>
                                            error.to_string(),
                                    Ok(state) => format!("Request ended ({state:?})"),
                                };
                                status.set(message);
                                busy.set(false);
                            });
                        }}
                    >
                        "Fetch HTTP status"
                    </button>
                    {shown.get()}
                </div>
            )
        }))
    }
}

async fn fetch(http: HttpClient, store: Store<u16>) -> Result<(), TaskError> {
    let response = http.request("HEAD", ENDPOINT).send().await?;
    let status = response.status();
    response.bytes().await?;

    store
        .set(LAST_STATUS_KEY, &status)
        .await
        .map_err(|error| TaskError::Failed(error.to_string()))
}
