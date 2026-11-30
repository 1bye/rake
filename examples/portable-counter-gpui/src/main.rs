//! GPUI leaf: names the concrete backend and opens one window.

use portable_counter::Counter;
use rake::gpui::{Application, Bounds, WindowBounds, WindowOptions, point, prelude::*, px, size};
use rake::portable::{GpuiBackend, GpuiHooks, PortableRoot, portable::Setup};

fn main() {
    gpui_platform::application().run(|cx| {
        let bounds = Bounds::centered(None, size(px(420.0), px(520.0)), cx);

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |window, cx| {
                let _ = window;
                let runtime = GpuiHooks::new(cx).runtime();
                let ncx = runtime.root_cx();
                let mut setup = Setup::<GpuiBackend>::new(ncx);
                let view = Counter::<GpuiBackend>::new().instantiate(&mut setup);

                cx.new(|_| PortableRoot::new(runtime, view))
            },
        )
        .expect("portable counter window");
        cx.activate(true);
    });
}
