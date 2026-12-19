#[rake::component]
fn Invalid<B: rake::portable::Backend, T>(
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { cx => <div/> }
}

fn main() {}
