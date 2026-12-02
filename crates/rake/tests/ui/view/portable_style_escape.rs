use rake::portable::{Backend, Setup};

fn portable_view<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view!(portable cx =>
        <div style={|style| style.flex()}/>
    )
}

fn main() {}
