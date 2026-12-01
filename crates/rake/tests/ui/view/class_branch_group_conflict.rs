fn main() {
    let _ = rake::native_view! {
        <div class={if true { "group-hover/a:p-1" } else { "group-hover/b:p-2" }}/>
    };
}
