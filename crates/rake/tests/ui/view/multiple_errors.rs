fn main() {
    let _ = rake::native_view! {
        <div title="invalid">
            <span class="unknown-utility"/>
            <img src="icon.png"/>
        </div>
    };
}
