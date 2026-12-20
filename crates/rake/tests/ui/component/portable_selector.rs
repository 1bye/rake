#[rake::component]
fn Invalid<B: rake::portable::Backend>(
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { zgx => <div/> }
}

fn main() {}
