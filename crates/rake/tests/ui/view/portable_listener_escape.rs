use rake::portable::{Backend, Setup};

fn save() {}

#[rake::component]
fn Probe<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <button on:click={cx.listener(save)}>"Save"</button>
    }
}

fn main() {}
