use rake::portable::{Backend, Setup};

fn portable_view<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view!(portable cx =>
        <button aria-label="Save" on:click={|_, _, _| {}}>"Save"</button>
    )
}

fn main() {}
