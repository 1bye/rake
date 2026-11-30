//! GPUI entry point for the portable counter prototype.

use rake::gpui::{self, AppContext, Context, IntoElement, Render, Window};
use rake_portable_counter::{CounterModel, counter_view};
use rake_view_portable::{Runtime, Theme, gpui::GpuiBackend};

struct CounterRoot {
    backend: GpuiBackend,
    model: CounterModel,
    theme: Theme,
}

impl Render for CounterRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        counter_view(&self.backend, &self.model, self.theme)
    }
}

#[rake::app]
fn app() -> rake::App {
    let runtime = Runtime::new();

    rake::App::new("dev.rake.portable-counter")
        .control(rake::control::ControlConfig::FromEnvironment)
        .window_options(gpui::WindowOptions {
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Rake portable counter · GPUI".into()),
                ..Default::default()
            }),
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(gpui::px(120.), gpui::px(120.)),
                gpui::size(gpui::px(620.), gpui::px(360.)),
            ))),
            ..Default::default()
        })
        .root(move |_, _, cx| {
            cx.new(|cx| CounterRoot {
                backend: GpuiBackend::for_entity(cx.entity_id()),
                model: CounterModel::new(runtime),
                theme: Theme::dark(),
            })
            .into()
        })
}
