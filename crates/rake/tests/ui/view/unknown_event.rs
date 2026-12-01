fn main() {
    let _ = rake::native_view! { <div on:unknown={|_, _, _| {}}/> };
}
