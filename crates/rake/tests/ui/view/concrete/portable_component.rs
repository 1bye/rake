use rake::portable::{Backend, Setup};

#[rake::component]
fn Probe<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div>"Card"</div>
    }
}

fn screen() -> impl rake::gpui::IntoElement {
    rake::view! { <div><Probe/></div> }
}

fn main() {}
