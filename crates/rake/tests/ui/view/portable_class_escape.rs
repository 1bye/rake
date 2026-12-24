use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(class: String, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div class={class.clone()}/>
    }
}

fn main() {}
