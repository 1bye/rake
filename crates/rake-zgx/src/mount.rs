//! zgx route view construction contracts.

use futures::future::LocalBoxFuture;
use zgx::compose::View;

use rake_core::http::CancellationToken;
use rake_core::router::{
    EntryHandle, EntryId, MountError, Navigator, PreparedPage, Route, WindowId,
};
use rake_core::services::ServiceRegistry;

/// Mount-time inputs supplied to one zgx route view.
///
/// The runtime is zgx's shared application runtime. Create route-local signals
/// from it rather than from a private runtime so zgx effects observe them.
pub struct ZgxMountContext<R: Route> {
    /// Window that owns the mounted entry.
    pub window_id: WindowId,
    /// Stable identity of this history entry.
    pub entry_id: EntryId,
    /// Weak router entry handle valid while the entry is retained.
    pub entry: EntryHandle<R>,
    /// Weak navigator bound to the entry's window and tab.
    pub navigator: Navigator<R>,
    /// zgx's shared reactive runtime for this application.
    pub runtime: zgx::reactive::Runtime,
    /// Local task submission for the window that owns this mount, when attached.
    pub tasks: Option<zgx_desktop::TaskSpawner>,
}

/// Application-provided zgx route factory.
///
/// This trait is experimental. [`prepare`](Self::prepare) performs fallible or
/// asynchronous loading. [`mount`](Self::mount) must construct zgx's declarative
/// view synchronously; zgx mounts and owns the retained nodes later on the UI
/// loop. The returned view may capture signals, services and weak router handles,
/// but must not capture a strong router.
pub trait ZgxRouteMount<R: Route>: 'static {
    /// Prepares owned data after admission and before provisional mounting.
    ///
    /// # Errors
    /// Return an error to abort navigation without changing the committed route.
    fn prepare(
        &self,
        _destination: &R,
        _services: ServiceRegistry,
        _cancellation: CancellationToken,
    ) -> LocalBoxFuture<'static, Result<PreparedPage, MountError>> {
        Box::pin(async { Ok(PreparedPage::empty()) })
    }

    /// Constructs the declarative zgx view for one provisional route entry.
    ///
    /// # Errors
    /// Return an error to abort navigation without changing the committed route.
    fn mount(
        &self,
        destination: &R,
        prepared: PreparedPage,
        context: ZgxMountContext<R>,
    ) -> Result<View, MountError>;
}
