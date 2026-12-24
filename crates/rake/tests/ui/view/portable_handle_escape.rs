use rake::gpui::FocusHandle;
use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(handle: FocusHandle, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div focus={&handle}/>
    }
}

fn main() {}
