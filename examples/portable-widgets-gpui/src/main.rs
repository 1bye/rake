//! GPUI window hosting the shared portable widgets.

use std::error::Error;

use portable_widgets::{Gallery, GalleryProps};

use rake::gpui::{
    AppContext as _, Bounds, Context, IntoElement, Render, Window, WindowBounds, WindowOptions,
    point, px, size,
};

use rake::portable::theme::{self, ModePreference};

const APPLICATION_ID: &str = "example.portable-widgets-gpui";

// snippet:host
struct GalleryHost;

impl Render for GalleryHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);

        rake::view!(gpui setup =>
            <Gallery/>
        )
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    rake::App::new(APPLICATION_ID)
        .window_options(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(80.), px(100.)),
                size: size(px(420.), px(520.)),
            })),
            ..Default::default()
        })
        .root(|_, window, cx| {
            let runtime = rake::portable::gpui::runtime(cx);

            theme::install(cx, window, runtime, ModePreference::System);

            cx.new(|_| GalleryHost).into()
        })
        .run()?;

    Ok(())
}
// end snippet
