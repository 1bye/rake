fn main() {
    let _ = rake::native_view! { <div>for n in [1] { match n { _ => { <span/> } } }</div> };
}
