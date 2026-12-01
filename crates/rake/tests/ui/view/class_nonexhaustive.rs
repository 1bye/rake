fn main() {
    let _ = rake::native_view! { <div class={match true { true => "p-4" }}/> };
}
