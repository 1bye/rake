//! zgx window hosting the shared portable widgets.

use std::error::Error;

use portable_widgets::{Gallery, GalleryProps};
use rake_core::Route;
use rake_core::router::{MountError, PreparedPage};
use rake_zgx::portable::theme::{self, ModePreference};
use rake_zgx::portable::{ZgxBackend, ZgxHooks, mount};
use rake_zgx::{App, ZgxMountContext, ZgxRouteMount};

#[derive(Clone, Debug, Eq, PartialEq, Route)]
enum Destination {
    #[route(id = "gallery", path = "/gallery")]
    Gallery,
}

// snippet:mount
struct GalleryMount;

impl ZgxRouteMount<Destination> for GalleryMount {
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
        let mut cx = runtime.root_cx();

        theme::install(&mut cx, &context.runtime, ModePreference::System);

        Ok(mount::<ZgxBackend>(
            &runtime,
            context.runtime.clone(),
            |setup| Gallery::<ZgxBackend>::new(GalleryProps {}).instantiate(setup),
        ))
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    App::builder(GalleryMount)
        .window_options(rake_zgx::zgx_desktop::WindowOptions {
            title: "Portable widgets zgx".into(),
            width: 420.,
            height: 520.,
            ..Default::default()
        })
        .build()?
        .run(Destination::Gallery)?;

    Ok(())
}
// end snippet
