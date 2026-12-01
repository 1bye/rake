//! Public zgx application host and builder.

use std::io;
use std::path::Path;
use std::rc::Rc;

use zgx_desktop::{Application, WindowOptions};

use rake_core::control::RuntimeClient;
use rake_core::control::local::LocalServer;
use rake_core::quit::QuitPhase;
use rake_core::router::{OpenTarget, OperationError, Route, Router, RouterConfig, WindowId};
use rake_core::services::ServiceRegistry;

use crate::driver::Driver;
use crate::host::Host;
use crate::mount::ZgxRouteMount;

/// zgx host construction or event-loop failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Router installation failed before the zgx event loop started.
    #[error(transparent)]
    Router(#[from] OperationError),
    /// Rake diagnostics could not be installed before the event loop started.
    #[error(transparent)]
    Diagnostics(#[from] rake_core::diagnostics::DiagnosticsError),
    /// zgx's desktop event loop failed.
    #[error("zgx application failed: {0}")]
    Zgx(#[source] Box<dyn std::error::Error>),
}

/// Builder for an experimental zgx-hosted Rake application.
pub struct AppBuilder<R: Route> {
    mount: Rc<dyn ZgxRouteMount<R>>,
    config: RouterConfig,
    services: ServiceRegistry,
    application: Application,
    window: WindowOptions,
    new_window_options: Option<Rc<dyn Fn(WindowId) -> WindowOptions>>,
    supports_new_windows: bool,
}

impl<R: Route> AppBuilder<R> {
    /// Supplies the router configuration.
    pub fn router_config(mut self, config: RouterConfig) -> Self {
        self.config = config;
        self
    }

    /// Supplies the typed application service registry.
    pub fn services(mut self, services: ServiceRegistry) -> Self {
        self.services = services;
        self
    }

    /// Supplies a preconfigured zgx application.
    ///
    /// The Rake host still controls its first window options and disables
    /// zgx's unguarded quit-on-last-close behavior.
    pub fn application(mut self, application: Application) -> Self {
        self.application = application;
        self
    }

    /// Supplies the initial window options.
    pub fn window_options(mut self, options: WindowOptions) -> Self {
        self.window = options;
        self
    }

    /// Supplies options for windows opened through `OpenTarget::NewWindow`.
    pub fn new_window_options(
        mut self,
        options: impl Fn(WindowId) -> WindowOptions + 'static,
    ) -> Self {
        self.new_window_options = Some(Rc::new(options));
        self
    }

    /// Enables or disables `OpenTarget::NewWindow` support.
    pub fn supports_new_windows(mut self, supported: bool) -> Self {
        self.supports_new_windows = supported;
        self
    }

    /// Creates the router and zgx host without starting the event loop.
    ///
    /// # Errors
    /// Returns router installation errors, such as a conflicting host installation.
    pub fn build(self) -> Result<App<R>, Error> {
        let driver = Driver::new();
        let window = self.window;
        let new_window_options = self.new_window_options.unwrap_or_else(|| {
            let window = window.clone();

            Rc::new(move |_| window.clone())
        });
        let host = Host::new(
            self.mount,
            driver.downgrade(),
            new_window_options,
            self.supports_new_windows,
        );
        let router = Router::with_route_mount(self.config, self.services, host.clone());

        router.window_host(host.clone())?;
        host.install_navigator(router.navigator());

        Ok(App {
            application: self.application,
            driver,
            host,
            router,
            window: window.clone(),
        })
    }
}

/// A zgx desktop application hosting one Rake router.
///
/// zgx owns the platform event loop. Rake's router and optional local control
/// server run in an application-owned local executor pumped by open zgx windows,
/// so closing the first window does not drop the driver while secondary windows
/// remain open. Closing the final window submits Rake's guarded quit; zgx exits
/// only after that quit reaches `QuitPhase::Ready`.
pub struct App<R: Route> {
    application: Application,
    driver: Driver,
    host: Host<R>,
    router: Router<R>,
    window: WindowOptions,
}

impl<R: Route> App<R> {
    /// Starts a builder using zgx's default application and window options.
    pub fn builder(mount: impl ZgxRouteMount<R>) -> AppBuilder<R> {
        AppBuilder {
            mount: Rc::new(mount),
            config: RouterConfig::default(),
            services: ServiceRegistry::new(),
            application: Application::new(),
            window: WindowOptions::default(),
            new_window_options: None,
            supports_new_windows: true,
        }
    }

    /// Returns the headless router.
    pub fn router(&self) -> &Router<R> {
        &self.router
    }

    /// Returns the local runtime control client.
    pub fn client(&self) -> RuntimeClient<R> {
        self.router.client()
    }

    /// Binds Rake's private local control transport for this application.
    ///
    /// # Errors
    /// Returns the underlying socket or discovery-file error.
    pub fn local_control(&self, application_id: &str, path: &Path) -> io::Result<LocalServer> {
        LocalServer::bind(&self.client(), application_id, path)
    }

    /// Runs the application and opens `initial` in the first window.
    ///
    /// # Errors
    /// Returns zgx event-loop initialization or runtime failures.
    pub fn run(self, initial: R) -> Result<(), Error> {
        self.run_with_control(initial, None)
    }

    /// Runs the application with an optional already-bound local control server.
    ///
    /// # Errors
    /// Returns zgx event-loop initialization or runtime failures.
    pub fn run_with_control(self, initial: R, control: Option<LocalServer>) -> Result<(), Error> {
        // Match the GPUI host: Rake diagnostics own the tracing subscriber, so
        // portable skip-and-warn diagnostics and runtime errors are not silent.
        rake_core::diagnostics::DiagnosticsConfig::new().install()?;

        let initial_window = self.router.snapshot().window_id;
        let router = self.router;
        let host = self.host;
        let driver = self.driver;
        let application = self
            .application
            .window(self.window)
            .quit_on_last_window_close(false);

        application
            .run(move |cx| {
                host.attach_window(initial_window, cx);

                let factory = cx.windows.clone();
                let runtime_driver = router.clone();
                let completion_factory = factory.clone();

                driver.spawn(async move {
                    if let Err(error) = runtime_driver.run().await {
                        tracing::error!(error = %error, "Rake router driver failed");
                    }
                    completion_factory.quit();
                });

                if let Some(control) = control {
                    let client = router.client();

                    driver.spawn(async move {
                        if let Err(error) = control.run(client).await {
                            tracing::error!(error = %error, "Rake local control server failed");
                        }
                    });
                }

                spawn_quit_completion(&driver, router.clone(), host.clone(), factory);

                let opened = router.navigator().open(initial, OpenTarget::NewTab);

                driver.spawn(async move {
                    if let Err(error) = opened.wait().await {
                        tracing::error!(error = %error, "initial Rake route failed to open");
                    }
                });
            })
            .map_err(Error::Zgx)
    }
}

fn spawn_quit_completion<R: Route>(
    driver: &Driver,
    router: Router<R>,
    host: Host<R>,
    factory: zgx_desktop::WindowFactory,
) {
    driver.spawn(async move {
        let mut revision = router.snapshot().revision;

        loop {
            if router.quit_status().phase == QuitPhase::Ready {
                host.close_all_windows();
                factory.quit();
                break;
            }

            revision = router.changed(revision).await;
        }
    });
}
