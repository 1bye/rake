use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(title: String, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <button aria-label="Save" on:click={|_| {}}>{title.clone()}</button>
    }
}

fn main() {}
