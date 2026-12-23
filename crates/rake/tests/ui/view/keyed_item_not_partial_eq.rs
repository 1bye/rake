use rake::portable::{Backend, Setup, Signal};

#[derive(Clone)]
struct Item {
    key: u32,
}

fn list<B: Backend>(items: Signal<Vec<Item>>, cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <ul>
            for item in items.get(cx) {
                <li id={item.key}>"row"</li>
            }
        </ul>
    }
}

fn main() {}
