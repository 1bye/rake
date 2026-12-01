fn main() {
    let _ = rake::native_view! {
        <div class=42 title="invalid">
            <img src="icon.png"/>
        </div>
    };
}
