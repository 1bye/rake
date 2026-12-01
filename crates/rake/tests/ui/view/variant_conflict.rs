fn main() {
    let _ = rake::native_view! { <div class="hover:opacity-50" style={|s| s.hover(|s| s.opacity(0.5))}/> };
}
