use rake::portable::{Backend, Setup};

fn portable_view<B: Backend>(cx: &mut Setup<B>) -> B::View {
    let state = String::from("retained");

    rake::view!(portable cx =>
        <view entity={&state}/>
    )
}

fn main() {}
