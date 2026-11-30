//! zgx leaf: names the concrete backend and opens one window.

use portable_counter::Counter;
use rake_zgx::portable::{PortableSetup as Setup, ZgxBackend, ZgxHooks, install_zgx_runtime};
use rake_zgx::zgx_desktop::{Application, WindowOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    Application::new()
        .window(WindowOptions::default())
        .run(|cx| {
            install_zgx_runtime(cx.ui.runtime.clone());
            let runtime = ZgxHooks::new(cx.tasks.clone()).runtime();
            let ncx = runtime.root_cx();
            let mut setup = Setup::<ZgxBackend>::new(ncx);
            let view = Counter::<ZgxBackend>::new().instantiate(&mut setup);

            cx.render(view);
        })
}
