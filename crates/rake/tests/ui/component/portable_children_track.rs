#[rake::component]
fn Invalid<B: rake::portable::Backend>(
    #[prop(track)] children: rake::portable::Children<B>,
    cx: &mut rake::portable::Setup<B>,
) -> B::View {
    rake::view! { cx => <div/> }
}

fn main() {}
