#[rake::component(view)]
fn Invalid<B: rake::portable::Backend>(
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { cx => <div/> }
}

fn main() {}
