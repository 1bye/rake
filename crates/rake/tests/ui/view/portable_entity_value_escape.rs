use rake::gpui::Entity;
use rake::portable::{Backend, Setup};

struct Editor;

#[rake::component]
fn Probe<B: Backend>(editor: Entity<Editor>, cx: &mut Setup<B>) -> B::View {
    rake::view! { cx =>
        <div>{editor}</div>
    }
}

fn main() {}
