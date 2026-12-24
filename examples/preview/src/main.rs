//! Native preview fixture: real behind-window blur, an atomic click and a scroll container.
//!
//! The screen is a portable component in [`view`]. This host keeps what needs a
//! GPUI window: the backdrop, the palette and the cover window of the tests.

use rake::gpui::prelude::*;
use rake::gpui::{self, App, Context, IntoElement, Render, Window, WindowOptions};
use rake::portable::Color;
use rake::portable::theme::{self, ModePreference, Palette, Theme};

mod view;

use view::{PreviewScreen, PreviewScreenProps};

// Native regression fixture: fully cover the inspected window without hiding it.
#[cfg(feature = "devtools")]
struct Cover;

#[cfg(feature = "devtools")]
impl Render for Cover {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::div().size_full().bg(gpui::rgb(0x182330))
    }
}

// snippet:palette
/// Installs the fixture's palette. Its surfaces are translucent, so the native
/// window backdrop shows through them.
fn install_palette(window: &mut Window, cx: &mut App) {
    let runtime = rake::portable::gpui::runtime(cx);
    let mut dark = Theme::dark();

    dark.colors.surface = Color::rgba(0x15, 0x23, 0x32, 0x66);
    dark.colors.surface_raised = Color::rgba(0x30, 0x47, 0x66, 0x88);
    dark.colors.ink = Color::rgb(0xff, 0xff, 0xff);
    dark.colors.accent = Color::rgb(0x28, 0x57, 0xa4);

    // The fixture is always dark. Under `ModePreference::System` it would take
    // the light theme of the palette in a light appearance.
    let palette = Palette {
        dark,
        ..Palette::default()
    };

    theme::install_palette(cx, window, runtime, ModePreference::Dark, palette);
}
// end snippet

struct Preview {
    /// The backdrop last asked of the window.
    blurred: bool,
}

// snippet:window-effect
impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut setup = rake::portable::gpui::setup(window, cx);
        // The component writes this; reading it here renders the host again.
        let blurred = setup.signal(true);
        let wanted = blurred.get(setup.cx());

        if wanted != self.blurred {
            let appearance = if wanted {
                gpui::WindowBackgroundAppearance::Blurred
            } else {
                gpui::WindowBackgroundAppearance::Opaque
            };

            self.blurred = wanted;
            window.defer(cx, move |window, _| {
                window.set_background_appearance(appearance);
            });
        }

        rake::view!(gpui setup =>
            <PreviewScreen blurred={blurred} />
        )
    }
}
// end snippet

fn main() -> Result<(), rake::AppError> {
    #[cfg(feature = "devtools")]
    if std::env::var_os("RAKE_PREVIEW_TEST_COVER").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return rake::App::new("com.example.rake.preview.cover")
            .window_options(WindowOptions {
                kind: gpui::WindowKind::Floating,
                window_bounds: Some(gpui::WindowBounds::Maximized(gpui::Bounds {
                    origin: gpui::point(gpui::px(60.), gpui::px(80.)),
                    size: gpui::size(gpui::px(800.), gpui::px(640.)),
                })),
                ..Default::default()
            })
            .root(|_, _, cx| cx.new(|_| Cover).into())
            .run();
    }

    rake::App::new("com.example.rake.preview")
        .control(rake::control::ControlConfig::FromEnvironment)
        .window_options(WindowOptions {
            window_background: gpui::WindowBackgroundAppearance::Blurred,
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: gpui::point(gpui::px(80.), gpui::px(100.)),
                size: gpui::size(gpui::px(760.), gpui::px(600.)),
            })),
            ..Default::default()
        })
        .root(|_, window, cx| {
            install_palette(window, cx);

            cx.new(|_| Preview { blurred: true }).into()
        })
        .run()
}
