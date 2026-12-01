#![deny(deprecated)]
fn main() {
    let _ = rake::native_view! { <button onclick={|_, _, _| {}}>"Old"</button> };
}
