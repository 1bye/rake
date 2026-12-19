#[rake::component(cached = "w-4 h-4")]
fn Invalid<B: rake::portable::Backend>(
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { cx => <div/> }
}

fn main() {}
