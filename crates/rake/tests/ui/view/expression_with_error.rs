fn main() {
    let count = 42usize;
    let _ = rake::native_view! {
        <div title="invalid">
            <p>{count}</p>
        </div>
    };
}
