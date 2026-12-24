use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(cx: &mut Setup) -> B::View {
    rake::view! { cx =>
        <div>"Card"</div>
    }
}

fn main() {}
