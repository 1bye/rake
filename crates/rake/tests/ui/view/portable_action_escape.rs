use rake::portable::{Backend, Setup};

struct Save;

fn portable_view<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view!(portable cx =>
        <div on:Save={|_, _, _| {}}/>
    )
}

fn main() {}
