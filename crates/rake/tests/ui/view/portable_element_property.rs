use rake::gpui::AnyElement;
use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(children: Vec<AnyElement>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div>"Card"</div>
    }
}

fn main() {}
