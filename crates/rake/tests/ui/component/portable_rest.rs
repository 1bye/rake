#[rake::component]
fn Invalid<B: rake::portable::Backend>(
    #[rest] extra: rake::portable::Children<B>,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { cx => <div/> }
}

fn main() {}
